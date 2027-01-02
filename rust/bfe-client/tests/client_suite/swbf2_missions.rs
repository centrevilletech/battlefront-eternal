//! One headless bot battle of a prepared 2005 mission, run the way Instant Action runs it, with a
//! one-line summary of how it went: admitted or the earliest error, the ticks run without a fault,
//! the soldiers each team fielded and the score. A whole list of missions is run one process per
//! mission, so a battle that panics is reported as such and the rest still run. A battle with
//! flags also reports each flag: how often it was taken, dropped and back home, and how far from
//! home it got.
//!
//! `BFE_SWBF2_PREPARED` names the prepared 2005 content (`<content>/swbf2/.content`),
//! `BFE_MISSION` the mission (`map:era:mode`, for example `kas2:cw:con`); `BFE_MISSION_AI` (`enhanced`, else Classic), `BFE_MISSION_SEED`
//! (default 1), `BFE_MISSION_SIDE` (the player's side, `rep`/`cis` or `all`/`imp`; default team one's),
//! `BFE_MISSION_TICKS` (default 3,600, one minute) and `BFE_MISSION_BOTS` (bots per
//! team, default the mission's own), `BFE_MISSION_HEROES=1` (the battle's heroes on, the hero page as it opens)
//! and `BFE_MISSION_HERO_SECONDS` (the hero unlocking by time instead) are optional;
//! `BFE_AI_TRACE` prints the bot census and `BFE_BOT_STATES` what every bot did each second;
//! `BFE_MISSION_ANIMS` the world animations: each change of the group clocks and, per animated prop,
//! how far it moved and how often soldiers stood on it.

use bfe_client::local::{launch::Prepared, runtime::Runtime, thread::PublicationSlot};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::{
    abi::context::Context,
    world::admit::{
        mission::{MissionPreferences, MissionSelection},
        Bots, Options,
    },
};
use std::fmt::Write as _;

fn env<T: std::str::FromStr>(key: &str) -> Option<T> {
    std::env::var(key).ok().and_then(|value| value.parse().ok())
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars().take(400) {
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

#[derive(Default)]
struct Report {
    stage: &'static str,
    error: Option<String>,
    ticks: u32,
    /// The side the mission script names for team 1 and team 2.
    factions: [String; 2],
    roster: [u32; 4],
    most_alive: [u32; 4],
    most_heroes: [u32; 4],
    /// Per team: the tick its hero (or heroes) first took the field.
    first_hero: [Option<u32>; 4],
    kills: [u32; 4],
    deaths: [u32; 4],
    points_first: Option<[u32; 2]>,
    points_last: Option<[u32; 2]>,
    target: Option<u32>,
    over: bool,
    diagnostics: String,
    /// Soldiers alive for 50 s or more that stand within 2 m of where their life began, at one minute.
    still_at_spawn: Option<u32>,
    /// The 2005 navigation's refused ground routes by kind at the end.
    refusals: Option<[u32; 6]>,
    /// Per team: lives that began in the opening five seconds, lasted to the end and never moved 2 m from
    /// where they began (seated ones aside).
    still: [u32; 4],
    posts_first: [u32; 4],
    posts_last: [u32; 4],
    tickets_first: Option<[i32; 2]>,
    tickets_last: Option<[i32; 2]>,
    most_bleed: [f32; 2],
    /// Per team: tickets taken one at a time beyond its deaths (the bleed), and tickets a count set down at
    /// once (a script's `SetReinforcementCount`, the defeat timer's end).
    bled: [i32; 2],
    set_down: [i32; 2],
    outcome: String,
    /// Every 30 s: [tickets 1, tickets 2, posts 1, posts 2, kills 1, kills 2].
    timeline: Vec<[i32; 6]>,
    /// Lives that fell more than [`FALL`] metres below where they began: team, where the life began, its lowest
    /// point and that tick, and the last tick it was seen alive.
    falls: Vec<Fall>,
    /// The lowest height any living soldier reached.
    lowest: Option<f64>,
    /// Half-second samples of soldiers on foot standing in a damage region that hurts them, and a few
    /// such places with the damage a second there.
    hurt: u32,
    hurt_at: Vec<([f64; 3], f64)>,
    /// Per vehicle class: most alive at once, samples with a seat held, most seats held at once, boardings
    /// (a character taking a seat of a vehicle it did not sit in the tick before), kills by seated characters,
    /// the farthest a vehicle of the class went from where it was first seen (metres), vehicles lost and vehicles
    /// that came back on their pad.
    vehicles: std::collections::BTreeMap<String, [u32; 8]>,
    flags: Vec<FlagTrack>,
}

/// One flag's story over the battle.
struct FlagTrack {
    name: String,
    taken: u32,
    dropped: u32,
    home_again: u32,
    farthest: f64,
    /// The nearest any living soldier who may take it came to it (any team for a neutral flag).
    nearest: f64,
    /// How far above the flag that nearest soldier stood.
    nearest_rise: f64,
    /// Carried, the nearest it came across the ground to the other flag's home (where a two-flag script
    /// takes its capture), how far above that home it was then, and where.
    capture_nearest: f64,
    capture_rise: f64,
    capture_at: [f64; 3],
    /// Where it stood when first seen.
    home: [f64; 3],
    carried: bool,
    lying: bool,
    at_home: bool,
}

impl FlagTrack {
    fn see(&mut self, flag: &bfe_sim::battle::ctf::Flag) {
        let carried = flag.carrier.is_some();
        let home = flag.at_home();
        self.taken += u32::from(carried && !self.carried);
        self.dropped += u32::from(flag.dropped && !self.lying);
        self.home_again += u32::from(home && !self.at_home);
        let (at, from) = (flag.position, flag.home());
        let away = ((at[0] - from[0]).powi(2) + (at[1] - from[1]).powi(2) + (at[2] - from[2]).powi(2)).sqrt();
        self.farthest = self.farthest.max(away);
        (self.carried, self.lying, self.at_home) = (carried, flag.dropped, home);
    }

    fn near(&mut self, flag: &bfe_sim::battle::ctf::Flag, team: u8, at: [f64; 3]) {
        if flag.team != 0.0 && f64::from(team) == flag.team {
            return;
        }
        let p = flag.position;
        let across = ((at[0] - p[0]).powi(2) + (at[2] - p[2]).powi(2)).sqrt();
        if across < self.nearest {
            self.nearest = across;
            self.nearest_rise = at[1] - p[1];
        }
    }
}

/// A soldier's life as the harness follows it: first tick seen and where, the farthest it went, the last
/// tick seen, its team, and whether it ever sat.
struct Life { first: u32, origin: [f64; 3], farthest: f64, last: u32, team: u32, seated: bool, lowest: [f64; 3], low_tick: u32 }

/// A fall: the soldier's team, where his life began, its lowest point and that tick, and the last tick he was
/// seen alive.
struct Fall { team: u32, from: [f64; 3], lowest: [f64; 3], tick: u32, last: u32 }

/// A life whose soldier went more than this many metres below where it began: a fall out of the world.
const FALL: f64 = 40.0;

/// One animated prop's lowest and highest place, soldier samples on it and the soldiers (unit slot, life).
type PropTrack = ([f64; 3], [f64; 3], u32, std::collections::BTreeSet<(u32, u32)>);

/// With `BFE_MISSION_ANIMS` set: the battle's world animations. An `ANIM` line
/// each time the group clocks change (which groups place props, in order, and
/// how), and at the end an `ANIMPROP` line per animated prop: how far it moved
/// and how often soldiers stood on or in its collision body (sampled every 10
/// ticks: each soldier's place against the body's box, 0.5 m around it and up
/// to 2.5 m above).
#[derive(Default)]
struct AnimTrace {
    groups: Vec<String>,
    last: Vec<(u16, u8, u32)>,
    now: Vec<(u16, u8, u32)>,
    /// Per prop: lowest and highest place [x, y, z], soldier samples on it, the soldiers (unit slot, life).
    props: std::collections::BTreeMap<String, PropTrack>,
    /// Per prop: its collision body's box when last sampled.
    boxes: std::collections::BTreeMap<String, [f64; 6]>,
    /// Per prop: its height when last sampled (a change is a move: the soldiers on it then get a `RIDE` line).
    heights: std::collections::BTreeMap<String, f64>,
}

impl AnimTrace {
    fn sample(&mut self, world: &bfe_sim::world::owner::World, tick: u32) {
        if self.groups.is_empty() { self.groups = world.world_animation_groups(); }
        world.world_animation_clocks(&mut self.now);
        if tick == 1 || self.now != self.last {
            let text: Vec<String> = self.now.iter().map(|&(g, state, origin)| format!("{}:{}@{origin}",
                self.groups.get(usize::from(g)).map_or("?", String::as_str), if state == 1 { "play" } else { "pause" })).collect();
            println!("ANIM tick {tick} {}", text.join(" "));
            std::mem::swap(&mut self.last, &mut self.now);
        }
        if !tick.is_multiple_of(10) { return; }
        let soldiers = world.soldier_spots();
        let (props, boxes, heights) = (&mut self.props, &mut self.boxes, &mut self.heights);
        world.world_animation_props(|name, instance, live, body| {
            let row = props.entry(format!("{name}#{instance}")).or_insert(([f64::INFINITY; 3], [f64::NEG_INFINITY; 3], 0, Default::default()));
            for (axis, at) in [12, 13, 14].into_iter().enumerate() {
                row.0[axis] = row.0[axis].min(live[at]);
                row.1[axis] = row.1[axis].max(live[at]);
            }
            let Some(b) = body else { return };
            boxes.insert(format!("{name}#{instance}"), b);
            let moving = heights.insert(format!("{name}#{instance}"), live[13]).is_some_and(|was| (was - live[13]).abs() > 1e-6);
            for &(slot, life, _, at) in &soldiers {
                if at[0] > b[0] - 0.5 && at[0] < b[3] + 0.5 && at[2] > b[2] - 0.5 && at[2] < b[5] + 0.5 && at[1] > b[1] - 0.5 && at[1] < b[4] + 2.5 {
                    row.2 += 1;
                    row.3.insert((slot, life.max(0.) as u32));
                    if moving { println!("RIDE tick {tick} {name} top {:.2} soldier {slot} y {:.2} above top {:.2}", b[4], at[1], at[1] - b[4]); }
                }
            }
        });
    }
    fn finish(&self) {
        for (name, (low, high, samples, soldiers)) in &self.props {
            let b = self.boxes.get(name).map_or(String::new(), |b| format!(", box [{:.1}, {:.1}, {:.1}] to [{:.1}, {:.1}, {:.1}]", b[0], b[1], b[2], b[3], b[4], b[5]));
            println!("ANIMPROP {name} moved [{:.2}, {:.2}, {:.2}] m, soldier samples {samples}, soldiers {}{b}",
                high[0] - low[0], high[1] - low[1], high[2] - low[2], soldiers.len());
        }
    }
}

impl Report {
    fn line(&self, mission: &str, seed: u32) -> String {
        let mut out = format!("MISSION {{\"mission\":{},\"seed\":{seed},\"stage\":\"{}\",\"ticks\":{}", quoted(mission), self.stage, self.ticks);
        let _ = write!(out, ",\"error\":{}", self.error.as_deref().map_or("null".into(), quoted));
        let _ = write!(out, ",\"mostHeroes\":{:?},\"firstHero\":[{}]", self.most_heroes,
            self.first_hero.iter().map(|t| t.map_or("null".into(), |t| t.to_string())).collect::<Vec<_>>().join(","));
        let _ = write!(out, ",\"factions\":[{},{}]", quoted(&self.factions[0]), quoted(&self.factions[1]));
        let _ = write!(out, ",\"roster\":{:?},\"mostAlive\":{:?},\"kills\":{:?},\"deaths\":{:?}", self.roster, self.most_alive, self.kills, self.deaths);
        let points = |p: Option<[u32; 2]>| p.map_or("null".into(), |p| format!("{p:?}"));
        let _ = write!(out, ",\"pointsFirst\":{},\"pointsLast\":{},\"target\":{},\"over\":{}",
            points(self.points_first), points(self.points_last), self.target.map_or("null".into(), |t| t.to_string()), self.over);
        let _ = write!(out, ",\"stillAtSpawn\":{},\"refusals\":{}", self.still_at_spawn.map_or("null".into(), |n| n.to_string()),
            self.refusals.map_or("null".into(), |r| format!("{r:?}")));
        let tickets = |t: Option<[i32; 2]>| t.map_or("null".into(), |t| format!("{t:?}"));
        let _ = write!(out, ",\"still\":{:?},\"postsFirst\":{:?},\"postsLast\":{:?},\"ticketsFirst\":{},\"ticketsLast\":{},\"mostBleed\":{:?},\"bled\":{:?},\"setDown\":{:?},\"outcome\":{}",
            self.still, self.posts_first, self.posts_last, tickets(self.tickets_first), tickets(self.tickets_last), self.most_bleed,
            self.bled, self.set_down, quoted(&self.outcome));
        let spot = |p: [f64; 3]| format!("[{:.0},{:.0},{:.0}]", p[0], p[1], p[2]);
        let falls: Vec<String> = self.falls.iter().take(12).map(|f|
            format!("{{\"team\":{},\"from\":{},\"lowest\":{},\"tick\":{},\"lastAlive\":{}}}", f.team, spot(f.from), spot(f.lowest), f.tick, f.last)).collect();
        let _ = write!(out, ",\"lowest\":{},\"fallCount\":{},\"falls\":[{}]", self.lowest.map_or("null".into(), |l| format!("{l:.1}")),
            self.falls.len(), falls.join(","));
        let hurt: Vec<String> = self.hurt_at.iter().map(|(p, rate)| format!("{{\"at\":{},\"rate\":{rate}}}", spot(*p))).collect();
        let _ = write!(out, ",\"hurt\":{},\"hurtAt\":[{}]", self.hurt, hurt.join(","));
        let vehicles: Vec<String> = self.vehicles.iter().map(|(class, v)| format!("{}:{v:?}", quoted(class))).collect();
        let _ = write!(out, ",\"vehicles\":{{{}}}", vehicles.join(","));
        let _ = write!(out, ",\"timeline\":{:?}", self.timeline);
        if !self.flags.is_empty() {
            let flags: Vec<String> = self.flags.iter().map(|f| format!("{{\"name\":{},\"taken\":{},\"dropped\":{},\"homeAgain\":{},\"farthest\":{:.1},\"nearest\":{:.1},\"nearestRise\":{:.1},\"captureNearest\":{:.1},\"captureRise\":{:.1},\"captureAt\":[{:.1},{:.1},{:.1}],\"home\":[{:.1},{:.1},{:.1}]}}",
                quoted(&f.name), f.taken, f.dropped, f.home_again, f.farthest, f.nearest, f.nearest_rise, f.capture_nearest.min(9999.0), f.capture_rise, f.capture_at[0], f.capture_at[1], f.capture_at[2], f.home[0], f.home[1], f.home[2])).collect();
            let _ = write!(out, ",\"flags\":[{}]", flags.join(","));
        }
        let _ = write!(out, ",\"script\":{{{}}}}}", self.diagnostics);
        out
    }
}

fn diagnostics(d: &bfe_sim::battle::script::state::ScriptDiagnostics) -> String {
    let mut unbound: Vec<_> = d.unbound_calls.iter().collect();
    unbound.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let names: Vec<String> = unbound.iter().map(|(name, n)| format!("{}:{n}", quoted(name))).collect();
    let errors: Vec<String> = d.errors.iter().take(4).map(|e| quoted(&format!("{:?} {}", e.kind, e.message))).collect();
    format!(
        "\"faulted\":{},\"errors\":{},\"firstErrors\":[{}],\"unboundTotal\":{},\"unbound\":{{{}}},\"missingObjects\":{},\"notAvailable\":{},\"refusedWrites\":{},\"callbackErrors\":{},\"callbacksDropped\":{}",
        d.faulted, d.errors.len(), errors.join(","), d.unbound_total, names.join(","), d.missing_objects,
        d.not_available_ops, d.refused_writes, d.callback_errors, d.callbacks_dropped)
}

fn battle(root: &std::path::Path, mission: &str, seed: u32, ticks: u32, report: &mut Report) {
    let mut parts = mission.split(':');
    let (Some(map), Some(era), Some(mode)) = (parts.next(), parts.next(), parts.next()) else {
        report.stage = "request";
        report.error = Some("BFE_MISSION is map:era:mode".into());
        return;
    };
    let mut options = Options {
        family: bfe_content::GameFamily::Swbf2,
        map: map.into(),
        mode: mode.into(),
        // BFE_MISSION_SIDE plays the other side (`cis` or `imp`); team one's side by default.
        side: std::env::var("BFE_MISSION_SIDE").ok().filter(|s| !s.is_empty())
            .unwrap_or_else(|| if era == "cw" { "rep" } else { "all" }.into()),
        seed,
        ..Default::default()
    };
    // BFE_MISSION_AI=enhanced runs the battle with the Enhanced AI setting (Classic by default).
    let ai = std::env::var("BFE_MISSION_AI").unwrap_or_default();
    options.enhanced = ai == "enhanced";
    // BFE_MISSION_TIER: the bots' difficulty (easy, medium or hard; medium by default).
    let tier = std::env::var("BFE_MISSION_TIER").unwrap_or("medium".into());
    options.bots = Bots::read(if options.enhanced { "enhanced" } else { "classic" }, &tier, "full");
    options.heroes = env::<u32>("BFE_MISSION_HEROES") == Some(1);
    let selection = MissionSelection {
        family: options.family, map: options.map.clone(), era: era.into(), mode: options.mode.clone(), seed,
    };
    // Which side the mission script makes team 1 and team 2 (a script may make either army team 1).
    let files = bfe_content::files::DirFiles::from_resolved_root(root, selection.family);
    if let Ok(factions) = bfe_sim::world::admit::mission::team_factions(&files, &selection) {
        report.factions = factions.map(Option::unwrap_or_default);
    }
    let preferences = MissionPreferences {
        bots_per_team: env("BFE_MISSION_BOTS"),
        // The hero page by time instead of by points, for a look at the other unlock.
        heroes: env::<u32>("BFE_MISSION_HERO_SECONDS").map(|seconds| bfe_sim::battle::rules::hero_award::HeroSettings {
            unlock: bfe_sim::battle::rules::hero_award::HeroUnlock::Seconds(seconds), ..Default::default()
        }),
        direct_spawn: map.starts_with("spa"),
        ..Default::default()
    };
    report.stage = "admit";
    let context = Context::new();
    let prepared = match Prepared::developer_mission_in(context.clone(), root, &options, &selection, preferences) {
        Ok((prepared, _)) => prepared,
        Err(error) => {
            report.error = Some(error);
            return;
        }
    };
    report.stage = "start";
    let mut slot = PublicationSlot::new_preallocated();
    let mut runtime = match Runtime::new_into_slot(*prepared.engine, *prepared.admission, CLOCK_START_MS, CLOCK_UNIX_MS, &mut slot) {
        Ok(runtime) => runtime,
        Err(error) => {
            report.error = Some(error);
            return;
        }
    };
    report.stage = "tick";
    // Where each soldier's life began: (unit slot, life) -> (tick, x, z).
    let mut began: std::collections::HashMap<(u32, u32), (u32, f64, f64)> = std::collections::HashMap::new();
    let mut lives: std::collections::HashMap<(u32, u32, u32), Life> = std::collections::HashMap::new();
    let mut soldiers = Vec::new();
    let trace_vehicles = std::env::var_os("BFE_MISSION_VEHICLES").is_some();
    // BFE_MISSION_TRACK=x,z,radius,ticks: every soldier within the radius of the spot, each tick, up to that tick.
    let track: Option<Vec<f64>> = std::env::var("BFE_MISSION_TRACK").ok()
        .map(|v| v.split(',').filter_map(|n| n.parse().ok()).collect()).filter(|v: &Vec<f64>| v.len() == 4);
    let mut anim_trace = std::env::var_os("BFE_MISSION_ANIMS").map(|_| AnimTrace::default());
    let mut origins: std::collections::HashMap<u32, [f64; 3]> = std::collections::HashMap::new();
    let mut hull_alive: std::collections::HashMap<u32, bool> = std::collections::HashMap::new();
    let mut seated: std::collections::HashMap<u32, (u32, f64)> = std::collections::HashMap::new();
    let mut space_held: std::collections::HashMap<usize, bool> = std::collections::HashMap::new();
    let mut space_origins: std::collections::HashMap<usize, [f64; 3]> = std::collections::HashMap::new();
    let (mut owed, mut seen_deaths) = ([0i32; 2], [0u32; 2]);
    // With BFE_AI_TRACE set, the shared bot census prints its ten-second lines and minute summaries.
    let mut census = std::env::var_os("BFE_AI_TRACE").map(|_| bfe_sim::host::census::Census::default());
    // With BFE_BOT_STATES set, every bot's state each second, printed as one line at the end.
    let mut states = std::env::var_os("BFE_BOT_STATES").map(|_| bfe_sim::host::bot_states::BotStates::default());
    // BFE_BOT_SPOT=x,z,r: with the bot states on, a SPOT line a second for each bot within r of (x, z).
    if let (Some(states), Ok(spot)) = (states.as_mut(), std::env::var("BFE_BOT_SPOT")) {
        let v: Vec<f64> = spot.split(',').filter_map(|t| t.trim().parse().ok()).collect();
        if let [x, z, r] = v[..] { states.spot = Some([x, z, r]); }
    }
    if let Some(states) = states.as_mut() { states.post_log = std::env::var_os("BFE_BOT_POSTS").is_some(); }
    // BFE_MISSION_GROUND=x,z: the terrain height under the spot in each collision world, searched down from 500 m;
    // x0,z0,x1,z1,step: world 0's heights over that grid, a row of z a line.
    if let Some(spot) = std::env::var("BFE_MISSION_GROUND").ok()
        .map(|v| v.split(',').filter_map(|n| n.parse::<f64>().ok()).collect::<Vec<_>>()) {
        if spot.len() == 2 {
            for world in 0..4 {
                println!("GROUND world {world} at [{},{}]: {:?}", spot[0], spot[1], context.collision_ground(world, spot[0], spot[1], 500.0));
            }
        } else if spot.len() == 5 && spot[4] > 0.0 {
            let mut z = spot[1];
            while z <= spot[3] {
                let mut row = format!("GROUND z {z:.0}:");
                let mut x = spot[0];
                while x <= spot[2] {
                    let h = context.collision_ground(0, x, z, 500.0).ok().flatten().map_or("-".into(), |(h, _)| format!("{h:.1}"));
                    let _ = write!(row, " {h}");
                    x += spot[4];
                }
                println!("{row}");
                z += spot[4];
            }
        }
    }
    // With BFE_MISSION_ROSTER set, each character's name as it changes (a hero's life included)
    // and every character's name, kills, deaths and tallies at the end.
    let roster_trace = std::env::var_os("BFE_MISSION_ROSTER").is_some();
    let mut names: Vec<(String, bool)> = Vec::new();
    // BFE_MISSION_TIMING: the wall time of every simulation step (mean, 99th percentile and worst), printed at the end.
    let mut step_times: Option<Vec<f64>> = std::env::var_os("BFE_MISSION_TIMING").map(|_| Vec::with_capacity(ticks as usize));
    for tick in 1..=ticks {
        let started = std::time::Instant::now();
        let stepped = runtime.step_into_slot(&mut slot);
        if let Some(times) = step_times.as_mut() { times.push(started.elapsed().as_secs_f64() * 1000.0); }
        if let Err(error) = stepped {
            report.error = Some(format!("tick {tick}: {error}"));
            break;
        }
        report.ticks = tick;
        if let Some(census) = census.as_mut() {
            if let Ok(Some(line)) = census.sample(&context, u64::from(tick), 600) {
                println!("{line}");
            }
        }
        if let Some(states) = states.as_mut() {
            if let Err(error) = states.sample(&context, tick) {
                report.error = Some(format!("tick {tick}: bot states: {error:?}"));
                break;
            }
        }
        let observed = context.owned(|world| {
            if let Some(near) = &track {
                for (slot, life, team, at) in world.soldier_spots() {
                    if (at[0] - near[0]).hypot(at[2] - near[1]) < near[2] && tick as f64 <= near[3] {
                        println!("TRACK tick {tick} unit {slot}/{life} team {team} at [{:.2},{:.2},{:.2}]", at[0], at[1], at[2]);
                    }
                }
            }
            if roster_trace && tick % 30 == 0 {
                let mut slot = 0;
                world.roster_sight(|c| {
                    if names.len() <= slot {
                        names.push((c.name.to_owned(), c.hero));
                        println!("NAME tick {tick} slot {slot} {:?} hero {}", c.name, c.hero);
                    } else if names[slot].0 != c.name || names[slot].1 != c.hero {
                        println!("NAME tick {tick} slot {slot} {:?} -> {:?} hero {} -> {}", names[slot].0, c.name, names[slot].1, c.hero);
                        names[slot] = (c.name.to_owned(), c.hero);
                    }
                    slot += 1;
                });
            }
            for (slot, life, _, at) in world.soldier_spots() {
                began.entry((slot, life.max(0.) as u32)).or_insert((tick, at[0], at[2]));
                if tick == 3_600 {
                    let (since, x, z) = began[&(slot, life.max(0.) as u32)];
                    if tick - since >= 3_000 && (at[0] - x).hypot(at[2] - z) < 2.0 {
                        *report.still_at_spawn.get_or_insert(0) += 1;
                    }
                }
            }
            if tick == 3_600 {
                report.still_at_spawn.get_or_insert(0);
            }
            report.refusals = world.route_refusals();
            for (team, row) in world.team_census().iter().enumerate() {
                report.roster[team] = row.roster;
                report.most_alive[team] = report.most_alive[team].max(row.alive);
                report.most_heroes[team] = report.most_heroes[team].max(row.heroes);
                if row.heroes > 0 && report.first_hero[team].is_none() {
                    report.first_hero[team] = Some(tick);
                }
                report.kills[team] = row.kills;
                report.deaths[team] = row.deaths;
                if tick == 1 { report.posts_first[team] = row.posts; }
                report.posts_last[team] = row.posts;
            }
            if tick % 60 == 0 {
                let mut alive: std::collections::BTreeMap<String, [u32; 2]> = std::collections::BTreeMap::new();
                world.vehicle_census(|class, live, held| {
                    let row = alive.entry(String::from_utf16_lossy(class)).or_default();
                    row[0] += u32::from(live);
                    row[1] += held as u32;
                });
                for (class, [live, held]) in alive {
                    let row = report.vehicles.entry(class).or_default();
                    row[0] = row[0].max(live);
                    row[1] += u32::from(held > 0);
                    row[2] = row[2].max(held);
                }
                world.vehicle_positions(|hull, class, alive, at, _| {
                    let row = report.vehicles.entry(String::from_utf16_lossy(class)).or_default();
                    match hull_alive.insert(hull, alive) {
                        Some(true) if !alive => row[6] += 1,
                        Some(false) if alive => row[7] += 1,
                        _ => {}
                    }
                    if !alive { return; }
                    let origin = *origins.entry(hull).or_insert(at);
                    let went = ((at[0] - origin[0]).powi(2) + (at[2] - origin[2]).powi(2)).sqrt();
                    let row = report.vehicles.entry(String::from_utf16_lossy(class)).or_default();
                    row[5] = row[5].max(went as u32);
                });
            }
            // The space battlefield's craft: alive, piloted, how often a pilot took one and how far one went.
            if let Some(space) = world.space() {
                let mut now = std::collections::BTreeMap::new();
                for (index, craft) in space.fighters.iter().enumerate() {
                    if !craft.alive { continue; }
                    let class = space.profiles.get(craft.profile_index).map_or("?".to_string(), |p| p.class_name.to_ascii_lowercase());
                    let row = report.vehicles.entry(class.clone()).or_default();
                    let held = craft.pilot.is_some();
                    let count: &mut [u32; 2] = now.entry(class).or_default();
                    count[0] += 1;
                    count[1] += u32::from(held);
                    if held && !space_held.get(&index).copied().unwrap_or(false) { row[3] += 1; }
                    space_held.insert(index, held);
                    let origin = *space_origins.entry(index).or_insert(craft.position);
                    let went = ((craft.position[0] - origin[0]).powi(2) + (craft.position[2] - origin[2]).powi(2)).sqrt();
                    row[5] = row[5].max(went as u32);
                }
                if tick % 60 == 0 {
                    for (class, [alive, held]) in now {
                        let row = report.vehicles.entry(class).or_default();
                        row[0] = row[0].max(alive);
                        row[1] += u32::from(held > 0);
                        row[2] = row[2].max(held);
                    }
                }
            }
            let mut crew: std::collections::HashMap<u32, (u32, f64)> = std::collections::HashMap::new();
            world.crew_kills(|hull, character, kills, class| {
                let row = report.vehicles.entry(String::from_utf16_lossy(class)).or_default();
                match seated.get(&character) {
                    Some(&(was, before)) if was == hull => row[4] += (kills - before).max(0.0) as u32,
                    _ => row[3] += 1,
                }
                crew.insert(character, (hull, kills));
            });
            seated = crew;
            if trace_vehicles && tick % 60 == 0 {
                world.vehicle_drive(|hull, class, speed, forward, right, asleep| {
                    println!("DRIVE tick {tick} hull {hull} {} speed {speed:.1} stick {forward:.2} {right:.2} asleep {asleep}",
                        String::from_utf16_lossy(class));
                });
            }
            if trace_vehicles && tick % 300 == 0 {
                world.living_soldiers(&mut soldiers);
                world.vehicle_positions(|_, class, alive, at, health| {
                    if !alive { return; }
                    let nearest = soldiers.iter().map(|s| ((s.position[0] - at[0]).powi(2) + (s.position[2] - at[2]).powi(2)).sqrt())
                        .fold(f64::INFINITY, f64::min);
                    println!("VEHICLE tick {tick} {} at [{:.0},{:.0},{:.0}] health {health:.0} nearest soldier {nearest:.0} m",
                        String::from_utf16_lossy(class), at[0], at[1], at[2]);
                });
            }
            if tick % 30 == 0 || tick == 1 {
                world.living_soldiers(&mut soldiers);
                for s in &soldiers {
                    let life = lives.entry((s.character, s.body.0, s.body.1)).or_insert(Life {
                        first: tick, origin: s.position, farthest: 0.0, last: tick, team: s.team, seated: false,
                        lowest: s.position, low_tick: tick });
                    let d = ((s.position[0] - life.origin[0]).powi(2) + (s.position[2] - life.origin[2]).powi(2)).sqrt();
                    life.farthest = life.farthest.max(d);
                    life.last = tick;
                    life.seated |= s.seated;
                    // A soldier on foot only: a craft's crew may fly lower than where they began.
                    if s.seated { continue; }
                    if s.position[1] < life.lowest[1] { life.lowest = s.position; life.low_tick = tick; }
                    // A soldier as the game tests him: a sphere of his body's radius (about 0.95 m) about his feet.
                    let rate = world.region_damage_at(s.position, 0.95, 0);
                    if rate > 0.0 {
                        report.hurt += 1;
                        if report.hurt_at.len() < 6 { report.hurt_at.push((s.position, rate)); }
                    }
                    report.lowest = Some(report.lowest.map_or(s.position[1], |low| low.min(s.position[1])));
                }
            }
            if let Some(ctf) = world.event_rules().and_then(|rules| rules.ctf()) {
                if report.flags.is_empty() {
                    report.flags = ctf.flags.iter().map(|f| FlagTrack { name: f.name.clone(), taken: 0, dropped: 0, home_again: 0,
                        farthest: 0.0, nearest: f64::INFINITY, nearest_rise: 0.0, capture_nearest: f64::INFINITY, capture_rise: 0.0,
                        capture_at: [0.0; 3], home: f.position, carried: false, lying: false, at_home: true }).collect();
                }
                for (track, flag) in report.flags.iter_mut().zip(&ctf.flags) { track.see(flag); }
                if ctf.flags.len() == 2 {
                    for (index, track) in report.flags.iter_mut().enumerate() {
                        let (flag, other) = (&ctf.flags[index], ctf.flags[1 - index].home());
                        if flag.carrier.is_none() { continue; }
                        let across = (flag.position[0] - other[0]).hypot(flag.position[2] - other[2]);
                        if across < track.capture_nearest {
                            (track.capture_nearest, track.capture_rise, track.capture_at) = (across, flag.position[1] - other[1], flag.position);
                        }
                    }
                }
                world.visit_screen_soldiers(|soldier| {
                    if soldier.alive {
                        for (track, flag) in report.flags.iter_mut().zip(&ctf.flags) { track.near(flag, soldier.team, soldier.position); }
                    }
                });
            }
            if let Some(trace) = anim_trace.as_mut() { trace.sample(world, tick); }
            let Some(view) = world.mission_view() else { return None };
            let score = view.score();
            report.points_first.get_or_insert(score.teams);
            report.points_last = Some(score.teams);
            report.target = score.target;
            report.over = score.over;
            let tickets = view.host.reinforcements();
            // A drop the team's new deaths explain is theirs; one more ticket is the bleed's; more at once
            // is a count set down.
            for team in 0..2 {
                owed[team] += report.deaths[team + 1].saturating_sub(seen_deaths[team]) as i32;
                seen_deaths[team] = report.deaths[team + 1];
                let drop = report.tickets_last.map_or(0, |last| last[team] - tickets[team + 1]);
                if drop > 0 {
                    let by_death = drop.min(owed[team]);
                    owed[team] -= by_death;
                    match drop - by_death {
                        1 => report.bled[team] += 1,
                        n if n > 1 => report.set_down[team] += n,
                        _ => {}
                    }
                }
            }
            report.tickets_first.get_or_insert([tickets[1], tickets[2]]);
            report.tickets_last = Some([tickets[1], tickets[2]]);
            // Every 30 s: tickets, posts held, kills and alive soldiers of team 1 and team 2.
            if tick % 1_800 == 0 {
                report.timeline.push([tickets[1], tickets[2], report.posts_last[1] as i32, report.posts_last[2] as i32,
                    report.kills[1] as i32, report.kills[2] as i32]);
            }
            for team in 0..2 { report.most_bleed[team] = report.most_bleed[team].max(view.host.post_rules.rates[team + 1]); }
            report.outcome = format!("{:?}", score.outcome);
            let d = &view.host.diagnostics;
            if tick == ticks || score.over || d.faulted {
                report.diagnostics = diagnostics(d);
                if std::env::var_os("BFE_MISSION_POSTS").is_some() {
                    let r = &view.host.post_rules;
                    println!("POSTS listeners={:?} rates={:?} bleeds={:?} victory={:?} defeat={:?} heroes={:?} markers={} callbacks={}",
                        view.host.post_listeners(), r.rates, r.bleeds, r.victory_timer, r.defeat_timer, r.heroes, r.markers, d.callbacks_executed);
                }
            }
            Some(score.over || d.faulted)
        });
        match observed {
            Ok(Some(true)) => break,
            Ok(_) => {}
            Err(error) => {
                report.error = Some(format!("tick {tick}: observation: {error:?}"));
                break;
            }
        }
    }
    report.stage = if report.error.is_some() { "tick" } else { "done" };
    if let Some(trace) = &anim_trace { trace.finish(); }
    if std::env::var_os("BFE_MISSION_ARSENAL").is_some() {
        let _ = context.owned(|world| {
            world.soldier_arsenals(|place, class, weapons| {
                println!("ARSENAL place {place} {class} {weapons:?}");
            });
        });
    }
    if roster_trace {
        let _ = context.owned(|world| {
            let mut slot = 0;
            world.roster_sight(|c| {
                let t = c.tally.unwrap_or_else(|| bfe_sim::battle::rules::awards::PlayerTally::new(bfe_sim::store::Ref::new(0, 0)));
                println!("ROSTER {{\"slot\":{slot},\"name\":{},\"team\":{},\"human\":{},\"hero\":{},\"kills\":{},\"deaths\":{},\"flags\":{},\"heroPoints\":{},\"medals\":{:?},\"progress\":{:?},\"bonus\":{}}}",
                    quoted(c.name), c.team, c.human, c.hero, c.kills, c.deaths, t.flags, t.hero_points, t.medals, t.progress, t.bonus);
                slot += 1;
            });
        });
    }
    if let Some(states) = &states {
        println!("BOTSTATES {{\"mission\":{},\"seed\":{},\"ticks\":{},\"account\":{}}}", quoted(mission), seed, report.ticks, states.json());
    }
    let end = report.ticks - report.ticks % 30;
    for life in lives.values() {
        if life.first <= 300 && life.last >= end && life.farthest < 2.0 && !life.seated {
            report.still[(life.team as usize).min(3)] += 1;
            if trace_vehicles { println!("STILL team {} from tick {} at [{:.0},{:.0},{:.0}]", life.team, life.first, life.origin[0], life.origin[1], life.origin[2]); }
        }
    }
    let mut falls: Vec<_> = lives.values().filter(|life| life.origin[1] - life.lowest[1] > FALL)
        .map(|life| Fall { team: life.team, from: life.origin, lowest: life.lowest, tick: life.low_tick, last: life.last }).collect();
    falls.sort_by_key(|fall| fall.tick);
    report.falls = falls;
    if report.diagnostics.is_empty() {
        if let Ok(Some(text)) = context.owned(|world| world.mission_view().map(|view| diagnostics(&view.host.diagnostics))) {
            report.diagnostics = text;
        }
    }
    let battle_faults = match runtime.battle_faults() {
        Ok(count) => count,
        Err(error) => {
            if report.error.is_none() {
                report.error = Some(format!("battle fault counter unreadable: {error}"));
                report.stage = "fault";
            }
            0
        }
    };
    let (pub_faults, pub_reason) = runtime.publication_faults();
    if report.error.is_none() && (battle_faults > 0 || pub_faults > 0) {
        report.error = Some(format!(
            "battle_faults={battle_faults} publication_faults={pub_faults}: {}",
            pub_reason.unwrap_or("")
        ));
        report.stage = "fault";
    }
    if let Some(mut times) = step_times {
        if !times.is_empty() {
            let mean = times.iter().sum::<f64>() / times.len() as f64;
            times.sort_by(f64::total_cmp);
            let p99 = times[(times.len() * 99 / 100).min(times.len() - 1)];
            println!("TIMING steps {} mean_ms {mean:.3} p99_ms {p99:.3} worst_ms {:.3}", times.len(), times[times.len() - 1]);
        }
    }
    runtime.close();
}

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED) and a mission (BFE_MISSION)"]
fn swbf2_mission_battle() {
    let (Some(root), Some(mission)) = (std::env::var_os("BFE_SWBF2_PREPARED"), std::env::var("BFE_MISSION").ok()) else {
        return;
    };
    let seed = env("BFE_MISSION_SEED").unwrap_or(1);
    let ticks = env("BFE_MISSION_TICKS").unwrap_or(3_600);
    let root = std::path::PathBuf::from(root);
    let mut report = Report::default();
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| battle(&root, &mission, seed, ticks, &mut report)));
    if let Err(panic) = run {
        let text = panic.downcast_ref::<String>().cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".into());
        report.error = Some(format!("panic in {}: {text}", report.stage));
        report.stage = "panic";
    }
    println!("{}", report.line(&mission, seed));
    assert_ne!(report.stage, "fault", "{mission} recorded faults: {:?}", report.error);
}
