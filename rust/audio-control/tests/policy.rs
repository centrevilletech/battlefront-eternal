//! Synthetic phase regressions preserve the event rules formerly checked by
//! the deleted JS policy tests. No comparison implementation is kept alive.
use audio_control::{Collision, Hit, Point};
use audio_control::engine::{Ask, Entry, Sample, Sound, CAPACITY, NONE, SILENT, EFFECTS};
use audio_control::layout::*;
use audio_control::phase::Phase;

#[global_allocator]
static GLOBAL: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

struct Ground;
impl Collision for Ground {
    fn cast(&mut self, p: Point, d: Point, reach: f64) -> Option<Hit> {
        let distance = -p[1] / d[1];
        (d[1] < 0.0 && distance >= 0.0 && distance <= reach).then_some(Hit {distance,point:[p[0],0.0,p[2]],terrain:true})
    }
}
fn phase() -> Phase {
    phase_for(bfe_family::GameFamily::Swbf1)
}
fn phase_for(family: bfe_family::GameFamily) -> Phase {
    let mut p = Phase::new_for_family(123, family); p.started = true; p.engine.running = true;
    let mut row = [f64::NAN; sound::STRIDE]; row[sound::KIND] = 1.0; row[sound::BUS] = -1.0; row[sound::STREAM] = -1.0;
    row[sound::MODE3D] = 1.0; row[sound::MIN_DISTANCE] = 3.0; row[sound::MAX_DISTANCE] = 500.0; row[sound::MUTE_DISTANCE] = 500.0;
    row[sound::GAIN] = 0.5; row[sound::BIAS] = 0.0001;
    for _ in 0..16 { p.engine.sounds.push(Sound::load(&row,vec![Entry {id:0,weight:1.0,interval:0.0,dev:0.0,next:f64::NEG_INFINITY}])); }
    p.engine.samples.push(Sample {render_id:0,duration:0.5,rate:48000.0,scale:1.0,available:true}); p.engine.enhanced_samples.push(None);
    p.classes.push([f64::NAN;class::STRIDE]); for field in 0..class::OVERHEAT_PITCH { p.classes[0][field] = -1.0; }
    for field in class::COLLISION..class::STRIDE { p.classes[0][field] = -1.0; }
    p.reaches.push(f64::NAN); p.class_properties.push(Vec::new()); p.foot_definitions.push(Vec::new());
    p.layers.definitions.resize_with(16,||audio_control::layers::Definition {layers:Vec::new()});
    p.frame[frame::RUNNING] = 1.0; p.frame[frame::RATE] = 48000.0; p.frame[frame::MAX_VOICES] = 32.0; p.frame[frame::VIRTUAL_VOICES] = 64.0;
    p.frame[frame::TEAM] = 1.0; p.frame[frame::OWN] = -1.0; p.frame[frame::FZ] = -1.0; p.frame[frame::UY] = 1.0; p.frame[frame::TICKETS1] = 100.0; p.frame[frame::TICKETS2] = 100.0;
    p.frame[frame::WATER_LEVEL] = f64::NEG_INFINITY;
    for key in [frame::EFFECTS_VOLUME,frame::AMBIENCE_VOLUME,frame::MUSIC_VOLUME,frame::VOICE_VOLUME,frame::INTERFACE_VOLUME] {p.frame[key] = 1.0;}
    p
}
fn actor(p: &mut Phase, id: usize, kind: usize) {
    p.entity_count = p.entity_count.max(id+1); let r = &mut p.emitters[id]; r[emitter::KIND] = kind as f64; r[emitter::CLASS] = 0.0; r[emitter::ALIVE] = 1.0;
    r[emitter::HEALTH] = 100.0; r[emitter::MAX_HEALTH] = 100.0; r[emitter::Z] = -3.0; r[emitter::GROUNDED] = 1.0; r[emitter::SHIELD] = -1.0;
    r[emitter::FOOT0] = f64::NAN; r[emitter::FOOT1] = f64::NAN; r[emitter::FOOT2] = f64::NAN; r[emitter::LIFE] = 10.0;
}
fn weapon(p: &mut Phase, id: usize, owner: usize) {
    p.weapon_count = p.weapon_count.max(id+1); let r = &mut p.weapons[id]; r[weapon::OWNER] = owner as f64; r[weapon::CLASS] = 0.0; r[weapon::SELECTED] = 1.0; r[weapon::THRESHOLD] = 1.0; r[weapon::MAX_PRESSED] = 1.0;
}
fn event(kind: usize, owner: usize, weapon: usize) -> [f64;event::STRIDE] {
    let mut r = [0.0;event::STRIDE]; r[event::KIND] = kind as f64; r[event::OWNER] = owner as f64; r[event::WEAPON] = weapon as f64; r
}
fn tick(p: &mut Phase, dt: f64, events: &[[f64;event::STRIDE]]) {
    p.engine.commands.clear(); p.engine.placements.clear(); p.streams.requests.clear(); p.frame[frame::DT] = dt; p.frame[frame::NOW] += dt; p.frame[frame::WALL_NOW] = p.frame[frame::NOW]; p.step(&mut Ground,events);
}
fn started(p: &Phase, sound: usize) -> usize { p.engine.voices.iter().filter(|v|v.serial>0 && v.sound==sound).count() }
fn live(p: &Phase, sound: usize) -> usize { p.engine.voices.iter().filter(|v|!v.done && v.sound==sound).count() }

#[test]
fn pending_release_tails_keep_new_voices_virtual_until_slots_return() {
    let mut p = phase();
    // Two batches can replace all real voices before a slow or suspended
    // device clock reaches the old voices' release deadlines.
    for _ in 0..64 {
        let handle = p.play(Ask::new(0, EFFECTS));
        assert_ne!(handle, SILENT);
        let id = p.engine.voices.iter().position(|v| !v.done).unwrap();
        p.engine.set_real(id, true);
        p.stop(handle, 0.03);
    }
    let handle = p.play(Ask::new(0, EFFECTS));
    assert_ne!(handle, SILENT);
    let id = p.engine.voices.iter().position(|v| !v.done).unwrap();
    let commands = p.engine.commands.len();
    p.engine.set_real(id, true);
    assert!(!p.engine.voices[id].real);
    assert_eq!(p.engine.voices[id].slot, NONE);
    assert_eq!(p.engine.commands.len(), commands);
    // Keep the logical voice alive and admit it once the device catches up.
    p.engine.wall_now = 1.0;
    p.engine.reclaim();
    p.engine.set_real(id, true);
    assert!(p.engine.voices[id].real);
    assert_ne!(p.engine.voices[id].slot, NONE);
}

#[test]
fn swbf1_local_fire_reaches_the_mixer_when_a_distant_shot_follows_in_a_full_frame() {
    for enhanced in [false, true] {
        for mounted in [false, true] {
            let mut p = phase();
            p.frame[frame::ENHANCED] = enhanced as u8 as f64;
            p.frame[frame::OWN] = 0.;
            p.classes[0][class::FIRE] = 1.;
            actor(&mut p, 0, emitter_kind::SOLDIER);
            p.emitters[0][emitter::MOUNTED] = mounted as u8 as f64;
            // A mounted shot can use the player's second weapon channel.
            // The 2004 client puts the hull's firing position on the player emitter.
            let channel = usize::from(mounted);
            if mounted {
                p.emitters[0][emitter::Z] = -8.;
            }
            weapon(&mut p, 0, 0);
            weapon(&mut p, 1, 0);
            actor(&mut p, 1, emitter_kind::SOLDIER);
            p.emitters[1][emitter::Z] = -350.;
            weapon(&mut p, 2, 1);

            // Fill the virtual pool with audible but quieter effects.
            let count = p.engine.virtual_voices;
            background(&mut p, count);
            let shots = [event(event_kind::FIRE, 0, channel), event(event_kind::ACTOR_FIRE, 1, 2)];
            let (_, allocations) = bfe_test_alloc::measure_thread(|| tick(&mut p, 0.02, &shots));
            assert_eq!(allocations, 0);
            assert!(p.playing(p.player_weapon_state[channel].v1), "local shot stolen before mixing");
            let shot = p.engine.voices.iter().find(|v| !v.done && v.sound == 1 && v.emitter == 0).unwrap();
            assert!(shot.real);
            let mut commands = p.engine.commands.as_slice();
            let mut starts = 0;
            while let Some(&op) = commands.first() {
                let op = op as u32;
                if op == audio_control::render::START && commands[1] == shot.slot as f64 {
                    assert_eq!(commands[2], shot.sample_info.render_id as f64);
                    assert_eq!(commands[3], 0., "the attack must play from the beginning");
                    starts += 1;
                }
                commands = &commands[1 + audio_control::render::arity(op)..];
            }
            assert_eq!(starts, 1);
            assert_eq!(p.engine.voices.iter().filter(|v| v.real).count(), p.engine.max_voices);
            assert_eq!(p.engine.order_len(), p.engine.virtual_voices);
        }
    }
}

/// Fill the virtual pool up to `count` with effects 200 m ahead and let one frame measure them.
fn background(p: &mut Phase, count: usize) {
    let mut ask = Ask::new(0, EFFECTS);
    ask.position = Some([0., 0., -200.]);
    for _ in 0..count {
        assert_ne!(p.play(ask), SILENT);
    }
    tick(p, 0.02, &[]);
}
/// Whether this shot has a voice that is really playing.
macro_rules! heard {
    ($p:expr, $handle:expr) => { $p.playing($handle) && $p.engine.voices[$handle as usize % CAPACITY].real };
}

#[test]
fn swbf1_nearest_shots_are_heard_whoever_fires_them() {
    for enhanced in [false, true] {
        let mut p = phase();
        p.frame[frame::ENHANCED] = enhanced as u8 as f64;
        p.frame[frame::OWN] = 0.;
        p.classes[0][class::FIRE] = 1.;
        for (id, z) in [-8., -3., -350.].into_iter().enumerate() {
            actor(&mut p, id, emitter_kind::SOLDIER);
            p.emitters[id][emitter::Z] = z;
            weapon(&mut p, id, id);
        }
        background(&mut p, 62);
        // The player's shot and the next soldier's take the last two voices;
        // the third, far away, must take a background effect's.
        let shots = [event(event_kind::FIRE, 0, 0), event(event_kind::ACTOR_FIRE, 1, 1), event(event_kind::ACTOR_FIRE, 2, 2)];
        let (_, allocations) = bfe_test_alloc::measure_thread(|| tick(&mut p, 0.02, &shots));
        assert_eq!(allocations, 0);
        assert!(heard!(p, p.player_weapon_state[0].v1), "the player's shot was lost");
        assert!(heard!(p, p.weapon_state[1].v1), "the closest soldier's shot was lost");
        assert_eq!(live(&p, 0), 61);
        assert_eq!(p.engine.voices.iter().filter(|v| v.real).count(), 32);
        assert_eq!(p.engine.order_len(), 64);
    }
}

#[test]
fn swbf1_shots_after_a_camera_change_are_scored_from_the_new_place() {
    for enhanced in [false, true] {
        // The new seat is out of earshot of the old one, or within it.
        for seat in [1000., 400.] {
            let mut p = phase();
            p.frame[frame::ENHANCED] = enhanced as u8 as f64;
            p.frame[frame::OWN] = 0.;
            p.classes[0][class::FIRE] = 1.;
            for (id, x) in [seat, seat, 0.].into_iter().enumerate() {
                actor(&mut p, id, emitter_kind::SOLDIER);
                p.emitters[id][emitter::X] = x;
                weapon(&mut p, id, id);
            }
            p.emitters[0][emitter::MOUNTED] = 1.;
            p.emitters[0][emitter::Z] = -8.;
            background(&mut p, 64);
            // The third shot is beside the old camera: near it, but no longer near the player.
            p.frame[frame::PX] = seat;
            let shots = [event(event_kind::FIRE, 0, 0), event(event_kind::ACTOR_FIRE, 1, 1), event(event_kind::ACTOR_FIRE, 2, 2)];
            tick(&mut p, 0.02, &shots);
            let near = p.player_weapon_state[0].v1;
            assert!(heard!(p, near), "the player's shot was lost");
            assert!(heard!(p, p.weapon_state[1].v1), "the next seat's shot was lost");
            // Culled where it is asked for once the old place is out of earshot.
            assert_eq!(p.weapon_state[2].v1 == SILENT, seat == 1000.);
            assert_eq!(p.engine.order_len(), 64);
        }
    }
}

#[test]
fn swbf1_local_fire_can_still_lose_its_voice_when_it_is_the_quietest() {
    for enhanced in [false, true] {
        let mut p = phase();
        p.frame[frame::ENHANCED] = enhanced as u8 as f64;
        p.frame[frame::MAX_VOICES] = 2.;
        p.frame[frame::VIRTUAL_VOICES] = 2.;
        p.frame[frame::OWN] = 0.;
        p.classes[0][class::FIRE] = 1.;
        actor(&mut p, 0, emitter_kind::SOLDIER);
        p.emitters[0][emitter::Z] = -350.;
        weapon(&mut p, 0, 0);

        let mut nearby = Ask::new(0, EFFECTS);
        nearby.position = Some([0., 0., -3.]);
        let first = p.play(nearby);
        tick(&mut p, 0.02, &[]);
        p.fire_weapon(0, false, true);
        let shot = p.player_weapon_state[0].v1;
        assert!(p.playing(shot));
        assert_ne!(p.play(nearby), SILENT);
        assert!(p.playing(first));
        assert!(!p.playing(shot));
    }
}

#[test]
fn salvo_is_once_per_frame_and_fire_stop_cuts_the_preceding_shot() {
    let mut p=phase(); actor(&mut p,0,emitter_kind::SOLDIER); weapon(&mut p,0,0); p.classes[0][class::FIRE]=0.0; p.classes[0][class::FIRE_STOP]=1.0;
    let fire=event(event_kind::ACTOR_FIRE,0,0); tick(&mut p,1.0/60.0,&[fire,fire]); assert_eq!(live(&p,0),1);
    tick(&mut p,1.0/60.0,&[fire]); assert_eq!(live(&p,0),1); assert_eq!(p.engine.stats[2],2);
}
#[test]
fn repair_loop_restarts_and_stops_when_firing_ends() {
    let mut p=phase(); actor(&mut p,0,1); weapon(&mut p,0,0); p.classes[0][class::FIRE_LOOP]=1.0; p.weapons[0][weapon::FIRING]=1.0;
    let mut fire=event(event_kind::ACTOR_FIRE,0,0); fire[event::VALUE]=1.0; tick(&mut p,0.01,&[fire]); assert_eq!(live(&p,1),1);
    tick(&mut p,0.01,&[fire]); assert_eq!(live(&p,1),1); assert_eq!(p.engine.stats[2],2);
    p.weapons[0][weapon::FIRING]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),0);
}
#[test]
fn reload_and_heat_edges_are_separate_for_own_and_other_weapons() {
    let mut p=phase(); actor(&mut p,0,1); actor(&mut p,1,1); weapon(&mut p,0,0); weapon(&mut p,1,1); p.frame[frame::OWN]=0.0;
    p.classes[0][class::RELOAD]=1.0; p.classes[0][class::OVERHEAT]=2.0; p.classes[0][class::OVERHEAT_PITCH]=0.5;
    p.weapons[0][weapon::RELOADING]=1.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1);
    tick(&mut p,0.01,&[]); assert_eq!(p.engine.stats[2],1);
    p.weapons[0][weapon::RELOADING]=0.0; p.weapons[1][weapon::OVERHEATED]=1.0; p.weapons[1][weapon::HEAT]=2.0; tick(&mut p,0.01,&[]);
    assert_eq!(live(&p,1),0); let v=p.engine.voices.iter().find(|v|!v.done&&v.sound==2).unwrap(); assert_eq!(v.pitch,0.75);
    p.emitters[1][emitter::ALIVE]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,2),0);
}

fn slot_command(p: &Phase, op: u32, slot: usize) -> Option<&[f64]> {
    let mut words = p.engine.commands.as_slice();
    while let Some((&code, rest)) = words.split_first() {
        let (args, tail) = rest.split_at(audio_control::render::arity(code as u32));
        if code == op as f64 && args[0] == slot as f64 {
            return Some(args);
        }
        words = tail;
    }
    None
}

#[test]
fn retiring_a_player_weapon_releases_its_forced_loops_in_both_games() {
    use bfe_family::GameFamily;
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        for repair in [false, true] {
            let mut p = phase_for(family);
            actor(&mut p, 0, emitter_kind::SOLDIER);
            weapon(&mut p, 0, 0);
            p.frame[frame::OWN] = 0.;
            if repair {
                p.classes[0][class::FIRE_LOOP] = 2.;
                p.weapons[0][weapon::FIRING] = 1.;
                p.fire_weapon(0, true, true);
            } else {
                p.classes[0][class::OVERHEAT] = 2.;
                p.weapons[0][weapon::OVERHEATED] = 1.;
                p.weapons[0][weapon::HEAT] = 2.;
                p.update_weapon(0, true);
            }
            assert_eq!(live(&p, 2), 1, "{family:?} repair={repair}");
            let mut retired = [0.; weapon::STRIDE];
            retired[weapon::OWNER] = -1.;
            p.observe_weapon(&retired);
            assert_eq!(live(&p, 2), 0, "{family:?} repair={repair}");
            let commands = p.engine.commands.len();
            p.observe_weapon(&retired);
            assert_eq!(p.engine.commands.len(), commands);
        }
    }
}

#[test]
fn retiring_another_soldiers_weapon_leaves_shots_and_other_slots_alone() {
    use bfe_family::GameFamily;
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        let mut p = phase_for(family);
        p.frame[frame::OWN] = 0.;
        p.classes[0][class::OVERHEAT] = 2.;
        p.classes[0][class::FIRE] = 1.;
        p.classes[0][class::FIRE_LOOP] = 3.;
        for id in 0..3 {
            actor(&mut p, id, emitter_kind::SOLDIER);
            weapon(&mut p, id, id);
            p.weapons[id][weapon::ID] = id as f64;
            p.weapons[id][weapon::OVERHEATED] = 1.;
            p.update_weapon(id, id == 0);
        }
        p.fire_weapon(1, false, false);
        assert_eq!((live(&p, 1), live(&p, 2)), (1, 3));
        let mut retired = [0.; weapon::STRIDE];
        retired[weapon::ID] = 1.;
        retired[weapon::OWNER] = -1.;
        p.observe_weapon(&retired);
        assert_eq!((live(&p, 1), live(&p, 2)), (1, 2));
        let mut next = retired;
        next[weapon::OWNER] = 1.;
        next[weapon::FIRING] = 1.;
        p.observe_weapon(&next);
        p.fire_weapon(1, true, false);
        assert_eq!(live(&p, 3), 1);
        p.observe_weapon(&retired);
        assert_eq!((live(&p, 1), live(&p, 2), live(&p, 3)), (1, 2, 0));
    }
}

#[test]
fn swbf1_pistol_overheat_releases_its_render_slot_on_cooling_switch_and_respawn() {
    use audio_control::render::{RELEASE, START, STOP};

    for enhanced in [false, true] {
        let mut p = phase();
        p.frame[frame::ENHANCED] = enhanced as u8 as f64;
        p.frame[frame::OWN] = 0.;
        actor(&mut p, 0, emitter_kind::SOLDIER);
        weapon(&mut p, 0, 0);
        p.classes[0][class::FIRE] = 1.;
        p.classes[0][class::OVERHEAT] = 2.;
        let pistol = p.weapons[0];
        let mut hot = pistol;
        hot[weapon::OVERHEATED] = 1.;
        hot[weapon::HEAT] = 2.;
        let mut retired = [0.; weapon::STRIDE];
        retired[weapon::OWNER] = -1.;
        let mut other = pistol;
        other[weapon::CLASS] = -1.;
        other[weapon::ORDINAL] = 1.;

        // Ordinary bursts and recovery below lockout only play the shot.
        for _ in 0..3 {
            tick(&mut p, 0.02, &[event(event_kind::FIRE, 0, 0)]);
            tick(&mut p, 0.02, &[]);
            assert_eq!(live(&p, 2), 0);
        }
        assert_eq!(live(&p, 1), 3);

        let overheat = |p: &mut Phase| {
            p.observe_weapon(&hot);
            tick(p, 0.02, &[]);
            assert_eq!(live(p, 2), 1);
            let slot = p.engine.voices.iter().find(|v| !v.done && v.sound == 2).unwrap().slot;
            assert_eq!(slot_command(p, START, slot).unwrap()[3], 1., "looping source");
            tick(p, 0.02, &[]);
            assert_eq!(live(p, 2), 1);
            assert!(slot_command(p, START, slot).is_none());
            p.engine.commands.clear();
            slot
        };
        let check_release = |p: &mut Phase, slot| {
            assert_eq!(live(p, 2), 0);
            assert!(slot_command(p, RELEASE, slot).is_some());
            tick(p, 0.2, &[]);
            assert!(slot_command(p, STOP, slot).is_some());
        };

        // The host retires and rebinds the same channel before the next
        // step. Switching back while still hot must not stack loops.
        for _ in 0..2 {
            let slot = overheat(&mut p);
            let shots = live(&p, 1);
            p.observe_weapon(&retired);
            p.observe_weapon(&other);
            assert_eq!(live(&p, 1), shots);
            check_release(&mut p, slot);
            p.observe_weapon(&retired);
        }

        let slot = overheat(&mut p);
        p.observe_weapon(&pistol);
        tick(&mut p, 0.02, &[]);
        check_release(&mut p, slot);

        // A new life retires the emitter first, then the weapon.
        let slot = overheat(&mut p);
        p.observe_emitter(&[0.; emitter::STRIDE]);
        p.observe_weapon(&retired);
        assert_eq!(live(&p, 2), 0, "still looping with no weapon selected");
        actor(&mut p, 0, emitter_kind::SOLDIER);
        p.observe_weapon(&pistol);
        check_release(&mut p, slot);
    }
}

#[test]
fn charge_first_pitch_and_continued_pitch_keep_their_different_clamps() {
    let mut p=phase(); actor(&mut p,0,1); weapon(&mut p,0,0); p.frame[frame::OWN]=0.0; p.classes[0][class::CHARGE]=3.0; p.classes[0][class::CHARGE_PITCH]=0.5;
    p.weapons[0][weapon::CHARGING]=1.0; tick(&mut p,0.01,&[]); assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==3).unwrap().pitch,0.5);
    p.weapons[0][weapon::HELD]=0.7; tick(&mut p,0.01,&[]); assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==3).unwrap().pitch,0.4);
    p.weapons[0][weapon::CHARGING]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,3),0);
}
#[test]
fn wounds_use_remaining_health_and_death_always_replaces_the_voice() {
    let mut p=phase(); actor(&mut p,0,1); p.classes[0][class::HURT]=4.0; p.classes[0][class::DEATH]=5.0;
    let mut hurt=event(event_kind::ACTOR_HURT,0,0); hurt[event::HEALTH]=100.0; hurt[event::AMOUNT]=2.0; tick(&mut p,0.01,&[hurt]); assert_eq!(live(&p,4),0);
    hurt[event::AMOUNT]=2.1; tick(&mut p,0.01,&[hurt]); assert_eq!(live(&p,4),1);
    let dead=event(event_kind::ACTOR_DEATH,0,0); tick(&mut p,0.01,&[dead]); assert_eq!(live(&p,4),0); assert_eq!(live(&p,5),1);
}
#[test]
fn far_one_shots_do_not_steal_but_loops_retain_virtual_time() {
    let mut p=phase(); let mut ask=Ask::new(0,EFFECTS); ask.position=Some([1000.0,0.0,0.0]); assert_eq!(p.play(ask),SILENT); assert_eq!(p.engine.stats[5],1);
    ask.looping=Some(true); let h=p.play(ask); tick(&mut p,0.1,&[]); tick(&mut p,0.1,&[]); assert!(p.playing(h)); assert_eq!(p.engine.stats[0],0); assert!(p.engine.voices.iter().any(|v|!v.done&&v.elapsed>=0.1));
}
#[test]
fn post_charge_dispute_and_discharge_use_raw_occupancy() {
    let mut p=phase(); p.classes[0][class::CHARGE]=1.0; p.classes[0][class::DISPUTE]=2.0; p.classes[0][class::DISCHARGE]=3.0;
    p.post_count=1; p.posts[0].fill(-1.0); p.posts[0][post::PRESENT]=1.0; p.posts[0][post::CLASS]=0.0; p.posts[0][post::ACTIVE]=1.0; p.posts[0][post::TEAM]=0.0; p.posts[0][post::CONTESTED]=0.0; p.posts[0][post::PROGRESS]=0.5; p.post_counts[0][1]=1.0;
    tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1); assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==1).unwrap().pitch,0.8);
    p.posts[0][post::CONTESTED]=1.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),0); assert_eq!(live(&p,2),1);
    p.posts[0][post::TEAM]=2.0; p.posts[0][post::NEUTRALIZE]=0.5; tick(&mut p,0.01,&[]); assert_eq!(live(&p,2),0); assert_eq!(live(&p,3),1);
    p.posts[0][post::ACTIVE]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,3),0);
}
#[test]
fn mine_landing_is_once_and_ticks_follow_whole_seconds() {
    let mut p=phase(); p.classes[0][class::TICK]=1.0; p.classes[0][class::TICK_PITCH]=0.5; p.classes[0][class::BOUNCE]=2.0; p.item_count=1;
    let r=&mut p.items[0]; r[item::PRESENT]=1.0; r[item::MINE]=1.0; r[item::MINE_BASE]=1.0; r[item::LANDING_SOURCE]=1.0; r[item::LANDED]=1.0; r[item::SPAN]=2.0; r[item::LIFE]=2.0;
    tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1); assert_eq!(live(&p,2),1); let n=p.engine.stats[2]; tick(&mut p,0.01,&[]); assert_eq!(p.engine.stats[2],n);
    p.items[0][item::LIFE]=0.5; tick(&mut p,0.01,&[]); assert_eq!(p.engine.stats[2],n+1); assert_eq!(p.engine.voices.iter().rfind(|v|!v.done&&v.sound==1).unwrap().pitch,0.625);
}
#[test]
fn round_loop_stops_when_the_published_round_disappears() {
    let mut p=phase(); actor(&mut p,0,emitter_kind::ROUND); p.classes[0][class::ORDNANCE]=1.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1);
    p.emitters[0][emitter::KIND]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),0);
}
#[test]
fn hull_pilot_and_flight_edges_preserve_engine_lifetime() {
    let mut p=phase(); actor(&mut p,0,emitter_kind::HULL); p.classes[0][class::ENGINE]=1.0; p.classes[0][class::TURN_ON]=2.0; p.classes[0][class::TURNING_OFF]=3.0; p.classes[0][class::TURN_OFF]=4.0; p.classes[0][class::TURN_OFF_TIME]=0.1;
    tick(&mut p,0.01,&[]); p.emitters[0][emitter::PILOTED]=1.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1); assert_eq!(live(&p,2),1);
    p.emitters[0][emitter::PILOTED]=0.0; p.emitters[0][emitter::FLYING]=1.0; tick(&mut p,0.2,&[]); assert_eq!(live(&p,1),1); assert_eq!(started(&p,3),0);
    p.emitters[0][emitter::FLYING]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,3),1); tick(&mut p,0.11,&[]); tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),0); assert_eq!(live(&p,4),1);
}
#[test]
fn hull_damage_death_and_crash_use_distinct_rules() {
    let mut p=phase(); actor(&mut p,0,3); p.classes[0][class::HURT]=1.0; p.classes[0][class::DEATH]=2.0; p.classes[0][class::COLLISION]=3.0; p.emitters[0][emitter::COLLISION_DROP]=5.0; p.emitters[0][emitter::VZ]=20.0;
    tick(&mut p,0.01,&[]); p.emitters[0][emitter::HEALTH]=90.0; p.emitters[0][emitter::VZ]=0.0; tick(&mut p,1.0/60.0,&[]); assert_eq!(live(&p,1),1); assert_eq!(live(&p,3),1);
    p.emitters[0][emitter::ALIVE]=0.0; p.emitters[0][emitter::HEALTH]=0.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,2),1);
}
#[test]
fn engine_reach_culling_returns_without_another_turn_on() {
    let mut p=phase(); actor(&mut p,0,3); p.classes[0][class::ENGINE]=1.0; p.classes[0][class::TURN_ON]=2.0; p.emitters[0][emitter::PILOTED]=1.0;
    tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),1); let on=started(&p,2); p.emitters[0][emitter::Z] = -1000.0; tick(&mut p,0.01,&[]); assert_eq!(live(&p,1),0);
    p.emitters[0][emitter::Z] = -3.0; tick(&mut p,1.01,&[]); assert_eq!(live(&p,1),1); assert_eq!(started(&p,2),on);
}
fn stream_bank(p:&mut Phase) {
    p.engine.sounds[8].kind=4; p.engine.sounds[8].stream=0;
    p.engine.sounds[9].kind=4; p.engine.sounds[9].stream=0;
    p.streams.definitions.push(audio_control::streams::Stream{slots:1,channels:1});
    p.streams.segments.push(audio_control::streams::Segment{stream:0,duration:0.1,channels:1,variants:[NONE;4]}); p.streams.configure();
}
#[test]
fn stream_slots_gate_queued_speech_until_the_source_retires() {
    use audio_control::streams::Options;
    let mut p=phase();stream_bank(&mut p);let first=p.streams.play(&mut p.engine,Options::new(8,6));assert!(p.streams.playing(first));
    for _ in 0..6{assert!(p.streams.queue(&mut p.engine,Options::new(9,6)));}
    tick(&mut p,0.01,&[]);assert!(p.streams.requests.is_empty(),"pending source still holds its slot");
    assert!(!p.streams.ready(&mut p.engine,0,99,0,0,0.1,1));
    assert!(p.streams.ready(&mut p.engine,0,1,0,0,0.1,1));
    tick(&mut p,0.11,&[]);assert!(!p.streams.playing(first));assert_eq!(p.streams.requests.len(),1,"next queued line starts after retirement");
}
#[test]
fn stream_queue_retains_far_bias_and_respects_the_shared_interval() {
    use audio_control::streams::Options;
    let mut p=phase();stream_bank(&mut p);p.engine.sounds[8].interval=1.0;p.engine.sounds[8].bias=0.001;
    let mut line=Options::new(8,6);line.ask.position=Some([1000.0,0.0,0.0]);line.spatial=true;
    assert!(p.streams.queue(&mut p.engine,line));assert!(!p.streams.queue(&mut p.engine,line));tick(&mut p,0.01,&[]);assert_eq!(p.streams.requests.len(),1);
    assert!(!p.streams.busy(usize::MAX,&p.engine),"a loading source does not duck");
}
#[test]
fn layout_selects_enhanced_stream_assets_in_the_native_phase() {
    use audio_control::streams::Options;
    for (channels,want) in [(2,10),(6,11),(8,12)] {
        let mut p=phase();stream_bank(&mut p);p.engine.enhanced=true;p.engine.channels=channels;p.streams.segments[0].variants=[10,11,12,10];
        p.streams.play(&mut p.engine,Options::new(8,6));assert_eq!(p.streams.requests[0].variant,want);
    }
    let mut p=phase();stream_bank(&mut p);p.engine.channels=8;p.streams.segments[0].variants=[10,11,12,10];p.streams.play(&mut p.engine,Options::new(8,6));assert_eq!(p.streams.requests[0].variant,NONE,"Classic retains original bytes");
}
#[test]
fn music_thresholds_use_team_two_last_and_change_after_minimum_play() {
    use audio_control::director::{Track,Slot};
    let mut p=phase();stream_bank(&mut p);
    p.director.tracks.push(Track::new(8,1.0,0.0,1.0,0.0,0.0));p.director.tracks.push(Track::new(9,0.0,0.0,2.0,0.0,0.0));
    p.director.slots[1][0]=Some(Slot{track:0,threshold:100.0});p.director.slots[1][1]=Some(Slot{track:1,threshold:50.0});
    p.director.slots[2][0]=Some(Slot{track:0,threshold:100.0});p.director.slots[2][1]=Some(Slot{track:1,threshold:50.0});
    tick(&mut p,0.01,&[]);assert_eq!(p.director.stage,0);assert_eq!(p.streams.requests.len(),1);
    p.frame[frame::TICKETS1]=40.0;tick(&mut p,0.01,&[]);assert_eq!(p.director.stage,0,"team two selects stage last");
    p.frame[frame::TICKETS2]=40.0;tick(&mut p,0.01,&[]);assert_eq!(p.director.stage,1);assert!(p.streams.requests.is_empty(),"minimum playback keeps current source");
    tick(&mut p,1.01,&[]);assert_eq!(p.streams.requests.len(),1,"new stage starts after minimum playback");
}
#[test]
fn battle_end_waits_two_seconds_and_uses_own_team_outcome() {
    use audio_control::director::Track;
    let mut p=phase();stream_bank(&mut p);p.director.tracks.push(Track::new(8,0.0,0.0,1.0,0.0,0.0));p.director.defeat[1]=0;p.frame[frame::OVER]=1.0;p.frame[frame::TICKETS1]=0.0;
    tick(&mut p,1.99,&[]);assert!(p.streams.requests.is_empty());tick(&mut p,0.02,&[]);assert_eq!(p.streams.requests.len(),1);
}
#[test]
fn objective_info_lines_stop_when_the_post_is_inactive() {
    let mut p=phase();stream_bank(&mut p);p.post_count=1;p.posts[0].fill(-1.0);p.posts[0][post::PRESENT]=1.0;p.posts[0][post::ACTIVE]=1.0;p.posts[0][post::BUILDING_ALIVE]=1.0;p.posts[0][post::TEAM]=2.0;p.posts[0][post::CLASS]=0.0;p.posts[0][post::INFO12]=8.0;p.frame[frame::HUMAN]=1.0;
    tick(&mut p,0.01,&[]);assert_eq!(p.streams.requests.len(),1);let seed=p.engine.random.0;p.posts[0][post::ACTIVE]=0.0;tick(&mut p,0.01,&[]);assert_eq!(p.engine.random.0,seed,"inactive objectives ask for no further line");
}
#[test]
fn leaving_boundary_uses_the_current_listener_team() {
    let mut p=phase();stream_bank(&mut p);p.director.bounds[1]=8;p.director.bounds[2]=9;
    tick(&mut p,0.01,&[event(event_kind::LEAVING,0,0)]);assert_eq!(p.streams.requests.len(),1);
    p.frame[frame::TEAM]=2.0;let seed=p.engine.random.0;tick(&mut p,0.01,&[event(event_kind::LEAVING,0,0)]);assert_ne!(p.engine.random.0,seed,"team change selects and queues its own line");
}
#[test]
fn probability_failure_uses_interval_and_cycle_picks_only_draw_once() {
    let mut p=phase();let sound=&mut p.engine.sounds[0];sound.interval=1.0;sound.probability=0.0;
    assert_eq!(p.play(Ask::new(0,0)),SILENT);let seed=p.engine.random.0;assert_eq!(p.play(Ask::new(0,0)),SILENT);assert_eq!(p.engine.random.0,seed);
    p.engine.time=2.0;p.engine.sounds[0].probability=1.0;p.engine.sounds[0].cycle = -1;
    let _=p.play(Ask::new(0,0));assert_eq!(p.engine.sounds[0].cycle,0);
    let seed=p.engine.random.0;let mut random=audio_control::Random(seed);random.next();random.spread();random.spread();p.engine.time=4.0;
    let _=p.play(Ask::new(0,0));assert_ne!(p.engine.random.0,seed);
}
#[test]
fn listener_offset_and_distance_curve_keep_the_original_boundaries() {
    let mut p=phase();p.engine.listener.set([0.0,0.0,0.0],[0.0,0.0,-1.0],[0.0,1.0,0.0]);let (distance,span,local)=p.engine.listener.place([0.0,0.0,-3.0]);assert_eq!((distance,span,local),(1.0,3.0,[0.0,0.0,-1.0]));
    let c=audio_control::engine::Curve{roll_in:0.0,min:3.0,max:90.0,mute:80.0,roll:0.3};assert_eq!(c.gain(3.0),1.0);assert_eq!(c.gain(80.0),0.0);assert_eq!(c.openal(90.0),0.5);
}
#[test]
fn doppler_has_a_strict_half_speed_limit_and_classic_glides_twice() {
    let mut p=phase();let mut ask=Ask::new(0,0);ask.position=Some([0.0,0.0,-3.0]);p.play(ask);p.engine.enhanced=true;
    p.engine.voices[0].radial=171.0;assert_eq!(p.engine.rate(0),1.0+171.0/344.0);
    p.engine.voices[0].radial=172.0;assert_eq!(p.engine.rate(0),1.0);
    p.engine.enhanced=false;p.engine.voices[0].radial=0.0;assert_eq!(p.engine.rate(0),1.0);p.engine.voices[0].radial=100.0;
    let first=p.engine.rate(0);let second=p.engine.rate(0);assert!(second>first&&second<1.0+100.0/344.0);
}
#[test]
fn an_end_command_cancels_delayed_layer_children() {
    use audio_control::layers::{Layer,Definition};
    let mut p=phase();p.engine.sounds[10].kind=2;p.layers.definitions[10]=Definition{layers:vec![Layer{sound:0,delay:1.0,deviation:0.0,bindings:Vec::new()}]};
    let handle=p.play(Ask::new(10,0));tick(&mut p,0.1,&[event(event_kind::END,0,0)]);assert!(!p.playing(handle));tick(&mut p,2.0,&[]);assert_eq!(p.engine.stats[2],0);
}
#[test]
fn parameterized_layers_multiply_graph_outputs_and_raw_idle_inputs() {
    use audio_control::layers::{Layer,Definition,Binding};
    let mut p=phase();p.engine.sounds[10].kind=3;
    p.layers.definitions[10]=Definition{layers:vec![Layer{sound:1,delay:0.0,deviation:0.0,bindings:vec![Binding{input:0,pitch:false,points:vec![[0.0,0.0],[1.0,1.0]]},Binding{input:2,pitch:false,points:vec![[0.0,0.0],[1.0,1.0]]},Binding{input:1,pitch:true,points:vec![[0.0,0.5],[1.0,1.0]]}]}]};
    let h=p.parameterized(Ask::new(10,3));let mut inputs=[(1.0,true,true);7];inputs[0]=(0.5,false,true);inputs[2]=(0.8,false,true);inputs[1]=(0.4,false,true);p.inputs(h,&inputs,false);
    let voice=p.engine.voices.iter().find(|v|!v.done&&v.sound==1).unwrap();assert_eq!(voice.gain_scale,0.4);assert_eq!(voice.pitch_scale,0.7);
    inputs[0]=(1.0,true,true);p.inputs(h,&inputs,false);assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==1).unwrap().gain_scale,0.8);
}
#[test]
fn delayed_layers_wait_for_their_clock_before_starting_children() {
    use audio_control::layers::{Layer,Definition};
    let mut p=phase();p.engine.sounds[10].kind=2;p.layers.definitions[10]=Definition{layers:vec![Layer{sound:1,delay:0.1,deviation:0.0,bindings:Vec::new()}]};p.play(Ask::new(10,0));
    tick(&mut p,0.05,&[]);tick(&mut p,0.05,&[]);assert_eq!(live(&p,1),0);tick(&mut p,0.05,&[]);assert_eq!(live(&p,1),1);
}
#[test]
fn an_empty_trigger_clicks_only_on_a_new_press() {
    let mut p=phase();actor(&mut p,0,1);weapon(&mut p,0,0);p.frame[frame::OWN]=0.0;p.classes[0][class::EMPTY]=1.0;p.weapons[0][weapon::EMPTY]=1.0;p.emitters[0][emitter::FIRING_PRIMARY]=1.0;
    tick(&mut p,0.01,&[]);let first=p.engine.stats[2];assert_eq!(first,1);tick(&mut p,0.01,&[]);assert_eq!(p.engine.stats[2],first);
    p.emitters[0][emitter::FIRING_PRIMARY]=0.0;tick(&mut p,0.01,&[]);p.emitters[0][emitter::FIRING_PRIMARY]=1.0;tick(&mut p,0.01,&[]);assert_eq!(p.engine.stats[2],first+1);
}
#[test]
fn stride_starts_right_and_enhanced_air_suppresses_steps() {
    let mut p=phase();actor(&mut p,0,1);p.frame[frame::OWN]=0.0;p.classes[0][class::RUSTLE]=3.0;
    let mut fx=[-1.0;foley::STRIDE];fx[foley::CLASS]=0.0;fx[foley::MATERIAL]=0.0;fx[foley::LEFT]=1.0;fx[foley::RIGHT]=2.0;p.foley.push(fx);p.emitters[0][emitter::VX]=3.5;
    tick(&mut p,0.26,&[]);assert_eq!(live(&p,3),1);tick(&mut p,0.26,&[]);assert_eq!(live(&p,2),1);assert_eq!(started(&p,1),0);
    p.frame[frame::ENHANCED]=1.0;p.emitters[0][emitter::GROUNDED]=0.0;p.emitters[0][emitter::AIR]=1.0;let before=p.engine.stats[2];for _ in 0..8{tick(&mut p,0.1,&[]);}assert_eq!(p.engine.stats[2],before);
}
#[test]
fn recon_countdown_selects_first_strike_weapon_by_arsenal_order() {
    let mut p=phase();actor(&mut p,0,emitter_kind::DROID);weapon(&mut p,0,0);p.weapons[0][weapon::STRIKE]=1.0;p.weapons[0][weapon::ORDINAL]=2.0;p.classes[0][class::CHARGE]=1.0;p.classes[0][class::CHARGE_PITCH]=0.5;
    p.emitters[0][emitter::COUNTDOWN]=0.2;tick(&mut p,0.01,&[]);assert_eq!(live(&p,1),1);assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==1).unwrap().pitch,0.5);
    tick(&mut p,0.01,&[]);assert_eq!(p.engine.voices.iter().find(|v|!v.done&&v.sound==1).unwrap().pitch,0.4);p.emitters[0][emitter::SALVO]=1.0;tick(&mut p,0.01,&[]);assert_eq!(live(&p,1),0);
}
#[test]
fn other_droidekas_share_soldier_reload_and_overheat_rules() {
    let mut p=phase();actor(&mut p,0,emitter_kind::DROIDEKA);weapon(&mut p,0,0);p.classes[0][class::RELOAD]=1.0;p.classes[0][class::OVERHEAT]=2.0;p.weapons[0][weapon::RELOADING]=1.0;
    tick(&mut p,0.01,&[]);assert_eq!(live(&p,1),1);
    p.weapons[0][weapon::RELOADING]=0.0;p.weapons[0][weapon::OVERHEATED]=1.0;p.weapons[0][weapon::HEAT]=2.0;tick(&mut p,0.01,&[]);assert_eq!(live(&p,1),0);assert_eq!(live(&p,2),1);
    p.emitters[0][emitter::ALIVE]=0.0;tick(&mut p,0.01,&[]);assert_eq!(live(&p,2),0);
}
#[test]
fn placed_layer_children_keep_their_own_roll_in_and_roll_off() {
    use audio_control::layers::{Layer,Definition};use audio_control::engine::Curve;
    let mut p=phase();p.engine.sounds[0].curve.roll_in=2.0;p.engine.sounds[0].curve.roll=0.5;p.engine.sounds[10].kind=2;p.layers.definitions[10]=Definition{layers:vec![Layer{sound:0,delay:0.0,deviation:0.0,bindings:Vec::new()}]};
    let mut ask=Ask::new(10,4);ask.position=Some([0.0,0.0,-17.0]);ask.looping=Some(true);ask.curve=Some(Curve{roll_in:0.0,min:10.0,max:20.0,mute:20.0,roll:0.0});p.play(ask);tick(&mut p,0.01,&[]);
    let voice=p.engine.voices.iter().find(|v|!v.done&&v.sound==0).unwrap();assert_eq!(voice.curve.roll_in,2.0);assert_eq!(voice.curve.roll,0.5);assert!((voice.audible-1.0/21.0).abs()<1e-15,"distance bounds override the child without replacing its curve");
}
#[test]
fn negative_loop_and_doppler_tags_are_not_enabled() {
    let mut row=[f64::NAN;sound::STRIDE];row[sound::LOOP] = -1.0;row[sound::DOPPLER] = -1.0;let sound=Sound::load(&row,Vec::new());assert!(!sound.looping);assert!(!sound.doppler);
}
#[test]
fn release_tails_recycle_on_wall_time_while_the_device_clock_is_suspended() {
    let mut p=phase();let h=p.play(Ask::new(0,0));tick(&mut p,0.01,&[]);let slot=p.engine.voices.iter().find(|v|!v.done).unwrap().slot;p.stop(h,0.03);
    p.engine.wall_now=0.2;p.engine.reclaim();assert_eq!(p.engine.now,0.01);assert_eq!(p.engine.reserve_slot(),slot,"a suspended device must not exhaust released effect slots");
}
#[test]
fn finished_stream_slots_recycle_after_wall_time_without_advancing_pcm() {
    use audio_control::streams::Options;
    let mut p=phase();stream_bank(&mut p);let h=p.streams.play(&mut p.engine,Options::new(8,6));p.streams.stop(&mut p.engine,h,0.05);p.engine.wall_now=3.1;
    p.streams.requests.clear();p.streams.update(&mut p.engine,&p.acoustics,0.0);assert_eq!(p.engine.now,0.0);assert!(p.streams.requests.iter().any(|r|r.operation==request_kind::RELEASE));
}

#[test]
fn doppler_follows_the_sources_velocity_not_the_frames_position_steps() {
    // A source closing at 34.4 m/s whose published place advances in uneven
    // steps (two ticks one frame, none the next): the 2004 rule reads the
    // velocities, so the shift stays 1 + 34.4/344 every frame.
    let mut p = phase();
    actor(&mut p, 0, emitter_kind::SOLDIER);
    p.emitters[0][emitter::Z] = -100.0; p.emitters[0][emitter::VZ] = 34.4;
    let mut ask = Ask::new(0, EFFECTS); ask.emitter = 0; ask.looping = Some(true);
    assert_ne!(p.play(ask), SILENT);
    for frame in 0..12 {
        p.emitters[0][emitter::Z] += if frame % 2 == 0 { 2.0 * 34.4 / 60.0 } else { 0.0 };
        tick(&mut p, 1.0 / 60.0, &[]);
        let v = p.engine.voices.iter().find(|v| !v.done && v.sound == 0).unwrap();
        if frame > 0 { assert!((v.radial - 34.4).abs() < 0.1, "frame {frame}: radial {}", v.radial); }
    }
}

#[test]
fn low_reinforcements_vo_plays_once_for_matching_listener_team() {
    let run_case = |listener: usize, t1: f64, t2: f64| -> Vec<usize> {
        let mut p = phase();
        stream_bank(&mut p);
        p.engine.sounds[10].kind = 4;
        p.engine.sounds[10].stream = 0;
        p.engine.sounds[11].kind = 4;
        p.engine.sounds[11].stream = 0;
        p.frame[frame::TEAM] = listener as f64;
        p.add_low_reinforcements_vo(1, 0.10, 8, true, 1);
        p.add_low_reinforcements_vo(2, 0.10, 9, true, 1);
        p.add_low_reinforcements_vo(2, 0.10, 10, true, 2);
        p.add_low_reinforcements_vo(1, 0.10, 11, true, 2);

        // Initial tick captures starting tickets (100, 100); nothing fires yet.
        tick(&mut p, 0.01, &[]);
        assert!(p.streams.requests.is_empty());

        p.frame[frame::TICKETS1] = t1;
        p.frame[frame::TICKETS2] = t2;
        tick(&mut p, 0.01, &[]);
        let reqs = p.streams.requests.clone();
        for req in reqs {
            if req.operation == request_kind::LOAD {
                assert!(p.streams.ready(&mut p.engine, req.voice, req.generation, req.part, req.sample, 2.0, 1));
            }
        }
        let fired: Vec<usize> = p.streams.census().map(|(s, _)| s).collect();
        // Rule must not refire on later ticks after the stream ends.
        tick(&mut p, 3.0, &[]);
        assert!(p.streams.requests.iter().all(|r| r.operation != request_kind::LOAD));
        fired
    };

    assert_eq!(run_case(1, 10.0, 80.0), vec![8], "team 1 low -> team 1 hears own defeat line");
    assert_eq!(run_case(1, 80.0, 10.0), vec![9], "team 2 low -> team 1 hears own victory line");
    assert_eq!(run_case(2, 80.0, 10.0), vec![10], "team 2 low -> team 2 hears own defeat line");
    assert_eq!(run_case(2, 10.0, 80.0), vec![11], "team 1 low -> team 2 hears own victory line");

    // Absolute ticket count threshold (is_fraction = false).
    let mut p = phase();
    stream_bank(&mut p);
    p.frame[frame::TEAM] = 1.0;
    p.add_low_reinforcements_vo(1, 15.0, 8, false, 1);
    tick(&mut p, 0.01, &[]);
    p.frame[frame::TICKETS1] = 20.0;
    tick(&mut p, 0.01, &[]);
    assert!(p.streams.requests.is_empty(), "above absolute threshold must not fire");
    p.frame[frame::TICKETS1] = 15.0;
    tick(&mut p, 0.01, &[]);
    assert_eq!(p.streams.requests.len(), 1, "at absolute threshold must fire once");
}

#[test]
fn low_reinforcements_vo_fraction_uses_true_starting_tickets_on_mid_battle_join() {
    let mut p = phase();
    stream_bank(&mut p);
    p.frame[frame::TEAM] = 1.0;
    p.add_low_reinforcements_vo(1, 0.10, 8, true, 1);

    // Join mid-battle at 50% tickets (75 of 150) after true starts are plumbed.
    p.set_starting_tickets(150.0, 150.0);
    p.frame[frame::TICKETS1] = 75.0;
    p.frame[frame::TICKETS2] = 75.0;
    tick(&mut p, 0.01, &[]);
    assert!(p.streams.requests.is_empty(), "50% remaining must not fire 10% rule");

    // 16 tickets is still above 10% of 150 (15).
    p.frame[frame::TICKETS1] = 16.0;
    tick(&mut p, 0.01, &[]);
    assert!(p.streams.requests.is_empty(), "16/150 must not fire 10% rule");

    // 15 tickets equals 10% of 150 and must fire (would not fire if denominator were first-seen 75).
    p.frame[frame::TICKETS1] = 15.0;
    tick(&mut p, 0.01, &[]);
    assert_eq!(p.streams.requests.len(), 1, "15/150 must fire 10% low-reinforcements rule");
}

#[test]
fn failed_ambience_bed_is_remembered_without_retry_storm_or_panic() {
    let mut p = phase();
    stream_bank(&mut p);
    p.streams.definitions[0].slots = 2;
    p.streams.segments.push(audio_control::streams::Segment { stream: 0, duration: 1.0, channels: 1, variants: [NONE, NONE, NONE, 0] });
    p.streams.configure();
    p.engine.sounds[8].entries[0].id = 1;
    p.frame[frame::ENHANCED] = 1.0;
    let mut row = [0.0; region::STRIDE];
    row[region::SOUND] = 8.0;
    row[region::Z] = -5.0;
    row[region::MIN_DISTANCE] = 5.0;
    row[region::MAX_DISTANCE] = 200.0;
    p.director.regions.push(row);
    p.director.region_voices.push(SILENT);

    let mut loads = 0usize;
    for _ in 0..600 {
        tick(&mut p, 1.0 / 60.0, &[]);
        let reqs = p.streams.requests.clone();
        for req in reqs {
            if req.operation == request_kind::LOAD {
                loads += 1;
                assert!(p.streams.failed(&p.engine, req.voice, req.generation));
            }
        }
    }
    assert_eq!(loads, 1, "a failing bed segment must be attempted once and remembered");
    // No stream voice may remain tied up after the initial load fails before playing.
    let slots = [(); audio_control::streams::STREAM_VOICES].map(|()| p.streams.reserve_slot());
    for id in slots { p.streams.return_slot(id); }
}

#[test]
fn stream_play_returns_silent_when_stream_voice_pool_is_full() {
    let mut p = phase();
    stream_bank(&mut p);
    p.streams.definitions[0].slots = audio_control::streams::STREAM_VOICES + 2;
    let mut reserved = Vec::new();
    for _ in 0..audio_control::streams::STREAM_VOICES {
        reserved.push(p.streams.reserve_slot());
    }
    let handle = p.streams.play(&mut p.engine, audio_control::streams::Options::new(8, audio_control::engine::MUSIC));
    assert_eq!(handle, SILENT, "exhausted stream voice pool must return SILENT instead of panicking");
    for id in reserved {
        p.streams.return_slot(id);
    }
}

#[test]
fn a_failed_stereo_file_leaves_surround_and_a_repaired_original_playable() {
    use audio_control::streams::Options;
    let mut p = phase();
    stream_bank(&mut p);
    p.streams.segments.push(audio_control::streams::Segment { stream: 0, duration: 1.0, channels: 2, variants: [0, 1, NONE, 0] });
    p.engine.sounds[8].entries[0].id = 1;
    p.streams.configure();
    let options = Options::new(8, audio_control::engine::MUSIC);
    p.engine.enhanced = true;
    p.engine.channels = 2;
    assert_ne!(p.streams.play(&mut p.engine, options), SILENT);
    let request = *p.streams.requests.last().unwrap();
    assert!(p.streams.failed(&p.engine, request.voice, request.generation));
    assert_eq!(p.streams.play(&mut p.engine, options), SILENT);
    p.engine.channels = 6;
    let surround = p.streams.play(&mut p.engine, options);
    assert_ne!(surround, SILENT, "the untried surround file must remain eligible");
    assert_eq!(p.streams.requests.last().unwrap().variant, 1);
    p.streams.stop(&mut p.engine, surround, 0.0);
    p.engine.enhanced = false;
    p.engine.wall_now += 4.0;
    assert_ne!(p.streams.play(&mut p.engine, options), SILENT, "retry the original after a read error");
}

#[test]
fn names_for_the_same_files_share_a_failure() {
    use audio_control::streams::{Options, Segment};
    let mut p = phase();
    stream_bank(&mut p);
    for variant in [0, 1, 1] {
        p.streams.segments.push(Segment { stream: 0, duration: 1.0, channels: 2, variants: [variant, NONE, NONE, variant] });
    }
    p.streams.configure();
    p.streams.set_source_files(vec![0, 1, 1, 3], vec![0, 0]);
    p.engine.enhanced = true;
    let mut options = Options::new(8, audio_control::engine::MUSIC);
    options.segment = 1;
    assert_ne!(p.streams.play(&mut p.engine, options), SILENT);
    let r = *p.streams.requests.last().unwrap();
    assert!(p.streams.failed(&p.engine, r.voice, r.generation));
    options.segment = 2;
    assert_eq!(p.streams.play(&mut p.engine, options), SILENT);
    options.segment = 3;
    assert_ne!(p.streams.play(&mut p.engine, options), SILENT, "a different original can supply the same variant");
}

#[test]
fn an_early_stream_end_retires_only_the_matching_part_and_generation() {
    use audio_control::streams::{Options, STREAM_VOICES};
    let mut p = phase();
    stream_bank(&mut p);
    p.streams.definitions[0].slots = 2;
    let mut handles = Vec::new();
    for sound in [8, 9] {
        handles.push(p.streams.play(&mut p.engine, Options::new(sound, EFFECTS)));
        let r = *p.streams.requests.last().unwrap();
        assert!(p.streams.ready(&mut p.engine, r.voice, r.generation, r.part, r.sample, 72., 1));
    }
    let r = p.streams.requests[0];
    let mut stale = r;
    stale.generation += 1;
    p.streams.shorten(stale, 71.);
    let mut other_part = r;
    other_part.part = (r.part + 1) % 3;
    p.streams.shorten(other_part, 71.);
    tick(&mut p, 2., &[]);
    assert!(p.streams.playing(handles[0]));
    p.streams.shorten(r, 56.);
    tick(&mut p, 13.99, &[]);
    assert!(p.streams.playing(handles[0]));
    tick(&mut p, 0.02, &[]);
    assert!(!p.streams.playing(handles[0]));
    assert!(p.streams.playing(handles[1]));
    tick(&mut p, 3.01, &[]);
    assert!(p.streams.requests.iter().any(|v| v.operation == request_kind::RELEASE && v.voice == r.voice));
    let slots: Vec<_> = (1..STREAM_VOICES).map(|_| p.streams.reserve_slot()).collect();
    assert!(slots.contains(&r.voice));
    assert!(!p.streams.has_free_voice());
    for id in slots { p.streams.return_slot(id); }
}

#[test]
fn non_looping_ambient_stream_regions_honor_interval_range_pause_respawn_and_online_resync() {
    let mut p = phase();
    // 1-slot stream shared by two non-looping 3D ambient regions (like Endor's two Ewok horns).
    p.streams.definitions.push(audio_control::streams::Stream { slots: 1, channels: 2 });
    p.streams.segments.push(audio_control::streams::Segment {
        stream: 0,
        duration: 3.0,
        channels: 2,
        variants: [NONE; 4],
    });
    p.streams.configure();

    for (sound_id, interval) in [(8usize, 50.0), (9usize, 60.0)] {
        p.engine.sounds[sound_id].kind = 4;
        p.engine.sounds[sound_id].stream = 0;
        p.engine.sounds[sound_id].looping = false;
        p.engine.sounds[sound_id].mode3d = true;
        p.engine.sounds[sound_id].interval = interval;
        p.engine.sounds[sound_id].interval_dev = 0.0;
        p.engine.sounds[sound_id].probability = 1.0;
        p.engine.sounds[sound_id].entries[0].id = 0;
    }

    // Region 0 at x=0 (reach 100 m, interval 50 s); Region 1 at x=300 (reach 100 m, interval 60 s).
    for (sound_id, x) in [(8usize, 0.0), (9usize, 300.0)] {
        let mut row = [0.0; region::STRIDE];
        row[region::SOUND] = sound_id as f64;
        row[region::X] = x;
        row[region::MIN_DISTANCE] = 80.0;
        row[region::MAX_DISTANCE] = 100.0;
        p.director.regions.push(row);
        p.director.region_voices.push(SILENT);
    }

    let step_and_load = |p: &mut Phase, dt: f64, events: &[[f64; event::STRIDE]], loads: &mut Vec<(f64, usize)>| {
        tick(p, dt, events);
        let reqs = p.streams.requests.clone();
        for req in reqs {
            if req.operation == request_kind::LOAD {
                let snd = (0..p.director.regions.len())
                    .find(|&i| p.streams.playing(p.director.region_voices[i]) && p.director.region_voices[i] as usize % audio_control::streams::STREAM_VOICES == req.voice)
                    .map(|i| p.director.regions[i][region::SOUND] as usize)
                    .unwrap_or(NONE);
                loads.push((p.engine.time, snd));
                assert!(p.streams.ready(&mut p.engine, req.voice, req.generation, req.part, req.sample, 3.0, 2));
            }
        }
    };

    // Stand inside Region 1 ONLY (x=300; Region 0 at x=0 is out of range):
    // Region 0 must NOT steal the 1-slot stream while out of range, and Region 1 must play every 60 s.
    p.frame[frame::PX] = 300.0;
    let mut loads = Vec::new();
    for _ in 0..(300 * 60) {
        step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads);
    }
    let h0_plays: Vec<f64> = loads.iter().filter(|&&(_, s)| s == 8).map(|&(t, _)| t).collect();
    let h1_plays: Vec<f64> = loads.iter().filter(|&&(_, s)| s == 9).map(|&(t, _)| t).collect();
    assert_eq!(h0_plays.len(), 0, "out-of-range region 0 must not play or steal the shared stream");
    assert!(
        (5..=6).contains(&h1_plays.len()),
        "60 s interval region must play 5-6 times in 300 s, got {} ({h1_plays:?})",
        h1_plays.len()
    );
    for w in h1_plays.windows(2) {
        assert!(w[1] - w[0] >= 59.9, "gap between repeats must respect 60 s interval: {:?}", w);
    }

    // Move into Region 0 (x=0), wait for first play, then test:
    // - leaving and re-entering range before 50 s elapses
    // - stopping/stealing the voice early
    // - respawn (RETARGET)
    // - pause and resume
    // - online starting-ticket resend (set_starting_tickets)
    loads.clear();
    p.frame[frame::PX] = 0.0;
    step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads);
    assert_eq!(loads.len(), 1, "entering ready Region 0 plays once");
    assert_eq!(loads[0].1, 8);
    let first_t = loads[0].0;

    // Steal/stop voice early at +1 s -> must NOT restart early.
    for _ in 0..60 { step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads); }
    p.streams.stop(&mut p.engine, p.director.region_voices[0], 0.05);
    for _ in 0..60 { step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads); }
    assert_eq!(loads.len(), 1, "stolen/stopped non-looping ambient voice must not restart before interval");

    // Leave range (x=1000) for 5 s and re-enter (x=0) -> must NOT restart early.
    p.frame[frame::PX] = 1000.0;
    for _ in 0..(5 * 60) { step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads); }
    p.frame[frame::PX] = 0.0;
    for _ in 0..(5 * 60) { step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads); }
    assert_eq!(loads.len(), 1, "leaving and re-entering range must not restart before interval");

    // Respawn (RETARGET) and online ticket-start resend -> must NOT restart early.
    let retarget = event(event_kind::RETARGET, 0, 0);
    p.set_starting_tickets(200.0, 200.0);
    step_and_load(&mut p, 1.0 / 60.0, &[retarget], &mut loads);
    assert_eq!(loads.len(), 1, "respawn and ticket resend must not restart before interval");

    // Pause for 5 s and resume -> must NOT play while paused or restart early on resume.
    let mut pause_on = event(event_kind::PAUSE, 0, 0);
    pause_on[event::VALUE] = 1.0;
    step_and_load(&mut p, 1.0 / 60.0, &[pause_on], &mut loads);
    for _ in 0..(5 * 60) { step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads); }
    let mut pause_off = event(event_kind::PAUSE, 0, 0);
    pause_off[event::VALUE] = 0.0;
    step_and_load(&mut p, 1.0 / 60.0, &[pause_off], &mut loads);
    assert_eq!(loads.len(), 1, "pause/resume must not restart before interval");

    // Advance until past first_t + 50 s -> must play a second time cleanly.
    while p.engine.time < first_t + 51.0 {
        step_and_load(&mut p, 1.0 / 60.0, &[], &mut loads);
    }
    assert_eq!(loads.len(), 2, "must play again once 50 s interval elapses");
    assert!(loads[1].0 - loads[0].0 >= 49.9);
}

#[test]
fn static_ambient_emitter_keeps_looping_when_sound_authored_non_looping() {
    let mut p = phase();
    p.started = false;
    p.engine.sounds[8].looping = false;
    let mut row = [0.0; region::STRIDE];
    row[region::SOUND] = 8.0;
    row[region::Z] = -3.0;
    row[region::MIN_DISTANCE] = 1.0;
    row[region::MAX_DISTANCE] = 20.0;
    p.director.static_emitters.push(row);
    p.director.static_voices.push(SILENT);

    let start = event(event_kind::START, 0, 0);
    tick(&mut p, 1.0 / 60.0, &[start]);
    let voice = p.director.static_voices[0];
    assert_ne!(voice, SILENT, "static emitter must start at START");
    let v = p.engine.voices.iter().find(|v| !v.done && v.sound == 8).expect("active static voice");
    assert!(v.looping, "com_snd_amb_static must always loop regardless of Sound::looping");

    // Advance well past the 0.5 s sample duration: the static emitter must stay alive.
    for _ in 0..120 {
        tick(&mut p, 1.0 / 60.0, &[]);
    }
    assert!(p.playing(voice), "static emitter must stay playing past sample duration");
    assert_eq!(live(&p, 8), 1);
}

#[test]
fn non_looping_ungated_ambient_stream_region_keeps_gapless_looping() {
    let mut p = phase();
    p.streams.definitions.push(audio_control::streams::Stream { slots: 1, channels: 2 });
    p.streams.segments.push(audio_control::streams::Segment {
        stream: 0,
        duration: 4.0,
        channels: 2,
        variants: [NONE; 4],
    });
    p.streams.configure();

    p.engine.sounds[8].kind = 4;
    p.engine.sounds[8].stream = 0;
    p.engine.sounds[8].looping = false;
    p.engine.sounds[8].mode3d = true;
    p.engine.sounds[8].interval = 0.0;
    p.engine.sounds[8].interval_dev = 0.0;
    p.engine.sounds[8].probability = 1.0;
    p.engine.sounds[8].entries[0].id = 0;

    let mut row = [0.0; region::STRIDE];
    row[region::SOUND] = 8.0;
    row[region::MIN_DISTANCE] = 50.0;
    row[region::MAX_DISTANCE] = 100.0;
    p.director.regions.push(row);
    p.director.region_voices.push(SILENT);

    let mut loads = 0usize;
    tick(&mut p, 1.0 / 60.0, &[]);
    let first_handle = p.director.region_voices[0];
    assert_ne!(first_handle, SILENT);
    for req in p.streams.requests.clone() {
        if req.operation == request_kind::LOAD {
            loads += 1;
            assert!(p.streams.ready(&mut p.engine, req.voice, req.generation, req.part, req.sample, 4.0, 2));
        }
    }
    assert_eq!(loads, 1);

    // Advance 6 s (> 4 s segment): must remain the exact same gapless stream handle
    // (queued ahead via 8 s lookahead) rather than ending and restarting a new voice.
    for _ in 0..(6 * 60) {
        tick(&mut p, 1.0 / 60.0, &[]);
        for req in p.streams.requests.clone() {
            if req.operation == request_kind::LOAD {
                loads += 1;
                assert!(p.streams.ready(&mut p.engine, req.voice, req.generation, req.part, req.sample, 4.0, 2));
            }
        }
    }
    assert_eq!(
        p.director.region_voices[0], first_handle,
        "Looping: 0 with no interval/probability must keep gapless single-voice looping"
    );
    assert!(loads >= 2, "gapless lookahead should have queued the next part");
}

#[test]
fn play_gated_checks_entry_interval_before_spending_sound_interval() {
    let mut p = phase();
    p.streams.definitions.push(audio_control::streams::Stream { slots: 1, channels: 2 });
    p.streams.segments.push(audio_control::streams::Segment {
        stream: 0,
        duration: 2.0,
        channels: 2,
        variants: [NONE; 4],
    });
    p.streams.configure();

    p.engine.sounds[8].kind = 4;
    p.engine.sounds[8].stream = 0;
    p.engine.sounds[8].looping = false;
    p.engine.sounds[8].mode3d = false;
    p.engine.sounds[8].interval = 50.0;
    p.engine.sounds[8].interval_dev = 0.0;
    p.engine.sounds[8].probability = 1.0;
    p.engine.sounds[8].entries[0].id = 0;
    p.engine.sounds[8].entries[0].interval = 10.0;
    p.engine.sounds[8].entries[0].next = 10.0;

    let mut row = [0.0; region::STRIDE];
    row[region::SOUND] = 8.0;
    row[region::MIN_DISTANCE] = 50.0;
    row[region::MAX_DISTANCE] = 100.0;
    p.director.regions.push(row);
    p.director.region_voices.push(SILENT);

    // At t = 1 s, the entry is still on per-entry cooldown (until t = 10 s):
    // play_gated must NOT spend the sound's 50 s PlayInterval.
    p.engine.time = 1.0;
    tick(&mut p, 1.0 / 60.0, &[]);
    assert_eq!(p.director.region_voices[0], SILENT);
    assert!(
        p.engine.sounds[8].interval_ready(p.engine.time),
        "rejected entry interval must not spend sound-level PlayInterval"
    );

    // Once entry cooldown expires at t = 10.5 s, the sound plays right away.
    p.engine.time = 10.5;
    tick(&mut p, 1.0 / 60.0, &[]);
    assert_ne!(p.director.region_voices[0], SILENT);
}

#[test]
fn play_gated_failed_probability_without_interval_does_not_reroll_every_frame() {
    let mut p = phase();
    p.streams.definitions.push(audio_control::streams::Stream { slots: 1, channels: 2 });
    p.streams.segments.push(audio_control::streams::Segment {
        stream: 0,
        duration: 3.0,
        channels: 2,
        variants: [NONE; 4],
    });
    p.streams.configure();

    p.engine.sounds[8].kind = 4;
    p.engine.sounds[8].stream = 0;
    p.engine.sounds[8].looping = false;
    p.engine.sounds[8].mode3d = false;
    p.engine.sounds[8].interval = 0.0;
    p.engine.sounds[8].interval_dev = 0.0;
    p.engine.sounds[8].probability = 0.0;
    p.engine.sounds[8].entries[0].id = 0;

    let mut row = [0.0; region::STRIDE];
    row[region::SOUND] = 8.0;
    row[region::MIN_DISTANCE] = 50.0;
    row[region::MAX_DISTANCE] = 100.0;
    p.director.regions.push(row);
    p.director.region_voices.push(SILENT);

    // First frame fails probability roll and sets a frame-independent cooldown (>= segment duration).
    tick(&mut p, 1.0 / 60.0, &[]);
    assert_eq!(p.director.region_voices[0], SILENT);
    assert!(
        p.engine.sounds[8].next >= p.engine.time + 2.9,
        "failed probability roll without PlayInterval must set a frame-independent cooldown, got next={}",
        p.engine.sounds[8].next
    );
    let rng_after_first = p.engine.random.0;

    // Over the next 2 seconds (120 frames), it must not re-roll every frame.
    for _ in 0..120 {
        tick(&mut p, 1.0 / 60.0, &[]);
    }
    assert_eq!(
        p.engine.random.0, rng_after_first,
        "failed probability roll must not re-roll on subsequent frames before cooldown expires"
    );
}

// Every way a player's lock tone or charge can lose its slot ends its loop.
#[test]
fn a_launchers_lock_tone_ends_with_the_lock_however_the_lock_ends() {
    use bfe_family::GameFamily;
    const TONE: usize = 3;
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        let armed = |p: &mut Phase| {
            p.frame[frame::OWN] = 0.;
            actor(p, 0, emitter_kind::SOLDIER);
            weapon(p, 0, 0);
            p.classes[0][class::CHARGE] = TONE as f64;
            p.classes[0][class::RELOAD] = 1.;
            p.classes[0][class::OVERHEAT] = 2.;
            p.engine.sounds[TONE].looping = true;
            p.weapons[0]
        };
        let mut retired = [0.; weapon::STRIDE];
        retired[weapon::OWNER] = -1.;
        let locking = |row: &[f64; weapon::STRIDE]| {
            let mut row = *row;
            row[weapon::CHARGING] = 1.;
            row
        };

        // Held for a second, it stays one voice.
        let mut p = phase_for(family);
        let idle = armed(&mut p);
        for _ in 0..60 {
            p.observe_weapon(&locking(&idle));
            tick(&mut p, 1. / 60., &[]);
            assert_eq!(live(&p, TONE), 1, "{family:?}");
        }
        // Target lost.
        p.observe_weapon(&idle);
        tick(&mut p, 1. / 60., &[]);
        assert_eq!(live(&p, TONE), 0, "{family:?} target lost");

        // Put away and taken out again while the lock is on, over and over:
        // the slot retires and the next gun binds before a step runs.
        for turn in 0..3 {
            p.observe_weapon(&locking(&idle));
            tick(&mut p, 1. / 60., &[]);
            assert_eq!(live(&p, TONE), 1, "{family:?} turn {turn}");
            p.observe_weapon(&retired);
            let mut pistol = idle;
            pistol[weapon::CLASS] = -1.;
            p.observe_weapon(&pistol);
            tick(&mut p, 1. / 60., &[]);
            assert_eq!(live(&p, TONE), 0, "{family:?} put away, turn {turn}");
            p.observe_weapon(&retired);
        }

        // Dead: the body goes, then the gun, and a new life takes the slot.
        p.observe_weapon(&locking(&idle));
        tick(&mut p, 1. / 60., &[]);
        p.observe_emitter(&[0.; emitter::STRIDE]);
        p.observe_weapon(&retired);
        assert_eq!(live(&p, TONE), 0, "{family:?} died");
        actor(&mut p, 0, emitter_kind::SOLDIER);
        p.observe_weapon(&idle);
        tick(&mut p, 1. / 60., &[]);
        assert_eq!(live(&p, TONE), 0, "{family:?} respawned");

        // Fired, with the reload (or an overheat) beginning on the very step
        // the lock ends: the new sound takes the handle the tone was on.
        for (field, sound) in [(weapon::RELOADING, 1), (weapon::OVERHEATED, 2)] {
            p.observe_weapon(&locking(&idle));
            tick(&mut p, 1. / 60., &[]);
            let before = live(&p, sound);
            let mut next = idle;
            next[field] = 1.;
            p.observe_weapon(&next);
            tick(&mut p, 1. / 60., &[]);
            assert_eq!((live(&p, TONE), live(&p, sound)), (0, before + 1), "{family:?} field {field}");
            p.observe_weapon(&idle);
            tick(&mut p, 1. / 60., &[]);
        }

        // Watching another soldier.
        p.observe_weapon(&locking(&idle));
        tick(&mut p, 1. / 60., &[]);
        actor(&mut p, 1, emitter_kind::SOLDIER);
        p.retarget_player(1);
        assert_eq!(live(&p, TONE), 0, "{family:?} spectating");
    }
}
