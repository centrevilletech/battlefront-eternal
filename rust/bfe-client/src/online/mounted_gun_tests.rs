//! End-to-end prepared-content verification for AT-TE and general vehicle gun
//! sounds, bolts, impacts, explosions, and muzzle flashes in both games.
use crate::generated_input::{ClientAction, ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use crate::local::launch::Prepared as BattlePrepared;
use crate::local::options::Options as CliOptions;
use crate::local::runtime::Runtime as BattleRuntime;
use crate::online::lightning::Guns;
use crate::online::replay::Replay;
use crate::online::sound::Sound;
use crate::online::sound_data::Prepared as SoundPrepared;
use crate::online::sound_output::AudioSettings;
use audio_control::layout::class as ac;
use bfe_content::Value;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_content_native::Loader;
use bfe_family::GameFamily;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::abi::context::Context;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options as AdmitOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

struct PhaseSummary {
    shots: BTreeMap<String, usize>,
    shot_channels: BTreeSet<(String, u32)>,
    bolts: BTreeMap<String, Vec<[f64; 3]>>,
    impacts: BTreeSet<String>,
    explosions: BTreeSet<String>,
    sound_hashes: BTreeSet<String>,
    max_peak: f32,
}

impl Default for PhaseSummary {
    fn default() -> Self {
        Self {
            shots: BTreeMap::new(),
            shot_channels: BTreeSet::new(),
            bolts: BTreeMap::new(),
            impacts: BTreeSet::new(),
            explosions: BTreeSet::new(),
            sound_hashes: BTreeSet::new(),
            max_peak: 0.0,
        }
    }
}

fn audit_all_vehicles(content: &bfe_content_native::BattleContent, sp: &SoundPrepared, guns: &Guns) {
    let defs = content.defs().unwrap();
    let phase = &sp.runtime.phase;
    for vehicle in &defs.vehicles {
        let vname = defs.names.text(vehicle.name);
        for (si, seat) in vehicle.seats.iter().enumerate() {
            for (wi, w) in seat.weapons.iter().enumerate() {
                let def = w.get("def").unwrap_or(&Value::Null);
                let wcls = def.get("class").and_then(Value::as_str).unwrap_or("");
                if let Some(ch) = def.get("channel").and_then(Value::as_f64) {
                    assert!(
                        ch == 0.0 || ch == 1.0,
                        "{vname} seat {si} weapon {wi} ({wcls}) has out-of-range wire channel {ch}"
                    );
                    assert_eq!(
                        ch,
                        wi.min(1) as f64,
                        "{vname} seat {si} weapon {wi} ({wcls}) channel {ch} != seat slot"
                    );
                }
                let wid = seat.weapon_ids.get(wi).copied().flatten().map(usize::from).unwrap_or(0);
                if content.family == GameFamily::Swbf1 && wid != 0 {
                    let has_known_preset = def
                        .get("MuzzleFlash")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .is_some_and(|p| {
                            p.eq_ignore_ascii_case("small_muzzle_flash")
                                || p.eq_ignore_ascii_case("med_muzzle_flash")
                                || p.eq_ignore_ascii_case("large_muzzle_flash")
                        });
                    let has_light = def.get("FlashLightRadius").and_then(Value::as_f64).is_some_and(|r| r > 0.0)
                        && def.get("FlashLightDuration").and_then(Value::as_f64).is_some_and(|d| d > 0.0);
                    if has_known_preset || has_light {
                        assert!(
                            guns.mounted_flashes.get(wid).copied().flatten().is_some(),
                            "BF1 {vname} seat {si} weapon {wi} ({wcls}) missing mounted_flash"
                        );
                    } else {
                        assert!(
                            guns.mounted_flashes.get(wid).copied().flatten().is_none(),
                            "BF1 {vname} seat {si} weapon {wi} ({wcls}) unexpectedly got mounted_flash"
                        );
                    }
                }
                if let Some(ac_id) = wid
                    .checked_sub(1)
                    .and_then(|i| sp.weapon_classes.get(i).copied())
                    .filter(|&c| c != usize::MAX)
                {
                    let has_fire = phase.classes[ac_id][ac::FIRE] >= 0.0;
                    let has_spin = phase
                        .swbf2()
                        .and_then(|sw| sw.classes.get(ac_id))
                        .is_some_and(|c| c.warm_up != audio_control::engine::NONE || c.barrel != audio_control::engine::NONE);
                    let is_tow = def
                        .get("ordnance")
                        .and_then(|o| o.get("base"))
                        .and_then(Value::as_str)
                        == Some("towcable");
                    let is_remote = def.get("base").and_then(Value::as_str) == Some("remote");
                    if !is_tow && !is_remote {
                        assert!(
                            has_fire || has_spin,
                            "{vname} seat {si} weapon {wi} ({wcls}) has neither FireSound nor spin/barrel sound"
                        );
                    }
                }
            }
        }
    }
}

fn run_atte(family: GameFamily, root: &str, enhanced_audio: bool) -> [PhaseSummary; 4] {
    let (mut battle_rt, content) = match family {
        GameFamily::Swbf1 => {
            let args: Vec<String> = ["--local", "geo1", root, "--side", "rep", "--seed", "59", "--ai", "classic"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            let options = CliOptions::parse(&args, None).unwrap().unwrap();
            let battle_prep = BattlePrepared::with_spawn_screen(&options, true).unwrap();
            let query = battle_prep.admission.query.clone();
            let rt = BattleRuntime::new(*battle_prep.engine, *battle_prep.admission, CLOCK_START_MS, CLOCK_UNIX_MS).unwrap();
            let content = Loader::detect(root).load("geo1", &query).unwrap();
            (rt, content)
        }
        GameFamily::Swbf2 => {
            let ctx = Context::new();
            let options = AdmitOptions {
                family: GameFamily::Swbf2,
                map: "geo1".into(),
                mode: "con".into(),
                side: "rep".into(),
                seed: 59,
                bots: Bots::read("classic", "medium", "full"),
                ..Default::default()
            };
            let selection = MissionSelection {
                family: GameFamily::Swbf2,
                map: "geo1".into(),
                era: "cw".into(),
                mode: "con".into(),
                seed: 59,
            };
            let preferences = MissionPreferences { direct_spawn: false, bots_per_team: Some(0), ..Default::default() };
            let (mut battle_prep, journal) =
                BattlePrepared::developer_mission_in(ctx, Path::new(root), &options, &selection, preferences).unwrap();
            battle_prep.engine.use_mission_spawn_screen();
            let rt = BattleRuntime::new(*battle_prep.engine, *battle_prep.admission, CLOCK_START_MS, CLOCK_UNIX_MS).unwrap();
            let content = Loader::from_resolved_root(root, GameFamily::Swbf2)
                .load_scripted_mission("geo1", &journal.resources.query, &journal.resources.mission_json)
                .unwrap();
            (rt, content)
        }
    };

    let sp = match family {
        GameFamily::Swbf1 => SoundPrepared::new(&content).unwrap(),
        GameFamily::Swbf2 => crate::online::sound_data_swbf2::prepare(&content).unwrap(),
    };
    let guns = Guns::new(&content).unwrap();
    audit_all_vehicles(&content, &sp, &guns);

    let mut replay = Replay::new(&content).unwrap();
    let sender = crate::online::input::Sender::default();
    let mut sound = Sound::new(sp, replay.collision.clone(), replay.world);
    sound.ahead = (guns.ahead.clone(), guns.ids.clone());
    sound.set_audio(&AudioSettings {
        enhanced: enhanced_audio,
        output: "stereo".into(),
        dynamics: "normal".into(),
        mono: false,
        clarity: true,
    });
    let mut live_out = sound.output.take().unwrap();
    let audio_status = crate::audio::Status::default();
    let mut pcm_buf = vec![0.0f32; 800 * 2];

    let defs = content.defs().unwrap();
    let atte_class_id = defs
        .registry
        .classes
        .iter()
        .position(|n| n == "rep_walk_atte")
        .map(|i| i + 1)
        .expect("rep_walk_atte in classes");
    let soldier_class = defs
        .classes
        .iter()
        .find(|c| {
            let n = defs.names.text(c.name);
            n.starts_with("rep_inf_")
                && c.points_to_unlock() == 0
                && c.base.map(|b| defs.names.text(b)) == Some("soldier")
        })
        .map(|c| defs.names.text(c.name).to_string())
        .expect("republic soldier class");

    let mut phases: [PhaseSummary; 4] = Default::default();
    let mut seat_phase = 0usize;
    let mut phase_tick = 0usize;
    let mut spawned = false;

    for step in 1..=900 {
        let mut held = 0u32;
        let mut actions = 0u32;
        let mut look = [0.0f64; 2];

        let mounted_seat = battle_rt.receiver().own.mount.map(|(_, _, s)| s);
        if mounted_seat.is_none() {
            let atte = battle_rt.receiver().active().find(|row| {
                row[r::KIND] == k::VEHICLE as f64
                    && row[r::CLASS_ID] as usize == atte_class_id
                    && row[r::HEALTH] > 0.0
                    && row[r::STATE] != 6.0
            });
            if let Some(row) = atte {
                let slot = row[r::SLOT] as usize;
                let at = [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]];
                if !spawned && step >= 5 {
                    battle_rt.spawn_human(1, &soldier_class, &format!("transport-{slot}")).unwrap();
                    spawned = true;
                }
                if battle_rt.receiver().own.alive {
                    let me = battle_rt.receiver().own.position;
                    let (dx, dz) = (at[0] - me[0], at[2] - me[2]);
                    let dist = dx.hypot(dz);
                    let mut diff = dx.atan2(dz) - battle_rt.receiver().own.yaw;
                    while diff > std::f64::consts::PI { diff -= std::f64::consts::TAU; }
                    while diff < -std::f64::consts::PI { diff += std::f64::consts::TAU; }
                    look[0] = (-diff * 150.0).clamp(-400.0, 400.0);
                    if dist > 2.5 {
                        held |= 1u32 << (ClientHeld::Forward as u32);
                    }
                    if dist < 14.0 && step % 3 == 0 {
                        actions |= 1u32 << (ClientAction::Use as u32);
                    }
                }
            }
        } else {
            phase_tick += 1;
            match seat_phase {
                0 => {
                    if (5..=25).contains(&phase_tick) {
                        held |= 1u32 << (ClientHeld::Primary as u32);
                        if phase_tick == 5 { actions |= 1u32 << (ClientAction::FirePrimary as u32); }
                    }
                    if phase_tick >= 95 { seat_phase = 1; phase_tick = 0; }
                }
                1 => {
                    if (5..=30).contains(&phase_tick) {
                        held |= 1u32 << (ClientHeld::Secondary as u32);
                        if phase_tick == 5 { actions |= 1u32 << (ClientAction::FireSecondary as u32); }
                    }
                    if phase_tick >= 80 {
                        actions |= 1u32 << (ClientAction::NextPrimary as u32);
                        seat_phase = 2;
                        phase_tick = 0;
                    }
                }
                2 => {
                    if phase_tick == 3 { look = [0.0, -300.0]; }
                    if (15..=45).contains(&phase_tick) {
                        held |= 1u32 << (ClientHeld::Primary as u32);
                        if phase_tick == 15 { actions |= 1u32 << (ClientAction::FirePrimary as u32); }
                    }
                    if phase_tick >= 110 {
                        actions |= 1u32 << (ClientAction::NextPrimary as u32);
                        seat_phase = 3;
                        phase_tick = 0;
                    }
                }
                3 => {
                    if phase_tick == 3 { look = [0.0, 200.0]; }
                    if (10..=90).contains(&phase_tick) {
                        held |= 1u32 << (ClientHeld::Primary as u32);
                        if phase_tick == 10 { actions |= 1u32 << (ClientAction::FirePrimary as u32); }
                    }
                    if phase_tick >= 120 { break; }
                }
                _ => break,
            }
        }

        let next = battle_rt.tick() + 1.0;
        let cmd = ClientCommand {
            tick: next,
            sequence: next,
            generation: battle_rt.receiver().own.generation,
            held,
            actions,
            look_count: 1,
            has_aspect: true,
            aspect: 16.0 / 9.0,
            has_mouse_scale: true,
            mouse_scale: 1.0,
            ..Default::default()
        };
        battle_rt.step(&cmd, &ClientLook { x: look[0], y: look[1] }, &ClientFlightCommand::default()).unwrap();

        let receiver = battle_rt.receiver();
        let own_pos = receiver.own.position;
        let mut listener = [0.0f64; 16];
        listener[0] = 1.0; listener[5] = 1.0; listener[10] = 1.0; listener[15] = 1.0;
        listener[12..15].copy_from_slice(&[own_pos[0], own_pos[1] + 5.0, own_pos[2]]);

        let summary = &mut phases[seat_phase];
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 { continue; }
            let schema = field.row[r::SCHEMA] as u32;
            let bytes = &field.bytes[..field.length];
            if schema == 8 {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
                    if v["kind"] == "shot" {
                        let wid = v["weaponId"].as_u64().unwrap_or(0) as usize;
                        let ch = v["channel"].as_u64().unwrap_or(99) as u32;
                        let wname = wid
                            .checked_sub(1)
                            .and_then(|i| defs.registry.weapons.get(i))
                            .cloned()
                            .unwrap_or_default();
                        *summary.shots.entry(wname.clone()).or_default() += 1;
                        summary.shot_channels.insert((wname, ch));
                    }
                }
            } else if schema == 1 {
                let mut c = bfe_sim::wire::cosmetics::Compact::default();
                if bfe_sim::wire::cosmetics::decode_bolt_into(1.0, field.row[r::TICK], bytes, &mut c).is_ok() {
                    let dname = (c.definition as usize)
                        .checked_sub(1)
                        .and_then(|i| defs.registry.combat.get(i))
                        .map(|(n, _)| n.clone())
                        .unwrap_or_default();
                    summary.bolts.entry(dname).or_default().push(c.view.position.unwrap_or_default());
                }
            } else if schema == 2 {
                let mut c = bfe_sim::wire::cosmetics::Compact::default();
                if bfe_sim::wire::cosmetics::decode_bolt_into(2.0, field.row[r::TICK], bytes, &mut c).is_ok() {
                    let dname = (c.definition as usize)
                        .checked_sub(1)
                        .and_then(|i| defs.registry.combat.get(i))
                        .map(|(n, _)| n.clone())
                        .unwrap_or_default();
                    summary.impacts.insert(dname);
                }
            } else if schema == 5 && bytes.len() == 33 {
                let def_id = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
                let dname = def_id
                    .checked_sub(1)
                    .and_then(|i| defs.registry.combat.get(i))
                    .map(|(n, _)| n.clone())
                    .unwrap_or_default();
                summary.explosions.insert(dname);
            }
        }

        live_out.fill(&mut pcm_buf, 2, &audio_status);
        replay.present_local_infantry(receiver, &sender);
        sound.frame_for_test(receiver, &listener, 1.0 / 60.0, Some(&replay), ([100.0; 4], false, 0));
        live_out.fill(&mut pcm_buf, 2, &audio_status);
        let peak = pcm_buf.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        summary.max_peak = summary.max_peak.max(peak);
        if let Some(arr) = sound.bench()["wv"].as_array() {
            for voice in arr {
                if let Some(h) = voice.get(0).and_then(serde_json::Value::as_str) {
                    summary.sound_hashes.insert(h.to_string());
                }
            }
        }
        battle_rt.receiver_mut().publications.clear();
    }
    battle_rt.close();
    phases
}

#[test]
#[ignore = "requires prepared Battlefront content in BFE_CONTENT_DIR"]
fn atte_all_seats_2004() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    for enhanced in [false, true] {
        let p = run_atte(GameFamily::Swbf1, &root, enhanced);
        // Seat 0: heavy front cannons
        assert!(p[0].shots.get("rep_weap_walk_atte_cannon_heavy").copied().unwrap_or(0) >= 2, "BF1 seat 0 shots (enh={enhanced})");
        assert!(p[0].sound_hashes.contains("0xaba2958e"), "BF1 seat 0 sound (enh={enhanced})");
        assert!(p[0].max_peak > 0.05, "BF1 seat 0 audio peak (enh={enhanced})");
        // Seat 1: main turret / particle cannon
        assert!(p[2].shots.get("rep_weap_walk_atte_turretcannon").copied().unwrap_or(0) >= 1, "BF1 seat 1 shots (enh={enhanced})");
        assert!(p[2].bolts.values().any(|v| !v.is_empty()), "BF1 seat 1 bolts (enh={enhanced})");
        assert!(!p[2].impacts.is_empty(), "BF1 seat 1 impacts (enh={enhanced})");
        assert!(!p[2].explosions.is_empty(), "BF1 seat 1 explosions (enh={enhanced})");
        assert!(p[2].sound_hashes.contains("0x1bfef2ff"), "BF1 seat 1 particle cannon sound (enh={enhanced})");
        assert!(p[2].max_peak > 0.05, "BF1 seat 1 audio peak (enh={enhanced})");
        // Seat 2: rear guns
        assert!(p[3].shots.get("rep_weap_walk_atte_cannon").copied().unwrap_or(0) >= 2, "BF1 seat 2 shots (enh={enhanced})");
        assert!(p[3].bolts.values().any(|v| !v.is_empty()), "BF1 seat 2 bolts (enh={enhanced})");
        assert!(!p[3].impacts.is_empty(), "BF1 seat 2 impacts (enh={enhanced})");
        assert!(!p[3].explosions.is_empty(), "BF1 seat 2 explosions (enh={enhanced})");
        assert!(p[3].sound_hashes.contains("0xaba2958e"), "BF1 seat 2 sound (enh={enhanced})");
        assert!(p[3].max_peak > 0.05, "BF1 seat 2 audio peak (enh={enhanced})");
    }
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn atte_all_seats_2005() {
    let root = std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED");
    for enhanced in [false, true] {
        let p = run_atte(GameFamily::Swbf2, &root, enhanced);
        // Seat 0 weapon 0: front lasers
        assert!(p[0].shots.get("rep_weap_walk_atte_laser").copied().unwrap_or(0) >= 2, "BF2 seat 0 laser shots (enh={enhanced})");
        assert!(p[0].shot_channels.contains(&("rep_weap_walk_atte_laser".into(), 0)), "BF2 laser channel=0");
        assert!(p[0].sound_hashes.contains("0xaba2958e"), "BF2 seat 0 laser sound (enh={enhanced})");
        assert!(p[0].max_peak > 0.05, "BF2 seat 0 laser peak (enh={enhanced})");
        // Seat 0 weapon 1: twin recoilless cannons (2 barrels >= 1 m apart)
        assert!(p[1].shots.get("rep_weap_walk_atte_recoilless").copied().unwrap_or(0) >= 2, "BF2 seat 0 recoilless shots (enh={enhanced})");
        assert!(p[1].shot_channels.contains(&("rep_weap_walk_atte_recoilless".into(), 1)), "BF2 recoilless channel=1");
        let rec_bolts = p[1].bolts.values().find(|v| v.len() >= 2).expect("BF2 recoilless twin bolts");
        let sep = ((0..3).map(|i| (rec_bolts[0][i] - rec_bolts[1][i]).powi(2)).sum::<f64>()).sqrt();
        assert!(sep > 1.0, "BF2 recoilless barrels should be >1m apart, got {sep}");
        assert!(p[1].sound_hashes.contains("0x947a4760"), "BF2 seat 0 recoilless sound (enh={enhanced})");
        assert!(p[1].max_peak > 0.05, "BF2 seat 0 recoilless peak (enh={enhanced})");
        // Seat 1: main turret / particle cannon (previously dropped by channel=2)
        assert!(p[2].shots.get("rep_weap_walk_atte_turret_cannon").copied().unwrap_or(0) >= 1, "BF2 seat 1 particle cannon shots (enh={enhanced}): {:?}", p[2].shots);
        assert!(p[2].shot_channels.contains(&("rep_weap_walk_atte_turret_cannon".into(), 0)), "BF2 particle cannon channel=0");
        assert!(p[2].bolts.values().any(|v| !v.is_empty()), "BF2 seat 1 particle cannon bolts (enh={enhanced})");
        assert!(!p[2].impacts.is_empty(), "BF2 seat 1 particle cannon impacts (enh={enhanced})");
        assert!(!p[2].explosions.is_empty(), "BF2 seat 1 particle cannon explosions (enh={enhanced})");
        assert!(p[2].sound_hashes.contains("0x1bfef2ff"), "BF2 seat 1 particle cannon sound 0x1bfef2ff (enh={enhanced}): {:?}", p[2].sound_hashes);
        assert!(p[2].max_peak > 0.05, "BF2 seat 1 particle cannon peak (enh={enhanced})");
        // Seat 2: rear chaingun (previously 100% dropped by channel=2)
        assert!(p[3].shots.get("rep_weap_walk_atte_rear_gun").copied().unwrap_or(0) >= 3, "BF2 seat 2 rear gun shots (enh={enhanced}): {:?}", p[3].shots);
        assert!(p[3].shot_channels.contains(&("rep_weap_walk_atte_rear_gun".into(), 0)), "BF2 rear gun channel=0");
        assert!(p[3].bolts.values().any(|v| v.len() >= 3), "BF2 seat 2 rear gun bolts (enh={enhanced})");
        assert!(!p[3].impacts.is_empty(), "BF2 seat 2 rear gun impacts (enh={enhanced})");
        assert!(p[3].sound_hashes.contains("0x56cb02e6"), "BF2 seat 2 rear chaingun warmup spin sound 0x56cb02e6 (enh={enhanced}): {:?}", p[3].sound_hashes);
        assert!(p[3].sound_hashes.contains("0x42b3025a"), "BF2 seat 2 rear chaingun barrel sound 0x42b3025a (enh={enhanced}): {:?}", p[3].sound_hashes);
        assert!(p[3].max_peak > 0.02, "BF2 seat 2 rear chaingun peak (enh={enhanced})");
    }
}

/// The AT-ST's gunner is sent his rocket's controls while he steers it and the seat's again after, the
/// rocket is published for everyone, and the client has its model, flame and seat pivot.
#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn atst_rocket_reaches_the_client_2005() {
    let root = std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED");
    let ctx = Context::new();
    let options = AdmitOptions {
        family: GameFamily::Swbf2,
        map: "hot1".into(),
        mode: "con".into(),
        side: "imp".into(),
        seed: 59,
        bots: Bots::read("classic", "medium", "full"),
        ..Default::default()
    };
    let selection = MissionSelection { family: GameFamily::Swbf2, map: "hot1".into(), era: "gcw".into(), mode: "con".into(), seed: 59 };
    let preferences = MissionPreferences { direct_spawn: true, bots_per_team: Some(0), ..Default::default() };
    let (prepared, journal) = BattlePrepared::developer_mission_in(ctx.clone(), Path::new(&root), &options, &selection, preferences).unwrap();
    let mut battle = BattleRuntime::new(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS).unwrap();
    let content = Loader::from_resolved_root(&root, GameFamily::Swbf2)
        .load_scripted_mission("hot1", &journal.resources.query, &journal.resources.mission_json)
        .unwrap();
    let defs = content.defs().unwrap();

    let class = defs.vehicles.iter().find(|v| defs.names.text(v.name) == "imp_walk_atst_snow").expect("the AT-ST");
    let template = &content.content.vehicle_templates[class.template.unwrap()];
    let rig = super::hulls::rig_records(template, class, bfe_content_native::loader::authored_json(&class.record)).unwrap();
    assert_eq!(rig["seats"][1]["view"]["pivot"][1].as_f64(), Some(8.0), "the gunner looks from the walker's head");

    let (id, def) = defs
        .registry
        .combat
        .iter()
        .enumerate()
        .find(|(_, (_, def))| def.get("class").and_then(Value::as_str) == Some("com_weap_veh_guided_rocket_ord"))
        .map(|(i, (_, def))| (i + 1, def))
        .expect("the rocket is in the registry");
    let model = def.get("GeometryName").and_then(Value::as_str).unwrap();
    assert!(content.content.weapon_models.get(model).is_some_and(|m| !m.is_empty()), "{model} is loaded");
    assert!(super::combat::swbf2::RemoteEngine::read(def).scales(30.0).0.is_some_and(|flame| flame > 0.0));
    let effects = &content.effects.iter().find(|(name, _)| name == "battle").unwrap().1.handles;
    for key in ["ThrustEffect", "ContrailEffect"] {
        let name = def.get(key).and_then(Value::as_str).unwrap();
        assert!(effects.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)), "{name} is loaded");
    }

    let bit = |n: u32| 1u32 << n;
    let mut placed = false;
    let (mut flown, mut public, mut top, mut pitches) = (0, 0, 0.0f64, [f64::INFINITY, f64::NEG_INFINITY]);
    let mut back = false;
    for step in 1..=600 {
        let own = &battle.receiver().own;
        if !placed && step >= 15 && own.alive {
            placed = ctx
                .owned(|w| {
                    let body = w.human_body()?;
                    let slot = w.soldier_spots().into_iter().find(|s| s.3 == body.position)?.0;
                    let mut at = None;
                    w.vehicle_positions(|_, name, alive, position, _| {
                        if alive && at.is_none() && String::from_utf16_lossy(name) == "imp_walk_atst_snow" { at = Some(position); }
                    });
                    let [x, y, z] = at?;
                    Some(w.probe_place(slot, [x, y, z - 3.5], 0.0))
                })
                .unwrap()
                == Some(true);
        }
        let (mut held, mut actions, mut look) = (0, 0, 0.0);
        match (own.mount, own.remote) {
            (_, Some(_)) => {
                held = bit(ClientHeld::Primary as u32);
                if flown < 15 { look = -30.0; }
                if flown == 45 {
                    held |= bit(ClientHeld::Secondary as u32);
                    actions = bit(ClientAction::FireSecondary as u32);
                }
            }
            (Some((_, _, 1)), _) if flown > 0 => {
                back = true;
                break;
            }
            (Some((_, _, 1)), _) => held = bit(ClientHeld::Primary as u32),
            (Some(_), _) if step % 10 == 0 => actions = bit(ClientAction::NextPrimary as u32),
            (None, _) if placed && step % 5 == 0 => actions = bit(ClientAction::Use as u32),
            _ => {}
        }
        let next = battle.tick() + 1.0;
        let command = ClientCommand {
            tick: next,
            sequence: next,
            generation: own.generation,
            held,
            actions,
            look_count: 1,
            has_aspect: true,
            aspect: 16.0 / 9.0,
            has_mouse_scale: true,
            mouse_scale: 1.0,
            ..Default::default()
        };
        battle.step(&command, &ClientLook { x: 0.0, y: look }, &ClientFlightCommand { scale: 1.0, curve: 1.0, ..Default::default() }).unwrap();
        let receiver = battle.receiver();
        if let Some((slot, generation, sent)) = receiver.own.remote {
            assert_eq!(sent, id);
            assert!(receiver.own.mount.is_none(), "one set of controls at a time");
            flown += 1;
            let [x, y, z] = receiver.own.remote_velocity;
            top = top.max((x * x + y * y + z * z).sqrt());
            pitches = [pitches[0].min(receiver.own.remote_pitch), pitches[1].max(receiver.own.remote_pitch)];
            public += usize::from(receiver.active().any(|row| {
                row[r::KIND] == k::REMOTE as f64
                    && row[r::ID] == f64::from(slot)
                    && row[r::GENERATION] == generation as f64
                    && row[r::DEFINITION_ID] as usize == id
            }));
        }
        battle.receiver_mut().publications.clear();
    }
    assert_eq!(battle.refusals(), 0, "every command was taken");
    battle.close();
    println!("rocket: {flown} ticks steered, {public} published, {top:.1} m/s, pitch {pitches:?}, back in the seat: {back}");
    assert!(flown > 30 && public > 30, "steered and published");
    assert!(top > 50.0 && pitches[1] - pitches[0] > 0.05, "boosted and steered");
    assert!(back, "the seat's controls again");
}
