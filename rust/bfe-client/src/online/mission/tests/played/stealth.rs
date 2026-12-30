//! A stealth field switched on shows its device's fire sound and clip: at once
//! to the soldier who pressed, with the server's report to everyone else.
use super::*;
use crate::characters::{assets, Characters};
use bfe_content_native::animation2::state::Action;
use bfe_presentation::network_layout::{net_kind as k, net_record as r};

fn command(on: bool, next: bool) -> ClientCommand {
    let mut cmd = ClientCommand::default();
    if next { cmd.actions |= 1 << ClientAction::NextPrimary as u8; }
    if on {
        cmd.actions |= 1 << ClientAction::FirePrimary as u8;
        cmd.held |= 1 << ClientHeld::Primary as u8;
        cmd.primary_count = 1;
    }
    cmd
}

/// The class a client's own record or a watcher's snapshot row names.
fn class_of(receiver: &Receiver, spy: (u32, u32)) -> Option<usize> {
    if (receiver.own.id as u32, receiver.own.generation as u32) == spy { return Some(receiver.own.class); }
    receiver.active().find(|row| row[r::KIND] == f64::from(k::SOLDIER) && (row[r::ID] as u32, row[r::GENERATION] as u32) == spy)
        .map(|row| row[r::CLASS_ID] as usize)
}

#[test]
fn a_stealth_field_is_shown_once_for_each_press_that_switches_it_on() {
    let (dir, root) = stealth_content("stealth-cue");
    let entry = "swbf2/yard:cw:eli";
    let mut battle = SteppedBattle::start(&root, entry, "off");
    for (id, rough) in [("spy", true), ("watcher", true)] {
        let i = battle.join(&root, entry, "off", id, true, false, 50., rough);
        battle.clients[i].up_ms = 50.;
    }
    let (mut own, mut other, mut late) = (Vec::new(), Vec::new(), Vec::new());
    let mut lived = 0;
    for _ in 0..2400 {
        if battle.clients[0].receiver.own.alive { lived += 1; }
        // On, a press its start ignores, off, on, and away until it ends by itself.
        let cmd = command([75, 82, 150, 260].contains(&lived), [60, 330].contains(&lived));
        if lived == 77 { battle.clients[0].burst = Some((battle.now, battle.now + 60.)); }
        battle.step(|i, _| (if i == 0 { cmd.clone() } else { ClientCommand::default() }, ClientLook::default()));
        // One more joins while the field is on: he did not see the press.
        if lived == 300 && battle.clients.len() == 2 {
            battle.join(&root, entry, "off", "late", false, false, 50., false);
        }
        let spy = (battle.clients[0].receiver.own.id as u32, battle.clients[0].receiver.own.generation as u32);
        for (i, player) in battle.clients.iter_mut().enumerate() {
            player.sender.preview(&player.receiver);
            player.replay.frame(&player.receiver, &player.sender);
            let cue = class_of(&player.receiver, spy).and_then(|class| player.replay.stealth_cue(&player.receiver, spy, class));
            if let Some(device) = cue {
                assert!(device.weapon != 0 && device.channel == 0, "{device:?}");
                [&mut own, &mut other, &mut late][i].push(lived);
            }
            player.receiver.publications.clear();
        }
        if lived == 460 { break; }
    }
    assert_eq!(lived, 460);
    // His own at the press. The report of each press reaches him later and is not shown again.
    assert_eq!(own.len(), 2, "{:?}", own);
    assert!((75..=77).contains(&own[0]) && (260..=262).contains(&own[1]), "{:?}", own);
    // The watcher's after the way to the server and back out to him.
    assert_eq!(other.len(), 2, "{:?}", other);
    assert!((78..=110).contains(&other[0]) && (263..=295).contains(&other[1]), "{:?}", other);
    assert_eq!(late, Vec::<u32>::new());
    let late = &battle.clients[2].receiver;
    assert!(late.swbf2_cloak((battle.clients[0].receiver.own.id as u32, battle.clients[0].receiver.own.generation as u32)).is_none_or(|(_, _, active)| !active),
        "the field ended after it was put away");
    drop(battle);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The Bothan Spy with his own data: his own client and an enemy's each play
/// his stealth field's fire sound and his firing clip once for the press that switches it on.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED (a folder's prepared swbf2/.content)"]
fn the_spys_own_sound_and_clip_play_as_he_switches_his_field_on() {
    use crate::online::{sound::Sound, sound_data::Prepared};
    let entry = "swbf2/tat2:gcw:con";
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf();
    let query = bfe_server::config::query_for_rotation(entry, "off").unwrap();
    let mut battle = SteppedBattle::start(&root, entry, "off");
    let mut stage = Vec::new();
    for id in ["one", "two"] {
        let i = battle.join(&root, entry, "off", id, true, true, 30., false);
        battle.clients[i].up_ms = 30.;
        let content_query = bfe_family::swbf2::content_query(&query, "tat2").unwrap();
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let mut content = crate::scene::Scene::online_content_swbf2(&GameFamily::Swbf2.content_dir(&root), "tat2", &content_query, textures, None).unwrap();
        let sounds = Prepared::new(&content).unwrap();
        let fire = sounds.sound_names.iter().position(|name| name.eq_ignore_ascii_case(&format!("0x{:08x}", bfe_content::zero_hash::fnv1a("all_weap_invisibility_fire"))));
        let mut sound = Sound::new(sounds, battle.clients[i].replay.collision.clone(), 0);
        sound.output = None;
        stage.push((Characters::headless(assets::prepare(&mut content).unwrap().unwrap()).unwrap(), sound, fire));
    }
    let fire = stage[0].2.expect("the device's sound is in the battle's bank");
    let registry = battle.host.registry_message();
    let class = registry["registry"]["classes"].as_array().unwrap().iter()
        .find(|row| row[1].as_str() == Some("all_inf_officer")).unwrap()[0].as_u64().unwrap() as usize;
    // For the spy and for the other player: the frames the sound started in and the clips his body showed as it fired.
    let mut started = [Vec::new(), Vec::new()];
    let mut clips = [std::collections::BTreeSet::new(), std::collections::BTreeSet::new()];
    let mut newest = [0; 2];
    // The one of the two on the Rebels' side, once he has changed to the Spy, a unit that costs points.
    let (mut spy_at, mut lived) = (None, 0);
    for turn in 0..1500 {
        if spy_at.is_none() && turn % 60 == 59 && battle.clients.iter().all(|c| c.receiver.own.alive) {
            let ids: Vec<_> = battle.clients.iter().map(|c| c.id.clone()).collect();
            spy_at = ids.iter().position(|id| battle.host.context.owned(|w| {
                let place = w.probe_place_named(id).unwrap();
                w.probe_pose_at_post(place).is_some() && w.probe_points(place, 1000) && w.probe_change(place, "all_inf_officer").is_ok()
            }).unwrap());
        }
        let first = spy_at.unwrap_or(0);
        if spy_at.is_some() && battle.clients[first].receiver.own.class == class { lived += 1; }
        // Take the device in hand, switch it on, and off again.
        let cmd = command([150, 260].contains(&lived), lived == 60);
        battle.step(|i, _| (if i == first { cmd.clone() } else { ClientCommand::default() }, ClientLook::default()));
        let own = battle.clients[first].receiver.own;
        let spy = (own.id as u32, own.generation as u32);
        let [x, y, z] = own.position;
        if lived == 60 {
            // The other player stands beside him, in earshot.
            let other = battle.clients[1 - first].receiver.own.id as u32;
            assert!(battle.host.context.owned(|w| w.probe_stand(other, [x + 3., y, z], 0., 0, None)).unwrap());
        }
        for (i, (player, (drawn, sound, _))) in battle.clients.iter_mut().zip(&mut stage).enumerate() {
            let role = usize::from(i != first);
            player.sender.preview(&player.receiver);
            player.replay.frame(&player.receiver, &player.sender);
            if lived >= 60 {
                drawn.present_records(&player.receiver, Some(&player.replay), None, false);
                sound.advance_test_clock(800);
                let [lx, ly, lz] = player.receiver.own.position;
                let listener = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., lx, ly + 1.7, lz, 1.];
                sound.frame_for_test(&player.receiver, &listener, 1. / 60., Some(&player.replay), ([100.; 4], false, 0));
                sound.drain_test_mailbox();
                for voice in sound.test_voices(fire) {
                    if voice.serial <= newest[role] { continue; }
                    if role == 1 {
                        let [sx, _, sz] = voice.position.expect("the other player hears a source in the world");
                        assert!(voice.mode3d && (sx - x).hypot(sz - z) < 0.1, "the sound comes from the Spy");
                        assert!((sx - lx).hypot(sz - lz) > 2., "the listener is away from the Spy");
                    }
                    started[role].push(lived);
                    newest[role] = voice.serial;
                }
                if let Some((Action::Fire, clip)) = drawn.clip_shown(spy, player.receiver.clock.shown) { clips[role].insert(clip); }
            }
            player.receiver.publications.clear();
        }
        if lived == 330 { break; }
    }
    println!("sound started {started:?}, clips {clips:x?}");
    assert_eq!(lived, 330, "spy {spy_at:?}");
    assert_eq!(started.each_ref().map(Vec::len), [1, 1]);
    assert!((150..=152).contains(&started[0][0]) && (153..=190).contains(&started[1][0]), "{started:?}");
    for clips in clips { assert!(["human_tool_stand_shoot", "human_tool_stand_shoot_full"].iter().any(|name| clips.contains(&bfe_content::zero_hash::crc(name))), "{clips:x?}"); }
}
