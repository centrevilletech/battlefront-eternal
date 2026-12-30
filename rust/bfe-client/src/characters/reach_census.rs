//! Play every soldier and hero of both games through his gaits, jumps, attacks, deaths and throws, and check that
//! the sphere he is culled by holds him in every drawn pose. This ignored test reads prepared content.
use super::assets;
use crate::online::body_reach;
use bfe_content_native::{
    animation2::{
        player::{Arena, Player},
        state::{Action, Air, Direction, State, TumblePhase, TumblePose},
        BODY_HEIGHT, BODY_RADIUS,
    },
    loader::Loader,
    BattleContent,
};
use bfe_family::GameFamily;
use bfe_presentation::{
    layout::{unit_command as c, unit_command_kind as k, unit_frame as f, unit_input as i, unit_output as o, VERSION},
    units::{self, Units},
};
use std::collections::{BTreeMap, BTreeSet};
use three::{Matrix4, Vector3};

const TICK: f64 = 1. / 60.;
/// The weapon every 2004 soldier is given (metres from the hand).
const HELD: f64 = 1.2;

/// What one kind of movement did: the farthest a body went past its usual sphere and past the one it was given.
#[derive(Default)]
struct Row {
    bodies: BTreeSet<String>,
    poses: usize,
    /// Poses outside the usual sphere, and poses given a wider one.
    out: usize,
    wider: usize,
    widest: (f64, String),
    usual: (f64, String),
    given: (f64, String),
    /// The first pose outside the usual sphere.
    first: Option<String>,
}
#[derive(Default)]
struct Rows(BTreeMap<String, Row>);

impl Rows {
    fn add(&mut self, kind: &str, who: &str, what: impl Fn() -> String, reach: f64, usual: f64, given: f64) {
        let row = self.0.entry(kind.into()).or_insert_with(|| Row {
            usual: (f64::MIN, String::new()),
            given: (f64::MIN, String::new()),
            ..Row::default()
        });
        row.bodies.insert(who.into());
        row.poses += 1;
        row.out += usize::from(reach > usual);
        row.wider += usize::from(given > usual);
        if given > row.widest.0 {
            row.widest = (given, who.into());
        }
        if reach > usual && row.first.is_none() {
            row.first = Some(format!("{who} {}", what()));
        }
        for (most, radius) in [(&mut row.usual, usual), (&mut row.given, given)] {
            if reach - radius > most.0 {
                *most = (reach - radius, format!("{who} {}", what()));
            }
        }
    }
    fn merge(&mut self, other: Self) {
        for (kind, r) in other.0 {
            let row = self.0.entry(kind).or_insert_with(|| Row { usual: r.usual.clone(), given: r.given.clone(), ..Row::default() });
            row.bodies.extend(r.bodies);
            (row.poses, row.out, row.wider) = (row.poses + r.poses, row.out + r.out, row.wider + r.wider);
            if r.widest.0 > row.widest.0 {
                row.widest = r.widest;
            }
            row.first = row.first.take().or(r.first);
            if r.usual.0 > row.usual.0 {
                row.usual = r.usual;
            }
            if r.given.0 > row.given.0 {
                row.given = r.given;
            }
        }
    }
}

/// A mesh by joint, each with a sphere around its vertices: a joint whose sphere is nearer than the farthest vertex
/// so far needs no closer look.
struct Body(Vec<(usize, Vector3, f64, Vec<Vector3>)>);
impl Body {
    fn new(points: Vec<(usize, Vector3)>) -> Self {
        let mut joints: BTreeMap<usize, Vec<Vector3>> = BTreeMap::new();
        for (joint, p) in points {
            joints.entry(joint).or_default().push(p);
        }
        Self(joints.into_iter().map(|(joint, points)| {
            let mut bounds = three::Box3::default();
            for p in &points {
                bounds.expand_by_point(p);
            }
            let center = bounds.get_center(&mut Vector3::default());
            let radius = points.iter().fold(0., |r: f64, p| r.max(p.distance_to(&center)));
            (joint, center, radius, points)
        }).collect())
    }
    /// The farthest vertex from `center`, each joint's skinned by `skin`.
    fn reach(&self, center: &Vector3, skin: impl Fn(usize) -> Matrix4) -> f64 {
        let mut most: f64 = 0.;
        for (joint, middle, radius, points) in &self.0 {
            let m = skin(*joint);
            let at = |p: &Vector3| p.clone().apply_matrix4(&m).distance_to(center);
            if at(middle) + radius * m.get_max_scale_on_axis() * 1.0001 > most {
                most = points.iter().fold(most, |most, p| most.max(at(p)));
            }
        }
        most
    }
}

fn soldiers_2004(mut content: BattleContent, done: &std::sync::Mutex<BTreeSet<String>>) -> Rows {
    let mut rows = Rows::default();
    for (name, input) in std::mem::take(&mut content.units) {
        let Some((_, actor)) = content.content.actors.iter().find(|(n, _)| *n == name) else { continue };
        // A droideka is no soldier: a blast does not turn it over.
        if input.walker.is_some() || !done.lock().unwrap().insert(format!("{name} {}", actor.positions.len())) {
            continue;
        }
        let deaths: Vec<_> = content.content.body_clips.iter().find(|(n, _)| *n == name).map_or(vec![], |(_, c)| {
            c.list.iter().enumerate().filter(|(_, c)| c.name.contains("die") || c.name.contains("death")).map(|(at, c)| (at, c.name.clone())).collect()
        });
        let mut units = Units::new();
        let id = units.load(input);
        body_reach::measure(&content, &mut units, &name, id, HELD);
        let inverses: Vec<_> = actor.bones.iter().map(|b| b.inverse.elements).collect();
        let hand = actor.attach.as_ref().and_then(|name| actor.bone_by_name(name));
        let body = Body::new(body_reach::vertices(actor).collect());
        let bind = Matrix4 { elements: actor.bind_matrix.elements };
        let lives = (0..12).flat_map(|n| [("run", 0.), ("jump", 1.), ("fall", 2.), ("jet", 4.), ("dive", 0.), ("thrown", 3.), ("thrown and killed", 3.)].map(|(kind, air)| (kind, air, n, None)))
            .chain(deaths.iter().map(|(at, name)| ("death", 0., 0, Some((*at, name)))));
        let unit = units.actor(id, &inverses);
        for (life, (kind, air, n, death)) in lives.enumerate() {
            units.input[f::VERSION] = f64::from(VERSION);
            units.input[f::ACTORS] = unit as f64 + 1.;
            units.input[f::FIRST_PERSON] = -1.;
            units.input[f::DT] = TICK;
            let at = f::STRIDE + unit * i::STRIDE;
            for (key, value) in [(i::ID, unit as f64 + 1.), (i::GENERATION, life as f64 + 1.), (i::DEAD, 0.), (i::DEATH_PENDING, 0.), (i::PRESENT, 1.), (i::ALPHA, 1.), (i::HELD_CLIP, -1.), (i::ROOT_QUATERNION + 3, 1.), (i::DIVE_TIME, 1.), (i::PITCH, 0.4)] {
                units.input[at + key] = value;
            }
            let turn = f64::from(n) * 0.7;
            let speed = 4. + f64::from(n % 5);
            units.commands[c::KIND] = f64::from(k::RESET);
            for tick in 0..150 {
                units.input[f::FRAME] = f64::from(tick);
                units.input[f::COMMANDS] = f64::from(u8::from(tick == 0));
                let flies = air != 0. && tick < 80;
                let slow = if air == 0. { 1. } else { ((150 - tick) as f64 / 70.).min(1.) };
                let v = if death.is_some() { [0.; 3] } else { [turn.sin() * speed * slow, if flies { 5. } else { 0. }, turn.cos() * speed * slow] };
                for (axis, v) in v.into_iter().enumerate() {
                    units.input[at + i::VELOCITY + axis] = v;
                    units.input[at + i::PREVIOUS_VELOCITY + axis] = v;
                }
                units.input[at + i::AIR] = if flies { air } else { 0. };
                units.input[at + i::DIVE] = if kind == "dive" && tick < 60 { 1. } else { 0. };
                // A battle holds him crouched while he slides from a throw.
                units.input[at + i::POSTURE] = if air == 3. && (80..120).contains(&tick) { 1. } else { f64::from(u8::from(kind == "run") * (n % 3) as u8) };
                let dies = death.map(|(clip, _)| (clip, 0)).or((kind == "thrown and killed").then_some((0, 40)));
                if let Some((clip, when)) = dies.filter(|d| tick >= d.1) {
                    units.input[at + i::DEAD] = 1.;
                    units.input[at + i::DEATH_CLIP] = clip as f64;
                    units.input[at + i::DEATH_PENDING] = f64::from(u8::from(tick == when));
                }
                units.frame();
                units.refresh_actor(unit);
                let out = &units.output[unit * o::STRIDE..];
                let center = Vector3::new(out[o::POSITION], out[o::POSITION + 1] + units::BODY_HEIGHT, out[o::POSITION + 2]);
                let start = out[o::SKIN_START] as usize * 16;
                let skin = |joint: usize| {
                    let mut m = Matrix4 { elements: std::array::from_fn(|k| f64::from(units.skin[start + joint * 16 + k])) };
                    m.multiply(&bind);
                    m
                };
                let mut reach = body.reach(&center, skin);
                if kind.starts_with("thrown") && flies && out[o::DEAD] == 0. {
                    if let Some(hand) = hand {
                        let node = (units.actor_node_start(unit) + hand + 2) * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
                        let place = Vector3::new(units.nodes[node + 12], units.nodes[node + 13], units.nodes[node + 14]);
                        reach = reach.max(place.distance_to(&center) + HELD);
                    }
                }
                let label = death.map_or(kind.to_string(), |(_, name)| format!("death {name}"));
                let kind = if air != 0. && !flies { format!("{label}, after") } else { label };
                rows.add(&kind, &name, || format!("way {n} tick {tick}"), reach, units::BODY_RADIUS, units.body_radius(unit));
            }
        }
    }
    rows
}

fn soldiers_2005(mut content: BattleContent, done: &std::sync::Mutex<BTreeSet<String>>) -> Rows {
    let mut rows = Rows::default();
    let Some(data) = assets::prepare(&mut content).unwrap() else { return rows };
    for m in &data.models {
        let c = &m.class;
        let name = format!("{}/{}", c.side, c.name);
        if !done.lock().unwrap().insert(format!("{name} {} {}", m.geometry.vertices, c.animation.clips.len())) {
            continue;
        }
        let joints = c.animation.rig.joints.len();
        let mut body = m.geometry.skinned(0);
        body.extend(m.parts.iter().flat_map(|p| p.geometry.skinned(0)));
        let body = Body::new(body);
        let held: Vec<_> = m.gear.iter().map(|g| Body::new(g.mounts.iter().flat_map(|mount| {
            mount.parts.iter().flat_map(|p| p.geometry.skinned(0)).map(|(_, p)| (mount.joint, p))
        }).collect())).collect();
        let mut arena = Arena::new(1, joints).unwrap();
        // One life: `state(t)` published every tick, and drawn on it and halfway to it.
        let mut play = |kind: &str, what: &str, seconds: f64, state: &dyn Fn(f64) -> State| {
            let mut pose = arena.slot(0, joints);
            let mut player = Player::default();
            for tick in 1..=(seconds * 60.).ceil() as u32 {
                let s = State { tick, ..state(f64::from(tick) * TICK) };
                player.publish(c, s, &mut pose);
                for shown in [f64::from(tick) - 0.5, f64::from(tick)] {
                    player.place_at(c, shown, false, &mut pose);
                    let wider = player.reach_at(shown);
                    let skin = |j: usize| { let mut w = pose.world[j]; w.multiply(&c.animation.rig.joints[j].inverse); w };
                    let mut reach = body.reach(&Vector3::new(0., BODY_HEIGHT, 0.), skin);
                    // The first check, before he is posed: also what a thrown soldier holds.
                    if s.air == Air::Thrown && s.action != Action::Death {
                        if let Some(held) = held.get(s.weapon) {
                            reach = reach.max(held.reach(&Vector3::new(0., 1., 0.), |j| pose.world[j]) - 0.2);
                        }
                    }
                    rows.add(kind, &name, || format!("{what} at {:.3} {}", shown * TICK, player.clip_at(c, shown).map_or("", |c| c.name)), reach, BODY_RADIUS, BODY_RADIUS + wider);
                }
            }
        };
        let ways = [[0., 0., 7.], [0., 0., -7.], [6., 0., 0.], [-6., 0., 0.], [0.; 3]];
        let sides = [Direction::Forward, Direction::Backward, Direction::Left, Direction::Right];
        for weapon in 0..m.gear.len().max(1) {
            for (way, v) in ways.into_iter().enumerate() {
                let what = format!("weapon {weapon} way {way}");
                let base = State { weapon, velocity: v, pitch: 0.4, ..Default::default() };
                play("stand and run", &what, 0.8, &|_| base);
                play("crouch", &what, 0.8, &|_| State { crouch: true, ..base });
                play("sprint", &what, 0.8, &|_| State { sprint: true, ..base });
                play("jump", &what, 1.3, &|t| State { air: if t < 0.6 { Air::Jump } else if t < 1. { Air::Fall } else { Air::Land }, jump_count: 1, velocity: [v[0], 6. - 10. * t, v[2]], ..base });
                if m.class.tables.combo_states(weapon) == 0 {
                    play("jet", &what, 0.5, &|_| State { air: Air::Jet, ..base });
                }
                play("death", &what, 2., &|t| State { action: Action::Death, elapsed: t, impact: sides.get(way).copied(), ..base });
                if let Some(roll) = sides.get(way) {
                    play("roll", &what, 0.8, &|t| State { roll: Some(*roll), roll_seconds: Some(1.), elapsed: t, ..base });
                }
            }
            for combo in (0..c.tables.combo_states(weapon)).filter(|&s| c.tables.combo_active(weapon, s)) {
                // A battle holds a state no longer than its clip unless it says so; the clip stops at its last pose.
                let state = |t| State { weapon, combo: Some(combo), action: Action::Fire, elapsed: t, phase_time: Some(t), anim_time: t, ..Default::default() };
                let clip = c.tables.sample(&c.animation, &state(0.), 0.).action.and_then(|r| r.base.or(r.upper));
                let seconds = clip.map_or(0.5, |clip| c.animation.clips[clip].duration().min(3.));
                let name = clip.map_or("", |clip| c.tables.clip_name(clip));
                play(&format!("attack {name} of {seconds:.2} s"), &format!("weapon {weapon} state {combo}"), seconds, &state);
            }
        }
        for run in 0..16_u32 {
            let (fly_dir, front, spin) = ((run % 4) as u8, run / 4 % 2 == 1, [-9., -3., 4., 10.][run as usize / 4]);
            let tumble = |phase, elapsed, angle| Some(TumblePose { phase, front, bounce: run % 3 == 0, fly_dir, elapsed, angle, heading: 0. });
            for dead in [false, true] {
                let kind = if dead { "thrown dead" } else { "thrown" };
                let action = if dead { Action::Death } else { Action::None };
                play(kind, &format!("way {run}"), 1.2, &|t| State { action, elapsed: t, air: Air::Thrown, velocity: [0., 5. - 10. * t, -9.], tumble: tumble(TumblePhase::Thrown, t, (spin * t).rem_euclid(std::f64::consts::TAU)), ..Default::default() });
                play(&format!("{kind}, after"), &format!("way {run}"), 2.6, &|t| {
                    let fly = t < 0.4;
                    let (phase, elapsed) = match t {
                        t if fly => (TumblePhase::Thrown, t),
                        t if t < 0.9 => (TumblePhase::Tumble, t - 0.4),
                        t if t < 1.4 => (TumblePhase::Landed, t - 0.9),
                        t if dead => (TumblePhase::RestDead, t - 1.4),
                        t => (TumblePhase::GetUp, t - 1.4),
                    };
                    State { action, elapsed: t, air: if fly { Air::Thrown } else { Air::Ground }, velocity: [0., 0., if t < 0.9 { -6. } else { 0. }], tumble: tumble(phase, elapsed, if fly { spin * t } else { 0. }), ..Default::default() }
                });
            }
        }
    }
    rows
}

fn census(family: GameFamily, variable: &str) {
    let root = std::path::PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is unset")));
    let mut battles = BTreeSet::new();
    if family == GameFamily::Swbf1 {
        for entry in std::fs::read_dir(root.join("maps")).unwrap() {
            let map = entry.unwrap().file_name().into_string().unwrap();
            battles.extend(["cw", "gcw"].map(|era| (map.clone(), format!("?map={map}&era={era}&mode=con&seed=1"))));
        }
    } else {
        // One ordinary battle of each map and era, and every battle of heroes, hunters and ships.
        let list: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("missions.json")).unwrap()).unwrap();
        for m in list["missions"].as_array().unwrap().iter().filter(|m| m["prepared"] == true) {
            let [map, era, mode] = ["map", "era", "mode"].map(|k| m[k].as_str().unwrap());
            if ["con", "ass", "eli", "hunt"].contains(&mode) {
                battles.insert((map.to_string(), format!("?map={map}&era={era}&mode={mode}&seed=1")));
            }
        }
    }
    let (work, done, all) = (std::sync::Mutex::new(battles.iter()), std::sync::Mutex::default(), std::sync::Mutex::new(Rows::default()));
    std::thread::scope(|scope| for _ in 0..8 {
        scope.spawn(|| loop {
            let Some((map, query)) = work.lock().unwrap().next() else { break };
            let rows = if family == GameFamily::Swbf1 {
                soldiers_2004(Loader::from_resolved_root(&root, family).load(map, query).unwrap(), &done)
            } else {
                let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
                soldiers_2005(crate::scene::Scene::online_content_swbf2(&root, map, query, textures, None).unwrap(), &done)
            };
            all.lock().unwrap().merge(rows);
        });
    });
    let all = all.into_inner().unwrap();
    let quiet = |kind: &str, r: &Row| kind.starts_with("attack") && r.out + r.wider == 0;
    println!("REACH {family:?}: {} attacks never leave it", all.0.iter().filter(|(kind, r)| quiet(kind, r)).count());
    for (kind, r) in all.0.iter().filter(|(kind, r)| !quiet(kind, r)) {
        println!("REACH {family:?} {kind}: {} bodies, {} poses, {} outside the usual sphere by up to {:.3} ({}), {} given a wider one of up to {:.2} ({}), {:.3} past it ({}); first outside {:?}",
            r.bodies.len(), r.poses, r.out, r.usual.0, r.usual.1, r.wider, r.widest.0, r.widest.1, r.given.0, r.given.1, r.first);
    }
    let thrown = &all.0["thrown"];
    assert!(thrown.out > 0 && !thrown.bodies.is_empty(), "no throw left the usual sphere: nothing was measured");
    // The clip files hold one death no soldier plays: what a body without the others would fall back on.
    for (kind, r) in all.0.iter().filter(|(kind, _)| *kind != "death human_rifle_die") {
        assert!(r.given.0 <= 0.001, "{family:?} {kind}: {:.3} m outside, {}", r.given.0, r.given.1);
    }
}

#[test]
#[ignore = "reads prepared content of the 2004 game"]
fn every_2004_soldier_stays_inside_his_sphere() {
    census(GameFamily::Swbf1, "BFE_SWBF1_PREPARED");
}

#[test]
#[ignore = "reads prepared content of the 2005 game"]
fn every_2005_soldier_stays_inside_his_sphere() {
    census(GameFamily::Swbf2, "BFE_SWBF2_PREPARED");
}
