//! The guns of a 2005 Space battle on a joined player's screen: once a gun is dead on the server, alone or with the
//! frigate that carries it, his client neither draws it nor offers it as a target, and the server's gun has no body,
//! no operator and fires nothing.
use super::*;
use bfe_sim::space::{objects::SpaceTurretPilotType, SpaceEvent};
use std::collections::{BTreeMap, BTreeSet};

fn prepared_root() -> std::path::PathBuf {
    let prepared = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    prepared.parent().and_then(std::path::Path::parent).unwrap().to_path_buf()
}

/// One gun as the server has it.
#[derive(Clone, Debug)]
struct Gun {
    name: String,
    crewed: bool,
    alive: bool,
    /// A body that stops craft and rounds, someone at the controls, a mark to lock on.
    body: bool,
    operated: bool,
    lockable: bool,
}

/// Every gun by its building number.
fn guns(battle: &SteppedBattle) -> BTreeMap<usize, Gun> {
    battle.host.context.owned(|world| {
        let space = world.space().unwrap();
        space.buildings.iter().filter_map(|b| {
            let turret = b.turret.as_ref()?;
            let now = world.space_building_snapshot(b.building_index)?;
            let look = usize::from(!now.alive);
            Some((b.building_index, Gun {
                name: b.name.to_lowercase(),
                crewed: turret.pilot_type != SpaceTurretPilotType::SelfPiloted,
                alive: now.alive,
                body: now.collidable && b.bodies[look].is_some(),
                operated: turret.remote_operator.is_some(),
                lockable: now.alive && now.team != 0 && now.lock_on_enabled,
            }))
        }).collect()
    }).unwrap()
}

/// The guns whose drawn state on `client`'s screen is not the server's.
fn wrong(client: &SteppedClient, guns: &BTreeMap<usize, Gun>) -> Vec<String> {
    let frame = client.receiver.space.as_ref().and_then(|s| s.latest()).expect("a space frame");
    let drawn: BTreeMap<usize, bool> = frame.turrets.iter().map(|t| (t.building, t.alive)).collect();
    guns.iter().filter(|(b, gun)| drawn.get(b) != Some(&gun.alive))
        .map(|(b, gun)| format!("{} alive {} drawn {:?}", gun.name, gun.alive, drawn.get(b))).collect()
}

fn kill(battle: &mut SteppedBattle, building: usize) {
    battle.host.context.owned(|world| world.space_kill_building(building, None)).unwrap();
}

/// Steps `ticks` and returns the guns that fired while dead at the start of the step.
fn run(battle: &mut SteppedBattle, ticks: u32) -> BTreeSet<String> {
    let mut fired = BTreeSet::new();
    for _ in 0..ticks {
        let before = guns(battle);
        battle.step(|_, _| Default::default());
        let shots: Vec<usize> = battle.host.context.owned(|world| {
            world.space().unwrap().events().iter().filter_map(|e| match e {
                SpaceEvent::WeaponFired { building, .. } => *building,
                _ => None,
            }).collect()
        }).unwrap();
        fired.extend(shots.iter().filter_map(|b| before.get(b)).filter(|g| !g.alive).map(|g| g.name.clone()));
    }
    fired
}

fn check(entry: &str) {
    let root = prepared_root();
    let mut battle = SteppedBattle::start(&root, entry, "classic");
    for id in ["host", "guest"] {
        battle.join(&root, entry, "classic", id, true, true, if id == "host" { 1. } else { 60. }, false);
    }
    run(&mut battle, 120);
    let start = guns(&battle);
    for client in &battle.clients {
        assert_eq!(wrong(client, &start), Vec::<String>::new(), "{entry} {}: at the start", client.id);
    }
    // A frigate is an object the mission can destroy whose guns are named after it.
    let frigates: Vec<(usize, String)> = battle.host.context.owned(|world| {
        world.space().unwrap().buildings.iter().filter(|b| b.base == "destructablebuilding" && b.radius > 20.)
            .map(|b| (b.building_index, b.name.to_lowercase())).collect()
    }).unwrap();
    for (frigate, name) in &frigates {
        let own: BTreeSet<usize> = start.iter().filter(|(_, g)| g.name.starts_with(&format!("{name}_tur"))).map(|(b, _)| *b).collect();
        kill(&mut battle, *frigate);
        let fired = run(&mut battle, 40);
        let now = guns(&battle);
        let standing = battle.host.context.owned(|world| {
            let ship = world.space_building_snapshot(*frigate).unwrap();
            let at = ship.position;
            // Guns still alive within 150 m of where the ship was, whoever they belong to.
            let near: Vec<String> = world.space().unwrap().buildings.iter().filter(|b| b.turret.is_some()
                && (0..3).map(|k| (b.position[k] - at[k]).powi(2)).sum::<f64>() < 150. * 150.)
                .filter(|b| world.space_building_snapshot(b.building_index).is_some_and(|s| s.alive)).map(|b| b.name.clone()).collect();
            (ship.alive, near)
        }).unwrap();
        println!("SHIPGUNS {entry} frigate {name} alive {} guns {} left standing {:?} fired dead {fired:?}", standing.0, own.len(), standing.1);
        for building in &own {
            let gun = &now[building];
            println!("SHIPGUNS {entry}   {gun:?}");
            assert!(!gun.alive && !gun.body && !gun.operated && !gun.lockable, "{entry}: {gun:?}");
        }
        assert!(!standing.0 && fired.is_empty(), "{entry} {name}: {fired:?}");
    }
    let drawn: Vec<_> = battle.clients.iter().map(|c| (c.id.clone(), wrong(c, &guns(&battle)))).collect();
    assert!(drawn.iter().all(|(_, guns)| guns.is_empty()), "{entry} after the frigates: {drawn:?}");
    // Every other gun, one after another: the capital ships' own and the crewed ones.
    for building in start.keys() {
        if guns(&battle)[building].alive { kill(&mut battle, *building); }
    }
    let fired = run(&mut battle, 60);
    let end = guns(&battle);
    let (dead, crewed) = (end.values().filter(|g| !g.alive).count(), end.values().filter(|g| g.crewed).count());
    println!("SHIPGUNS {entry} guns {} ({crewed} crewed) dead {dead} fired dead {fired:?} bodies {:?}", end.len(),
        end.values().filter(|g| !g.alive && g.body).map(|g| &g.name).collect::<Vec<_>>());
    assert!(fired.is_empty() && end.values().all(|g| g.alive || !g.operated && !g.lockable), "{entry}");
    assert!(dead > 0, "{entry}: no gun died");
    for client in &battle.clients {
        assert_eq!(wrong(client, &end), Vec::<String>::new(), "{entry} {}: dead guns drawn", client.id);
    }
}

/// `BFE_SHIPGUNS_MAP` runs one map alone.
#[test]
#[ignore = "requires BFE_SWBF2_PREPARED"]
fn dead_guns_leave_every_joined_screen_on_every_space_map() {
    let only = std::env::var("BFE_SHIPGUNS_MAP").ok();
    for (map, era) in [("spa1", "gcw"), ("spa3", "cw"), ("spa6", "cw"), ("spa7", "cw"), ("spa8", "gcw"), ("spa9", "gcw")] {
        if only.as_deref().is_none_or(|m| m == map) { check(&format!("swbf2/{map}:{era}:ass")); }
    }
}
