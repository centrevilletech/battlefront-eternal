//! Real-content sound stage, Space voice-over, and missing-sounds census harness
//! for 2005 (`GameFamily::Swbf2`) battles.
//!
//! All tests are `#[ignore]` and read prepared content paths and mission selectors
//! exclusively from environment variables; zero retail identifiers are embedded.
use audio::{output::Output, FRAMES};
use audio_control::engine::{EXPLOSIONS, FOLEY, NONE, VOICE, WEAPONS};
use audio_control::layout::*;
use audio_control::render;
use audio_control::swbf2::saber::SaberEvent;
use audio_control::swbf2::vehicles::{DoorEvent, VehicleEvent};
use audio_control::swbf2::weapons::{SpaceAudioEvent, SpaceOrdnanceInput, SpaceWeaponInput};
use audio_control::swbf2::zero_hash;
use audio_control::{Collision as SoundCollision, Hit, Point};
use bfe_client::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_client::local::launch::Prepared as BattlePrepared;
use bfe_client::local::runtime::Runtime as BattleRuntime;
use bfe_client::local::thread::PublicationSlot;
use bfe_client::online::enhanced_audio;
use bfe_client::online::sound_data::Prepared as SoundPrepared;
use bfe_client::online::sound_output::{build_for_family, AudioSettings};
use bfe_content::files::DirFiles;
use bfe_content::Value;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_content_native::{BattleContent, Loader};
use bfe_sim::abi::context::Context;
use bfe_sim::battle::script::ScriptNotification;
use bfe_sim::space::flight::SpaceTrick;
use bfe_sim::space::objects::SpaceTurretPilotType;
use bfe_sim::space::SpaceEvent;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FRAMES_PER_TICK: usize = 800; // 48000 Hz / 60 Hz
const OWN: usize = bfe_presentation::network_layout::net_limits::SLOTS + 1;

struct FlatGround;
impl SoundCollision for FlatGround {
    fn cast(&mut self, from: Point, direction: Point, reach: f64) -> Option<Hit> {
        if direction[1] < -1e-6 && from[1] > 0.0 {
            let d = -from[1] / direction[1];
            if d >= 0.0 && d <= reach {
                return Some(Hit {
                    distance: d,
                    point: [from[0] + direction[0] * d, 0.0, from[2] + direction[2] * d],
                    terrain: true,
                });
            }
        }
        None
    }
}

struct OpenSpace;
impl SoundCollision for OpenSpace {
    fn cast(&mut self, _from: Point, _direction: Point, _reach: f64) -> Option<Hit> {
        None
    }
}

fn parse_mission_spec(spec: &str) -> (String, String, String, String) {
    let parts: Vec<&str> = spec.split('|').collect();
    assert!(
        parts.len() >= 4,
        "mission spec must be map|era|mode|side, got {spec:?}"
    );
    (
        parts[0].trim().to_string(),
        parts[1].trim().to_string(),
        parts[2].trim().to_string(),
        parts[3].trim().to_string(),
    )
}

fn write_wav_f32(path: &Path, samples: &[f32], channels: u16, rate: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut f = File::create(path).map_err(|e| e.to_string())?;
    let data_bytes = (samples.len() * 4) as u32;
    let riff_size = 36 + data_bytes;
    let bits: u16 = 32;
    let byte_rate = rate * u32::from(channels) * 4;
    let block_align = channels * 4;
    f.write_all(b"RIFF").map_err(|e| e.to_string())?;
    f.write_all(&riff_size.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"WAVE").map_err(|e| e.to_string())?;
    f.write_all(b"fmt ").map_err(|e| e.to_string())?;
    f.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&3u16.to_le_bytes()).map_err(|e| e.to_string())?; // IEEE float
    f.write_all(&channels.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&rate.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&byte_rate.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&block_align.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&bits.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"data").map_err(|e| e.to_string())?;
    f.write_all(&data_bytes.to_le_bytes()).map_err(|e| e.to_string())?;
    for &s in samples {
        f.write_all(&s.to_le_bytes()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Why a stream sound of a mission's bank cannot play, read from the prepared bank and the
/// mission's own stream opens. Only "missing" is a sound the game plays and we do not:
/// - "template": no stream and no segments even after inheritance (a set of properties other
///   sounds inherit, never played by itself);
/// - "not_opened": the mission's script never opens or appends the sound's stream, and the game
///   plays a stream sound only from an open stream (lines of a campaign or another mode sharing
///   the bank);
/// - "stream_absent": the script opens a stream the game's files do not have (preparation
///   writes every opened stream the game has);
/// - "segment_absent": none of the sound's segments is in the streams the mission opens
///   (preparation writes those streams whole, so the game does not have them there either);
/// - "missing": everything else.
fn stream_miss_cause(
    content: &BattleContent,
    objects: &[serde_json::Value],
    sound: u32,
    streams_cache: &mut BTreeMap<String, Option<BTreeSet<String>>>,
) -> &'static str {
    // A name's earliest definition wins, for the sound and for an Inherit parent (the loader's rule).
    let named = |name: &str, before: usize| {
        objects[..before].iter().position(|o| {
            matches!(o["type"].as_str(), Some("SoundStreamProperties" | "SoundStream"))
                && o["Name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
    };
    let Some(at) = named(&format!("{sound:#010x}"), objects.len()) else {
        return "missing";
    };
    let (mut stream, mut segments) = (objects[at].get("Stream"), objects[at].get("SegmentList"));
    let mut cur = at;
    for _ in 0..16 {
        let Some(parent) = objects[cur]["Inherit"].as_str() else { break };
        let Some(p) = named(parent, cur) else { break };
        stream = stream.or_else(|| objects[p].get("Stream"));
        segments = segments.or_else(|| objects[p].get("SegmentList"));
        cur = p;
    }
    let Some(stream) = stream.and_then(serde_json::Value::as_str) else {
        return if segments.is_none() { "template" } else { "missing" };
    };
    let live = content.content.battle.world.get("mission").and_then(|m| m.get("liveAudio"));
    let mut opened: Vec<String> = Vec::new();
    for key in ["streams", "appendedStreams"] {
        for call in live.and_then(|l| l.get(key)).and_then(Value::as_array).unwrap_or(&[]) {
            if let Some(name) = call.at(1).and_then(Value::as_str) {
                opened.push(name.to_string());
            }
        }
    }
    let wanted = u32::from_str_radix(stream.trim_start_matches("0x"), 16).unwrap_or(0);
    let Some(name) = opened.iter().find(|n| zero_hash(n) == wanted) else {
        return "not_opened";
    };
    let mut prepared = |name: &str| {
        streams_cache
            .entry(name.to_ascii_lowercase())
            .or_insert_with(|| {
                let raw = content.textures.read(&format!("audio/streams/{name}.json")).ok()?;
                let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
                Some(v["segments"].as_object()?.keys().map(|k| k.to_ascii_lowercase()).collect())
            })
            .clone()
    };
    if prepared(name).is_none() {
        return "stream_absent";
    }
    let mut pool = BTreeSet::new();
    for other in &opened {
        pool.extend(prepared(other).unwrap_or_default());
    }
    let any = segments
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e[0].as_str())
        .any(|s| pool.contains(&s.to_ascii_lowercase()));
    if any { "missing" } else { "segment_absent" }
}

fn load_level_name(content: &BattleContent) -> Result<String, String> {
    let index: serde_json::Value =
        serde_json::from_slice(&content.textures.read("audio/index.json")?).map_err(|e| e.to_string())?;
    let mission = content
        .content
        .battle
        .world
        .get("mission")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let map = content
        .content
        .battle
        .world
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("");
    index["missions"][mission]
        .as_str()
        .or_else(|| index["maps"][map].as_str())
        .or_else(|| {
            content
                .content
                .battle
                .world
                .get("mission")
                .and_then(|m| m.get("sound"))
                .and_then(|s| s.at(0))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
        .ok_or_else(|| "battle has no sound bank".into())
}

fn decode_raw_bank_sample(content: &BattleContent, sample_idx: usize) -> Option<(Vec<f32>, usize, u32)> {
    let level = load_level_name(content).ok()?;
    let manifest_bytes = content.textures.read(&format!("audio/{level}/sound.json")).ok()?;
    let bank_bin = content.textures.read(&format!("audio/{level}/bank.bin")).ok()?;
    let ordered = bfe_content::json::parse_bytes(&manifest_bytes).ok()?;
    let entries: Vec<(&str, &Value)> = ordered
        .get("samples")
        .and_then(Value::as_object)?
        .entries()
        .collect();
    let (_, info) = entries.get(sample_idx)?;
    let offset = info.at(0).and_then(Value::as_f64)? as usize;
    let frames = info.at(1).and_then(Value::as_f64)? as usize;
    let rate = info.at(2).and_then(Value::as_f64)?;
    let byte_len = frames.checked_mul(2)?;
    let slice = bank_bin.get(offset..offset.checked_add(byte_len)?)?;
    let mut pcm = Vec::with_capacity(frames);
    for pair in slice.chunks_exact(2) {
        pcm.push(i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0);
    }
    Some((pcm, 1, rate.round() as u32))
}

fn apply_batch(output: &mut Output, runtime: &audio_control::runtime::Runtime) {
    let room_mask = runtime.info[info::ROOM_CHANGED] as u32;
    let room: [f64; audio::reverb::PARAM_COUNT] =
        std::array::from_fn(|i| runtime.info[info::ROOM + i]);
    if room_mask != 0 {
        if let Some(master) = &mut output.master {
            master.room(&room, room_mask, false);
        }
    }
    let cmds = &runtime.phase.engine.commands;
    let placements = &runtime.phase.engine.placements;
    output.commands[..cmds.len()].copy_from_slice(cmds);
    output.apply(cmds.len());
    for row in placements.chunks_exact(6) {
        let row: [f32; 6] = std::array::from_fn(|i| row[i] as f32);
        output.mixer.take(&row, false);
    }
}

fn build_renderer_output(
    sp: &mut SoundPrepared,
    enhanced: bool,
    use_upscaled: bool,
) -> Output {
    let settings = AudioSettings {
        enhanced,
        output: "stereo".into(),
        dynamics: "normal".into(),
        mono: false,
        clarity: true,
    };
    let (mut output, _) = build_for_family(bfe_family::GameFamily::Swbf2, &settings, 2, 1 << 2, None, 1.0, None);
    output.take_sources(&mut sp.output);
    if enhanced && use_upscaled && !sp.enhanced.is_empty() {
        let rx = enhanced_audio::load(std::mem::take(&mut sp.enhanced), sp.enhanced_base);
        for loaded in rx.iter() {
            let input = &mut sp.runtime.input[..enhanced_sample::STRIDE];
            input[enhanced_sample::ID] = loaded.index as f64;
            input[enhanced_sample::RENDER_ID] = loaded.render_id as f64;
            input[enhanced_sample::DURATION] = loaded.pcm.frames as f64 / loaded.pcm.rate;
            input[enhanced_sample::RATE] = loaded.pcm.rate;
            input[enhanced_sample::SCALE] = 1.0;
            input[enhanced_sample::AVAILABLE] = 1.0;
            sp.runtime.import(import::ENHANCED_SAMPLE, enhanced_sample::STRIDE);
            output.voices.set_sample(loaded.render_id, Some(loaded.pcm.sample));
        }
    }
    output
}

fn service_streams_sync(
    sp: &mut SoundPrepared,
    output: &mut Output,
    wall: f64,
    use_upscaled: bool,
    on_start: &mut impl FnMut(usize, usize, usize, f64, f64, f64),
) {
    let mut reqs = sp.runtime.phase.streams.requests.clone();
    while !reqs.is_empty() {
        let mut next = Vec::new();
        for mut req in reqs {
            if req.operation == request_kind::LOAD {
                if !use_upscaled {
                    req.variant = NONE;
                }
                assert!(sp.streams.request(req), "stream asset request queue full");
                let started = Instant::now();
                let resp = loop {
                    if let Some(r) = sp.streams.receive() {
                        break r;
                    }
                    assert!(
                        started.elapsed() < Duration::from_secs(20),
                        "stream asset decode timeout"
                    );
                    std::thread::sleep(Duration::from_micros(200));
                };
                let before: BTreeMap<(usize, usize), usize> = {
                    let mut m = BTreeMap::new();
                    for pair in sp.runtime.phase.streams.census() {
                        *m.entry(pair).or_insert(0) += 1;
                    }
                    m
                };
                let input = &mut sp.runtime.input[..ready::STRIDE];
                input.fill(0.0);
                input[ready::VOICE] = resp.request.voice as f64;
                input[ready::GENERATION] = resp.request.generation as f64;
                input[ready::PART] = resp.request.part as f64;
                input[ready::SAMPLE] = resp.request.sample as f64;
                input[ready::TIME] = wall;
                input[ready::WALL_NOW] = wall;
                let mut dur = 0.0;
                if let Some(pcm) = &resp.pcm {
                    dur = pcm.frames as f64 / pcm.rate;
                    input[ready::DURATION] = dur;
                    input[ready::CHANNELS] = pcm.channels as f64;
                } else {
                    input[ready::FAILED] = 1.0;
                }
                sp.runtime.ready();
                if sp.runtime.info[info::ACCEPTED] != 0.0 {
                    if let Some(pcm) = resp.pcm {
                        output.voices.set_sample(resp.request.sample, Some(pcm.sample));
                    }
                    let mut after: BTreeMap<(usize, usize), usize> = BTreeMap::new();
                    for pair in sp.runtime.phase.streams.census() {
                        *after.entry(pair).or_insert(0) += 1;
                    }
                    let mut started_sound: Option<(usize, usize)> = None;
                    for (&pair, &cnt) in &after {
                        if cnt > before.get(&pair).copied().unwrap_or(0) {
                            started_sound = Some(pair);
                            break;
                        }
                    }
                    if started_sound.is_none() {
                        // Chained segment on an already-active voice: match census sound owning this segment.
                        for (&(sid, cat), _) in &after {
                            if sp
                                .runtime
                                .phase
                                .engine
                                .sounds
                                .get(sid)
                                .is_some_and(|s| s.entries.iter().any(|e| e.id == resp.request.segment))
                            {
                                started_sound = Some((sid, cat));
                                break;
                            }
                        }
                    }
                    // Extract exact scheduled start time and pitch from emitted STREAM_START.
                    let cmds = &sp.runtime.phase.engine.commands;
                    let mut when = wall;
                    let mut pitch = 1.0;
                    let mut ci = 0;
                    while ci < cmds.len() {
                        let op = cmds[ci] as u32;
                        if op == render::STREAM_START && ci + 7 < cmds.len() {
                            when = cmds[ci + 4];
                            pitch = cmds[ci + 6].max(0.01);
                            break;
                        }
                        let arity = audio::commands::arity(op);
                        if arity == 0 {
                            break;
                        }
                        ci += 1 + arity;
                    }
                    if let Some((sid, cat)) = started_sound {
                        on_start(resp.request.voice, sid, cat, when, dur / pitch, pitch);
                    }
                    apply_batch(output, &sp.runtime);
                }
                next.extend_from_slice(&sp.runtime.phase.streams.requests);
            } else if req.operation == request_kind::RELEASE {
                for id in req.sample..req.sample + 3 {
                    output.voices.set_sample(id, None);
                }
            }
        }
        reqs = next;
    }
}

#[derive(Clone, Debug)]
struct VoLogEntry {
    tick: usize,
    voice: usize,
    sound_id: usize,
    sound_name: String,
    stream: usize,
    trigger: String,
    priority: f64,
    start_s: f64,
    dur_s: f64,
    end_s: f64,
    gap_from_prev_end_s: f64,
    active_vo_streams: usize,
    logical_q_depth: usize,
}

#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn swbf2_space_vo_census() {
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    let spec = std::env::var("BFE_SWBF2_SPACE_MISSION").expect("BFE_SWBF2_SPACE_MISSION (map|era|mode|side)");
    let (map, era, mode, side) = parse_mission_spec(&spec);
    let ticks: usize = std::env::var("BFE_SWBF2_VO_TICKS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3600);
    let enhanced = std::env::var("BFE_SWBF2_VO_ENHANCED").ok().as_deref() == Some("1");
    let wav_out = std::env::var("BFE_SWBF2_VO_WAV").ok().map(PathBuf::from);

    std::env::set_var("BFE_DEV_SWBF2_SEATED", "1");
    let selection = MissionSelection {
        family: bfe_content::GameFamily::Swbf2,
        map: map.clone(),
        era: era.clone(),
        mode: mode.clone(),
        seed: 7,
    };
    let mut admit_opts = bfe_sim::world::admit::Options::default();
    admit_opts.family = bfe_family::GameFamily::Swbf2;
    admit_opts.map = map.clone();
    admit_opts.side = side;
    admit_opts.mode = mode;
    admit_opts.seed = 7;

    let ctx = Context::new();
    let (prepared, journal) = BattlePrepared::developer_mission_in(
        ctx.clone(),
        Path::new(&root),
        &admit_opts,
        &selection,
        MissionPreferences { direct_spawn: true, ..Default::default() },
    )
    .expect("admit space mission");
    let player = prepared.admission.handles.player;

    let content = Loader::from_resolved_root(&root, bfe_family::GameFamily::Swbf2)
        .load_scripted_mission(&map, &journal.resources.query, &journal.resources.mission_json)
        .expect("load space content");
    let mut sp = SoundPrepared::new(&content).expect("prepare space sound");
    let mut output = build_renderer_output(&mut sp, enhanced, enhanced);
    let mut col = OpenSpace;

    // Inspect cockpit chatter sound properties for the loaded mission.
    let cockpit_sounds: BTreeSet<usize> = sp
        .runtime
        .phase
        .swbf2()
        .unwrap()
        .classes
        .iter()
        .flat_map(|c| [c.cockpit_1p, c.cockpit_3p])
        .filter(|&id| id != NONE)
        .collect();

    let mut slot = PublicationSlot::new_preallocated();
    let mut rt = BattleRuntime::new_into_slot(
        *prepared.engine,
        *prepared.admission,
        CLOCK_START_MS,
        CLOCK_UNIX_MS,
        &mut slot,
    )
    .expect("create battle runtime");

    let dt = 1.0 / 60.0;
    let hull_base = OWN + 1 + sp.stations.len();
    let ord_base = hull_base + 256;
    let mut hull_tricks = [SpaceTrick::None; 256];
    let mut ord_scratch = Vec::<SpaceOrdnanceInput>::with_capacity(256);
    let mut delivered_notif: u32 = 0;

    let mut broadcast_attempts: Vec<(usize, String, Option<i32>, usize)> = Vec::new();
    let mut chatter_attempts: usize = 0;
    let mut broadcast_sound_ids: BTreeSet<usize> = BTreeSet::new();
    let mut vo_log: Vec<VoLogEntry> = Vec::new();
    let mut prev_vo_end_s: Option<f64> = None;
    let mut max_concurrent_vo = 0usize;
    let mut max_logical_q = 0usize;
    let mut peak_real = 0u64;
    let mut peak_virtual = 0u64;
    let mut piloted_ticks = 0usize;
    let mut active_sound_ticks: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut real_sound_ticks: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut cursor = FRAMES;
    let mut pcm: Vec<f32> = if wav_out.is_some() {
        Vec::with_capacity(ticks * FRAMES_PER_TICK * 2)
    } else {
        Vec::new()
    };

    for tick in 1..=ticks {
        let (local_state, local_team) = ctx
            .owned(|w| {
                let st = w.space().and_then(|s| s.pilot_fighter(player)).map(|f| f.state);
                let team = w.screen_local_character().map_or(1u8, |(_, t)| t);
                (st, team)
            })
            .unwrap();
        let local_gen = slot.infantry.map_or(1.0, |s| s.generation);
        let next = rt.tick() + 1.0;
        let cmd = ClientCommand {
            tick: next,
            sequence: next,
            generation: local_gen,
            look_count: 1,
            has_aspect: true,
            aspect: 16.0 / 9.0,
            has_mouse_scale: true,
            mouse_scale: 1.0,
            ..Default::default()
        };
        let flight = ClientFlightCommand {
            scale: 1.0,
            curve: 1.0,
            ..Default::default()
        };
        let look = ClientLook::default();
        let landed = local_state == Some(bfe_sim::space::flight::SpaceFlightState::Landed);
        let flying = local_state == Some(bfe_sim::space::flight::SpaceFlightState::Flying);
        let controls = bfe_sim::units::infantry::Controls::default();
        let mut pilot = bfe_sim::space::local::PilotControls::default();
        // Take off cleanly, fly straight out of the hangar for 4s, then bank in a gentle level orbit.
        pilot.flight.takeoff_or_land = landed && (tick % 10 == 5);
        pilot.flight.throttle = if flying { 0.55 } else { 0.0 };
        pilot.flight.stick_x = if flying && tick > 300 { 0.08 } else { 0.0 };
        pilot.flight.stick_y = if flying && tick > 240 && tick < 360 { 0.05 } else { 0.0 };
        pilot.flight.fire_primary = flying && ((tick % 180) < 30);
        pilot.flight.fire_secondary = flying && (tick % 300 == 120);
        pilot.flight.boost = flying && ((tick % 600) >= 200 && (tick % 600) <= 240);
        if local_state.is_some() {
            piloted_ticks += 1;
        }
        rt.submit(&cmd, &look, &flight, rt.tick(), None, false).unwrap();
        rt.infantry_input(next, controls).unwrap();
        rt.pilot_input(next, pilot).unwrap();
        rt.step_into_slot(&mut slot).unwrap();

        let wall = output.frame as f64 / 48000.0;
        sp.runtime.clear_output();
        sp.runtime.events.clear();
        if !sp.runtime.phase.started {
            let mut start = [0.0; event::STRIDE];
            start[event::KIND] = event_kind::START as f64;
            sp.runtime.events.push(start);
        }

        // Deliver mission BroadcastVoiceOver notifications exactly as `swbf2_mission_voices` does.
        let new_broadcasts: Vec<(String, Option<i32>)> = ctx
            .owned(|w| {
                let mut out = Vec::new();
                if let Some(mv) = w.mission_view() {
                    if let Some(msgs) = mv.host.notifications_after(delivered_notif) {
                        for m in msgs {
                            if let ScriptNotification::BroadcastVoiceOver { sound_id, team } = &m.notification {
                                out.push((sound_id.to_string(), *team));
                            }
                        }
                    }
                    delivered_notif = mv.host.last_notification_sequence();
                }
                out
            })
            .unwrap();
        for (snd_str, team) in new_broadcasts {
            let h = zero_hash(&snd_str);
            let sid = sp.runtime.phase.named(h);
            let filter = team.and_then(|t| u8::try_from(t).ok()).unwrap_or(0);
            broadcast_attempts.push((tick, snd_str.clone(), team, sid));
            if sid != NONE {
                broadcast_sound_ids.insert(sid);
            }
            sp.runtime.phase.broadcast_voice_over(h, filter);
        }

        // Also count unit chatter ("vo") events via host counters.
        let counters = rt.host_counters();
        chatter_attempts = counters.kind_vo as usize;

        let mut listener_pos = [0.0, 0.0, 0.0];
        let mut listener_fwd = [0.0, 0.0, 1.0];
        let mut mount_hash: Option<u32> = None;
        ctx.owned(|w| {
            let Some(space) = w.space() else { return };
            if let Some(f) = space.pilot_fighter(player) {
                listener_pos = f.position;
                listener_fwd = f.forward();
                mount_hash = Some(zero_hash(&space.profiles[f.profile_index].class_name));
            }
            for f in space.fighters.iter().filter(|f| f.alive) {
                if f.id >= 256 {
                    continue;
                }
                let eid = hull_base + f.id;
                let profile = &space.profiles[f.profile_index];
                let chash = zero_hash(&profile.class_name);
                let mut row = [0.0; emitter::STRIDE];
                row[emitter::ID] = eid as f64;
                row[emitter::KIND] = 3.0;
                row[emitter::CLASS] = sp
                    .runtime
                    .phase
                    .swbf2_class_by_hash(chash)
                    .map_or(-1.0, |c| c as f64);
                row[emitter::ALIVE] = 1.0;
                row[emitter::GENERATION] = f64::from(f.generation);
                row[emitter::FLYING] = 1.0;
                row[emitter::PILOTED] = f.pilot.is_some() as u8 as f64;
                row[emitter::HEALTH] = f.health;
                row[emitter::MAX_HEALTH] = f.max_health;
                row[emitter::FLIGHT] = f64::from(f.state as u8 + 1);
                row[emitter::SPEED_LIMIT] = profile.max_speed;
                row[emitter::X..emitter::X + 3].copy_from_slice(&f.position);
                row[emitter::VX..emitter::VX + 3].copy_from_slice(&f.velocity);
                sp.runtime.phase.observe_emitter(&row);
                if hull_tricks[f.id] == SpaceTrick::None && f.trick != SpaceTrick::None {
                    let ev = match f.trick {
                        SpaceTrick::BarrelLeft | SpaceTrick::BarrelRight => {
                            VehicleEvent::Trick { owner: eid, class_hash: chash }
                        }
                        SpaceTrick::Loop | SpaceTrick::Immelmann => {
                            VehicleEvent::Flip { owner: eid, class_hash: chash }
                        }
                        SpaceTrick::None => unreachable!(),
                    };
                    sp.runtime.phase.push_vehicle_event(ev);
                }
                hull_tricks[f.id] = f.trick;
                let is_local = space.pilot_fighter(player).is_some_and(|lf| lf.id == f.id);
                for (wi, spec) in profile.weapons.iter().enumerate().take(5) {
                    let rt_w = &f.weapons[wi];
                    let fired = space.events.iter().any(|ev| {
                        matches!(*ev, SpaceEvent::WeaponFired { fighter: Some(fid), weapon_index, .. } if fid == f.id && weapon_index as usize == wi)
                    });
                    let seat_occ = f.occupant(spec.seat).is_some();
                    let reloading = rt_w.reload_timer > 0.0;
                    let spinning = seat_occ && rt_w.trigger_was_held && !rt_w.overheated && !reloading;
                    let firing = seat_occ && !rt_w.overheated && !reloading && (fired || rt_w.trigger_was_held || rt_w.clock.salvos > 0);
                    if fired || firing || spinning || rt_w.overheated || reloading || f.pilot.is_some() {
                        sp.runtime.phase.push_space_weapon(SpaceWeaponInput {
                            key: (f.id << 3) | wi,
                            owner: eid,
                            class_hash: zero_hash(&spec.name),
                            fired,
                            firing,
                            spinning,
                            overheated: rt_w.overheated,
                            heat: f64::from(rt_w.heat),
                            heat_threshold: f64::from(spec.heat_threshold),
                            reloading,
                            changed: false,
                            own: is_local,
                        });
                    }
                }
            }
            for (ti, b) in space.buildings.iter().filter(|b| b.turret.is_some()).enumerate().take(256) {
                let t = b.turret.as_ref().unwrap();
                let alive = w.space_building_snapshot(b.building_index).is_some_and(|s| s.alive);
                let fired = space.events.iter().any(|ev| {
                    matches!(*ev, SpaceEvent::WeaponFired { building: Some(bidx), .. } if bidx == b.building_index)
                });
                let t_class = sp
                    .runtime
                    .phase
                    .swbf2_class_by_hash(zero_hash(&b.class))
                    .map_or(-1.0, |c| c as f64);
                let row = &mut sp.runtime.phase.turrets[ti];
                row[turret::ID] = ti as f64;
                row[turret::CLASS] = t_class;
                row[turret::OWNER] = -1.0;
                row[turret::X..turret::X + 3].copy_from_slice(&b.center);
                row[turret::ALIVE] = alive as u8 as f64;
                row[turret::HELD] = match t.pilot_type {
                    SpaceTurretPilotType::Remote => (alive && t.remote_operator.is_some()) as u8 as f64,
                    SpaceTurretPilotType::SelfPiloted => alive as u8 as f64,
                    SpaceTurretPilotType::Player => 0.0,
                };
                row[turret::YAW] = t.yaw;
                row[turret::PITCH] = t.pitch;
                row[turret::YAW_TOP] = t.turn_rate.max(0.1);
                row[turret::PITCH_TOP] = t.pitch_rate.max(0.1);
                row[turret::PRESENT] = 1.0;
                sp.runtime.phase.turret_count = sp.runtime.phase.turret_count.max(ti + 1);
                if alive {
                    let owner = sp.runtime.phase.turret_emitter_base + ti;
                    sp.runtime.phase.push_space_weapon(SpaceWeaponInput {
                        key: (1 << 16) | ti,
                        owner,
                        class_hash: zero_hash(&t.weapon.name),
                        fired,
                        firing: alive && !t.overheated && (fired || t.trigger_was_held || t.clock.salvos > 0),
                        spinning: alive && t.trigger_was_held && !t.overheated,
                        overheated: t.overheated,
                        heat: t.heat,
                        heat_threshold: t.weapon.heat_threshold,
                        reloading: false,
                        changed: false,
                        own: false,
                    });
                }
            }
            ord_scratch.clear();
            if let Some(obs) = &space.ordnance.observations {
                for r in obs.rounds.iter().filter(|r| r.serial != 0 && r.tick == space.tick) {
                    if r.contact.is_some() {
                        sp.runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundHit {
                            weapon_hash: r.weapon,
                            position: r.position,
                        });
                    } else if !r.active {
                        sp.runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundExpired {
                            weapon_hash: r.weapon,
                            position: r.position,
                        });
                    } else if ord_scratch.len() < ord_scratch.capacity() {
                        ord_scratch.push(SpaceOrdnanceInput {
                            serial: r.serial,
                            weapon_hash: r.weapon,
                            position: r.position,
                            velocity: r.velocity,
                        });
                    }
                }
            }
            sp.runtime.phase.queue_space_ordnance(ord_base, &ord_scratch);
            for ev in &space.events {
                match *ev {
                    SpaceEvent::FighterDestroyed { fighter, .. } => {
                        if let Some(f) = space.fighters.get(fighter) {
                            sp.runtime.phase.push_space_audio_event(SpaceAudioEvent::Destruction {
                                class_hash: zero_hash(&space.profiles[f.profile_index].class_name),
                                position: f.position,
                            });
                        }
                    }
                    SpaceEvent::BuildingDestroyed { building, .. } => {
                        if let Some(b) = space.buildings.iter().find(|b| b.building_index == building) {
                            sp.runtime.phase.push_space_audio_event(SpaceAudioEvent::Destruction {
                                class_hash: zero_hash(&b.class),
                                position: b.center,
                            });
                            sp.runtime.phase.set_building_alive_swbf2(zero_hash(&b.name), false);
                        }
                    }
                    SpaceEvent::DoorChanged { door, open, locked } => {
                        if let Some(d) = space.doors.get(door) {
                            let ch = zero_hash(&d.class);
                            let de = if open {
                                DoorEvent::Open { class_hash: ch, position: d.position }
                            } else if locked {
                                DoorEvent::Locked { class_hash: ch, position: d.position }
                            } else {
                                DoorEvent::Close { class_hash: ch, position: d.position }
                            };
                            sp.runtime.phase.push_door_event(de);
                        }
                    }
                    _ => {}
                }
            }
        })
        .unwrap();
        sp.runtime.phase.set_own_mount_swbf2(mount_hash, true);

        let f = &mut sp.runtime.phase.frame;
        f.fill(0.0);
        f[frame::DT] = dt;
        f[frame::WALL_NOW] = wall;
        f[frame::NOW] = wall;
        f[frame::RATE] = 48000.0;
        f[frame::ENHANCED] = if enhanced { 1.0 } else { 0.0 };
        f[frame::CONFIGURATION] = 1.0;
        f[frame::COLLISION] = 1.0;
        f[frame::RUNNING] = 1.0;
        f[frame::MAX_VOICES] = 32.0;
        f[frame::VIRTUAL_VOICES] = 64.0;
        f[frame::PX..frame::PX + 3].copy_from_slice(&listener_pos);
        f[frame::FX..frame::FX + 3].copy_from_slice(&listener_fwd);
        f[frame::UY] = 1.0;
        f[frame::TEAM] = f64::from(local_team);
        f[frame::HUMAN] = 1.0;
        f[frame::EFFECTS_VOLUME] = 1.0;
        f[frame::AMBIENCE_VOLUME] = 1.0;
        f[frame::MUSIC_VOLUME] = 1.0;
        f[frame::VOICE_VOLUME] = 1.0;
        f[frame::INTERFACE_VOLUME] = 1.0;
        f[frame::CHANNELS] = 2.0;
        f[frame::TICKETS1] = 180.0;
        f[frame::TICKETS2] = 180.0;
        f[frame::OWN] = OWN as f64;

        sp.runtime.step(&mut col);
        apply_batch(&mut output, &sp.runtime);

        let sound_names_ref = sp.sound_names.clone();
        let active_vo_now = sp
            .runtime
            .phase
            .streams
            .census()
            .filter(|&(_, c)| c == VOICE)
            .count();
        let logical_q_now: usize = sp
            .runtime
            .phase
            .swbf2()
            .map_or(0, |s| {
                s.director
                    .logical_queues
                    .iter()
                    .map(|q| q.iter().flatten().count())
                    .sum()
            });
        max_concurrent_vo = max_concurrent_vo.max(active_vo_now);
        max_logical_q = max_logical_q.max(logical_q_now);
        peak_real = peak_real.max(sp.runtime.phase.engine.stats[0]);
        peak_virtual = peak_virtual.max(sp.runtime.phase.engine.stats[1]);
        for v in sp.runtime.phase.engine.voices.iter().filter(|v| !v.done) {
            *active_sound_ticks.entry((v.sound, v.category)).or_insert(0) += 1;
            if v.real {
                *real_sound_ticks.entry((v.sound, v.category)).or_insert(0) += 1;
            }
        }

        let sound_props: Vec<(usize, f64)> = sp
            .runtime
            .phase
            .engine
            .sounds
            .iter()
            .map(|s| (s.stream, s.priority))
            .collect();

        service_streams_sync(&mut sp, &mut output, wall, enhanced, &mut |voice, sid, cat, when, dur, _pitch| {
            if cat != VOICE {
                return;
            }
            let (stream, priority) = sound_props.get(sid).copied().unwrap_or((NONE, 0.0));
            let trigger = if cockpit_sounds.contains(&sid) {
                "cockpit"
            } else if broadcast_sound_ids.contains(&sid) {
                "broadcast"
            } else {
                "other_vo"
            };
            let gap = prev_vo_end_s.map_or(f64::NAN, |prev| when - prev);
            let end_s = when + dur;
            prev_vo_end_s = Some(prev_vo_end_s.map_or(end_s, |p| p.max(end_s)));
            let sname = sound_names_ref
                .get(sid)
                .cloned()
                .unwrap_or_else(|| format!("#{sid}"));
            vo_log.push(VoLogEntry {
                tick,
                voice,
                sound_id: sid,
                sound_name: sname,
                stream,
                trigger: trigger.into(),
                priority,
                start_s: when,
                dur_s: dur,
                end_s,
                gap_from_prev_end_s: gap,
                active_vo_streams: active_vo_now + 1,
                logical_q_depth: logical_q_now,
            });
        });

        for _ in 0..FRAMES_PER_TICK {
            if cursor == FRAMES {
                output.process();
                cursor = 0;
            }
            if wav_out.is_some() {
                pcm.push(output.output[cursor]);
                pcm.push(output.output[FRAMES + cursor]);
            }
            cursor += 1;
        }
    }

    if let Some(path) = &wav_out {
        write_wav_f32(path, &pcm, 2, 48000).expect("write VO WAV");
    }

    let duration_s = ticks as f64 / 60.0;
    let lines_per_min = vo_log.len() as f64 * (60.0 / duration_s);
    let total_spoken_s: f64 = vo_log.iter().map(|e| e.dur_s).sum();
    let mut back_to_back = 0usize;
    let mut cur_run = 0usize;
    let mut longest_run = 0usize;
    let mut gaps: Vec<f64> = Vec::new();
    for e in &vo_log {
        if e.gap_from_prev_end_s.is_finite() {
            gaps.push(e.gap_from_prev_end_s);
            if e.gap_from_prev_end_s < 0.5 {
                back_to_back += 1;
                cur_run = if cur_run == 0 { 2 } else { cur_run + 1 };
                longest_run = longest_run.max(cur_run);
            } else {
                cur_run = 0;
            }
        }
    }
    gaps.sort_by(f64::total_cmp);
    let min_gap = gaps.first().copied().unwrap_or(f64::NAN);
    let median_gap = if gaps.is_empty() {
        f64::NAN
    } else {
        gaps[gaps.len() / 2]
    };
    let mean_gap = if gaps.is_empty() {
        f64::NAN
    } else {
        gaps.iter().sum::<f64>() / gaps.len() as f64
    };
    let cockpit_played = vo_log.iter().filter(|e| e.trigger == "cockpit").count();
    let broadcast_played = vo_log.iter().filter(|e| e.trigger == "broadcast").count();

    println!(
        "\n=== SPACE VO CENSUS ({spec}, {:.1}s, enhanced={enhanced}) ===",
        duration_s
    );
    for (i, e) in vo_log.iter().enumerate() {
        println!(
            "VO[{i:02}] tick={:4} t={:6.2}s end={:6.2}s dur={:4.2}s gap={:+6.2}s | v={} stream={} prio={:.2} | {:9} | {} (id={}) | active_vo={} log_q={}",
            e.tick,
            e.start_s,
            e.end_s,
            e.dur_s,
            if e.gap_from_prev_end_s.is_finite() { e.gap_from_prev_end_s } else { 0.0 },
            e.voice,
            e.stream,
            e.priority,
            e.trigger,
            e.sound_name,
            e.sound_id,
            e.active_vo_streams,
            e.logical_q_depth,
        );
    }
    println!("--- BROADCAST ATTEMPTS ({}) ---", broadcast_attempts.len());
    for (t, name, team, sid) in &broadcast_attempts {
        println!("  BCAST tick={t} ({:.2}s) name={name} team={team:?} resolved_id={}", *t as f64 / 60.0, if *sid == NONE { "NONE".into() } else { sid.to_string() });
    }
    println!(
        "SUMMARY | piloted_ticks={}/{} | lines={} lines_per_min={:.1} spoken_s={:.2} duty={:.1}% | cockpit={} bcast_req={} bcast_played={} chatter_req={} | b2b(<0.5s)={} longest_run={} min_gap={:.3}s med_gap={:.3}s mean_gap={:.3}s | max_concurrent_vo={} max_logical_q={} | voices_started={} stolen={} dropped={} culled={} peak_real={} peak_virtual={}",
        piloted_ticks,
        ticks,
        vo_log.len(),
        lines_per_min,
        total_spoken_s,
        100.0 * total_spoken_s / duration_s,
        cockpit_played,
        broadcast_attempts.len(),
        broadcast_played,
        chatter_attempts,
        back_to_back,
        longest_run,
        min_gap,
        median_gap,
        mean_gap,
        max_concurrent_vo,
        max_logical_q,
        sp.runtime.phase.engine.stats[2],
        sp.runtime.phase.engine.stats[3],
        sp.runtime.phase.engine.stats[4],
        sp.runtime.phase.engine.stats[5],
        peak_real,
        peak_virtual,
    );
    let mut top_active: Vec<((usize, usize), usize)> = active_sound_ticks.into_iter().collect();
    top_active.sort_by(|a, b| b.1.cmp(&a.1));
    println!("--- TOP ACTIVE VOICES (voice-ticks over {ticks} ticks) ---");
    for ((sid, cat), vt) in top_active.into_iter().take(15) {
        let rt_cnt = real_sound_ticks.get(&(sid, cat)).copied().unwrap_or(0);
        let name = sp.sound_names.get(sid).map_or("?", String::as_str);
        let looping = sp.runtime.phase.engine.sounds.get(sid).is_some_and(|s| s.looping);
        let prio = sp.runtime.phase.engine.sounds.get(sid).map_or(0.0, |s| s.priority);
        println!(
            "  VOICE_TOP | sound={} (id={:4}) cat={} loop={} prio={:.2} | avg_live={:5.2} avg_real={:5.2}",
            name,
            sid,
            cat,
            looping,
            prio,
            vt as f64 / ticks as f64,
            rt_cnt as f64 / ticks as f64,
        );
    }
    let _ = ctx.dispose();
}

struct EventRenderer {
    sp: SoundPrepared,
    output: Output,
    cursor: usize,
    enhanced: bool,
    use_upscaled: bool,
    pcm: Vec<f32>,
}

impl EventRenderer {
    fn new(content: &BattleContent, enhanced: bool, use_upscaled: bool) -> Self {
        let mut sp = SoundPrepared::new(content).expect("prepare sound");
        let output = build_renderer_output(&mut sp, enhanced, use_upscaled);
        Self {
            sp,
            output,
            cursor: FRAMES,
            enhanced,
            use_upscaled,
            pcm: Vec::new(),
        }
    }

    fn silence_world_beds(&mut self) {
        if let Some(sw) = self.sp.runtime.phase.swbf2_mut() {
            sw.vehicles.buildings.clear();
            sw.ambience.triggers.clear();
        }
        self.sp.runtime.phase.director.regions.clear();
        self.sp.runtime.phase.director.static_emitters.clear();
    }

    fn init_frame(
        &mut self,
        listener_pos: Point,
        ambience_vol: f64,
        fx_vol: f64,
        vo_vol: f64,
    ) {
        let f = &mut self.sp.runtime.phase.frame;
        f.fill(0.0);
        f[frame::DT] = 1.0 / 60.0;
        f[frame::RATE] = 48000.0;
        f[frame::RUNNING] = 1.0;
        f[frame::ENHANCED] = if self.enhanced { 1.0 } else { 0.0 };
        f[frame::COLLISION] = 1.0;
        f[frame::CHANNELS] = 2.0;
        f[frame::MAX_VOICES] = 32.0;
        f[frame::VIRTUAL_VOICES] = 64.0;
        f[frame::CONFIGURATION] = 1.0;
        f[frame::PX..frame::PX + 3].copy_from_slice(&listener_pos);
        f[frame::FZ] = -1.0;
        f[frame::UY] = 1.0;
        f[frame::TEAM] = 1.0;
        f[frame::HUMAN] = 1.0;
        f[frame::OWN] = OWN as f64;
        f[frame::EFFECTS_VOLUME] = fx_vol;
        f[frame::AMBIENCE_VOLUME] = ambience_vol;
        f[frame::MUSIC_VOLUME] = 0.0;
        f[frame::VOICE_VOLUME] = vo_vol;
        f[frame::INTERFACE_VOLUME] = 1.0;
        f[frame::TICKETS1] = 100.0;
        f[frame::TICKETS2] = 100.0;
    }

    fn step_tick(&mut self, col: &mut impl SoundCollision) {
        let wall = self.output.frame as f64 / 48000.0;
        self.sp.runtime.clear_output();
        self.sp.runtime.phase.frame[frame::NOW] = wall;
        self.sp.runtime.phase.frame[frame::WALL_NOW] = wall;
        if !self.sp.runtime.phase.started {
            let mut start = [0.0; event::STRIDE];
            start[event::KIND] = event_kind::START as f64;
            self.sp.runtime.events.insert(0, start);
        }
        self.sp.runtime.step(col);
        self.sp.runtime.events.clear();
        apply_batch(&mut self.output, &self.sp.runtime);
        service_streams_sync(&mut self.sp, &mut self.output, wall, self.use_upscaled, &mut |_, _, _, _, _, _| {});
        for _ in 0..FRAMES_PER_TICK {
            if self.cursor == FRAMES {
                self.output.process();
                self.cursor = 0;
            }
            self.pcm.push(self.output.output[self.cursor]);
            self.pcm.push(self.output.output[FRAMES + self.cursor]);
            self.cursor += 1;
        }
    }
}

fn sound_meta_json(sp: &SoundPrepared, sid: usize) -> serde_json::Value {
    let Some(s) = sp.runtime.phase.engine.sounds.get(sid) else {
        return serde_json::Value::Null;
    };
    let sample_rate = s
        .entries
        .first()
        .and_then(|e| sp.runtime.phase.engine.samples.get(e.id))
        .map_or(0.0, |smp| smp.rate);
    let bus_gain = sp.runtime.phase.engine.bus_gain(s.bus);
    serde_json::json!({
        "id": sid,
        "name": sp.sound_names.get(sid).cloned().unwrap_or_default(),
        "kind": s.kind,
        "mode3d": s.mode3d,
        "gain": s.gain,
        "bus_gain": bus_gain,
        "pitch": s.pitch,
        "pitch_dev": s.pitch_dev,
        "reverb": s.reverb,
        "min_dist": s.curve.min,
        "max_dist": s.curve.max,
        "mute_dist": s.curve.mute,
        "roll_off": s.curve.roll,
        "doppler": s.doppler,
        "priority": s.priority,
        "bias": s.bias,
        "sample_rate": sample_rate,
        "entries": s.entries.len(),
    })
}

fn first_bank_sample_of(phase: &audio_control::phase::Phase, sid: usize) -> Option<usize> {
    let s = phase.engine.sounds.get(sid)?;
    if s.kind == 1 {
        return s.entries.first().map(|e| e.id);
    }
    if s.kind == 2 || s.kind == 3 {
        let def = phase.layers.definitions.get(sid)?;
        for l in &def.layers {
            if let Some(idx) = first_bank_sample_of(phase, l.sound) {
                return Some(idx);
            }
        }
    }
    None
}

fn admit_content(root: &str, spec: &str) -> (Context, BattleContent) {
    let (map, era, mode, side) = parse_mission_spec(spec);
    let selection = MissionSelection {
        family: bfe_content::GameFamily::Swbf2,
        map: map.clone(),
        era,
        mode: mode.clone(),
        seed: 1,
    };
    let mut admit_opts = bfe_sim::world::admit::Options::default();
    admit_opts.family = bfe_family::GameFamily::Swbf2;
    admit_opts.map = map.clone();
    admit_opts.side = side;
    admit_opts.mode = mode;
    admit_opts.seed = 1;
    let ctx = Context::new();
    let files = DirFiles::from_resolved_root(Path::new(root), bfe_family::GameFamily::Swbf2);
    let (_world, journal) = ctx
        .world_mission_content(&files, &admit_opts, &selection, MissionPreferences::default())
        .expect("admit mission");
    let content = Loader::from_resolved_root(root, bfe_family::GameFamily::Swbf2)
        .load_scripted_mission(&map, &journal.resources.query, &journal.resources.mission_json)
        .expect("load mission content");
    (ctx, content)
}

#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn swbf2_sound_stage_benchmark() {
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    let ground_spec = std::env::var("BFE_SWBF2_GROUND_MISSION").expect("BFE_SWBF2_GROUND_MISSION");
    let space_spec = std::env::var("BFE_SWBF2_SPACE_MISSION").expect("BFE_SWBF2_SPACE_MISSION");
    let out_dir = PathBuf::from(std::env::var("BFE_SOUND_AUDIT_DIR").expect("BFE_SOUND_AUDIT_DIR"));
    std::fs::create_dir_all(&out_dir).expect("create audit dir");

    let (g_ctx, g_content) = admit_content(&root, &ground_spec);
    let (s_ctx, s_content) = admit_content(&root, &space_spec);
    let g_probe = SoundPrepared::new(&g_content).expect("ground sound");
    let s_probe = SoundPrepared::new(&s_content).expect("space sound");

    // Discover isolated ground test sounds dynamically from loaded mission.
    let g_phase = &g_probe.runtime.phase;
    let g_sw = g_phase.swbf2().unwrap();

    // 1. Blaster: first firearm weapon in battle defs (`base == "cannon"`) with a 3D kind=1 FIRE sound.
    let blaster_snd = g_content
        .defs()
        .ok()
        .and_then(|defs| {
            defs.weapons.iter().find_map(|w| {
                let base = w.record.get("base").and_then(Value::as_str).unwrap_or("");
                if !base.eq_ignore_ascii_case("cannon") {
                    return None;
                }
                let wname = w.class.map_or("", |n| defs.names.text(n));
                let cid = g_phase.swbf2_class_by_hash(zero_hash(wname))?;
                let fire = g_phase.sound(cid, class::FIRE);
                if fire == NONE || g_sw.classes.get(cid).is_some_and(|c| c.saber_on_hum != NONE) {
                    return None;
                }
                let s = g_phase.engine.sounds.get(fire)?;
                let smp_dur = s
                    .entries
                    .first()
                    .and_then(|e| g_phase.engine.samples.get(e.id))
                    .map_or(0.0, |smp| smp.duration);
                (s.kind == 1 && s.mode3d && !s.entries.is_empty() && smp_dur > 0.08 && smp_dur < 1.5 && s.curve.mute >= 30.0)
                    .then_some(fire)
            })
        })
        .expect("discover ground blaster fire sound");

    // 2. Explosion / detonator: first grenade/ordnance/explosion class with a 3D EXPLOSION sound with samples.
    let det_snd = g_content
        .defs()
        .ok()
        .and_then(|defs| {
            defs.weapons.iter().find_map(|w| {
                let base = w.record.get("base").and_then(Value::as_str).unwrap_or("");
                if !base.eq_ignore_ascii_case("grenade") && !base.eq_ignore_ascii_case("launcher") {
                    return None;
                }
                let wname = w.class.map_or("", |n| defs.names.text(n));
                let cid = g_phase.swbf2_class_by_hash(zero_hash(wname))?;
                let ord_cid = g_sw.classes.get(cid).map_or(NONE, |c| c.ordnance_class);
                let exp_cid = if ord_cid != NONE {
                    g_sw.classes.get(ord_cid).map_or(NONE, |c| c.explosion_class)
                } else {
                    NONE
                };
                let exp = if exp_cid != NONE {
                    g_phase.sound(exp_cid, class::EXPLOSION)
                } else {
                    g_phase.sound(cid, class::EXPLOSION)
                };
                (exp != NONE && first_bank_sample_of(g_phase, exp).is_some()).then_some(exp)
            })
        })
        .or_else(|| {
            (0..g_phase.classes.len()).find_map(|cid| {
                let exp = g_phase.sound(cid, class::EXPLOSION);
                (exp != NONE && first_bank_sample_of(g_phase, exp).is_some()).then_some(exp)
            })
        })
        .expect("discover ground explosion sound");

    // 3. Saber: first weapon class with saber_turn_on + saber_on_hum + first combo with >=3 states.
    let saber_hash = {
        let mut found = 0u32;
        if let Ok(defs) = g_content.defs() {
            for w in &defs.weapons {
                let wname = w.class.map_or("", |n| defs.names.text(n));
                let h = zero_hash(wname);
                if let Some(cid) = g_phase.swbf2_class_by_hash(h) {
                    if g_sw.classes[cid].saber_turn_on != NONE && g_sw.classes[cid].saber_on_hum != NONE {
                        found = h;
                        break;
                    }
                }
            }
        }
        found
    };
    let saber_cid = g_phase.swbf2_class_by_hash(saber_hash).expect("saber class");
    let saber_combo = g_sw
        .combos
        .iter()
        .find(|c| c.states.iter().filter(|st| !st.triggers.is_empty()).count() >= 2)
        .expect("saber combo");
    let saber_combo_hash = saber_combo.combo_hash;
    let saber_states: Vec<u32> = saber_combo
        .states
        .iter()
        .filter(|st| !st.triggers.is_empty())
        .take(3)
        .map(|st| st.state_hash)
        .collect();
    let saber_swing_snd = saber_combo
        .states
        .iter()
        .find_map(|st| st.triggers.first().map(|t| t.sound))
        .unwrap_or(g_sw.classes[saber_cid].saber_on_hum);

    // 4. Footsteps: first foley row with LEFT & RIGHT sounds.
    let foot_snd = g_phase
        .foley
        .iter()
        .find_map(|row| {
            let l = row[foley::LEFT];
            if l >= 0.0 {
                let sid = l as usize;
                first_bank_sample_of(g_phase, sid).map(|_| sid)
            } else {
                None
            }
        })
        .expect("discover footstep sound");

    // 5. Space starfighter engine & cannon from space mission.
    let s_phase = &s_probe.runtime.phase;
    let (craft_hash, craft_engine_snd, cannon_hash, cannon_snd) = s_ctx
        .owned(|w| {
            let sp = w.space().expect("space world");
            let p = sp
                .profiles
                .iter()
                .find(|p| {
                    let h = zero_hash(&p.class_name);
                    s_phase.swbf2_class_by_hash(h).is_some_and(|cid| {
                        s_phase.sound(cid, class::ENGINE) != NONE
                    }) && !p.weapons.is_empty()
                })
                .expect("fighter profile");
            let ch = zero_hash(&p.class_name);
            let cid = s_phase.swbf2_class_by_hash(ch).unwrap();
            let eng = s_phase.sound(cid, class::ENGINE);
            let wh = zero_hash(&p.weapons[0].name);
            let wid = s_phase.swbf2_class_by_hash(wh).unwrap();
            let cs = s_phase.sound(wid, class::FIRE);
            (ch, eng, wh, cs)
        })
        .unwrap();

    // 6. First resolved Space ambient soundstream region (room) & open-space position.
    let space_room_pos = s_phase
        .director
        .regions
        .iter()
        .find(|r| r[region::SOUND] >= 0.0)
        .map(|r| [r[region::X], r[region::Y], r[region::Z]])
        .unwrap_or([0.0, 0.0, 0.0]);
    let space_open_pos = [0.0, 500.0, 0.0];

    let mut meta = serde_json::Map::new();
    meta.insert("blaster".into(), sound_meta_json(&g_probe, blaster_snd));
    meta.insert("detonator".into(), sound_meta_json(&g_probe, det_snd));
    meta.insert("saber_swing".into(), sound_meta_json(&g_probe, saber_swing_snd));
    meta.insert("footsteps".into(), sound_meta_json(&g_probe, foot_snd));
    meta.insert("starfighter_engine".into(), sound_meta_json(&s_probe, craft_engine_snd));
    meta.insert("space_cannon".into(), sound_meta_json(&s_probe, cannon_snd));

    // Export raw decoded source PCM for each bank event.
    for (label, content, phase, sid) in [
        ("blaster", &g_content, g_phase, blaster_snd),
        ("detonator", &g_content, g_phase, det_snd),
        ("saber_swing", &g_content, g_phase, saber_swing_snd),
        ("footsteps", &g_content, g_phase, foot_snd),
        ("starfighter_engine", &s_content, s_phase, craft_engine_snd),
        ("space_cannon", &s_content, s_phase, cannon_snd),
    ] {
        if let Some(smp_idx) = first_bank_sample_of(phase, sid) {
            if let Some((pcm, ch, rate)) = decode_raw_bank_sample(content, smp_idx) {
                write_wav_f32(&out_dir.join(format!("source_{label}.wav")), &pcm, ch as u16, rate)
                    .expect("write raw source wav");
            }
        }
    }

    // Render every isolated event under 3 modes: classic, enhanced_orig, enhanced_up.
    let modes = [
        ("classic", false, false),
        ("enhanced_orig", true, false),
        ("enhanced_up", true, true),
    ];

    for &(mode_label, enh, up) in &modes {
        // A. Blaster at 5m front, 5m right (3D pan check), and 40m front.
        for (ev_name, pos) in [
            ("blaster_5m", [0.0, 1.7, -5.0]),
            ("blaster_5m_right", [5.0, 1.7, 0.0]),
            ("blaster_40m", [0.0, 1.7, -40.0]),
        ] {
            let mut r = EventRenderer::new(&g_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 1.7, 0.0], 0.0, 1.0, 0.0);
            let mut col = FlatGround;
            for t in 0..90 {
                if t == 2 {
                    let mut ask = audio_control::engine::Ask::new(blaster_snd, WEAPONS);
                    ask.position = Some(pos);
                    r.sp.runtime.phase.play(ask);
                }
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_{ev_name}.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // B. Thermal detonator / explosion at 10m.
        {
            let mut r = EventRenderer::new(&g_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 1.7, 0.0], 0.0, 1.0, 0.0);
            let mut col = FlatGround;
            for t in 0..150 {
                if t == 2 {
                    let mut ask = audio_control::engine::Ask::new(det_snd, EXPLOSIONS);
                    ask.position = Some([0.0, 1.0, -10.0]);
                    r.sp.runtime.phase.play(ask);
                }
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_detonator_10m.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // C. Lightsaber ignite + hum + swings + hit at 2m.
        {
            let mut r = EventRenderer::new(&g_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 1.7, 0.0], 0.0, 1.0, 0.0);
            let mut col = FlatGround;
            r.sp.runtime.phase.emitters[1][emitter::ID] = 1.0;
            r.sp.runtime.phase.emitters[1][emitter::KIND] = 1.0;
            r.sp.runtime.phase.emitters[1][emitter::ALIVE] = 1.0;
            r.sp.runtime.phase.emitters[1][emitter::GENERATION] = 1.0;
            r.sp.runtime.phase.emitters[1][emitter::Y] = 1.0;
            r.sp.runtime.phase.emitters[1][emitter::Z] = -2.0;
            r.sp.runtime.phase.entity_count = 2;
            r.sp.runtime.phase.push_saber_event(SaberEvent::Ignite {
                owner: 1,
                weapon_class_hash: saber_hash,
            });
            for t in 0..180 {
                for (si, &sh) in saber_states.iter().enumerate() {
                    if t == 30 + si * 40 {
                        r.sp.runtime.phase.push_saber_event(SaberEvent::ComboState {
                            owner: 1,
                            combo_hash: saber_combo_hash,
                            state_hash: sh,
                        });
                    }
                }
                if t == 85 {
                    r.sp.runtime.phase.push_saber_event(SaberEvent::Hit {
                        owner: 1,
                        weapon_class_hash: saber_hash,
                        position: [0.0, 1.3, -2.0],
                    });
                }
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_saber_swing.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // D. Footsteps at 2m (6 steps).
        {
            let mut r = EventRenderer::new(&g_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 1.7, 0.0], 0.0, 1.0, 0.0);
            let mut col = FlatGround;
            for t in 0..150 {
                if t >= 6 && (t - 6) % 21 == 0 && t <= 115 {
                    let mut ask = audio_control::engine::Ask::new(foot_snd, FOLEY);
                    ask.position = Some([0.0, 0.0, -2.0]);
                    r.sp.runtime.phase.play(ask);
                }
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_footsteps_2m.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // E. Space cannon at 25m and 150m.
        for (ev_name, dist) in [("space_cannon_25m", 25.0), ("space_cannon_150m", 150.0)] {
            let mut r = EventRenderer::new(&s_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 0.0, 0.0], 0.0, 1.0, 0.0);
            let mut col = OpenSpace;
            let mut em = [0.0; emitter::STRIDE];
            em[emitter::ID] = 1.0;
            em[emitter::KIND] = 3.0;
            em[emitter::ALIVE] = 1.0;
            em[emitter::GENERATION] = 1.0;
            em[emitter::Z] = -dist;
            r.sp.runtime.phase.observe_emitter(&em);
            for t in 0..90 {
                if t == 2 {
                    r.sp.runtime.phase.push_space_weapon(SpaceWeaponInput {
                        key: 1,
                        owner: 1,
                        class_hash: cannon_hash,
                        fired: true,
                        firing: true,
                        spinning: false,
                        overheated: false,
                        heat: 0.0,
                        heat_threshold: 0.5,
                        reloading: false,
                        changed: false,
                        own: false,
                    });
                }
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_{ev_name}.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // F. Starfighter fly-by (-140 m -> +140 m at 80 m/s, 17 m closest approach).
        {
            let mut r = EventRenderer::new(&s_content, enh, up);
            r.silence_world_beds();
            r.init_frame([0.0, 0.0, 0.0], 0.0, 1.0, 0.0);
            let mut col = OpenSpace;
            let cid = r.sp.runtime.phase.swbf2_class_by_hash(craft_hash).unwrap();
            for t in 0..210 {
                let sec = t as f64 / 60.0;
                let x = -140.0 + 80.0 * sec;
                let mut em = [0.0; emitter::STRIDE];
                em[emitter::ID] = 1.0;
                em[emitter::KIND] = 3.0;
                em[emitter::CLASS] = cid as f64;
                em[emitter::ALIVE] = 1.0;
                em[emitter::GENERATION] = 1.0;
                em[emitter::FLYING] = 1.0;
                em[emitter::PILOTED] = 1.0;
                em[emitter::HEALTH] = 100.0;
                em[emitter::MAX_HEALTH] = 100.0;
                em[emitter::FLIGHT] = 2.0;
                em[emitter::SPEED_LIMIT] = 100.0;
                em[emitter::X] = x;
                em[emitter::Y] = 8.0;
                em[emitter::Z] = -15.0;
                em[emitter::VX] = 80.0;
                r.sp.runtime.phase.observe_emitter(&em);
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_starfighter_flyby.wav")), &r.pcm, 2, 48000).unwrap();
        }

        // G. Space ambience (room & open space).
        for (ev_name, pos) in [
            ("space_ambience_room", space_room_pos),
            ("space_ambience_open", space_open_pos),
        ] {
            let mut r = EventRenderer::new(&s_content, enh, up);
            if let Some(sw) = r.sp.runtime.phase.swbf2_mut() {
                sw.vehicles.buildings.clear();
            }
            r.init_frame(pos, 1.0, 0.0, 0.0);
            let mut col = OpenSpace;
            for _ in 0..240 {
                r.step_tick(&mut col);
            }
            write_wav_f32(&out_dir.join(format!("{mode_label}_{ev_name}.wav")), &r.pcm, 2, 48000).unwrap();
        }
    }

    std::fs::write(
        out_dir.join("metadata.json"),
        serde_json::to_string_pretty(&serde_json::Value::Object(meta)).unwrap(),
    )
    .expect("write metadata.json");
    println!("sound_stage_benchmark wrote WAVs + metadata.json to {}", out_dir.display());
    let _ = g_ctx.dispose();
    let _ = s_ctx.dispose();
}

#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn swbf2_missing_sounds_census() {
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    let specs_env = std::env::var("BFE_SWBF2_CENSUS_MISSIONS")
        .expect("BFE_SWBF2_CENSUS_MISSIONS (comma-separated map|era|mode[|side])");

    let mut total_missions = 0usize;
    let mut total_stream_missing = 0usize;
    let mut total_bank_empty = 0usize;
    let mut total_regions_missing = 0usize;
    let mut total_triggers_missing = 0usize;
    let mut total_tracks_missing = 0usize;
    let mut total_odf_missing = 0usize;
    let mut missing_by_prop: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_causes: BTreeMap<&'static str, usize> = BTreeMap::new();
    // One row per unresolved stream sound, so each reference can be classified
    // by cause against the prepared sound index and the game's own archives:
    // mission, bank, sound name hash, resolved stream id (or -1), entry count.
    let mut dump: Option<std::fs::File> = std::env::var("BFE_CENSUS_DUMP")
        .ok()
        .map(|path| std::fs::File::create(path).expect("create BFE_CENSUS_DUMP"));

    println!("\n=== 2005 MISSING SOUNDS CENSUS ===");
    for raw_spec in specs_env.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (map, era, mode, side) = parse_mission_spec(raw_spec);
        let selection = MissionSelection {
            family: bfe_content::GameFamily::Swbf2,
            map: map.clone(),
            era: era.clone(),
            mode: mode.clone(),
            seed: 1,
        };
        let mut admit_opts = bfe_sim::world::admit::Options::default();
        admit_opts.family = bfe_family::GameFamily::Swbf2;
        admit_opts.map = map.clone();
        admit_opts.side = side;
        admit_opts.mode = mode.clone();
        admit_opts.seed = 1;

        let ctx = Context::new();
        let files = DirFiles::from_resolved_root(Path::new(&root), bfe_family::GameFamily::Swbf2);
        let admitted = ctx.world_mission_content(
            &files,
            &admit_opts,
            &selection,
            MissionPreferences::default(),
        );
        let Ok((_world, journal)) = admitted else {
            println!("SKIP | {raw_spec} | admit_err={:?}", admitted.err());
            let _ = ctx.dispose();
            continue;
        };
        let loaded = Loader::from_resolved_root(&root, bfe_family::GameFamily::Swbf2)
            .load_scripted_mission(&map, &journal.resources.query, &journal.resources.mission_json);
        let Ok(content) = loaded else {
            println!("SKIP | {raw_spec} | load_err={:?}", loaded.err());
            let _ = ctx.dispose();
            continue;
        };
        let level = load_level_name(&content).unwrap_or_else(|_| "?".into());
        let sp = SoundPrepared::new(&content).expect("prepare sound");
        let p = &sp.runtime.phase;
        let sw = p.swbf2().unwrap();

        let stream_total = p.engine.sounds.iter().filter(|s| s.kind == 4).count();
        let stream_ok = p
            .engine
            .sounds
            .iter()
            .filter(|s| s.kind == 4 && s.stream != NONE && !s.entries.is_empty())
            .count();
        let stream_miss = stream_total - stream_ok;
        // Each unresolved stream sound by cause; "missing" is the only one the game plays.
        let bank_objects: Vec<serde_json::Value> = content
            .textures
            .read(&format!("audio/{level}/sound.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
            .and_then(|v| v["objects"].as_array().cloned())
            .unwrap_or_default();
        let mut streams_cache = BTreeMap::new();
        let mut causes: BTreeMap<&'static str, usize> = BTreeMap::new();
        let hash_of: std::collections::HashMap<usize, u32> =
            p.sound_names.iter().map(|(hash, id)| (*id, *hash)).collect();
        for (sid, s) in p.engine.sounds.iter().enumerate() {
            if s.kind == 4 && (s.stream == NONE || s.entries.is_empty()) {
                let hash = hash_of.get(&sid).copied().unwrap_or(0);
                let cause = stream_miss_cause(&content, &bank_objects, hash, &mut streams_cache);
                *causes.entry(cause).or_default() += 1;
                *total_causes.entry(cause).or_default() += 1;
                if let Some(file) = dump.as_mut() {
                    use std::io::Write as _;
                    let _ = writeln!(
                        file,
                        "{raw_spec}\t{level}\t{hash:#010x}\t{}\t{}\t{cause}",
                        s.stream,
                        s.entries.len()
                    );
                }
            }
        }
        println!(
            "CAUSES | {raw_spec:16} | missing={} | silent in the original: template={} not_opened={} stream_absent={} segment_absent={}",
            causes.get("missing").unwrap_or(&0),
            causes.get("template").unwrap_or(&0),
            causes.get("not_opened").unwrap_or(&0),
            causes.get("stream_absent").unwrap_or(&0),
            causes.get("segment_absent").unwrap_or(&0),
        );

        let bank_total = p.engine.sounds.iter().filter(|s| s.kind == 1).count();
        let bank_empty = p
            .engine
            .sounds
            .iter()
            .filter(|s| s.kind == 1 && s.entries.is_empty())
            .count();

        let reg_total = p.director.regions.len();
        let reg_miss = p
            .director
            .regions
            .iter()
            .filter(|r| r[region::SOUND] < 0.0)
            .count();

        let trig_total = sw.ambience.triggers.len();
        let trig_miss = sw.ambience.triggers.iter().filter(|t| t.sound == NONE).count();

        let track_total = p.director.tracks.len();
        let track_miss = p.director.tracks.iter().filter(|t| t.sound == NONE).count();

        // Check every authored ODF sound property on active battle classes against SoundPrepared.
        let mut odf_checked = 0usize;
        let mut odf_miss = 0usize;
        let mut sample_misses: Vec<String> = Vec::new();
        let sound_props = [
            "FireSound", "FireLoopSound", "ReloadSound", "OverheatSound", "ChargeSound",
            "WeaponChangeSound", "HurtSound", "DeathSound", "EngineSound", "TurnOnSound",
            "TurnOffSound", "OnSound", "HitSound", "DeflectSound", "CollisionSound",
            "CollisionOtherSound", "SoundProperty", "OrdnanceSound", "AmbientSound",
            "WarmUpSound", "BarrelSound", "BuildingSound", "DamageEffectSound",
            "OpenSound", "CloseSound", "LockedSound", "TrickSound", "FlipSound",
            "Cockpit1stPersonSound", "Cockpit3rdPersonSound", "SndHeroSpawned",
            "SndHeroDefeated", "SndHeroKiller",
        ];
        if let Ok(defs) = content.defs() {
            let check_rec = |rec: &Value, cname: &str, odf_checked: &mut usize, odf_miss: &mut usize, sample_misses: &mut Vec<String>, missing_by_prop: &mut BTreeMap<String, usize>| {
                for &prop in &sound_props {
                    let Some(val) = rec.get(prop) else { continue };
                    let raw = val.as_str().or_else(|| val.at(0).and_then(Value::as_str)).unwrap_or("").trim();
                    let tok = raw.split_whitespace().next().unwrap_or("");
                    if tok.is_empty() || tok == "0" || tok.eq_ignore_ascii_case("none") {
                        continue;
                    }
                    // Side-tagged AmbientSound entries place the sound name in the second token.
                    let tok = if prop == "AmbientSound" && raw.split_whitespace().count() >= 2 {
                        raw.split_whitespace().nth(1).unwrap_or(tok)
                    } else {
                        tok
                    };
                    *odf_checked += 1;
                    let sid = p.named(zero_hash(tok));
                    let playable = sid != NONE && {
                        let s = &p.engine.sounds[sid];
                        if s.kind == 1 || s.kind == 4 {
                            !s.entries.is_empty()
                        } else {
                            true
                        }
                    };
                    if !playable {
                        *odf_miss += 1;
                        *missing_by_prop.entry(prop.into()).or_insert(0) += 1;
                        if sample_misses.len() < 8 {
                            sample_misses.push(format!("{cname}.{prop}={tok}({})", if sid == NONE { "no_obj" } else { "no_pcm" }));
                        }
                    }
                }
            };
            for c in &defs.classes {
                let cname = defs.names.text(c.name);
                check_rec(&c.record, cname, &mut odf_checked, &mut odf_miss, &mut sample_misses, &mut missing_by_prop);
            }
            for w in &defs.weapons {
                let cname = w.class.map_or("?", |n| defs.names.text(n));
                check_rec(&w.record, cname, &mut odf_checked, &mut odf_miss, &mut sample_misses, &mut missing_by_prop);
            }
            for it in &defs.items {
                let cname = it.class.map_or("?", |n| defs.names.text(n));
                check_rec(&it.record, cname, &mut odf_checked, &mut odf_miss, &mut sample_misses, &mut missing_by_prop);
            }
            for v in &defs.vehicles {
                let cname = defs.names.text(v.name);
                check_rec(&v.record, cname, &mut odf_checked, &mut odf_miss, &mut sample_misses, &mut missing_by_prop);
            }
        }

        println!(
            "MAP | {:16} | bank={:8} | streams={} segs={:4} | stream_miss={:4}/{:4} bank_empty={:3}/{:3} | reg_miss={:2}/{:2} trig_miss={}/{} track_miss={:2}/{:2} | odf_miss={:3}/{:3} | ex={}",
            raw_spec,
            level,
            p.streams.definitions.len(),
            p.streams.segments.len(),
            stream_miss,
            stream_total,
            bank_empty,
            bank_total,
            reg_miss,
            reg_total,
            trig_miss,
            trig_total,
            track_miss,
            track_total,
            odf_miss,
            odf_checked,
            sample_misses.join(", "),
        );

        total_missions += 1;
        total_stream_missing += stream_miss;
        total_bank_empty += bank_empty;
        total_regions_missing += reg_miss;
        total_triggers_missing += trig_miss;
        total_tracks_missing += track_miss;
        total_odf_missing += odf_miss;
        let _ = ctx.dispose();
    }

    println!(
        "CENSUS_TOTAL | missions={total_missions} stream_miss={total_stream_missing} bank_empty={total_bank_empty} reg_miss={total_regions_missing} trig_miss={total_triggers_missing} track_miss={total_tracks_missing} odf_miss={total_odf_missing}"
    );
    println!("ODF_MISS_BY_PROP | {missing_by_prop:?}");
    println!(
        "CAUSES_TOTAL | missing={} | silent in the original: template={} not_opened={} stream_absent={} segment_absent={}",
        total_causes.get("missing").unwrap_or(&0),
        total_causes.get("template").unwrap_or(&0),
        total_causes.get("not_opened").unwrap_or(&0),
        total_causes.get("stream_absent").unwrap_or(&0),
        total_causes.get("segment_absent").unwrap_or(&0),
    );
}
