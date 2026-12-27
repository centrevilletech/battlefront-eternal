//! Player inputs and reinforcement counts through a two-player 2005 server.
use super::{snapshot::snapshot_world_fields, spot, Battle};
use bfe_sim::wire::{
    mission::{self, State, STATE_SCHEMA},
    revisions::{plan, Supports, Table, SUPPORTS, WRITES},
    store_world::cloak,
};

/// Negotiate all the normal ground battle records so the checks exercise
/// the same snapshot budget and delivery schedule as connected players.
fn listen_as_players(b: &mut Battle) {
    let records = plan(&Table::of(WRITES), &Supports::of(SUPPORTS)).unwrap();
    for peer in &b.peers {
        b.host.set_plan(&peer.id, Some(records.clone()));
    }
}

fn tap_primary(b: &mut Battle, who: usize, yaw: f64) {
    let press = |down: bool| {
        let mut payload = vec![if down { 2 } else { 0 }];
        for value in [f64::from(b.host.tick), yaw, 0.] {
            payload.extend_from_slice(&value.to_le_bytes());
        }
        (1, payload)
    };
    b.tick(who, vec![press(true), press(false)]);
}

/// Read the ticket counter in each player's actual match record. Checking
/// only the server's script table would miss a frozen multiplayer HUD.
fn watch_tickets(battle: &mut Battle, team: usize, ticks: usize) -> [Option<u32>; 2] {
    let mut latest = [None; 2];
    for _ in 0..ticks {
        battle.now += 1000. / 60.;
        let frame = battle.host.step(battle.now, (1_700_000_000_000.0 + battle.now) as _).unwrap().unwrap();
        assert!(frame.faults.is_empty(), "{:?}", frame.faults);
        for group in &frame.shared {
            for part in &group.parts {
                for (_, schema, payload) in snapshot_world_fields(part) {
                    if schema != STATE_SCHEMA { continue; }
                    let State::Match(state) = mission::read_state(&payload[2..]).unwrap() else { continue };
                    for (peer, seen) in battle.peers.iter().zip(&mut latest) {
                        if group.clients.contains(&peer.id) {
                            *seen = state.reinforcements[team - 1];
                        }
                    }
                }
            }
        }
    }
    latest
}

/// Players on a dedicated server. Drive the real capture callbacks so
/// the mission has to update both its bleed timer and the host's tickets.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_conquest_team_with_one_post_loses_reinforcements_without_deaths() {
    let mut battle = Battle::classic("?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=off&heroes=0", 4);
    let attacker = battle.deploy(0);
    let defender = battle.deploy(1);
    let active = battle.soldier(attacker).unwrap().team;
    let other = battle.soldier(defender).unwrap().team;
    assert_ne!(active, other);
    let home = battle.pose(defender);
    let posts = battle.host.context.owned(|w| {
        let mut posts = Vec::new();
        w.post_census(|name, team, at, enabled| {
            let name = String::from_utf16_lossy(name);
            // Local factions can have their own uncapturable spawns.
            if enabled && team == other && name != home {
                posts.push((name, at));
            }
        });
        posts
    }).unwrap();
    for (name, [x, y, z]) in posts {
        for _ in 0..120 {
            let captured = battle.host.context.owned(|w| {
                if w.probe_posts().iter().any(|p| p.name == name && p.team == active) {
                    return true;
                }
                assert!(w.probe_pose_exact(attacker, [x, y, z + 1.5], 0.));
                false
            }).unwrap();
            if captured { break; }
            battle.idle(15);
        }
        assert!(battle.host.context.owned(|w| w.probe_posts().iter().any(|p| p.name == name && p.team == active)).unwrap(), "capture {name}");
    }
    let (count, rate) = battle.host.context.owned(|w| {
        let posts = w.team_census()[other as usize].posts;
        let rate = w.mission_view().unwrap().host.post_rules.rates[other as usize];
        (posts, rate)
    }).unwrap();
    assert_eq!(count, 1, "the defender kept the home post");
    listen_as_players(&mut battle);
    let sent_before = watch_tickets(&mut battle, other as usize, 60);
    let before = battle.soldier(defender).unwrap();
    let sent_after = watch_tickets(&mut battle, other as usize, 600);
    let after = battle.soldier(defender).unwrap();
    let tickets = battle.host.context.owned(|w| w.mission_view().unwrap().host.reinforcements()[other as usize]).unwrap();
    println!("one post, bleed rate {rate}, host tickets {} -> {}, mission tickets {tickets}", before.tickets, after.tickets);
    assert_eq!(after.deaths, before.deaths);
    assert!(after.tickets < before.tickets);
    assert_eq!(after.tickets, f64::from(tickets));
    assert_eq!(sent_before, [Some(before.tickets as u32); 2]);
    assert_eq!(sent_after, [Some(after.tickets as u32); 2]);

    // A second defender takes the field. At two tickets the objective
    // must stop, leaving both soldiers alive. No command post changes
    // hands while we disconnect that player and return a reserve.
    let places = battle.places();
    let peer = (2..4).find(|&p| {
        battle.host.context.owned(|w| w.probe_team(places[p])).unwrap() == Some(other)
    }).expect("a second defender");
    battle.deploy(peer);
    assert!(battle.host.context.owned(|w| w.probe_set_tickets(defender, 3.)).unwrap());
    let team = other as usize;
    let state = |b: &Battle| b.host.context.owned(|w| {
        let counts = w.team_census()[team];
        let host = w.mission_view().unwrap().host;
        (counts.posts, counts.alive, host.post_rules.rates[team], host.reinforcements()[team])
    }).unwrap();
    assert_eq!(watch_tickets(&mut battle, team, 540), [Some(2); 2]);
    assert_eq!(state(&battle), (1, 2, 0., 2));

    battle.host.remove_player(&battle.peers[peer].id);
    let sent = watch_tickets(&mut battle, team, 420);
    println!("after disconnect (posts, living, rate, tickets) {:?}, players {sent:?}", state(&battle));
    assert_eq!(state(&battle), (1, 1, 0., 1));
    assert_eq!(sent, [Some(1); 2]);

    // Mission script awards also restore reserves. Wait one full bleed
    // period per ticket, without charging the pause retroactively.
    assert!(battle.host.context.owned(|w| w.probe_set_tickets(defender, 6.)).unwrap());
    assert_eq!(watch_tickets(&mut battle, team, 60), [Some(6); 2]);
    assert_eq!(watch_tickets(&mut battle, team, 360), [Some(4); 2]);
    assert_eq!(state(&battle), (1, 1, rate, 4));
}

/// A tap with the Spy's primary weapon should start a burst. At arm's
/// length, a level shot crosses the other player's body above his feet.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_bothan_burst_hits_a_nearby_soldier_at_chest_height() {
    let mut b = Battle::on("?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=off&heroes=0", 2);
    let (place, class) = b.deploy_beside(|name| name.starts_with("all_inf_officer")).expect("Rebel officer");
    let who = b.places().iter().position(|&p| p == place).unwrap();
    let target = b.deploy(1 - who);
    b.pose(place);
    b.host.context.owned(|w| w.probe_change(place, &class)).unwrap().expect("change into the Spy");
    b.idle(240);
    let ([x, y, z], yaw, _) = spot(&b, place, "open ground").expect("a clear shot");
    let feet = [x + 1.75 * yaw.sin(), y, z + 1.75 * yaw.cos()];
    b.host.context.owned(|w| {
        assert!(w.probe_pose_exact(place, [x, y, z], yaw));
        assert!(w.probe_pose_exact(target, feet, yaw));
    }).unwrap();
    b.idle(5);
    let before = b.soldier(target).expect("a live enemy");
    let shooter = b.soldier(place).unwrap();
    assert_ne!(before.team, shooter.team);
    tap_primary(&mut b, who, yaw);
    b.idle(5);
    assert_eq!(b.soldier(target).unwrap().health, before.health, "windup");
    b.idle(12);
    let after = b.soldier(target).expect("survived the first pulse");
    assert!(after.health < before.health, "health {} -> {}, shooter {shooter:?}, victim {after:?}", before.health, after.health);
    assert_eq!(b.body(target).burn, None, "the effect deals no extra burn damage");
    b.idle(100);
    assert!(b.soldier(place).unwrap().ammo[0].1 < 0.01, "the burst spent its clip");
}

/// A stationary Spy fades out on the other player's screen, spends energy,
/// then becomes visible again when he attacks. Read the actual shared fields.
#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn a_bothan_cloak_is_published_to_the_enemy_until_the_spy_attacks() {
    use bfe_transport::layout::SWBF2_INPUT_ACTIONS;
    let mut b = Battle::on("?map=tat2&era=gcw&mode=con&side=all&seed=3&ai=off&heroes=0", 2);
    let (place, class) = b.deploy_beside(|name| name == "all_inf_officer").expect("Rebel officer");
    let who = b.places().iter().position(|&p| p == place).unwrap();
    b.deploy(1 - who);
    b.pose(place);
    b.host.context.owned(|w| w.probe_change(place, &class)).unwrap().expect("change into the Spy");
    b.idle(240);
    let enemy = b.peers[1 - who].id.clone();
    listen_as_players(&mut b);
    let spy = b.soldier(place).unwrap();
    let initial = b.body(place).energy.unwrap().0;
    // The stock device is the second primary. Activate it with one tap.
    let next = SWBF2_INPUT_ACTIONS.iter().position(|a| *a == "nextPrimary").unwrap() as u8;
    b.tick(who, vec![(0, vec![next])]);
    b.idle(60);
    tap_primary(&mut b, who, spy.yaw);
    let observe = |b: &mut Battle, ticks: u32| {
        let mut last = None;
        for _ in 0..ticks {
            b.now += 1000. / 60.;
            let publication = b.host.step(b.now, (1_700_000_000_000.0 + b.now) as _).unwrap().unwrap();
            assert!(publication.faults.is_empty(), "{:?}", publication.faults);
            for group in publication.shared.iter().filter(|g| g.clients.contains(&enemy)) {
                for part in &group.parts {
                    for (id, schema, payload) in snapshot_world_fields(part) {
                        if schema == cloak::SCHEMA {
                            last = Some(cloak::read(id, &payload).unwrap().collect::<Vec<_>>());
                        }
                    }
                }
            }
        }
        last
    };
    // The field comes up at 0.6 per second. Give it time to reach full strength.
    let visible = observe(&mut b, 132);
    let left = b.body(place).energy.unwrap().0;
    // 40 at activation and 18 per second, including the initial delay.
    assert!((79.0..=81.0).contains(&(initial - left)), "cloak cost: {initial} -> {left}, fields {visible:?}");
    let rows = visible.expect("the enemy receives a cloak field");
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].1, rows[0].2, rows[0].3), (spy.generation as u32, 255, 3));
    // Select the other primary and fire. Switching alone should not reveal the Spy.
    b.tick(who, vec![(0, vec![next])]);
    assert!(observe(&mut b, 25).is_some_and(|rows| rows.len() == 1 && rows[0].3 == 3));
    tap_primary(&mut b, who, spy.yaw);
    let clear = observe(&mut b, 40);
    assert_eq!(clear, Some(Vec::new()), "the enemy must see the Spy again");
    assert!(b.soldier(place).unwrap().ammo[0].1 < 1., "the Spy fired the Incinerator");
}
