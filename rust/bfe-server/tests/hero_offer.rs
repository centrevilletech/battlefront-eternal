//! The 2005 hero offer through the server, on prepared content: a team's hero is offered to one of its
//! humans, and a human who declines it passes it on at once, to the team's next human and then to a bot.
use bfe_family::GameFamily;
use bfe_server::world_worker::NativeWorldHost;
use bfe_test_gate::OPEN;

fn offers(host: &NativeWorldHost) -> Vec<usize> {
    host.context
        .owned(|w| {
            let mut out = Vec::new();
            w.hero_offers(&mut out);
            out.iter().map(|o| o.place).collect()
        })
        .unwrap()
}

fn decline(host: &NativeWorldHost, place: usize) -> bool {
    host.context.owned(|w| w.decline_hero_offer(place)).unwrap()
}

fn heroes(host: &NativeWorldHost) -> u32 {
    host.context.owned(|w| w.team_census().iter().map(|row| row.heroes).sum()).unwrap()
}

#[test]
#[ignore = "requires prepared Battlefront II content with a Conquest hero (BFE_SWBF2_PREPARED)"]
fn a_declined_hero_offer_passes_to_the_next_human_at_once() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED"));
    // Heroes on, unlocked after a second, never back after a fall: only a decline makes a next choice due.
    let query = "?map=kas2&era=cw&mode=con&side=rep&seed=3&ai=classic&heroes=1&heroUnlock=1&heroSeconds=1&heroReturn=0";
    let mut host = NativeWorldHost::load_for(&root, query, 1, GameFamily::Swbf2, OPEN).unwrap();
    let mut now = 1000.;
    // Four players, two on each team.
    for n in 0..4 {
        let id = format!("{n:064x}");
        host.add_seeded_player(&id, &format!("Player {n}"), false, false, false, [n as u8; 32]).unwrap();
        host.handle_start(&id, now);
    }
    let step = |host: &mut NativeWorldHost, now: &mut f64| {
        *now += 1000. / 60.;
        host.step(*now, 1_700_000_000_000 + *now as u64).unwrap();
    };

    // Each team's hero unlocks and is offered to one of its humans (a bot would be given it, not asked).
    let mut first = Vec::new();
    for _ in 0..600 {
        step(&mut host, &mut now);
        first = offers(&host);
        if first.len() == 2 {
            break;
        }
    }
    assert_eq!(first.len(), 2, "both teams offer their hero to a human: {first:?}");
    assert_eq!(heroes(&host), 0);
    // An offer nobody answers stays with its human.
    for _ in 0..60 {
        step(&mut host, &mut now);
    }
    assert_eq!(offers(&host), first);

    // The Decline: the offer ends at once, and the next tick offers the hero to the team's other human.
    let (declined, kept) = (first[0], first[1]);
    assert!(decline(&host, declined));
    assert!(!decline(&host, declined), "a declined offer is no longer open");
    assert!(!offers(&host).contains(&declined));
    step(&mut host, &mut now);
    let next = offers(&host);
    assert_eq!(next.len(), 2, "{next:?}");
    assert!(next.contains(&kept), "the other team's offer stays: {next:?}");
    let passed = next.iter().copied().find(|&p| p != kept).unwrap();
    assert_ne!(passed, declined, "the declined human is left out of the next choice");

    // That human declines too: no human of the team is left to ask, so a bot of the team is given the hero
    // and comes back as it; the declined humans are not asked again.
    assert!(decline(&host, passed));
    step(&mut host, &mut now);
    assert_eq!(offers(&host), [kept]);
    let mut fielded = None;
    for tick in 0..1200 {
        step(&mut host, &mut now);
        assert_eq!(offers(&host), [kept], "tick {tick}");
        if heroes(&host) == 1 {
            fielded = Some(tick);
            break;
        }
    }
    assert!(fielded.is_some(), "a bot of the declining team takes the field as the hero");
    println!("hero offer: {first:?} -> declined {declined}, offered {passed}, declined, a bot fielded after {fielded:?} ticks");
}
