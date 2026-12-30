//! Invented weapon records and a motor sink with no audio or device dependencies.
use super::*;
use crate::app::gamepad::rumble::{RumbleSink, MAX_PULSES, MAX_PULSE_SECS};
use crate::input::controller::VibrationLevel;
use bfe_content::{defs::WeaponDef, zero_hash::fnv1a_hex};
use bfe_sim::{gen, store::DefId};

#[derive(Default)]
struct Sink(Motors);
impl RumbleSink for Sink {
    fn write(&mut self, motors: Motors) {
        self.0 = motors;
    }
}

fn feed(family: GameFamily, json: &str) -> BattleFeed {
    let mut defs = Defs::default();
    defs.registry.weapons.push("test_gun".into());
    defs.weapons.push(WeaponDef {
        owner: 0,
        slot: 0,
        class: None,
        base: None,
        geometry: None,
        record: bfe_content::json::parse(json).unwrap(),
        muzzle: None,
        item: None,
        registry_id: Some(1),
    });
    BattleFeed::new(family, &defs, vec![false, true], vec![1])
}

fn play(feed: &mut BattleFeed, mixer: &mut RumbleMixer, sink: &mut Sink) -> Motors {
    feed.drain_into(mixer, true, &mut 0.);
    mixer.sync(sink);
    sink.0
}

#[test]
fn missing_fields_fall_back_per_motor_but_zero_and_the_2004_path_are_distinct() {
    let class = BattleCue::Fire(WeaponRumble::Blaster);
    let (fallback, _) = pulse_for_cue(class).unwrap();
    for (family, json) in [
        (
            GameFamily::Swbf1,
            r#"{"RecoilStrengthHeavy":0,"RecoilLengthLight":0}"#,
        ),
        (GameFamily::Swbf2, "{}"),
        (
            GameFamily::Swbf2,
            r#"{"RecoilStrengthHeavy":"NaN","RecoilLengthLight":-1}"#,
        ),
    ] {
        let mut f = feed(family, json);
        f.fire(1, false, 0);
        if family == GameFamily::Swbf1 {
            assert_eq!(f.queue, [class]);
        }
        assert_eq!(
            play(&mut f, &mut RumbleMixer::default(), &mut Sink::default()),
            fallback
        );
    }
    let mut partial = feed(GameFamily::Swbf2, r#"{"recoilStrengthHEAVY":"0"}"#);
    partial.fire(1, false, 0);
    assert_eq!(
        play(
            &mut partial,
            &mut RumbleMixer::default(),
            &mut Sink::default()
        ),
        Motors {
            strong: 0,
            weak: fallback.weak
        }
    );
    let mut off = feed(
        GameFamily::Swbf2,
        r#"{"RecoilStrengthHeavy":0,"RecoilLengthLight":0}"#,
    );
    off.fire(1, false, 0);
    let mut mixer = RumbleMixer::default();
    assert_eq!(
        play(&mut off, &mut mixer, &mut Sink::default()),
        Motors::ZERO
    );
    assert_eq!(mixer.active_count(), 0);
}

#[test]
fn space_hash_uses_authored_strength_and_the_cockpit_channel_fallback() {
    let mut f = feed(GameFamily::Swbf2, r#"{"RecoilStrengthLight":0}"#);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let mut frame = space::Frame::default();
    let gun = space::instruments::Weapon {
        index: 1,
        clip: None,
        heat: None,
        overheated: false,
        refire: None,
    };
    frame.cockpit = Some(space::instruments::Cockpit {
        mount: Mount::Fighter(1),
        slot: 2,
        generation: 3,
        seat: 1,
        can_land: false,
        flight_state: 2,
        team: 1,
        hull: 1.,
        hull_max: 1.,
        speed: 0.,
        speed_max: 0.,
        energy: 0.,
        energy_max: 0.,
        weapons: [None, Some(gun)],
        target: None,
    });
    let hash = audio_control::swbf2::zero_hash("test_gun");
    let mut hull = space::Hull {
        id: 2,
        generation: 3,
        weapon_count: 2,
        ..Default::default()
    };
    hull.weapons[0].fired = true;
    hull.weapons[1].class = hash;
    frame.hulls.push(hull);
    frame.launches.push((hash, [0.; 3]));
    f.space_shots(&frame);
    assert!(f.queue.is_empty(), "another seat and an unowned launch");
    frame.hulls[0].weapons[1].fired = true;
    f.space_shots(&frame);
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        Motors {
            strong: 0xA800,
            weak: 0
        }
    );
    frame.hulls[0].weapons[1].class = 0;
    f.space_shots(&frame);
    assert_eq!(f.queue, [BattleCue::Fire(WeaponRumble::VehicleHeavy)]);
    f.discard();
    frame.hulls[0].generation += 1;
    f.space_shots(&frame);
    assert!(f.queue.is_empty());
}

#[test]
fn authored_shot_tracks_both_motors_through_delay_decay_stop_and_live_gain() {
    // Unnamed properties survive preparation as hexadecimal keys.
    let json = format!(
        r#"{{
        "RecoilStrengthHeavy":"0.5","RecoilLengthHeavy":0.25,"RecoilDecayHeavy":0.125,
        "RecoilStrengthLight":1,"RecoilLengthLight":0.25,"{}":"0.125","RecoilDecayLight":0
    }}"#,
        fnv1a_hex("RecoilDelayLight")
    );
    let mut f = feed(GameFamily::Swbf2, &json);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    for level in VibrationLevel::ALL {
        mixer.set_gain(level.gain());
        f.fire(1, false, 0);
        for (dt, strong, weak) in [
            (0., 32768, 0),
            (0.125, 32768, 65535),
            (0.0625, 16384, 65535),
            (0.0625, 0, 65535),
            (0.125, 0, 0),
        ] {
            mixer.advance(dt);
            assert_eq!(
                play(&mut f, &mut mixer, &mut sink),
                Motors { strong, weak }.scaled(level.gain())
            );
        }
        assert_eq!(mixer.active_count(), 0);
    }
}

#[test]
fn authored_recoil_spans_a_device_tick_and_fades_before_the_watchdog() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{
        "RecoilStrengthLight":1,"RecoilLengthLight":0.01,
        "RecoilStrengthHeavy":1,"RecoilLengthHeavy":1.5,"RecoilDecayHeavy":0.75
    }"#,
    );
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    f.fire(1, false, 0);
    play(&mut f, &mut mixer, &mut sink);
    mixer.step(0.0625, &mut sink);
    assert_eq!(sink.0.weak, u16::MAX);
    mixer.step(MAX_PULSE_SECS / 2. - 0.0625, &mut sink);
    assert_eq!(sink.0.weak, 0);
    assert_eq!(sink.0.strong, 32768);
    mixer.step(MAX_PULSE_SECS / 2., &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
}

fn state(def: u32, held: f64) -> gen::Weapon {
    gen::Weapon {
        def: DefId(def),
        charging: held > 0.,
        held,
        limit: 0.5,
        ..Default::default()
    }
}

fn observe(f: &mut BattleFeed, states: &[gen::Weapon], selected: f64, dt: f32) {
    f.charge = Charge::observe(
        &mut f.charging,
        &f.weapons,
        &f.gun_ids,
        [selected, 0.],
        states.iter().cloned(),
        |id| Some(usize::from(id == 3)),
        dt,
    );
}

#[test]
fn charge_follows_selection_expires_at_full_and_cancels_without_firing() {
    let json = format!(
        r#"{{"properties":[
        ["{}","1"],["{}","0.125"],["MaxChargeStrengthHeavy","0.375"],
        ["{}","0.5"],["MaxChargeStrengthLight","0.25"],["{}","0.125"]
    ]}}"#,
        fnv1a_hex("ChargeRateHeavy"),
        fnv1a_hex("ChargeDelayHeavy"),
        fnv1a_hex("ChargeRateLight"),
        fnv1a_hex("TimeAtMaxCharge")
    );
    let mut f = feed(GameFamily::Swbf2, &json);
    f.gun_ids.extend([1, 1]);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let mut sample = |states: &[gen::Weapon], selected, dt| {
        mixer.advance(dt);
        observe(&mut f, states, selected, dt);
        assert!(f.queue.is_empty());
        play(&mut f, &mut mixer, &mut sink)
    };
    assert_eq!(
        sample(&[state(1, 0.125)], 0., 0.125),
        Motors {
            strong: 0,
            weak: 4096
        }
    );
    assert_eq!(
        sample(&[state(1, 0.25)], 0., 0.125),
        Motors {
            strong: 8192,
            weak: 8192
        }
    );
    let full = Motors {
        strong: 24576,
        weak: 16384,
    };
    assert_eq!(sample(&[state(1, 0.5)], 0., 0.25), full);
    assert_eq!(sample(&[state(1, 0.5)], 0., 0.0625), full);
    assert_eq!(sample(&[state(1, 0.5)], 0., 0.0625), Motors::ZERO);
    // Switch, cancel, then charge on the secondary channel alone.
    assert_eq!(sample(&[state(1, 0.5), state(2, 0.5)], 1., 0.01), full);
    assert_eq!(
        sample(&[state(1, 0.5), state(2, 0.)], 1., 0.01),
        Motors::ZERO
    );
    assert_eq!(sample(&[state(1, 0.), state(3, 0.5)], 0., 0.01), full);
    assert_eq!(sample(&[], 0., 0.01), Motors::ZERO);
    assert_eq!(mixer.active_count(), 0);
}

#[test]
fn charge_defaults_and_explicit_zero_do_not_create_a_buzz() {
    for json in [
        "{}",
        r#"{"ChargeRateHeavy":0,"MaxChargeStrengthHeavy":1,"ChargeRateLight":1,"MaxChargeStrengthLight":0}"#,
        r#"{"ChargeRateHeavy":1,"MaxChargeStrengthHeavy":0.5,"TimeAtMaxCharge":0}"#,
    ] {
        let mut f = feed(GameFamily::Swbf2, json);
        observe(&mut f, &[state(1, 0.5)], 0., 0.);
        assert_eq!(f.charge, Motors::ZERO);
    }
    let mut f = feed(GameFamily::Swbf2, r#"{"MaxChargeStrengthLight":0.5}"#);
    observe(&mut f, &[state(1, 0.25)], 0., 0.);
    assert_eq!(
        f.charge,
        Motors {
            strong: 0,
            weak: 16384
        }
    );
}

fn predicted_shot() -> crate::online::replay::Shot {
    crate::online::replay::Shot {
        tick: 60.,
        weapon: 0,
        level: 1,
        button: 0,
        spread: [0.; 2],
        position: [0.; 3],
        aim: [0.; 2],
        fire: [0.; 2],
        posture: 0,
        air: false,
        walker: false,
        gun: 0.,
        vehicle: None,
        recon: None,
        suppressed: Default::default(),
        origin: Default::default(),
        direction: Default::default(),
    }
}

#[test]
fn release_uses_the_fired_tier_once_even_if_prediction_stops_before_confirmation() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{
        "RecoilStrengthLight":1, "RecoilStrengthHeavy":0, "MaxChargeStrengthHeavy":1,
        "properties":[["RecoilStrengthHeavy","0"],["NextCharge","0.5"],["RecoilStrengthLight","1"]],
        "charges":[{"at":0.5,"RecoilStrengthLight":1}]
    }"#,
    );
    let shot = predicted_shot();
    let event: WireEvent =
        serde_json::from_str(r#"{"kind":"shot","ownerGeneration":2,"weaponId":1}"#).unwrap();
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    observe(&mut f, &[state(1, 0.5)], 0., 0.);
    assert_eq!(play(&mut f, &mut mixer, &mut sink).strong, u16::MAX);
    observe(&mut f, &[state(1, 0.)], 0., 0.);
    f.predicted_fire(&shot, 2, false);
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        Motors {
            strong: 0,
            weak: u16::MAX
        }
    );
    f.confirmed_fire(&event, 62., false);
    assert!(f.queue.is_empty());
    mixer.step(0.1, &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
    // A later authority-only shot has no tier. It must use the base light motor.
    f.confirmed_fire(&event, 90., false);
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        Motors {
            strong: 0,
            weak: 0x4400
        }
    );
}

#[test]
fn infantry_hero_and_vehicle_hits_use_the_current_life_and_survive_overlapping_fire() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{"RecoilStrengthHeavy":1,"RecoilLengthHeavy":0.5,"ChargeRateLight":2}"#,
    );
    let mut rcv = Receiver::new(serde_json::Value::Null);
    let hud = Hud::test_repair_hud(vec![0., 100., 800.], vec![], vec![], 0);
    rcv.own.alive = true;
    rcv.own.id = 7.;
    rcv.own.class = 1;
    rcv.own.generation = 1.;
    rcv.own.health = 100.;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), Some((7, 1)));
    rcv.own.health = 75.;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), Some((7, 1)));
    let hit = BattleCue::Damage {
        fraction: 0.25,
        vehicle: false,
    };
    assert_eq!(f.queue, [hit]);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    for _ in 0..MAX_CUES {
        f.fire(1, false, 0);
    }
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        pulse_for_cue(hit).unwrap().0
    );
    assert_eq!(mixer.active_count(), MAX_PULSES);
    mixer.step(0.2, &mut sink);
    assert_eq!(sink.0.strong, u16::MAX);
    rcv.own.generation = 2.;
    rcv.own.health = 400.;
    rcv.insert_swbf2_max_health(7, 2, 400);
    assert_eq!(f.observe_life(&rcv, &hud, 0.), Some((7, 2)));
    assert_eq!(play(&mut f, &mut mixer, &mut sink), Motors::ZERO);
    rcv.own.health -= 100.;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), Some((7, 2)));
    assert_eq!(f.queue, [hit]);
    f.discard();
    rcv.own.mount = Some((5, 3, 0));
    rcv.own.mount_kind = k::VEHICLE;
    let mut row = [0.; r::STRIDE];
    row[r::KIND] = f64::from(k::VEHICLE);
    row[r::ID] = 5.;
    row[r::GENERATION] = 3.;
    row[r::CLASS_ID] = 2.;
    for health in [800., 600.] {
        row[r::HEALTH] = health;
        rcv.set_test_row(0, row);
        f.observe_mount(&rcv, &hud, [0.; 3]);
    }
    assert_eq!(
        f.queue,
        [BattleCue::Damage {
            fraction: 0.25,
            vehicle: true
        }]
    );
    observe(&mut f, &[state(1, 0.5)], 0., 0.);
    play(&mut f, &mut mixer, &mut sink);
    mixer.step(0.25, &mut sink);
    assert_eq!(sink.0.weak, u16::MAX, "the charge resumes after the hit");
    rcv.own.alive = false;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), None);
    assert_eq!(f.queue, [BattleCue::Death]);
    f.drain_into(&mut mixer, false, &mut 0.);
    mixer.step(0., &mut sink);
    assert_eq!(sink.0, pulse_for_cue(BattleCue::Death).unwrap().0);
    mixer.step(MAX_PULSE_SECS, &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
}

#[test]
fn charge_and_pending_delays_clear_on_silence_disconnect_and_watchdog_without_allocations() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{
        "ChargeRateLight":1,"RecoilStrengthLight":0,"RecoilStrengthHeavy":1,
        "RecoilDelayHeavy":0.25,"RecoilLengthHeavy":999
    }"#,
    );
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        for _ in 0..64 {
            observe(&mut f, &[state(1, 0.25)], 0., 0.01);
            f.fire(1, false, 0);
            assert_eq!(
                play(&mut f, &mut mixer, &mut sink),
                Motors {
                    strong: 0,
                    weak: 16384
                }
            );
            mixer.silence(&mut sink);
            mixer.step(0.3, &mut sink);
            assert_eq!(sink.0, Motors::ZERO);
            f.fire(1, false, 0);
            play(&mut f, &mut mixer, &mut sink);
            mixer.reset();
            mixer.step(0.3, &mut sink);
            assert_eq!(sink.0, Motors::ZERO);
            f.fire(1, false, 0);
            play(&mut f, &mut mixer, &mut sink);
            mixer.step(0.3, &mut sink);
            assert_eq!(sink.0.strong, u16::MAX);
            mixer.step(MAX_PULSE_SECS, &mut sink);
            assert_eq!(sink.0, Motors::ZERO);
        }
    });
    assert_eq!(calls, 0);
}

#[test]
fn leaving_a_vehicle_stops_active_and_delayed_recoil_and_ignores_late_mounted_shots() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{
        "RecoilStrengthHeavy":1,"RecoilDelayHeavy":0.2,"RecoilLengthHeavy":0.4,
        "RecoilStrengthLight":0.5,"RecoilLengthLight":0.5
    }"#,
    );
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    f.note_mount_state(true);
    f.fire(1, true, 0);
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        Motors {
            strong: 0,
            weak: 32768
        }
    );
    // Exiting the vehicle immediately clears both the running light pulse and
    // the pending delayed heavy pulse.
    f.note_mount_state(false);
    assert_eq!(play(&mut f, &mut mixer, &mut sink), Motors::ZERO);
    mixer.step(0.25, &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
    assert_eq!(mixer.active_count(), 0);

    // A late mounted shot confirmation arriving after exiting must not rumble on foot.
    let late: WireEvent = serde_json::from_str(
        r#"{"kind":"shot","ownerId":7,"ownerGeneration":1,"mountId":5,"mountGeneration":3,"seat":0,"weaponId":1}"#,
    )
    .unwrap();
    f.observe_wire_shot(&late, (7, 1), false, 60., false);
    assert!(f.queue.is_empty());
    // While still mounted, the same unpredicted shot does rumble once.
    f.note_mount_state(true);
    f.observe_wire_shot(&late, (7, 1), true, 60., false);
    assert_eq!(f.queue.len(), 1);
}

#[test]
fn spectator_and_other_players_never_rumble_and_spectating_emits_no_death_pulse() {
    let mut f = feed(
        GameFamily::Swbf2,
        r#"{"RecoilStrengthHeavy":1,"RecoilLengthHeavy":0.5,"ChargeRateLight":2}"#,
    );
    let mut rcv = Receiver::new(serde_json::Value::Null);
    let hud = Hud::test_repair_hud(vec![0., 100.], vec![], vec![], 0);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();

    rcv.own.alive = true;
    rcv.own.id = 7.;
    rcv.own.class = 1;
    rcv.own.generation = 1.;
    rcv.own.health = 100.;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), Some((7, 1)));

    // Another player's shot or another generation never queues rumble.
    let other_player: WireEvent =
        serde_json::from_str(r#"{"kind":"shot","ownerId":8,"ownerGeneration":1,"weaponId":1}"#)
            .unwrap();
    let other_gen: WireEvent =
        serde_json::from_str(r#"{"kind":"shot","ownerId":7,"ownerGeneration":2,"weaponId":1}"#)
            .unwrap();
    f.observe_wire_shot(&other_player, (7, 1), false, 10., false);
    f.observe_wire_shot(&other_gen, (7, 1), false, 10., false);
    assert!(f.queue.is_empty());

    // Start an active recoil and charge, then switch into spectator mode.
    observe(&mut f, &[state(1, 0.5)], 0., 0.);
    f.fire(1, false, 0);
    assert_eq!(
        play(&mut f, &mut mixer, &mut sink),
        Motors {
            strong: u16::MAX,
            weak: u16::MAX
        }
    );
    rcv.spectator = true;
    assert_eq!(f.observe_life(&rcv, &hud, 0.), None);
    assert!(f.queue.is_empty(), "entering spectator must not emit a Death pulse");
    assert_eq!(play(&mut f, &mut mixer, &mut sink), Motors::ZERO);
    assert_eq!(mixer.active_count(), 0);
}

#[test]
fn huge_finite_mod_numbers_clamp_and_rapid_fire_does_not_saturate() {
    let mut huge = feed(
        GameFamily::Swbf2,
        r#"{
        "RecoilStrengthHeavy":1e300,"RecoilLengthHeavy":1e300,
        "RecoilStrengthLight":"1e40","RecoilLengthLight":"1e40",
        "ChargeRateHeavy":1e300,"MaxChargeStrengthHeavy":1e300
    }"#,
    );
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    huge.fire(1, false, 0);
    assert_eq!(
        play(&mut huge, &mut mixer, &mut sink),
        Motors {
            strong: u16::MAX,
            weak: u16::MAX
        }
    );
    mixer.step(MAX_PULSE_SECS, &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
    observe(&mut huge, &[state(1, 0.25)], 0., 0.);
    assert_eq!(
        huge.charge,
        Motors {
            strong: u16::MAX,
            weak: 0
        }
    );

    // Rapid fire at 0.3 strength must stay at 0.3 (never add/saturate) and end cleanly.
    let mut rapid = feed(
        GameFamily::Swbf2,
        r#"{"RecoilStrengthHeavy":0.3,"RecoilLengthHeavy":0.1,"RecoilStrengthLight":0.2,"RecoilLengthLight":0.1}"#,
    );
    let expected = Motors {
        strong: (0.3 * f32::from(u16::MAX)).round() as u16,
        weak: (0.2 * f32::from(u16::MAX)).round() as u16,
    };
    let mut rapid_mixer = RumbleMixer::default();
    let mut rapid_sink = Sink::default();
    for tick in 0..24 {
        rapid.fire(1, false, 0);
        assert_eq!(play(&mut rapid, &mut rapid_mixer, &mut rapid_sink), expected);
        assert!(rapid_mixer.active_count() <= MAX_PULSES);
        if tick < 23 {
            rapid_mixer.advance(0.05);
        }
    }
    rapid_mixer.step(0.15, &mut rapid_sink);
    assert_eq!(rapid_sink.0, Motors::ZERO);
    assert_eq!(rapid_mixer.active_count(), 0);
}

#[test]
fn each_salvo_plays_once_across_prediction_and_split_server_reports() {
    let mut f = feed(GameFamily::Swbf2, r#"{"RecoilStrengthLight":1,"RecoilStrengthHeavy":0}"#);
    let shot = predicted_shot();
    let event: WireEvent =
        serde_json::from_str(r#"{"kind":"shot","ownerGeneration":2,"weaponId":1}"#).unwrap();
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let mut timeline = Vec::new();
    for (ms, dt) in [(0, 0.), (50, 0.05), (100, 0.05), (150, 0.05), (250, 0.1)] {
        mixer.advance(dt);
        match ms {
            0 => {
                for _ in 0..6 {
                    f.predicted_fire(&shot, 2, false);
                }
            }
            50 | 100 => f.confirmed_fire(&event, 62., false),
            // Prediction is active again, but missed the next shot.
            150 => f.confirmed_fire(&event, 69., true),
            _ => {}
        }
        let motors = play(&mut f, &mut mixer, &mut sink);
        timeline.push((ms, motors.strong, motors.weak, mixer.active_count()));
    }
    assert_eq!(timeline, [
        (0, 0, 65535, 1), (50, 0, 65535, 1), (100, 0, 0, 0),
        (150, 0, 65535, 1), (250, 0, 0, 0),
    ]);
}

#[test]
fn switching_guns_stops_active_and_delayed_motors_without_cutting_off_a_hit() {
    let zero = Motors::ZERO;
    for (json, charge, fire) in [
        ("{}", zero, Motors { strong: 0x2600, weak: 0x4400 }),
        (r#"{"RecoilLengthLight":0,"RecoilStrengthHeavy":0}"#, zero, zero),
        (
            r#"{"RecoilStrengthHeavy":1,"RecoilDelayHeavy":0.125,"RecoilLengthHeavy":0.25,
                "RecoilStrengthLight":0.5,"RecoilLengthLight":0.375,"ChargeRateHeavy":1}"#,
            Motors { strong: 16384, weak: 0 },
            Motors { strong: 0, weak: 32768 },
        ),
    ] {
        let mut f = feed(GameFamily::Swbf2, json);
        f.gun_ids.push(2);
        f.weapons.push(Weapon::fallback(WeaponRumble::Pistol));
        let mut mixer = RumbleMixer::default();
        let mut sink = Sink::default();
        let mut timeline = Vec::new();
        let hit = BattleCue::Damage { fraction: 0.25, vehicle: false };
        for (ms, dt) in [
            (0, 0.), (25, 0.025), (50, 0.025), (75, 0.025),
            (100, 0.025), (225, 0.125), (250, 0.025), (275, 0.025),
        ] {
            mixer.advance(dt);
            let held = if ms == 0 || ms == 250 { 0.25 } else { 0. };
            let selected = if (50..100).contains(&ms) { 1. } else { 0. };
            observe(&mut f, &[state(1, held), state(2, 0.)], selected, dt);
            // A second report for the old gun arrives as the player switches.
            if ms == 25 || ms == 50 {
                f.fire(1, false, 0);
            }
            if ms == 75 {
                f.push(hit);
            }
            timeline.push((ms, play(&mut f, &mut mixer, &mut sink)));
        }
        let damage = pulse_for_cue(hit).unwrap().0;
        assert_eq!(timeline, [
            (0, charge), (25, fire), (50, Motors::ZERO), (75, damage),
            (100, damage), (225, zero), (250, charge), (275, zero),
        ]);
    }
}

#[test]
fn the_next_hit_is_felt_over_both_a_stronger_hit_and_sustained_fire() {
    let mut f = feed(GameFamily::Swbf2, r#"{"RecoilStrengthHeavy":1,"RecoilLengthHeavy":0.375,"RecoilStrengthLight":0}"#);
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let heavy = BattleCue::Damage { fraction: 0.75, vehicle: true };
    let light = BattleCue::Damage { fraction: 0.1, vehicle: true };
    let mut timeline = Vec::new();
    f.fire(1, true, 0);
    for (ms, dt, cue) in [
        (0, 0., None), (25, 0.025, Some(heavy)), (75, 0.05, Some(light)),
        (200, 0.125, None), (400, 0.2, None),
    ] {
        mixer.advance(dt);
        if let Some(hit) = cue {
            f.push(hit);
        }
        timeline.push((ms, play(&mut f, &mut mixer, &mut sink)));
    }
    let fire = Motors { strong: 65535, weak: 0 };
    assert_eq!(timeline, [
        (0, fire), (25, pulse_for_cue(heavy).unwrap().0),
        (75, pulse_for_cue(light).unwrap().0), (200, fire), (400, Motors::ZERO),
    ]);
}

#[test]
fn a_weak_hit_one_frame_later_does_not_erase_a_strong_one() {
    let mut f = feed(GameFamily::Swbf2, "{}");
    let mut mixer = RumbleMixer::default();
    let mut sink = Sink::default();
    let strong = BattleCue::Damage { fraction: 0.75, vehicle: false };
    let weak = BattleCue::Damage { fraction: 0.05, vehicle: false };
    let [full, small] = [strong, weak].map(|hit| pulse_for_cue(hit).unwrap().0);
    f.push(strong);
    assert_eq!(play(&mut f, &mut mixer, &mut sink), full);
    // Damage every frame, like a burn. The strong hit lasts for one device
    // update, then the small ones take over and end soon after the last.
    for frame in 1..=8 {
        mixer.advance(0.016);
        f.push(weak);
        let motors = play(&mut f, &mut mixer, &mut sink);
        assert_eq!(motors, if frame <= 3 { full } else { small }, "frame {frame}");
        assert!(mixer.active_count() <= 5);
    }
    mixer.step(0.11, &mut sink);
    assert_eq!(sink.0, Motors::ZERO);
}

#[test]
fn a_droideka_feels_each_shown_round_once_however_late_the_server_reports_it() {
    let json = r#"{"RecoilStrengthLight":1}"#;
    let event: WireEvent =
        serde_json::from_str(r#"{"kind":"shot","ownerId":7,"ownerGeneration":2,"weaponId":1}"#).unwrap();
    // The round trip in ticks: 100 ms to 400 ms.
    for late in [6., 12., 24.] {
        let mut f = feed(GameFamily::Swbf2, json);
        f.droideka = true;
        let mut shot = predicted_shot();
        shot.walker = true;
        let mut kicks = 0;
        for round in 0..6 {
            shot.tick = 60. + 12. * f64::from(round);
            f.predicted_fire(&shot, 2, false);
            f.observe_wire_shot(&event, (7, 2), false, shot.tick + late, true);
            kicks += std::mem::take(&mut f.queue).len();
        }
        assert_eq!(kicks, 6, "{late} ticks late");
        // With nothing shown ahead, the report is all he feels.
        f.observe_wire_shot(&event, (7, 2), false, 300., false);
        assert_eq!(f.queue.len(), 1);
    }
}
