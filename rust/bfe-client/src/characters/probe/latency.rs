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
