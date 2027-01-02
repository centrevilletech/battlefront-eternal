//! Headless tick cost of one prepared battle, run the way Instant Action runs
//! it (admission, then `Runtime::step_into_slot` per tick: the simulation tick
//! and its publication together, as the world thread times them). Prints the
//! per-tick cost distribution after a warm-up, so two unit counts or two builds
//! can be compared on one machine.
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content, `BFE_SWBF1_PREPARED`
//! the prepared 2004 content; `BFE_TICKCOST` is `family:map:era:mode`
//! (`swbf2:kas2:cw:con`, `swbf1:nab2:cw:con`); `BFE_TICKCOST_BOTS` the bots per
//! team (default the mission's own), `BFE_TICKCOST_TICKS` the ticks to run
//! (default 3600), `BFE_TICKCOST_WARM` the warm-up ticks left out of the
//! distribution (default 600), `BFE_TICKCOST_SEED` the seed (default 1).

use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{
    abi::context::Context,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};

fn env<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|value| value.parse().ok())
}

#[test]
#[ignore = "requires prepared content and BFE_TICKCOST=family:map:era:mode"]
fn tick_cost_of_one_battle() {
    let spec = std::env::var("BFE_TICKCOST").expect("BFE_TICKCOST=family:map:era:mode");
    let mut parts = spec.split(':');
    let (family, map, era, mode) = (
        parts.next().expect("family"),
        parts.next().expect("map"),
        parts.next().expect("era"),
        parts.next().expect("mode"),
    );
    let (family2, root) = match family {
        "swbf2" => (bfe_content::GameFamily::Swbf2, std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED")),
        "swbf1" => (bfe_content::GameFamily::Swbf1, std::env::var_os("BFE_SWBF1_PREPARED").expect("BFE_SWBF1_PREPARED")),
        other => panic!("family is swbf1 or swbf2, not {other}"),
    };
    let root = std::path::PathBuf::from(root);
    let seed: u32 = env("BFE_TICKCOST_SEED").unwrap_or(1);
    let ticks: u32 = env("BFE_TICKCOST_TICKS").unwrap_or(3600);
    let warm: u32 = env("BFE_TICKCOST_WARM").unwrap_or(600);
    let mut options = Options {
        family: family2,
        map: map.into(),
        mode: mode.into(),
        side: if era == "cw" { "rep" } else { "all" }.into(),
        seed,
        ..Default::default()
    };
    options.bots = Bots::read("classic", "medium", "full");
    let selection = MissionSelection { family: family2, map: options.map.clone(), era: era.into(), mode: options.mode.clone(), seed };
    let preferences = MissionPreferences { bots_per_team: env("BFE_TICKCOST_BOTS"), direct_spawn: map.starts_with("spa"), ..Default::default() };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), &root, &options, &selection, preferences).expect("admit");
    let mut slot = PublicationSlot::new_preallocated();
    let mut runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).expect("runtime");
    let mut ms: Vec<f64> = Vec::with_capacity(ticks as usize);
    let mut alive_peak = [0u32; 2];
    for tick in 1..=ticks {
        let started = std::time::Instant::now();
        runtime.step_into_slot(&mut slot).unwrap_or_else(|e| panic!("tick {tick}: {e}"));
        let took = started.elapsed().as_secs_f64() * 1000.;
        if tick > warm {
            ms.push(took);
        }
        if tick % 300 == 0 {
            let alive = context.owned(|world| {
                let mut counts = [0u32; 2];
                for (_, _, team, _) in world.soldier_spots() {
                    if team == 1. || team == 2. { counts[(team - 1.) as usize] += 1; }
                }
                counts
            }).unwrap();
            for (peak, now) in alive_peak.iter_mut().zip(alive) { *peak = (*peak).max(now); }
            println!("TICKCOST-PROGRESS tick {tick} alive {alive:?} last {took:.2} ms");
        }
    }
    runtime.close();
    ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |q: f64| ms[(((ms.len() - 1) as f64 * q).round() as usize).min(ms.len() - 1)];
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    let over = ms.iter().filter(|v| **v > 1000. / 60.).count();
    println!(
        "TICKCOST {spec} bots {:?} ticks {} warm {warm} alive-peak {alive_peak:?} mean {mean:.3} p50 {:.3} p95 {:.3} p99 {:.3} max {:.3} ms over16.7 {over}/{}",
        env::<u32>("BFE_TICKCOST_BOTS"), ms.len(), at(0.5), at(0.95), at(0.99), ms[ms.len() - 1], ms.len()
    );
}
