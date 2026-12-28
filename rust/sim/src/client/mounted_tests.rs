//! Mounted weapon prediction restores its checkpoint on every display frame.
//! Replay the same unacknowledged command on both sides of a correction.
use super::*;
use crate::collision::CollisionOwner;
use crate::combat::defs::{Js, JsObj};
use crate::gen::{ClientArsenalTail, ClientWeapons, Weapon};
use crate::prediction::reconcile::{target_lead, LeadTargetInput};
use crate::store::DefId;
use bfe_family::GameFamily;
use std::rc::Rc;

fn session(family: GameFamily, secondary_channel: Option<Js>, rounds: f64) -> ClientPrediction {
    let mut owner = ClientPrediction::default();
    owner.configure_actor_for_family(&[0.], family).unwrap();
    if family == GameFamily::Swbf2 {
        owner.configure_swbf2(super::swbf2_tests::tuning()).unwrap();
    }
    for (slot, channel) in [None, secondary_channel].into_iter().enumerate() {
        let mut fields = vec![
            (Rc::from("base"), Js::Str("cannon".into())),
            (Rc::from("ShotDelay"), Js::Num(0.05)),
            (Rc::from("RoundsPerClip"), Js::Num(0.)),
            (Rc::from("ShotsPerSalvo"), Js::Num(rounds)),
        ];
        if let Some(value) = channel {
            fields.push((Rc::from("channel"), value));
        }
        let def = Rc::new(JsObj { fields, def: None });
        owner.arsenal.defs.set(DefId(slot as u32 + 1), weapons::Session::class(def));
    }
    owner
}

fn command(tick: f64, sequence: f64, held: u32, presses: u32) -> ClientCommand {
    let mut actions = 0;
    if presses & PRIMARY != 0 { actions |= 1 << Action::FirePrimary as u8; }
    if presses & SECONDARY != 0 { actions |= 1 << Action::FireSecondary as u8; }
    ClientCommand { tick, sequence, generation: 3., sent: true, held, actions, ..Default::default() }
}

fn replay(owner: &mut ClientPrediction, authority_tick: f64, source: f64, commands: &[ClientCommand]) -> Vec<ClientShot> {
    let mut words = vec![0.; ClientFrame::WORDS];
    let weapons_at = append_record(&mut words, ClientWeapons::WORDS, &ClientWeapons { count: 2 }, ClientWeapons::put);
    for id in [1, 2] {
        let weapon = owner.initial_weapon(DefId(id)).unwrap();
        append_record(&mut words, Weapon::WORDS, &weapon, Weapon::put);
    }
    let tail = ClientArsenalTail { primary: 0., secondary: 0., zoom_step: 0., barrels_count: 2 };
    append_record(&mut words, ClientArsenalTail::WORDS, &tail, ClientArsenalTail::put);
    words.extend([4., 7.]);
    let mounts_at = words.len() as u32;
    for advance in [false, true] {
        append_record(&mut words, ClientMount::WORDS, &ClientMount { advance, tow: false }, ClientMount::put);
    }
    let commands_at = words.len() as u32;
    for command in commands {
        append_record(&mut words, ClientCommand::WORDS, command, ClientCommand::put);
    }
    ClientFrame {
        mode: ClientMode::Mounted, epoch: 1., identity: 2., generation: 3., source, authority_tick,
        ignored: -1., weapons_at, weapons_words: mounts_at - weapons_at, mounts_at, mounts_count: 2,
        commands_at, commands_count: commands.len() as u32, ..Default::default()
    }.put(&mut words, &mut Vec::new());
    owner.predict_session(&words, &mut CollisionOwner::new().state).unwrap();
    let result = ClientResult::take(&owner.output, &[]);
    owner.output[result.shots_at as usize..].as_chunks::<{ ClientShot::WORDS }>().0.iter()
        .take(result.shots_count as usize).map(|row| ClientShot::take(row, &[])).collect()
}

#[test]
fn first_secondary_round_at_85ms_survives_the_correction_window_once() {
    // Both native senders use 60 Hz, two ticks of margin and a 24-tick cap.
    let tick = target_lead(LeadTargetInput {
        hz: 60., margin: 2., max_lead: 24., worst_gap: 0., extra: 0.,
        extrapolate: true, estimate: None, latest: 100., round_trip_seconds: 0.085,
    }).bounded.floor();
    assert_eq!(tick, 107.);
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        let mut owner = session(family, None, 1.);
        let pending = [command(tick, 12., SECONDARY, SECONDARY)];
        let shots = replay(&mut owner, 100., 41., &pending);
        assert_eq!(shots.len(), 1);
        assert_eq!((shots[0].tick, shots[0].weapon, shots[0].button), (tick, 1, 1));
        let gun = shots[0].visual_gun.as_ref().unwrap();
        assert_eq!((gun.index, gun.barrel), (1., 7.));
        for authority in 100..=109 {
            assert!(replay(&mut owner, authority as f64, 41., &pending).is_empty());
        }
        assert!(replay(&mut owner, 110., 41., &[]).is_empty());
    }
}

#[test]
fn synthetic_idle_step_and_same_tick_primary_leave_secondary_available() {
    let mut owner = session(GameFamily::Swbf1, Some(Js::Null), 1.);
    assert!(replay(&mut owner, 20., 1., &[command(20., 1., 0, 0)]).is_empty());
    let both = [command(21., 2., PRIMARY, PRIMARY), command(21., 3., PRIMARY | SECONDARY, SECONDARY)];
    let first = replay(&mut owner, 20., 1., &both[..1]);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].button, 0);
    let next = replay(&mut owner, 20., 1., &both);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].button, 1);
    assert!(replay(&mut owner, 20., 1., &both).is_empty());
}

#[test]
fn a_late_press_keeps_its_identity_across_release_and_changes_with_the_seat() {
    let mut owner = session(GameFamily::Swbf2, None, 1.);
    let pending = [command(29., 5., PRIMARY, PRIMARY), command(32., 6., 0, 0)];
    assert_eq!(replay(&mut owner, 30., 71., &pending[..1]).len(), 1);
    assert!(replay(&mut owner, 31., 71., &pending).is_empty());
    assert_eq!(replay(&mut owner, 31., 72., &pending).len(), 1);
    assert!(replay(&mut owner, 31., 72., &pending).is_empty());
}

#[test]
fn held_salvos_keep_authored_channel_and_advance_past_previously_shown_barrels() {
    let mut owner = session(GameFamily::Swbf1, Some(Js::Num(0.)), 2.);
    let pending = [command(41., 8., SECONDARY, SECONDARY), command(44., 9., SECONDARY, 0)];
    for (count, tick, barrel) in [(1, 41., 7.), (2, 44., 9.)] {
        let shots = replay(&mut owner, 40., 1., &pending[..count]);
        assert_eq!(shots.len(), 2);
        for (i, shot) in shots.iter().enumerate() {
            assert_eq!((shot.tick, shot.weapon, shot.button), (tick, 1, 0));
            assert_eq!(shot.visual_gun.as_ref().unwrap().barrel, barrel + i as f64);
        }
    }
    assert!(replay(&mut owner, 40., 1., &pending).is_empty());
}

#[test]
fn correcting_a_held_guns_cadence_does_not_replay_an_already_drawn_interval() {
    let mut owner = session(GameFamily::Swbf2, None, 1.);
    let pending = [
        command(101., 1., PRIMARY, PRIMARY),
        command(104., 2., PRIMARY, 0),
        command(106., 3., PRIMARY, 0),
        command(108., 4., PRIMARY, 0),
    ];
    let first = replay(&mut owner, 100., 5., &pending[..2]);
    assert_eq!(first.iter().map(|shot| shot.tick).collect::<Vec<_>>(), [101., 104.]);
    assert!(replay(&mut owner, 100., 5., &pending[..3]).is_empty());
    // With the press still pending, the new checkpoint replays 102, 105,
    // 108 instead. Only the last lies beyond the interval already drawn.
    let corrected = replay(&mut owner, 101., 5., &pending);
    assert_eq!(corrected.iter().map(|shot| shot.tick).collect::<Vec<_>>(), [108.]);
    assert_eq!(corrected[0].visual_gun.as_ref().unwrap().barrel, 4.);
}

#[test]
fn a_delayed_mounted_shot_replays_the_fraction_held_at_release() {
    let mut owner = session(GameFamily::Swbf2, None, 1.);
    let fields = vec![
        (Rc::from("base"), Js::Str("cannon".into())),
        (Rc::from("MaxPressedTime"), Js::Num(0.2)),
        (Rc::from("InitialSalvoDelay"), Js::Num(0.05)),
        (Rc::from("ShotDelay"), Js::Num(0.25)),
        (Rc::from("RoundsPerClip"), Js::Num(0.)),
    ];
    owner.arsenal.defs.set(DefId(1), weapons::Session::class(Rc::new(JsObj { fields, def: None })));
    let pending = [
        command(101., 1., PRIMARY, PRIMARY),
        command(107., 2., 0, 0),
        command(110., 3., 0, 0),
    ];
    assert!(replay(&mut owner, 100., 41., &pending[..2]).is_empty());
    let shots = replay(&mut owner, 100., 41., &pending);
    assert_eq!(shots.len(), 1);
    assert_eq!(shots[0].tick, 110.);
    assert!((shots[0].charge - 0.5).abs() < 1e-9);
    assert!(replay(&mut owner, 100., 41., &pending).is_empty());
}
