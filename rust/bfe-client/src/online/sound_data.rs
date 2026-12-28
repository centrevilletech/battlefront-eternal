//! SoundData.load and ControlResources.prepare resolve authored resource names
//! before a join opens its socket. Runtime owns every mutable audio decision.
pub(super) mod streams;
use self::streams::{append_variants, parse_stream_manifest, segment_source, VoicePack};
use audio::output::Output;
use audio_control::{layout::*, runtime::Runtime};
use bfe_content::{Object, Value};
use bfe_content_native::BattleContent;
use std::{collections::BTreeMap, rc::Rc};
fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|v| !v.is_null())
}
fn number(v: Option<&Value>) -> f64 {
    v.map_or(f64::NAN, |v| bfe_content::js::to_number(Some(v)))
}
fn text(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}
fn first(v: Option<&Value>) -> Option<&Value> {
    v.and_then(|v| if let Some(a) = v.as_array() { a.first() } else { Some(v) })
}
/// How long a missile launcher takes to lock, or 0 for any other weapon: its
/// charge sound plays while it locks and while the lock holds.
pub(super) fn lock_time(record: &Value) -> f64 {
    let missile = text(record.get("base")) == "launcher"
        && text(record.get("ordnance").and_then(|o| o.get("base"))) == "missile";
    if missile { bfe_content::odf::num(record.get("LockTime"), 0.).max(0.) } else { 0. }
}

pub(super) fn hash(s: &str) -> u32 {
    s.encode_utf16().fold(0x811c9dc5u32, |h, c| (h ^ ((c as u32 & 255) | 32)).wrapping_mul(0x1000193))
}
fn key(s: &str) -> String {
    if s.len() == 10 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        s.into()
    } else {
        format!("0x{:08x}", hash(s))
    }
}
// SoundData objects retain their authored property order and identity.
// Inherit is not a final object spread: fields before and after that key
// participate at different positions. Alias names must resolve to the same
// resource, while two separately authored equal objects remain distinct.
struct SoundObject {
    data: Value,
    own: Value,
}
struct Data {
    manifest: Value,
    objects: Vec<SoundObject>,
    kinds: BTreeMap<String, Vec<(String, usize)>>,
}
impl Data {
    fn new(manifest: Value) -> Result<Self, String> {
        let mut data = Self { manifest, objects: vec![], kinds: BTreeMap::new() };
        for original in data.manifest.get("objects").and_then(Value::as_array).unwrap_or(&[]) {
            let kind = text(original.get("type"));
            let mut resolved = original.clone();
            if kind == "SoundProperties" || kind == "SoundStreamProperties" {
                let parent = data
                    .kinds
                    .get(kind)
                    .and_then(|table| table.iter().find(|(name, _)| name == text(original.get("Inherit"))))
                    .map(|(_, i)| &data.objects[*i]);
                if let Some(parent) = parent {
                    let mut out = Object::new();
                    let fields = original.as_object().ok_or("invalid sound object")?.entries().collect::<Vec<_>>();
                    let at = fields.iter().position(|(k, _)| *k == "Inherit").unwrap_or(fields.len());
                    for (k, v) in &fields[..at] {
                        if *k == "SampleList" && parent.own.get("SampleList").is_none() {
                            continue;
                        }
                        out.set(Rc::from(*k), (*v).clone());
                    }
                    for (k, v) in parent.data.as_object().ok_or("invalid inherited sound")?.entries() {
                        if !["Name", "Group", "type", "SampleList", "SegmentList", "Inherit"].contains(&k) {
                            out.set(Rc::from(k), v.clone());
                        }
                    }
                    for k in ["SampleList", "SegmentList"] {
                        if let Some(v) = parent.own.get(k) {
                            out.set(Rc::from(k), v.clone());
                        }
                    }
                    for (k, v) in &fields[at..] {
                        out.set(Rc::from(*k), (*v).clone());
                    }
                    resolved = Value::Object(Rc::new(out));
                }
            }
            let id = data.objects.len();
            data.objects.push(SoundObject { data: resolved, own: original.clone() });
            let names = original.get("Name");
            let names = names.and_then(Value::as_array).map_or_else(|| names.into_iter().collect::<Vec<_>>(), |a| a.iter().collect());
            let table = data.kinds.entry(kind.into()).or_default();
            for name in names {
                let name = text(Some(name));
                if name.is_empty() {
                    continue;
                }
                if let Some((_, old)) = table.iter_mut().find(|(n, _)| n == name) {
                    *old = id;
                } else {
                    table.push((name.into(), id));
                }
            }
        }
        Ok(data)
    }
    // SoundData.resolve follows the table for this authored resource kind.
    // Hash aliases and original names resolve before mutable playback starts.
    // A missing optional property keeps its missing id instead of selecting
    // a different sound whose name merely resembles the requested one.
    fn object(&self, kind: &str, name: &str) -> Option<&Value> {
        let name = key(name);
        self.table(kind).iter().find(|(n, _)| *n == name).map(|(_, i)| &self.objects[*i].data)
    }
    fn table(&self, kind: &str) -> &[(String, usize)] {
        self.kinds.get(kind).map_or(&[], Vec::as_slice)
    }
}
fn import(runtime: &mut Runtime, kind: usize, rows: &[f64]) -> Result<(), String> {
    if rows.len() > runtime.input.len() {
        return Err("sound resource bank exceeds reservation".into());
    }
    runtime.input[..rows.len()].copy_from_slice(rows);
    runtime.import(kind, rows.len());
    Ok(())
}
fn class_value<'a>(o: &'a Value, key: &str) -> Option<&'a Value> {
    if let Some(v) = o.get(key).filter(|v| v.truthy()) {
        return Some(v);
    }
    let aliases: &[&str] = match key {
        "TurningOffSound" => &["7d2c2fa2"],
        "TakeoffSound" => &["WindUpSound", "205b8d59"],
        "LandSound" => &["WindDownSound", "fc64a1f2"],
        "HydraulicSound" => &["069134e5"],
        "FootstepSound0" => &["97157af6"],
        "FootstepSound1" => &["98157c89"],
        "FootstepSound2" => &["951577d0"],
        "FootstepSound3" => &["96157963"],
        "FootstepSound4" => &["9b158142"],
        "FootstepSound5" => &["9c1582d5"],
        _ => &[],
    };
    aliases.iter().find_map(|k| o.get(k).filter(|v| v.truthy()))
}
fn sound_id(names: &BTreeMap<String, usize>, v: Option<&Value>) -> f64 {
    let name = text(first(v)).split_whitespace().next().unwrap_or("");
    if name.is_empty() {
        -1.
    } else {
        names.get(&key(name)).map_or(-1., |id| *id as f64)
    }
}
// keyOf as a number: a `0x`-prefixed hash names itself,
// anything else hashes. A chatter line's property crosses the presentation
// boundary by name and finds its class sound through this hash.
pub(super) fn key_hash(s: &str) -> u32 {
    u32::from_str_radix(&key(s)[2..], 16).unwrap_or_default()
}
// A class sound key the data keeps only as its hash: eight bare hex digits,
// as Chatter.line asks for them (`hashKey(property).slice(2)`).
fn is_hex_key(k: &str) -> bool {
    k.len() == 8 && k.bytes().all(|b| b.is_ascii_hexdigit())
}
// A JavaScript Map's set: a repeated key keeps its slot, the last value wins.
fn set_property(properties: &mut Vec<(u32, f64)>, key: u32, sound: f64) {
    match properties.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = sound,
        None => properties.push((key, sound)),
    }
}
// `String(name).replace(/_[a-z0-9]+$/i, "")`: only the last underscore can
// begin an all-alphanumeric tail, so the rule strips at most that segment.
fn tow_stem(name: &str) -> &str {
    match name.rfind('_') {
        Some(at) if at + 1 < name.len() && name[at + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) => &name[..at],
        _ => name,
    }
}
fn track(
    data: &Data,
    names: &BTreeMap<String, usize>,
    tracks: &mut BTreeMap<String, usize>,
    runtime: &mut Runtime,
    name: Option<&Value>,
) -> Result<f64, String> {
    let name = text(name);
    if name.is_empty() {
        return Ok(-1.);
    }
    if let Some(id) = tracks.get(name) {
        return Ok(*id as f64);
    }
    let id = tracks.len();
    tracks.insert(name.into(), id);
    let object = data.object("Music", name);
    let mut row = [f64::NAN; track::STRIDE];
    row[track::STREAM] = if let Some(value) = object.and_then(|o| o.get("SoundStream").or_else(|| o.get("soundstream"))) {
        sound_id(names, Some(value))
    } else {
        sound_id(names, Some(&Value::str(name)))
    };
    for (at, key, alias, default) in [
        (track::MIN_PLAY, "MinPlaybackTime", "6813be83", 0.),
        (track::MIN_IDLE, "MinInactiveTime", "35724887", 0.),
        (track::PRIORITY, "Priority", "", 0.),
        (track::FADE_IN, "FadeInTime", "", 1.),
        (track::FADE_OUT, "FadeOutTime", "", 1.),
    ] {
        row[at] = object.and_then(|o| field(o, key).or_else(|| field(o, alias))).map_or(default, |v| number(Some(v)));
    }
    import(runtime, import::TRACK, &row)?;
    Ok(id as f64)
}
fn import_layer_bindings(
    data: &Data,
    o: &Value,
    layer_name: &str,
    runtime: &mut Runtime,
    binding_count: &mut usize,
    point_count: &mut usize,
) -> Result<(), String> {
    for child in o.get("Layer.children").and_then(Value::as_array).unwrap_or(&[]) {
        if text(first(child.get("Name"))) != layer_name {
            continue;
        }
        // Prefer the plural `ParameterGraphs` array when present (including an empty array);
        // released manifests lack it and carry only the singular `ParameterGraph` triple.
        let graphs: Vec<Option<&Value>> = if let Some(list) = child.get("ParameterGraphs").and_then(Value::as_array) {
            list.iter().map(Some).collect()
        } else {
            vec![child.get("ParameterGraph")]
        };
        for graph in graphs {
            let input = text(graph.and_then(|g| g.at(0)));
            let mut b = [f64::NAN; binding::STRIDE];
            b[binding::INPUT] = ["Speed", "Acceleration", "Health", "TurnOnTime", "TurnOffTime", "WindUpTime", "WindDownTime"]
                .iter()
                .position(|n| key(n) == input)
                .map_or(-1., |i| i as f64);
            let output = text(graph.and_then(|g| g.at(2)));
            b[binding::OUTPUT] = if output == key("Gain") {
                0.
            } else if output == key("Pitch") {
                1.
            } else {
                -1.
            };
            b[binding::FIRST] = *point_count as f64;
            for point in data
                .object("ParameterGraph", text(graph.and_then(|g| g.at(1))))
                .and_then(|g| g.get("ControlPoint"))
                .and_then(Value::as_array)
                .unwrap_or(&[])
            {
                import(runtime, import::POINT, &[number(point.at(0)), number(point.at(1))])?;
                *point_count += 1;
            }
            b[binding::COUNT] = *point_count as f64 - b[binding::FIRST];
            import(runtime, import::BINDING, &b)?;
            *binding_count += 1;
        }
    }
    Ok(())
}

fn import_low_reinforcements_vo(
    mission_cfg: Option<&Value>,
    mission_name: &str,
    names: &BTreeMap<String, usize>,
    runtime: &mut Runtime,
) {
    let Some(mission_cfg) = mission_cfg else {
        return;
    };
    let by_mission = mission_cfg
        .get("lowReinforcementsVoByMission")
        .and_then(Value::as_object)
        .and_then(|o| {
            o.get(mission_name)
                .or_else(|| o.entries().find(|(k, _)| k.eq_ignore_ascii_case(mission_name)).map(|(_, v)| v))
        })
        .and_then(Value::as_array);
    let rows = by_mission.or_else(|| mission_cfg.get("lowReinforcementsVo").and_then(Value::as_array));
    for r in rows.unwrap_or(&[]) {
        let watched = number(r.at(0)) as usize;
        let threshold = number(r.at(1));
        let sound_f = sound_id(names, r.at(2));
        if sound_f < 0.0 {
            continue;
        }
        let is_fraction = r.at(3).is_none_or(|v| match v {
            Value::Bool(b) => *b,
            _ => number(Some(v)) != 0.0,
        });
        let listener = r.at(4).map_or(watched, |v| {
            let t = number(Some(v)) as usize;
            if (1..=2).contains(&t) { t } else { watched }
        });
        runtime.phase.add_low_reinforcements_vo(watched, threshold, sound_f as usize, is_fraction, listener);
    }
}

// ControlResources.prepare turns authored names into immutable numeric rows.
// All string maps, bank reads, stream indices and sample allocations are
// admission work. Runtime receives class ids and metadata; Output receives
// PCM and rates. Neither performs authored-table lookups during playback.
/// Static per-class 2005 hero melee audio metadata indexed by 1-based class registry id
/// (slot 0 unused, matching `actor_limits`). Used online to drive saber hums, ignitions,
/// blade masks, combo swings, and thrown sabers purely from wire records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Swbf2HeroAudioClass {
    pub saber_weapon_hash: u32,
    pub combo_hash: u32,
    pub state_hashes: Vec<u32>,
    pub throw_weapon_hash: u32,
}

pub struct Prepared {
    pub runtime: Runtime,
    pub output: Output,
    pub actor_classes: Vec<usize>,
    pub weapon_classes: Vec<usize>,
    pub combat_classes: Vec<usize>,
    /// By wire definition id: a mine's fuse in seconds (its `LifeSpan`),
    /// where it has one; the audio scene ticks it away with `TickSound`.
    pub item_timers: Vec<Option<f64>>,
    /// A 2005 auto turret or recon droid gun's sound class by round id.
    /// Its FireSound plays where the round leaves. Other ids hold usize::MAX.
    pub turret_fire: Vec<usize>,
    /// The combat registry's size and the deployed definitions' paths: ids
    /// past it sound only while the server names these same paths.
    pub combat_count: usize,
    pub deployed: Vec<String>,
    pub stations: Vec<(usize, [f64; 3], bool)>,
    pub posts: Vec<(usize,[f64;post::STRIDE])>,
    /// Per post: whether a placed building stands for it (its destruction
    /// takes the post out of the battle and announces it lost).
    pub post_building: Vec<bool>,
    pub voice_segments: Vec<bool>,
    pub prediction_weapons: Vec<([f64; weapon::STRIDE], usize)>,
    pub actor_limits: Vec<[f64; 3]>,
    pub swbf2_hero_classes: Vec<Option<Swbf2HeroAudioClass>>,
    pub streams: super::stream_assets::Assets,
    pub music: Vec<[f64; music_slot::STRIDE]>,
    /// The upscaled samples Enhanced plays when prepared, and the first
    /// render id they are stored under.
    pub enhanced: Vec<super::enhanced_audio::Item>,
    pub enhanced_base: usize,
    /// The prepared headphone decoder's filters and their length, if any.
    pub headphones: Option<(std::sync::Arc<Vec<f32>>, usize)>,
    /// Each sound's first authored name, by sound id (bench telemetry).
    pub sound_names: Vec<String>,
    /// The sub-level's spaces (reverb send and room) and the boxes that pick them.
    pub spaces: Vec<(f64, [f64; room::STRIDE])>,
    pub space_boxes: Vec<SpaceBox>,
    /// The water's surface (minus infinity without water): a soldier whose feet are under it over
    /// a water cell steps on the wading material (`water_foley`).
    pub water_level: f64,
    /// The water the battle's simulation does not know (`water::shown_only`).
    pub shown_water: Option<bfe_sim::units::water::WaterState>,
}
impl Prepared {
    /// GameAudio's water: the map's water cells and its surface, as the footsteps read them.
    fn with_water(mut self, content: &BattleContent) -> Result<Self, String> {
        let surface = &content.map["water"];
        let (Some(cell), Some(grid), Some(height)) = (surface["cell"].as_f64(), surface["grid"].as_f64(), surface["height"].as_f64()) else {
            return Ok(self);
        };
        if !(cell > 0. && (1. ..=4096.).contains(&grid) && height.is_finite()) {
            return Ok(self);
        }
        let mut row = vec![0.; water::STRIDE];
        row[water::CELL] = cell;
        row[water::GRID] = grid;
        row[water::OFFSET_X] = surface["offset"][0].as_f64().unwrap_or(0.);
        row[water::OFFSET_Z] = surface["offset"][1].as_f64().unwrap_or(0.);
        row.extend(surface["cells"].as_array().into_iter().flatten().filter_map(|c| Some(c[1].as_f64()? * grid + c[0].as_f64()?)));
        import(&mut self.runtime, import::WATER, &row)?;
        self.water_level = height;
        self.shown_water = super::water::shown_only(content);
        Ok(self)
    }
}
/// A `soundspace` region: a box (its world matrix and half extents) and the
/// space a listener inside it takes.
#[derive(Clone, Copy)]
pub struct SpaceBox {
    pub matrix: [f64; 16],
    pub size: [f64; 3],
    pub space: usize,
}
impl SpaceBox {
    pub fn holds(&self, p: [f64; 3]) -> bool {
        let m = &self.matrix;
        let d = [p[0] - m[12], p[1] - m[13], p[2] - m[14]];
        (0..3).all(|axis| (d[0] * m[axis * 4] + d[1] * m[axis * 4 + 1] + d[2] * m[axis * 4 + 2]).abs() <= self.size[axis])
    }
}
/// The start of every error that a 2004 battle's damaged or missing sound files give: its sound index, its manifest
/// and its bank. The menus turn such an error into a plain sentence (`app::sound_repair`), and the start-up sound
/// step repairs the files.
pub const DAMAGED_SOUND_DATA: &str = "damaged sound data";

fn damaged(path: &str, error: impl std::fmt::Display) -> String {
    format!("{DAMAGED_SOUND_DATA}: {path}: {error}")
}

/// The sound bank folder of a battle (its `mission`, else its `map`) and that folder's parsed manifest, read through
/// `read`; a file that is missing or does not read is a [`DAMAGED_SOUND_DATA`] error naming it.
pub(super) fn read_manifest(read: impl Fn(&str) -> Result<Vec<u8>, String>, mission: &str, map: &str) -> Result<(String, Value), String> {
    const INDEX: &str = "audio/index.json";
    let index: serde_json::Value =
        serde_json::from_slice(&read(INDEX).map_err(|e| damaged(INDEX, e))?).map_err(|e| damaged(INDEX, e))?;
    let level = index["missions"][mission]
        .as_str()
        .or_else(|| index["maps"][map].as_str())
        .ok_or_else(|| damaged(INDEX, "battle has no sound bank"))?
        .to_owned();
    let path = format!("audio/{level}/sound.json");
    let bytes = read(&path).map_err(|e| damaged(&path, e))?;
    // Ordered JSON retains the position of Inherit inside each object.
    // Sorting its properties would change which authored values survive.
    let manifest = bfe_content::json::parse(std::str::from_utf8(&bytes).map_err(|e| damaged(&path, e))?)
        .map_err(|e| damaged(&path, e))?;
    Ok((level, manifest))
}

impl Prepared {
    pub fn new(content: &BattleContent) -> Result<Self, String> {
        Self::new_with_language(content, "")
    }

    /// Select local voice recordings before publishing the battle's audio resources.
    pub fn new_with_language(content: &BattleContent, language: &str) -> Result<Self, String> {
        if content.content.battle.family == bfe_family::GameFamily::Swbf2 {
            return super::sound_data_swbf2::prepare_with_language(content, language)?.with_water(content);
        }
        Self::new_2004(content, language)?.with_water(content)
    }

    fn new_2004(content: &BattleContent, language: &str) -> Result<Self, String> {
        // Select the mission bank through the prepared audio index, just as
        // SoundData.load does. A server supplies a mission query, never an
        // audio path or code. Every byte below comes from installed content.
        // Missing mandatory bank data fails before a live socket is opened.
        let mission_name = content.content.battle.world.get("mission").and_then(|m| m.get("name")).and_then(Value::as_str).unwrap_or("");
        let map = content.content.battle.world.get("name").and_then(Value::as_str).unwrap_or("");
        let (level, manifest) = read_manifest(|path| content.textures.read(path), mission_name, map)?;
        let data = Data::new(manifest).map_err(|e| damaged(&format!("audio/{level}/sound.json"), e))?;
        let bank = format!("audio/{level}/bank.bin");
        let pcm = content.textures.read(&bank).map_err(|e| damaged(&bank, e))?;
        let mut runtime = Runtime::new(1);
        let mut output = Output::new(48000., 2, false, false, false, false, cfg!(target_arch = "x86_64"));
        output.reserve_controls(65536);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.layout(0, None, &[Some((-std::f64::consts::FRAC_PI_4, 0.)), Some((std::f64::consts::FRAC_PI_4, 0.))], -1, -1, 1.);
        output.volume(1., 0., 0., true);
        let mut buses = BTreeMap::new();
        for (name, _) in data.table("Bus") {
            let id = buses.len();
            buses.insert(name.clone(), id);
        }
        // ControlResources.prepare registers bus names beside their ids.
        // Pause and scoreboard fades address the authored bus by that key.
        for (name, id) in &buses {
            let key = u32::from_str_radix(name.trim_start_matches("0x"), 16)
                .unwrap_or_else(|_| hash(name));
            import(&mut runtime, import::BUS_NAME, &[key as f64, *id as f64])?;
        }
        for (name, id) in data.table("Bus") {
            let o = &data.objects[*id].data;
            let mut row = [f64::NAN; bus::STRIDE];
            row[bus::GAIN] = field(o, "Gain").map_or(1., |v| number(Some(v)));
            row[bus::PARENT] = buses.get(text(o.get("Parent"))).filter(|_| text(o.get("Parent")) != name).map_or(-1., |i| *i as f64);
            row[bus::TARGET] = buses.get(text(o.get("AttenuateBus"))).map_or(-1., |i| *i as f64);
            for (at, k, default) in
                [(bus::AMOUNT, "Attenuation", 0.5), (bus::LEAD_IN, "AttenuationLeadIn", 0.5), (bus::LEAD_OUT, "AttenuationLeadOut", 0.5)]
            {
                row[at] = field(o, k).map_or(default, |v| number(Some(v)));
            }
            import(&mut runtime, import::BUS, &row)?;
        }
        let mut samples = BTreeMap::new();
        if let Some(table) = data.manifest.get("samples").and_then(Value::as_object) {
            for (name, v) in table.entries() {
                let id = samples.len();
                samples.insert(name.to_string(), id);
                let at = number(v.at(0)) as usize;
                let frames = number(v.at(1)) as usize;
                let rate = number(v.at(2));
                let bytes = pcm
                    .get(at..at.checked_add(frames.checked_mul(2).ok_or("sample length overflow")?).ok_or("sample length overflow")?)
                    .ok_or("sample exceeds PCM bank")?;
                let target = output.voices.sample_storage(id, frames, rate.max(8000.));
                for (to, b) in target.iter_mut().zip(bytes.chunks_exact(2)) {
                    *to = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.;
                }
                import(&mut runtime, import::SAMPLE, &[id as f64, frames as f64 / rate, rate.max(8000.), rate / rate.max(8000.), 1.])?;
            }
        }
        // The enhanced mode's upscaled sound, when prepared (tools/enhance_audio.py).
        let enhanced_manifest: Option<serde_json::Value> = content
            .textures
            .read(&format!("audio/enhanced/{level}/manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok());
        let mut variants = Vec::new();
        let mut stream_ids = BTreeMap::new();
        let mut segment_ids = BTreeMap::new();
        let mut segments = Vec::new();
        let mut voice_segments = Vec::new();
        let voices = VoicePack::open(&content.textures, language, bfe_family::GameFamily::Swbf1);
        for stream_name in data.manifest.get("streams").and_then(Value::as_array).unwrap_or(&[]) {
            let name = text(Some(stream_name));
            let Ok(raw) = content.textures.read(&format!("audio/streams/{name}.json")) else {
                continue;
            };
            let parsed = parse_stream_manifest(&raw, name, bfe_family::GameFamily::Swbf1)?;
            let id = stream_ids.len();
            stream_ids.insert(key(name), id);
            let channels = parsed.channels * parsed.substreams;
            let slots = data
                .manifest
                .get("mission")
                .and_then(|m| m.get("streams"))
                .and_then(Value::as_array)
                .map_or(0, |calls| calls.iter().filter(|call| text(call.at(1)) == name).count())
                .max(1);
            import(&mut runtime, import::STREAM, &[slots as f64, channels as f64])?;
            if parsed.segments.is_empty() {
                continue;
            }
            let voice = voices.as_ref().and_then(|pack| pack.stream(&content.textures, name, &parsed));
            let original = content.textures.path(&format!("audio/streams/{}.bin", parsed.bin_name))?;
            let enhanced = enhanced_manifest.as_ref().map(|m| &m["streams"][name]);
            for line in &parsed.segments {
                let (file, seg, entry) = segment_source(voice.as_ref(), &original, line, enhanced);
                let segment = segments.len();
                segment_ids.insert((id, line.key.clone()), segment);
                let mut row = [-1.; segment::STRIDE];
                row[segment::STREAM] = id as f64;
                row[segment::SAMPLE] = segment as f64;
                row[segment::DURATION] = seg.frames / parsed.substreams as f64 / seg.rate;
                row[segment::CHANNELS] = channels as f64;
                append_variants(&content.textures, &level, entry, &mut variants, &mut row);
                import(&mut runtime, import::SEGMENT, &row)?;
                voice_segments.push(name.ends_with("_vo"));
                segments.push(parsed.asset(file, seg));
            }
        }
        // Stream segments take the 96 render ids after the bank; the upscaled
        // samples (manifest order, non-fallback only) follow them.
        let enhanced_base = samples.len() + 96;
        let mut enhanced = Vec::new();
        if let Some(manifest) = &enhanced_manifest {
            for (name, entry) in manifest["samples"].as_object().into_iter().flatten() {
                let (Some(&index), Some(file)) = (samples.get(name.as_str()), entry["file"].as_str()) else { continue };
                if entry["fallback"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Ok(path) = content.textures.path(&format!("audio/enhanced/{level}/{file}")) else { continue };
                enhanced.push(super::enhanced_audio::Item { index, file: path, gain_db: entry["playback_db"].as_f64().unwrap_or(0.) });
            }
        }
        output.voices.reserve_samples(enhanced_base + enhanced.len());
        // Enhanced headphones decode through a measured dummy head when its
        // filters are prepared; otherwise they use the IRCAM HRTF.
        let headphones = match (
            content.textures.read("audio/hrtf/sadie2_d1_3oa_left.wav"),
            content.textures.read("audio/hrtf/sadie2_d1_3oa_right.wav"),
        ) {
            (Ok(left), Ok(right)) => match super::enhanced_audio::headphone_filters(&left, &right) {
                Ok((filters, frames)) => Some((std::sync::Arc::new(filters), frames)),
                Err(err) => {
                    eprintln!("audio: headphone decoder not used ({err})");
                    None
                }
            },
            _ => None,
        };
        let mut names = BTreeMap::new();
        let mut ids = BTreeMap::new();
        let mut sounds = Vec::new();
        let mut sound_names: Vec<String> = Vec::new();
        for kind in ["SoundProperties", "SoundLayered", "SoundParameterized", "SoundStreamProperties", "SoundStream"] {
            for (name, object) in data.table(kind) {
                if names.contains_key(name) {
                    continue;
                }
                let id = *ids.entry(*object).or_insert_with(|| {
                    let id = sounds.len();
                    sounds.push(*object);
                    id
                });
                names.insert(name.clone(), id);
                if sound_names.len() <= id { sound_names.resize(id + 1, String::new()); }
                if sound_names[id].is_empty() { sound_names[id] = name.clone(); }
                import(
                    &mut runtime,
                    import::NAME,
                    &[u32::from_str_radix(name.trim_start_matches("0x"), 16).unwrap_or_else(|_| hash(name)) as f64, id as f64],
                )?;
            }
        }
        let mut parameterized = BTreeMap::new();
        for (name, object) in data.table("SoundParameterized") {
            if data.object("SoundLayered", text(data.objects[*object].data.get("SoundLayered"))).is_none() {
                continue;
            }
            let id = *ids.entry(*object).or_insert_with(|| {
                let id = sounds.len();
                sounds.push(*object);
                id
            });
            parameterized.insert(name.clone(), id);
        }
        let resolve = |v: Option<&Value>| -> f64 {
            let v = first(v);
            let name = text(v).split_whitespace().next().unwrap_or("");
            if name.is_empty() {
                -1.
            } else {
                names.get(&key(name)).map_or(-1., |n| *n as f64)
            }
        };
        let mut entry_count = 0;
        let mut binding_count = 0;
        let mut point_count = 0;
        for (sound_id, object) in sounds.into_iter().enumerate() {
            let o = &data.objects[object].data;
            let kind = text(o.get("type"));
            let mut row = [f64::NAN; sound::STRIDE];
            row[sound::KIND] = if kind == "SoundProperties" {
                1.
            } else if kind == "SoundLayered" {
                2.
            } else if kind == "SoundParameterized" {
                3.
            } else {
                4.
            };
            row[sound::BUS] = buses
                .get(text(o.get("Bus")))
                .or_else(|| buses.get(if row[sound::KIND] == 4. { "0x9f9c4fd4" } else { "0xeceb308a" }))
                .map_or(-1., |n| *n as f64);
            row[sound::STREAM] = stream_ids.get(&key(text(o.get("Stream")))).map_or(-1., |id| *id as f64);
            for (at, k) in [
                (sound::PITCH, "Pitch"),
                (sound::PITCH_DEV, "PitchDev"),
                (sound::GAIN, "Gain"),
                (sound::GAIN_DEV, "GainDev"),
                (sound::REVERB, "ReverbGain"),
                (sound::LOOP, "Looping"),
                (sound::PAN, "Pan"),
                (sound::MODE3D, "Mode3D"),
                (sound::DOPPLER, "ModeDoppler"),
                (sound::BIAS, "Bias"),
                (sound::PRIORITY, "Priority"),
                (sound::MIN_DISTANCE, "MinDistance"),
                (sound::MUTE_DISTANCE, "MuteDistance"),
                (sound::MAX_DISTANCE, "MaxDistance"),
                (sound::ROLL_OFF, "RollOff"),
                (sound::ROLL_IN_DISTANCE, "RollInDistance"),
                (sound::PROBABILITY, "PlayProbability"),
                (sound::INTERVAL, "PlayInterval"),
                (sound::INTERVAL_DEV, "PlayIntervalDev"),
                (sound::RANDOM_POSITION, "RandomPlayPos"),
                (sound::CYCLE, "CyclePlayback"),
            ] {
                row[at] = number(field(o, k).or_else(|| {
                    field(
                        o,
                        if at == sound::RANDOM_POSITION {
                            "3af79d76"
                        } else if at == sound::CYCLE {
                            "4d5af670"
                        } else {
                            ""
                        },
                    )
                }));
            }
            row[sound::FIRST] = entry_count as f64;
            if let Some(entries) = o.get(if row[sound::KIND] == 4. { "SegmentList" } else { "SampleList" }).and_then(Value::as_array) {
                for e in entries {
                    let Some(id) = (if row[sound::KIND] == 4. {
                        segment_ids.get(&(row[sound::STREAM] as usize, text(e.at(0)).to_string()))
                    } else {
                        samples.get(text(e.at(0)))
                    }) else {
                        continue;
                    };
                    import(
                        &mut runtime,
                        import::ENTRY,
                        &[
                            *id as f64,
                            field(e, "1").map_or_else(|| e.at(1).map_or(1., |v| number(Some(v))), |v| number(Some(v))),
                            e.at(2).map_or(0., |v| number(Some(v))),
                            e.at(3).map_or(0., |v| number(Some(v))),
                        ],
                    )?;
                    entry_count += 1;
                }
            }
            row[sound::COUNT] = entry_count as f64 - row[sound::FIRST];
            import(&mut runtime, import::SOUND, &row)?;
            // Layer.children supplies immutable parameter graphs. Runtime
            // performs their interpolation, delays and mutable cycle gates.
            let layered = if kind == "SoundParameterized" {
                data.object("SoundLayered", text(o.get("SoundLayered")))
            } else if kind == "SoundLayered" {
                Some(o)
            } else {
                None
            };
            for source in layered.and_then(|o| o.get("Layer")).and_then(Value::as_array).unwrap_or(&[]) {
                let mut row = [f64::NAN; layer::STRIDE];
                row[layer::PARENT] = sound_id as f64;
                row[layer::SOUND] = resolve(source.at(1));
                row[layer::DELAY] = source.at(2).map_or(0., |v| number(Some(v)));
                row[layer::DEVIATION] = source.at(3).map_or(0., |v| number(Some(v)));
                row[layer::BINDING_FIRST] = binding_count as f64;
                if kind == "SoundParameterized" {
                    import_layer_bindings(&data, o, text(source.at(0)), &mut runtime, &mut binding_count, &mut point_count)?;
                }
                row[layer::BINDING_COUNT] = binding_count as f64 - row[layer::BINDING_FIRST];
                import(&mut runtime, import::LAYER, &row)?;
            }
        }
        // Audio class ids belong to the sound manifest, not the network's
        // class or weapon registries. Keep those namespaces separate until
        // the cold definition joins below. Sharing their numeric values by
        // accident works for some maps and plays unrelated sounds on others.
        let mut classes = BTreeMap::<String, usize>::new();
        // Each class's row, for the posts' owner loops below.
        let mut class_rows = Vec::<[f64; class::STRIDE]>::new();
        if let Some(table) = data.manifest.get("classes").and_then(Value::as_object) {
            for (name, o) in table.entries() {
                let id = classes.len();
                classes.insert(name.into(), id);
                let mut row = [-1.; class::STRIDE];
                for (at, k) in [
                    (class::FIRE, "FireSound"),
                    (class::RELOAD, "ReloadSound"),
                    (class::OVERHEAT, "OverheatSound"),
                    (class::CHARGE, "ChargeSound"),
                    (class::FIRE_LOOP, "FireLoopSound"),
                    (class::EMPTY, "FireEmptySound"),
                    (class::CHANGE, "WeaponChangeSound"),
                    (class::JUMP, "JumpSound"),
                    (class::LAND, "LandSound"),
                    (class::ROLL, "RollSound"),
                    (class::SQUAT, "SquatSound"),
                    (class::PRONE, "ProneSound"),
                    (class::STAND, "StandSound"),
                    (class::RUSTLE, "ClothingRustleSound"),
                    (class::HURT, "HurtSound"),
                    (class::DEATH, "DeathSound"),
                    (class::ENGINE, "EngineSound"),
                    (class::TURN_ON, "TurnOnSound"),
                    (class::TURNING_OFF, "TurningOffSound"),
                    (class::TURN_OFF, "TurnOffSound"),
                    (class::TAKEOFF, "TakeoffSound"),
                    (class::ACTIVATE, "TurretActivateSound"),
                    (class::DEACTIVATE, "TurretDeactivateSound"),
                    (class::YAW, "TurretYawSound"),
                    (class::PITCH, "TurretPitchSound"),
                    (class::IMPACT, "CollisionSound"),
                    (class::BOUNCE, "CollisionOtherSound"),
                    (class::SPLASH, "CollisionWaterSound"),
                    (class::EXPLOSION, "SoundProperty"),
                    (class::POWERUP, "PowerupSound"),
                    (class::ORDNANCE, "OrdnanceSound"),
                    (class::AMBIENT, "AmbientSound"),
                    (class::AMBIENT2, "Ambient2Sound"),
                    (class::TICK, "TickSound"),
                    (class::HYDRAULIC, "HydraulicSound"),
                    (class::STEP0, "FootstepSound0"),
                    (class::STEP1, "FootstepSound1"),
                    (class::STEP2, "FootstepSound2"),
                    (class::STEP3, "FootstepSound3"),
                    (class::STEP4, "FootstepSound4"),
                    (class::STEP5, "FootstepSound5"),
                    (class::DK_STEP0, "Footstep0Sound"),
                    (class::DK_STEP1, "Footstep1Sound"),
                    (class::DK_STEP2, "Footstep2Sound"),
                    (class::WEAPON_LEFT, "0x1064c0a7"),
                    (class::WEAPON_RIGHT, "0x10a991e4"),
                    (class::COLLISION, "VehicleCollisionSound"),
                    (class::DISCHARGE, "DischargeSound"),
                    (class::DISPUTE, "DisputeSound"),
                    (class::CAPTURE, "CapturedSound"),
                    (class::LOST, "LostSound"),
                ] {
                    row[at] = if at == class::ENGINE {
                        let name = text(first(class_value(o, k))).split_whitespace().next().unwrap_or("");
                        parameterized.get(&key(name)).map_or_else(|| resolve(class_value(o, k)), |id| *id as f64)
                    } else {
                        resolve(class_value(o, k))
                    };
                }
                for (side, at) in
                    [("Rep", class::AMBIENT_REP), ("Cis", class::AMBIENT_CIS), ("All", class::AMBIENT_ALL), ("Imp", class::AMBIENT_IMP)]
                {
                    let values = o.get("AmbientSound");
                    let list =
                        values.and_then(Value::as_array).map_or_else(|| values.into_iter().collect::<Vec<_>>(), |a| a.iter().collect());
                    row[at] = list
                        .iter()
                        .find_map(|v| {
                            let mut parts = text(Some(v)).split_whitespace();
                            parts
                                .next()
                                .filter(|n| n.eq_ignore_ascii_case(side))
                                .map(|_| parts.next().and_then(|name| names.get(&key(name))).map_or(-1., |id| *id as f64))
                        })
                        .unwrap_or(-1.);
                }
                for (at, k) in [
                    (class::OVERHEAT_PITCH, "OverheatSoundPitch"),
                    (class::CHARGE_PITCH, "ChargeSoundPitch"),
                    (class::FIRE_STOP, "FireSoundStop"),
                    (class::TICK_PITCH, "TickSoundPitch"),
                    (class::TURN_OFF_TIME, "TurnOffTime"),
                    (class::FOOTSTEP_STRIDE, "FootstepStride"),
                    (class::YAW_PITCH, "TurretYawSoundPitch"),
                    (class::PITCH_PITCH, "TurretPitchSoundPitch"),
                ] {
                    row[at] = number(if [class::TURN_OFF_TIME, class::FOOTSTEP_STRIDE, class::FIRE_STOP].contains(&at) {
                        o.get(k)
                    } else {
                        first(o.get(k))
                    });
                }
                // GameAudio.towSound names a tow cable's sounds by the bank
                // alone: the class name without its last `_word`
                // (`replace(/_[a-z0-9]+$/i, "")`) plus `_towcable_attach` or
                // `_towcable_release`. The 2004 data has no ODF key for them.
                let stem = tow_stem(name);
                row[class::TOW_ATTACH] = sound_id(&names, Some(&Value::str(&format!("{stem}_towcable_attach"))));
                row[class::TOW_RELEASE] = sound_id(&names, Some(&Value::str(&format!("{stem}_towcable_release"))));
                import(&mut runtime, import::CLASS, &row)?;
                class_rows.push(row);
            }
            // Chatter.line: every class sound by the hash of its key, which a
            // chatter line ("vo" record) looks up by its property name. The
            // key by its name comes first; an eight-digit hex key (the squad
            // command bank's, which the data keeps only as hashes) answers
            // for a name that is absent or names no sound.
            for (id, (_, o)) in table.entries().enumerate() {
                let Some(props) = o.as_object() else {
                    continue;
                };
                let mut properties: Vec<(u32, f64)> = Vec::new();
                for (k, v) in props.entries() {
                    if !is_hex_key(k) {
                        set_property(&mut properties, key_hash(k), resolve(Some(v)));
                    }
                }
                for (k, v) in props.entries() {
                    if is_hex_key(k) {
                        let key = u32::from_str_radix(k, 16).unwrap_or_default();
                        if properties.iter().find(|(h, _)| *h == key).map_or(-1., |(_, s)| *s) < 0. {
                            set_property(&mut properties, key, resolve(Some(v)));
                        }
                    }
                }
                for (key, sound) in properties {
                    import(&mut runtime, import::PROPERTY, &[id as f64, key as f64, sound])?;
                }
            }
        }
        // PlayerSounds.surface and entry: the material groups underfoot
        // (terrain, wading water, then each material box's group as first
        // seen) and, for every class with a FoleyFXClass, each group's
        // FoleyFXSoldier entry of that class: footsteps, jump, landing, roll,
        // crouch, prone and getting up on that surface.
        let mut materials: Vec<String> = vec!["terrain_foley".into(), "water_foley".into()];
        for b in data.manifest.get("world").and_then(|w| w.get("materials")).and_then(Value::as_array).unwrap_or(&[]) {
            let group = text(b.get("group"));
            let id = match materials.iter().position(|m| m == group) {
                Some(id) => id,
                None => {
                    materials.push(group.into());
                    materials.len() - 1
                }
            };
            let mut row = [0.; material::STRIDE];
            for k in 0..3 {
                row[material::MIN_X + k] = number(b.get("min").and_then(|v| v.at(k)));
                row[material::MAX_X + k] = number(b.get("max").and_then(|v| v.at(k)));
            }
            row[material::GROUP] = id as f64;
            import(&mut runtime, import::MATERIAL, &row)?;
        }
        if let Some(table) = data.manifest.get("classes").and_then(Value::as_object) {
            for (material_id, group_name) in materials.iter().enumerate() {
                let Some(group) = data.object("FoleyFXGroup", group_name).or_else(|| data.object("a1c9cbc5", group_name)) else {
                    continue;
                };
                for (class_id, (_, o)) in table.entries().enumerate() {
                    let fx_class = text(o.get("FoleyFXClass"));
                    if fx_class.is_empty() {
                        continue;
                    }
                    let fx_class = key(fx_class);
                    let Some(entry) = group
                        .get("FoleyFX")
                        .and_then(Value::as_array)
                        .unwrap_or(&[])
                        .iter()
                        .filter_map(|n| data.object("FoleyFXSoldier", text(n.at(0))))
                        .find(|e| text(e.get("Class")) == fx_class)
                    else {
                        continue;
                    };
                    let mut row = [-1.; foley::STRIDE];
                    row[foley::CLASS] = class_id as f64;
                    row[foley::MATERIAL] = material_id as f64;
                    for (at, k) in [
                        (foley::LEFT, "FootstepLeftRun"),
                        (foley::RIGHT, "FootstepRightRun"),
                        (foley::JUMP, "jump"),
                        (foley::BODYFALL, "bodyfall"),
                        (foley::LAND, "Land"),
                        (foley::ROLL, "roll"),
                        (foley::SQUAT, "squat"),
                        (foley::PRONE, "prone"),
                        (foley::STAND, "stand"),
                    ] {
                        row[at] = resolve(entry.get(k));
                    }
                    import(&mut runtime, import::FOLEY, &row)?;
                }
            }
        }
        // Mission rows describe alternatives. The shared director alone
        // selects their priority, ticket stage, repeat interval and fades.
        let mission = data.manifest.get("mission");
        let mut tracks = BTreeMap::new();
        let mut music = Vec::new();
        for (team, list) in mission.and_then(|m| m.get("music")).and_then(Value::as_object).into_iter().flat_map(|o| o.entries()) {
            let Ok(team) = team.parse::<usize>() else {
                continue;
            };
            if team > 2 {
                continue;
            }
            for source in list.as_array().unwrap_or(&[]) {
                let id = track(&data, &names, &mut tracks, &mut runtime, source.at(1))?;
                let mut row = [0.; music_slot::STRIDE];
                row[music_slot::TEAM] = team as f64;
                row[music_slot::STAGE] = number(source.at(2));
                row[music_slot::TRACK] = id;
                row[music_slot::AMOUNT] = number(source.at(0));
                row[music_slot::FRACTION] = source.at(3).map_or(0., |v| number(Some(v)));
                music.push(row);
            }
        }
        for (name, value) in mission.and_then(|m| m.get("effects")).and_then(Value::as_object).into_iter().flat_map(|o| o.entries()) {
            import(&mut runtime, import::EFFECT, &[hash(name) as f64, resolve(Some(value))])?;
        }
        // World emitters and sound regions carry authored bounds. Their
        // distance, gates and current voices remain native director state.
        let world = data.manifest.get("world");
        for source in world.and_then(|w| w.get("emitters")).and_then(Value::as_array).unwrap_or(&[]) {
            let props = source.get("props");
            let mut row = [f64::NAN; region::STRIDE];
            row[region::SOUND] = resolve(props.and_then(|p| p.get("Sound").or_else(|| p.get("SoundStream"))));
            for k in 0..3 {
                row[region::X + k] = number(source.get("position").and_then(|p| p.at(k)));
            }
            row[region::MIN_DISTANCE] = props.and_then(|p| field(p, "MinDistance")).map_or(1., |v| number(Some(v)));
            row[region::MAX_DISTANCE] = props.and_then(|p| field(p, "MaxDistance")).map_or(10., |v| number(Some(v)));
            import(&mut runtime, import::STATIC_EMITTER, &row)?;
        }
        for source in world.and_then(|w| w.get("regions")).and_then(Value::as_array).unwrap_or(&[]) {
            let mut parts = text(source.get("name")).split_whitespace();
            if !parts.next().is_some_and(|s| s.eq_ignore_ascii_case("soundstream")) {
                continue;
            }
            let name = parts.next().unwrap_or("");
            let mut row = [f64::NAN; region::STRIDE];
            row[region::SOUND] = sound_id(&names, Some(&Value::str(name)));
            for k in 0..3 {
                row[region::X + k] = number(source.get("matrix").and_then(|m| m.at(12 + k)));
                row[region::SIZE_X + k] = number(source.get("size").and_then(|m| m.at(k)));
            }
            row[region::SCALE] = parts.next().map_or(0., |v| v.parse::<f64>().unwrap_or(f64::NAN));
            import(&mut runtime, import::REGION, &row)?;
        }
        let mut config = [-1.; config::STRIDE];
        config[config::MASTER_BUS] = buses.get("0xeceb308a").map_or(-1., |n| *n as f64);
        config[config::PAUSE_BUS] = buses.get(&key("ingame")).map_or(-1., |n| *n as f64);
        config[config::DEVICE_MEMORY] = 4.;
        config[config::SAMPLE_BASE] = samples.len() as f64;
        config[config::SPACE_SEND] = 0.;
        config[config::OWN_SCOPE_IN] = resolve(mission.and_then(|m| m.get("effects")).and_then(|e| e.get("ScopeDisplayZoomIn")));
        config[config::OWN_SCOPE_OUT] = resolve(mission.and_then(|m| m.get("effects")).and_then(|e| e.get("ScopeDisplayZoomOut")));
        // GameAudio.towSound's fallback: a cable whose class bank has no
        // towcable sound plays the snowspeeder's.
        config[config::TOW_ATTACH] = sound_id(&names, Some(&Value::str("all_weap_fly_snowspeeder_towcable_attach")));
        config[config::TOW_RELEASE] = sound_id(&names, Some(&Value::str("all_weap_fly_snowspeeder_towcable_release")));
        for team in 1..=2 {
            let key = team.to_string();
            config[if team == 1 { config::VICTORY1 } else { config::VICTORY2 }] =
                track(&data, &names, &mut tracks, &mut runtime, mission.and_then(|m| m.get("victory")).and_then(|m| m.get(&key)))?;
            config[if team == 1 { config::DEFEAT1 } else { config::DEFEAT2 }] =
                track(&data, &names, &mut tracks, &mut runtime, mission.and_then(|m| m.get("defeat")).and_then(|m| m.get(&key)))?;
            config[if team == 1 { config::BOUNDS1 } else { config::BOUNDS2 }] =
                resolve(mission.and_then(|m| m.get("outOfBounds")).and_then(|m| m.get(&key)));
        }
        // ControlResources.mission resolves each listener/bleeding-team cue.
        // A zero normal flag deliberately suppresses its ordinary warning.
        for listener in 1..=2 {
            for actor in 1..=2 {
                let found = mission
                    .and_then(|m| m.get("bleeding"))
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter().find(|r| {
                            number(r.at(0)) == listener as f64
                                && number(r.at(1)) == actor as f64
                                && r.at(3).map_or(1., |v| number(Some(v))) != 0.
                        })
                    });
                config[config::BLEED11 + (listener - 1) * 2 + actor - 1] =
                    resolve(found.and_then(|r| r.at(2)));
            }
        }
        import_low_reinforcements_vo(mission, mission_name, &names, &mut runtime);
        // Each space of the sub-level: its reverb send (RoomGain) and its
        // I3DL2 preset as the reverb's parameters.
        let room_of = |space: Option<&Value>| -> (f64, [f64; room::STRIDE]) {
            let preset =
                space.and_then(|s| s.get("I3DL2ReverbPreset")).and_then(Value::as_str).and_then(|name| data.object("I3DL2ReverbPreset", name));
            let send = space.and_then(|s| field(s, "RoomGain")).map_or(0., |v| number(Some(v)));
            let mut room = [f64::NAN; room::STRIDE];
            for (at, key, default) in [
                (room::ROOM, "RoomGain", 0.),
                (room::ROOM_HF, "RoomHFGain", 1.),
                (room::DECAY, "DecayTime", 1.),
                (room::HF_RATIO, "DecayHFRatio", 0.5),
                (room::REFLECTIONS, "ERGain", 0.),
                (room::REFL_DELAY, "ERDelay", 0.02),
                (room::REVERB, "ReverbGain", 0.),
                (room::REVERB_DELAY, "ReverbDelay", 0.04),
                (room::DIFFUSION, "Diffusion", 1.),
                (room::HF_REFERENCE, "HFReference", 5000.),
            ] {
                room[at] = preset.and_then(|p| field(p, key)).map_or(default, |v| number(Some(v)));
            }
            room[room::ROOM_HF] = room[room::ROOM_HF].max(0.001);
            room[room::DIFFUSION] = room[room::DIFFUSION].clamp(0., 1.);
            room[room::DENSITY] = 1.;
            room[room::MASK] = if preset.is_some() { 2047. } else { 1. };
            (send, room)
        };
        // The world's `soundspace <name>` boxes, in load order, name the space
        // a listener inside them takes (docs/formats.md, "Sound": the earliest
        // box holding the listener, kept while he stays inside it); outside
        // every box the space is the dry default.
        let mut spaces = Vec::new();
        let mut space_ids = BTreeMap::new();
        for (name, id) in data.table("space") {
            space_ids.entry(key(name)).or_insert(spaces.len());
            spaces.push(room_of(Some(&data.objects[*id].data)));
        }
        let mut space_boxes = Vec::new();
        for source in data.manifest.get("world").and_then(|w| w.get("regions")).and_then(Value::as_array).unwrap_or(&[]) {
            let mut parts = text(source.get("name")).split_whitespace();
            if !parts.next().is_some_and(|s| s.eq_ignore_ascii_case("soundspace")) {
                continue;
            }
            let Some(&space) = space_ids.get(&key(parts.next().unwrap_or(""))) else { continue };
            let m: [f64; 16] = std::array::from_fn(|k| number(source.get("matrix").and_then(|m| m.at(k))));
            let size: [f64; 3] = std::array::from_fn(|k| number(source.get("size").and_then(|m| m.at(k))));
            if m.iter().chain(&size).all(|v| v.is_finite()) {
                space_boxes.push(SpaceBox { matrix: m, size, space });
            }
        }
        let (_, dry) = room_of(None);
        import(&mut runtime, import::ROOM, &dry)?;

        import(&mut runtime, import::CONFIG, &config)?;
        let defs = content.defs()?;
        // Prediction ids follow the same infantry, vehicle-seat and turret
        // definition order as ClientPrediction admission. Mutable weapon
        // timers are later borrowed from that owner's generated publication.
        let mut prediction_weapons = Vec::new();
        let mut weapon_meta = |record: &Value, default_channel: usize| {
            let mut row = [0.; weapon::STRIDE];
            row[weapon::CLASS] = classes.get(text(record.get("class"))).map_or(-1., |id| *id as f64);
            row[weapon::THRESHOLD] = record.get("HeatThreshold").map_or(1., |v| number(Some(v)));
            row[weapon::MAX_PRESSED] = bfe_content::odf::num(record.get("MaxPressedTime"), 1.);
            row[weapon::SHOT_DELAY] = bfe_content::odf::num(record.get("ShotDelay"), 0.);
            row[weapon::LAUNCHER] = (text(record.get("base")) == "launcher") as u8 as f64;
            row[weapon::LOCK_TIME] = lock_time(record);
            row[weapon::STRIKE] = record.get("strike").is_some_and(Value::truthy) as u8 as f64;
            row[weapon::ZOOM_FIRST_PERSON] = record.get("ZoomFirstPerson").is_some_and(Value::truthy) as u8 as f64;
            let channel = record
                .get("channel")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v >= 0.)
                .map_or(default_channel, |v| v as usize)
                .min(1);
            prediction_weapons.push((row, channel));
        };
        for def in &defs.weapons {
            weapon_meta(&def.record, 0);
        }
        for vehicle in &defs.vehicles {
            if vehicle.registry_id.is_some() {
                for seat in &vehicle.seats {
                    let mut seat_slot = 0usize;
                    for weapon in &seat.weapons {
                        if let Some(def) = weapon.get("def") {
                            weapon_meta(def, seat_slot.min(1));
                            seat_slot += 1;
                        }
                    }
                }
            }
        }
        for prop in &defs.props {
            if text(prop.record.get("base")) == "armedbuilding" {
                if let Some(def) = prop.record.get("weapon") {
                    weapon_meta(def, 0);
                }
            }
        }
        // Hull speed and actor health are observation prerequisites used by
        // the native sound owner. Resolve class defaults here, beside the
        // other immutable class metadata; displayed frames must not parse
        // settings or recreate a definition to detect an engine transition.
        let mut actor_limits = vec![[300., 9., 0.]; defs.registry.classes.len() + 1];
        for (id, record, vehicle) in defs
            .classes
            .iter()
            .filter_map(|c| c.registry_id.map(|id| (id, &c.record, false)))
            .chain(defs.vehicles.iter().filter_map(|c| c.registry_id.map(|id| (id, &c.record, true))))
        {
            let flying = record.get("base").and_then(Value::as_str) == Some("flyer");
            let record = if vehicle { record.get("settings").unwrap_or(record) } else { record };
            actor_limits[id as usize] = [
                bfe_content::odf::num(record.get("MaxHealth"), if vehicle { 1000. } else { 300. }),
                bfe_content::odf::num(record.get("MaxSpeed"), 9.),
                flying as u8 as f64,
            ];
        }
        // The wire registries are one-based and the audio manifest is not.
        // Missing sound classes retain an invalid sentinel, preserving silent
        // optional resources. The frame adapter performs only checked numeric
        // lookup into these tables, including sparse class and weapon ids.
        let actor_classes = defs.registry.classes.iter().map(|name| classes.get(name).copied().unwrap_or(usize::MAX)).collect();
        let weapon_classes = defs.registry.weapons.iter().map(|name| classes.get(name).copied().unwrap_or(usize::MAX)).collect();
        // Combat definitions use their own one-based registry, independent
        // of weapon ids. Terminals carry this id after the projectile retires.
        let combat_classes = std::iter::once(usize::MAX).chain(defs.registry.definitions().map(|(name,def)|classes.get(text(def.get("class"))).or_else(||classes.get(name)).copied().unwrap_or(usize::MAX))).collect();
        let item_timers = std::iter::once(None).chain(defs.registry.definitions().map(|(_, def)| {
            (text(def.get("base")) == "mine")
                .then(|| def.get("LifeSpan").and_then(Value::as_f64))
                .flatten()
                .filter(|span| span.is_finite() && *span > 0.)
        })).collect();
        let mut turret_fire = vec![usize::MAX; defs.registry.combat.len() + defs.registry.deployed.len() + 1];
        for (_, item) in defs.registry.definitions() {
            match text(item.get("base")) {
                "portableturret" => {
                    let Some(gun) = item.get(bfe_content::battle::DEPLOYED_KEY).and_then(|d| d.get("weapon")) else { continue };
                    let (Some(round), Some(&class)) = (gun.get("ordnance"), classes.get(text(gun.get("class")))) else { continue };
                    if let Some(at) = defs.registry.definitions().position(|(_, d)| d.same(round)) {
                        turret_fire[at + 1] = class;
                    }
                }
                "droid" => {
                    for gun in bfe_sim::world::admit::rows::recon::droid_guns(item)
                        .and_then(Value::as_array)
                        .unwrap_or_default()
                    {
                        let (Some(round), Some(&class)) = (gun.get("ordnance"), classes.get(text(gun.get("class")))) else { continue };
                        if let Some(at) = defs.registry.definitions().position(|(_, d)| d.same(round)) {
                            // A round soldiers fire too is heard from their weapon.
                            if !defs.weapons.iter().any(|w| w.record.get("ordnance").is_some_and(|o| o.same(round))) {
                                turret_fire[at + 1] = class;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // SoundControl.post reads mission-authored VO by listener/owner side.
        // Resolve those names at admission; live summaries supply only facts.
        let mut sides = ["", "", ""];
        for (team, side) in sides.iter_mut().enumerate().skip(1) {
            let class = content.content.battle.world.get("mission").and_then(|m|m.get("teams")).and_then(|t|t.get(&team.to_string())).and_then(|t|t.get("classes")).and_then(|c|c.at(0)).and_then(|c|c.at(0)).and_then(Value::as_str).unwrap_or("");
            *side = match class.split('_').next().unwrap_or("") { "rep"=>"Rep", "cis"=>"Cis", "all"=>"All", "imp"=>"Imp", _=>"" };
        }
        let objectives: Vec<&str> = content.content.battle.props.as_ref()
            .and_then(|props| props.get("instances")).and_then(Value::as_array).unwrap_or(&[]).iter()
            .filter_map(|instance| instance.get("post").and_then(Value::as_str)).filter(|post| !post.is_empty()).collect();
        let mut posts = Vec::new();
        let mut post_building = Vec::new();
        for (slot,name) in defs.registry.posts.iter().enumerate() {
            let meta = world.and_then(|w|w.get("posts")).and_then(|p|p.get(name));
            let mut row = [-1.;post::STRIDE]; row[post::ID]=slot as f64;
            let class_id=classes.get(meta.and_then(|m|m.get("class")).and_then(Value::as_str).unwrap_or("com_bldg_controlzone")).copied();
            row[post::CLASS]=class_id.map_or(-1.,|id|id as f64);
            // SceneSounds.posts: the owner side's AmbientSound loop ("rep com_blg_commandpost_goodie").
            for (team,at) in [(1,post::AMBIENT1),(2,post::AMBIENT2)] {
                let ambient=match sides[team] { "Rep"=>class::AMBIENT_REP, "Cis"=>class::AMBIENT_CIS, "All"=>class::AMBIENT_ALL, "Imp"=>class::AMBIENT_IMP, _=>continue };
                row[at]=class_id.and_then(|id|class_rows.get(id)).map_or(-1.,|r|r[ambient]);
            }
            row[post::PRESENT]=0.; row[post::ACTIVE]=0.; row[post::BUILDING_ALIVE]=1.;
            for k in 0..3 { row[post::X+k]=meta.and_then(|m|m.get("position")).and_then(|p|p.at(k)).map_or(0.,|v|number(Some(v))); }
            for listener in 1..=2 { for owner in 1..=2 {
                for (base,suffix) in [(post::INFO11,"Info"),(post::CAPTURE11,"Capture"),(post::LOST11,"Lost")] {
                    let key=format!("VO_{}_{}{}",sides[listener],sides[owner],suffix);
                    row[base+(listener-1)*2+owner-1]=resolve(meta.and_then(|m|m.get("vo")).and_then(|v|v.get(&key)));
                }
            }}
            posts.push((slot+1,row));
            post_building.push(!name.starts_with('#') && objectives.contains(&name.as_str()));
        }
        // LiveObjects.buildings, in the order a "serve" record
        // counts them: each building's sound class, where it stands
        // (`setFromMatrixPosition`) and whether it is a supply station (a
        // PowerupStation, the only building with `serve`). A class the
        // manifest lacks stays silent.
        let instances = content.content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array).unwrap_or(&[]);
        let stations = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle)
            .into_iter()
            .map(|source| {
                let desc = &instances[source];
                let class = classes.get(text(desc.get("class"))).copied().unwrap_or(usize::MAX);
                (
                    class,
                    std::array::from_fn(|axis| number(desc.get("matrix").and_then(|m| m.at(12 + axis)))),
                    text(desc.get("base")) == "powerupstation",
                )
            })
            .collect();
        let streams = super::stream_assets::Assets::prepare(&mut runtime.phase.streams, segments, variants);
        Ok(Self {
            runtime,
            output,
            actor_classes,
            weapon_classes,
            combat_classes,
            item_timers,
            turret_fire,
            combat_count: defs.registry.combat.len(),
            deployed: defs.registry.deployed.iter().map(|(path, _)| path.clone()).collect(),
            stations,
            posts,
            post_building,
            voice_segments,
            prediction_weapons,
            actor_limits,
            swbf2_hero_classes: Vec::new(),
            music,
            streams,
            enhanced,
            enhanced_base,
            headphones,
            sound_names,
            spaces,
            space_boxes,
            water_level: f64::NEG_INFINITY,
            shown_water: None,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_unreadable_sound_file_is_named_as_damaged_sound_data() {
        let index = br#"{"missions":{"hill":"quilt"},"maps":{"loom":"quilt"}}"#;
        let good = br#"{"sublevel":"quilt","objects":[]}"#;
        let files = |index: &'static [u8], manifest: Option<Vec<u8>>| {
            move |path: &str| -> Result<Vec<u8>, String> {
                match path {
                    "audio/index.json" => Ok(index.to_vec()),
                    "audio/quilt/sound.json" => manifest.clone().ok_or_else(|| format!("missing {path}")),
                    _ => Err(format!("missing {path}")),
                }
            }
        };
        let (level, _) = read_manifest(files(index, Some(good.to_vec())), "hill", "loom").unwrap();
        assert_eq!(level, "quilt");
        // Zero-length, cut in half, the right size of zeros (an unflushed write after a power cut), missing.
        let manifest = format!("{DAMAGED_SOUND_DATA}: audio/quilt/sound.json: ");
        for bytes in [Some(Vec::new()), Some(good[..good.len() / 2].to_vec()), Some(vec![0; good.len()]), None] {
            let error = read_manifest(files(index, bytes.clone()), "hill", "loom").unwrap_err();
            assert!(error.starts_with(&manifest), "{bytes:?}: {error}");
        }
        let index_error = format!("{DAMAGED_SOUND_DATA}: audio/index.json: ");
        for index in [&b""[..], &[0u8; 16][..], &br#"{"missions":{}}"#[..]] {
            let error = read_manifest(files(index, Some(good.to_vec())), "hill", "loom").unwrap_err();
            assert!(error.starts_with(&index_error), "{error}");
        }
    }
    #[test]
    fn tow_stem_strips_only_an_alphanumeric_tail() {
        assert_eq!(tow_stem("all_weap_fly_snowspeeder_reargun"), "all_weap_fly_snowspeeder");
        assert_eq!(tow_stem("plain"), "plain");
        assert_eq!(tow_stem("ends_"), "ends_");
        assert_eq!(tow_stem("a_b-c"), "a_b-c");
    }
    #[test]
    fn property_keys_hash_like_control_resources() {
        assert_eq!(key_hash("0x1064c0a7"), 0x1064c0a7);
        assert_eq!(key_hash("FleeSound"), hash("FleeSound"));
        assert_eq!(key_hash("fleesound"), key_hash("FleeSound"));
        assert!(is_hex_key("1064c0a7") && !is_hex_key("0x1064c0a7") && !is_hex_key("FleeSoun"));
        let mut properties = vec![];
        set_property(&mut properties, 1, -1.);
        set_property(&mut properties, 2, 4.);
        set_property(&mut properties, 1, 3.);
        assert_eq!(properties, vec![(1, 3.), (2, 4.)]);
    }

    #[test]
    fn parameter_graphs_list_imports_all_engine_curves_and_keeps_released_single_graph() {
        let speed = key("Speed");
        let accel = key("Acceleration");
        let health = key("Health");
        let turn_off = key("TurnOffTime");
        let gain = key("Gain");
        let pitch = key("Pitch");
        let json_text = format!(
            r#"{{
                "objects": [
                    {{"type": "ParameterGraph", "Name": "0x11111111", "ControlPoint": [[0.0, 0.8], [1.0, 1.6]]}},
                    {{"type": "ParameterGraph", "Name": "0x22222222", "ControlPoint": [[0.0, 0.5], [1.0, 1.0]]}},
                    {{"type": "ParameterGraph", "Name": "0x33333333", "ControlPoint": [[0.0, 0.4], [1.0, 1.0]]}},
                    {{"type": "ParameterGraph", "Name": "0x44444444", "ControlPoint": [[0.0, 1.0], [2.0, 0.4]]}},
                    {{
                        "type": "SoundParameterized",
                        "Name": "0xaaaaaaaa",
                        "Layer.children": [
                            {{
                                "Name": ["0x00000001"],
                                "ParameterGraph": ["{turn_off}", "0x44444444", "{pitch}"],
                                "ParameterGraphs": [
                                    ["{speed}", "0x11111111", "{pitch}"],
                                    ["{accel}", "0x22222222", "{gain}"],
                                    ["{health}", "0x33333333", "{gain}"],
                                    ["{turn_off}", "0x44444444", "{pitch}"]
                                ]
                            }},
                            {{
                                "Name": ["0x00000002"],
                                "ParameterGraph": ["{turn_off}", "0x44444444", "{pitch}"],
                                "ParameterGraphs": []
                            }},
                            {{
                                "Name": ["0x00000003"],
                                "ParameterGraph": ["{speed}", "0x11111111", "{pitch}"]
                            }}
                        ]
                    }}
                ]
            }}"#
        );
        let manifest = bfe_content::json::parse(&json_text).unwrap();
        let data = Data::new(manifest).unwrap();
        let param_obj = data.object("SoundParameterized", "0xaaaaaaaa").unwrap();
        let mut runtime = Runtime::new(1);
        // Import sample 0 + child sound 0 (looping) + parameterized parent sound 1.
        import(&mut runtime, import::SAMPLE, &[0.0, 1.0, 48000.0, 1.0, 1.0]).unwrap();
        import(&mut runtime, import::ENTRY, &[0.0, 1.0, 0.0, 0.0]).unwrap();
        let mut child_snd = [f64::NAN; sound::STRIDE];
        child_snd[sound::KIND] = 1.0;
        child_snd[sound::LOOP] = 1.0;
        child_snd[sound::GAIN] = 1.0;
        child_snd[sound::PITCH] = 1.0;
        child_snd[sound::FIRST] = 0.0;
        child_snd[sound::COUNT] = 1.0;
        import(&mut runtime, import::SOUND, &child_snd).unwrap();
        let mut parent_snd = [f64::NAN; sound::STRIDE];
        parent_snd[sound::KIND] = 3.0;
        parent_snd[sound::FIRST] = 0.0;
        parent_snd[sound::COUNT] = 0.0;
        import(&mut runtime, import::SOUND, &parent_snd).unwrap();

        let mut binding_count = 0usize;
        let mut point_count = 0usize;
        for (layer_name, expected_bindings) in [("0x00000001", 4usize), ("0x00000002", 0), ("0x00000003", 1)] {
            let mut lrow = [f64::NAN; layer::STRIDE];
            lrow[layer::PARENT] = 1.0;
            lrow[layer::SOUND] = 0.0;
            lrow[layer::DELAY] = 0.0;
            lrow[layer::DEVIATION] = 0.0;
            lrow[layer::BINDING_FIRST] = binding_count as f64;
            import_layer_bindings(&data, param_obj, layer_name, &mut runtime, &mut binding_count, &mut point_count)
                .unwrap();
            let got = binding_count - lrow[layer::BINDING_FIRST] as usize;
            assert_eq!(got, expected_bindings, "layer {layer_name} binding count mismatch");
            lrow[layer::BINDING_COUNT] = got as f64;
            import(&mut runtime, import::LAYER, &lrow).unwrap();
        }

        // Verify live engine modulation on layer 0 follows Speed, Acceleration, and Health.
        runtime.phase.started = true;
        runtime.phase.engine.running = true;
        let handle = runtime.phase.parameterized(audio_control::engine::Ask::new(1, 3));
        let mut low = [(1.0, true, true); 7];
        low[0] = (0.0, false, true); // Speed = 0 -> Pitch 0.8
        low[1] = (0.0, false, true); // Acceleration = 0 -> Gain 0.5
        low[2] = (0.0, false, true); // Health = 0 -> Gain 0.4 (total 0.2)
        runtime.phase.inputs(handle, &low, false);
        let v_low = runtime.phase.engine.voices.iter().find(|v| !v.done && v.sound == 0).unwrap();
        assert!((v_low.pitch_scale - 0.8).abs() < 1e-6, "speed=0 pitch_scale {}", v_low.pitch_scale);
        assert!((v_low.gain_scale - 0.2).abs() < 1e-6, "accel=0,health=0 gain_scale {}", v_low.gain_scale);

        let mut high = [(1.0, true, true); 7];
        high[0] = (1.0, false, true); // Speed = 1 -> Pitch 1.6
        high[1] = (1.0, false, true); // Acceleration = 1 -> Gain 1.0
        high[2] = (1.0, false, true); // Health = 1 -> Gain 1.0
        runtime.phase.inputs(handle, &high, false);
        let v_high = runtime.phase.engine.voices.iter().find(|v| !v.done && v.sound == 0).unwrap();
        assert!((v_high.pitch_scale - 1.6).abs() < 1e-6, "speed=1 pitch_scale {}", v_high.pitch_scale);
        assert!((v_high.gain_scale - 1.0).abs() < 1e-6, "accel=1,health=1 gain_scale {}", v_high.gain_scale);
    }

    #[test]
    fn low_reinforcements_vo_reads_mission_override_and_default_rows() {
        let mut names = BTreeMap::new();
        names.insert(key("synth_t1_defeat"), 8);
        names.insert(key("synth_t1_victory"), 9);
        names.insert(key("synth_t2_defeat"), 10);
        names.insert(key("synth_t2_victory"), 11);

        let manifest = bfe_content::json::parse(
            r#"{
                "lowReinforcementsVo": [
                    [1, 0.1, "synth_t1_defeat", true, 1],
                    [2, 0.1, "synth_t1_victory", true, 1],
                    [2, 0.1, "synth_t2_defeat", true, 2],
                    [1, 0.1, "synth_t2_victory", true, 2]
                ],
                "lowReinforcementsVoByMission": {
                    "alt_swapped": [
                        [2, 15, "synth_t1_defeat", false, 2]
                    ],
                    "alt_empty": []
                }
            }"#,
        )
        .unwrap();

        let mut rt_default = Runtime::new(1);
        import_low_reinforcements_vo(Some(&manifest), "base_mission", &names, &mut rt_default);
        assert_eq!(rt_default.phase.director.low_reinforcements.len(), 4);
        assert_eq!(rt_default.phase.director.low_reinforcements[1].watched_team, 2);
        assert_eq!(rt_default.phase.director.low_reinforcements[1].listener_team, 1);
        assert_eq!(rt_default.phase.director.low_reinforcements[1].sound, 9);

        let mut rt_swapped = Runtime::new(1);
        import_low_reinforcements_vo(Some(&manifest), "alt_swapped", &names, &mut rt_swapped);
        assert_eq!(rt_swapped.phase.director.low_reinforcements.len(), 1);
        assert!(!rt_swapped.phase.director.low_reinforcements[0].is_fraction);
        assert_eq!(rt_swapped.phase.director.low_reinforcements[0].threshold, 15.0);
        assert_eq!(rt_swapped.phase.director.low_reinforcements[0].listener_team, 2);

        let mut rt_empty = Runtime::new(1);
        import_low_reinforcements_vo(Some(&manifest), "alt_empty", &names, &mut rt_empty);
        assert!(rt_empty.phase.director.low_reinforcements.is_empty(), "empty per-mission override must suppress default rules");

        let legacy = bfe_content::json::parse(r#"{"bleeding": []}"#).unwrap();
        let mut rt_legacy = Runtime::new(1);
        import_low_reinforcements_vo(Some(&legacy), "base_mission", &names, &mut rt_legacy);
        assert!(rt_legacy.phase.director.low_reinforcements.is_empty());
    }
}
