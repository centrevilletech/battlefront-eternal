//! 2005 (`GameFamily::Swbf2`) sound manifest, bank, stream, combo, and region loader.
//! Kept beside `sound_data.rs` so the 2004 preparation path stays completely unchanged.

use super::sound_data::{hash, key_hash, Prepared, SpaceBox, Swbf2HeroAudioClass};
use audio::output::Output;
use audio_control::acoustics::Room;
use audio_control::engine::NONE;
use audio_control::layout::*;
use audio_control::runtime::Runtime;
use audio_control::swbf2::ambience::{RegionShape, SpaceAttenuation, SpacePreset, SpaceRegion, TriggerRegion};
use audio_control::swbf2::vehicles::{BoostCue, BuildingEmitter, ProximityBinding};
use audio_control::swbf2::{
    zero_hash, ComboSoundSet, ComboSoundTrigger, ComboStateSounds, SoundParam, Swbf2Class, VoRule,
};
use bfe_content::{Object, Value};
use bfe_content_native::{textures::Library, BattleContent};
use bfe_family::GameFamily;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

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
fn is_prefixed_hex(s: &str) -> bool {
    s.len() == 10
        && s.starts_with("0x")
        && s[2..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn parse_prefixed_hex(s: &str) -> Option<u32> {
    if is_prefixed_hex(s) {
        u32::from_str_radix(&s[2..], 16).ok()
    } else {
        None
    }
}
fn key_u32(s: &str) -> u32 {
    parse_prefixed_hex(s).unwrap_or_else(|| hash(s))
}
fn key(s: &str) -> String {
    if is_prefixed_hex(s) {
        s.into()
    } else {
        format!("0x{:08x}", hash(s))
    }
}
fn hash_hex(s: &str) -> u32 {
    parse_prefixed_hex(s).unwrap_or_else(|| zero_hash(s))
}
/// The 2005 game's options set five of its buses to the bus's own gain times
/// a slider (sound effects, ambience and menu effects times SFX, music times
/// Music, voice-over times Speech, chatter times Battle Speech), and its
/// defaults are SFX 70%, Music 70%, Speech 90%, Battle Speech 100%. Our own
/// sliders stand at 100% by default and scale a category after its bus, so
/// those defaults are part of the bus gains: our 100% plays what the game
/// plays at its defaults, and every saved slider keeps its meaning.
fn stock_default_slider(bus: u32) -> f64 {
    match bus {
        // sound effects, ambience, menu effects: SFX
        0xeceb308a | 0xaebbad4d | 0x82c7f467 => 0.7,
        // music: Music
        0x9f9c4fd4 => 0.7,
        // voice-over: Speech
        0x3b13aa4b => 0.9,
        // chatter (Battle Speech 100%) and the buses no slider reaches
        _ => 1.0,
    }
}
fn parse_raw_hex_or_hash(s: &str) -> u32 {
    if let Some(h) = parse_prefixed_hex(s) {
        h
    } else if is_hex_key(s) {
        u32::from_str_radix(s, 16).unwrap_or_else(|_| zero_hash(s))
    } else {
        zero_hash(s)
    }
}

fn json_nonneg_usize(v: Option<&Value>) -> Option<usize> {
    let n = v.and_then(Value::as_f64)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 && n <= usize::MAX as f64 {
        Some(n as usize)
    } else {
        None
    }
}

fn json_nonneg_int_f64(v: Option<&Value>) -> Option<f64> {
    let n = v.and_then(Value::as_f64)?;
    if n.is_finite() && n >= 0.0 && n.fract() == 0.0 {
        Some(n)
    } else {
        None
    }
}

/// Owned, thread-movable mirror of scalar/array ODF property values so
/// 2005 audio preparation can run off the scene preparation thread.
#[derive(Clone, Debug)]
enum PropValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<PropValue>),
    Object,
}

impl PropValue {
    fn from_value(v: &Value) -> Self {
        match v {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(*n),
            Value::String(s) => Self::Str(s.to_string()),
            Value::Array(items) => Self::Array(items.iter().map(Self::from_value).collect()),
            Value::Object(_) => Self::Object,
        }
    }

    fn truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Number(n) => !(*n == 0.0 || n.is_nan()),
            Self::Str(s) => !s.is_empty(),
            Self::Array(_) | Self::Object => true,
        }
    }

    fn multi_len(&self) -> usize {
        match self {
            Self::Array(items) => items.len(),
            _ => 1,
        }
    }

    fn first(&self) -> Option<&PropValue> {
        match self {
            Self::Array(items) => items.first(),
            other => Some(other),
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn to_number(&self) -> f64 {
        match self {
            Self::Null => 0.0,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Number(n) => *n,
            Self::Str(s) => bfe_content::js::to_number(Some(&Value::str(s.as_str()))),
            Self::Object => f64::NAN,
            Self::Array(items) => match items.len() {
                0 => 0.0,
                1 => match &items[0] {
                    Self::Null => 0.0,
                    Self::Number(n) => {
                        if *n == 0.0 {
                            0.0
                        } else {
                            *n
                        }
                    }
                    Self::Str(s) => bfe_content::js::to_number(Some(&Value::str(s.as_str()))),
                    Self::Array(_) => items[0].to_number(),
                    Self::Bool(_) | Self::Object => f64::NAN,
                },
                _ => f64::NAN,
            },
        }
    }
}

type ClassProps = BTreeMap<String, PropValue>;

#[derive(Clone, Copy)]
enum PropRef<'a> {
    Manifest(&'a Value),
    Odf(&'a PropValue),
}

impl<'a> PropRef<'a> {
    fn first(self) -> Option<Self> {
        match self {
            Self::Manifest(v) => first(Some(v)).map(Self::Manifest),
            Self::Odf(v) => v.first().map(Self::Odf),
        }
    }

    fn text(self) -> &'a str {
        match self {
            Self::Manifest(v) => text(Some(v)),
            Self::Odf(v) => v.as_str().unwrap_or(""),
        }
    }

    fn to_number(self) -> f64 {
        match self {
            Self::Manifest(v) => number(Some(v)),
            Self::Odf(v) => v.to_number(),
        }
    }

    fn multi_len(self) -> usize {
        match self {
            Self::Manifest(v) => v.as_array().map_or(1, |a| a.len()),
            Self::Odf(v) => v.multi_len(),
        }
    }

    fn list(self) -> Vec<Self> {
        match self {
            Self::Manifest(v) => v
                .as_array()
                .map_or_else(|| vec![Self::Manifest(v)], |a| a.iter().map(Self::Manifest).collect()),
            Self::Odf(PropValue::Array(items)) => items.iter().map(Self::Odf).collect(),
            Self::Odf(v) => vec![Self::Odf(v)],
        }
    }
}

fn prop_text(v: Option<PropRef<'_>>) -> &str {
    v.map_or("", PropRef::text)
}

fn prop_first(v: Option<PropRef<'_>>) -> Option<PropRef<'_>> {
    v.and_then(PropRef::first)
}

fn prop_number(v: Option<PropRef<'_>>) -> f64 {
    v.map_or(f64::NAN, PropRef::to_number)
}

fn prop_list(v: Option<PropRef<'_>>) -> Vec<PropRef<'_>> {
    v.map_or_else(Vec::new, PropRef::list)
}

struct SoundNames {
    by_hash: HashMap<u32, usize>,
    other: HashMap<String, usize>,
}

impl SoundNames {
    fn new() -> Self {
        Self { by_hash: HashMap::new(), other: HashMap::new() }
    }

    fn contains(&self, name: &str) -> bool {
        match parse_prefixed_hex(name) {
            Some(h) => self.by_hash.contains_key(&h),
            None => self.other.contains_key(name),
        }
    }

    fn insert(&mut self, name: &str, id: usize) {
        match parse_prefixed_hex(name) {
            Some(h) => {
                self.by_hash.insert(h, id);
            }
            None => {
                self.other.insert(name.to_string(), id);
            }
        }
    }

    fn get_key(&self, raw: &str) -> Option<usize> {
        let h = key_u32(raw);
        self.by_hash.get(&h).copied()
    }
}

struct SoundObject {
    data: Value,
    own: Value,
}

#[derive(Default)]
struct KindTable {
    entries: Vec<(String, usize)>,
    index: HashMap<String, usize>,
}

struct Data {
    manifest: Value,
    objects: Vec<SoundObject>,
    kinds: BTreeMap<String, KindTable>,
}

impl Data {
    fn new(manifest: Value) -> Result<Self, String> {
        let mut data = Self { manifest, objects: vec![], kinds: BTreeMap::new() };
        for original in data.manifest.get("objects").and_then(Value::as_array).unwrap_or(&[]) {
            let kind = text(original.get("type"));
            let mut resolved = original.clone();
            if kind == "SoundProperties" || kind == "SoundStreamProperties" {
                let inherit = text(original.get("Inherit"));
                let parent = if inherit.is_empty() {
                    None
                } else {
                    data.kinds
                        .get(kind)
                        .and_then(|table| table.index.get(inherit).map(|&pos| &data.objects[table.entries[pos].1]))
                };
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
            let names = names
                .and_then(Value::as_array)
                .map_or_else(|| names.into_iter().collect::<Vec<_>>(), |a| a.iter().collect());
            // The game keeps its sounds and its stream sounds in lists in load order and finds a
            // name (a sound to play, or an Inherit parent) by walking a list from its start, so the
            // earliest definition of a name wins. Some banks define a voice line twice (the second
            // time on another side's stream): the game plays the earlier one.
            let first_wins = matches!(kind, "SoundProperties" | "SoundStreamProperties" | "SoundStream");
            let table = data.kinds.entry(kind.into()).or_default();
            for name in names {
                let name = text(Some(name));
                if name.is_empty() {
                    continue;
                }
                if let Some(&pos) = table.index.get(name) {
                    if !first_wins {
                        table.entries[pos].1 = id;
                    }
                } else {
                    let pos = table.entries.len();
                    let owned: String = name.into();
                    table.entries.push((owned.clone(), id));
                    table.index.insert(owned, pos);
                }
            }
        }
        Ok(data)
    }

    fn object(&self, kind: &str, name: &str) -> Option<&Value> {
        let name = key(name);
        self.kinds
            .get(kind)
            .and_then(|table| table.index.get(name.as_str()).map(|&pos| &self.objects[table.entries[pos].1].data))
    }

    fn table(&self, kind: &str) -> &[(String, usize)] {
        self.kinds.get(kind).map_or(&[], |table| table.entries.as_slice())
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

fn sound_id_from_str(names: &SoundNames, raw: &str) -> f64 {
    let name = raw.split_whitespace().next().unwrap_or("");
    if name.is_empty() {
        -1.
    } else {
        names.get_key(name).map_or(-1., |id| id as f64)
    }
}

fn sound_id(names: &SoundNames, v: Option<&Value>) -> f64 {
    sound_id_from_str(names, text(first(v)))
}

fn sound_id_prop(names: &SoundNames, v: Option<PropRef<'_>>) -> f64 {
    sound_id_from_str(names, prop_text(prop_first(v)))
}

fn resolve_segment(
    segment_ids: &HashMap<(usize, String), usize>,
    stream_group_peers: &[Vec<usize>],
    stream_id: usize,
    seg_key: &str,
) -> Option<usize> {
    if let Some(&id) = segment_ids.get(&(stream_id, seg_key.to_string())) {
        return Some(id);
    }
    if let Some(peers) = stream_group_peers.get(stream_id) {
        for &peer in peers {
            if let Some(&id) = segment_ids.get(&(peer, seg_key.to_string())) {
                return Some(id);
            }
        }
    }
    None
}

fn resolve_trigger_region_sound(
    data: &Data,
    names: &SoundNames,
    region_name: &str,
    team_sides: &[&str; 3],
) -> usize {
    let Some(region) = data.object("Region", region_name) else {
        return NONE;
    };
    let mut group_names: Vec<&str> = Vec::new();
    for field_name in ["Groups", "Group"] {
        if let Some(val) = region.get(field_name) {
            if let Some(arr) = val.as_array() {
                for item in arr {
                    let s = text(Some(item));
                    if !s.is_empty() && !group_names.contains(&s) {
                        group_names.push(s);
                    }
                }
            } else {
                let s = text(Some(val));
                if !s.is_empty() && !group_names.contains(&s) {
                    group_names.push(s);
                }
            }
        }
    }
    if group_names.is_empty() {
        return NONE;
    }
    let mut faction_keys: Vec<&str> = Vec::with_capacity(6);
    for side in [team_sides[1], team_sides[2]] {
        let fk = match side {
            "All" => "Alliance",
            "Imp" => "Empire",
            "Rep" => "Republic",
            "Cis" => "CIS",
            _ => continue,
        };
        if !faction_keys.contains(&fk) {
            faction_keys.push(fk);
        }
    }
    for fk in ["Republic", "CIS", "Alliance", "Empire"] {
        if !faction_keys.contains(&fk) {
            faction_keys.push(fk);
        }
    }
    let mut best: Option<(f64, usize)> = None;
    for gname in group_names {
        let Some(group) = data.object("Group", gname) else {
            continue;
        };
        let threshold = group
            .get("Reinforcements")
            .map_or(1.0, |v| {
                let n = number(Some(v));
                if n.is_finite() { n } else { 1.0 }
            });
        for &fk in &faction_keys {
            let snd = sound_index(names, group.get(fk));
            if snd != NONE && best.is_none_or(|(best_t, _)| threshold > best_t) {
                best = Some((threshold, snd));
                break;
            }
        }
    }
    best.map_or(NONE, |(_, snd)| snd)
}

fn sound_index(names: &SoundNames, v: Option<&Value>) -> usize {
    let id = sound_id(names, v);
    if id < 0.0 { NONE } else { id as usize }
}

fn sound_index_prop(names: &SoundNames, v: Option<PropRef<'_>>) -> usize {
    let id = sound_id_prop(names, v);
    if id < 0.0 { NONE } else { id as usize }
}

struct ManifestProps<'a> {
    obj: &'a Object,
    lower: HashMap<String, &'a Value>,
}

impl<'a> ManifestProps<'a> {
    fn new(val: &'a Value) -> Option<Self> {
        let obj = val.as_object()?;
        let mut lower = HashMap::with_capacity(obj.len());
        for (k, v) in obj.entries() {
            if v.truthy() {
                lower.entry(k.to_ascii_lowercase()).or_insert(v);
            }
        }
        Some(Self { obj, lower })
    }

    fn get_truthy(&self, exact: &str, lower: &str) -> Option<&'a Value> {
        if let Some(v) = self.obj.get(exact).filter(|v| v.truthy()) {
            return Some(v);
        }
        self.lower.get(lower).copied()
    }
}

struct PropKeyTable {
    by_exact: HashMap<&'static str, (String, Option<String>)>,
}

impl PropKeyTable {
    fn new(names: &[&'static str]) -> Self {
        let mut by_exact = HashMap::with_capacity(names.len());
        for &k in names {
            let lower = k.to_ascii_lowercase();
            let hex = (!is_hex_key(k)).then(|| format!("{:08x}", zero_hash(k)));
            by_exact.insert(k, (lower, hex));
        }
        Self { by_exact }
    }
}

const KNOWN_CLASS_PROPS: &[&str] = &[
    "FireSound",
    "ReloadSound",
    "OverheatSound",
    "ChargeSound",
    "FireLoopSound",
    "FireEmptySound",
    "WeaponChangeSound",
    "JumpSound",
    "LandSound",
    "RollSound",
    "SquatSound",
    "ProneSound",
    "StandSound",
    "ClothingRustleSound",
    "HurtSound",
    "DeathSound",
    "EngineSound",
    "TurnOnSound",
    "TurningOffSound",
    "TurnOffSound",
    "TakeoffSound",
    "TurretActivateSound",
    "TurretDeactivateSound",
    "TurretYawSound",
    "TurretPitchSound",
    "CollisionSound",
    "CollisionOtherSound",
    "CollisionWaterSound",
    "SoundProperty",
    "PowerupSound",
    "OrdnanceSound",
    "AmbientSound",
    "Ambient2Sound",
    "TickSound",
    "HydraulicSound",
    "FootstepSound0",
    "FootstepSound1",
    "FootstepSound2",
    "FootstepSound3",
    "FootstepSound4",
    "FootstepSound5",
    "Footstep0Sound",
    "Footstep1Sound",
    "Footstep2Sound",
    "0x1064c0a7",
    "0x10a991e4",
    "VehicleCollisionSound",
    "DischargeSound",
    "DisputeSound",
    "CapturedSound",
    "LostSound",
    "7d2c2fa2",
    "WindUpSound",
    "205b8d59",
    "WindDownSound",
    "fc64a1f2",
    "069134e5",
    "97157af6",
    "98157c89",
    "951577d0",
    "96157963",
    "9b158142",
    "9c1582d5",
    "OverheatSoundPitch",
    "ChargeSoundPitch",
    "FireSoundStop",
    "TickSoundPitch",
    "TurnOffTime",
    "FootstepStride",
    "TurretYawSoundPitch",
    "TurretPitchSoundPitch",
    "SoldierMusic",
    "RepMusic",
    "CisMusic",
    "OnSound",
    "HitSound",
    "DeflectSound",
    "BoostSound",
    "TrickSound",
    "FlipSound",
    "Cockpit1stPersonSound",
    "Cockpit3rdPersonSound",
    "WarmUpSound",
    "WarmUpTime",
    "WarmUpSoundStartPitch",
    "WarmUpSoundFadeInTime",
    "WarmUpSoundFadeOutTime",
    "BarrelSound",
    "BarrelSoundFadeInTime",
    "BarrelSoundFadeOutTime",
    "BuildingSound",
    "DamageEffectSound",
    "OpenSound",
    "CloseSound",
    "LockedSound",
    "SndHeroSpawned",
    "SndHeroDefeated",
    "SndHeroKiller",
    "VOUnitType",
    "VOSound",
    "OrdnanceName",
    "ExplosionName",
    "ExplosionDestruct",
    "Explosion",
    "ExplosionExpire",
    "FoleyFXClass",
];

fn lookup_prop_indexed<'a>(
    keys: &PropKeyTable,
    manifest_cls: Option<&ManifestProps<'a>>,
    odf_cls: Option<&'a ClassProps>,
    k: &str,
) -> Option<PropRef<'a>> {
    let lookup_pair = |exact: &str, lower: &str, hex: Option<&str>| -> Option<PropRef<'a>> {
        if let Some(v) = manifest_cls
            .and_then(|m| m.get_truthy(exact, lower))
            .map(PropRef::Manifest)
            .or_else(|| odf_cls.and_then(|o| o.get(lower)).filter(|v| v.truthy()).map(PropRef::Odf))
        {
            return Some(v);
        }
        if let Some(hex) = hex {
            return manifest_cls
                .and_then(|m| m.get_truthy(hex, hex))
                .map(PropRef::Manifest)
                .or_else(|| odf_cls.and_then(|o| o.get(hex)).filter(|v| v.truthy()).map(PropRef::Odf));
        }
        None
    };
    if let Some((lower, hex)) = keys.by_exact.get(k) {
        lookup_pair(k, lower, hex.as_deref())
    } else {
        let lower = k.to_ascii_lowercase();
        let hex = (!is_hex_key(k)).then(|| format!("{:08x}", zero_hash(k)));
        lookup_pair(k, &lower, hex.as_deref())
    }
}

/// For repeated multi-value class keys (`BoostSound`, `VOSound`, `AmbientSound`),
/// prefers whichever source preserves more authored entries.
fn lookup_prop_multi<'a>(
    keys: &PropKeyTable,
    manifest_cls: Option<&ManifestProps<'a>>,
    odf_cls: Option<&'a ClassProps>,
    k: &str,
) -> Option<PropRef<'a>> {
    let m = manifest_cls.and_then(|obj| lookup_prop_indexed(keys, Some(obj), None, k));
    let o = odf_cls.and_then(|obj| lookup_prop_indexed(keys, None, Some(obj), k));
    match (m, o) {
        (Some(mv), Some(ov)) => {
            if ov.multi_len() > mv.multi_len() {
                Some(ov)
            } else {
                Some(mv)
            }
        }
        (Some(mv), None) => Some(mv),
        (None, Some(ov)) => Some(ov),
        (None, None) => None,
    }
}

fn lookup_prop_alias<'a>(
    keys: &PropKeyTable,
    manifest_cls: Option<&ManifestProps<'a>>,
    odf_cls: Option<&'a ClassProps>,
    k: &str,
) -> Option<PropRef<'a>> {
    if let Some(v) = lookup_prop_indexed(keys, manifest_cls, odf_cls, k) {
        return Some(v);
    }
    let aliases: &[&str] = match k {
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
    aliases
        .iter()
        .find_map(|a| lookup_prop_indexed(keys, manifest_cls, odf_cls, a))
}

fn parse_boost_cues(names: &SoundNames, v: Option<PropRef<'_>>) -> Vec<BoostCue> {
    let mut cues = Vec::new();
    for item in prop_list(v) {
        let mut parts = item.text().split_whitespace();
        let Some(snd) = parts.next() else { continue };
        let Some(id) = names.get_key(snd) else { continue };
        let threshold = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.5);
        let dir = parts.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(1);
        cues.push(BoostCue { sound: id, threshold, up: dir != 0 });
    }
    cues
}

fn parse_vo_rules(names: &SoundNames, v: Option<PropRef<'_>>) -> Vec<VoRule> {
    let mut rules = Vec::new();
    for item in prop_list(v) {
        let raw = item.text();
        let mut tokens = raw
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '+'))
            .filter(|s| !s.is_empty());
        let Some(snd) = tokens.next() else { continue };
        let Some(id) = names.get_key(snd) else { continue };
        let Some(event) = tokens.next() else { continue };
        let conds: Vec<u32> = tokens.map(hash).collect();
        match VoRule::try_new(id, hash(event), &conds) {
            Some(rule) => rules.push(rule),
            None => {
                eprintln!(
                    "audio: skipping VOSound rule with more than {} distinct conditions: {raw}",
                    audio_control::swbf2::MAX_VO_CONDITIONS
                );
            }
        }
    }
    rules
}

fn is_hex_key(k: &str) -> bool {
    k.len() == 8 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

fn set_property(
    properties: &mut Vec<(u32, f64)>,
    index: &mut HashMap<u32, usize>,
    key: u32,
    sound: f64,
) {
    if let Some(&pos) = index.get(&key) {
        properties[pos].1 = sound;
    } else {
        let pos = properties.len();
        properties.push((key, sound));
        index.insert(key, pos);
    }
}

fn track_name(
    data: &Data,
    names: &SoundNames,
    tracks: &mut HashMap<String, usize>,
    runtime: &mut Runtime,
    name: &str,
) -> Result<f64, String> {
    if name.is_empty() {
        return Ok(-1.);
    }
    let key_name = name.to_ascii_lowercase();
    if let Some(id) = tracks.get(&key_name) {
        return Ok(*id as f64);
    }
    let id = tracks.len();
    tracks.insert(key_name, id);
    let object = data.object("Music", name);
    let mut row = [f64::NAN; track::STRIDE];
    row[track::STREAM] = if let Some(value) = object.and_then(|o| o.get("SoundStream").or_else(|| o.get("soundstream"))) {
        sound_id(names, Some(value))
    } else {
        sound_id_from_str(names, name)
    };
    let max_play = object
        .and_then(|o| field(o, "MaxPlaybackTime").or_else(|| field(o, "319a9661")))
        .map_or(f64::INFINITY, |v| number(Some(v)));
    for (at, k, alias, default) in [
        (track::MIN_PLAY, "MinPlaybackTime", "6813be83", 0.),
        (track::MIN_IDLE, "MinInactiveTime", "35724887", 0.),
        (track::PRIORITY, "Priority", "", 0.),
        (track::FADE_IN, "FadeInTime", "", 1.),
        (track::FADE_OUT, "FadeOutTime", "", 1.),
    ] {
        row[at] = object
            .and_then(|o| field(o, k).or_else(|| field(o, alias)))
            .map_or(default, |v| number(Some(v)));
    }
    if max_play.is_finite() && row[track::MIN_PLAY] > max_play {
        row[track::MIN_PLAY] = max_play;
    }
    import(runtime, import::TRACK, &row)?;
    if max_play.is_finite() {
        if let Some(swbf2) = runtime.phase.swbf2_mut() {
            swbf2.director.set_track_max_play(id, max_play);
        }
    }
    Ok(id as f64)
}

fn track(
    data: &Data,
    names: &SoundNames,
    tracks: &mut HashMap<String, usize>,
    runtime: &mut Runtime,
    name: Option<&Value>,
) -> Result<f64, String> {
    track_name(data, names, tracks, runtime, text(name))
}

fn parse_shape(s: &str) -> RegionShape {
    if s.eq_ignore_ascii_case("cylinder") {
        RegionShape::Cylinder
    } else if s.eq_ignore_ascii_case("sphere") {
        RegionShape::Sphere
    } else {
        RegionShape::Box
    }
}

fn parse_sound_param(s: &str) -> Option<SoundParam> {
    if s.eq_ignore_ascii_case("Gain") {
        Some(SoundParam::Gain)
    } else if s.eq_ignore_ascii_case("Pitch") {
        Some(SoundParam::Pitch)
    } else if s.eq_ignore_ascii_case("MinDistance") {
        Some(SoundParam::MinDistance)
    } else if s.eq_ignore_ascii_case("MaxDistance") {
        Some(SoundParam::MaxDistance)
    } else if s.eq_ignore_ascii_case("MuteDistance") {
        Some(SoundParam::MuteDistance)
    } else {
        None
    }
}

fn append_repeated_pair(pairs: &mut BTreeMap<String, Vec<PropValue>>, k: &str, v: &Value) {
    if k.is_empty() || v.is_null() {
        return;
    }
    let entry = pairs.entry(k.to_ascii_lowercase()).or_default();
    if let Some(arr) = v.as_array() {
        for item in arr {
            if !item.is_null() {
                entry.push(PropValue::from_value(item));
            }
        }
    } else {
        entry.push(PropValue::from_value(v));
    }
}

fn collapse_pairs(pairs: BTreeMap<String, Vec<PropValue>>) -> ClassProps {
    let mut out = ClassProps::new();
    for (k, mut vals) in pairs {
        let field_val = if vals.len() == 1 {
            vals.pop().unwrap()
        } else {
            PropValue::Array(vals)
        };
        out.insert(k, field_val);
    }
    out
}

/// Builds a merged property map from an ODF class record, preserving repeated
/// `[key, value]` entries from ordered `properties` arrays as arrays.
fn odf_record_to_props(val: &Value) -> Option<ClassProps> {
    let mut pairs: BTreeMap<String, Vec<PropValue>> = BTreeMap::new();
    let mut has_any = false;
    if let Some(props_arr) = val.get("properties").and_then(Value::as_array) {
        for pair in props_arr {
            let k = text(pair.at(0));
            if let Some(v) = pair.at(1) {
                if !k.is_empty() && !v.is_null() {
                    append_repeated_pair(&mut pairs, k, v);
                    has_any = true;
                }
            }
        }
    }
    if let Some(props_obj) = val.get("properties").and_then(Value::as_object) {
        for (k, v) in props_obj.entries() {
            if !pairs.contains_key(&k.to_ascii_lowercase()) {
                append_repeated_pair(&mut pairs, k, v);
                has_any = true;
            }
        }
    }
    if let Some(obj) = val.as_object() {
        for (k, v) in obj.entries() {
            if k == "properties" || k == "settings" {
                continue;
            }
            if !pairs.contains_key(&k.to_ascii_lowercase()) {
                append_repeated_pair(&mut pairs, k, v);
                has_any = true;
            }
        }
    }
    if !has_any {
        return None;
    }
    Some(collapse_pairs(pairs))
}

fn merge_odf_class_props(map: &mut BTreeMap<String, ClassProps>, name: &str, built: ClassProps) {
    if name.is_empty() || built.is_empty() {
        return;
    }
    let key_lower = name.to_ascii_lowercase();
    if let Some(existing) = map.get_mut(&key_lower) {
        // Merge without losing multi-valued arrays from either source.
        for (k, v) in built {
            let replace = match existing.get(&k) {
                None => true,
                Some(prev) => v.multi_len() > prev.multi_len(),
            };
            if replace {
                existing.insert(k, v);
            }
        }
    } else {
        map.insert(key_lower, built);
    }
}

fn insert_odf_class(map: &mut BTreeMap<String, ClassProps>, name: &str, val: &Value) {
    if name.is_empty() {
        return;
    }
    let Some(built) = odf_record_to_props(val) else {
        return;
    };
    merge_odf_class_props(map, name, built);
}

fn strip_class_section_prefix(raw: &str) -> &str {
    let token = raw.split_whitespace().next().unwrap_or("");
    token
        .strip_prefix("wpnc/")
        .or_else(|| token.strip_prefix("ordc/"))
        .or_else(|| token.strip_prefix("entc/"))
        .or_else(|| token.strip_prefix("expc/"))
        .unwrap_or(token)
}

fn is_multi_prop(lower_key: &str) -> bool {
    matches!(lower_key, "boostsound" | "vosound" | "ambientsound")
}

/// Flattens a class and its `base` inheritance chain using pre-indexed section
/// tables (root ahead of children so child properties override parent ones,
/// preserving repeated multi-valued keys such as `BoostSound`, `VOSound`, and
/// `AmbientSound`).
fn flatten_section_class_indexed(
    section_objs: &[(&Object, HashMap<String, &Value>)],
    name: &str,
) -> Option<ClassProps> {
    let find_entry = |n: &str| -> Option<&Value> {
        let mut lower: Option<String> = None;
        for (sec, ci) in section_objs {
            if let Some(exact) = sec.get(n) {
                return Some(exact);
            }
            let key = lower.get_or_insert_with(|| n.to_ascii_lowercase());
            if let Some(&v) = ci.get(key.as_str()) {
                return Some(v);
            }
        }
        None
    };

    let mut chain: Vec<&Value> = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    let mut cursor = Some(name.to_string());
    while let Some(cur) = cursor.take() {
        if chain.len() >= 16 {
            break;
        }
        let low = cur.to_ascii_lowercase();
        if visited.iter().any(|v| v == &low) {
            break;
        }
        visited.push(low);
        let Some(entry) = find_entry(&cur) else {
            break;
        };
        cursor = entry
            .get("base")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty())
            .map(str::to_string);
        chain.push(entry);
    }
    if chain.is_empty() {
        return None;
    }

    let mut pairs: BTreeMap<String, Vec<PropValue>> = BTreeMap::new();
    for entry in chain.into_iter().rev() {
        let mut child_seen: BTreeMap<String, Vec<PropValue>> = BTreeMap::new();
        if let Some(props_arr) = entry.get("properties").and_then(Value::as_array) {
            for pair in props_arr {
                let k = text(pair.at(0));
                if let Some(v) = pair.at(1) {
                    if !k.is_empty() && !v.is_null() {
                        append_repeated_pair(&mut child_seen, k, v);
                    }
                }
            }
        }
        if let Some(props_obj) = entry.get("properties").and_then(Value::as_object) {
            for (k, v) in props_obj.entries() {
                if !k.is_empty() && !v.is_null() {
                    append_repeated_pair(&mut child_seen, k, v);
                }
            }
        }
        for (k, vals) in child_seen {
            if is_multi_prop(&k) {
                pairs.entry(k).or_default().extend(vals);
            } else {
                pairs.insert(k, vals);
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    Some(collapse_pairs(pairs))
}

fn flatten_section_tables(tables: &[Value], map: &mut BTreeMap<String, ClassProps>) {
    for section in ["entc", "wpnc", "ordc", "expc"] {
        let mut section_objs: Vec<(&Object, HashMap<String, &Value>)> = Vec::with_capacity(tables.len());
        let mut names_in_section: Vec<String> = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        for table in tables {
            let Some(sec) = table.get(section).and_then(Value::as_object) else {
                continue;
            };
            let mut ci = HashMap::with_capacity(sec.len());
            for (cname, val) in sec.entries() {
                let low = cname.to_ascii_lowercase();
                ci.entry(low.clone()).or_insert(val);
                if seen_names.insert(low) {
                    names_in_section.push(cname.to_string());
                }
            }
            section_objs.push((sec, ci));
        }
        for cname in &names_in_section {
            if let Some(flat) = flatten_section_class_indexed(&section_objs, cname) {
                merge_odf_class_props(map, cname, flat);
            }
        }
    }
}

/// Extracts all `ParameterGraph` entries from a `SoundParameterized` `Layer.children` node.
/// Prefers the plural `ParameterGraphs` list (including an empty list) when present so the
/// legacy singular `ParameterGraph` key is never imported twice.
fn extract_param_graphs(child: &Value) -> Vec<&Value> {
    if let Some(arr) = child.get("ParameterGraphs").and_then(Value::as_array) {
        return arr.iter().collect();
    }
    let mut out = Vec::new();
    if let Some(val) = child.get("ParameterGraph") {
        if let Some(arr) = val.as_array() {
            if arr.first().is_some_and(|v| v.as_array().is_some()) {
                for entry in arr {
                    out.push(entry);
                }
            } else if !arr.is_empty() {
                out.push(val);
            }
        }
    }
    out
}

/// Loads all prepared `sides/<side>/combos.json` sound triggers into `runtime.phase.swbf2`
/// and returns each combo's state-hash table in authored `StateId` order for wire-driven
/// online saber audio.
fn load_combos(
    library: &Library,
    side_names: &[String],
    names: &SoundNames,
    runtime: &mut Runtime,
) -> HashMap<u32, Vec<u32>> {
    let mut state_tables = HashMap::new();
    let mut loaded_sides = Vec::<String>::new();
    for side_name in side_names
        .iter()
        .map(String::as_str)
        .chain(["all", "cis", "imp", "rep"])
    {
        if side_name.is_empty() || loaded_sides.iter().any(|s| s.eq_ignore_ascii_case(side_name)) {
            continue;
        }
        loaded_sides.push(side_name.to_string());
        let Ok(raw) = library.read(&format!("sides/{side_name}/combos.json")) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(combos_obj) = doc.as_object() else { continue };
        for (combo_key, combo_val) in combos_obj {
            let combo_hash = combo_val
                .get("nameHash")
                .and_then(|v| v.as_str())
                .map(parse_raw_hex_or_hash)
                .unwrap_or_else(|| parse_raw_hex_or_hash(combo_key));
            let mut set = ComboSoundSet { combo_hash, states: Vec::new() };
            let mut state_hashes = Vec::new();
            for state in combo_val.get("states").and_then(|v| v.as_array()).into_iter().flatten() {
                let state_name = state
                    .get("name")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        state
                            .get("values")
                            .and_then(|v| v.as_array())
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                    })
                    .unwrap_or("");
                let state_hash = if !state_name.is_empty() {
                    zero_hash(state_name)
                } else {
                    state.get("hash").and_then(|v| v.as_str()).map(parse_raw_hex_or_hash).unwrap_or(0)
                };
                state_hashes.push(state_hash);
                let mut triggers = Vec::new();
                for child in state.get("children").and_then(|v| v.as_array()).into_iter().flatten() {
                    let is_sound = child
                        .get("key")
                        .and_then(|v| v.as_str())
                        .is_some_and(|k| k.eq_ignore_ascii_case("Sound"));
                    if !is_sound {
                        continue;
                    }
                    let Some(vals) = child.get("values").and_then(|v| v.as_array()) else { continue };
                    let Some(snd_name) = vals.first().and_then(|v| v.as_str()) else { continue };
                    let Some(snd_id) = names.get_key(snd_name) else { continue };
                    // Combo timings authored in 30 fps frames are converted to seconds.
                    let delay_s = match (vals.get(1).and_then(|v| v.as_f64()), vals.get(2).and_then(|v| v.as_str())) {
                        (Some(n), Some(unit)) if unit.eq_ignore_ascii_case("Frames") => (n / 30.0).max(0.0),
                        (Some(n), _) => n.max(0.0),
                        _ => 0.0,
                    };
                    triggers.push(ComboSoundTrigger { sound: snd_id, delay_s });
                }
                if !triggers.is_empty() {
                    set.states.push(ComboStateSounds { state_hash, triggers });
                }
            }
            if !state_hashes.is_empty() {
                state_tables.entry(combo_hash).or_insert(state_hashes);
            }
            if let Some(swbf2) = runtime.phase.swbf2_mut() {
                let idx = swbf2.combos.len();
                swbf2.combos.push(set);
                swbf2.register_combo_hash(combo_hash, idx);
            }
        }
    }
    state_tables
}

struct FxLinkEntry {
    ordnance: Option<String>,
    explosion_name: Option<String>,
    explosion_destruct: Option<String>,
    explosion: Option<String>,
    explosion_expire: Option<String>,
}

struct RawRegion {
    name: String,
    kind: String,
    matrix: [f64; 16],
    size: [f64; 3],
}

struct RawPredictionWeapon {
    class_name: String,
    threshold: f64,
    max_pressed: f64,
    shot_delay: f64,
    launcher: f64,
    strike: f64,
    zoom_first_person: f64,
    channel: usize,
}

struct RawPlacedObject {
    class_name: String,
    name: String,
    pos: [f64; 3],
}

/// Active-mission command post metadata captured from `battle.world["commandPosts"]`.
/// Shared `sound.json["world"]["posts"]` can belong to another game mode of the same bank,
/// so the live battle world's command posts are authoritative for class, position, and VO keys.
struct RawWorldPost {
    name: String,
    class_name: String,
    position: Option<[f64; 3]>,
    props: Vec<(String, String)>,
}

fn parse_world_posts(world: &Value) -> Vec<RawWorldPost> {
    let mut out = Vec::new();
    for cp in world
        .get("commandPosts")
        .and_then(Value::as_array)
        .unwrap_or(&[])
    {
        let name = text(cp.get("name"));
        if name.is_empty() {
            continue;
        }
        let class_name = text(cp.get("class")).to_string();
        let position = cp
            .get("position")
            .map(|p| std::array::from_fn::<f64, 3, _>(|k| number(p.at(k))))
            .filter(|p| p.iter().all(|v| v.is_finite()))
            .or_else(|| {
                cp.get("matrix")
                    .map(|m| std::array::from_fn::<f64, 3, _>(|k| number(m.at(12 + k))))
                    .filter(|p| p.iter().all(|v| v.is_finite()))
            });
        let mut props = Vec::new();
        if let Some(pairs) = cp.get("properties").and_then(Value::as_array) {
            for pair in pairs {
                let k = text(pair.at(0));
                let v = text(pair.at(1));
                if !k.is_empty() && !v.is_empty() {
                    props.push((k.to_string(), v.to_string()));
                }
            }
        }
        out.push(RawWorldPost { name: name.to_string(), class_name, position, props });
    }
    out
}

fn world_post_prop<'a>(post: &'a RawWorldPost, key_name: &str) -> Option<&'a str> {
    let target = zero_hash(key_name);
    post.props
        .iter()
        .rev()
        .find(|(k, _)| parse_raw_hex_or_hash(k) == target)
        .map(|(_, v)| v.as_str())
}

fn side_from_token(token: &str) -> &'static str {
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "rep" | "republic" => "Rep",
        "cis" | "separatist" | "separatists" => "Cis",
        "all" | "alliance" | "rebel" | "rebels" => "All",
        "imp" | "empire" | "imperial" | "imperials" => "Imp",
        _ => "",
    }
}

fn side_for_team(team: Option<&Value>) -> &'static str {
    let Some(team) = team else { return "" };
    if let Some(classes) = team.get("classes").and_then(Value::as_array) {
        for entry in classes {
            let cls = entry.at(0).and_then(Value::as_str).unwrap_or("");
            let side = side_from_token(cls.split('_').next().unwrap_or(""));
            if !side.is_empty() {
                return side;
            }
        }
    }
    let name = text(team.get("name"));
    let direct = side_from_token(name);
    if !direct.is_empty() {
        return direct;
    }
    side_from_token(name.split('_').next().unwrap_or(""))
}

/// Thread-movable snapshot of the in-memory `BattleContent` fields read by 2005
/// sound preparation. Capturing this takes a few milliseconds without disk I/O,
/// allowing bank/stream/manifest loading to run alongside scene display setup.
struct SoundInputs {
    content_root: PathBuf,
    mission: String,
    map: String,
    mission_sound_fallback: Option<String>,
    live_audio_json: Option<String>,
    side_names: Vec<String>,
    team_sides: [&'static str; 3],
    base_odf_classes: BTreeMap<String, ClassProps>,
    map_extra_classes: Vec<(String, ClassProps)>,
    fx_links: HashMap<String, FxLinkEntry>,
    map_regions: Option<Vec<RawRegion>>,
    prediction_weapons_raw: Vec<RawPredictionWeapon>,
    actor_limits: Vec<[f64; 3]>,
    /// Per 1-based class registry id: `(saber_weapon_hash, combo_hash, throw_weapon_hash)`.
    raw_hero_classes: Vec<Option<(u32, u32, u32)>>,
    registry_classes: Vec<String>,
    registry_weapons: Vec<String>,
    registry_combat: Vec<(String, String)>,
    // A 2005 auto turret round's wire definition id and its gun's class.
    registry_turret_guns: Vec<(usize, String)>,
    // The combat registry's size and the deployed definitions' paths after it.
    registry_combat_count: usize,
    registry_deployed: Vec<String>,
    registry_posts: Vec<String>,
    world_posts: Vec<RawWorldPost>,
    objectives: Vec<String>,
    stations_raw: Vec<(String, [f64; 3], bool)>,
    placed_objects: Vec<RawPlacedObject>,
}

fn read_region_value(source: &Value) -> RawRegion {
    RawRegion {
        name: text(source.get("name")).to_string(),
        kind: text(source.get("type")).to_string(),
        matrix: std::array::from_fn(|k| number(source.get("matrix").and_then(|m| m.at(k)))),
        size: std::array::from_fn(|k| number(source.get("size").and_then(|m| m.at(k)))),
    }
}

fn capture_inputs(content: &BattleContent) -> Result<SoundInputs, String> {
    let world = &content.content.battle.world;
    let mission = world
        .get("mission")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let map = world.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let mission_sound_fallback = world
        .get("mission")
        .and_then(|m| m.get("sound"))
        .and_then(|s| s.at(0))
        .and_then(Value::as_str)
        .map(str::to_string);
    let live_audio_json = world
        .get("mission")
        .and_then(|m| m.get("liveAudio"))
        .filter(|v| v.as_object().is_some())
        .map(|v| bfe_content::js::json_stringify(Some(v)));
    let side_names: Vec<String> = content
        .content
        .battle
        .sides
        .iter()
        .map(|s| s.name.clone())
        .collect();

    let defs = content.defs()?;
    let mut base_odf_classes = BTreeMap::new();
    for c in &defs.classes {
        let cname = defs.names.text(c.name);
        insert_odf_class(&mut base_odf_classes, cname, &c.record);
        if let Some(settings) = c.record.get("settings") {
            insert_odf_class(&mut base_odf_classes, cname, settings);
        }
    }
    for w in &defs.weapons {
        let wname = w.class.map_or_else(|| text(w.record.get("class")), |n| defs.names.text(n));
        insert_odf_class(&mut base_odf_classes, wname, &w.record);
    }
    for v in &defs.vehicles {
        let vname = defs.names.text(v.name);
        insert_odf_class(&mut base_odf_classes, vname, &v.record);
        if let Some(settings) = v.record.get("settings") {
            insert_odf_class(&mut base_odf_classes, vname, settings);
        }
        for seat in &v.seats {
            for w in &seat.weapons {
                if let Some(def) = w.get("def") {
                    let wname = text(def.get("class"));
                    insert_odf_class(&mut base_odf_classes, wname, def);
                }
            }
        }
    }
    for p in &defs.props {
        let pname = p.class.map_or_else(|| text(p.record.get("class")), |n| defs.names.text(n));
        insert_odf_class(&mut base_odf_classes, pname, &p.record);
    }
    // Also read raw side units/weapons tables for any non-simulable classes
    // (such as starfighters, turrets, or ship props) that carry sound properties.
    for side in &content.content.battle.sides {
        for obj in [side.units.as_object(), side.weapons.as_object(), side.items.as_object()]
            .into_iter()
            .flatten()
        {
            for (name, val) in obj.entries() {
                insert_odf_class(&mut base_odf_classes, name, val);
                for key in ["weapons", "awardWeapons"] {
                    if let Some(weapons) = val.get(key).and_then(Value::as_array) {
                        for w in weapons {
                            let wname = text(w.get("class"));
                            if !wname.is_empty() {
                                insert_odf_class(&mut base_odf_classes, wname, w);
                            }
                        }
                    }
                }
            }
        }
    }

    let mut map_extra_classes = Vec::new();
    if let Some(classes) = content.content.battle.map_data.get("classes").and_then(Value::as_object) {
        for (name, val) in classes.entries() {
            if !matches!(name, "entc" | "wpnc" | "ordc" | "expc") {
                if let Some(props) = odf_record_to_props(val) {
                    map_extra_classes.push((name.to_string(), props));
                }
            }
        }
    }

    let mut fx_links = HashMap::new();
    if let Some(links) = content.visual_effects().get("links").and_then(Value::as_object) {
        let link_str = |entry: &Value, name: &str| -> Option<String> {
            entry
                .get(name)
                .and_then(|v| first(Some(v)))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        for (k, entry) in links.entries() {
            let low = k.to_ascii_lowercase();
            let parsed = FxLinkEntry {
                ordnance: link_str(entry, "OrdnanceName"),
                explosion_name: link_str(entry, "ExplosionName"),
                explosion_destruct: link_str(entry, "ExplosionDestruct"),
                explosion: link_str(entry, "Explosion"),
                explosion_expire: link_str(entry, "ExplosionExpire"),
            };
            // Keep exact lowercase key if present; otherwise earliest case-insensitive match.
            if k == low {
                fx_links.insert(low, parsed);
            } else {
                fx_links.entry(low).or_insert(parsed);
            }
        }
    }

    let map_regions = content
        .content
        .battle
        .map_data
        .get("regions")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(read_region_value).collect());

    let mut prediction_weapons_raw = Vec::new();
    let mut push_weapon = |record: &Value| {
        prediction_weapons_raw.push(RawPredictionWeapon {
            class_name: text(record.get("class")).to_string(),
            threshold: record.get("HeatThreshold").map_or(1., |v| number(Some(v))),
            max_pressed: bfe_content::odf::num(record.get("MaxPressedTime"), 1.),
            shot_delay: bfe_content::odf::num(record.get("ShotDelay"), 0.),
            launcher: (text(record.get("base")) == "launcher") as u8 as f64,
            strike: record.get("strike").is_some_and(Value::truthy) as u8 as f64,
            zoom_first_person: parse_zoom_first_person(record.get("ZoomFirstPerson")) as u8 as f64,
            channel: bfe_content::odf::num(record.get("channel"), 0.) as usize,
        });
    };
    for def in &defs.weapons {
        push_weapon(&def.record);
    }
    for vehicle in &defs.vehicles {
        if vehicle.registry_id.is_some() {
            for seat in &vehicle.seats {
                for weapon in &seat.weapons {
                    if let Some(def) = weapon.get("def") {
                        push_weapon(def);
                    }
                }
            }
        }
    }
    for prop in &defs.props {
        if text(prop.record.get("base")) == "armedbuilding" {
            if let Some(def) = prop.record.get("weapon") {
                push_weapon(def);
            }
        }
    }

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

    let mut raw_hero_classes = vec![None; defs.registry.classes.len() + 1];
    for c in &defs.classes {
        let Some(id) = c.registry_id else { continue };
        let weapons = c.record.get("weapons").and_then(Value::as_array).unwrap_or(&[]);
        let Some((melee_weapon, binding)) = weapons.iter().find_map(|weapon| {
            weapon
                .get("comboBindings")
                .and_then(Value::as_array)
                .and_then(|list| {
                    list.iter()
                        .find(|b| b.get("mode").and_then(Value::as_str) == Some("melee"))
                        .map(|b| (weapon, b))
                })
        }) else {
            continue;
        };
        let saber_class = text(melee_weapon.get("class"));
        let Some(combo_hash) = binding
            .get("combo")
            .and_then(Value::as_str)
            .and_then(|h| u32::from_str_radix(h, 16).ok())
        else {
            continue;
        };
        if saber_class.is_empty() {
            continue;
        }
        let throw_weapon_hash = weapons
            .iter()
            .find(|w| w.get("base").and_then(Value::as_str) == Some("meleethrow"))
            .and_then(|w| w.get("class").and_then(Value::as_str))
            .map(zero_hash)
            .unwrap_or(0);
        if let Some(slot) = raw_hero_classes.get_mut(id as usize) {
            *slot = Some((zero_hash(saber_class), combo_hash, throw_weapon_hash));
        }
    }

    let registry_classes = defs.registry.classes.clone();
    let registry_weapons = defs.registry.weapons.clone();
    let registry_combat = defs
        .registry
        .definitions()
        .map(|(name, def)| (name.clone(), text(def.get("class")).to_string()))
        .collect();
    let mut registry_turret_guns = Vec::new();
    for (_, item) in defs.registry.deployed.iter().filter(|(_, d)| text(d.get("base")) == "portableturret") {
        let Some(gun) = item.get(bfe_content::battle::DEPLOYED_KEY).and_then(|d| d.get("weapon")) else { continue };
        let Some(round) = gun.get("ordnance") else { continue };
        if let Some(at) = defs.registry.definitions().position(|(_, d)| d.same(round)) {
            registry_turret_guns.push((at + 1, text(gun.get("class")).to_string()));
        }
    }
    let registry_posts = defs.registry.posts.clone();
    let world_posts = parse_world_posts(world);

    let mut team_sides = ["", "", ""];
    for (team, side) in team_sides.iter_mut().enumerate().skip(1) {
        let team_desc = world
            .get("mission")
            .and_then(|m| m.get("teams"))
            .and_then(|t| t.get(&team.to_string()));
        *side = side_for_team(team_desc);
    }

    let instances = content
        .content
        .battle
        .props
        .as_ref()
        .and_then(|p| p.get("instances"))
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    let objectives = instances
        .iter()
        .filter_map(|inst| inst.get("post").and_then(Value::as_str))
        .filter(|post| !post.is_empty())
        .map(str::to_string)
        .collect();
    let stations_raw = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle)
        .into_iter()
        .map(|source| {
            let desc = &instances[source];
            (
                text(desc.get("class")).to_string(),
                std::array::from_fn(|axis| number(desc.get("matrix").and_then(|m| m.at(12 + axis)))),
                text(desc.get("base")) == "powerupstation",
            )
        })
        .collect();

    let placed_list = content
        .content
        .battle
        .map_data
        .get("placedObjects")
        .and_then(Value::as_array)
        .or_else(|| content.content.battle.map_data.get("instances").and_then(Value::as_array))
        .or_else(|| (!instances.is_empty()).then_some(instances));
    let mut placed_objects = Vec::new();
    if let Some(placed) = placed_list {
        for obj in placed {
            let cls_name = text(obj.get("class").or_else(|| obj.get("type")));
            if cls_name.is_empty() {
                continue;
            }
            let pos: [f64; 3] = if let Some(m) = obj.get("matrix") {
                std::array::from_fn(|axis| number(m.at(12 + axis)))
            } else if let Some(p) = obj.get("position") {
                std::array::from_fn(|axis| number(p.at(axis)))
            } else {
                continue;
            };
            if pos.iter().all(|v| v.is_finite()) {
                placed_objects.push(RawPlacedObject {
                    class_name: cls_name.to_string(),
                    name: text(obj.get("name")).to_string(),
                    pos,
                });
            }
        }
    }

    Ok(SoundInputs {
        content_root: content.textures.root().to_path_buf(),
        mission,
        map,
        mission_sound_fallback,
        live_audio_json,
        side_names,
        team_sides,
        base_odf_classes,
        map_extra_classes,
        fx_links,
        map_regions,
        prediction_weapons_raw,
        actor_limits,
        raw_hero_classes,
        registry_classes,
        registry_weapons,
        registry_combat,
        registry_turret_guns,
        registry_combat_count: defs.registry.combat.len(),
        registry_deployed: defs.registry.deployed.iter().map(|(path, _)| path.clone()).collect(),
        registry_posts,
        world_posts,
        objectives,
        stations_raw,
        placed_objects,
    })
}

struct ParsedStream {
    bin_name: String,
    format: Option<usize>,
    channels: usize,
    substreams: usize,
    interleave: usize,
    segments: Vec<ParsedStreamSegment>,
}

struct ParsedStreamSegment {
    key: String,
    offset_f: f64,
    size: usize,
    frames: f64,
    rate: f64,
}

fn parse_stream_manifest(raw: &[u8], fallback_name: &str) -> Result<ParsedStream, String> {
    let ordered = bfe_content::json::parse_bytes(raw).map_err(|e| e.to_string())?;
    let channels = json_nonneg_usize(ordered.get("channels")).unwrap_or(1);
    let substreams = json_nonneg_usize(ordered.get("substreams")).unwrap_or(1);
    let interleave = json_nonneg_usize(ordered.get("substreamInterleave")).unwrap_or(0);
    if channels == 0 || substreams == 0 || channels.saturating_mul(substreams) > 12 || (substreams > 1 && interleave == 0) {
        return Err("invalid stream channel layout".into());
    }
    let bin_name = ordered
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(fallback_name)
        .to_string();
    let mut segments = Vec::new();
    for (seg_key, entry) in ordered
        .get("segments")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|o| o.entries())
    {
        let offset_f = json_nonneg_int_f64(entry.at(0)).ok_or("invalid stream offset")?;
        let size = json_nonneg_usize(entry.at(1)).ok_or("invalid stream length")?;
        let frames = entry.at(2).and_then(Value::as_f64).unwrap_or(0.0);
        let rate = entry.at(3).and_then(Value::as_f64).ok_or("invalid stream rate")?;
        // Skip zero-length placeholder segments present in some 2005 streams.
        if size == 0 || !frames.is_finite() || frames <= 0.0 {
            continue;
        }
        if !(8000. ..=192000.).contains(&rate) || size > 256 << 20 {
            return Err("stream segment exceeds bounds".into());
        }
        segments.push(ParsedStreamSegment {
            key: seg_key.to_string(),
            offset_f,
            size,
            frames,
            rate,
        });
    }
    let format = json_nonneg_usize(ordered.get("format"));
    Ok(ParsedStream { bin_name, format, channels, substreams, interleave, segments })
}

/// A direct mod preparation owns its sound. Composed overlays omit the voice
/// pairs for any stream they replace, retaining the others from the library.
struct VoicePack {
    folder: String,
    streams: HashSet<String>,
}

struct VoiceStream {
    file: PathBuf,
    lines: HashMap<String, ParsedStreamSegment>,
}

fn is_voice_stream(name: &str) -> bool {
    name.ends_with("_vo") || name.contains("_vo_")
}

impl VoicePack {
    fn open(library: &Library, language: &str) -> Option<Self> {
        if !matches!(language, "de" | "fr") || library.root().join(".prepare-mod.json").exists() {
            return None;
        }
        let folder = format!("audio/voices/{language}");
        let ready = library.path(&format!("{folder}/ready.json")).ok()?;
        let raw = bfe_content::files::read_file(&ready, 64 * 1024).ok()?;
        let manifest: serde_json::Value = serde_json::from_slice(&raw).ok()?;
        if manifest["version"].as_u64()? != 1 {
            return None;
        }
        let streams = manifest["streams"].as_array()?.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
        Some(Self { folder, streams })
    }

    fn stream(&self, library: &Library, name: &str, original: &ParsedStream) -> Option<VoiceStream> {
        if !is_voice_stream(name) || !self.streams.contains(name)
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || original.channels != 1 || original.substreams != 1
        {
            return None;
        }
        let base = format!("{}/{name}", self.folder);
        let index = library.path(&format!("{base}.json")).ok()?;
        let raw = bfe_content::files::read_file(&index, 16 << 20).ok()?;
        let parsed = parse_stream_manifest(&raw, name).ok()?;
        if parsed.bin_name != name || parsed.format != Some(5) || parsed.channels != 1 || parsed.substreams != 1 {
            return None;
        }
        let file = library.path(&format!("{base}.bin")).ok()?;
        let (_, bytes) = bfe_content::files::open_regular(&file, u32::MAX).ok()?;
        let lines = parsed.segments.into_iter().filter(|seg| {
            // A mono Xbox ADPCM block holds 64 frames in 36 bytes.
            seg.size.is_multiple_of(36) && seg.frames <= (seg.size / 36 * 64) as f64
                // Offsets and lengths are nonnegative integers. Every in-file
                // byte position fits in a u32 and is exact in the parsed f64.
                && seg.offset_f + seg.size as f64 <= f64::from(bytes)
        }).map(|seg| (seg.key.clone(), seg)).collect();
        Some(VoiceStream { file, lines })
    }
}

/// Keep the mission's stream and segment order. Translations can omit lines,
/// reorder them, and have different lengths and rates. Enhanced versions are
/// of the original recordings, so use one only for an untranslated line.
fn segment_source<'a>(
    voice: Option<&'a VoiceStream>,
    original: &'a Path,
    segment: &'a ParsedStreamSegment,
    enhanced: Option<&'a serde_json::Value>,
) -> (&'a Path, &'a ParsedStreamSegment, Option<&'a serde_json::Value>) {
    if let Some(voice) = voice {
        if let Some(line) = voice.lines.get(&segment.key) {
            return (&voice.file, line, None);
        }
    }
    (original, segment, enhanced.and_then(|s| s.get(segment.key.as_str())))
}

/// A mission's sound record: its sub-level's `sound.json`, with the mission's own parts over it
/// where the tools wrote them (`<mission>.json`, from tools generation 15). Several maps' missions
/// share a sub-level (the space battles), and its `sound.json` holds the map parts of whichever
/// map was prepared last; a library prepared earlier has no own parts and reads it alone.
fn sound_record(library: &Library, level: &str, mission: &str) -> Result<Value, String> {
    fn parse(raw: &[u8]) -> Result<Value, String> {
        bfe_content::json::parse(std::str::from_utf8(raw).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }
    let mut record = parse(&library.read(&format!("audio/{level}/sound.json"))?)?;
    if let Ok(raw) = library.read(&format!("audio/{level}/{mission}.json")) {
        let own = parse(&raw).map_err(|e| format!("audio/{level}/{mission}.json: {e}"))?;
        if let (Value::Object(shared), Value::Object(own)) = (&mut record, &own) {
            let shared = std::rc::Rc::make_mut(shared);
            for (key, value) in own.entries() {
                shared.set(key.into(), value.clone());
            }
        }
    }
    Ok(record)
}

impl SoundInputs {
    fn build(mut self, language: &str) -> Result<Prepared, String> {
        let library = Library::new(&self.content_root, false, 1, 0)?;
        let index: serde_json::Value =
            serde_json::from_slice(&library.read("audio/index.json")?).map_err(|e| e.to_string())?;
        let level = index["missions"][&self.mission]
            .as_str()
            .or_else(|| index["maps"][&self.map].as_str())
            .or(self.mission_sound_fallback.as_deref())
            .ok_or("battle has no sound bank")?;

        let data = Data::new(sound_record(&library, level, &self.mission)?)?;
        let pcm = library.read(&format!("audio/{level}/bank.bin"))?;

        let mut runtime = Runtime::new_for_family(1, GameFamily::Swbf2);
        let mut output = Output::new(48000., 2, false, false, false, false, cfg!(target_arch = "x86_64"));
        output.reserve_controls(65536);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.layout(
            0,
            None,
            &[Some((-std::f64::consts::FRAC_PI_4, 0.)), Some((std::f64::consts::FRAC_PI_4, 0.))],
            -1,
            -1,
            1.,
        );
        output.volume(1., 0., 0., true);

        // 1. Buses (13 buses in 2005 core hierarchy).
        let mut buses = BTreeMap::new();
        for (name, _) in data.table("Bus") {
            let id = buses.len();
            buses.insert(name.clone(), id);
        }
        for (name, id) in &buses {
            let k = hash_hex(name);
            import(&mut runtime, import::BUS_NAME, &[k as f64, *id as f64])?;
        }
        for (name, id) in data.table("Bus") {
            let o = &data.objects[*id].data;
            let mut row = [f64::NAN; bus::STRIDE];
            row[bus::GAIN] = field(o, "Gain").map_or(1., |v| number(Some(v))) * stock_default_slider(hash_hex(name));
            row[bus::PARENT] = buses
                .get(text(o.get("Parent")))
                .filter(|_| text(o.get("Parent")) != name)
                .map_or(-1., |i| *i as f64);
            row[bus::TARGET] = buses.get(text(o.get("AttenuateBus"))).map_or(-1., |i| *i as f64);
            for (at, k, default) in [
                (bus::AMOUNT, "Attenuation", 0.5),
                (bus::LEAD_IN, "AttenuationLeadIn", 0.5),
                (bus::LEAD_OUT, "AttenuationLeadOut", 0.5),
            ] {
                row[at] = field(o, k).map_or(default, |v| number(Some(v)));
            }
            import(&mut runtime, import::BUS, &row)?;
        }

        // 2. Bank PCM samples.
        let mut samples = HashMap::new();
        if let Some(table) = data.manifest.get("samples").and_then(Value::as_object) {
            samples.reserve(table.len());
            for (name, v) in table.entries() {
                let id = samples.len();
                samples.insert(name.to_string(), id);
                let at = number(v.at(0)) as usize;
                let frames = number(v.at(1)) as usize;
                let rate = number(v.at(2));
                let bytes = pcm
                    .get(
                        at..at
                            .checked_add(frames.checked_mul(2).ok_or("sample length overflow")?)
                            .ok_or("sample length overflow")?,
                    )
                    .ok_or("sample exceeds PCM bank")?;
                let target = output.voices.sample_storage(id, frames, rate.max(8000.));
                let (pairs, _) = bytes.as_chunks::<2>();
                for (to, b) in target.iter_mut().zip(pairs) {
                    *to = i16::from_le_bytes(*b) as f32 / 32768.;
                }
                import(
                    &mut runtime,
                    import::SAMPLE,
                    &[id as f64, frames as f64 / rate, rate.max(8000.), rate / rate.max(8000.), 1.],
                )?;
            }
        }

        // 3. Streams: prefer the live mission script's `OpenAudioStream` and
        // `AudioStreamAppendSegments` declarations when present (avoiding shared
        // sub-level `sound.json` overwrites across game modes), falling back to
        // the baked manifest when absent.
        let live_audio: Option<Value> = self
            .live_audio_json
            .as_deref()
            .and_then(|s| bfe_content::json::parse(s).ok());
        let baked_mission = data.manifest.get("mission");
        let live_streams = live_audio
            .as_ref()
            .and_then(|m| m.get("streams"))
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty());
        let appended_pairs = if live_streams.is_some() {
            live_audio.as_ref().and_then(|m| m.get("appendedStreams")).and_then(Value::as_array)
        } else {
            baked_mission.and_then(|m| m.get("appendedStreams")).and_then(Value::as_array)
        };
        let enhanced_manifest: Option<serde_json::Value> = library
            .read(&format!("audio/enhanced/{level}/manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok());
        let mut variants = Vec::new();
        let mut stream_list: Vec<String> = Vec::new();
        if let Some(calls) = live_streams {
            for call in calls {
                let sname = text(call.at(1));
                if !sname.is_empty() && !stream_list.iter().any(|s| s.eq_ignore_ascii_case(sname)) {
                    stream_list.push(sname.to_string());
                }
            }
        } else {
            for v in data.manifest.get("streams").and_then(Value::as_array).unwrap_or(&[]) {
                let sname = text(Some(v));
                if !sname.is_empty() && !stream_list.iter().any(|s| s.eq_ignore_ascii_case(sname)) {
                    stream_list.push(sname.to_string());
                }
            }
        }
        if let Some(appended) = appended_pairs {
            for pair in appended {
                for idx in [0usize, 1usize] {
                    let sname = text(pair.at(idx));
                    if !sname.is_empty() && !stream_list.iter().any(|s| s.eq_ignore_ascii_case(sname)) {
                        stream_list.push(sname.to_string());
                    }
                }
            }
        }

        let mut stream_ids: HashMap<u32, usize> = HashMap::new();
        let mut segment_ids: HashMap<(usize, String), usize> = HashMap::new();
        let mut segments = Vec::new();
        let mut voice_segments = Vec::new();
        let mission_stream_calls = live_streams
            .or_else(|| baked_mission.and_then(|m| m.get("streams")).and_then(Value::as_array));
        let voices = VoicePack::open(&library, language);
        for name in &stream_list {
            let Ok(raw) = library.read(&format!("audio/streams/{name}.json")) else {
                continue;
            };
            let parsed = parse_stream_manifest(&raw, name)?;
            let id = stream_ids.len();
            stream_ids.insert(key_u32(name), id);
            let slots = mission_stream_calls
                .map_or(0, |calls| {
                    calls
                        .iter()
                        .filter(|call| text(call.at(1)).eq_ignore_ascii_case(name))
                        .count()
                })
                .max(1);
            import(
                &mut runtime,
                import::STREAM,
                &[slots as f64, (parsed.channels * parsed.substreams) as f64],
            )?;
            runtime.phase.swbf2_mut().unwrap().director.bind_stream_group(id, id);

            if parsed.segments.is_empty() {
                continue;
            }
            let is_vo = is_voice_stream(name);
            let voice = voices.as_ref().and_then(|pack| pack.stream(&library, name, &parsed));
            let original = library.path(&format!("audio/streams/{}.bin", parsed.bin_name))?;
            let enh_stream = enhanced_manifest
                .as_ref()
                .and_then(|m| m.get("streams"))
                .and_then(|s| s.get(name.as_str()));
            let chunk = parsed.interleave * parsed.substreams;
            for segment in &parsed.segments {
                let (file, seg, enh_entry) = segment_source(voice.as_ref(), &original, segment, enh_stream);
                let length = if parsed.substreams > 1 && chunk > 0 {
                    seg.size.div_ceil(chunk) * chunk
                } else {
                    seg.size
                };
                let segment = segments.len();
                segment_ids.insert((id, seg.key.clone()), segment);
                let mut row = [-1.; segment::STRIDE];
                row[segment::STREAM] = id as f64;
                row[segment::SAMPLE] = segment as f64;
                row[segment::DURATION] = seg.frames / parsed.substreams as f64 / seg.rate;
                row[segment::CHANNELS] = (parsed.channels * parsed.substreams) as f64;
                if let Some(enh_entry) = enh_entry.filter(|e| !e["fallback"].as_bool().unwrap_or(true)) {
                    let gain_db = enh_entry["playback_db"].as_f64().unwrap_or(0.);
                    let mut first_at = -1.;
                    for (layout, file) in enh_entry["files"].as_object().into_iter().flatten() {
                        let Some(file) = file.as_str() else { continue };
                        let Ok(path) = library.path(&format!("audio/enhanced/{level}/{file}")) else {
                            continue;
                        };
                        let at = variants.len() as f64;
                        variants.push(super::stream_assets::Variant::new(
                            path,
                            gain_db,
                            layout,
                            enh_entry["kind"].as_str(),
                        ));
                        if first_at < 0. {
                            first_at = at;
                        }
                        match layout.as_str() {
                            "stereo" => row[segment::STEREO] = at,
                            "5.1" => row[segment::SURROUND6] = at,
                            "7.1" => row[segment::SURROUND8] = at,
                            _ => {}
                        }
                    }
                    super::stream_assets::add_upmixed_layouts(&mut variants, &mut row,
                        [segment::STEREO, segment::SURROUND6, segment::SURROUND8], enh_entry["kind"].as_str());
                    row[segment::FIRST] = first_at;
                }
                import(&mut runtime, import::SEGMENT, &row)?;
                voice_segments.push(is_vo);
                segments.push(super::stream_assets::Segment {
                    file: file.to_owned(),
                    offset: seg.offset_f as _,
                    length,
                    rate: seg.rate,
                    channels: parsed.channels,
                    substreams: parsed.substreams,
                    interleave: parsed.interleave,
                });
            }
        }

        // Bind logical stream-group sharing for `AudioStreamAppendSegments` and collect
        // peer streams per group so `SegmentList` resolves appended segments across peers.
        let stream_count = stream_ids.len();
        let mut group_of: Vec<usize> = (0..stream_count).collect();
        if let Some(appended) = appended_pairs {
            for pair in appended {
                let target = text(pair.at(0));
                let source = text(pair.at(1));
                if let (Some(&target_id), Some(&source_id)) =
                    (stream_ids.get(&key_u32(target)), stream_ids.get(&key_u32(source)))
                {
                    runtime
                        .phase
                        .swbf2_mut()
                        .unwrap()
                        .director
                        .bind_stream_group(source_id, target_id);
                    if source_id < group_of.len() && target_id < group_of.len() {
                        let src_group = group_of[source_id];
                        let dst_group = group_of[target_id];
                        if src_group != dst_group {
                            for group in &mut group_of {
                                if *group == src_group {
                                    *group = dst_group;
                                }
                            }
                        }
                    }
                }
            }
        }
        let mut stream_group_peers: Vec<Vec<usize>> = vec![Vec::new(); stream_count];
        for (a, &ga) in group_of.iter().enumerate() {
            for (b, &gb) in group_of.iter().enumerate() {
                if b != a && gb == ga {
                    stream_group_peers[a].push(b);
                }
            }
        }

        // Stream segments take the 96 render ids after the bank; non-fallback upscaled
        // bank samples (manifest order) follow them.
        let enhanced_base = samples.len() + 96;
        let mut enhanced = Vec::new();
        if let Some(manifest) = &enhanced_manifest {
            for (name, entry) in manifest["samples"].as_object().into_iter().flatten() {
                let (Some(&index), Some(file)) = (samples.get(name.as_str()), entry["file"].as_str()) else {
                    continue;
                };
                if entry["fallback"].as_bool().unwrap_or(false) {
                    continue;
                }
                let Ok(path) = library.path(&format!("audio/enhanced/{level}/{file}")) else {
                    continue;
                };
                enhanced.push(super::enhanced_audio::Item {
                    index,
                    file: path,
                    gain_db: entry["playback_db"].as_f64().unwrap_or(0.),
                });
            }
        }
        output.voices.reserve_samples(enhanced_base + enhanced.len());
        let headphones = match (
            library.read("audio/hrtf/sadie2_d1_3oa_left.wav"),
            library.read("audio/hrtf/sadie2_d1_3oa_right.wav"),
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

        // 4. Sound objects (Properties, Layered, Parameterized, StreamProperties).
        let mut names = SoundNames::new();
        let mut ids = HashMap::new();
        let mut sounds = Vec::new();
        let mut sound_names: Vec<String> = Vec::new();
        for kind in ["SoundProperties", "SoundLayered", "SoundParameterized", "SoundStreamProperties", "SoundStream"] {
            for (name, object) in data.table(kind) {
                if names.contains(name) {
                    continue;
                }
                let id = *ids.entry(*object).or_insert_with(|| {
                    let id = sounds.len();
                    sounds.push(*object);
                    id
                });
                names.insert(name, id);
                if sound_names.len() <= id {
                    sound_names.resize(id + 1, String::new());
                }
                if sound_names[id].is_empty() {
                    sound_names[id] = name.clone();
                }
                import(&mut runtime, import::NAME, &[hash_hex(name) as f64, id as f64])?;
            }
        }
        let mut parameterized = SoundNames::new();
        for (name, object) in data.table("SoundParameterized") {
            if data
                .object("SoundLayered", text(data.objects[*object].data.get("SoundLayered")))
                .is_none()
            {
                continue;
            }
            let id = *ids.entry(*object).or_insert_with(|| {
                let id = sounds.len();
                sounds.push(*object);
                id
            });
            parameterized.insert(name, id);
        }

        let resolve = |v: Option<&Value>| -> f64 { sound_id(&names, v) };
        let resolve_prop = |v: Option<PropRef<'_>>| -> f64 { sound_id_prop(&names, v) };
        let mut entry_count = 0;
        let mut binding_count = 0;
        let mut point_count = 0;
        let proximity_key = key("Proximity");
        let pitch_key = key("Pitch");
        let gain_key = key("Gain");
        let binding_input_keys: [String; 7] = [
            "Speed",
            "Acceleration",
            "Health",
            "TurnOnTime",
            "TurnOffTime",
            "WindUpTime",
            "WindDownTime",
        ]
        .map(key);

        for (sid, object) in sounds.into_iter().enumerate() {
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
            row[sound::STREAM] = stream_ids
                .get(&key_u32(text(o.get("Stream"))))
                .map_or(-1., |id| *id as f64);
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
            if row[sound::REVERB].is_nan() {
                row[sound::REVERB] = if row[sound::MODE3D] != 0.0 && !row[sound::MODE3D].is_nan() {
                    1.0
                } else {
                    0.0
                };
            }
            row[sound::FIRST] = entry_count as f64;
            if let Some(entries) = o
                .get(if row[sound::KIND] == 4. { "SegmentList" } else { "SampleList" })
                .and_then(Value::as_array)
            {
                for e in entries {
                    let Some(id) = (if row[sound::KIND] == 4. {
                        if row[sound::STREAM] >= 0.0 {
                            resolve_segment(&segment_ids, &stream_group_peers, row[sound::STREAM] as usize, text(e.at(0)))
                        } else {
                            None
                        }
                    } else {
                        samples.get(text(e.at(0))).copied()
                    }) else {
                        continue;
                    };
                    import(
                        &mut runtime,
                        import::ENTRY,
                        &[
                            id as f64,
                            field(e, "1")
                                .map_or_else(|| e.at(1).map_or(1., |v| number(Some(v))), |v| number(Some(v))),
                            e.at(2).map_or(0., |v| number(Some(v))),
                            e.at(3).map_or(0., |v| number(Some(v))),
                        ],
                    )?;
                    entry_count += 1;
                }
            }
            row[sound::COUNT] = entry_count as f64 - row[sound::FIRST];
            import(&mut runtime, import::SOUND, &row)?;
            let group_hash = {
                let g = text(o.get("Group"));
                if g.is_empty() { 0 } else { hash_hex(g) }
            };
            runtime.phase.swbf2_mut().unwrap().sound_groups.push(group_hash);

            let layered = if kind == "SoundParameterized" {
                data.object("SoundLayered", text(o.get("SoundLayered")))
            } else if kind == "SoundLayered" {
                Some(o)
            } else {
                None
            };
            for (layer_idx, source) in layered
                .and_then(|o| o.get("Layer"))
                .and_then(Value::as_array)
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                let mut lrow = [f64::NAN; layer::STRIDE];
                lrow[layer::PARENT] = sid as f64;
                lrow[layer::SOUND] = resolve(source.at(1));
                lrow[layer::DELAY] = source.at(2).map_or(0., |v| number(Some(v)));
                lrow[layer::DEVIATION] = source.at(3).map_or(0., |v| number(Some(v)));
                lrow[layer::BINDING_FIRST] = binding_count as f64;
                if kind == "SoundParameterized" {
                    for child in o.get("Layer.children").and_then(Value::as_array).unwrap_or(&[]) {
                        if text(first(child.get("Name"))) != text(source.at(0)) {
                            continue;
                        }
                        for graph in extract_param_graphs(child) {
                            let input = text(graph.at(0));
                            let output_key = text(graph.at(2));
                            let points_arr = data
                                .object("ParameterGraph", text(graph.at(1)))
                                .and_then(|g| g.get("ControlPoint"))
                                .and_then(Value::as_array)
                                .unwrap_or(&[]);
                            if input == proximity_key {
                                let is_pitch = output_key == pitch_key;
                                let pts: Vec<[f64; 2]> = points_arr
                                    .iter()
                                    .map(|pt| [number(pt.at(0)), number(pt.at(1))])
                                    .collect();
                                let min_dist = graph.at(3).map_or(5.0, |v| number(Some(v)));
                                let max_dist = graph.at(4).map_or(150.0, |v| number(Some(v)));
                                runtime.phase.swbf2_mut().unwrap().vehicles.proximity_bindings.push(ProximityBinding {
                                    sound: sid,
                                    layer: layer_idx,
                                    pitch: is_pitch,
                                    min_dist: if min_dist.is_finite() { min_dist } else { 5.0 },
                                    max_dist: if max_dist.is_finite() { max_dist } else { 150.0 },
                                    points: pts,
                                });
                                continue;
                            }
                            let mut b = [f64::NAN; binding::STRIDE];
                            b[binding::INPUT] = binding_input_keys
                                .iter()
                                .position(|k| k == input)
                                .map_or(-1., |i| i as f64);
                            b[binding::OUTPUT] = if output_key == gain_key {
                                0.
                            } else if output_key == pitch_key {
                                1.
                            } else {
                                -1.
                            };
                            b[binding::FIRST] = point_count as f64;
                            for point in points_arr {
                                import(&mut runtime, import::POINT, &[number(point.at(0)), number(point.at(1))])?;
                                point_count += 1;
                            }
                            b[binding::COUNT] = point_count as f64 - b[binding::FIRST];
                            import(&mut runtime, import::BINDING, &b)?;
                            binding_count += 1;
                        }
                    }
                }
                lrow[layer::BINDING_COUNT] = binding_count as f64 - lrow[layer::BINDING_FIRST];
                import(&mut runtime, import::LAYER, &lrow)?;
            }
        }

        // 5. Load melee combos from `sides/<side>/combos.json`.
        let combo_states = load_combos(&library, &self.side_names, &names, &mut runtime);

        // 6. Merge `sound.json.classes` with resolved ODF classes and sectioned
        // `classes.json` (`entc`, `wpnc`, `ordc`, `expc`) with `base` inheritance flattened.
        let mut class_tables: Vec<Value> = Vec::new();
        if !self.map.is_empty() {
            if let Ok(raw) = library.read(&format!("maps/{}/classes.json", self.map)) {
                if let Ok(parsed) = bfe_content::json::parse_bytes(&raw) {
                    class_tables.push(parsed);
                }
            }
        }
        let mut loaded_sides: Vec<String> = Vec::new();
        for side_name in self
            .side_names
            .iter()
            .map(String::as_str)
            .chain(["all", "cis", "imp", "rep"])
        {
            if side_name.is_empty() || loaded_sides.iter().any(|s| s.eq_ignore_ascii_case(side_name)) {
                continue;
            }
            loaded_sides.push(side_name.to_string());
            if let Ok(raw) = library.read(&format!("sides/{side_name}/classes.json")) {
                if let Ok(parsed) = bfe_content::json::parse_bytes(&raw) {
                    class_tables.push(parsed);
                }
            }
        }
        let mut odf_classes = std::mem::take(&mut self.base_odf_classes);
        flatten_section_tables(&class_tables, &mut odf_classes);
        for (name, props) in std::mem::take(&mut self.map_extra_classes) {
            merge_odf_class_props(&mut odf_classes, &name, props);
        }

        let manifest_classes = data.manifest.get("classes").and_then(Value::as_object);
        let mut all_class_names: Vec<(String, String)> = Vec::new();
        let mut seen_lower = HashSet::<String>::new();
        if let Some(table) = manifest_classes {
            for (name, _) in table.entries() {
                let lower = name.to_ascii_lowercase();
                if seen_lower.insert(lower.clone()) {
                    all_class_names.push((name.to_string(), lower));
                }
            }
        }
        for lower in odf_classes.keys() {
            if seen_lower.insert(lower.clone()) {
                all_class_names.push((lower.clone(), lower.clone()));
            }
        }

        let prop_keys = PropKeyTable::new(KNOWN_CLASS_PROPS);
        let manifest_props: Vec<Option<ManifestProps<'_>>> = all_class_names
            .iter()
            .map(|(name, _)| manifest_classes.and_then(|t| t.get(name)).and_then(ManifestProps::new))
            .collect();

        let mut tracks = HashMap::new();
        let mut classes = HashMap::<String, usize>::with_capacity(all_class_names.len());
        let mut class_rows = Vec::<[f64; class::STRIDE]>::with_capacity(all_class_names.len());
        let mut properties: Vec<(u32, f64)> = Vec::new();
        let mut property_index: HashMap<u32, usize> = HashMap::new();

        for (id, (name, lower)) in all_class_names.iter().enumerate() {
            classes.insert(lower.clone(), id);
            let m_cls = manifest_props[id].as_ref();
            let o_cls = odf_classes.get(lower);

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
                let val = lookup_prop_alias(&prop_keys, m_cls, o_cls, k);
                row[at] = if at == class::ENGINE {
                    let sname = prop_text(prop_first(val)).split_whitespace().next().unwrap_or("");
                    parameterized
                        .get_key(sname)
                        .map_or_else(|| resolve_prop(val), |pid| pid as f64)
                } else {
                    resolve_prop(val)
                };
            }
            let ambient_vals = lookup_prop_multi(&prop_keys, m_cls, o_cls, "AmbientSound");
            let ambient_list = prop_list(ambient_vals);
            for (side, at) in [
                ("Rep", class::AMBIENT_REP),
                ("Cis", class::AMBIENT_CIS),
                ("All", class::AMBIENT_ALL),
                ("Imp", class::AMBIENT_IMP),
            ] {
                row[at] = ambient_list
                    .iter()
                    .find_map(|v| {
                        let mut parts = v.text().split_whitespace();
                        parts
                            .next()
                            .filter(|n| n.eq_ignore_ascii_case(side))
                            .map(|_| parts.next().and_then(|n| names.get_key(n)).map_or(-1., |i| i as f64))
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
                let val = lookup_prop_indexed(&prop_keys, m_cls, o_cls, k);
                row[at] = prop_number(
                    if [class::TURN_OFF_TIME, class::FOOTSTEP_STRIDE, class::FIRE_STOP].contains(&at) {
                        val
                    } else {
                        prop_first(val)
                    },
                );
            }
            import(&mut runtime, import::CLASS, &row)?;
            class_rows.push(row);

            // Populate 2005 per-class extensions.
            let num_or = |k: &str, default: f64| -> f64 {
                let v = prop_number(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, k)));
                if v.is_finite() { v } else { default }
            };
            let soldier_music = {
                let tid = track_name(
                    &data,
                    &names,
                    &mut tracks,
                    &mut runtime,
                    prop_text(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, "SoldierMusic"))),
                )?;
                if tid < 0.0 { NONE } else { tid as usize }
            };
            let rep_music = {
                let tid = track_name(
                    &data,
                    &names,
                    &mut tracks,
                    &mut runtime,
                    prop_text(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, "RepMusic"))),
                )?;
                if tid < 0.0 { NONE } else { tid as usize }
            };
            let cis_music = {
                let tid = track_name(
                    &data,
                    &names,
                    &mut tracks,
                    &mut runtime,
                    prop_text(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, "CisMusic"))),
                )?;
                if tid < 0.0 { NONE } else { tid as usize }
            };
            let swbf2_cls = Swbf2Class {
                saber_turn_on: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "TurnOnSound")),
                saber_turn_off: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "TurnOffSound")),
                saber_on_hum: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "OnSound")),
                saber_hit: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "HitSound")),
                saber_deflect: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "DeflectSound")),
                boost_cues: parse_boost_cues(&names, lookup_prop_multi(&prop_keys, m_cls, o_cls, "BoostSound")),
                trick_sound: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "TrickSound")),
                flip_sound: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "FlipSound")),
                cockpit_1p: sound_index_prop(
                    &names,
                    lookup_prop_indexed(&prop_keys, m_cls, o_cls, "Cockpit1stPersonSound"),
                ),
                cockpit_3p: sound_index_prop(
                    &names,
                    lookup_prop_indexed(&prop_keys, m_cls, o_cls, "Cockpit3rdPersonSound"),
                ),
                warm_up: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "WarmUpSound")),
                warm_up_time: num_or("WarmUpTime", 0.5),
                warm_up_start_pitch: num_or("WarmUpSoundStartPitch", 0.5),
                warm_up_fade_in: num_or("WarmUpSoundFadeInTime", 0.1),
                warm_up_fade_out: num_or("WarmUpSoundFadeOutTime", 0.1),
                barrel: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "BarrelSound")),
                barrel_fade_in: num_or("BarrelSoundFadeInTime", 0.05),
                barrel_fade_out: num_or("BarrelSoundFadeOutTime", 0.1),
                building_sound: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "BuildingSound")),
                damage_effect_sound: sound_index_prop(
                    &names,
                    lookup_prop_indexed(&prop_keys, m_cls, o_cls, "DamageEffectSound"),
                ),
                door_open: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "OpenSound")),
                door_close: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "CloseSound")),
                door_locked: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "LockedSound")),
                soldier_music,
                rep_music,
                cis_music,
                hero_spawned: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "SndHeroSpawned")),
                hero_defeated: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "SndHeroDefeated")),
                hero_killer: sound_index_prop(&names, lookup_prop_indexed(&prop_keys, m_cls, o_cls, "SndHeroKiller")),
                vo_unit_type: num_or("VOUnitType", 0.0).max(0.0) as u32,
                vo_rules: parse_vo_rules(&names, lookup_prop_multi(&prop_keys, m_cls, o_cls, "VOSound")),
                ordnance_class: NONE,
                explosion_class: NONE,
                expire_explosion_class: NONE,
                destruct_explosion_class: NONE,
            };
            let swbf2 = runtime.phase.swbf2_mut().unwrap();
            swbf2.classes.push(swbf2_cls);
            swbf2.register_class_hash(zero_hash(name), id);

            // Register raw property-hash chatter table for any class properties present.
            properties.clear();
            property_index.clear();
            if let Some(o_props) = o_cls {
                for (k, v) in o_props {
                    if !is_hex_key(k) {
                        set_property(&mut properties, &mut property_index, key_hash(k), resolve_prop(Some(PropRef::Odf(v))));
                    }
                }
                for (k, v) in o_props {
                    if is_hex_key(k) {
                        let hk = u32::from_str_radix(k, 16).unwrap_or_default();
                        if property_index.get(&hk).map_or(-1., |&pos| properties[pos].1) < 0. {
                            set_property(&mut properties, &mut property_index, hk, resolve_prop(Some(PropRef::Odf(v))));
                        }
                    }
                }
            }
            if let Some(m_props) = m_cls {
                for (k, v) in m_props.obj.entries() {
                    if !is_hex_key(k) {
                        set_property(&mut properties, &mut property_index, key_hash(k), resolve(Some(v)));
                    }
                }
                for (k, v) in m_props.obj.entries() {
                    if is_hex_key(k) {
                        let hk = u32::from_str_radix(k, 16).unwrap_or_default();
                        if property_index.get(&hk).map_or(-1., |&pos| properties[pos].1) < 0. {
                            set_property(&mut properties, &mut property_index, hk, resolve(Some(v)));
                        }
                    }
                }
            }
            for &(pk, ps) in &properties {
                import(&mut runtime, import::PROPERTY, &[id as f64, pk as f64, ps])?;
            }
        }

        // Resolve class-to-class links (weapon -> ordnance -> explosion, entity -> destruction explosion)
        // from `visual_effects()["links"]` and flattened ODF properties once all class indices exist.
        let resolve_class_ref = |raw: &str| -> usize {
            let stripped = strip_class_section_prefix(raw);
            if stripped.is_empty() {
                NONE
            } else {
                classes.get(&stripped.to_ascii_lowercase()).copied().unwrap_or(NONE)
            }
        };
        let resolve_opt_ref = |opt: Option<&String>| -> usize {
            opt.map_or(NONE, |s| resolve_class_ref(s))
        };
        let mut link_key = String::new();
        for (id, (_, lower)) in all_class_names.iter().enumerate() {
            let m_cls = manifest_props[id].as_ref();
            let o_cls = odf_classes.get(lower);
            let prop_ref = |prop: &str| -> usize {
                let s = prop_text(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, prop)));
                if s.is_empty() { NONE } else { resolve_class_ref(s) }
            };
            let first_valid = |candidates: &[usize]| -> usize {
                candidates.iter().copied().find(|&c| c != NONE).unwrap_or(NONE)
            };
            let lookup_link = |buf: &mut String, prefix: &str| -> Option<&FxLinkEntry> {
                buf.clear();
                buf.push_str(prefix);
                buf.push('/');
                buf.push_str(lower);
                self.fx_links.get(buf.as_str())
            };
            let wpnc = lookup_link(&mut link_key, "wpnc");
            let ordc = lookup_link(&mut link_key, "ordc");
            let entc = lookup_link(&mut link_key, "entc");

            let ordnance_class = first_valid(&[
                resolve_opt_ref(wpnc.and_then(|e| e.ordnance.as_ref())),
                prop_ref("OrdnanceName"),
            ]);
            let explosion_class = first_valid(&[
                resolve_opt_ref(ordc.and_then(|e| e.explosion_name.as_ref())),
                resolve_opt_ref(ordc.and_then(|e| e.explosion_destruct.as_ref())),
                resolve_opt_ref(ordc.and_then(|e| e.explosion.as_ref())),
                resolve_opt_ref(wpnc.and_then(|e| e.explosion_name.as_ref())),
                resolve_opt_ref(wpnc.and_then(|e| e.explosion.as_ref())),
                resolve_opt_ref(entc.and_then(|e| e.explosion_name.as_ref())),
                prop_ref("ExplosionName"),
                prop_ref("ExplosionDestruct"),
                prop_ref("Explosion"),
            ]);
            let expire_explosion_class = first_valid(&[
                resolve_opt_ref(ordc.and_then(|e| e.explosion_expire.as_ref())),
                resolve_opt_ref(wpnc.and_then(|e| e.explosion_expire.as_ref())),
                resolve_opt_ref(entc.and_then(|e| e.explosion_expire.as_ref())),
                prop_ref("ExplosionExpire"),
            ]);
            let destruct_explosion_class = first_valid(&[
                resolve_opt_ref(entc.and_then(|e| e.explosion_destruct.as_ref())),
                resolve_opt_ref(entc.and_then(|e| e.explosion_name.as_ref())),
                prop_ref("ExplosionDestruct"),
                prop_ref("ExplosionName"),
            ]);
            if let Some(cls) = runtime.phase.swbf2_mut().and_then(|s| s.classes.get_mut(id)) {
                cls.ordnance_class = ordnance_class;
                cls.explosion_class = explosion_class;
                cls.expire_explosion_class = expire_explosion_class;
                cls.destruct_explosion_class = destruct_explosion_class;
            }
        }

        // 7. Footstep material boxes and FoleyFX tables (with ODF inheritance fallback).
        let mut materials: Vec<String> = vec!["terrain_foley".into(), "water_foley".into()];
        for b in data
            .manifest
            .get("world")
            .and_then(|w| w.get("materials"))
            .and_then(Value::as_array)
            .unwrap_or(&[])
        {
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
        let class_foley_keys: Vec<(usize, String)> = all_class_names
            .iter()
            .enumerate()
            .filter_map(|(class_id, (_, lower))| {
                let m_cls = manifest_props[class_id].as_ref();
                let o_cls = odf_classes.get(lower);
                let fx_class = prop_text(prop_first(lookup_prop_indexed(&prop_keys, m_cls, o_cls, "FoleyFXClass")));
                (!fx_class.is_empty()).then(|| (class_id, key(fx_class)))
            })
            .collect();
        for (material_id, group_name) in materials.iter().enumerate() {
            let Some(group) = data
                .object("FoleyFXGroup", group_name)
                .or_else(|| data.object("a1c9cbc5", group_name))
            else {
                continue;
            };
            let mut soldier_by_class: HashMap<&str, &Value> = HashMap::new();
            for n in group.get("FoleyFX").and_then(Value::as_array).unwrap_or(&[]) {
                if let Some(entry) = data.object("FoleyFXSoldier", text(n.at(0))) {
                    soldier_by_class.entry(text(entry.get("Class"))).or_insert(entry);
                }
            }
            if soldier_by_class.is_empty() {
                continue;
            }
            for (class_id, fx_class_key) in &class_foley_keys {
                let Some(&entry) = soldier_by_class.get(fx_class_key.as_str()) else {
                    continue;
                };
                let mut row = [-1.; foley::STRIDE];
                row[foley::CLASS] = *class_id as f64;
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

        // 8. Mission music, effects, doppler, parameter scaling, hero flags, low reinforcements.
        let live_or_baked = |k: &str| -> Option<&Value> {
            live_audio
                .as_ref()
                .and_then(|m| m.get(k))
                .filter(|v| match v {
                    Value::Null => false,
                    Value::Array(a) => !a.is_empty(),
                    Value::Object(o) => !o.is_empty(),
                    _ => true,
                })
                .or_else(|| baked_mission.and_then(|m| m.get(k)))
        };
        let mut music = Vec::new();
        for (team, list) in live_or_baked("music")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|o| o.entries())
        {
            let Ok(team) = team.parse::<usize>() else { continue };
            if team > 2 {
                continue;
            }
            for source in list.as_array().unwrap_or(&[]) {
                let id = track(&data, &names, &mut tracks, &mut runtime, source.at(1))?;
                let stage = number(source.at(2));
                let amount = number(source.at(0));
                let is_frac = source.at(3).map_or(0., |v| number(Some(v)));
                let mut row = [0.; music_slot::STRIDE];
                row[music_slot::TEAM] = team as f64;
                row[music_slot::STAGE] = stage;
                row[music_slot::TRACK] = id;
                row[music_slot::AMOUNT] = amount;
                row[music_slot::FRACTION] = is_frac;
                row[music_slot::START] = 1.0;
                music.push(row);
                import(&mut runtime, import::MUSIC_SLOT, &row)?;
                if id >= 0.0 && stage.is_finite() && stage >= 0.0 && amount.is_finite() {
                    runtime.phase.swbf2_mut().unwrap().director.set_stage_slot(
                        team,
                        stage as usize,
                        id as usize,
                        amount,
                        is_frac != 0.0,
                    );
                }
            }
        }
        for (name, value) in live_or_baked("effects")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|o| o.entries())
        {
            import(&mut runtime, import::EFFECT, &[hash(name) as f64, resolve(Some(value))])?;
        }
        if let Some(factor) = live_or_baked("dopplerFactor").and_then(Value::as_f64) {
            runtime.phase.set_doppler_factor(factor);
        }
        if let Some(scaled) = live_or_baked("scaledParameters").and_then(Value::as_array) {
            for entry in scaled {
                let grp = text(entry.at(0));
                let param_name = text(entry.at(1));
                let scale = number(entry.at(2));
                if !grp.is_empty() && scale.is_finite() {
                    if let Some(param) = parse_sound_param(param_name) {
                        runtime.phase.scale_sound_parameter(hash_hex(grp), param, scale);
                    }
                }
            }
        }
        if let Some(val) = live_or_baked("enableHeroMusic").filter(|v| !v.is_null()) {
            runtime.phase.enable_hero_music(val.truthy());
        }
        if let Some(val) = live_or_baked("enableHeroVo").filter(|v| !v.is_null()) {
            runtime.phase.enable_hero_vo(val.truthy());
        }
        let low_reinf_rules = live_audio
            .as_ref()
            .and_then(|m| m.get("lowReinforcementsVo"))
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .or_else(|| {
                baked_mission
                    .and_then(|m| m.get("lowReinforcementsVoByMission"))
                    .and_then(|by_m| by_m.get(&self.mission))
                    .and_then(Value::as_array)
            })
            .or_else(|| baked_mission.and_then(|m| m.get("lowReinforcementsVo")).and_then(Value::as_array));
        if let Some(rules) = low_reinf_rules {
            for r in rules {
                let watched_team = number(r.at(0)) as usize;
                let threshold = number(r.at(1));
                let snd = text(r.at(2));
                let is_frac = r.at(3).is_none_or(|v| number(Some(v)) != 0.0);
                let listener_team = r.at(4).map_or(watched_team, |v| number(Some(v)) as usize);
                if (1..=2).contains(&watched_team)
                    && (1..=2).contains(&listener_team)
                    && !snd.is_empty()
                    && threshold.is_finite()
                {
                    runtime.phase.set_low_reinforcements_vo(
                        watched_team,
                        threshold,
                        hash_hex(snd),
                        is_frac,
                        listener_team,
                    );
                }
            }
        }

        // 9. World static emitters, `soundstream`, `soundspace`, and `soundtrigger` regions.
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

        // Prefer the active map's live `map_data.regions` when present (avoiding stale
        // sub-level regions shared across maps), falling back to `sound.json` `world.regions`.
        let world_regions = world.and_then(|w| w.get("regions")).and_then(Value::as_array);
        let regions: Vec<RawRegion> = match (self.map_regions.take(), world_regions) {
            (Some(mr), _) if !mr.is_empty() => mr,
            (_, Some(wr)) => wr.iter().map(read_region_value).collect(),
            _ => Vec::new(),
        };

        for source in &regions {
            let mut parts = source.name.split_whitespace();
            let Some(tag) = parts.next() else { continue };
            if tag.eq_ignore_ascii_case("soundstream") {
                let name = parts.next().unwrap_or("");
                let mut row = [f64::NAN; region::STRIDE];
                row[region::SOUND] = sound_id_from_str(&names, name);
                for k in 0..3 {
                    row[region::X + k] = source.matrix[12 + k];
                    row[region::SIZE_X + k] = source.size[k];
                }
                // For sphere regions, `size[0]` is the sphere radius; zero out editor defaults on y/z.
                if source.kind.eq_ignore_ascii_case("sphere") {
                    row[region::SIZE_Y] = 0.0;
                    row[region::SIZE_Z] = 0.0;
                }
                row[region::SCALE] = parts.next().map_or(1., |v| v.parse::<f64>().unwrap_or(1.));
                import(&mut runtime, import::REGION, &row)?;
            } else if tag.eq_ignore_ascii_case("soundtrigger") {
                let name = parts.next().unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                if source.matrix.iter().chain(&source.size).all(|v| v.is_finite()) {
                    let shape = parse_shape(&source.kind);
                    let direct = sound_index(&names, Some(&Value::str(name)));
                    let snd = if direct != NONE {
                        direct
                    } else {
                        resolve_trigger_region_sound(&data, &names, name, &self.team_sides)
                    };
                    runtime.phase.swbf2_mut().unwrap().ambience.triggers.push(TriggerRegion {
                        hash: zero_hash(name),
                        matrix: source.matrix,
                        size: source.size,
                        shape,
                        sound: snd,
                        enabled: false,
                        was_active: false,
                        voice: audio_control::engine::SILENT,
                        is_stream: false,
                        retry: Default::default(),
                    });
                }
            }
        }

        // 10. Interior sound spaces (`space` I3DL2 presets, box/cylinder/sphere regions, neighbor attenuation).
        let room_of = |space: Option<&Value>| -> (f64, [f64; room::STRIDE], Room, u32) {
            let preset = space
                .and_then(|s| s.get("I3DL2ReverbPreset"))
                .and_then(Value::as_str)
                .and_then(|name| data.object("I3DL2ReverbPreset", name));
            let send = space.and_then(|s| field(s, "RoomGain")).map_or(0., |v| number(Some(v)));
            let mut r_row = [f64::NAN; room::STRIDE];
            for (at, k, default) in [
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
                r_row[at] = preset.and_then(|p| field(p, k)).map_or(default, |v| number(Some(v)));
            }
            r_row[room::ROOM_HF] = r_row[room::ROOM_HF].max(0.001);
            let diff = r_row[room::DIFFUSION];
            r_row[room::DIFFUSION] = (if diff > 1.0 { diff / 100.0 } else { diff }).clamp(0., 1.);
            r_row[room::DENSITY] = 1.;
            let mask = if preset.is_some() { 2047 } else { 1 };
            r_row[room::MASK] = mask as f64;
            let room = Room {
                room: r_row[room::ROOM],
                room_hf: r_row[room::ROOM_HF],
                decay: r_row[room::DECAY],
                hf_ratio: r_row[room::HF_RATIO],
                reflections: r_row[room::REFLECTIONS],
                refl_delay: r_row[room::REFL_DELAY],
                reverb: r_row[room::REVERB],
                reverb_delay: r_row[room::REVERB_DELAY],
                diffusion: r_row[room::DIFFUSION],
                density: r_row[room::DENSITY],
                hf_reference: r_row[room::HF_REFERENCE],
            };
            (send, r_row, room, mask)
        };

        let mut spaces = Vec::new();
        let mut space_ids = HashMap::new();
        let mut space_objects: Vec<(usize, &Value)> = Vec::new();
        for (name, id) in data.table("space") {
            let sid = *space_ids.entry(key_u32(name)).or_insert(spaces.len());
            let obj = &data.objects[*id].data;
            let (send, row, room, mask) = room_of(Some(obj));
            if sid == spaces.len() {
                spaces.push((send, row));
                runtime.phase.swbf2_mut().unwrap().ambience.spaces.push(SpacePreset {
                    hash: hash_hex(name),
                    send,
                    room,
                    mask,
                });
                space_objects.push((sid, obj));
            }
        }
        // Parse neighbor space attenuation entries (`148f0d58` -> `Space` / `3553e285`) when exported.
        for (from_sid, obj) in space_objects {
            for att_key in ["SpaceAttenuations", "148f0d58"] {
                if let Some(list) = obj.get(att_key).and_then(Value::as_array) {
                    for item in list {
                        let target_name = text(item.at(0));
                        let gain = number(item.at(1));
                        if !target_name.is_empty() && gain.is_finite() {
                            if let Some(&to_sid) = space_ids.get(&key_u32(target_name)) {
                                runtime.phase.swbf2_mut().unwrap().ambience.attenuations.push(SpaceAttenuation {
                                    from_space: from_sid,
                                    to_space: to_sid,
                                    gain,
                                });
                            }
                        }
                    }
                }
            }
        }

        let mut space_boxes = Vec::new();
        for source in &regions {
            let mut parts = source.name.split_whitespace();
            if !parts.next().is_some_and(|s| s.eq_ignore_ascii_case("soundspace")) {
                continue;
            }
            let Some(&space) = space_ids.get(&key_u32(parts.next().unwrap_or(""))) else { continue };
            if source.matrix.iter().chain(&source.size).all(|v| v.is_finite()) {
                let shape = parse_shape(&source.kind);
                space_boxes.push(SpaceBox { matrix: source.matrix, size: source.size, space });
                runtime.phase.swbf2_mut().unwrap().ambience.space_regions.push(SpaceRegion {
                    matrix: source.matrix,
                    size: source.size,
                    shape,
                    space,
                });
            }
        }
        let (_, dry_row, dry_room, dry_mask) = room_of(None);
        runtime.phase.swbf2_mut().unwrap().ambience.dry = SpacePreset {
            hash: 0,
            send: 0.0,
            room: dry_room,
            mask: dry_mask,
        };
        import(&mut runtime, import::ROOM, &dry_row)?;

        // 11. Global runtime config (2005 pause & scoreboard buses).
        let mut config = [-1.; config::STRIDE];
        config[config::MASTER_BUS] = buses.get("0xeceb308a").map_or(-1., |n| *n as f64);
        config[config::PAUSE_BUS] = buses
            .get("0xfa930d1c")
            .or_else(|| buses.get(&key("ingame")))
            .map_or(-1., |n| *n as f64);
        runtime.phase.swbf2_mut().unwrap().scoreboard_bus = buses
            .get("0xb38617c5")
            .or_else(|| buses.get(&key("ingame")))
            .copied()
            .unwrap_or(NONE);
        config[config::DEVICE_MEMORY] = 4.;
        config[config::SAMPLE_BASE] = samples.len() as f64;
        config[config::SPACE_SEND] = 0.;
        config[config::OWN_SCOPE_IN] =
            resolve(live_or_baked("effects").and_then(|e| e.get("ScopeDisplayZoomIn")));
        config[config::OWN_SCOPE_OUT] =
            resolve(live_or_baked("effects").and_then(|e| e.get("ScopeDisplayZoomOut")));
        for team in 1..=2 {
            let tk = team.to_string();
            config[if team == 1 { config::VICTORY1 } else { config::VICTORY2 }] =
                track(&data, &names, &mut tracks, &mut runtime, live_or_baked("victory").and_then(|m| m.get(&tk)))?;
            config[if team == 1 { config::DEFEAT1 } else { config::DEFEAT2 }] =
                track(&data, &names, &mut tracks, &mut runtime, live_or_baked("defeat").and_then(|m| m.get(&tk)))?;
            config[if team == 1 { config::BOUNDS1 } else { config::BOUNDS2 }] =
                resolve(live_or_baked("outOfBounds").and_then(|m| m.get(&tk)));
        }
        for listener in 1..=2 {
            for actor in 1..=2 {
                let found = live_or_baked("bleeding")
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter().find(|r| {
                            number(r.at(0)) == listener as f64
                                && number(r.at(1)) == actor as f64
                                && r.at(3).map_or(1., |v| number(Some(v))) != 0.
                        })
                    });
                config[config::BLEED11 + (listener - 1) * 2 + actor - 1] = resolve(found.and_then(|r| r.at(2)));
            }
        }
        import(&mut runtime, import::CONFIG, &config)?;

        // 12. Bind definitions, registries, posts, stations, and placed ambient buildings.
        let lookup_class = |name: &str| -> usize {
            classes.get(&name.to_ascii_lowercase()).copied().unwrap_or(usize::MAX)
        };
        let prediction_weapons = self
            .prediction_weapons_raw
            .into_iter()
            .map(|w| {
                let mut row = [0.; weapon::STRIDE];
                let cid = lookup_class(&w.class_name);
                row[weapon::CLASS] = if cid == usize::MAX { -1. } else { cid as f64 };
                row[weapon::THRESHOLD] = w.threshold;
                row[weapon::MAX_PRESSED] = w.max_pressed;
                row[weapon::SHOT_DELAY] = w.shot_delay;
                row[weapon::LAUNCHER] = w.launcher;
                row[weapon::STRIKE] = w.strike;
                row[weapon::ZOOM_FIRST_PERSON] = w.zoom_first_person;
                (row, w.channel)
            })
            .collect();

        let actor_classes = self.registry_classes.iter().map(|n| lookup_class(n)).collect();
        let weapon_classes = self.registry_weapons.iter().map(|n| lookup_class(n)).collect();
        let combat_classes = std::iter::once(usize::MAX)
            .chain(self.registry_combat.iter().map(|(name, def_class)| {
                let c = lookup_class(def_class);
                if c != usize::MAX { c } else { lookup_class(name) }
            }))
            .collect();
        let mut turret_fire = vec![usize::MAX; self.registry_combat.len() + 1];
        for (id, gun) in &self.registry_turret_guns {
            if let Some(slot) = turret_fire.get_mut(*id) {
                *slot = lookup_class(gun);
            }
        }

        let objectives_set: HashSet<&str> = self.objectives.iter().map(String::as_str).collect();
        let mut posts = Vec::new();
        let mut post_building = Vec::new();
        for (slot, name) in self.registry_posts.iter().enumerate() {
            let world_post = self
                .world_posts
                .iter()
                .find(|wp| wp.name == *name)
                .or_else(|| self.world_posts.iter().find(|wp| wp.name.eq_ignore_ascii_case(name)));
            let meta = world.and_then(|w| w.get("posts")).and_then(|p| {
                p.get(name).or_else(|| {
                    p.as_object()
                        .and_then(|o| o.entries().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
                })
            });
            let mut row = [-1.; post::STRIDE];
            row[post::ID] = slot as f64;
            let class_name = world_post
                .map(|wp| wp.class_name.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| meta.and_then(|m| m.get("class")).and_then(Value::as_str))
                .unwrap_or("com_bldg_controlzone");
            let cid = lookup_class(class_name);
            row[post::CLASS] = if cid == usize::MAX { -1. } else { cid as f64 };
            for (team, at) in [(1, post::AMBIENT1), (2, post::AMBIENT2)] {
                let ambient = match self.team_sides[team] {
                    "Rep" => class::AMBIENT_REP,
                    "Cis" => class::AMBIENT_CIS,
                    "All" => class::AMBIENT_ALL,
                    "Imp" => class::AMBIENT_IMP,
                    _ => continue,
                };
                row[at] = if cid != usize::MAX {
                    class_rows.get(cid).map_or(-1., |r| r[ambient])
                } else {
                    -1.
                };
            }
            row[post::PRESENT] = 0.;
            row[post::ACTIVE] = 0.;
            row[post::BUILDING_ALIVE] = 1.;
            if let Some(pos) = world_post.and_then(|wp| wp.position) {
                row[post::X..post::X + 3].copy_from_slice(&pos);
            } else {
                for k in 0..3 {
                    row[post::X + k] = meta
                        .and_then(|m| m.get("position"))
                        .and_then(|p| p.at(k))
                        .map_or(0., |v| number(Some(v)));
                }
            }
            for listener in 1..=2 {
                for owner in 1..=2 {
                    for (base, suffix) in [(post::INFO11, "Info"), (post::CAPTURE11, "Capture"), (post::LOST11, "Lost")] {
                        let key_name = format!("VO_{}_{}{}", self.team_sides[listener], self.team_sides[owner], suffix);
                        let from_world = world_post
                            .and_then(|wp| world_post_prop(wp, &key_name))
                            .and_then(|s| names.get_key(s))
                            .map(|i| i as f64);
                        row[base + (listener - 1) * 2 + owner - 1] = from_world.unwrap_or_else(|| {
                            resolve(meta.and_then(|m| m.get("vo")).and_then(|v| v.get(&key_name)))
                        });
                    }
                }
            }
            posts.push((slot + 1, row));
            post_building.push(!name.starts_with('#') && objectives_set.contains(name.as_str()));
        }

        let stations = self
            .stations_raw
            .into_iter()
            .map(|(cls_name, pos, is_powerup)| (lookup_class(&cls_name), pos, is_powerup))
            .collect();

        // Register placed map objects that carry a `BuildingSound` persistent ambient loop
        // or a `DamageEffectSound` destruction cue.
        for obj in self.placed_objects {
            let cid = lookup_class(&obj.class_name);
            if cid == usize::MAX {
                continue;
            }
            let has_building_audio = runtime
                .phase
                .swbf2()
                .and_then(|s| s.classes.get(cid))
                .is_some_and(|c| c.building_sound != NONE || c.damage_effect_sound != NONE);
            if has_building_audio {
                let name_hash = zero_hash(&obj.name);
                let swbf2 = runtime.phase.swbf2_mut().unwrap();
                let idx = swbf2.vehicles.buildings.len();
                swbf2.vehicles.buildings.push(BuildingEmitter {
                    name_hash,
                    class: cid,
                    position: obj.pos,
                    alive: true,
                    damaged: false,
                    in_range: false,
                    voice: audio_control::engine::SILENT,
                    retry: Default::default(),
                });
                swbf2.register_building_hash(name_hash, idx);
            }
        }
        runtime.phase.swbf2_mut().unwrap().finalize_lookups();

        let swbf2_hero_classes = self
            .raw_hero_classes
            .into_iter()
            .map(|entry| {
                entry.map(|(saber_weapon_hash, combo_hash, throw_weapon_hash)| Swbf2HeroAudioClass {
                    saber_weapon_hash,
                    combo_hash,
                    state_hashes: combo_states.get(&combo_hash).cloned().unwrap_or_default(),
                    throw_weapon_hash,
                })
            })
            .collect();

        let streams = super::stream_assets::Assets::prepare(&mut runtime.phase.streams, segments, variants);
        Ok(Prepared {
            runtime,
            output,
            actor_classes,
            weapon_classes,
            combat_classes,
            turret_fire,
            combat_count: self.registry_combat_count,
            deployed: self.registry_deployed.clone(),
            stations,
            posts,
            post_building,
            voice_segments,
            prediction_weapons,
            actor_limits: self.actor_limits,
            swbf2_hero_classes,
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

/// Prepares a 2005 battle's audio runtime, bank samples, streams, classes, combos, and regions.
pub fn prepare(content: &BattleContent) -> Result<Prepared, String> {
    capture_inputs(content)?.build("")
}

/// Captures the in-memory inputs from `content` and runs 2005 audio preparation
/// on a background thread so display setup can start immediately.
pub fn spawn_prepare(
    content: &BattleContent,
) -> Result<std::thread::JoinHandle<Result<Prepared, String>>, String> {
    spawn_prepare_with_language(content, "")
}

/// Like `spawn_prepare`, with a local voice language selected for this battle.
pub fn spawn_prepare_with_language(
    content: &BattleContent,
    language: &str,
) -> Result<std::thread::JoinHandle<Result<Prepared, String>>, String> {
    let inputs = capture_inputs(content)?;
    let language = language.to_owned();
    std::thread::Builder::new()
        .name("bfe-battle-sound".into())
        .stack_size(8 << 20)
        .spawn(move || inputs.build(&language))
        .map_err(|e| format!("cannot start sound preparation: {e}"))
}

fn parse_zoom_first_person(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        other => bfe_content::odf::num(other, 0.) != 0.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flatten_section_class(tables: &[Value], section: &str, name: &str) -> Option<ClassProps> {
        let mut section_objs = Vec::new();
        for table in tables {
            let Some(sec) = table.get(section).and_then(Value::as_object) else {
                continue;
            };
            let mut ci = HashMap::with_capacity(sec.len());
            for (cname, val) in sec.entries() {
                ci.entry(cname.to_ascii_lowercase()).or_insert(val);
            }
            section_objs.push((sec, ci));
        }
        flatten_section_class_indexed(&section_objs, name)
    }

    // A space battle reads its own map's parts over the sub-level it shares with other maps; a
    // mission the tools wrote no own record for (an earlier library) reads the shared one alone.
    #[test]
    fn a_mission_reads_its_own_parts_over_its_shared_sub_level() {
        let root = std::env::temp_dir().join(format!("bfe-own-sound-record-{}", std::process::id()));
        let level = root.join("audio/spa1gcw");
        std::fs::create_dir_all(&level).unwrap();
        std::fs::write(level.join("sound.json"), br#"{"sublevel":"spa1gcw","map":"spa9","objects":[{"type":"Bus"}],"world":{"emitters":[9]}}"#).unwrap();
        std::fs::write(level.join("spa8g_ass.json"), br#"{"sublevel":"spa1gcw","map":"spa8","world":{"emitters":[8]}}"#).unwrap();
        let library = Library::new(&root, false, 1, 0).unwrap();
        let own = sound_record(&library, "spa1gcw", "spa8g_ass").unwrap();
        assert_eq!((text(own.get("map")), number(own.get("world").and_then(|w| w.get("emitters")).and_then(|e| e.at(0)))), ("spa8", 8.));
        assert_eq!(own.get("objects").and_then(Value::as_array).map(<[Value]>::len), Some(1), "the shared configs stay");
        let shared = sound_record(&library, "spa1gcw", "spa9g_ass").unwrap();
        assert_eq!(text(shared.get("map")), "spa9");
        std::fs::write(level.join("spa1g_ass.json"), b"{").unwrap();
        assert!(sound_record(&library, "spa1gcw", "spa1g_ass").is_err(), "a damaged own record is not skipped");
        let _ = std::fs::remove_dir_all(&root);
    }

    // The game's default SFX, Music, Speech and Battle Speech positions scale the buses they reach:
    // our 100% plays the game's defaults; the buses no slider reaches keep their own gain.
    #[test]
    fn the_games_default_slider_positions_scale_their_buses() {
        for (bus, want) in [
            ("0xeceb308a", 0.7),
            ("0xaebbad4d", 0.7),
            ("0x82c7f467", 0.7),
            ("0x9f9c4fd4", 0.7),
            ("0x3b13aa4b", 0.9),
            ("0x74d771fc", 1.0),
            ("0xea90e208", 1.0),
            ("0xb00a2068", 1.0),
        ] {
            assert_eq!(stock_default_slider(hash_hex(bus)), want, "{bus}");
        }
    }

    #[test]
    fn data_index_resolves_inherit_and_keeps_the_first_of_duplicate_names() {
        let manifest = bfe_content::json::parse(
            r#"{
                "objects": [
                    {
                        "type": "SoundProperties",
                        "Name": "0x00000001",
                        "Gain": 0.4,
                        "Pitch": 1.2,
                        "SampleList": [["base_wav", 1.0]]
                    },
                    {
                        "type": "SoundProperties",
                        "Name": ["0x00000002", "0x00000003"],
                        "Gain": 0.9,
                        "Inherit": "0x00000001",
                        "Pitch": 0.8
                    },
                    {
                        "type": "SoundProperties",
                        "Name": "0x00000001",
                        "Gain": 0.5
                    }
                ]
            }"#,
        )
        .unwrap();
        let data = Data::new(manifest).unwrap();
        let table = data.table("SoundProperties");
        assert_eq!(table.len(), 3);
        assert_eq!(table[0], ("0x00000001".to_string(), 0));
        assert_eq!(table[1], ("0x00000002".to_string(), 1));
        assert_eq!(table[2], ("0x00000003".to_string(), 1));
        let child = data.object("SoundProperties", "0x00000002").unwrap();
        assert_eq!(number(child.get("Gain")), 0.4);
        assert_eq!(number(child.get("Pitch")), 0.8);
        assert!(child.get("SampleList").is_some());
        let first = data.object("SoundProperties", "0x00000001").unwrap();
        assert_eq!(number(first.get("Gain")), 0.4);
    }

    #[test]
    fn a_voice_line_defined_twice_keeps_its_first_stream() {
        let manifest = bfe_content::json::parse(
            r#"{
                "objects": [
                    {"type": "SoundStreamProperties", "Name": "0x00000010", "Gain": 0.7},
                    {"type": "SoundStreamProperties", "Name": "0x00000020", "Inherit": "0x00000010",
                     "Stream": "0x0000aaaa", "SegmentList": [["0x00000001", 1.0]]},
                    {"type": "SoundStreamProperties", "Name": "0x00000010", "Gain": 0.2},
                    {"type": "SoundStreamProperties", "Name": "0x00000020", "Inherit": "0x00000010",
                     "Stream": "0x0000bbbb", "SegmentList": [["0x00000002", 1.0]]},
                    {"type": "Music", "Name": "0x00000030", "Gain": 0.1},
                    {"type": "Music", "Name": "0x00000030", "Gain": 0.9}
                ]
            }"#,
        )
        .unwrap();
        let data = Data::new(manifest).unwrap();
        let line = data.object("SoundStreamProperties", "0x00000020").unwrap();
        assert_eq!(text(line.get("Stream")), "0x0000aaaa");
        assert_eq!(number(line.get("Gain")), 0.7);
        assert_eq!(data.table("SoundStreamProperties").len(), 2);
        // Kinds the rule was not read for keep the later definition, as before.
        assert_eq!(number(data.object("Music", "0x00000030").unwrap().get("Gain")), 0.9);
    }

    #[test]
    fn parse_stream_manifest_single_pass_preserves_order_and_validates() {
        let raw = br#"{
            "name": "synth_stream",
            "channels": 2,
            "substreams": 1,
            "substreamInterleave": 0,
            "segments": {
                "seg_b": [1024, 4096, 2048, 22050],
                "seg_empty": [5120, 0, 0, 22050],
                "seg_a": [5120, 8192, 4096, 44100]
            }
        }"#;
        let parsed = parse_stream_manifest(raw, "fallback").unwrap();
        assert_eq!(parsed.bin_name, "synth_stream");
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.segments.len(), 2);
        assert_eq!(parsed.segments[0].key, "seg_b");
        assert_eq!(parsed.segments[0].offset_f, 1024.0);
        assert_eq!(parsed.segments[0].size, 4096);
        assert_eq!(parsed.segments[1].key, "seg_a");
        assert_eq!(parsed.segments[1].rate, 44100.0);

        let bad_rate = br#"{"segments":{"x":[0,16,8,1000]}}"#;
        assert!(parse_stream_manifest(bad_rate, "bad").is_err());
        let bad_offset = br#"{"segments":{"x":[-1,16,8,22050]}}"#;
        assert!(parse_stream_manifest(bad_offset, "bad").is_err());
    }

    #[test]
    fn voice_language_uses_only_completed_stock_streams_and_matches_lines_by_id() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("bfe-voice-language-{}", std::process::id()));
        let folder = root.join("audio/voices/de");
        fs::create_dir_all(&folder).unwrap();
        let library = Library::new(&root, false, 1, 0).unwrap();
        let name = "synth_vo_slow";
        let original = parse_stream_manifest(
            br#"{"segments":{"one":[0,36,64,22050],"two":[36,36,64,22050],"three":[72,36,64,22050]}}"#, name,
        ).unwrap();
        let original_file = root.join("audio/streams/synth_vo_slow.bin");
        let enhanced = serde_json::json!({"one":"first","two":"second","three":"third"});
        let index = folder.join("synth_vo_slow.json");
        let bin = folder.join("synth_vo_slow.bin");
        fs::write(&index, br#"{"format":5,"segments":{"three":[0,36,64,8000],"one":[36,72,128,16000],"past":[4294967295,36,64,8000]}}"#).unwrap();
        assert!(VoicePack::open(&library, "de").is_none());
        fs::write(folder.join("ready.json"), br#"{"version":1,"streams":["synth_vo_slow","music"]}"#).unwrap();
        assert!(VoicePack::open(&library, "").is_none());
        assert!(VoicePack::open(&library, "../de").is_none());
        let pack = VoicePack::open(&library, "de").unwrap();
        assert!(pack.stream(&library, name, &original).is_none(), "missing binary");
        fs::write(&bin, [0_u8; 108]).unwrap();
        assert!(pack.stream(&library, "music", &original).is_none());
        assert!(pack.stream(&library, "other_vo", &original).is_none());
        let voice = pack.stream(&library, name, &original).unwrap();
        assert!(!voice.lines.contains_key("past"));
        let source = |i: usize| segment_source(Some(&voice), &original_file, &original.segments[i], Some(&enhanced));
        let (path, first, variant) = source(0);
        assert!(path.ends_with("audio/voices/de/synth_vo_slow.bin"));
        assert_eq!((first.offset_f, first.size, first.frames, first.rate), (36.0, 72, 128.0, 16000.0));
        assert!(variant.is_none());
        let (path, second, variant) = source(1);
        assert_eq!(path, original_file.as_path());
        assert_eq!((second.key.as_str(), second.rate), ("two", 22050.0));
        assert_eq!(variant.and_then(serde_json::Value::as_str), Some("second"));
        assert_eq!(source(2).1.offset_f, 0.0);

        fs::write(&bin, [0_u8; 36]).unwrap();
        let truncated = pack.stream(&library, name, &original).unwrap();
        assert!(!truncated.lines.contains_key("one"));
        assert!(truncated.lines.contains_key("three"));
        fs::write(&index, b"{").unwrap();
        assert!(pack.stream(&library, name, &original).is_none());
        fs::write(root.join(".prepare-mod.json"), b"{}").unwrap();
        assert!(VoicePack::open(&library, "de").is_none());
        let overlay = root.join(".overlay/test/swbf2/.content");
        fs::create_dir_all(overlay.join("audio/voices/de")).unwrap();
        fs::copy(folder.join("ready.json"), overlay.join("audio/voices/de/ready.json")).unwrap();
        let library = Library::new(overlay, false, 1, 0).unwrap();
        let pack = VoicePack::open(&library, "de").unwrap();
        assert!(pack.stream(&library, name, &original).is_none(), "the overlay omitted the replaced stream's translation");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires a prepared 2005 English library with German and French voice packs"]
    fn prepared_voice_languages_keep_missing_lines() {
        let root = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED names the prepared 2005 .content folder"));
        let library = Library::new(root, false, 1, 0).unwrap();
        let name = "rep_unit_vo_slow";
        let original = parse_stream_manifest(&library.read(&format!("audio/streams/{name}.json")).unwrap(), name).unwrap();
        let file = library.path(&format!("audio/streams/{}.bin", original.bin_name)).unwrap();
        assert!(file.is_file());
        for language in ["de", "fr"] {
            let pack = VoicePack::open(&library, language).unwrap();
            let voice = pack.stream(&library, name, &original).unwrap();
            let mut translated = 0;
            let mut fallback = 0;
            for line in &original.segments {
                let (selected, source, _) = segment_source(Some(&voice), &file, line, None);
                assert_eq!(source.key, line.key);
                if selected == file.as_path() {
                    assert!(std::ptr::eq(source, line));
                    fallback += 1;
                } else {
                    assert!(selected.ends_with(format!("audio/voices/{language}/{name}.bin")));
                    translated += 1;
                }
            }
            println!("{language} {name} translated={translated} original={fallback}");
            assert!(translated > fallback && fallback > 0);
        }
    }

    #[test]
    fn flatten_section_class_inherits_overrides_and_keeps_multi_props() {
        let side_table = bfe_content::json::parse(
            r#"{
                "wpnc": {
                    "base_blaster": {
                        "properties": [
                            ["FireSound", "snd_base_fire"],
                            ["OverheatSound", "snd_base_heat"],
                            ["OrdnanceName", "base_bolt"]
                        ]
                    },
                    "child_blaster": {
                        "base": "base_blaster",
                        "properties": [
                            ["FireSound", "snd_child_fire"]
                        ]
                    }
                },
                "entc": {
                    "base_craft": {
                        "properties": [
                            ["BoostSound", "snd_boost_hi 0.8 1"],
                            ["DeathSound", "snd_craft_die"]
                        ]
                    },
                    "child_craft": {
                        "base": "base_craft",
                        "properties": [
                            ["BoostSound", "snd_boost_lo 0.2 0"]
                        ]
                    },
                    "cycle_a": { "base": "cycle_b", "properties": [["DeathSound", "snd_a"]] },
                    "cycle_b": { "base": "cycle_a", "properties": [["HurtSound", "snd_b"]] }
                }
            }"#,
        )
        .unwrap();

        let flat_wpn = flatten_section_class(&[side_table.clone()], "wpnc", "child_blaster").unwrap();
        assert_eq!(flat_wpn.get("firesound").and_then(PropValue::as_str), Some("snd_child_fire"));
        assert_eq!(flat_wpn.get("overheatsound").and_then(PropValue::as_str), Some("snd_base_heat"));
        assert_eq!(flat_wpn.get("ordnancename").and_then(PropValue::as_str), Some("base_bolt"));

        let flat_craft = flatten_section_class(&[side_table.clone()], "entc", "child_craft").unwrap();
        assert_eq!(flat_craft.get("deathsound").and_then(PropValue::as_str), Some("snd_craft_die"));
        let boosts = prop_list(flat_craft.get("boostsound").map(PropRef::Odf));
        assert_eq!(boosts.len(), 2);
        assert_eq!(boosts[0].text(), "snd_boost_hi 0.8 1");
        assert_eq!(boosts[1].text(), "snd_boost_lo 0.2 0");

        let flat_cycle = flatten_section_class(&[side_table], "entc", "cycle_a").unwrap();
        assert_eq!(flat_cycle.get("deathsound").and_then(PropValue::as_str), Some("snd_a"));
        assert_eq!(flat_cycle.get("hurtsound").and_then(PropValue::as_str), Some("snd_b"));

        assert_eq!(strip_class_section_prefix("ordc/test_bolt extra"), "test_bolt");
        assert_eq!(strip_class_section_prefix("expc/test_boom"), "test_boom");
        assert_eq!(strip_class_section_prefix("plain_class"), "plain_class");
    }

    #[test]
    fn parse_vo_rules_retains_all_authored_conditions() {
        let mut names = SoundNames::new();
        names.insert(&key("synth_vo_base"), 1);
        names.insert(&key("synth_vo_pair"), 2);
        names.insert(&key("synth_vo_triple"), 3);

        let val = Value::Array(Rc::new(vec![
            Value::str("synth_vo_base SynthEvent"),
            Value::str("synth_vo_pair SynthEvent +TagOne +TagTwo"),
            Value::str("synth_vo_triple SynthEvent +TagOne +TagTwo +TagThree"),
        ]));
        let rules = parse_vo_rules(&names, Some(PropRef::Manifest(&val)));
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[0].sound, 1);
        assert!(rules[0].conditions().is_empty());
        assert_eq!(rules[1].sound, 2);
        assert_eq!(rules[1].conditions(), &[hash("TagOne"), hash("TagTwo")]);
        assert_eq!(rules[2].sound, 3);
        assert_eq!(rules[2].conditions(), &[hash("TagOne"), hash("TagTwo"), hash("TagThree")]);
        assert!(!rules[2].matches(hash("SynthEvent"), &[hash("TagOne"), hash("TagTwo")]));
        assert!(rules[2].matches(hash("SynthEvent"), &[hash("TagThree"), hash("TagOne"), hash("TagTwo")]));
    }

    #[test]
    fn parse_vo_rules_rejects_rules_exceeding_condition_limit() {
        let mut names = SoundNames::new();
        names.insert(&key("synth_vo_eight"), 1);
        names.insert(&key("synth_vo_nine"), 2);

        let val = Value::Array(Rc::new(vec![
            Value::str("synth_vo_eight SynthEvent +T1 +T2 +T3 +T4 +T5 +T6 +T7 +T8 +T1"),
            Value::str("synth_vo_nine SynthEvent +T1 +T2 +T3 +T4 +T5 +T6 +T7 +T8 +T9"),
        ]));
        let rules = parse_vo_rules(&names, Some(PropRef::Manifest(&val)));
        assert_eq!(rules.len(), 1, "oversized 9-condition rule must be skipped rather than truncated");
        assert_eq!(rules[0].sound, 1);
        assert_eq!(rules[0].conditions().len(), audio_control::swbf2::MAX_VO_CONDITIONS);
    }

    #[test]
    fn resolve_segment_searches_appended_stream_group_peers() {
        let mut segs = HashMap::new();
        segs.insert((0, "0x11111111".to_string()), 10);
        segs.insert((1, "0x22222222".to_string()), 20);
        segs.insert((2, "0x33333333".to_string()), 30);
        let peers = vec![vec![1], vec![0], vec![]];
        assert_eq!(resolve_segment(&segs, &peers, 0, "0x11111111"), Some(10));
        assert_eq!(resolve_segment(&segs, &peers, 0, "0x22222222"), Some(20));
        assert_eq!(resolve_segment(&segs, &peers, 1, "0x11111111"), Some(10));
        assert_eq!(resolve_segment(&segs, &peers, 0, "0x33333333"), None);
    }

    #[test]
    fn resolve_trigger_region_sound_follows_tsr_region_and_group_factions() {
        let reg_h = key("synth_speaker");
        let g_hi = key("grp_high");
        let g_lo = key("grp_low");
        let snd_rep_hi = key("snd_rep_high");
        let snd_rep_lo = key("snd_rep_low");
        let snd_all_hi = key("snd_all_high");
        let raw = format!(
            r#"{{
                "objects": [
                    {{"type": "Region", "Name": "{reg_h}", "Groups": ["{g_lo}", "{g_hi}"]}},
                    {{"type": "Group", "Name": "{g_lo}", "Reinforcements": 0.25, "Republic": "{snd_rep_lo}"}},
                    {{"type": "Group", "Name": "{g_hi}", "Reinforcements": 0.75, "Republic": "{snd_rep_hi}", "Alliance": "{snd_all_hi}"}}
                ]
            }}"#
        );
        let data = Data::new(bfe_content::json::parse(&raw).unwrap()).unwrap();
        let mut names = SoundNames::new();
        names.insert(&snd_rep_lo, 5);
        names.insert(&snd_rep_hi, 7);
        names.insert(&snd_all_hi, 9);
        assert_eq!(resolve_trigger_region_sound(&data, &names, "synth_speaker", &["", "Rep", "Cis"]), 7);
        assert_eq!(resolve_trigger_region_sound(&data, &names, "synth_speaker", &["", "All", "Imp"]), 9);
        assert_eq!(resolve_trigger_region_sound(&data, &names, "unknown_region", &["", "Rep", "Cis"]), NONE);
    }

    #[test]
    fn parse_world_posts_extracts_position_class_and_hashed_vo_properties() {
        let rep_cap = format!("{:08x}", zero_hash("VO_Rep_RepCapture"));
        let rep_lost = format!("{:08x}", zero_hash("VO_Rep_RepLost"));
        let raw = format!(
            r#"{{
                "commandPosts": [
                    {{
                        "name": "cp1",
                        "class": "com_bldg_controlzone",
                        "position": [-160.25, 15.5, -15.0],
                        "properties": [
                            ["{rep_cap}", "rep_off_com_report_captured_commandpost"],
                            ["{rep_lost}", "rep_off_com_report_lost_commandpost"],
                            ["VO_Cis_RepCapture", "cis_off_com_report_enemyCaptured_commandpost"]
                        ]
                    }},
                    {{
                        "name": "cp2",
                        "class": "com_bldg_controlzone",
                        "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 12.0, 3.5, -44.0, 1],
                        "properties": []
                    }}
                ]
            }}"#
        );
        let world = bfe_content::json::parse(&raw).unwrap();
        let posts = parse_world_posts(&world);
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].name, "cp1");
        assert_eq!(posts[0].class_name, "com_bldg_controlzone");
        assert_eq!(posts[0].position, Some([-160.25, 15.5, -15.0]));
        assert_eq!(
            world_post_prop(&posts[0], "VO_Rep_RepCapture"),
            Some("rep_off_com_report_captured_commandpost")
        );
        assert_eq!(
            world_post_prop(&posts[0], "VO_Rep_RepLost"),
            Some("rep_off_com_report_lost_commandpost")
        );
        assert_eq!(
            world_post_prop(&posts[0], "VO_Cis_RepCapture"),
            Some("cis_off_com_report_enemyCaptured_commandpost")
        );
        assert_eq!(world_post_prop(&posts[0], "VO_Rep_RepInfo"), None);
        assert_eq!(posts[1].position, Some([12.0, 3.5, -44.0]));
    }

    #[test]
    fn side_for_team_uses_class_prefix_and_falls_back_to_team_name() {
        let rep = bfe_content::json::parse(r#"{"name":"Republic","classes":[["rep_inf_rifleman"]]}"#).unwrap();
        let custom = bfe_content::json::parse(r#"{"name":"CIS","classes":[["jed_hero_maul"]]}"#).unwrap();
        let all = bfe_content::json::parse(r#"{"name":"Alliance","classes":[]}"#).unwrap();
        let imp = bfe_content::json::parse(r#"{"name":"Empire","classes":[["foo"],["imp_inf_trooper"]]}"#).unwrap();
        assert_eq!(side_for_team(Some(&rep)), "Rep");
        assert_eq!(side_for_team(Some(&custom)), "Cis");
        assert_eq!(side_for_team(Some(&all)), "All");
        assert_eq!(side_for_team(Some(&imp)), "Imp");
        assert_eq!(side_for_team(None), "");
    }

    #[test]
    fn zoom_first_person_parses_numeric_strings_and_booleans() {
        let parse = |text: &str| bfe_content::json::parse(text).unwrap();
        assert!(!parse_zoom_first_person(None));
        assert!(!parse_zoom_first_person(Some(&parse("false"))));
        assert!(parse_zoom_first_person(Some(&parse("true"))));
        assert!(!parse_zoom_first_person(Some(&parse(r#""0""#))));
        assert!(parse_zoom_first_person(Some(&parse(r#""1""#))));
        assert!(!parse_zoom_first_person(Some(&parse("0"))));
        assert!(parse_zoom_first_person(Some(&parse("1"))));
    }
}
