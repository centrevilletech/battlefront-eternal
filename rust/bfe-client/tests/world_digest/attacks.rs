//! How the bots attack command posts in prepared battles of both games: which door they come in by, when, what it
//! costs, and what comes of the groups sent round. `BFE_ATTACKS` lists battles, MAP for the 2004 game or
//! MAP:ERA:MODE for the 2005 one (default bes2,mus1:cw:con), `BFE_ATTACK_BOTS` the bots ("enhanced,medium"),
//! `BFE_ATTACK_SEEDS` the seeds (default 1,2) and `BFE_ATTACK_TICKS` the ticks (default 18000, five minutes). Run it
//! on two builds with the same settings and compare the `attack` lines:
//! `BFE_CONTENT_DIR=... BFE_SWBF2_PREPARED=... cargo test --release -p bfe-client --test world_digest attack_trace
//! -- --ignored --nocapture`.
use super::{Options, Prepared, PublicationSlot, Runtime, CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::abi::context::Context;
use bfe_sim::host::attacks::AttackTrace;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options as WorldOptions};
use std::path::Path;

fn released(root: &str, map: &str, seed: u32, (mode, difficulty): (&str, &str)) -> (Prepared, Context) {
    let args: Vec<String> = ["--local", map, root, "--side", "rep", "--seed", &seed.to_string(), "--ai", mode]
        .iter().map(|s| s.to_string()).collect();
    let mut options = Options::parse(&args, None).unwrap().unwrap();
    options.bots = Bots::read(mode, difficulty, "full");
    let prepared = Prepared::new(&options).unwrap();
    let context = prepared.engine.world_context();
    (prepared, context)
}

fn sequel(root: &str, spec: &str, seed: u32, (ai, difficulty): (&str, &str)) -> (Prepared, Context) {
    let mut parts = spec.split(':');
    let mut part = || parts.next().expect("MAP:ERA:MODE").to_string();
    let selection = MissionSelection { family: bfe_family::GameFamily::Swbf2, map: part(), era: part(), mode: part(), seed };
    let options = WorldOptions {
        family: selection.family, map: selection.map.clone(), mode: selection.mode.clone(),
        side: if selection.era == "cw" { "rep" } else { "all" }.into(), seed,
        bots: Bots::read(ai, difficulty, "full"), enhanced: ai == "enhanced", ..Default::default()
    };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), Path::new(root), &options, &selection, MissionPreferences::default())
        .unwrap_or_else(|e| panic!("admit {spec}: {e}"));
    (prepared, context)
}

#[test]
#[ignore = "requires prepared content of both games"]
fn attack_trace() {
    let read = |name: &str, or: &str| std::env::var(name).unwrap_or_else(|_| or.into());
    let bots = read("BFE_ATTACK_BOTS", "enhanced,medium");
    let bots = bots.split_once(',').expect("MODE,DIFFICULTY");
    let ticks: u32 = read("BFE_ATTACK_TICKS", "18000").parse().unwrap();
    for battle in read("BFE_ATTACKS", "bes2,mus1:cw:con").split(',') {
        for seed in read("BFE_ATTACK_SEEDS", "1,2").split(',').map(|s| s.parse().unwrap()) {
            let (prepared, context) = if battle.contains(':') {
                sequel(&std::env::var("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"), battle, seed, bots)
            } else {
                released(&std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR"), battle, seed, bots)
            };
            let mut slot = PublicationSlot::new_preallocated();
            let mut runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap();
            let mut trace = AttackTrace::default();
            let enhanced = context.owned(|w| AttackTrace::enhanced(w)).unwrap();
            assert_eq!(enhanced, bots.0 == "enhanced", "{battle}: the battle runs the bots its lines name");
            for tick in 1..=ticks {
                runtime.step_into_slot(&mut slot).unwrap();
                context.owned(|w| trace.sample(w, tick)).unwrap();
            }
            print!("{}", context.owned(|w| trace.report(w, &format!("{battle} {},{} seed {seed}", bots.0, bots.1))).unwrap());
            runtime.close();
        }
    }
}
