//! A scripted player in a headless 2005 battle, through the seat code every player shares: he spawns at the post of
//! his team nearest a hull of a class, walks to the hull and presses use, goes through the hull's seats with the
//! next-seat key, aims and fires each seat's guns on both triggers, drives from seat 0 (a craft that flies
//! takes off first) and gets out. One `PLAYER {json}` line says what happened.
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content (`<content>/swbf2/.content`); `BFE_PLAYER_CASE` is
//! `map:era:mode|team|soldier class|vehicle class`; `BFE_PLAYER_BOTS` (default 0) the bots per team and
//! `BFE_MISSION_SEED` the seed.

use bfe_client::generated_input::{ClientAction, ClientCommand, ClientFlightAction, ClientFlightCommand, ClientHeld, ClientLook};
use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_client::online::receiver::Receiver;
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_presentation::{
    cameras::{math::V8, Cast, Phase as Camera},
    layout::{camera_frame as f, camera_output as o},
    network::mounts::Phase as Mounts,
    network_layout::{net_kind as k, net_mount_frame as mf, net_mount_input as mi, net_mount_output as mo, net_record as r},
};
use bfe_sim::{
    abi::context::Context,
    units::infantry::Controls,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};
use std::collections::BTreeMap;

const FORWARD: u32 = 1 << ClientHeld::Forward as u32;
const RIGHT: u32 = 1 << ClientHeld::Right as u32;
const LEFT: u32 = 1 << ClientHeld::Left as u32;
const JUMP: u32 = 1 << ClientHeld::Space as u32;
const FIRE: u32 = 1 << ClientHeld::Primary as u32;
const FIRE_SECOND: u32 = 1 << ClientHeld::Secondary as u32;
const USE: u32 = 1 << ClientAction::Use as u32;
const NEXT_SEAT: u32 = 1 << ClientAction::NextPrimary as u32;
const SPRINT: u32 = 1 << ClientHeld::Sprint as u32;

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars().take(600) {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// What the script reads of the player's own soldier.
#[derive(Clone, Copy)]
struct Body {
    position: [f64; 3],
    aim_yaw: f64,
    alive: bool,
    seat: Option<(u32, u32)>,
}

fn turn(error: f64) -> f64 {
    let mut e = error;
    while e > std::f64::consts::PI { e -= std::f64::consts::TAU; }
    while e < -std::f64::consts::PI { e += std::f64::consts::TAU; }
    e
}

type Counts = BTreeMap<(usize, usize), (u32, f64, f64)>;

#[derive(Clone, Copy, PartialEq)]
enum Script { Survey, CameraCycle, SustainedTurns, DeployAtWalker(usize) }

const ATTE: &str = "geo1:cw:xl|1|rep_inf_ep2_sniper|rep_walk_atte";

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED) and a case (BFE_PLAYER_CASE)"]
fn a_scripted_player_boards_drives_fires_and_leaves() {
    let (Some(root), Ok(case)) = (std::env::var_os("BFE_SWBF2_PREPARED"), std::env::var("BFE_PLAYER_CASE")) else { return };
    play(root, case, Script::Survey);
}

#[test]
#[ignore = "requires prepared 2005 content with ground vehicles (BFE_SWBF2_PREPARED)"]
fn atte_driver_can_reverse_steering_across_a_camera_cycle() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    play(root, ATTE.into(), Script::CameraCycle);
}

#[test]
#[ignore = "requires prepared 2005 Hoth content (BFE_SWBF2_PREPARED)"]
fn sustained_walker_steering_on_a_tauntaun() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    play(root, "hot1:gcw:xl|2|all_inf_rifleman_snow|all_walk_tauntaun".into(), Script::SustainedTurns);
}

#[test]
#[ignore = "requires prepared 2005 Geonosis content (BFE_SWBF2_PREPARED)"]
fn sustained_walker_steering_in_an_atte() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    play(root, ATTE.into(), Script::SustainedTurns);
}

#[test]
#[ignore = "requires prepared 2005 Hoth content (BFE_SWBF2_PREPARED)"]
fn deploy_at_command_walkers_on_hot1() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    for mode in ["con", "xl"] {
        for which in 0..2 {
            play(root.clone(), format!("hot1:gcw:{mode}|1|imp_inf_rifleman_snow|imp_walk_atat"), Script::DeployAtWalker(which));
        }
    }
}

#[test]
#[ignore = "requires prepared 2005 Geonosis content (BFE_SWBF2_PREPARED)"]
fn deploy_at_command_walkers_on_geo1() {
    let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
    for mode in ["con", "xl"] {
        play(root.clone(), format!("geo1:cw:{mode}|1|rep_inf_ep2_sniper|rep_walk_atte"), Script::DeployAtWalker(0));
    }
}

// The shared mount history feeds the walker camera when there is no private prediction.
// Use an unobstructed, level chase camera so only the decoded aim can turn the view.
struct Clear;
impl Cast for Clear {
    fn cast(&mut self, _: three::Vector3, _: three::Vector3, _: f64, _: bool) -> Option<f64> { None }
}

struct WalkerView {
    mounts: Mounts,
    camera: Camera,
}

impl WalkerView {
    fn new(receiver: &Receiver) -> Self {
        let (id, generation, seat) = receiver.own.mount.unwrap();
        assert_eq!(seat, 0);
        let mut mounts = Mounts::new();
        mounts.frame[mf::COUNT] = 1.;
        mounts.input[mi::ID] = id.into();
        mounts.input[mi::GENERATION] = generation.into();
        mounts.input[mi::ALIVE] = 1.;
        mounts.input[mi::SEAT_COUNT] = 1.;
        let mut camera = Camera::new(Default::default());
        let x = &mut camera.input;
        x[f::VERSION] = bfe_presentation::layout::VERSION as f64;
        x[f::DT] = 1. / 60.;
        x[f::CAMERA_ASPECT] = 16. / 9.;
        x[f::CAMERA_NEAR] = 0.1;
        x[f::CAMERA_FAR] = 2000.;
        x[f::VEHICLE_ID] = id.into();
        x[f::VEHICLE_ACTIVE] = 1.;
        x[f::VEHICLE_WALKING] = 1.;
        x[f::VEHICLE_HUMAN] = 1.;
        x[f::SEAT_THIRD] = 75_f64.to_radians();
        x[f::SEAT_OFFSET..f::SEAT_OFFSET + 3].copy_from_slice(&[0., 2., 6.]);
        x[f::SEAT_RATES..f::SEAT_RATES + 6].fill(30.);
        Self { mounts, camera }
    }

    fn sample(&mut self, receiver: &mut Receiver) -> [f64; 2] {
        let own = receiver.own;
        let m = &mut self.mounts;
        assert_eq!(own.mount, Some((m.input[mi::ID] as u32, m.input[mi::GENERATION] as u32, 0)));
        for row in receiver.publications.iter().map(|field| &field.row).filter(|row|
            row[r::KIND] == k::MOUNT as f64 && row[r::ID] == own.vehicle && row[r::GENERATION] == own.vehicle_generation)
        {
            if row[r::TICK] == own.tick {
                let yaw = row[r::SEAT_ANGLES];
                assert!(turn(yaw - own.yaw).abs() <= 0.00005, "tick {}: mount {yaw}, driver {}", own.tick, own.yaw);
            }
            m.ingest(row);
        }
        receiver.publications.clear();
        m.present(own.tick);
        assert_eq!(m.output[mo::SEAT_COUNT], 1., "no driver sample at {}", own.tick);
        let x = &mut self.camera.input;
        x[f::SEAT_YAW] = m.output[mo::SEAT_ANGLES];
        x[f::SEAT_PITCH] = m.output[mo::SEAT_ANGLES + 1];
        x[f::SEAT_POSITION..f::SEAT_POSITION + 3].copy_from_slice(&own.position);
        self.camera.frame::<V8, _>(&mut Clear);
        let out = &self.camera.output;
        self.camera.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&out[o::POSITION..o::POSITION + 3]);
        // The camera looks down its negative Z axis. Compare the drawn direction
        // with the full precision pilot correction to within one signed angle code.
        let [dx, dy, dz] = std::array::from_fn(|i| -out[o::MATRIX + 8 + i]);
        let (yaw, pitch) = (dx.atan2(dz), dy.atan2(dx.hypot(dz)));
        assert!(turn(yaw - own.yaw).abs() < 0.0001 && (pitch - own.pitch).abs() < 0.0001,
            "tick {}: camera [{yaw}, {pitch}], driver [{}, {}]", own.tick, own.yaw, own.pitch);
        [yaw, pitch]
    }
}

fn play(root: std::ffi::OsString, case: String, script: Script) {
    let parts: Vec<&str> = case.split('|').collect();
    let [mission, team, soldier, class] = parts[..] else { panic!("case is mission|team|soldier|class") };
    let team: u8 = team.parse().unwrap();
    let mut m = mission.split(':');
    let (map, era, mode) = (m.next().unwrap(), m.next().unwrap(), m.next().unwrap());
    let seed: u32 = std::env::var("BFE_MISSION_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let bots: u32 = std::env::var("BFE_PLAYER_BOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let (seed, bots) = if script == Script::Survey { (seed, bots) } else { (1, 0) };
    let options = Options {
        family: bfe_content::GameFamily::Swbf2, map: map.into(), mode: mode.into(),
        side: std::env::var("BFE_PLAYER_SIDE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| soldier.split('_').next().unwrap_or("all").into()), unit: None, seed,
        bots: Bots::read("classic", "medium", "full"), ..Default::default()
    };
    let selection = MissionSelection { family: options.family, map: map.into(), era: era.into(), mode: mode.into(), seed };
    let preferences = MissionPreferences { bots_per_team: Some(bots), ..Default::default() };
    let context = Context::new();
    let (mut prepared, _) = Prepared::developer_mission_in(context.clone(), std::path::Path::new(&root), &options, &selection, preferences)
        .unwrap_or_else(|e| panic!("admission: {e}"));
    // Leave the player on the deployment screen while the pads activate. A
    // developer battle otherwise requests a default post on its first input.
    prepared.engine.use_mission_spawn_screen();
    let mut slot = PublicationSlot::new_preallocated();
    // BFE_PLAYER_RECEIVER: run as the window does, through the display receiver, which says by itself whether the player
    // is in flight controls (the seat he sits in) and what context his keys are in.
    let through_receiver = script != Script::Survey || std::env::var_os("BFE_PLAYER_RECEIVER").is_some();
    let mut runtime = if through_receiver {
        Runtime::new(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS).unwrap()
    } else {
        Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap()
    };

    let class_units: Vec<u16> = class.encode_utf16().collect();
    let mut log: Vec<String> = Vec::new();
    // A pilot of a craft in flight sends flight controls: `flying` says so, `takeoff` is pressed once.
    let (mut flying, mut takeoff) = (false, false);
    let mut first_person = None;
    // One tick: the held keys, the action presses and the mouse counts.
    macro_rules! tick {
        ($held:expr, $actions:expr, $look:expr) => {{
            let next = runtime.tick() + 1.;
            let look: [f64; 2] = $look;
            let command = ClientCommand { tick: next, sequence: next, generation: if through_receiver { runtime.receiver().own.generation } else { slot.infantry.map_or(0., |s| s.generation) },
                held: $held, actions: $actions, look_count: 1, has_aspect: true, aspect: 16. / 9., has_mouse_scale: true,
                mouse_scale: 1., first_person, ..Default::default() };
            let flight = ClientFlightCommand { scale: 1., curve: 1.,
                actions: u32::from(takeoff) << ClientFlightAction::Takeoff as u32, ..Default::default() };
            takeoff = false;
            if through_receiver {
                runtime.infantry_input(next, Controls::default()).unwrap();
                runtime.step(&command, &ClientLook { x: look[0], y: look[1] }, &flight).unwrap();
            } else {
                runtime.submit(&command, &ClientLook { x: look[0], y: look[1] }, &flight, runtime.tick(), None, flying).unwrap();
                runtime.infantry_input(next, Controls::default()).unwrap();
                runtime.step_into_slot(&mut slot).unwrap();
            }
        }};
    }
    if let Script::DeployAtWalker(which) = script {
        // Select by the pad identity the spawn screen receives. Store order can differ.
        for _ in 0..3 { tick!(0, 0, [0., 0.]); }
        let mut hulls = context.owned(|w| {
            let mut result = Vec::new();
            w.vehicle_positions(|_, name, alive, at, _| {
                if alive && name == &class_units[..] { result.push(at); }
            });
            result
        }).unwrap();
        assert_eq!(hulls.len(), if map == "hot1" { 2 } else { 1 }, "{case}");
        hulls.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[2].total_cmp(&b[2])));
        let at = hulls[which];
        let distance = |x: f64, z: f64| (x - at[0]).hypot(z - at[2]);
        let row = runtime.receiver().active().find(|row| {
            row[r::KIND] == k::VEHICLE as f64 && row[r::TEAM] == f64::from(team)
                && row[r::HEALTH] > 0. && row[r::STATE] != 6.
                && distance(row[r::POSITION], row[r::POSITION + 2]) < 0.5
        }).unwrap_or_else(|| panic!("missing {class} at {at:?} in {case}"));
        let post = format!("transport-{}", row[r::SLOT] as usize);
        assert!(context.owned(|w| w.human_body().is_none_or(|h| !h.alive)).unwrap());
        runtime.spawn_human(team, soldier, &post).unwrap();
        for _ in 0..1200 {
            tick!(0, 0, [0., 0.]);
            let Some(h) = context.owned(|w| w.human_body()).unwrap().filter(|h| h.alive) else { continue };
            let gap = distance(h.position[0], h.position[2]);
            println!("{case} {post} at {at:?}, soldier {h:?}, distance {gap:.2} m");
            assert_eq!(h.team, u32::from(team));
            assert!(h.seat.is_none());
            // The six offsets are 7 to 9 metres from the hull. A fallback to a
            // fixed command post or to the other walker must fail this check.
            assert!((6.0..=10.0).contains(&gap), "{post} deployed {gap} m from the selected {class}");
            assert_eq!(runtime.battle_faults().unwrap(), 0);
            assert_eq!(runtime.publication_faults().0, 0);
            runtime.close();
            return;
        }
        panic!("no living soldier after requesting {post} in {case}");
    }
    let nearest = || -> Option<(Body, Option<(u32, [f64; 3], f64)>)> {
        context.owned(|w| {
            let human = w.human_body().map(|h| Body { position: h.position, aim_yaw: h.aim_yaw, alive: h.alive, seat: h.seat })?;
            let mut best: Option<(u32, [f64; 3], f64)> = None;
            w.vehicle_positions(|hull, name, alive, at, _| {
                if !alive || name != &class_units[..] { return; }
                let d = ((at[0] - human.position[0]).powi(2) + (at[2] - human.position[2]).powi(2)).sqrt();
                if best.is_none_or(|b| d < b.2) { best = Some((hull, at, d)); }
            });
            Some((human, best))
        }).ok().flatten()
    };
    // Every hull of the battle, for the failure line: class, alive, where.
    let hulls = || -> String {
        context.owned(|w| {
            let mut out = Vec::new();
            w.vehicle_positions(|h, name, alive, at, _| out.push(format!("{h}:{}:{}:[{:.0},{:.0},{:.0}]", String::from_utf16_lossy(name), u8::from(alive), at[0], at[1], at[2])));
            out.join(" ")
        }).unwrap_or_default()
    };
    let fail = |stage: &str, log: &[String], extra: &str| {
        assert!(script == Script::Survey, "{class} setup failed at {stage}: {log:?} {extra} hulls: {}", hulls());
        println!("PLAYER {{\"case\":{},\"stage\":{},{extra}\"hulls\":{},\"log\":{}}}", quoted(&case), quoted(stage), quoted(&hulls()), quoted(&log.join("; ")));
    };

    // 0. the pads put their hulls out on tick one (a pad whose post has no owner waits for one); the post is the
    // team's own nearest a hull of the class.
    let mut found = None;
    for _ in 0..7200 {
        tick!(0, 0, [0.0, 0.0]);
        found = context.owned(|w| {
            let mut posts: Vec<(String, f64, [f64; 3], bool)> = Vec::new();
            w.post_census(|name, owner, at, active| posts.push((String::from_utf16_lossy(name), owner, at, active)));
            let mut hulls: Vec<[f64; 3]> = Vec::new();
            w.vehicle_positions(|_, name, alive, at, _| if alive && name == &class_units[..] { hulls.push(at); });
            posts.into_iter().filter(|p| p.1 == f64::from(team) && p.3)
                .filter_map(|p| hulls.iter().map(|h| ((h[0] - p.2[0]).hypot(h[2] - p.2[2]), p.0.clone())).min_by(|a, b| a.0.total_cmp(&b.0)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
        }).unwrap();
        if found.is_some() { break; }
    }
    let Some((post_distance, post)) = found else { return fail("post", &log, "") };
    log.push(format!("post {post} {post_distance:.0} m from a hull"));
    runtime.spawn_human(team, soldier, &post).unwrap();

    // 1. spawn
    let mut spawned = false;
    for _ in 0..3000 {
        tick!(0, 0, [0.0, 0.0]);
        if context.owned(|w| w.human_body().is_some_and(|h| h.alive)).unwrap_or(false) { spawned = true; break; }
    }
    log.push(format!("spawned {spawned} at tick {}", runtime.tick()));
    if !spawned { return fail("spawn", &log, ""); }

    // 2. face the hull and walk to it; the look gain is learnt from the opening turns.
    let (mut gain, mut last_yaw, mut last_x) = (0.0_f64, f64::NAN, 0.0_f64);
    let mut boarded = None;
    let mut start_distance = None;
    let (mut best_distance, mut detour, mut side) = (f64::INFINITY, 0u32, 1.0_f64);
    for step in 0..6000 {
        let Some((human, hull)) = nearest() else { return fail("lost", &log, "") };
        if let Some(seat) = human.seat { boarded = Some(seat); log.push(format!("seated after {step} steps")); break; }
        if !human.alive { log.push("the player died".into()); break; }
        let Some((_, at, distance)) = hull else { log.push("no hull of the class alive".into()); break };
        start_distance.get_or_insert(distance);
        // A wall in the way: when the distance has not closed by a metre in two seconds, sidestep for a second and jump.
        if step % 120 == 0 {
            if best_distance - distance < 1.0 { detour = 60; side = -side; }
            best_distance = best_distance.min(distance);
        }
        let error = turn((at[0] - human.position[0]).atan2(at[2] - human.position[2]) - human.aim_yaw);
        if last_yaw.is_finite() && last_x != 0.0 {
            let moved = turn(human.aim_yaw - last_yaw);
            if moved.abs() > 1e-6 { gain = moved / last_x; }
        }
        let x = if gain == 0.0 { 40.0 } else if error.abs() < 0.02 { 0.0 } else { (error / gain).clamp(-400.0, 400.0) };
        last_yaw = human.aim_yaw;
        last_x = x;
        let mut held = if error.abs() < 0.3 && distance > 2.0 { FORWARD } else { 0 };
        if detour > 0 {
            detour -= 1;
            held |= if side > 0.0 { RIGHT } else { LEFT };
            if detour % 20 == 0 { held |= JUMP; }
        }
        let pressed = if error.abs() < 0.3 && distance < 9.0 && step % 8 == 0 { USE } else { 0 };
        tick!(held, pressed, [x, 0.0]);
    }
    let Some((hull_slot, first_seat)) = boarded else {
        let (human, hull) = nearest().map_or((None, None), |(h, t)| (Some(h), t));
        let extra = format!("\"startDistance\":{:.1},\"endDistance\":{:.1},\"lookGain\":{gain:.5},\"human\":{},",
            start_distance.unwrap_or(-1.0), hull.map_or(-1.0, |h| h.2),
            human.map_or("null".into(), |h| format!("[{:.1},{:.1},{:.1}]", h.position[0], h.position[1], h.position[2])));
        return fail("board", &log, &extra);
    };
    // The hull he took is of the class he went for.
    let boarded_class = context.owned(|w| {
        let mut name = String::new();
        w.vehicle_positions(|h, n, _, _, _| if h == hull_slot { name = String::from_utf16_lossy(n); });
        name
    }).unwrap();
    if boarded_class != class {
        log.push(format!("took a {boarded_class} instead"));
        return fail("wrong-hull", &log, "");
    }

    // BFE_PLAYER_LEAVE_FIRST: get out again where he got in, three tries a second and a half apart.
    if through_receiver {
        let r = runtime.receiver();
        println!("RECEIVER after boarding: mount {:?} kind {} uses_flight_controls {} in_aircraft {}", r.own.mount, r.own.mount_kind, r.uses_flight_controls(), r.in_aircraft());
    }
    if script == Script::SustainedTurns {
        assert_eq!(first_seat, 0);
        let mut view = WalkerView::new(runtime.receiver());
        let start = runtime.receiver().own.position;
        let heading = || context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().unwrap().0;
        // Walk first, then keep walking while turning more than a full circle
        // in each direction. No seat or perspective change resets the camera.
        for _ in 0..150 { tick!(FORWARD, 0, [0., 0.]); }
        let at = runtime.receiver().own.position;
        assert!((at[0] - start[0]).hypot(at[2] - start[2]) > 0.5, "{class} did not move");
        let mut previous = view.sample(runtime.receiver_mut());
        for dx in [72.0_f64, -72.0] {
            let before = heading();
            let mut swept = 0.;
            for i in 0..180 {
                let dy = if i < 4 { dx.signum() * 16. } else { 0. };
                tick!(FORWARD, 0, [dx, dy]);
                let current = view.sample(runtime.receiver_mut());
                let yaw = turn(current[0] - previous[0]);
                assert!((yaw + dx / 2048.).abs() < 0.0002, "{class} tick {}: dx {dx}, yaw {yaw}", runtime.tick());
                if i < 4 { assert!((current[1] - previous[1] + dy / 2048.).abs() < 0.0002); }
                swept += yaw;
                previous = current;
                if i == 59 {
                    let change = turn(heading() - before);
                    assert!(-dx.signum() * change > 0.04, "{class} dx {dx}: hull turned {change}");
                }
            }
            assert!(swept.abs() > std::f64::consts::TAU);
        }
        // The AT-TE needs 2.5 / 1.5 seconds to coast down from full speed.
        // Check the response to releasing the stick as well as the final rest.
        let speed = |[vx, _, vz]: [f64; 3]| vx.hypot(vz);
        let moving = speed(runtime.receiver().own.velocity);
        let mut stopped = None;
        for i in 1..=150 {
            tick!(0, 0, [0., 0.]);
            let current = view.sample(runtime.receiver_mut());
            assert!(turn(current[0] - previous[0]).abs() < 0.0002, "{class} kept panning after release");
            let now = speed(runtime.receiver().own.velocity);
            if i == 30 {
                assert!(now < moving || now < 0.001, "{class} did not slow down: {moving} to {now}");
            }
            if now < 0.001 { stopped.get_or_insert(i); }
            if i > 135 { assert!(now < 0.001, "{class} kept moving at {now} m/s after release"); }
        }
        println!("{class} turned both ways, released at {moving:.3} m/s, stopped by tick {}", stopped.unwrap());
        runtime.close();
        return;
    }
    if script == Script::CameraCycle {
        assert_eq!(first_seat, 0);
        let mut camera = bfe_client::scene::MapCamera::new([0.; 3], [1280, 720]).unwrap();
        let heading = || context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().unwrap().0;
        // The AT-TE turns slowly. Swing the view far off its nose, then reverse the
        // mouse while the hull is still catching up, both entering and leaving first person.
        for (phase, dx) in [250.0_f64, -500.0, 500.0].into_iter().enumerate() {
            let receiver = runtime.receiver();
            assert!(!receiver.uses_flight_controls());
            camera.set_flight_mode(receiver.uses_flight_controls());
            if phase != 0 { assert!(camera.toggle_perspective()); }
            first_person = Some(camera.effective_first_person());
            assert_eq!(first_person, Some(phase == 1));
            let before = heading();
            for i in 0..90 { tick!(FORWARD, 0, [if i < 10 { dx } else { 0.0 }, 0.0]); }
            let after = heading();
            let mut aim = None;
            context.owned(|w| {
                assert_eq!(w.human_body().unwrap().seat, Some((hull_slot, 0)));
                w.vehicle_seats(hull_slot, |i, _, yaw, _, _, _, _, _| if i == 0 { aim = Some(yaw); });
            }).unwrap();
            let offset = turn(aim.unwrap() - after);
            let change = turn(after - before);
            assert!(offset * -dx.signum() > 0.5, "phase {phase}: driver aim offset {offset}");
            assert!(change * -dx.signum() > 0.08, "phase {phase}: hull turned {change}");
        }
        runtime.close();
        return;
    }
    if std::env::var_os("BFE_PLAYER_LEAVE_FIRST").is_some() {
        let mut left_at = None;
        for attempt in 0..3u32 {
            tick!(0, USE, [0.0, 0.0]);
            for _ in 0..90 { tick!(0, 0, [0.0, 0.0]); }
            if context.owned(|w| w.human_body().is_some_and(|h| h.seat.is_none())).unwrap() { left_at = Some(attempt + 1); break; }
        }
        println!("PLAYER {{\"case\":{},\"stage\":\"leave-at-pad\",\"leftOnTry\":{}}}", quoted(&case), left_at.map_or("null".to_string(), |n| n.to_string()));
        return;
    }
    // A craft that flies: the pilot takes off first (a gun on a craft that is not in the air holds its fire).
    let hull_flies = context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().is_some_and(|h| h.2);
    let position = || context.owned(|w| {
        let mut p = [0.0; 3];
        w.vehicle_positions(|h, _, _, a, _| if h == hull_slot { p = a; });
        p
    }).unwrap();
    let flat = |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    // Where the pad is: where the hull stood when he took its seat.
    let pad_at = position();
    let mut climb = 0.0;
    if hull_flies {
        let ground = pad_at;
        flying = true;
        takeoff = true;
        for _ in 0..240 { tick!(FORWARD, 0, [0.0, 0.0]); }
        climb = position()[1] - ground[1];
        log.push(format!("took off, climbed {climb:.1} m"));
    }

    // BFE_PLAYER_MEASURE: the driver's numbers on the ground, one `MEASURE {json}` line. After two seconds settled in
    // the seat: hold W 10 s (steady speed over the last second, the most reached, time to nine tenths of the steady
    // speed), let go (distance and time to a stop), then W with the mouse hard over and W with D held, 6 s each (yaw
    // rate and speed over the last 3 s, and the circle they make).
    // BFE_PLAYER_BOOST: the driver's boost, one `BOOST {json}` line. After two seconds settled in the seat and
    // three at cruise, W and the sprint hold together for nine seconds, then W alone until the bar is full again:
    // the cruise speed, the highest speed boosting, the seconds the hull boosts before its bar is spent, from spent
    // until the held boost starts again (the bar refilled to its threshold), and from letting go to a full bar,
    // read from the hull's own energy each tick.
    if std::env::var_os("BFE_PLAYER_BOOST").is_some() && !hull_flies && first_seat == 0 {
        for _ in 0..120 { tick!(0, 0, [0.0, 0.0]); }
        let boost = || context.owned(|w| w.vehicle_boost(hull_slot)).unwrap();
        let Some((bar, _, _)) = boost() else {
            println!("BOOST {{\"case\":{},\"hull\":{hull_slot},\"boost\":null}}", quoted(&case));
            runtime.close();
            return;
        };
        let mut last = position();
        let speed = |p: [f64; 3], last: &mut [f64; 3]| { let s = flat(p, *last) * 60.0; *last = p; s };
        let mut cruise = Vec::with_capacity(180);
        for _ in 0..180 { tick!(FORWARD, 0, [0.0, 0.0]); cruise.push(speed(position(), &mut last)); }
        let cruise = cruise[120..].iter().sum::<f64>() / 60.0;
        let (mut top, mut first, mut spent, mut again, mut stopped) = (0.0_f64, None, None, None, false);
        for t in 0..540u32 {
            tick!(FORWARD | SPRINT, 0, [0.0, 0.0]);
            top = top.max(speed(position(), &mut last));
            let Some((_, boosting, empty)) = boost() else { break };
            if boosting && first.is_none() { first = Some(t); }
            if empty && spent.is_none() && first.is_some() { spent = Some(t); }
            if !boosting && spent.is_some() { stopped = true; }
            if boosting && stopped && again.is_none() { again = Some(t); }
        }
        let at_release = boost().map_or(f64::NAN, |b| b.0);
        let mut full = None;
        for t in 0..1200u32 {
            tick!(FORWARD, 0, [0.0, 0.0]);
            if boost().is_some_and(|b| b.0 >= bar) { full = Some(t); break; }
        }
        let seconds = |a: Option<u32>, b: Option<u32>| match (a, b) { (Some(a), Some(b)) => format!("{:.2}", f64::from(b - a) / 60.0), _ => "null".into() };
        println!("BOOST {{\"case\":{},\"hull\":{hull_slot},\"bar\":{bar:.1},\"cruise\":{cruise:.2},\"boostTop\":{top:.2},\"boostSeconds\":{},\"againAfter\":{},\"releasedAt\":{at_release:.1},\"fullAfter\":{}}}",
            quoted(&case), seconds(first, spent), seconds(spent, again), full.map_or("null".to_string(), |t| format!("{:.2}", f64::from(t + 1) / 60.0)));
        runtime.close();
        return;
    }
    if std::env::var_os("BFE_PLAYER_MEASURE").is_some() && !hull_flies && first_seat == 0 {
        for _ in 0..120 { tick!(0, 0, [0.0, 0.0]); }
        let heading = || context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().map_or(0.0, |h| h.0);
        let mut last = position();
        let mut speeds = Vec::with_capacity(600);
        for _ in 0..600 {
            tick!(FORWARD, 0, [0.0, 0.0]);
            let p = position();
            speeds.push(flat(p, last) * 60.0);
            last = p;
        }
        let top = speeds[540..].iter().sum::<f64>() / 60.0;
        let most = speeds.iter().copied().fold(0.0_f64, f64::max);
        let to_top = speeds.iter().position(|&s| s >= 0.9 * top).map_or(f64::NAN, |i| (i + 1) as f64 / 60.0);
        let stop_from = last;
        let mut stop_seconds = f64::NAN;
        for t in 0..600 {
            tick!(0, 0, [0.0, 0.0]);
            let p = position();
            let s = flat(p, last) * 60.0;
            last = p;
            if s < 0.2 {
                stop_seconds = (t + 1) as f64 / 60.0;
                break;
            }
        }
        let stop_metres = flat(stop_from, last);
        let mut circles = Vec::new();
        // The driver's aim (seat 0's yaw) and how far one mouse count turns it, learnt from a short push.
        let aim = || {
            let mut a = 0.0;
            context.owned(|w| w.vehicle_seats(hull_slot, |i, _, yaw, _, _, _, _, _| if i == 0 { a = yaw; })).unwrap();
            a
        };
        let aim_before = aim();
        for _ in 0..10 { tick!(0, 0, [20.0, 0.0]); }
        let gain = turn(aim() - aim_before) / 200.0;
        for (held, steer) in [(FORWARD, true), (FORWARD | RIGHT, false)] {
            let (mut swept, mut path, mut yaw_last) = (0.0, 0.0, heading());
            last = position();
            for t in 0..360 {
                // The mouse keeps the aim half a radian off the hull's heading, so the hull turns as fast as it may.
                let x = if steer && gain.abs() > 1e-9 { (turn(heading() + 0.5 - aim()) / gain).clamp(-300.0, 300.0) } else { 0.0 };
                tick!(held, 0, [x, 0.0]);
                let (yaw, p) = (heading(), position());
                if t >= 180 {
                    swept += turn(yaw - yaw_last);
                    path += flat(p, last);
                }
                yaw_last = yaw;
                last = p;
            }
            let (yaw_rate, speed) = (swept / 3.0, path / 3.0);
            let circle = if yaw_rate.abs() > 1e-3 { 2.0 * speed / yaw_rate.abs() } else { f64::NAN };
            circles.push(format!("{{\"yawRate\":{yaw_rate:.3},\"speed\":{speed:.2},\"circleMetres\":{circle:.1}}}"));
            for _ in 0..120 { tick!(0, 0, [0.0, 0.0]); }
        }
        println!("MEASURE {{\"case\":{},\"hull\":{hull_slot},\"topSpeed\":{top:.2},\"most\":{most:.2},\"secondsToNineTenths\":{to_top:.2},\"stopMetres\":{stop_metres:.2},\"stopSeconds\":{stop_seconds:.2},\"mouseTurn\":{},\"keyTurn\":{}}}",
            quoted(&case), circles[0], circles[1]);
        runtime.close();
        return;
    }

    // 3. every seat in turn: aim, then fire for 1.5 s on each trigger and see what the hull fired.
    let seat_count = context.owned(|w| { let mut n = 0; w.vehicle_seats(hull_slot, |_, _, _, _, _, _, _, _| n += 1); n }).unwrap();
    let mut rows = Vec::new();
    let mut visited = vec![first_seat];
    let mut seat_gain = 0.0_f64;
    for round in 0..seat_count.max(1) {
        let Some((_, index)) = context.owned(|w| w.human_body()).unwrap().and_then(|h| h.seat) else { break };
        if round > 0 && visited.contains(&index) { break; }
        if round > 0 { visited.push(index); }
        flying = hull_flies && index == 0;
        // Aim along the middle of the seat's arc (the hull's heading when it has none): a gun holds its fire outside
        // its limits. The seat's look gain is learnt on the way.
        let arc_middle = {
            let mut m = 0.0;
            context.owned(|w| w.vehicle_seats(hull_slot, |i, _, _, _, _, y, _, _| if i == index as usize { m = y.map_or(0.0, |y| (y[0] + y[1]) / 2.0); })).unwrap();
            m
        };
        let (mut last_aim, mut last_move) = (f64::NAN, 0.0_f64);
        for _ in 0..90 {
            let heading = context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().map_or(0.0, |h| h.0);
            let mut aim = 0.0;
            context.owned(|w| w.vehicle_seats(hull_slot, |i, _, yaw, _, _, _, _, _| if i == index as usize { aim = yaw; })).unwrap();
            if last_aim.is_finite() && last_move != 0.0 {
                let moved = turn(aim - last_aim);
                if moved.abs() > 1e-6 { seat_gain = moved / last_move; }
            }
            let error = turn(heading + arc_middle - aim);
            let x = if seat_gain == 0.0 { 40.0 } else if error.abs() < 0.01 { 0.0 } else { (error / seat_gain).clamp(-300.0, 300.0) };
            last_aim = aim;
            last_move = x;
            tick!(0, 0, [x, 0.0]);
        }
        let aim_error = {
            let heading = context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().map_or(0.0, |h| h.0);
            let mut aim = 0.0;
            context.owned(|w| w.vehicle_seats(hull_slot, |i, _, yaw, _, _, _, _, _| if i == index as usize { aim = yaw; })).unwrap();
            turn(heading + arc_middle - aim)
        };
        let census = |context: &Context| -> Counts {
            context.owned(|w| {
                let mut out: Counts = BTreeMap::new();
                w.vehicle_weapons(hull_slot, |seat, weapon, fired, damage, velocity| { out.insert((seat, weapon), (fired, damage, velocity)); });
                out
            }).unwrap()
        };
        let before = census(&context);
        for _ in 0..90 { tick!(FIRE, 0, [0.0, 0.0]); }
        let after = census(&context);
        for _ in 0..30 { tick!(0, 0, [0.0, 0.0]); }
        let before_second = census(&context);
        for _ in 0..90 { tick!(FIRE_SECOND, 0, [0.0, 0.0]); }
        let after_second = census(&context);
        let mut view = String::from("null");
        context.owned(|w| w.vehicle_seats(hull_slot, |i, held, yaw, pitch, p, y, human, buttons| if i == index as usize {
            view = format!("{{\"held\":{held},\"aimYaw\":{yaw:.3},\"pitch\":{pitch:.3},\"pitchLimits\":[{:.3},{:.3}],\"yawLimits\":{},\"leaseHuman\":{},\"buttons\":{buttons:?}}}", p[0], p[1],
                y.map_or("null".to_string(), |y| format!("[{:.3},{:.3}]", y[0], y[1])), human.map_or("null".to_string(), |h| h.to_string()));
        })).unwrap();
        let delta = |before: &Counts, after: &Counts| -> String {
            after.iter().filter(|((seat, _), _)| *seat == index as usize).map(|((_, weapon), (n, damage, velocity))| {
                let was = before.get(&(index as usize, *weapon)).map_or(0, |b| b.0);
                format!("{{\"weapon\":{weapon},\"rounds\":{},\"damage\":{damage:.1},\"velocity\":{velocity:.1}}}", n - was)
            }).collect::<Vec<_>>().join(",")
        };
        let (fired, fired_second) = (delta(&before, &after), delta(&before_second, &after_second));
        rows.push(format!("{{\"seat\":{index},\"aimError\":{aim_error:.3},\"seatLookGain\":{seat_gain:.5},\"primary\":[{fired}],\"secondary\":[{fired_second}],\"view\":{view}}}"));
        tick!(0, NEXT_SEAT, [0.0, 0.0]);
        for _ in 0..10 { tick!(0, 0, [0.0, 0.0]); }
    }
    // 4. back to seat 0; drive forward, strafe, turn with the mouse.
    for _ in 0..seat_count {
        if context.owned(|w| w.human_body()).unwrap().and_then(|h| h.seat).is_some_and(|(_, i)| i == first_seat) { break; }
        tick!(0, NEXT_SEAT, [0.0, 0.0]);
        for _ in 0..10 { tick!(0, 0, [0.0, 0.0]); }
    }
    flying = hull_flies && first_seat == 0;
    let start = position();
    for _ in 0..240 { tick!(FORWARD, 0, [0.0, 0.0]); }
    let after_forward = position();
    for _ in 0..120 { tick!(RIGHT, 0, [0.0, 0.0]); }
    let after_strafe = position();
    let facing = context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().map_or(0.0, |h| h.0);
    let step_x = if seat_gain == 0.0 { 0.0 } else { 0.8 / 120.0 / seat_gain };
    for _ in 0..120 { tick!(FORWARD, 0, [step_x, 0.0]); }
    let facing_after = context.owned(|w| w.vehicle_heading(hull_slot)).unwrap().map_or(0.0, |h| h.0);
    let after_turn = position();
    // 5. leave
    for _ in 0..30 { tick!(0, 0, [0.0, 0.0]); }
    let mut left = false;
    for _ in 0..10 {
        tick!(0, USE, [0.0, 0.0]);
        for _ in 0..20 { tick!(0, 0, [0.0, 0.0]); }
        if context.owned(|w| w.human_body().is_some_and(|h| h.seat.is_none())).unwrap() { left = true; break; }
    }
    let mut held_after = 0;
    context.owned(|w| w.vehicle_seats(hull_slot, |_, held, _, _, _, _, _, _| held_after += usize::from(held))).unwrap();
    // 6. left empty away from its pad the hull decays, and the pad puts a new one out when its clock is run.
    let hull_alive = || context.owned(|w| {
        let mut alive = false;
        w.vehicle_positions(|h, _, a, _, _| if h == hull_slot { alive = a; });
        alive
    }).unwrap();
    // The pad's hull is the same record in a new life: alive again, back on its pad.
    let pad_refilled = || context.owned(|w| {
        let mut again = false;
        w.vehicle_positions(|h, _, a, at, _| if a && h == hull_slot && flat(at, pad_at) < 8.0 { again = true; });
        again
    }).unwrap();
    let (mut gone_after, mut refilled_after) = (None, None);
    if left {
        for seconds in 0..150u32 {
            for _ in 0..60 { tick!(0, 0, [0.0, 0.0]); }
            if gone_after.is_none() && !hull_alive() { gone_after = Some(seconds + 1); }
            if gone_after.is_some() && refilled_after.is_none() && pad_refilled() { refilled_after = Some(seconds + 1); break; }
        }
    }
    println!("PLAYER {{\"case\":{},\"stage\":\"done\",\"hull\":{hull_slot},\"flyer\":{hull_flies},\"climb\":{climb:.1},\"seats\":{seat_count},\"firstSeat\":{first_seat},\"visited\":{visited:?},\"rows\":[{}],\"forwardMetres\":{:.1},\"strafeMetres\":{:.1},\"turnMetres\":{:.1},\"turnedByMouse\":{:.2},\"left\":{left},\"seatsHeldAfter\":{held_after},\"lookGain\":{gain:.5},\"goneAfterSeconds\":{},\"padRefilledAfterSeconds\":{},\"log\":{}}}",
        quoted(&case), rows.join(","), flat(start, after_forward), flat(after_forward, after_strafe), flat(after_strafe, after_turn), turn(facing_after - facing),
        gone_after.map_or("null".to_string(), |s| s.to_string()), refilled_after.map_or("null".to_string(), |s| s.to_string()), quoted(&log.join("; ")));
    runtime.close();
}
