//! A scripted player on foot in a headless 2005 battle: he spawns at his team's post nearest a spot, walks
//! through a list of points and says each half second where he is and how healthy; one `WALK {json}` line
//! says how it ended (alive, or the tick he died and his last place alive, the lowest he went, the least
//! health he had).
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content (`<content>/swbf2/.content`); `BFE_WALK_CASE` is
//! `map:era:mode|team|soldier class|x,z of the spot|x,z;x,z;... points|seconds`; `BFE_WALK_BOTS` (default 0)
//! the bots per team, `BFE_MISSION_SEED` the seed, `BFE_WALK_SPRINT=1` sprints and `BFE_WALK_PLACE=x,y,z`
//! stands him at that place as soon as he has spawned.

use bfe_client::generated_input::{ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{
    abi::context::Context,
    units::infantry::Controls,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};

const FORWARD: u32 = 1 << ClientHeld::Forward as u32;
const SPRINT: u32 = 1 << ClientHeld::Sprint as u32;
const JUMP: u32 = 1 << ClientHeld::Space as u32;

fn turn(error: f64) -> f64 {
    let mut e = error;
    while e > std::f64::consts::PI { e -= std::f64::consts::TAU; }
    while e < -std::f64::consts::PI { e += std::f64::consts::TAU; }
    e
}

fn pair(text: &str) -> [f64; 2] {
    let v: Vec<f64> = text.split(',').map(|n| n.trim().parse().expect("a number")).collect();
    [v[0], v[1]]
}

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED) and a case (BFE_WALK_CASE)"]
fn a_scripted_player_walks_through_points() {
    let (Some(root), Ok(case)) = (std::env::var_os("BFE_SWBF2_PREPARED"), std::env::var("BFE_WALK_CASE")) else { return };
    let parts: Vec<&str> = case.split('|').collect();
    let [mission, team, soldier, spot, points, seconds] = parts[..] else { panic!("case is mission|team|soldier|x,z|x,z;...|seconds") };
    let team: u8 = team.parse().unwrap();
    let spot = pair(spot);
    let points: Vec<[f64; 2]> = points.split(';').map(pair).collect();
    let ticks = (seconds.parse::<f64>().unwrap() * 60.0) as u32;
    let mut m = mission.split(':');
    let (map, era, mode) = (m.next().unwrap(), m.next().unwrap(), m.next().unwrap());
    let seed: u32 = std::env::var("BFE_MISSION_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let bots: u32 = std::env::var("BFE_WALK_BOTS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let sprint = if std::env::var_os("BFE_WALK_SPRINT").is_some() { SPRINT } else { 0 };
    let options = Options {
        family: bfe_content::GameFamily::Swbf2, map: map.into(), mode: mode.into(),
        side: soldier.split('_').next().unwrap_or("all").into(), unit: Some(soldier.into()), seed,
        bots: Bots::read("classic", "medium", "full"), ..Default::default()
    };
    let selection = MissionSelection { family: options.family, map: map.into(), era: era.into(), mode: mode.into(), seed };
    let preferences = MissionPreferences { bots_per_team: Some(bots), ..Default::default() };
    let context = Context::new();
    let (prepared, _) = Prepared::developer_mission_in(context.clone(), std::path::Path::new(&root), &options, &selection, preferences)
        .unwrap_or_else(|e| panic!("admission: {e}"));
    let mut slot = PublicationSlot::new_preallocated();
    let mut runtime = Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot).unwrap();
    macro_rules! tick {
        ($held:expr, $look:expr) => {{
            let next = runtime.tick() + 1.;
            let look: [f64; 2] = $look;
            let command = ClientCommand { tick: next, sequence: next, generation: slot.infantry.map_or(0., |s| s.generation),
                held: $held, look_count: 1, has_aspect: true, aspect: 16. / 9., has_mouse_scale: true, mouse_scale: 1., ..Default::default() };
            runtime.submit(&command, &ClientLook { x: look[0], y: look[1] }, &ClientFlightCommand { scale: 1., curve: 1., ..Default::default() },
                runtime.tick(), None, false).unwrap();
            runtime.infantry_input(next, Controls::default()).unwrap();
            runtime.step_into_slot(&mut slot).unwrap();
        }};
    }
    // The team's active post nearest the spot, once the mission has handed out its posts.
    let mut post = None;
    for _ in 0..600 {
        tick!(0, [0.0, 0.0]);
        post = context.owned(|w| {
            let mut best: Option<(f64, String)> = None;
            w.post_census(|name, owner, at, active| {
                let d = (at[0] - spot[0]).hypot(at[2] - spot[1]);
                if owner == f64::from(team) && active && best.as_ref().is_none_or(|b| d < b.0) { best = Some((d, String::from_utf16_lossy(name))); }
            });
            best
        }).unwrap();
        if post.is_some() { break; }
    }
    let Some((_, post)) = post else { panic!("team {team} has no post") };
    context.owned(|w| w.post_census(|name, owner, at, active| println!("POST {} team {owner} at [{:.0},{:.0},{:.0}] active {active}",
        String::from_utf16_lossy(name), at[0], at[1], at[2]))).unwrap();
    runtime.spawn_human(team, soldier, &post).unwrap();
    let mut spawned = None;
    for _ in 0..3000 {
        tick!(0, [0.0, 0.0]);
        if let Some(h) = context.owned(|w| w.human_body().filter(|h| h.alive)).unwrap() { spawned = Some(h); break; }
    }
    let Some(first) = spawned else { panic!("the player never spawned at {post}") };
    println!("SPAWN post {post} tick {} at [{:.2},{:.2},{:.2}] health {:.0}", runtime.tick(), first.position[0], first.position[1], first.position[2], first.health);
    // BFE_WALK_PLACE=x,y,z: stand him there at once (a room no route from a post reaches in time, such as the
    // Death Star's trash compactor).
    let first = match std::env::var("BFE_WALK_PLACE").ok().map(|v| v.split(',').map(|n| n.trim().parse::<f64>().expect("a number")).collect::<Vec<_>>()) {
        Some(at) => {
            let at = [at[0], at[1], at[2]];
            let placed = context.owned(|w| {
                let slot = w.soldier_spots().into_iter().find(|s| s.3 == first.position).map(|s| s.0);
                slot.is_some_and(|slot| w.probe_place(slot, at, first.aim_yaw))
            }).unwrap();
            assert!(placed, "the player could not be placed");
            tick!(0, [0.0, 0.0]);
            let Some(h) = context.owned(|w| w.human_body()).unwrap().filter(|h| h.alive) else {
                println!("WALK {{\"case\":\"{case}\",\"post\":\"{post}\",\"diedOnPlacing\":{},\"at\":[{:.2},{:.2},{:.2}]}}", runtime.tick(), at[0], at[1], at[2]);
                return;
            };
            println!("PLACED tick {} at [{:.2},{:.2},{:.2}]", runtime.tick(), h.position[0], h.position[1], h.position[2]);
            h
        }
        None => first,
    };
    let (mut gain, mut last_yaw, mut last_x) = (0.0_f64, f64::NAN, 0.0_f64);
    let (mut lowest, mut least, mut next) = (first.position[1], first.health, 0usize);
    let mut died: Option<(f64, [f64; 3])> = None;
    let (mut best, mut hop) = (f64::INFINITY, 0u32);
    let mut last = first;
    for step in 0..ticks {
        // A dead player's body leaves him (no body is a death too).
        let Some(h) = context.owned(|w| w.human_body()).unwrap().filter(|h| h.alive) else {
            died = Some((runtime.tick(), last.position));
            break;
        };
        last = h;
        lowest = lowest.min(h.position[1]);
        least = least.min(h.health);
        if step % 30 == 0 {
            println!("STEP tick {} at [{:.2},{:.2},{:.2}] health {:.1}", runtime.tick(), h.position[0], h.position[1], h.position[2], h.health);
        }
        while next < points.len() && (points[next][0] - h.position[0]).hypot(points[next][1] - h.position[2]) < 1.5 { next += 1; best = f64::INFINITY; }
        let target = points[next.min(points.len() - 1)];
        let error = turn((target[0] - h.position[0]).atan2(target[1] - h.position[2]) - h.aim_yaw);
        if last_yaw.is_finite() && last_x != 0.0 {
            let moved = turn(h.aim_yaw - last_yaw);
            if moved.abs() > 1e-6 { gain = moved / last_x; }
        }
        let x = if gain == 0.0 { 40.0 } else if error.abs() < 0.02 { 0.0 } else { (error / gain).clamp(-400.0, 400.0) };
        last_yaw = h.aim_yaw;
        last_x = x;
        let walking = next < points.len() && error.abs() < 0.3;
        // Stuck (not a metre nearer the point in two seconds): jump while walking on for a second.
        let distance = (target[0] - h.position[0]).hypot(target[1] - h.position[2]);
        if step % 120 == 0 {
            if best - distance < 1.0 { hop = 60; }
            best = best.min(distance);
        }
        let jump = if hop > 0 { hop -= 1; if hop % 20 == 0 { JUMP } else { 0 } } else { 0 };
        tick!(if walking { FORWARD | sprint | jump } else { 0 }, [x, 0.0]);
    }
    let at = |p: [f64; 3]| format!("[{:.2},{:.2},{:.2}]", p[0], p[1], p[2]);
    println!("WALK {{\"case\":\"{case}\",\"post\":\"{post}\",\"spawn\":{},\"died\":{},\"diedAt\":{},\"last\":{},\"lowest\":{lowest:.2},\"leastHealth\":{least:.1},\"reached\":{next}}}",
        at(first.position), died.map_or("null".into(), |d| d.0.to_string()), died.map_or("null".into(), |d| at(d.1)), at(last.position));
}
