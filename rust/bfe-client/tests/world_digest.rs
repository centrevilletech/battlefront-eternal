//! A fixed-seed local battle without a window: the world steps with no player
//! input, and the test prints a running digest of every publication and the
//! tick's cost. Two builds that print the same digests computed the same
//! battle. Needs prepared game files: `BFE_CONTENT_DIR=... cargo test --release
//! -p bfe-client --test world_digest -- --ignored --nocapture`. A list of
//! MAP[:SIDE] in `BFE_DIGEST_MAPS` (default nab2,tat2,hot1:all) and the tick count in
//! `BFE_DIGEST_TICKS` (default 3600) are optional, and so is the seed in
//! `BFE_DIGEST_SEED` (default 1), and the bots in `BFE_DIGEST_BOTS`
//! ("classic,medium" by default; "enhanced,hard" and so on). With BFE_AI_TRACE set the bot census prints
//! on stderr, which makes this a whole battle with an idle player for comparing bots. `BFE_DIGEST_ORDERS`
//! ("600:follow,1800:atease"; moveout, hold, follow, atease) has that player give squad orders at those ticks.
//! `BFE_DIGEST_FALLS=1` also prints one `FALLS` line per battle: every life that went more than 40 m below where
//! it began (read every half second, nothing written), and the lowest height a soldier reached.
use bfe_client::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_client::local::{launch::Prepared, options::Options, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use std::time::Instant;

struct Allocator;
thread_local! {
    static ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;
fn counted() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}
fn allocations() -> u64 {
    ALLOCATIONS.try_with(|count| count.get()).unwrap_or(0)
}
unsafe impl std::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        counted();
        unsafe { std::alloc::GlobalAlloc::alloc(&std::alloc::System, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        counted();
        unsafe { std::alloc::GlobalAlloc::alloc_zeroed(&std::alloc::System, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        counted();
        unsafe { std::alloc::GlobalAlloc::realloc(&std::alloc::System, ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::GlobalAlloc::dealloc(&std::alloc::System, ptr, layout) }
    }
}

// FNV-1a over the publication's bytes and block words.
fn mix(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn run(root: &str, battle: &str, ticks: usize) {
    let (map, side) = battle.split_once(':').unwrap_or((battle, "rep"));
    let seed = std::env::var("BFE_DIGEST_SEED").unwrap_or_else(|_| "1".into());
    let args: Vec<String> = ["--local", map, root, "--side", side, "--seed", &seed, "--ai", "classic"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut options = Options::parse(&args, None).unwrap().unwrap();
    // BFE_DIGEST_BOTS="MODE,DIFFICULTY" (classic|enhanced, easy|medium|hard).
    if let Ok(bots) = std::env::var("BFE_DIGEST_BOTS") {
        let (mode, difficulty) = bots.split_once(',').unwrap_or((bots.as_str(), "medium"));
        options.bots = bfe_sim::world::admit::Bots::read(mode, difficulty, "full");
        let at = options.battle.iter().position(|a| a == "--ai").unwrap();
        options.battle[at + 1] = mode.into();
    }
    let prepared = Prepared::new(&options).unwrap();
    let falls = std::env::var_os("BFE_DIGEST_FALLS").map(|_| prepared.engine.world_context());
    // Per life (body slot and generation): where it began, its lowest point.
    let mut lives: std::collections::HashMap<(u32, u32), ([f64; 3], [f64; 3])> = std::collections::HashMap::new();
    let mut runtime =
        Runtime::new(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS).unwrap();
    let mut slot = PublicationSlot::new_preallocated();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut times = Vec::with_capacity(ticks);
    let mut steady_allocations = 0;
    let orders: Vec<(usize, u32)> = std::env::var("BFE_DIGEST_ORDERS").unwrap_or_default().split(',').filter_map(|order| {
        let (at, kind) = order.split_once(':')?;
        let bit = ["moveout", "hold", "follow", "atease"].iter().position(|k| *k == kind)? as u32 + 11;
        Some((at.parse().ok()?, bit))
    }).collect();
    for tick in 1..=ticks {
        for &(_, bit) in orders.iter().filter(|(at, _)| *at == tick) {
            let command = ClientCommand { generation: runtime.receiver().own.generation, sequence: tick as f64, actions: 1 << bit, ..Default::default() };
            runtime.submit(&command, &ClientLook::default(), &ClientFlightCommand::default(), runtime.tick(), None, false).unwrap();
        }
        let before = allocations();
        let start = Instant::now();
        runtime.step_into_slot(&mut slot).unwrap();
        times.push(start.elapsed().as_secs_f64() * 1000.);
        if tick > 60 {
            steady_allocations += allocations() - before;
        }
        hash = mix(hash, &slot.bytes);
        for word in &slot.block.words {
            hash = mix(hash, &word.to_bits().to_le_bytes());
        }
        if tick % 600 == 0 {
            println!("digest {map} tick {tick} {hash:016x}");
        }
        if let Some(context) = falls.as_ref().filter(|_| tick % 30 == 0) {
            for (slot, life, _, at) in context.owned(|w| w.soldier_spots()).unwrap() {
                let row = lives.entry((slot, life as u32)).or_insert((at, at));
                if at[1] < row.1[1] { row.1 = at; }
            }
        }
    }
    if falls.is_some() {
        let fell: Vec<String> = lives.values().filter(|(from, low)| from[1] - low[1] > 40.0)
            .map(|(from, low)| format!("[{:.0},{:.0},{:.0}]->[{:.0},{:.0},{:.0}]", from[0], from[1], from[2], low[0], low[1], low[2])).collect();
        let lowest = lives.values().map(|(_, low)| low[1]).fold(f64::INFINITY, f64::min);
        println!("FALLS {map} lives {} falls {} lowest {lowest:.1} {}", lives.len(), fell.len(), fell.join(" "));
    }
    let mean = times.iter().sum::<f64>() / times.len() as f64;
    let mut worst: Vec<usize> = (0..times.len()).collect();
    worst.sort_by(|a, b| times[*b].total_cmp(&times[*a]));
    for &at in worst.iter().take(5) {
        println!("worst {map} tick {} {:.3} ms", at + 1, times[at]);
    }
    times.sort_by(f64::total_cmp);
    let p95 = times[(times.len() - 1) * 95 / 100];
    let max = times[times.len() - 1];
    println!(
        "cost {map} ticks {ticks} mean {mean:.3} p95 {p95:.3} max {max:.3} ms; allocations per tick {:.1}",
        steady_allocations as f64 / (ticks - 60) as f64
    );
    let battle_faults = runtime.battle_faults().expect("the world's battle fault counter");
    let (pub_faults, pub_reason) = runtime.publication_faults();
    let pub_reason = pub_reason.map(str::to_owned);
    runtime.close();
    assert_eq!(battle_faults, 0, "{map} recorded {battle_faults} battle faults");
    assert_eq!(pub_faults, 0, "{map} recorded {pub_faults} publication faults: {:?}", pub_reason);
}

#[test]
#[ignore]
fn world_digest() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    let maps = std::env::var("BFE_DIGEST_MAPS").unwrap_or_else(|_| "nab2,tat2,hot1:all".into());
    let ticks = std::env::var("BFE_DIGEST_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(3600);
    for map in maps.split(',') {
        run(&root, map, ticks);
    }
}

#[path = "world_digest/fight.rs"]
mod fight;

#[path = "world_digest/attacks.rs"]
mod attacks;

#[path = "world_digest/roster.rs"]
mod roster;

#[path = "world_digest/swbf2.rs"]
mod swbf2;
