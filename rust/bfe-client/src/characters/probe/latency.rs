//! Fixed timestamps, real local world and display samples. Excludes OS delivery, GPU and scanout.
use super::*;
use crate::{input::BattleInput, online::{input::Sender, replay::Replay}};
use bfe_family::GameFamily;
use winit::{event::MouseButton, keyboard::KeyCode};

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn input_to_frame() -> Result<(), String> {
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: "tan1".into(), era: "cw".into(), mode: "con".into(), seed: 1,
    };
    let (mut battle, content) = open_with_content(selection, "cis".into(), Some("cis_inf_engineer"),
        MissionPreferences { bots_per_team: Some(0), direct_spawn: true, ..Default::default() })?;
    let mut replay = Replay::new(&content)?;
    let mut sender = Sender::new(&[]);
    let mut input = BattleInput::default();
    input.set_profile(GameFamily::Swbf2, &bfe_interface::Settings::new());
    let r = &mut battle.receiver;
    r.deployed_local = true;
    r.enable_local_infantry_view();
    let slot = &mut battle.slot;
    let dt = 1. / 120.;
    let event = 121;
    let mut before = None;
    let mut first = [None; 4];
    for frame in 1..=event + 20 {
        let now = f64::from(frame) * dt * 1000.;
        let step = frame % 2 == 0;
        if frame == event {
            input.key(KeyCode::KeyW, true);
            input.motion(32., 0.);
            input.mouse(MouseButton::Left, true);
            println!("event frame={frame} ms={now:.2} world={} shown={:.2} schema={} class={}", battle.rt.tick(), r.clock.shown, r.own.body_schema, r.own.class);
        }
        let command = step.then(|| input.sample_battle(frame / 2, r.own.generation as u32, true, 4112. / 2580., 1., false));
        if step {
            battle.rt.step_into_slot(slot)?;
            Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, r, now)?;
            r.infantry = slot.infantry;
            r.infantry_view.as_mut().unwrap().publish(&r.own);
        }
        sender.feedback(r);
        sender.local_lateness(0);
        r.clock.advance(dt)?;
        if let Some(((mut cmd, look, flight, _), _)) = command {
            let controls = Controls::default();
            cmd.first_person = Some(false);
            sender.local_next_tick(battle.rt.tick() + 1.);
            sender.tick_with_infantry(&cmd, &look, &flight, Some(controls), r, 0., now);
            cmd.sequence = sender.command_sequence();
            cmd.tick = sender.command_tick();
            battle.rt.submit(&cmd, &look, &flight, r.clock.shown, sender.fire_aim, false)?;
            battle.rt.infantry_input(cmd.sequence, controls)?;
        }
        let alpha = if step { 0. } else { 0.5 };
        sender.set_loose(&input.device.loose_look(), 1., false, alpha);
        sender.preview(r);
        sender.ease_walker_turn(r, dt);
        replay.present_local(r, &sender, dt);
        sender.note_replayed_zoom(replay.predicted_zoom());
        let mut own = r.own;
        replay.follow(r, &mut sender, &mut own, dt);
        battle.characters.present_records(r, Some(&replay), None, false);
        r.publications.clear();
        let id = (own.id as u32, own.generation as u32);
        if frame >= event - 1 {
            assert!(own.alive);
            assert_eq!(battle.characters.named("cis_inf_engineer").map(|m| battle.characters.registry(m)), Some(r.own.class));
            let feet = battle.characters.feet_world(id).unwrap();
            let (pos, yaw, model) = *before.get_or_insert((own.position, sender.yaw, feet));
            let moved = |p: [f64; 3], q: [f64; 3]| (p[0] - q[0]).hypot(p[2] - q[2]) > 0.0001;
            let changes = [sender.yaw != yaw, !replay.shots.is_empty(), moved(own.position, pos), moved(feet, model)];
            for ((at, changed), name) in first.iter_mut().zip(changes).zip(["turn", "shot", "movement", "model"]) {
                if changed && at.is_none() {
                    *at = Some(frame - event);
                    println!("{name} frame={frame} ms={now:.2} frames={} delay_ms={:.2} stamp={} world={} shown={:.2}",
                        frame - event, f64::from(frame - event) * dt * 1000., sender.command_tick(), battle.rt.tick(), r.clock.shown);
                }
            }
        }
    }
    assert_eq!(first, [Some(0), Some(1), Some(2), Some(2)]);
    Ok(())
}

#[test]
#[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
fn first_person_arms_and_side_roll_match_predicted_instant_action() -> Result<(), String> {
    use crate::online::first_person2::{synthetic_roll_curves, synthetic_views_for_class, RollInput};
    use bfe_presentation::cameras::motion::Motion;
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: "tan1".into(), era: "cw".into(), mode: "con".into(), seed: 1,
    };
    let (mut battle, content) = open_with_content(selection, "cis".into(), Some("cis_inf_engineer"),
        MissionPreferences { bots_per_team: Some(0), direct_spawn: true, ..Default::default() })?;
    let mut replay = Replay::new(&content)?;
    let mut sender = Sender::new(&[]);
    let mut input = BattleInput::default();
    input.set_profile(GameFamily::Swbf2, &bfe_interface::Settings::new());
    let r = &mut battle.receiver;
    r.deployed_local = true;
    r.enable_local_infantry_view();
    let slot = &mut battle.slot;
    let dt = 1. / 120.;
    let event = 121u32;
    let mut views = None;
    let mut roll_input = RollInput::default();
    let mut motion = Motion::new();
    let keys = synthetic_roll_curves();
    let identity = three::Matrix4::default().elements;
    let mut before = None;
    let mut first = [None; 4]; // [camera, model, arms, roll_tilt]
    let mut peak_tilt = 0.0_f64;
    for frame in 1..=event + 90 {
        let now = f64::from(frame) * dt * 1000.;
        let step = frame.is_multiple_of(2);
        if frame == event {
            input.key(KeyCode::KeyA, true);
        }
        let rolling = (event..event + 12).contains(&frame);
        let command = step.then(|| input.sample_battle(frame / 2, r.own.generation as u32, true, 4112. / 2580., 1., false));
        if step {
            battle.rt.step_into_slot(slot)?;
            Publication::new(&slot.block, &slot.bytes)?.deliver(slot.client, r, now)?;
            r.infantry = slot.infantry;
            r.infantry_view.as_mut().unwrap().publish(&r.own);
        }
        sender.feedback(r);
        sender.local_lateness(0);
        r.clock.advance(dt)?;
        if let Some(((mut cmd, look, flight, _), _)) = command {
            let controls = Controls { roll: rolling, ..Default::default() };
            cmd.first_person = Some(true);
            sender.local_next_tick(battle.rt.tick() + 1.);
            sender.tick_with_infantry(&cmd, &look, &flight, Some(controls), r, 0., now);
            cmd.sequence = sender.command_sequence();
            cmd.tick = sender.command_tick();
            battle.rt.submit(&cmd, &look, &flight, r.clock.shown, sender.fire_aim, false)?;
            battle.rt.infantry_input(cmd.sequence, controls)?;
        }
        let alpha = if step { 0. } else { 0.5 };
        sender.set_loose(&input.device.loose_look(), 1., false, alpha);
        sender.preview(r);
        sender.ease_walker_turn(r, dt);
        replay.present_local(r, &sender, dt);
        sender.note_replayed_zoom(replay.predicted_zoom());
        let mut own = r.own;
        replay.follow(r, &mut sender, &mut own, dt);
        battle.characters.present_records(r, Some(&replay), None, false);
        let id = (own.id as u32, own.generation as u32);
        if own.alive && r.own.class != 0 {
            let views = views.get_or_insert_with(|| synthetic_views_for_class(r.own.class));
            views.observe_predicted(r, &replay, None);
            let shown = replay.swbf2_predicted_ticks().map_or(r.clock.shown, |(_, s)| s);
            let (dive, clock) = roll_input.frame(views.side_roll(shown));
            motion.roll = clock;
            if let Some(body) = &replay.displayed {
                motion.update(
                    dt,
                    body.posture as usize,
                    body.air.map_or(0, |a| a as usize + 1),
                    dive,
                    three::Vector3::new(body.velocity[0], body.velocity[1], body.velocity[2]),
                    true,
                    &keys,
                );
            }
            views.frame_predicted(r, &replay, &identity, 0., dt, false);
            if frame >= event - 1 {
                let feet = battle.characters.feet_world(id).unwrap();
                let hand = views.hand_world().unwrap();
                let (pos, model, hand0) = *before.get_or_insert((own.position, feet, hand));
                let moved = |p: [f64; 3], q: [f64; 3]| (p[0] - q[0]).hypot(p[2] - q[2]) > 0.0001;
                let arms_moved = (0..16).any(|i| (hand[i] - hand0[i]).abs() > 1e-4);
                let tilt = motion.offset();
                peak_tilt = peak_tilt.min(tilt.y);
                let changes = [moved(own.position, pos), moved(feet, model), arms_moved, tilt.length() > 1e-4];
                for ((at, changed), name) in first.iter_mut().zip(changes).zip(["camera", "model", "arms", "roll_tilt"]) {
                    if changed && at.is_none() {
                        *at = Some(frame - event);
                        println!("{name} frame={frame} ms={now:.2} frames={} delay_ms={:.2} shown={shown:.2} clock_shown={:.2}",
                            frame - event, f64::from(frame - event) * dt * 1000., r.clock.shown);
                    }
                }
            }
        }
        r.publications.clear();
    }
    assert_eq!(first, [Some(2), Some(2), Some(2), Some(2)], "Instant Action [camera, model, arms, roll_tilt] frame lag: {first:?}");
    assert!(peak_tilt < -0.35, "Instant Action roll tilt peak: {peak_tilt}");
    Ok(())
}
