//! A 2005 map's creature seizes the player who comes within its reach, carries him and
//! swallows him, on the server and in what the player's own client is told.
use super::*;
use std::path::PathBuf;

#[test]
#[ignore = "requires BFE_SWBF2_PREPARED with a map whose creature seizes, named by BFE_CREATURE_ENTRY"]
fn a_creature_seizes_and_swallows_the_player_within_its_reach() {
    let data = PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
    let root = data.parent().and_then(|p| p.parent()).unwrap().to_path_buf();
    let entry = std::env::var("BFE_CREATURE_ENTRY").unwrap_or_else(|_| "swbf2/tat3:gcw:con".into());
    let mut battle = SteppedBattle::start(&root, &entry, "off");
    battle.join(&root, &entry, "off", "bait", true, true, 40., false);
    let idle = |battle: &mut SteppedBattle| {
        battle.step(|_, _| Default::default());
        let client = &mut battle.clients[0];
        let grips: Vec<[f64; 8]> = client.receiver.publications.iter()
            .filter(|f| f.row[r::KIND] == f64::from(k::SUMMARY) && f.row[r::SCHEMA] == 9.)
            .filter_map(|f| serde_json::from_slice(&f.bytes[..f.length]).ok()).collect();
        client.receiver.publications.clear();
        grips
    };
    for tick in 0.. {
        idle(&mut battle);
        if battle.clients[0].receiver.own.alive { break; }
        assert!(tick < 900, "the player must deploy");
    }
    let slot = battle.clients[0].receiver.own.id as u32;
    let creatures = battle.host.context.owned(|w| w.probe_creatures()).unwrap();
    println!("{entry}: {creatures:?}");
    assert!(!creatures.is_empty(), "{entry}: no creature seizes");
    // Its first idle must have settled before a trigger plays.
    for _ in 0..360 { idle(&mut battle); }
    let (mut held, mut told, mut dead) = (0u32, 0u32, None);
    for tick in 0..600u32 {
        let holds = battle.host.context.owned(|w| w.probe_creatures()).unwrap().iter().any(|c| c.1 == Some(slot));
        let (_, alive) = battle.host.context.owned(|w| w.probe_health(slot)).unwrap().unwrap_or((0., false));
        if held == 0 && alive && !holds {
            battle.host.context.owned(|w| w.probe_stand(slot, creatures[0].0[0], 0., 0, None)).unwrap();
        }
        held += u32::from(holds);
        told += idle(&mut battle).iter().filter(|s| s[4] as u32 == slot && s[6] >= 0.).count() as u32;
        if held > 0 && !alive { dead = Some(tick); break; }
    }
    println!("{entry}: held for {held} ticks, {told} reports of it to his client, dead at {dead:?}");
    assert!(held > 10, "seized and carried: {held}");
    assert!(told > 0, "his client is told who is held");
    assert!(dead.is_some(), "swallowed at the end of the grab");
}
