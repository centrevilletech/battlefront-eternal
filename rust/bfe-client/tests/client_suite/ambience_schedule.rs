//! Five-minute ambient region, trigger, and battle-start cue scheduling audit
//! for Battlefront (2004) and Battlefront II (2005) using prepared game data.
//!
//! Run on prepared data (no retail assets committed):
//! `BFE_CONTENT_DIR=... BFE_SWBF2_CONTENT_DIR=... cargo test -p bfe-client --test client_suite -- ambience_schedule:: --ignored --nocapture`

use audio_control::engine::{AMBIENCE, MUSIC, NONE};
use audio_control::layout::*;
use audio_control::{Collision as SoundCollision, Hit, Point};
use bfe_client::online::sound_data::Prepared as SoundPrepared;
use bfe_content_native::{GameFamily, Loader};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

struct EmptyCollision;
impl SoundCollision for EmptyCollision {
    fn cast(&mut self, _from: Point, _direction: Point, _reach: f64) -> Option<Hit> {
        None
    }
}

fn read_index(path: &Path) -> serde_json::Value {
    let raw = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

struct CueStats {
    plays: usize,
    category: usize,
    looping: bool,
    interval: f64,
    interval_dev: f64,
    duration: f64,
}

fn step_prepared_for_seconds(
    sp: &mut SoundPrepared,
    listener: Point,
    seconds: usize,
    enable_triggers: bool,
    tickets: (f64, f64),
) -> BTreeMap<String, CueStats> {
    let p = &mut sp.runtime.phase;
    p.set_starting_tickets(200.0, 200.0);
    for row in &mut sp.music {
        row[music_slot::START] = 200.0;
        sp.runtime.input[..row.len()].copy_from_slice(row);
        sp.runtime.import(import::MUSIC_SLOT, row.len());
    }
    let p = &mut sp.runtime.phase;
    if enable_triggers {
        if let Some(sw) = p.swbf2_mut() {
            for tr in &mut sw.ambience.triggers {
                tr.enabled = true;
            }
        }
    }
    p.frame[frame::RATE] = 48000.0;
    p.frame[frame::RUNNING] = 1.0;
    p.frame[frame::ENHANCED] = 0.0;
    p.frame[frame::CHANNELS] = 2.0;
    p.frame[frame::MAX_VOICES] = 32.0;
    p.frame[frame::VIRTUAL_VOICES] = 64.0;
    p.frame[frame::TEAM] = 1.0;
    p.frame[frame::HUMAN] = 1.0;
    p.frame[frame::OWN] = -1.0;
    p.frame[frame::PX] = listener[0];
    p.frame[frame::PY] = listener[1];
    p.frame[frame::PZ] = listener[2];
    p.frame[frame::FZ] = -1.0;
    p.frame[frame::UY] = 1.0;
    p.frame[frame::EFFECTS_VOLUME] = 1.0;
    p.frame[frame::AMBIENCE_VOLUME] = 1.0;
    p.frame[frame::MUSIC_VOLUME] = 1.0;
    p.frame[frame::VOICE_VOLUME] = 1.0;
    p.frame[frame::INTERFACE_VOLUME] = 1.0;
    p.frame[frame::TICKETS1] = tickets.0;
    p.frame[frame::TICKETS2] = tickets.1;
    p.frame[frame::WATER_LEVEL] = f64::NEG_INFINITY;

    let mut counts: BTreeMap<String, CueStats> = BTreeMap::new();
    let dt = 1.0 / 60.0;
    let mut now = 0.0;
    for tick_idx in 0..(seconds * 60) {
        now += dt;
        sp.runtime.clear_output();
        sp.runtime.events.clear();
        if tick_idx == 0 {
            let mut start = [0.0; event::STRIDE];
            start[event::KIND] = event_kind::START as f64;
            sp.runtime.events.push(start);
        }
        sp.runtime.phase.frame[frame::DT] = dt;
        sp.runtime.phase.frame[frame::NOW] = now;
        sp.runtime.phase.frame[frame::WALL_NOW] = now;
        sp.runtime.step(&mut EmptyCollision);

        let reqs = sp.runtime.phase.streams.requests.clone();
        for req in reqs {
            if req.operation != request_kind::LOAD {
                continue;
            }
            let seg = sp.runtime.phase.streams.segments[req.segment];
            let p = &sp.runtime.phase;
            let v = req.voice;
            let sv = audio_control::streams::STREAM_VOICES;
            let mut matched: Option<(usize, usize)> = None;
            for i in 0..p.director.regions.len() {
                let h = p.director.region_voices[i];
                if p.streams.playing(h) && h as usize % sv == v {
                    matched = Some((p.director.regions[i][region::SOUND] as usize, AMBIENCE));
                    break;
                }
            }
            if matched.is_none() {
                if let Some(sw) = p.swbf2() {
                    for tr in &sw.ambience.triggers {
                        if tr.is_stream && p.streams.playing(tr.voice) && tr.voice as usize % sv == v {
                            matched = Some((tr.sound, AMBIENCE));
                            break;
                        }
                    }
                }
            }
            if matched.is_none() {
                for t in &p.director.tracks {
                    if t.playing() && p.engine.sounds.get(t.sound).is_some_and(|s| s.stream == seg.stream) {
                        matched = Some((t.sound, MUSIC));
                        break;
                    }
                }
            }
            if let Some((sound_id, cat)) = matched {
                let s = &p.engine.sounds[sound_id];
                let name = sp
                    .sound_names
                    .get(sound_id)
                    .cloned()
                    .unwrap_or_else(|| format!("sound#{sound_id}"));
                let entry = counts.entry(name).or_insert(CueStats {
                    plays: 0,
                    category: cat,
                    looping: s.looping,
                    interval: s.interval,
                    interval_dev: s.interval_dev,
                    duration: seg.duration,
                });
                entry.plays += 1;
            }
            assert!(sp.runtime.phase.streams.ready(
                &mut sp.runtime.phase.engine,
                req.voice,
                req.generation,
                req.part,
                req.sample,
                seg.duration,
                seg.channels,
            ));
        }
    }
    counts
}

fn find_non_looping_regions(sp: &SoundPrepared) -> Vec<(usize, Point, String, f64)> {
    let p = &sp.runtime.phase;
    let mut out = Vec::new();
    for (i, row) in p.director.regions.iter().enumerate() {
        if row[region::SOUND] < 0.0 {
            continue;
        }
        let sid = row[region::SOUND] as usize;
        if let Some(s) = p.engine.sounds.get(sid) {
            if !s.looping || s.interval > 0.0 || s.interval_dev > 0.0 {
                let name = sp.sound_names.get(sid).cloned().unwrap_or_default();
                out.push((i, [row[region::X], row[region::Y], row[region::Z]], name, s.interval));
            }
        }
    }
    out
}

#[test]
#[ignore = "requires prepared 2004 content via BFE_CONTENT_DIR"]
fn endor_2004_solo_and_online_five_minute_schedule() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR");
    let content = Loader::detect(&root).load("end1", "side=all").expect("load end1");

    // 1. Solo: test 5 minutes (300 s) at each non-looping region's center.
    let sp_probe = SoundPrepared::new(&content).expect("prepare end1 sound");
    let flagged = find_non_looping_regions(&sp_probe);
    assert_eq!(flagged.len(), 2, "expected 2 non-looping ambient regions on end1");
    let mut solo_failures = Vec::new();
    for (idx, pos, name, interval) in &flagged {
        let mut sp = SoundPrepared::new(&content).expect("prepare end1 sound");
        let counts = step_prepared_for_seconds(&mut sp, *pos, 300, false, (200.0, 200.0));
        let summary: Vec<String> = counts
            .iter()
            .map(|(k, v)| format!("{k}={} (loop={},iv={}s,dur={:.2}s)", v.plays, v.looping as u8, v.interval, v.duration))
            .collect();
        eprintln!("[SOLO end1 reg#{idx} {name} iv={interval}s] 300s: {}", summary.join(", "));
        let plays = counts.get(name).map_or(0, |v| v.plays);
        let expected_max = ((300.0 / interval).floor() as usize) + 1;
        if plays == 0 || plays > expected_max {
            solo_failures.push(format!("SOLO end1 {name}: plays={plays} in 300s (expected 1..={expected_max})"));
        }
    }

    // 2. Online lifecycle: respawn (RETARGET), pause/resume, leave/re-enter range,
    //    repeated ticket-start resends (import::MUSIC_SLOT + set_starting_tickets), and fresh battle.
    let horn1_pos = flagged[0].1;
    let horn1_name = flagged[0].2.clone();
    let horn1_idx = flagged[0].0;
    let dt = 1.0 / 60.0;

    let run_online_battle = || -> (usize, usize) {
        let mut sp = SoundPrepared::new(&content).expect("prepare end1 sound (online)");
        sp.runtime.phase.set_starting_tickets(200.0, 200.0);
        for row in &mut sp.music {
            row[music_slot::START] = 200.0;
            sp.runtime.input[..row.len()].copy_from_slice(row);
            sp.runtime.import(import::MUSIC_SLOT, row.len());
        }
        let p = &mut sp.runtime.phase;
        p.frame[frame::RATE] = 48000.0;
        p.frame[frame::RUNNING] = 1.0;
        p.frame[frame::CHANNELS] = 2.0;
        p.frame[frame::MAX_VOICES] = 32.0;
        p.frame[frame::VIRTUAL_VOICES] = 64.0;
        p.frame[frame::TEAM] = 1.0;
        p.frame[frame::HUMAN] = 1.0;
        p.frame[frame::OWN] = -1.0;
        p.frame[frame::PX] = horn1_pos[0];
        p.frame[frame::PY] = horn1_pos[1];
        p.frame[frame::PZ] = horn1_pos[2];
        p.frame[frame::FZ] = -1.0;
        p.frame[frame::UY] = 1.0;
        for k in [
            frame::EFFECTS_VOLUME,
            frame::AMBIENCE_VOLUME,
            frame::MUSIC_VOLUME,
            frame::VOICE_VOLUME,
            frame::INTERFACE_VOLUME,
        ] {
            p.frame[k] = 1.0;
        }
        p.frame[frame::TICKETS1] = 200.0;
        p.frame[frame::TICKETS2] = 200.0;
        p.frame[frame::WATER_LEVEL] = f64::NEG_INFINITY;

        let mut now = 0.0;
        let mut horn1_loads = 0usize;
        let mut start_music_loads = 0usize;
        for tick_idx in 0..(300 * 60) {
            now += dt;
            sp.runtime.clear_output();
            sp.runtime.events.clear();
            if tick_idx == 0 {
                let mut ev = [0.0; event::STRIDE];
                ev[event::KIND] = event_kind::START as f64;
                sp.runtime.events.push(ev);
            }
            if tick_idx == 90 * 60 {
                let mut ev = [0.0; event::STRIDE];
                ev[event::KIND] = event_kind::RETARGET as f64;
                sp.runtime.events.push(ev);
            }
            if tick_idx == 120 * 60 {
                let mut ev = [0.0; event::STRIDE];
                ev[event::KIND] = event_kind::PAUSE as f64;
                ev[event::VALUE] = 1.0;
                sp.runtime.events.push(ev);
            }
            if tick_idx == 125 * 60 {
                let mut ev = [0.0; event::STRIDE];
                ev[event::KIND] = event_kind::PAUSE as f64;
                ev[event::VALUE] = 0.0;
                sp.runtime.events.push(ev);
            }
            if tick_idx == 160 * 60 {
                sp.runtime.phase.frame[frame::PX] = horn1_pos[0] + 1000.0;
            }
            if tick_idx == 170 * 60 {
                sp.runtime.phase.frame[frame::PX] = horn1_pos[0];
            }
            // Simulate periodic online battle-state resend (tickets + starting tickets).
            if tick_idx % (30 * 60) == 0 && tick_idx > 0 {
                sp.runtime.phase.set_starting_tickets(200.0, 200.0);
                for row in &mut sp.music {
                    row[music_slot::START] = 200.0;
                    sp.runtime.input[..row.len()].copy_from_slice(row);
                    sp.runtime.import(import::MUSIC_SLOT, row.len());
                }
            }
            // Drop tickets after 5 s so battle moves into stage 1 like normal play.
            if tick_idx >= 5 * 60 {
                sp.runtime.phase.frame[frame::TICKETS1] = 190.0;
                sp.runtime.phase.frame[frame::TICKETS2] = 190.0;
            }
            sp.runtime.phase.frame[frame::DT] = dt;
            sp.runtime.phase.frame[frame::NOW] = now;
            sp.runtime.phase.frame[frame::WALL_NOW] = now;
            sp.runtime.step(&mut EmptyCollision);

            let reqs = sp.runtime.phase.streams.requests.clone();
            for req in reqs {
                if req.operation != request_kind::LOAD {
                    continue;
                }
                let seg = sp.runtime.phase.streams.segments[req.segment];
                let sv = audio_control::streams::STREAM_VOICES;
                let h = sp.runtime.phase.director.region_voices[horn1_idx];
                if sp.runtime.phase.streams.playing(h) && h as usize % sv == req.voice {
                    horn1_loads += 1;
                }
                if let Some(slot0) = sp.runtime.phase.director.slots[1][0] {
                    let t0 = &sp.runtime.phase.director.tracks[slot0.track];
                    if t0.playing()
                        && sp
                            .runtime
                            .phase
                            .engine
                            .sounds
                            .get(t0.sound)
                            .is_some_and(|s| s.stream == seg.stream)
                    {
                        start_music_loads += 1;
                    }
                }
                assert!(sp.runtime.phase.streams.ready(
                    &mut sp.runtime.phase.engine,
                    req.voice,
                    req.generation,
                    req.part,
                    req.sample,
                    seg.duration,
                    seg.channels,
                ));
            }
        }
        (horn1_loads, start_music_loads)
    };

    let (online1, start_mus1) = run_online_battle();
    let (online2, start_mus2) = run_online_battle();
    eprintln!("[ONLINE end1 {horn1_name} battle1] 300s horn1={online1}, start_music={start_mus1}");
    eprintln!("[ONLINE end1 {horn1_name} battle2] 300s horn1={online2}, start_music={start_mus2}");
    if !(4..=7).contains(&online1) {
        solo_failures.push(format!("ONLINE end1 battle1 {horn1_name}: plays={online1} in 300s (expected 4..=7)"));
    }
    if online1 != online2 {
        solo_failures.push(format!("ONLINE end1 new battle mismatch: {online1} vs {online2}"));
    }
    if start_mus1 != 1 || start_mus2 != 1 {
        solo_failures.push(format!("ONLINE end1 start music mismatch: {start_mus1}, {start_mus2} (expected 1)"));
    }
    assert!(solo_failures.is_empty(), "Endor schedule failures:\n{}", solo_failures.join("\n"));
}

#[test]
#[ignore = "requires prepared 2004 and 2005 content via BFE_CONTENT_DIR and BFE_SWBF2_CONTENT_DIR"]
fn all_maps_2004_and_2005_five_minute_ambience_and_start_cue_audit() {
    let mut violations = Vec::new();
    let mut audited_bf1 = 0usize;
    let mut audited_bf2 = 0usize;
    let mut bf1_regions_total = 0usize;
    let mut bf1_regions_non_loop_no_interval = 0usize;
    let mut bf2_regions_total = 0usize;
    let mut bf2_regions_non_loop_no_interval = 0usize;
    let mut bf2_triggers_total = 0usize;
    let mut bf2_triggers_non_loop_no_interval = 0usize;

    if let Ok(root1) = std::env::var("BFE_CONTENT_DIR") {
        let idx = read_index(&Path::new(&root1).join("audio/index.json"));
        let maps = idx["maps"].as_object().expect("2004 audio/index.json maps");
        let mut tested = BTreeSet::new();
        eprintln!("=== 2004 (BF1) 5-MINUTE AMBIENCE & START CUE AUDIT ===");
        for (map, _sub) in maps {
            let map_json_path = Path::new(&root1).join("maps").join(map).join("map.json");
            let map_json = read_index(&map_json_path);
            let missions: Vec<String> = map_json["missions"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            for mission in missions {
                if mission.ends_with("_h") {
                    continue;
                }
                let sub = idx["missions"][&mission]
                    .as_str()
                    .or_else(|| idx["maps"][map].as_str())
                    .unwrap_or("");
                if !tested.insert((map.clone(), sub.to_string())) {
                    continue;
                }
                let query = format!("mission={mission}");
                let Ok(content) = Loader::detect(&root1).load(map, &query) else {
                    continue;
                };
                let Ok(sp_probe) = SoundPrepared::new(&content) else {
                    continue;
                };
                audited_bf1 += 1;
                let mut probe_points: Vec<(String, Point)> = Vec::new();
                for (i, row) in sp_probe.runtime.phase.director.regions.iter().enumerate() {
                    bf1_regions_total += 1;
                    if row[region::SOUND] < 0.0 {
                        continue;
                    }
                    let sid = row[region::SOUND] as usize;
                    if let Some(s) = sp_probe.runtime.phase.engine.sounds.get(sid) {
                        if !s.looping && s.interval == 0.0 && s.interval_dev == 0.0 {
                            bf1_regions_non_loop_no_interval += 1;
                        }
                        if !s.looping || s.interval > 0.0 {
                            probe_points.push((format!("reg{i}"), [row[region::X], row[region::Y], row[region::Z]]));
                        }
                    }
                }
                if probe_points.is_empty() {
                    let pos = sp_probe
                        .runtime
                        .phase
                        .director
                        .regions
                        .first()
                        .map_or([0.0, 0.0, 0.0], |r| [r[region::X], r[region::Y], r[region::Z]]);
                    probe_points.push(("default".into(), pos));
                }
                for (tag, pos) in probe_points {
                    let mut sp = SoundPrepared::new(&content).expect("prepare");
                    let counts = step_prepared_for_seconds(&mut sp, pos, 300, false, (200.0, 200.0));
                    let summary: Vec<String> = counts
                        .iter()
                        .map(|(name, st)| {
                            let kind = if st.category == MUSIC { "MUS" } else { "AMB" };
                            let min_iv = (st.interval - st.interval_dev).max(1.0);
                            let flag = if st.category == AMBIENCE && !st.looping && st.interval > 0.0 && st.plays > ((300.0 / min_iv).floor() as usize) + 2 {
                                violations.push(format!("BF1 {map}/{sub}@{tag}: {name} plays={} (interval={}s, dur={:.2}s)", st.plays, st.interval, st.duration));
                                " [EXCESSIVE]"
                            } else {
                                ""
                            };
                            format!("{kind}:{name}={}(loop={},iv={:.0}s,dur={:.1}s){flag}", st.plays, st.looping as u8, st.interval, st.duration)
                        })
                        .collect();
                    eprintln!("BF1 {map:<5} {sub:<8} @{tag:<7} | {}", summary.join(", "));
                }
            }
        }
        eprintln!(
            "BF1 summary: audited={audited_bf1} sublevels, regions={bf1_regions_total}, non_loop_no_interval={bf1_regions_non_loop_no_interval}"
        );
        assert!(audited_bf1 > 0, "no BF1 maps audited from {root1}");
    }

    if let Ok(root2) = std::env::var("BFE_SWBF2_CONTENT_DIR") {
        let content_root = if Path::new(&root2).join("audio/index.json").exists() {
            Path::new(&root2).to_path_buf()
        } else {
            Path::new(&root2).join("swbf2/.content")
        };
        let idx = read_index(&content_root.join("audio/index.json"));
        let missions_map = idx["missions"].as_object().expect("2005 audio/index.json missions");
        let mut tested = BTreeSet::new();
        eprintln!("=== 2005 (BF2) 5-MINUTE AMBIENCE, TRIGGER & START CUE AUDIT ===");
        for (mission, sub_val) in missions_map {
            let sub = sub_val.as_str().unwrap_or("");
            let map = &mission[..4.min(mission.len())];
            if !tested.insert((map.to_string(), sub.to_string())) {
                continue;
            }
            let query = format!("mission={mission}");
            let content = match Loader::detect(&content_root).load_for_family(GameFamily::Swbf2, map, &query) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("BF2 {map:<5} {sub:<8} LOAD ERR: {e}");
                    continue;
                }
            };
            let sp_probe = match SoundPrepared::new(&content) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("BF2 {map:<5} {sub:<8} SOUND ERR: {e}");
                    continue;
                }
            };
            audited_bf2 += 1;
            let mut probe_points: Vec<(String, Point, bool)> = Vec::new();
            for (i, row) in sp_probe.runtime.phase.director.regions.iter().enumerate() {
                bf2_regions_total += 1;
                if row[region::SOUND] < 0.0 {
                    continue;
                }
                let sid = row[region::SOUND] as usize;
                if let Some(s) = sp_probe.runtime.phase.engine.sounds.get(sid) {
                    if !s.looping && s.interval == 0.0 && s.interval_dev == 0.0 {
                        bf2_regions_non_loop_no_interval += 1;
                    }
                    if !s.looping || s.interval > 0.0 {
                        probe_points.push((format!("reg{i}"), [row[region::X], row[region::Y], row[region::Z]], false));
                    }
                }
            }
            if let Some(sw) = sp_probe.runtime.phase.swbf2() {
                for (i, tr) in sw.ambience.triggers.iter().enumerate() {
                    bf2_triggers_total += 1;
                    if tr.sound != NONE {
                        if let Some(s) = sp_probe.runtime.phase.engine.sounds.get(tr.sound) {
                            if !s.looping && s.interval == 0.0 && s.interval_dev == 0.0 {
                                bf2_triggers_non_loop_no_interval += 1;
                            }
                        }
                        probe_points.push((format!("trig{i}"), [tr.matrix[12], tr.matrix[13], tr.matrix[14]], true));
                    }
                }
            }
            if probe_points.is_empty() {
                let pos = sp_probe
                    .runtime
                    .phase
                    .director
                    .regions
                    .first()
                    .map_or([0.0, 0.0, 0.0], |r| [r[region::X], r[region::Y], r[region::Z]]);
                probe_points.push(("default".into(), pos, false));
            }
            for (tag, pos, enable_trig) in probe_points {
                let mut sp = SoundPrepared::new(&content).expect("prepare swbf2");
                let counts = step_prepared_for_seconds(&mut sp, pos, 300, enable_trig, (200.0, 200.0));
                let summary: Vec<String> = counts
                    .iter()
                    .map(|(name, st)| {
                        let kind = if st.category == MUSIC { "MUS" } else { "AMB" };
                        let min_iv = (st.interval - st.interval_dev).max(1.0);
                        let flag = if st.category == AMBIENCE && !st.looping && st.interval > 0.0 && st.plays > ((300.0 / min_iv).floor() as usize) + 2 {
                            violations.push(format!("BF2 {map}/{sub}@{tag}: {name} plays={} (interval={}±{}s, dur={:.2}s)", st.plays, st.interval, st.interval_dev, st.duration));
                            " [EXCESSIVE]"
                        } else {
                            ""
                        };
                        format!("{kind}:{name}={}(loop={},iv={:.0}s,dur={:.1}s){flag}", st.plays, st.looping as u8, st.interval, st.duration)
                    })
                    .collect();
                eprintln!("BF2 {map:<5} {sub:<8} @{tag:<7} | {}", summary.join(", "));
            }
        }
        eprintln!(
            "BF2 summary: audited={audited_bf2} sublevels, regions={bf2_regions_total} (non_loop_no_interval={bf2_regions_non_loop_no_interval}), triggers={bf2_triggers_total} (non_loop_no_interval={bf2_triggers_non_loop_no_interval})"
        );
        assert!(audited_bf2 > 0, "no BF2 maps audited from {}", content_root.display());
    }

    assert!(
        audited_bf1 + audited_bf2 > 0,
        "no content audited: set BFE_CONTENT_DIR and/or BFE_SWBF2_CONTENT_DIR"
    );
    assert!(
        violations.is_empty(),
        "excessive ambient cue repeats detected:\n{}",
        violations.join("\n")
    );
}
