//! Space bombs on prepared 2005 content (`#[ignore]`): every bomber's weapons (seat, fire channel,
//! round kind), then a seated pilot holding the bomb trigger: does a bomb round come out.
//!
//! `BFE_SWBF2_CONTENT_DIR=<prepared .content> cargo test --release -p bfe-client --test swbf2_space_bombs -- --ignored --nocapture`
use bfe_client::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_client::local::launch::Prepared as BattlePrepared;
use bfe_client::local::runtime::Runtime as BattleRuntime;
use bfe_client::local::thread::PublicationSlot;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::abi::context::Context;
use bfe_sim::space::flight::{SpaceFlightState, SpaceOrdnanceKind};
use bfe_sim::space::SpaceEvent;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use std::path::Path;

/// The seated pilot's fighter class, how many bomb-kind weapon shots it fired, and how many
/// bomb rounds the space observations recorded, over `ticks` of flight with the trigger `held`.
fn fly(root: &str, map: &str, era: &str, side: &str, ticks: usize) -> (String, usize, usize) {
    std::env::set_var("BFE_DEV_SWBF2_SEATED", "1");
    let selection = MissionSelection { family: bfe_content::GameFamily::Swbf2, map: map.into(), era: era.into(), mode: "ass".into(), seed: 7 };
    let mut opts = bfe_sim::world::admit::Options::default();
    opts.family = bfe_family::GameFamily::Swbf2;
    opts.map = map.into();
    opts.side = side.into();
    opts.mode = "ass".into();
    opts.seed = 7;
    let ctx = Context::new();
    let (prepared, _journal) = BattlePrepared::developer_mission_in(
        ctx.clone(),
        Path::new(root),
        &opts,
        &selection,
        MissionPreferences { direct_spawn: true, ..Default::default() },
    )
    .expect("admit space mission");
    let player = prepared.admission.handles.player;
    let mut slot = PublicationSlot::new_preallocated();
    let mut rt = BattleRuntime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).expect("runtime");
    let profiles: Vec<String> = ctx
        .owned(|w| {
            w.space()
                .map(|s| {
                    s.profiles
                        .iter()
                        .filter(|p| p.weapons.iter().any(|w| w.ordnance_kind == SpaceOrdnanceKind::BombShell))
                        .map(|p| {
                            let weapons: Vec<String> = p
                                .weapons
                                .iter()
                                .map(|w| format!("{} seat={} channel={} kind={:?} v={} g={}", w.name, w.seat, w.channel, w.ordnance_kind, w.velocity, w.gravity))
                                .collect();
                            format!("{}: {}", p.class_name, weapons.join(" | "))
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap();
    for p in &profiles {
        println!("BOMBER {map}:{era} {p}");
    }
    let (mut class, mut fired, mut rounds) = (String::new(), 0, 0);
    for tick in 1..=ticks {
        let state = ctx.owned(|w| w.space().and_then(|s| s.pilot_fighter(player)).map(|f| f.state)).unwrap();
        let next = rt.tick() + 1.0;
        let generation = slot.infantry.map_or(1.0, |s| s.generation);
        let cmd = ClientCommand { tick: next, sequence: next, generation, look_count: 1, has_aspect: true, aspect: 16.0 / 9.0, has_mouse_scale: true, mouse_scale: 1.0, ..Default::default() };
        let flight = ClientFlightCommand { scale: 1.0, curve: 1.0, ..Default::default() };
        let mut pilot = bfe_sim::space::local::PilotControls::default();
        let flying = state == Some(SpaceFlightState::Flying);
        pilot.flight.takeoff_or_land = state == Some(SpaceFlightState::Landed) && tick % 10 == 5;
        pilot.flight.throttle = if flying { 1.0 } else { 0.0 };
        pilot.flight.fire_secondary = flying;
        rt.submit(&cmd, &ClientLook::default(), &flight, rt.tick(), None, false).unwrap();
        rt.infantry_input(next, bfe_sim::units::infantry::Controls::default()).unwrap();
        rt.pilot_input(next, pilot).unwrap();
        rt.step_into_slot(&mut slot).unwrap();
        ctx.owned(|w| {
            let Some(space) = w.space() else { return };
            let Some(f) = space.pilot_fighter(player) else { return };
            let profile = &space.profiles[f.profile_index];
            class = profile.class_name.clone();
            for ev in &space.events {
                if let SpaceEvent::WeaponFired { fighter: Some(fid), weapon_index, .. } = *ev {
                    if fid == f.id && profile.weapons.get(weapon_index as usize).is_some_and(|w| w.ordnance_kind == SpaceOrdnanceKind::BombShell) {
                        fired += 1;
                    }
                }
            }
            if tick % 30 == 0 {
                let speed = f.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
                let bomb = space.ordnance.observations.iter().flat_map(|o| o.rounds.iter()).filter(|r| r.active && profile.weapons.iter().any(|w| w.ordnance_kind == SpaceOrdnanceKind::BombShell && bfe_sim::combat::combo::zero_fnv1a_lower(&w.name) == r.weapon)).max_by_key(|r| r.born);
                if let Some(r) = bomb {
                    let rel: Vec<f64> = (0..3).map(|i| r.position[i] - f.position[i]).collect();
                    let fwd = f.forward();
                    let ahead = (0..3).map(|i| rel[i] * fwd[i]).sum::<f64>();
                    println!("FLY tick={tick} craft_speed={speed:.1} max={:.1} bomb_age_ticks={} bomb_ahead_m={ahead:.1} bomb_offset={rel:.1?}", profile.max_speed, r.tick.saturating_sub(r.born));
                }
            }
            rounds = space.ordnance.observations.iter().flat_map(|o| o.rounds.iter()).filter(|r| r.active && profile.weapons.iter().any(|w| w.ordnance_kind == SpaceOrdnanceKind::BombShell && bfe_sim::combat::combo::zero_fnv1a_lower(&w.name) == r.weapon)).count().max(rounds);
        })
        .unwrap();
    }
    let _ = ctx.dispose();
    (class, fired, rounds)
}

#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn a_seated_bomber_pilot_drops_bombs() {
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    for (map, era, side, spawn) in [("spa1", "gcw", "all", "CAM_CP1Spawn"), ("spa1", "gcw", "imp", ""), ("spa3", "cw", "cis", "")] {
        if spawn.is_empty() {
            std::env::remove_var("BFE_DEV_SWBF2_SPAWN");
        } else {
            std::env::set_var("BFE_DEV_SWBF2_SPAWN", spawn);
        }
        let (class, fired, rounds) = fly(&root, map, era, side, 900);
        println!("SEATED {map}:{era}:{side} class={class} bomb_shots={fired} live_bomb_rounds_max={rounds}");
    }
}

/// A seated Y-wing pilot on Space Yavin flies level at `throttle` for six seconds, drops one
/// bomb, and the first bomb is followed for three seconds: how far it has fallen below its
/// release point and how far it has gone, each second, beside the craft's own speed.
fn bomb_path(root: &str, throttle: f64) -> Vec<String> {
    std::env::set_var("BFE_DEV_SWBF2_SEATED", "1");
    std::env::set_var("BFE_DEV_SWBF2_SPAWN", "CAM_CP1Spawn");
    let selection = MissionSelection { family: bfe_content::GameFamily::Swbf2, map: "spa1".into(), era: "gcw".into(), mode: "ass".into(), seed: 7 };
    let opts = bfe_sim::world::admit::Options {
        family: bfe_family::GameFamily::Swbf2,
        map: "spa1".into(),
        side: "all".into(),
        mode: "ass".into(),
        seed: 7,
        ..Default::default()
    };
    let ctx = Context::new();
    let (prepared, _journal) = BattlePrepared::developer_mission_in(ctx.clone(), Path::new(root), &opts, &selection, MissionPreferences { direct_spawn: true, ..Default::default() }).expect("admit space mission");
    let player = prepared.admission.handles.player;
    let mut slot = PublicationSlot::new_preallocated();
    let mut rt = BattleRuntime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).expect("runtime");
    let (mut flying_for, mut released, mut lines) = (0u32, None::<(u32, f64)>, Vec::new());
    for tick in 1..=2400u32 {
        let state = ctx.owned(|w| w.space().and_then(|s| s.pilot_fighter(player)).map(|f| f.state)).unwrap();
        let next = rt.tick() + 1.0;
        let generation = slot.infantry.map_or(1.0, |s| s.generation);
        let cmd = ClientCommand { tick: next, sequence: next, generation, look_count: 1, has_aspect: true, aspect: 16.0 / 9.0, has_mouse_scale: true, mouse_scale: 1.0, ..Default::default() };
        let flight = ClientFlightCommand { scale: 1.0, curve: 1.0, ..Default::default() };
        let mut pilot = bfe_sim::space::local::PilotControls::default();
        let flying = state == Some(SpaceFlightState::Flying);
        flying_for = if flying { flying_for + 1 } else { 0 };
        pilot.flight.takeoff_or_land = state == Some(SpaceFlightState::Landed) && tick % 10 == 5;
        pilot.flight.throttle = if flying { throttle } else { 0.0 };
        pilot.flight.fire_secondary = flying_for == 360;
        rt.submit(&cmd, &ClientLook::default(), &flight, rt.tick(), None, false).unwrap();
        rt.infantry_input(next, bfe_sim::units::infantry::Controls::default()).unwrap();
        rt.pilot_input(next, pilot).unwrap();
        rt.step_into_slot(&mut slot).unwrap();
        let done = ctx
            .owned(|w| {
                let space = w.space()?;
                let f = space.pilot_fighter(player)?;
                let profile = &space.profiles[f.profile_index];
                let is_bomb = |weapon: u32| profile.weapons.iter().any(|w| w.ordnance_kind == SpaceOrdnanceKind::BombShell && bfe_sim::combat::combo::zero_fnv1a_lower(&w.name) == weapon);
                let bomb = space.ordnance.observations.iter().flat_map(|o| o.rounds.iter()).filter(|r| is_bomb(r.weapon)).min_by_key(|r| r.born)?;
                let speed = f.velocity.iter().map(|v| v * v).sum::<f64>().sqrt();
                let (born, craft_speed) = *released.get_or_insert((bomb.born, speed));
                let age = bomb.tick.saturating_sub(born);
                if age > 0 && age % 60 == 0 && bomb.active {
                    let fallen = bomb.origin[1] - bomb.position[1];
                    let gone = ((bomb.position[0] - bomb.origin[0]).powi(2) + (bomb.position[2] - bomb.origin[2]).powi(2)).sqrt();
                    let ahead = (0..3).map(|i| (bomb.position[i] - f.position[i]) * f.forward()[i]).sum::<f64>();
                    lines.push(format!("BOMB_PATH throttle={throttle} craft_speed={craft_speed:.1} t={}s fallen={fallen:.1} gone={gone:.1} ahead_of_craft={ahead:.1} below_craft={:.1}", age / 60, f.position[1] - bomb.position[1]));
                }
                Some(age >= 180 || !bomb.active)
            })
            .unwrap()
            .unwrap_or(false);
        if done {
            break;
        }
    }
    let _ = ctx.dispose();
    lines
}

#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn a_dropped_bombs_path_over_three_seconds() {
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    for throttle in [1.0, 0.35] {
        for line in bomb_path(&root, throttle) {
            println!("{line}");
        }
    }
}

/// The bomb trail of Space Yavin played as a bomb moves (220 m/s along +z, as a dropped bomb leaves
/// a flying craft): how many particles it draws each frame and how bright the brightest is.
#[test]
#[ignore = "requires prepared 2005 content in BFE_SWBF2_CONTENT_DIR"]
fn the_bomb_trail_draws_particles() {
    use bfe_presentation::layout::{command as c, command_kind as ck, draw as d, frame as f, header as h};
    let root = std::env::var("BFE_SWBF2_CONTENT_DIR").expect("BFE_SWBF2_CONTENT_DIR");
    let selection = MissionSelection { family: bfe_content::GameFamily::Swbf2, map: "spa1".into(), era: "gcw".into(), mode: "ass".into(), seed: 7 };
    let mut opts = bfe_sim::world::admit::Options::default();
    opts.family = bfe_family::GameFamily::Swbf2;
    opts.map = "spa1".into();
    opts.side = "all".into();
    opts.mode = "ass".into();
    opts.seed = 7;
    let (_prepared, journal) = BattlePrepared::developer_mission_in(Context::new(), Path::new(&root), &opts, &selection, MissionPreferences::default()).expect("admit");
    let content = bfe_content_native::Loader::detect(Path::new(&root)).load_scripted_mission("spa1", &journal.resources.query, &journal.resources.mission_json).expect("load");
    let library = &content.effects.iter().find(|(n, _)| n == "battle").expect("battle effects").1;
    let group = library.handles.iter().find(|(n, _)| n == "com_sfx_protontorpedo").expect("trail group").1;
    let limits = bfe_presentation::Limits { effects: 8, emitters: 32, particles: 512, commands: 8, events: 4096 };
    let mut p = bfe_presentation::Presentation::new(serde_json::from_value(library.descriptor.clone()).unwrap(), limits);
    p.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
    p.input[f::PRESENT] = 1.0;
    let mut z = 0.0;
    for frame in 0..30 {
        let at = f::STRIDE;
        p.input[at..at + c::STRIDE].fill(0.0);
        p.input[at + c::SEQUENCE] = frame as f64 + 1.0;
        p.input[at + c::KIND] = if frame == 0 { ck::SPAWN } else { ck::SYNC } as f64;
        p.input[at + c::ID] = 1.0;
        p.input[at + c::GENERATION] = 1.0;
        p.input[at + c::CONTENT] = group as f64;
        p.input[at + c::QUATERNION + 3] = 1.0;
        p.input[at + c::SCALE] = 1.0;
        p.input[at + c::TINT] = 1.0;
        p.input[at + c::POSITION + 2] = z;
        p.input[at + c::VELOCITY + 2] = 220.0;
        p.input[at + c::SECONDS] = f64::NAN;
        p.input[at + c::EMITTER] = 1e18;
        p.input[f::COMMANDS] = 1.0;
        p.input[f::DT] = 1.0 / 60.0;
        p.input[f::FRAME] = frame as f64;
        p.frame();
        let rows = p.header[h::DRAWS] as usize;
        let mut bright: f64 = 0.0;
        let mut size: f64 = 0.0;
        let mut kinds = std::collections::BTreeMap::new();
        for i in 0..rows {
            let row = &p.draws[i * d::STRIDE..(i + 1) * d::STRIDE];
            bright = bright.max(row[d::COLOR + 3]);
            size = size.max(row[d::SIZE]);
            *kinds.entry(row[d::KIND] as i32).or_insert(0) += 1;
        }
        if frame % 5 == 4 {
            println!("TRAIL frame={frame} z={z:.1} draws={rows} kinds={kinds:?} max_alpha={bright:.3} max_size={size:.2} particles={}", p.header[h::PARTICLES]);
        }
        z += 220.0 / 60.0;
    }
}
