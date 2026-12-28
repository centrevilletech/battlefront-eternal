//! Measurements and regression checks for issue #347: Battlefront (2004)
//! sniper recon droid movement, camera, shot, flash and sound latency vs on foot,
//! both offline (Instant Action) and online (simulated RTT + 20 Hz snapshots).
use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use crate::host::World;
use crate::input::BattleInput;
use crate::local::launch::Prepared as BattlePrepared;
use crate::local::options::Options as CliOptions;
use crate::local::publication::Publication;
use crate::local::runtime::Runtime as BattleRuntime;
use crate::local::thread::PublicationSlot;
use crate::online::cameras::Cameras;
use crate::online::clock::Clock;
use crate::online::input::Sender;
use crate::online::lightning::Guns;
use crate::online::receiver::Receiver;
use crate::online::replay::Replay;
use crate::online::sound::Sound;
use crate::online::sound_data::Prepared as SoundPrepared;
use crate::online::sound_output::AudioSettings;
use crate::scene::MapCamera;
use audio_control::layout::event_kind;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_content_native::Loader;
use bfe_family::GameFamily;
use bfe_presentation::aim::View as AimView;
use bfe_presentation::cameras::math::V8;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use std::collections::VecDeque;
use winit::{event::MouseButton, keyboard::KeyCode};

#[derive(Debug, Default)]
struct Measured {
    /// Frames (at 120 Hz) from pure W key press (no mouse motion) to first camera translation.
    cam_move: Option<usize>,
    /// Frames from pure W key press to first drawn droid/soldier translation.
    body_move: Option<usize>,
    /// Frames from mouse motion + fire press to first camera yaw change.
    turn: Option<usize>,
    /// Frames from mouse motion + fire press to first drawn droid/soldier yaw change.
    body_yaw: Option<usize>,
    /// Frames from fire press to first drawn bolt (predicted cosmetic or authoritative bolt at clock.shown).
    bolt: Option<usize>,
    /// Frames from fire press to first muzzle flash / flash light.
    flash: Option<usize>,
    /// Frames from fire press to first firing sound event.
    sound: Option<usize>,
    /// Frames between first bolt and second bolt when firing again at ShotDelay (0.20 s = 24 frames).
    second_bolt_gap: Option<usize>,
    /// Frames from reversing W -> S to first drawn deceleration and zero crossing.
    rev_decel: Option<usize>,
    rev_zero: Option<usize>,
    sound_fires: u32,
    sound_turret_fires: u32,
    auth_bolts: u32,
    predicted_shots: u32,
    /// Rounds shown at the trigger that one of the world's rounds answered.
    settled: u32,
    audio_peak: f32,
}

struct QueuedCmd {
    deliver_ms: f64,
    cmd: ClientCommand,
    look: ClientLook,
    flight: ClientFlightCommand,
    view_tick: f64,
    fire_aim: Option<[f64; 2]>,
    flight_mode: bool,
}

struct QueuedPub {
    deliver_ms: f64,
    client: u32,
    words: Vec<f64>,
    heap: Vec<f64>,
    bytes: Vec<u8>,
}

/// What the network does from the trigger press on, in milliseconds.
#[derive(Clone, Copy, Default)]
struct Trouble {
    /// How late the player's commands arrive.
    up: f64,
    /// How long every other snapshot is held back, with those behind it.
    down: f64,
}

fn measure_battle(
    family: GameFamily,
    root: &str,
    unit: &str,
    recon: bool,
    rtt_ms: f64,
    trouble: Option<Trouble>,
) -> Result<Measured, String> {
    let mut args: Vec<String> = vec![
        "--local".into(),
        "tat2".into(),
        root.into(),
        "--side".into(),
        "rep".into(),
        "--seed".into(),
        "1".into(),
        "--ai".into(),
        "classic".into(),
        "--unit".into(),
        unit.into(),
    ];
    if family == GameFamily::Swbf2 {
        args.extend(["--family".into(), "swbf2".into(), "--mode".into(), "con".into()]);
    }
    let mut options = CliOptions::parse(&args, None)?.ok_or("local options")?;
    options.bots = bfe_sim::world::admit::Bots::read("off", "medium", "full");
    let battle_prep = BattlePrepared::with_spawn_screen(&options, false)?;
    let query = battle_prep.admission.query.clone();
    let mut slot = PublicationSlot::new_preallocated();
    let mut receiver = Receiver::with_bounds(
        battle_prep.admission.registry.clone(),
        battle_prep.admission.wire_bounds,
    );
    receiver.control_family = battle_prep.admission.family;
    receiver.registry = true;
    receiver.welcomed = true;
    receiver.own.id = battle_prep.admission.player_id;
    let online = rtt_ms > 0.0;
    if online {
        receiver.clock = Clock::online();
    } else if family == GameFamily::Swbf2 {
        receiver.enable_local_infantry_view();
    }
    let mut rt = BattleRuntime::new_into_slot(
        *battle_prep.engine,
        *battle_prep.admission,
        CLOCK_START_MS,
        CLOCK_UNIX_MS,
        &mut slot,
    )?;
    Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, &mut receiver, 0.0)?;

    let content = if family == GameFamily::Swbf2 {
        Loader::from_resolved_root(root, family).load_for_family(family, "tat2", &query)?
    } else {
        Loader::detect(root).load("tat2", &query)?
    };
    if online {
        receiver.deployed = Some(
            content
                .defs()?
                .registry
                .deployed
                .iter()
                .map(|(path, _)| path.clone())
                .collect(),
        );
    } else {
        receiver.deployed_local = true;
    }
    let mut replay = Replay::new(&content)?;
    let mut cameras = Cameras::new(&content, replay.collision.clone(), replay.world)?;
    let mut sender = if family == GameFamily::Swbf2 && online {
        Sender::for_inputs(crate::input_family::WireInputs::new(family))
    } else {
        Sender::new(&[])
    };
    sender.recon_turns = cameras.recon_turns.clone();
    let guns = Guns::new(&content)?;
    let sp = SoundPrepared::new(&content)?;
    let mut sound = Sound::new(sp, replay.collision.clone(), replay.world);
    sound.ahead = (guns.ahead.clone(), guns.ids.clone());
    sound.set_audio(&AudioSettings {
        enhanced: false,
        output: "stereo".into(),
        dynamics: "normal".into(),
        mono: false,
        clarity: true,
    });
    let mut live_out = sound.output.take().unwrap();
    let audio_status = crate::audio::Status::default();
    let mut pcm_buf = vec![0.0f32; 800 * 2];
    let mut camera = MapCamera::new([0., 2., 0.], [1280, 720])?;
    let mut input = BattleInput::default();
    input.set_profile(family, &bfe_interface::Settings::new());

    let mut cmd_queue: VecDeque<QueuedCmd> = VecDeque::new();
    let mut pub_queue: VecDeque<QueuedPub> = VecDeque::new();
    // Online 20 Hz publication batching: hold ticks until a 3-tick boundary, then release all
    // with `rtt_ms / 2` downlink delay so no events are dropped while preserving 20 Hz cadence.
    let mut batch: Vec<QueuedPub> = Vec::new();
    let dt = 1. / 120.;

    let mut spawned = false;
    let mut alive_frame: Option<usize> = None;
    let mut recon_deployed = false;
    let mut settle_start: Option<usize> = None;

    // Phase 1: Pure forward movement (W only, zero mouse motion) to measure pure camera & body translation lag.
    let mut move_frame: Option<usize> = None;
    let mut base_move_cam: Option<[f64; 3]> = None;
    let mut base_move_body: Option<[f64; 3]> = None;
    // Phase 2: Reverse direction (release W, press S) after 40 frames of acceleration.
    let mut rev_frame: Option<usize> = None;
    let mut rev_vel_dir: Option<[f64; 2]> = None;
    let mut rev_speed0: f64 = 0.;
    let mut prev_drawn_pos: Option<[f64; 3]> = None;
    // Phase 3: Stop and settle, then Mouse turn (+32 counts) + FirePrimary (LMB), then 2nd FirePrimary 24 frames later.
    let mut fire_frame: Option<usize> = None;
    let mut second_fire_frame: Option<usize> = None;
    let mut base_fire_cam_yaw: Option<f64> = None;
    let mut base_fire_body_yaw: Option<f64> = None;
    let mut base_fires = 0u32;
    let mut base_turret_fires = 0u32;
    let mut first_bolt_frame: Option<usize> = None;
    let mut pending_auth_bolts: Vec<(f64, u32)> = Vec::new();
    let mut auth_bolts_seen = 0u32;

    let mut out = Measured::default();

    for frame in 1..=2000usize {
        let now = (frame as f64) * dt * 1000.;
        let step = frame % 2 == 0;

        if !spawned && frame >= 4 {
            rt.spawn_human(1, unit, "")?;
            spawned = true;
        }
        if receiver.own.alive && alive_frame.is_none() {
            alive_frame = Some(frame);
        }

        // Deploy recon droid once the soldier is confirmed alive on the client.
        let next_sec = if family == GameFamily::Swbf2 { KeyCode::Digit2 } else { KeyCode::KeyG };
        if recon && !recon_deployed && receiver.own.remote.is_none() {
            if let Some(af) = alive_frame {
                let d = frame - af;
                if d == 20 { input.key(next_sec, true); }
                else if d == 24 { input.key(next_sec, false); }
                else if d == 32 { input.mouse(MouseButton::Right, true); }
                else if d == 38 { input.mouse(MouseButton::Right, false); }
                else if d == 160 { input.key(next_sec, true); }
                else if d == 164 { input.key(next_sec, false); }
                else if d == 172 { input.mouse(MouseButton::Right, true); }
                else if d == 178 { input.mouse(MouseButton::Right, false); }
            }
        }
        if receiver.own.remote.is_some() {
            recon_deployed = true;
        }

        let ready = if recon {
            receiver.own.alive && receiver.own.remote.is_some()
        } else {
            receiver.own.alive && receiver.own.remote.is_none()
        };
        if ready && settle_start.is_none() {
            settle_start = Some(frame);
        }

        // Trigger Phase 1 (pure W movement) 120 frames after ready, on an odd frame.
        if let Some(start) = settle_start {
            if move_frame.is_none() && frame >= start + 120 && frame % 2 == 1 {
                move_frame = Some(frame);
                input.key(KeyCode::KeyW, true);
            }
        }
        // Phase 2: reverse W -> S at move_frame + 40; stop at move_frame + 100.
        if let Some(mf) = move_frame {
            if frame == mf + 40 {
                rev_frame = Some(frame);
                input.key(KeyCode::KeyW, false);
                input.key(KeyCode::KeyS, true);
            } else if frame == mf + 100 {
                input.key(KeyCode::KeyS, false);
            }
            // Phase 3: turn + fire at move_frame + 180 (odd frame, after settling).
            if fire_frame.is_none() && frame >= mf + 180 && frame % 2 == 1 {
                fire_frame = Some(frame);
                input.motion(32., 0.);
                input.mouse(MouseButton::Left, true);
                base_fires = sound.event_counts[event_kind::FIRE] as u32;
                base_turret_fires = sound.event_counts[event_kind::TURRET_FIRE] as u32;
            }
        }
        if let Some(ff) = fire_frame {
            if frame == ff + 4 {
                input.mouse(MouseButton::Left, false);
            } else if trouble.is_none() && frame == ff + 24 {
                second_fire_frame = Some(frame);
                input.mouse(MouseButton::Left, true);
            } else if frame == ff + 28 {
                input.mouse(MouseButton::Left, false);
            }
        }

        let sampled = step.then(|| {
            input.sample_battle(
                (frame / 2) as u32,
                receiver.own.generation as u32,
                true,
                16. / 9.,
                1.,
                false,
            )
        });

        if step {
            while let Some(front) = cmd_queue.front() {
                if front.deliver_ms <= now + 1e-6 {
                    let q = cmd_queue.pop_front().unwrap();
                    rt.submit(&q.cmd, &q.look, &q.flight, q.view_tick, q.fire_aim, q.flight_mode)?;
                } else {
                    break;
                }
            }
            rt.step_into_slot(&mut slot)?;
            if !online {
                Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, &mut receiver, now)?;
            } else {
                batch.push(QueuedPub {
                    deliver_ms: 0.0,
                    client: slot.client,
                    words: slot.block.words.clone(),
                    heap: slot.block.heap.clone(),
                    bytes: slot.bytes.clone(),
                });
                if (rt.tick() as u32).is_multiple_of(3) {
                    let troubled = trouble.filter(|_| fire_frame.is_some() && (rt.tick() as u32).is_multiple_of(6));
                    let held = troubled.map_or(0., |t| t.down);
                    for mut p in batch.drain(..) {
                        p.deliver_ms = now + rtt_ms * 0.5 + held;
                        pub_queue.push_back(p);
                    }
                }
            }
        }

        while let Some(front) = pub_queue.front() {
            if front.deliver_ms <= now + 1e-6 {
                let p = pub_queue.pop_front().unwrap();
                let block = bfe_sim::store::block::Block { words: p.words, heap: p.heap };
                Publication::new(&block, &p.bytes)?.deliver(p.client, &mut receiver, now)?;
            } else {
                break;
            }
        }

        sender.feedback(&mut receiver);
        if !online {
            sender.local_lateness(0);
        }
        receiver.clock.advance(dt)?;

        if let Some(((mut cmd, look, flight, _), _)) = sampled {
            cmd.first_person = Some(false);
            if !online {
                sender.local_next_tick(rt.tick() + 1.);
                sender.tick(&cmd, &look, &flight, &receiver, 0.0, now);
                cmd.sequence = sender.command_sequence();
                cmd.tick = sender.command_tick();
                rt.submit(
                    &cmd,
                    &look,
                    &flight,
                    crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest),
                    sender.fire_aim,
                    receiver.uses_flight_controls(),
                )?;
            } else {
                sender.tick(&cmd, &look, &flight, &receiver, rtt_ms, now);
                cmd.sequence = sender.command_sequence();
                cmd.tick = sender.command_tick();
                cmd_queue.push_back(QueuedCmd {
                    deliver_ms: now + rtt_ms * 0.5 + trouble.filter(|_| fire_frame.is_some()).map_or(0., |t| t.up),
                    cmd,
                    look,
                    flight,
                    view_tick: crate::online::clock::rendered_tick(receiver.clock.shown, receiver.latest),
                    fire_aim: sender.fire_aim,
                    flight_mode: receiver.uses_flight_controls(),
                });
            }
        }

        let alpha = if step { 0. } else { 0.5 };
        sender.set_loose(&input.device.loose_look(), 1., false, alpha);
        sender.preview(&receiver);
        sender.ease_walker_turn(&receiver, dt);
        if receiver.infantry_view.is_some() {
            replay.present_local(&receiver, &sender, dt);
            sender.note_replayed_zoom(replay.predicted_zoom());
        } else {
            replay.frame(&receiver, &sender);
            sender.note_replayed_zoom(replay.predicted_zoom());
            replay.present(alpha, dt, &sender.history.loose, &receiver.own);
        }
        let mut own = receiver.own;
        own.zoom = replay.display_zoom(&receiver.own);
        replay.follow(&receiver, &mut sender, &mut own, dt);
        if receiver.corrections != 0 {
            let pos = three::Vector3::new(own.position[0], own.position[1], own.position[2]);
            let aim = AimView {
                position: pos,
                feet: pos,
                yaw: sender.yaw,
                pitch: sender.pitch,
                posture: own.posture,
                air: own.air != 0,
                zoom: own.zoom,
                ..Default::default()
            }
            .sample::<V8>();
            camera.follow([aim.eye.x, aim.eye.y, aim.eye.z], sender.yaw, sender.pitch, dt);
        }
        camera.present(alpha);
        cameras.frame_unmounted(&receiver, &replay, &mut camera, dt);

        let mut frame_had_soldier_shot = false;
        let mut frame_had_auth_recon_flash = false;
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 {
                continue;
            }
            let schema = field.row[r::SCHEMA] as u32;
            let bytes = &field.bytes[..field.length];
            if schema == 1 {
                let mut c = bfe_sim::wire::cosmetics::Compact::default();
                if bfe_sim::wire::cosmetics::decode_bolt_into(1., field.row[r::TICK], bytes, &mut c).is_ok() {
                    let owner_id = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
                    if owner_id == receiver.own.id as u32 && fire_frame.is_some() {
                        pending_auth_bolts.push((c.launch_tick, c.definition as u32));
                        auth_bolts_seen += 1;
                        if guns.recon_flashes.get(c.definition as usize).copied().flatten().is_some() {
                            frame_had_auth_recon_flash = true;
                        }
                    }
                }
            } else if schema == 8 {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
                    if v["kind"] == "shot"
                        && v["ownerId"].as_f64() == Some(receiver.own.id)
                        && fire_frame.is_some()
                    {
                        frame_had_soldier_shot = true;
                    }
                }
            }
        }

        let mut listener = [0.0f64; 16];
        listener[0] = 1.;
        listener[5] = 1.;
        listener[10] = 1.;
        listener[15] = 1.;
        listener[12..15].copy_from_slice(&camera.position);
        live_out.fill(&mut pcm_buf, 2, &audio_status);
        sound.frame_for_test(&receiver, &listener, dt, Some(&replay), ([100.0; 4], false, 0));
        live_out.fill(&mut pcm_buf, 2, &audio_status);
        if fire_frame.is_some() {
            let peak = pcm_buf.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
            out.audio_peak = out.audio_peak.max(peak);
        }

        let view = &camera.snapshot().values[16..32];
        let cam_yaw = (-view[2]).atan2(-view[10]);
        let cam_pos = camera.position;
        let (body_pos, body_yaw) = if recon {
            if let Some(d) = replay.recon {
                (d.position, d.aim[0])
            } else {
                (receiver.own.remote_position, receiver.own.remote_yaw)
            }
        } else if let Some(b) = &replay.displayed {
            (b.position, b.aim_yaw)
        } else {
            (receiver.own.position, receiver.own.yaw)
        };

        let moved = |a: [f64; 3], b: [f64; 3]| (a[0] - b[0]).hypot(a[2] - b[2]) > 0.0005;
        let turned = |a: f64, b: f64| {
            let mut d = (a - b) % std::f64::consts::TAU;
            if d > std::f64::consts::PI { d -= std::f64::consts::TAU; }
            if d < -std::f64::consts::PI { d += std::f64::consts::TAU; }
            d.abs() > 1e-4
        };

        // Measure Phase 1 (pure movement).
        if move_frame.is_none() {
            base_move_cam = Some(cam_pos);
            base_move_body = Some(body_pos);
        } else if let Some(mf) = move_frame {
            if frame >= mf && frame < mf + 40 {
                if let Some(bc) = base_move_cam {
                    if out.cam_move.is_none() && moved(cam_pos, bc) {
                        out.cam_move = Some(frame - mf);
                    }
                }
                if let Some(bb) = base_move_body {
                    if out.body_move.is_none() && moved(body_pos, bb) {
                        out.body_move = Some(frame - mf);
                    }
                }
            }
        }

        // Measure Phase 2 (reverse W -> S from drawn velocity).
        if let Some(prev) = prev_drawn_pos {
            let vx = (body_pos[0] - prev[0]) / dt;
            let vz = (body_pos[2] - prev[2]) / dt;
            if let Some(rf) = rev_frame {
                if frame == rf {
                    let speed = vx.hypot(vz);
                    if speed > 0.5 {
                        rev_vel_dir = Some([vx / speed, vz / speed]);
                        rev_speed0 = speed;
                    }
                } else if frame > rf && frame < rf + 60 {
                    if let Some([dx, dz]) = rev_vel_dir {
                        let along = vx * dx + vz * dz;
                        if out.rev_decel.is_none() && along < rev_speed0 - 0.5 {
                            out.rev_decel = Some(frame - rf);
                        }
                        if out.rev_zero.is_none() && along <= 0.0 {
                            out.rev_zero = Some(frame - rf);
                        }
                    }
                }
            }
        }
        prev_drawn_pos = Some(body_pos);

        // Measure Phase 3 (mouse turn + primary fire).
        if fire_frame.is_none() {
            base_fire_cam_yaw = Some(cam_yaw);
            base_fire_body_yaw = Some(body_yaw);
        } else if let Some(ff) = fire_frame {
            let d_frames = frame - ff;
            if let Some(by) = base_fire_cam_yaw {
                if out.turn.is_none() && turned(cam_yaw, by) {
                    out.turn = Some(d_frames);
                }
            }
            if let Some(by) = base_fire_body_yaw {
                if out.body_yaw.is_none() && turned(body_yaw, by) {
                    out.body_yaw = Some(d_frames);
                }
            }
            if !replay.shots.is_empty() {
                out.predicted_shots += replay.shots.len() as u32;
            }
            let pred_recon_flash = replay
                .shots
                .iter()
                .any(|s| s.recon.is_some_and(|r| guns.recon_flashes.get(r.round).copied().flatten().is_some()));
            let bolt_now = !replay.shots.is_empty()
                || pending_auth_bolts.iter().any(|&(launch, _)| receiver.clock.shown >= launch);
            if bolt_now {
                if out.bolt.is_none() {
                    out.bolt = Some(d_frames);
                    first_bolt_frame = Some(frame);
                } else if out.second_bolt_gap.is_none() {
                    if let Some(sf) = second_fire_frame {
                        if frame >= sf {
                            let second_bolt = !replay.shots.is_empty()
                                || pending_auth_bolts
                                    .iter()
                                    .filter(|&&(launch, _)| receiver.clock.shown >= launch)
                                    .count()
                                    >= 2;
                            if second_bolt {
                                out.second_bolt_gap = Some(frame - first_bolt_frame.unwrap());
                            }
                        }
                    }
                }
            }
            let flash_now = if !recon {
                !replay.shots.is_empty() || frame_had_soldier_shot
            } else {
                pred_recon_flash || frame_had_auth_recon_flash
            };
            if out.flash.is_none() && flash_now {
                out.flash = Some(d_frames);
            }
            let fires_now = sound.event_counts[event_kind::FIRE] as u32 - base_fires;
            let turret_fires_now = sound.event_counts[event_kind::TURRET_FIRE] as u32 - base_turret_fires;
            if out.sound.is_none() && (fires_now > 0 || turret_fires_now > 0) {
                out.sound = Some(d_frames);
            }
            if frame >= ff + 120 {
                out.sound_fires = fires_now;
                out.sound_turret_fires = turret_fires_now;
                out.auth_bolts = auth_bolts_seen;
                let rounds = replay.recon_shots.iter();
                out.settled = rounds.filter(|round| round.round.is_some() && !round.refused).count() as u32;
                break;
            }
        }
        receiver.publications.clear();
    }
    rt.close();
    if recon && !recon_deployed {
        return Err("recon droid never deployed".into());
    }
    if fire_frame.is_none() {
        return Err("measurement window never finished".into());
    }
    Ok(out)
}

#[test]
#[ignore = "requires prepared Battlefront content in BFE_CONTENT_DIR"]
fn measure_2004_recon_vs_foot_latency() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    let fmt = |v: Option<usize>| match v {
        Some(f) => format!("{f} frames ({:.2} ms)", f as f64 * 1000. / 120.),
        None => "NEVER".to_string(),
    };
    let mut results = Vec::new();
    for (label, recon, rtt) in [
        ("foot_offline_0ms", false, 0.0),
        ("recon_offline_0ms", true, 0.0),
        ("foot_online_60ms", false, 60.0),
        ("recon_online_60ms", true, 60.0),
    ] {
        let m = measure_battle(GameFamily::Swbf1, &root, "rep_inf_clone_sharpshooter", recon, rtt, None)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        println!(
            "{label}: turn={} cam_move={} body_move={} body_yaw={} bolt={} flash={} sound={} gap2={} rev_decel={} rev_zero={} (pred_shots={} auth_bolts={} fires={} turret_fires={} peak={:.3})",
            fmt(m.turn),
            fmt(m.cam_move),
            fmt(m.body_move),
            fmt(m.body_yaw),
            fmt(m.bolt),
            fmt(m.flash),
            fmt(m.sound),
            fmt(m.second_bolt_gap),
            fmt(m.rev_decel),
            fmt(m.rev_zero),
            m.predicted_shots,
            m.auth_bolts,
            m.sound_fires,
            m.sound_turret_fires,
            m.audio_peak,
        );
        results.push((label, recon, m));
    }
    // Verify recon droid matches on-foot responsiveness both offline and online,
    // preserves the 0.20 s (24 frames at 120 Hz) authored ShotDelay, plays fire sound once per shot,
    // and emits a muzzle flash on the shot frame.
    for (label, recon, m) in &results {
        assert_eq!(m.turn, Some(0), "{label} camera yaw");
        assert_eq!(m.body_yaw, Some(0), "{label} body/droid yaw");
        assert_eq!(m.cam_move, Some(2), "{label} camera translation");
        assert_eq!(m.body_move, Some(2), "{label} body/droid translation");
        assert_eq!(m.bolt, Some(1), "{label} first bolt");
        assert_eq!(m.flash, Some(1), "{label} first muzzle flash");
        assert_eq!(m.sound, Some(1), "{label} first fire sound");
        if *recon {
            assert_eq!(m.second_bolt_gap, Some(24), "{label} authored 0.20 s ShotDelay");
            assert_eq!(m.sound_turret_fires, 2, "{label} exactly one fire sound per shot");
            assert!(m.audio_peak > 0.01, "{label} audible blaster fire PCM peak");
        }
    }
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn measure_2005_recon_vs_foot_latency() {
    let root = std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED");
    let fmt = |v: Option<usize>| match v {
        Some(f) => format!("{f} frames ({:.2} ms)", f as f64 * 1000. / 120.),
        None => "NEVER".to_string(),
    };
    for (label, rtt) in [("swbf2_recon_offline_0ms", 0.0), ("swbf2_recon_online_60ms", 60.0)] {
        let m = measure_battle(GameFamily::Swbf2, &root, "rep_inf_ep3_officer", true, rtt, None)
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        println!(
            "{label}: turn={} cam_move={} body_move={} body_yaw={} bolt={} sound={} rev_decel={} rev_zero={} (pred_shots={} auth_bolts={} turret_fires={} peak={:.3})",
            fmt(m.turn),
            fmt(m.cam_move),
            fmt(m.body_move),
            fmt(m.body_yaw),
            fmt(m.bolt),
            fmt(m.sound),
            fmt(m.rev_decel),
            fmt(m.rev_zero),
            m.predicted_shots,
            m.auth_bolts,
            m.sound_turret_fires,
            m.audio_peak,
        );
        assert_eq!(m.turn, Some(0), "{label} camera yaw");
        assert_eq!(m.body_yaw, Some(0), "{label} droid yaw");
        assert_eq!(m.cam_move, Some(2), "{label} camera translation");
        assert_eq!(m.body_move, Some(2), "{label} droid translation");
        assert_eq!(m.bolt, Some(1), "{label} first bolt");
        assert_eq!(m.sound, Some(1), "{label} first fire sound");
        assert!(m.auth_bolts >= 1, "{label} the world fired");
        assert_eq!((m.predicted_shots, m.settled, m.sound_turret_fires), (m.auth_bolts, m.auth_bolts, m.auth_bolts), "{label} rounds");
    }
}

/// One press of a droid's trigger on a troubled network: one round shown, one
/// heard, and the world's own round taken for it.
fn one_press_one_round(family: GameFamily, root: &str, unit: &str) {
    for (rtt, up, down) in [(60., 135., 0.), (60., 0., 120.), (60., 135., 120.), (200., 70., 60.)] {
        let m = measure_battle(family, root, unit, true, rtt, Some(Trouble { up, down }))
            .unwrap_or_else(|e| panic!("up {up} down {down}: {e}"));
        println!("rtt={rtt} up={up} down={down}: {m:?}");
        assert_eq!(m.bolt, Some(1), "rtt {rtt} up {up} down {down}: first bolt");
        assert_eq!(
            (m.auth_bolts, m.predicted_shots, m.settled, m.sound_turret_fires),
            (1, 1, 1, 1),
            "rtt {rtt} up {up} down {down}: fired, shown, answered, heard"
        );
    }
}

#[test]
#[ignore = "requires prepared Battlefront content in BFE_CONTENT_DIR"]
fn one_press_shows_one_droid_round_on_a_troubled_network_2004() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    one_press_one_round(GameFamily::Swbf1, &root, "rep_inf_clone_sharpshooter");
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn one_press_shows_one_droid_round_on_a_troubled_network_2005() {
    let root = std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED");
    one_press_one_round(GameFamily::Swbf2, &root, "rep_inf_ep3_officer");
}
