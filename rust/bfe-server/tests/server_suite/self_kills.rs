//! Bot battles of the 2005 game with no players (Coruscant and Geonosis, Clone Wars, Classic, three seeds): how
//! many soldiers each battle kills themselves, the last thing that hurt them being their own grenade, rocket or
//! mine. One `SELFKILLS` line per battle. `#[ignore]`: it needs prepared 2005 content (`BFE_SWBF2_PREPARED`);
//! `BFE_SELF_KILL_MINUTES` sets each battle's length (8 by default).
use bfe_family::GameFamily;
use bfe_server::world_worker::NativeWorldHost;
use bfe_test_gate::OPEN;

#[test]
#[ignore = "requires prepared Battlefront II content (BFE_SWBF2_PREPARED)"]
fn self_kills_per_battle() {
    let root = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED"));
    let minutes: u32 = std::env::var("BFE_SELF_KILL_MINUTES").ok().and_then(|m| m.parse().ok()).unwrap_or(8);
    for map in ["cor1", "geo1"] {
        for seed in [1, 2, 3] {
            let query = format!("?map={map}&era=cw&mode=con&side=rep&seed={seed}&ai=classic");
            let mut host = NativeWorldHost::load_for(&root, &query, 1, GameFamily::Swbf2, OPEN).unwrap_or_else(|why| panic!("{query}: {why}"));
            let mut now = 1000.0;
            let mut seen: Vec<(u32, f64)> = Vec::new();
            let (mut deaths, mut own) = (0u32, 0u32);
            for _ in 0..minutes * 3600 {
                now += 1000.0 / 60.0;
                host.step(now, (1_700_000_000_000.0 + now) as _).unwrap();
                for (slot, life, _, by_self) in host.context.owned(|w| w.probe_dead()).unwrap() {
                    if !seen.contains(&(slot, life)) {
                        seen.push((slot, life));
                        deaths += 1;
                        own += u32::from(by_self);
                    }
                }
            }
            println!("SELFKILLS {map} seed={seed} minutes={minutes} deaths={deaths} self={own}");
        }
    }
}
