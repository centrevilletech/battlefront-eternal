//! Bot heroes that stand still, over whole headless battles with heroes on:
//! `BFE_CONTENT_DIR=... cargo test --release -p bfe-client --test world_digest
//! -- --ignored --nocapture hero_stands`. `BFE_HERO_BATTLES` lists the
//! battles: MAP:SIDE:AI:SEED in the 2004 game (AI "classic" or "enhanced"),
//! MAP:ERA:MODE:AI:SEED in the 2005 game, whose content is
//! `BFE_SWBF2_PREPARED`. `BFE_HERO_TICKS` (default 14400, four minutes) is
//! each battle's length and `BFE_HERO_JOBS` (default 4) how many run at once.
//! One STAND line per stand of ten seconds or more, one HEROES line per battle.
use super::{Prepared, PublicationSlot, Runtime, CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_client::local::options::Options;
use bfe_sim::{abi::context::Context, host::hero_stands::HeroStands};
use bfe_sim::world::admit::{mission::{MissionPreferences, MissionSelection}, Bots, Options as WorldOptions};
use std::sync::atomic::{AtomicUsize, Ordering};

fn prepare(spec: &str) -> Result<(Context, Prepared), String> {
    let parts: Vec<&str> = spec.split(':').collect();
    if let [map, side, ai, seed] = parts[..] {
        let root = std::env::var("BFE_CONTENT_DIR").map_err(|e| e.to_string())?;
        let args = ["--local", map, &root, "--side", side, "--seed", seed, "--ai", ai, "--heroes"].map(String::from);
        let mut options = Options::parse(&args, None)?.ok_or("no options")?;
        options.bots = Bots::read(ai, "medium", "full");
        let prepared = Prepared::new(&options).map_err(|e| format!("{e:?}"))?;
        return Ok((prepared.engine.world_context(), prepared));
    }
    let [map, era, mode, ai, seed] = parts[..] else { return Err("a battle has four or five parts".into()) };
    let root = std::env::var("BFE_SWBF2_PREPARED").map_err(|e| e.to_string())?;
    let selection = MissionSelection { family: bfe_family::GameFamily::Swbf2, map: map.into(), era: era.into(),
        mode: mode.into(), seed: seed.parse().map_err(|_| "seed")? };
    let options = WorldOptions { family: selection.family, map: map.into(), mode: mode.into(),
        side: if era == "cw" { "rep" } else { "all" }.into(), seed: selection.seed, heroes: true,
        enhanced: ai == "enhanced", bots: Bots::read(ai, "medium", "full"), ..Default::default() };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), std::path::Path::new(&root), &options, &selection,
        MissionPreferences::default()).map_err(|e| format!("{e:?}"))?;
    Ok((context, prepared))
}

fn battle(spec: &str, ticks: u32) -> String {
    use std::fmt::Write;
    let (context, prepared) = match prepare(spec) {
        Ok(made) => made,
        Err(e) => return format!("SKIP {spec} {}\n", e.lines().next().unwrap_or("")),
    };
    let mut slot = PublicationSlot::new_preallocated();
    let mut runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap();
    let mut stands = HeroStands::new(spec.contains(":eli:"));
    for tick in 1..=ticks {
        runtime.step_into_slot(&mut slot).unwrap();
        stands.sample(&context, tick).unwrap();
    }
    stands.finish();
    let mut out = String::new();
    for r in &stands.rows {
        let _ = writeln!(out, "STAND {spec} at {}s for {}s team {} [{:.1},{:.1},{:.1}] {:?} near4 {} near20 {} nearest {:.0} | {}",
            r.began / 60, r.seconds, r.team, r.at[0], r.at[1], r.at[2], r.hold, r.near[0], r.near[1], r.nearest, r.note);
    }
    let _ = writeln!(out, "HEROES {spec} lives {} lived {} stands {} stood {}", stands.lives, stands.lived, stands.rows.len(),
        stands.rows.iter().map(|r| r.seconds).sum::<u32>());
    runtime.close();
    out
}

#[test]
#[ignore = "requires prepared content (BFE_CONTENT_DIR or BFE_SWBF2_PREPARED) and BFE_HERO_BATTLES"]
fn hero_stands() {
    let Ok(battles) = std::env::var("BFE_HERO_BATTLES") else { return };
    let battles: Vec<&str> = battles.split(',').filter(|s| !s.is_empty()).collect();
    let number = |key: &str, or: u32| std::env::var(key).ok().and_then(|s| s.parse().ok()).unwrap_or(or);
    let (ticks, jobs) = (number("BFE_HERO_TICKS", 14_400), number("BFE_HERO_JOBS", 4));
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, || {
                while let Some(spec) = battles.get(next.fetch_add(1, Ordering::Relaxed)) {
                    print!("{}", battle(spec, ticks));
                }
            }).unwrap();
        }
    });
}
