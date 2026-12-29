//! Scripted human sorties in the prepared Space Assault mission, with the
//! mission's own bots and their pilots. A scripted Republic pilot walks to a
//! parked V-wing, takes off, destroys the CIS sensor, flies home and lands; a
//! scripted marine flies a gunship onto the CIS deck and walks for its door
//! while the battle runs to ten minutes. Every action goes through the
//! ordinary player receipts. A scripted route cannot evade, so the cases name
//! who flies: nobody, the human's own team only, or both teams.

use bfe_wide::Wide;
use super::*;
use crate::gen::{F4LiveInput, F4TailInput, WorldClockState, WorldTickInput};
use crate::space::{
    combat::EmittingBody,
    flight::{SpaceFighter, SpaceFlightState, SpacePilotInput},
    SpaceEvent, SpaceImpactCause, SpaceImpactTarget, SPACE_FIXED_DT,
};
use crate::world::admit::{self, mission::*, Bots, Options};
use crate::world::owner::World;

const PILOT: &str = "rep_inf_ep3_pilot";
const MARINE: &str = "rep_inf_ep3_marine";
const POPULATION: u32 = 32;
const TEN_MINUTES: u32 = 36_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flying {
    /// No bot pilots: the controls recorded before the pilots existed.
    Nobody,
    /// Every bot of the enemy team is held on foot through the public hold.
    OwnTeam,
    Both,
}

struct Battle {
    world: Box<World>,
    admitted: admit::Admitted,
    clock: WorldClockState,
    tick: u32,
    flying: Flying,
    /// Hits on the craft the human occupies: tick, hull lost, destroyed, emitter.
    human_hits: Vec<(u32, f64, bool, String)>,
}

impl Battle {
    fn start(class: &str, bots: u32, flying: Flying) -> Self {
        Self::start_mode("ass", class, bots, flying)
    }

    fn start_mode(mode: &str, class: &str, bots: u32, flying: Flying) -> Self {
        Self::start_on(("spa6", "cw", "rep"), mode, class, bots, flying).unwrap()
    }

    fn start_on(on: (&str, &str, &str), mode: &str, class: &str, bots: u32, flying: Flying) -> Result<Self, String> {
        Self::start_seeded(on, mode, class, bots, flying, 81)
    }

    fn start_seeded((map, era, side): (&str, &str, &str), mode: &str, class: &str, bots: u32, flying: Flying, seed: u32) -> Result<Self, String> {
        let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), bfe_family::GameFamily::Swbf2);
        // BFE_SPACE_AI=enhanced: the battle runs the Enhanced AI setting.
        let enhanced = std::env::var("BFE_SPACE_AI").is_ok_and(|v| v == "enhanced");
        let options = Options {
            family: GameFamily::Swbf2, mode: mode.into(), practice_target: None, map: map.into(),
            side: side.into(), unit: Some(class.into()), seed, heroes: false, enhanced,
            name: None, bots: Bots::default(),
        };
        let selection = MissionSelection {
            family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: mode.into(), seed,
        };
        let mut world = World::new();
        let preferences = MissionPreferences { bots_per_team: Some(bots), direct_spawn: true, ..Default::default() };
        let (admitted, _, _) = admit_developer_mission(&mut world, &files, &options, &selection, preferences)
            .map_err(|e| format!("{e:?}"))?;
        world.step_init(&admitted.setup);
        if flying == Flying::Nobody {
            assert!(world.space_set_pilots_disabled(true));
        }
        println!("SORTIE class={class} bots={bots} flying={flying:?} notify={:?}", world.space_pilot_notify_radius());
        Ok(Battle {
            world, admitted, tick: 0, flying, human_hits: Vec::new(),
            clock: WorldClockState { hz: 60., max_steps: 4., max_debt: 8., budget: f64::INFINITY, ..Default::default() },
        })
    }

    fn advance(&mut self) {
        self.tick += 1;
        if self.flying == Flying::OwnTeam {
            let enemy: Vec<_> = (0..self.world.sim.store.unit.slots())
                .filter_map(|slot| self.world.sim.store.unit.at(slot))
                .filter(|(_, u)| u.alive && !u.human && u.team == 2.0)
                .map(|(r, _)| r)
                .collect();
            for unit in enemy {
                self.world.space_pilot_hold(unit, true);
            }
        }
        stamp(&mut self.world, self.tick);
        let out = self.world.step(&WorldTickInput {
            dt: SPACE_FIXED_DT,
            tick: self.tick.into(),
            clock: self.clock.clone(),
            units: self.admitted.units,
            ai: true,
            live: true,
            at: f64::from(self.tick) * 1000. / 60.,
            mouse_scale: 1.,
            ..Default::default()
        });
        assert!(out.accepted, "world refused tick {}", self.tick);
        self.clock = out.clock;
        let space = self.world.space().unwrap();
        for i in &space.impacts {
            let SpaceImpactTarget::Fighter { index, .. } = i.target else { continue };
            if !space.fighters.get(index).is_some_and(|f| f.pilot.is_some_and(|p| p.is_human)) {
                continue;
            }
            let by = match (i.emitter, i.cause) {
                (Some(EmittingBody::Fighter { index: e, .. }), _) => space.fighters.get(e).map_or("craft".into(), |o| {
                    format!("{} team {}", space.profiles[o.profile_index].class_name, o.team)
                }),
                (Some(EmittingBody::Building { index: e, .. }), _) => space.buildings.iter()
                    .find(|a| a.building_index == e).map_or(format!("object {e}"), |a| a.name.clone()),
                (None, SpaceImpactCause::Contact { body }) => format!("contact with body {body}"),
                (None, cause) => format!("{cause:?}"),
            };
            self.human_hits.push((self.tick, i.hull_loss, i.destroyed, by));
        }
    }

    fn team_points(&self, team: usize) -> u32 {
        self.world.event_rules().unwrap().team_points()[team]
    }

    /// The last hits on the human's craft, oldest first.
    fn print_hits(&self, last: usize) {
        for (tick, hull, destroyed, by) in self.human_hits.iter().rev().take(last).rev() {
            println!("HUMAN_HIT tick={tick} hull_loss={hull:.0} destroyed={destroyed} by={by}");
        }
    }
}

/// Mirror the three input banks the local runtime writes before World::step.
fn stamp(world: &mut World, i: u32) {
    let dt = 1. / 60.;
    let t = f64::from(i);
    let mut heap = Vec::new();
    macro_rules! put {
        ($value:expr, $name:literal, $type:ty) => {{
            let mut words = [0.; <$type>::WORDS];
            $value.put(&mut words, &mut heap);
            let mut bytes = [0u8; <$type>::WORDS * 8];
            for (chunk, value) in bytes.chunks_exact_mut(8).zip(words) {
                chunk.copy_from_slice(&value.to_le_bytes());
            }
            assert!(admit::banks::write(world, $name, &bytes).is_some());
        }};
    }
    put!(F4LiveInput { dt, tick: t }, "F4_LIVE_INPUT", F4LiveInput);
    put!(F4TailInput { dt, tick: t, server: true, ..Default::default() }, "F4_TAIL_INPUT", F4TailInput);
    put!(
        AiPhaseHeader {
            facts: AiPhaseFacts { dt, tick: i, network_views: true, ..Default::default() },
            time: t / 60.,
            unit_phase_follows: true,
            ..Default::default()
        },
        "AI_HEADER",
        AiPhaseHeader
    );
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    v8math::hypot3(a[0] - b[0], a[1] - b[1], a[2] - b[2])
}

fn aim(f: &SpaceFighter, p: [f64; 3], throttle: f64, shoot: bool) -> SpacePilotInput {
    let distance = v8math::max(distance(f.position, p), 0.00001);
    let v: [f64; 3] = std::array::from_fn(|i| (p[i] - f.position[i]) / distance);
    let dot = |a: [f64; 3]| a[0] * v[0] + a[1] * v[1] + a[2] * v[2];
    let z = dot(f.forward());
    SpacePilotInput {
        throttle,
        stick_x: (-v8math::atan2(dot(f.right()), z) * 2.5).clamp(-1., 1.),
        stick_y: (v8math::asin(dot(f.up()).clamp(-1., 1.)) * 2.5).clamp(-1., 1.),
        fire_primary: shoot && z > 0.985,
        fire_secondary: shoot && z > 0.985,
        lock_target: shoot,
        ..Default::default()
    }
}

fn walk_input(world: &mut World, player: Ref<Unit>, p: [f64; 3]) {
    let from = world.space_unit_position(player).unwrap();
    let yaw = v8math::atan2(p[0] - from[0], p[2] - from[2]);
    world.space_drive_unit(player, Some(yaw), 1., 0., false, None).unwrap();
}

/// A breadth-first walk over the ground rays, around anything a soldier's
/// knees or chest would strike.
fn foot_path(world: &mut World, start: [f64; 3], goal: [f64; 3], radius: f64) -> Vec<[f64; 3]> {
    use std::collections::VecDeque;
    let n = 101usize;
    let mid = n / 2;
    let cell = 1.45;
    let idx = |x: usize, z: usize| x + z * n;
    let mut prev = vec![usize::MAX; n * n];
    let mut pos = vec![[0.; 3]; n * n];
    let origin = idx(mid, mid);
    prev[origin] = origin;
    pos[origin] = start;
    let mut q = VecDeque::from([origin]);
    let mut best = origin;
    while let Some(i) = q.pop_front() {
        let p = pos[i];
        if distance(p, goal) < distance(pos[best], goal) {
            best = i
        }
        if distance(p, goal) < radius {
            best = i;
            break;
        }
        for (dx, dz) in [(-1isize, 0isize), (1, 0), (0, 1), (0, -1), (-1, -1), (-1, 1), (1, 1), (1, -1)] {
            let Some(x) = (i % n).checked_add_signed(dx).filter(|k| *k < n) else { continue };
            let Some(z) = (i / n).checked_add_signed(dz).filter(|k| *k < n) else { continue };
            let j = idx(x, z);
            if prev[j] != usize::MAX {
                continue;
            }
            let gx = start[0] + (x as f64 - mid as f64) * cell;
            let gz = start[2] + (z as f64 - mid as f64) * cell;
            let ray = crate::collision::Ray { ox: gx, oy: p[1] + 1.25, oz: gz, dx: 0., dy: -1., dz: 0. };
            let Some((code, h)) = world.space_ray_hit(ray, 2.6, -1) else { continue };
            if code == crate::collision::MISS || h.ny.abs() < 0.48 || (h.py - p[1]).abs() > 0.93 {
                continue;
            }
            let a = [gx, h.py, gz];
            let len = distance(a, p);
            let v: [f64; 3] = std::array::from_fn(|k| (a[k] - p[k]) / len);
            if [0.55, 1.38].into_iter().any(|hgt| {
                [-0.30, 0.30].into_iter().any(|r| {
                    let ray = crate::collision::Ray {
                        ox: p[0] + v[2] * r, oy: p[1] + hgt, oz: p[2] - v[0] * r, dx: v[0], dy: v[1], dz: v[2],
                    };
                    world.space_ray_hit(ray, len + 0.28, -1)
                        .is_some_and(|(code, hit)| code != crate::collision::MISS && hit.distance < len + 0.27)
                })
            }) {
                continue;
            }
            prev[j] = i;
            pos[j] = a;
            q.push_back(j);
        }
    }
    let mut route = Vec::new();
    let mut j = best;
    while j != origin {
        route.push(pos[j]);
        j = prev[j];
    }
    route.reverse();
    route
}

fn route_walk(world: &mut World, key: Ref<Unit>, route: &[[f64; 3]], node: &mut usize, goal: [f64; 3]) {
    let p = world.space_unit_position(key).unwrap();
    while *node < route.len() && v8math::hypot(p[0] - route[*node][0], p[2] - route[*node][2]) < 0.68 {
        *node += 1;
    }
    walk_input(world, key, route.get(*node).copied().unwrap_or(goal));
}

/// A point of the object the craft can see, sampled across its bounds.
fn visible_spot(world: &mut World, id: usize, target: usize) -> Option<[f64; 3]> {
    let sp = world.space()?;
    let f = &sp.fighters[id];
    let from = f.position;
    let ignore = f.kernel_body.map_or(-1, |b| b as i32);
    let a = sp.buildings.iter().find(|a| a.building_index == target)?;
    let body = a.bodies[0]?;
    let b = world.space_body_bounds(body)?;
    let mid = std::array::from_fn::<_, 3, _>(|i| (b[i] + b[i + 3]) * 0.5);
    for y in [0., 0.6, -0.6] {
        for x in [0., 0.6, -0.6] {
            for z in [0., 0.6, -0.6] {
                let p: [f64; 3] = std::array::from_fn(|i| mid[i] + [x, y, z][i] * (b[i + 3] - b[i]) * 0.5);
                let d = v8math::max(distance(p, from), 0.001);
                let v: [f64; 3] = std::array::from_fn(|i| (p[i] - from[i]) / d);
                let ray = crate::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: v[0], dy: v[1], dz: v[2] };
                if let Some((code, h)) = world.space_ray_hit(ray, d + 45., ignore) {
                    if code == body as i32 {
                        return Some([h.px, h.py, h.pz]);
                    }
                }
            }
        }
    }
    None
}

#[derive(Debug, PartialEq)]
enum Ending {
    /// The scripted route finished: tick and the space state digest.
    Completed { tick: u32, digest: Wide },
    /// The human's craft was destroyed under them.
    CraftLost { tick: u32, phase: u32 },
    /// Bots had taken every craft the human could board.
    NoTransport { tick: u32 },
    /// The human rode as crew and its bot pilot never landed on the enemy deck.
    NotDelivered { tick: u32 },
}

struct PilotRun {
    ending: Ending,
    kill_tick: Option<u32>,
    award: Option<u32>,
    /// The human's share of the sensor's hull loss.
    own_hull: f64,
    sensor_hull: f64,
}

/// Aim the V-wing's falling secondary round along the low arc to a fixed
/// point. The projectile step subtracts gravity before each tick's motion.
fn bombing_sight(from: [f64; 3], mut target: [f64; 3], speed: f64, gravity: f64) -> Option<[f64; 3]> {
    let range = distance(from, target);
    let energy = speed * speed - gravity * (target[1] - from[1]);
    let drop_term = gravity * range;
    let discriminant = energy * energy - drop_term * drop_term;
    if energy <= 0. || discriminant < 0. { return None; }
    let time = v8math::sqrt(2. * range * range / (energy + v8math::sqrt(discriminant)));
    target[1] += 0.5 * gravity * time * (time + SPACE_FIXED_DT);
    Some(target)
}

#[test]
fn the_sortie_aims_above_the_sensor_to_account_for_the_falling_round() {
    let from = [0., 450., 0.];
    let target = [0., 0., 950.];
    let sight = bombing_sight(from, target, 225., 49.).unwrap();
    let time = distance(from, sight) / 225.;
    let height = sight[1] - 0.5 * 49. * time * (time + SPACE_FIXED_DT);
    assert!(height.abs() < 1.);
    assert_eq!(bombing_sight(from, target, 225., 0.), Some(target));
    assert!(bombing_sight(from, target, 35., 49.).is_none());
}

/// The pilot walks to the parked Republic V-wing in the lowest craft slot, takes off, attacks the
/// CIS sensor from a flank, breaks off and returns until it falls, then flies
/// home and lands on its own deck.
fn pilot(b: &mut Battle) -> PilotRun {
    b.advance();
    let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
    let id = {
        let space = b.world.space().unwrap();
        space.fighters.iter()
            .find(|f| f.alive && f.team == 1 && space.profiles[f.profile_index].class_name.contains("vwing"))
            .unwrap().id
    };
    let target = b.world.space_building_by_name("cis_cap1_sensor2").unwrap();
    let starting = b.world.space_building_snapshot(target).unwrap();
    assert!(starting.team == 2 && starting.health == starting.max_health);
    let home = b.world.space().unwrap().fighters[id].position;
    let point = b.world.space().unwrap().buildings.iter().find(|a| a.building_index == target).unwrap().center;
    let seat = loop {
        // As with the player's use key, a bot that reached the V-wing
        // first yields its seat while the craft is still on the deck.
        let at = b.world.space_unit_position(key.reference()).unwrap();
        if b.world.space_nearest_boardable(at, 1) == Some(id) {
            if let Some(s) = b.world.space_board_person(&key, id) {
                assert_eq!(s.seat, 0, "the human takes the V-wing's pilot seat");
                break s;
            }
        }
        assert!(b.tick < 1800, "pilot could not reach the parked fighter on foot");
        walk_input(&mut b.world, key.reference(), home);
        b.advance();
    };
    let space = b.world.space().unwrap();
    let region = space.bounds.landing_zones.iter().find(|r| r.contains(home)).unwrap().clone();
    let home_portal = space.bounds.forcefields.iter()
        .filter(|f| f.authored_opening && f.team == 1)
        .min_by(|a, b| distance(a.center, region.center).total_cmp(&distance(b.center, region.center)))
        .unwrap().center;
    let deck = [region.center[0], home_portal[1], region.center[2]];
    let spawn_direction = space.fighters[id].forward();
    let exit = std::array::from_fn(|i| home[i] + spawn_direction[i] * 240.);
    let flank = [point[0] - 290., point[1] + 800., home[2] + 280.];
    let stage = [point[0] - 190., point[1] + 450., point[2] + 950.];
    println!("BOARDED tick={} craft={id} seat={seat:?}", b.tick);
    let trace = std::env::var_os("BFE_SORTIE_TRACE").is_some();
    let mut phase_start = b.tick;
    let mut absorbed = 0.;
    let bomb = space.profiles[space.fighters[id].profile_index].weapons.iter()
        .find(|w| w.seat == 0 && w.channel == 1).unwrap();
    let (speed, gravity) = (bomb.round_speed(), bomb.gravity);
    // Turn back while the flank still keeps the fighter clear of the
    // cruiser's box turrets. The sensor is on the near side of the hull.
    let abort = 750.;
    let (mut phase, mut took_off, mut round_flank, mut spot) = (0, 0, false, None);
    let mut life = starting.clone();
    let (mut own_hull, mut kill_tick, mut award, mut score_before) = (0., None, None, 0);
    while b.tick < 40_000 {
        if phase == 4 && (b.tick == phase_start || b.tick.is_multiple_of(12)) {
            spot = visible_spot(&mut b.world, id, target);
        }
        let f = &b.world.space().unwrap().fighters[id];
        if !(f.alive && f.generation == seat.generation) {
            return PilotRun { ending: Ending::CraftLost { tick: b.tick, phase }, kill_tick, award, own_hull, sensor_hull: starting.health };
        }
        let energy = b.world.space().unwrap().profiles[f.profile_index].energy_bar;
        let before = phase;
        let input = match phase {
            0 => {
                phase = 1;
                SpacePilotInput { takeoff_or_land: true, ..Default::default() }
            }
            1 => {
                if f.state == SpaceFlightState::Flying {
                    phase = 2;
                    took_off = b.tick;
                }
                SpacePilotInput::default()
            }
            2 => {
                if b.tick - took_off >= 110 {
                    phase = 3;
                }
                SpacePilotInput { throttle: 1.0, boost: true, ..Default::default() }
            }
            3 => {
                if !round_flank && distance(f.position, flank) < 115. {
                    round_flank = true;
                }
                if round_flank && distance(f.position, stage) < 110.0 {
                    phase = 4;
                }
                let mut v = aim(f, if round_flank { stage } else { flank }, 1., false);
                v.boost = f.energy > 0.2 * energy || f.boosting;
                v
            }
            4 => {
                if !life.alive {
                    phase = 6;
                } else if distance(f.position, point) < abort || f.health < 0.65 * f.max_health {
                    phase = 5;
                }
                let sight = spot.and_then(|p| bombing_sight(f.position, p, speed, gravity));
                let mut v = aim(f, sight.unwrap_or(point), -1., phase == 4 && sight.is_some());
                // The drop changes rapidly as the fighter closes. Track the
                // sight more tightly than a waypoint, and wait until the nose
                // settles before committing a six-round clip.
                v.fire_secondary &= v.stick_x.abs() < 0.04 && v.stick_y.abs() < 0.04;
                v.stick_x = (4. * v.stick_x).clamp(-1., 1.);
                v.stick_y = (4. * v.stick_y).clamp(-1., 1.);
                v
            }
            5 => {
                // Brake through the turn, then boost out to the staging point.
                // A damaged ship can recover on the outbound leg to the flank.
                if !life.alive {
                    phase = 6;
                } else if distance(f.position, stage) < 110. {
                    if f.health > 0.72 * f.max_health {
                        phase = 4;
                    } else {
                        round_flank = false;
                        phase = 3;
                    }
                }
                let mut v = aim(f, stage, -1., false);
                if v.stick_x.abs() < 1. && v.stick_y.abs() < 1. {
                    v.throttle = 1.;
                    v.boost = f.energy > 0.2 * energy || f.boosting;
                }
                v
            }
            6 => {
                if distance(f.position, stage) < 110. {
                    phase = 7;
                }
                let mut v = aim(f, stage, 1., false);
                v.boost = f.energy > 25.;
                v
            }
            7 => {
                if distance(f.position, flank) < 110. {
                    phase = 8;
                }
                let mut v = aim(f, flank, 1., false);
                v.boost = f.energy > 25.;
                v
            }
            8 => {
                let outer = [exit[0] + spawn_direction[0] * 135., home[1] + 22., exit[2] + spawn_direction[2] * 135.];
                if distance(f.position, outer) < 55. {
                    phase = 9;
                }
                aim(f, outer, 0.4, false)
            }
            9 => {
                if distance(f.position, exit) < 45. {
                    phase = 10;
                }
                aim(f, exit, -1., false)
            }
            _ => {
                if f.state == SpaceFlightState::Landed {
                    break;
                }
                let mut input = aim(f, deck, -1., false);
                if b.world.space().unwrap().bounds.landing_zone_at(f.position).is_some() {
                    input.takeoff_or_land = f.state == SpaceFlightState::Flying && !f.action_held;
                }
                input
            }
        };
        if trace && (before != phase || ((4..=5).contains(&before) && b.tick.is_multiple_of(120))) {
            let shots: u32 = f.weapons.iter().map(|w| w.shots_fired).sum();
            let visible = if before == 4 { Some(spot.is_some()) } else { None };
            println!("PASS tick={} phase={before}->{phase} phase_ticks={} range={:.1} visible={visible:?} speed={:.1} health={:.0} hits={} shots={shots} shield={:.0} absorbed={absorbed:.0} sensor={:.0}",
                b.tick, b.tick - phase_start, distance(f.position, point), f.airspeed,
                f.health, b.human_hits.len(), life.cur_shield, life.health);
        }
        if before != phase { phase_start = b.tick; }
        if life.alive {
            score_before = b.team_points(1);
        }
        assert!(b.world.space_control_seat(seat, input), "pilot seat lost on tick {}", b.tick);
        b.advance();
        for event in b.world.space().unwrap().events() {
            match *event {
                SpaceEvent::BuildingDestroyed { building, attacker_unit: Some(o), .. } if building == target && o == seat.owner => {
                    kill_tick = Some(b.tick);
                }
                SpaceEvent::BuildingDamaged { building, attacker_unit: Some(o), hull_loss, shield_loss, .. } if building == target && o == seat.owner => {
                    absorbed += shield_loss;
                    own_hull += hull_loss;
                }
                _ => {}
            }
        }
        life = b.world.space_building_snapshot(target).unwrap();
        if let Some(killed) = kill_tick.filter(|k| b.tick <= k + 4 && award.is_none()) {
            let delta = b.team_points(1) - score_before;
            if delta != 0 {
                award = Some(delta);
                println!("SENSOR kill tick={killed} award={delta} human share of hull loss {own_hull:.0} of {:.0}", starting.health);
            }
        }
    }
    let f = &b.world.space().unwrap().fighters[id];
    assert_eq!(f.state, SpaceFlightState::Landed);
    assert!(region.contains(f.position), "landed outside the home deck at {:?}", f.position);
    assert!(b.world.space_leave_seat(seat).is_some());
    PilotRun {
        ending: Ending::Completed { tick: b.tick, digest: b.world.space_state_digest().unwrap() },
        kill_tick, award, own_hull, sensor_hull: starting.health,
    }
}

struct MarineRun {
    ending: Ending,
    boarded: u32,
    landed: Option<u32>,
    /// Peak count of Republic craft aloft with a bot aboard.
    peak_friendly_aloft: usize,
    bot_airborne_ticks: u32,
    rosters: [usize; 2],
}

/// The marine walks to the Republic gunship in the lowest craft slot, or to the nearest free one
/// when a bot has taken it, flies a wide approach onto the CIS deck, lands,
/// leaves the seat and walks for the nearest CIS door while the battle runs to
/// ten minutes. When bots fly every gunship, it boards one waiting on the deck
/// for crew and rides to wherever its bot pilot lands.
fn marine(b: &mut Battle) -> MarineRun {
    b.advance();
    let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
    let gunship = |w: &World, id: usize| {
        let space = w.space().unwrap();
        let f = &space.fighters[id];
        f.alive && f.team == 1 && f.state == SpaceFlightState::Landed
            && space.profiles[f.profile_index].class_name.contains("gunship")
    };
    let free = |w: &World, id: usize| gunship(w, id) && w.space().unwrap().fighters[id].pilot.is_none();
    // A gunship waiting for crew: a bot at the controls and a gunner seat open.
    let crew_seat = |w: &World, id: usize| {
        let space = w.space().unwrap();
        let f = &space.fighters[id];
        if !gunship(w, id) || !f.pilot.is_some_and(|p| !p.is_human) {
            return None;
        }
        (1..space.profiles[f.profile_index].seat_count).find(|&s| f.occupant(s).is_none())
    };
    let first = b.world.space().unwrap().fighters.iter().position(|f| free(&b.world, f.id)).unwrap();
    let (mut target, mut route, mut node) = ((usize::MAX, 0), Vec::new(), 0);
    let mut census = Census::default();
    let (receipt, id, home) = loop {
        let at = b.world.space_unit_position(key.reference()).unwrap();
        let nearest = |w: &World, wanted: &dyn Fn(&World, usize) -> Option<u8>| {
            let space = w.space().unwrap();
            space.fighters.iter().filter_map(|f| wanted(w, f.id).map(|seat| (f.id, seat, distance(f.position, at))))
                .min_by(|x, y| x.2.total_cmp(&y.2)).map(|(id, seat, _)| (id, seat))
        };
        let choice = if free(&b.world, first) { Some((first, 0)) } else {
            nearest(&b.world, &|w, id| free(w, id).then_some(0))
                .or_else(|| nearest(&b.world, &crew_seat))
        };
        let Some(choice) = choice else {
            if b.tick >= 3600 {
                println!("MARINE no gunship to board tick={}", b.tick);
                return census.finish(b, Ending::NoTransport { tick: b.tick }, b.tick, None);
            }
            b.world.space_drive_unit(key.reference(), None, 0., 0., false, None).unwrap();
            b.advance();
            census.observe(&b.world);
            continue;
        };
        let home = b.world.space().unwrap().fighters[choice.0].position;
        if choice != target {
            println!("MARINE walking to gunship {} seat {} tick={}", choice.0, choice.1, b.tick);
            target = choice;
            route = foot_path(&mut b.world, at, home, 8.0);
            node = 0;
        }
        if let Some(seat) = b.world.space_board_seat(&key, choice.0, choice.1) {
            break (seat, choice.0, home);
        }
        assert!(b.tick < 3600, "marine could not reach a gunship, now walking to {choice:?} at {:.1} m", distance(at, home));
        route_walk(&mut b.world, key.reference(), &route, &mut node, home);
        b.advance();
        census.observe(&b.world);
    };
    if receipt.seat != 0 {
        return crew(b, census, &key, receipt);
    }
    let boarded = b.tick;
    println!("MARINE boarded={boarded} craft={id}");
    let sp = b.world.space().unwrap();
    let zone = sp.bounds.landing_zones.iter().find(|r| r.name.starts_with("cis")).unwrap().clone();
    let portal = sp.bounds.forcefields.iter()
        .filter(|field| field.authored_opening && field.team == 2)
        .min_by(|a, b| distance(home, a.center).total_cmp(&distance(home, b.center)))
        .unwrap().center;
    let radius = v8math::hypot(portal[0] - zone.center[0], portal[2] - zone.center[2]);
    let facing = [(portal[0] - zone.center[0]) / radius, 0., (portal[2] - zone.center[2]) / radius];
    let deck = [zone.center[0], portal[1], zone.center[2]];
    let mouth = std::array::from_fn(|i| portal[i] + facing[i] * 52.);
    let wide = [portal[0] + facing[0] * 480., portal[1] + 15., portal[2] + facing[2] * 480.];
    let flank = [home[0] - 980., 690., home[2] + 320.];
    let overhead = [deck[0] + facing[0] * 650., 170., deck[2] + facing[2] * 650.];
    let (mut phase, mut launch, mut wing) = (0, 0, 0);
    let mut landed = None;
    while b.tick < 12_000 && landed.is_none() {
        let f = &b.world.space().unwrap().fighters[id];
        if !(f.alive && f.generation == receipt.generation) {
            return census.finish(b, Ending::CraftLost { tick: b.tick, phase }, boarded, None);
        }
        let energy = b.world.space().unwrap().profiles[f.profile_index].energy_bar;
        let input = match phase {
            0 => {
                phase = 1;
                SpacePilotInput { takeoff_or_land: true, ..Default::default() }
            }
            1 => {
                if f.state == SpaceFlightState::Flying {
                    launch = b.tick;
                    phase = 2;
                }
                SpacePilotInput::default()
            }
            2 => {
                if b.tick - launch > 100 {
                    phase = 3;
                }
                SpacePilotInput { throttle: 1., boost: true, ..Default::default() }
            }
            3 => {
                let wp = [flank, overhead, wide][wing];
                if distance(f.position, wp) < [145., 240., 100.][wing] {
                    if wing < 2 { wing += 1 } else { phase = 4 }
                }
                let mut v = aim(f, wp, 1., false);
                v.boost = f.energy > 0.2 * energy || f.boosting;
                v
            }
            4 => {
                if distance(f.position, mouth) < 55. {
                    phase = 5;
                }
                let mut v = aim(f, mouth, 1., false);
                v.boost = true;
                v
            }
            _ => {
                if f.state == SpaceFlightState::Landed && zone.contains(f.position) {
                    landed = Some(b.tick);
                    continue;
                }
                let mut v = aim(f, deck, if distance(f.position, deck) > 130. { 1. } else { -1. }, false);
                v.takeoff_or_land = zone.contains(f.position)
                    && !f.action_held
                    && f.state == SpaceFlightState::Flying;
                v
            }
        };
        assert!(b.world.space_control_seat(receipt, input), "marine seat lost on tick {}", b.tick);
        b.advance();
        census.observe(&b.world);
    }
    let Some(landed_at) = landed else {
        return census.finish(b, Ending::CraftLost { tick: b.tick, phase }, boarded, None);
    };
    println!("MARINE landed on the CIS deck tick={landed_at} hull={:.0}", b.world.space().unwrap().fighters[id].health);
    assert!(b.world.space_leave_seat(receipt).is_some());
    walk_to_door(b, census, &key, boarded, landed_at)
}

/// Ride a bot-flown gunship as crew. The bot pilot decides where it lands; on
/// the CIS deck the marine leaves its seat and walks for the nearest door.
fn crew(b: &mut Battle, mut census: Census, key: &crate::gen::F3UnitKey, seat: crate::space::SpaceSeat) -> MarineRun {
    let boarded = b.tick;
    println!("MARINE boarded={boarded} craft={} as crew seat {}", seat.fighter, seat.seat);
    let zone = b.world.space().unwrap().bounds.landing_zones.iter().find(|r| r.name.starts_with("cis")).unwrap().clone();
    let mut landed = None;
    while b.tick < 12_000 && landed.is_none() {
        let f = &b.world.space().unwrap().fighters[seat.fighter];
        if !(f.alive && f.generation == seat.generation) {
            return census.finish(b, Ending::CraftLost { tick: b.tick, phase: 0 }, boarded, None);
        }
        if f.state == SpaceFlightState::Landed && zone.contains(f.position) {
            landed = Some(b.tick);
            break;
        }
        b.advance();
        census.observe(&b.world);
    }
    let Some(landed_at) = landed else {
        return census.finish(b, Ending::NotDelivered { tick: b.tick }, boarded, None);
    };
    println!("MARINE delivered on the CIS deck tick={landed_at}");
    assert!(b.world.space_leave_seat(seat).is_some());
    walk_to_door(b, census, key, boarded, landed_at)
}

/// After landing on the CIS deck: walk for the nearest CIS door until the
/// battle reaches ten minutes.
fn walk_to_door(b: &mut Battle, mut census: Census, key: &crate::gen::F3UnitKey, boarded: u32, landed_at: u32) -> MarineRun {
    b.advance();
    census.observe(&b.world);
    let pos = b.world.space_unit_position(key.reference()).unwrap();
    let entrance = b.world.space().unwrap().doors.iter()
        .filter(|d| d.name.starts_with("cis"))
        .min_by(|a, d| distance(a.position, pos).total_cmp(&distance(d.position, pos)))
        .unwrap().trigger_position;
    let route = foot_path(&mut b.world, pos, entrance, 3.5);
    let (mut node, mut walking) = (0, true);
    while b.tick < TEN_MINUTES {
        if walking {
            let alive = key.validate(&b.world.sim.store).ok().is_some_and(|u| u.alive && !u.removed && !u.combat.dead);
            if alive {
                route_walk(&mut b.world, key.reference(), &route, &mut node, entrance);
            } else {
                println!("MARINE killed on the CIS deck tick={}", b.tick);
                walking = false;
            }
        }
        b.advance();
        census.observe(&b.world);
    }
    let digest = b.world.space_state_digest().unwrap();
    census.finish(b, Ending::Completed { tick: b.tick, digest }, boarded, Some(landed_at))
}

#[derive(Default)]
struct Census {
    peak_friendly_aloft: usize,
    bot_airborne_ticks: u32,
    rosters: [usize; 2],
}

impl Census {
    fn observe(&mut self, w: &World) {
        let space = w.space().unwrap();
        let mut friendly = 0;
        for f in space.fighters.iter().filter(|f| f.alive && f.state != SpaceFlightState::Landed) {
            let bots = std::iter::once(f.pilot).chain(f.gunners).flatten().filter(|p| !p.is_human).count();
            self.bot_airborne_ticks += bots as u32;
            friendly += usize::from(bots > 0 && f.team == 1);
        }
        self.peak_friendly_aloft = self.peak_friendly_aloft.max(friendly);
        for team in [1, 2] {
            let n = w.sim.store.spawning.teams[team].characters.iter()
                .filter(|r| w.sim.store.character.get(**r).is_some_and(|c| !c.human)).count();
            self.rosters[team - 1] = self.rosters[team - 1].max(n);
        }
    }

    fn finish(self, b: &Battle, ending: Ending, boarded: u32, landed: Option<u32>) -> MarineRun {
        println!("MARINE ending={ending:?} landed={landed:?} peak_friendly_aloft={} bot_airborne_ticks={} rosters={:?} scores={:?}",
            self.peak_friendly_aloft, self.bot_airborne_ticks, self.rosters, b.world.event_rules().unwrap().team_points());
        MarineRun {
            ending, boarded, landed, peak_friendly_aloft: self.peak_friendly_aloft,
            bot_airborne_ticks: self.bot_airborne_ticks, rosters: self.rosters,
        }
    }
}

fn prepared() -> bool {
    std::env::var_os("BFE_SWBF2_PREPARED").is_some()
}

fn run_pilot(bots: u32, flying: Flying) -> PilotRun {
    let mut b = Battle::start(PILOT, bots, flying);
    let run = pilot(&mut b);
    println!("PILOT ending={:?} kill={:?} award={:?} human_hull={:.0}/{:.0} hits_on_craft={}",
        run.ending, run.kill_tick, run.award, run.own_hull, run.sensor_hull, b.human_hits.len());
    b.print_hits(6);
    run
}

// Measurement, not a check: the standard pilot sortie (`pilot`: walk to the
// V-wing, take off, attack the CIS sensor from a flank, break off when hurt,
// fly home and land) with both teams' bots flying, over seeds (BFE_SEEDS,
// default 1..=12), under the AI setting BFE_SPACE_AI (classic or enhanced).
// One SORTIE line per seed: how it ended and when (seconds from boarding),
// the sensor hull the human took, his award, and hits on his craft by source.
#[test]
#[ignore = "requires the prepared Space Assault mission; prints a table"]
fn prepared_space_sortie_survival() {
    if !prepared() {
        return;
    }
    let ai = std::env::var("BFE_SPACE_AI").unwrap_or_else(|_| "classic".into());
    let seeds: Vec<u32> = std::env::var("BFE_SEEDS").ok()
        .map_or_else(|| (1..=12).collect(), |s| s.split(',').filter_map(|v| v.parse().ok()).collect());
    for seed in seeds {
        let Ok(mut b) = Battle::start_seeded(("spa6", "cw", "rep"), "ass", PILOT, POPULATION, Flying::Both, seed) else { continue };
        // Start beside the craft the sortie flies (the script's walk is not what is measured).
        b.advance();
        let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
        let seat_at = {
            let space = b.world.space().unwrap();
            space.fighters.iter()
                .find(|f| f.alive && f.team == 1 && space.profiles[f.profile_index].class_name.contains("vwing"))
                .map(|f| f.seat_world_position(&space.profiles[f.profile_index], 0))
        };
        if let Some(at) = seat_at {
            put_soldier(&mut b.world, key.reference(), at);
        }
        let Ok(run) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pilot(&mut b))) else {
            println!("SORTIE ai={ai} seed={seed} ending=script_failed");
            continue;
        };
        let (how, at) = match run.ending {
            Ending::Completed { tick, .. } => ("home", tick),
            Ending::CraftLost { tick, phase } => (if phase < 4 { "lost_on_the_way" } else { "lost" }, tick),
            Ending::NoTransport { tick } => ("no_craft", tick),
            Ending::NotDelivered { tick } => ("not_delivered", tick),
        };
        let mut by: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
        for (_, hull, _, from) in &b.human_hits {
            *by.entry(from.clone()).or_default() += hull;
        }
        println!("SORTIE ai={ai} seed={seed} ending={how} t={:.1} sensor_hull_by_human={:.0}/{:.0} kill={} award={:?} hits={} by={by:?}",
            f64::from(at) / 60., run.own_hull, run.sensor_hull, run.kill_tick.is_some(), run.award, b.human_hits.len());
    }
}

fn run_marine(bots: u32, flying: Flying) -> MarineRun {
    let mut b = Battle::start(MARINE, bots, flying);
    let run = marine(&mut b);
    b.print_hits(6);
    run
}

fn completed_pilot_sortie(run: &PilotRun, alone: bool) {
    assert!(matches!(run.ending, Ending::Completed { .. }), "{:?}", run.ending);
    assert!(run.kill_tick.is_some(), "the sensor kill was not credited to the human");
    assert_eq!(run.award, Some(18), "the mission's award for the sensor");
    if alone {
        assert!((run.own_hull - run.sensor_hull).abs() < 0.001, "the human did {} of {}", run.own_hull, run.sensor_hull);
    } else {
        // Friendly bots may share the sensor's damage. The kill and award stay the human's.
        assert!(run.own_hull > 0.);
    }
}

#[test]
#[ignore = "requires prepared Space Yavin with the scripted Imperial hangar shield"]
fn prepared_yavin_imperial_pilots_fly_through_the_live_shield() {
    if !prepared() { return }
    let mut battle = Battle::start_seeded(
        ("spa1", "gcw", "all"), "ass", "all_inf_pilot", POPULATION, Flying::Both, 479,
    ).unwrap();
    let shield = battle.world.space().unwrap().buildings.iter()
        .find(|b| b.name.eq_ignore_ascii_case("imp_cap_stardestroyer_shield1"))
        .expect("the mission script controls this shield");
    let body = shield.bodies[0].expect("shield must still have collision for soldiers and weapons");
    assert!(battle.world.collision.body_enabled(body));
    let mut exited = false;
    // The first bomber and transport were both caught on this face. At
    // tick 2102 the transport's crew could drop items at over 3,000 m/s.
    while battle.tick < 2400 {
        battle.advance();
        let space = battle.world.space().unwrap();
        for f in &space.fighters {
            if !f.alive || f.pilot.is_none() || !space.profiles[f.profile_index].class_name.starts_with("imp_") {
                continue;
            }
            assert_ne!(f.contact_body, body as i32, "fighter {} at tick {}", f.id, battle.tick);
            exited |= f.state == SpaceFlightState::Flying && space.bounds.landing_zone_at(f.position).is_none();
        }
    }
    assert!(exited, "an Imperial pilot should clear the hangar");
    assert_eq!(battle.world.battle_faults(), 0);
}

#[test]
#[ignore = "requires a prepared 2005 Conquest map with scripted flyer paths"]
fn prepared_scripted_flyer_paths() {
    if !prepared() { return }
    let map = std::env::var("BFE_SWBF2_FLYER_MAP").unwrap_or_else(|_| "bs1".into());
    for (era, side, class) in [("cw", "rep", "rep_inf_ep3_rifleman"), ("gcw", "all", "all_inf_rifleman")] {
        let mut b = Battle::start_seeded((&map, era, side), "con", class, POPULATION, Flying::Both, 479).unwrap();
        b.advance();
        let paths = &b.world.ai.flyer_paths;
        let count = paths.iter().filter(|(_, p)| p.enabled == Some(true)).count();
        let diag = &b.world.mission_view().unwrap().host.diagnostics;
        assert_eq!(count, 19, "{map} {era} {diag:?}");
        assert_eq!(diag.not_implemented_total + diag.refused_writes, 0, "{diag:?}");
        let space = b.world.space().unwrap();
        println!("{map} {era} enabled={count} pads={} exits={}", space.pads.len(), space.pilots.routes.exits.len());
        while b.tick < 3600 && b.world.space_pilot_census().unwrap().scripted_nodes_reached == 0 {
            b.advance();
        }
        let census = b.world.space_pilot_census().unwrap();
        println!("{map} {era} tick={} boarded={} scripted_launches={} nodes_reached={}",
            b.tick, census.boardings, census.scripted_launches, census.scripted_nodes_reached);
        assert!(census.scripted_launches > 0 && census.scripted_nodes_reached > 0, "{census:?}");
        assert_eq!(b.world.battle_faults(), 0);
    }
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_pilot_sortie_alone() {
    if !prepared() { return }
    completed_pilot_sortie(&run_pilot(0, Flying::Both), true);
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_pilot_sortie_among_mission_bots_without_pilots() {
    if !prepared() { return }
    completed_pilot_sortie(&run_pilot(POPULATION, Flying::Nobody), true);
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_pilot_sortie_while_its_own_team_flies() {
    if !prepared() { return }
    completed_pilot_sortie(&run_pilot(POPULATION, Flying::OwnTeam), false);
}

/// Both teams fly: the scripted route ends either at home or when enemy fire
/// destroys the craft. The human gets the pilot seat even if a bot boarded first.
#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_pilot_sortie_while_both_teams_fly() {
    if !prepared() { return }
    let run = run_pilot(POPULATION, Flying::Both);
    if let Ending::CraftLost { .. } = run.ending { return }
    completed_pilot_sortie(&run, false);
}

fn delivered_marine(run: &MarineRun, population: bool) {
    assert!(run.boarded < 3600 && run.landed.is_some(), "{:?}", run.ending);
    assert!(matches!(run.ending, Ending::Completed { tick: TEN_MINUTES, .. }), "{:?}", run.ending);
    if population {
        assert_eq!(run.rosters, [31, 32]);
    }
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_marine_delivery_alone() {
    if !prepared() { return }
    let run = run_marine(0, Flying::Both);
    delivered_marine(&run, false);
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_marine_delivery_among_mission_bots_without_pilots() {
    if !prepared() { return }
    let run = run_marine(POPULATION, Flying::Nobody);
    delivered_marine(&run, true);
    assert_eq!(run.bot_airborne_ticks, 0);
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_marine_delivery_while_its_own_team_flies() {
    if !prepared() { return }
    let run = run_marine(POPULATION, Flying::OwnTeam);
    delivered_marine(&run, true);
    assert!(run.peak_friendly_aloft > 0 && run.bot_airborne_ticks > 0);
}

#[test]
#[ignore = "requires the prepared Space Assault mission"]
fn prepared_marine_delivery_while_both_teams_fly() {
    if !prepared() { return }
    let run = run_marine(POPULATION, Flying::Both);
    if let Ending::CraftLost { .. } | Ending::NoTransport { .. } | Ending::NotDelivered { .. } = run.ending { return }
    delivered_marine(&run, true);
}

/// The scripted Republic pilot in the prepared Space one-flag battle: he walks
/// to the parked V-wing, takes off, flies through the flag floating in open
/// space (a craft takes it by touch in a space battle) and into his team's
/// capture region beside its capital ship, where the mission's own script
/// scores the capture.
#[test]
#[ignore = "requires the prepared Space one-flag mission"]
fn prepared_pilot_takes_the_space_flag_and_captures_it() {
    if !prepared() { return }
    let mut b = Battle::start_mode("1flag", PILOT, 0, Flying::Both);
    b.advance();
    let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
    let character = b.world.sim.store.unit.get(key.reference()).unwrap().character.unwrap();
    let id = {
        let space = b.world.space().unwrap();
        space.fighters.iter()
            .find(|f| f.alive && f.team == 1 && space.profiles[f.profile_index].class_name.contains("vwing"))
            .unwrap().id
    };
    let (flag_home, goal) = {
        let ctf = b.world.event_rules().and_then(|r| r.ctf()).expect("a flag battle");
        let goal = ctf.region(b"1flag_rep_cap").expect("the Republic capture region");
        (ctf.flags[0].home(), ctf.regions[goal as usize].centre)
    };
    let above = [goal[0], flag_home[1] + 150., goal[2]];
    let home = b.world.space().unwrap().fighters[id].position;
    let seat = loop {
        if let Some(s) = b.world.space_board_seat(&key, id, 0) {
            break s;
        }
        assert!(b.tick < 1800, "pilot could not reach the parked fighter on foot");
        walk_input(&mut b.world, key.reference(), home);
        b.advance();
    };
    let carrier = |b: &Battle| b.world.event_rules().and_then(|r| r.ctf()).and_then(|c| c.flags[0].carrier);
    let (mut phase, mut took_off, mut taken) = (0, 0, None);
    let points_before = b.team_points(1);
    let (mut markers, mut marked) = (Vec::new(), None);
    while b.tick < 20_000 && b.team_points(1) == points_before {
        let f = &b.world.space().unwrap().fighters[id];
        if b.tick.is_multiple_of(60) || !f.alive {
            println!("FLAG_RUN tick={} phase={phase} at={:?} health={:.0} to_flag={:.0} to_goal={:.0}", b.tick,
                f.position.map(|v| v.round()), f.health, distance(f.position, flag_home), distance(f.position, goal));
        }
        assert!(f.alive && f.generation == seat.generation, "craft lost on tick {}", b.tick);
        let input = match phase {
            0 => { phase = 1; SpacePilotInput { takeoff_or_land: true, ..Default::default() } }
            1 => {
                if f.state == SpaceFlightState::Flying { phase = 2; took_off = b.tick; }
                SpacePilotInput::default()
            }
            2 => {
                if b.tick - took_off >= 110 { phase = 3; }
                SpacePilotInput { throttle: 1.0, ..Default::default() }
            }
            // Through the flag, slowing as he closes on it.
            3 => {
                if carrier(&b) == Some(character) { phase = 4; taken = Some(b.tick); }
                aim(f, flag_home, if distance(f.position, flag_home) < 150. { 0.2 } else { 1. }, false)
            }
            // Over the top, well clear of the ships, then down into the region.
            4 => {
                b.world.marker_sights(&mut markers);
                marked = super::super::state::sole_region(&markers, 1).map(|at| markers[at].position);
                if distance(f.position, above) < 80. { phase = 5; }
                aim(f, above, 1., false)
            }
            _ => aim(f, goal, 0.6, false),
        };
        assert!(b.world.space_control_seat(seat, input), "pilot seat lost on tick {}", b.tick);
        b.advance();
    }
    let taken = taken.expect("the flag was never taken");
    // The HUD's scoring zone: the one region the script marked for his team was the one that scored.
    assert_eq!(marked, Some(goal), "the region marked for the Republic while it had the flag");
    println!("SPACE_FLAG taken tick={taken} captured tick={} points={:?}", b.tick, [b.team_points(1), b.team_points(2)]);
    assert_eq!(b.team_points(1), points_before + 1, "the capture scores one point for the Republic");
    assert_eq!(carrier(&b), None, "a captured flag goes home");
}

// Measurement, not a check: every craft standing on its pad when each prepared
// Space Assault mission starts, how high its origin stands over the deck under
// its pad, its LandedHeight and the provisional collision rule it replaced.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_parked_craft_heights() {
    if !prepared() {
        return;
    }
    for (map, era) in [("spa1", "gcw"), ("spa3", "cw"), ("spa6", "cw"), ("spa7", "cw"), ("spa8", "gcw"), ("spa9", "gcw")] {
        let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), bfe_family::GameFamily::Swbf2);
        let side = if era == "cw" { "rep" } else { "all" };
        let options = Options {
            family: GameFamily::Swbf2, mode: "ass".into(), practice_target: None, map: map.into(),
            side: side.into(), unit: None, seed: 81, heroes: false, enhanced: false, name: None, bots: Bots::default(),
        };
        let selection = MissionSelection { family: GameFamily::Swbf2, map: map.into(), era: era.into(), mode: "ass".into(), seed: 81 };
        let mut world = World::new();
        let preferences = MissionPreferences { bots_per_team: Some(0), direct_spawn: true, ..Default::default() };
        let (admitted, _, _) = admit_developer_mission(&mut world, &files, &options, &selection, preferences).unwrap();
        world.step_init(&admitted.setup);
        let space = world.space().unwrap();
        for f in space.fighters.iter().filter(|f| f.alive && f.state == SpaceFlightState::Landed) {
            let Some(pad) = space.pads.get(f.pad_index) else { continue };
            let p = &space.profiles[f.profile_index];
            println!(
                "PARKED {map} {:32} pad_y={:8.3} deck_y={:8.3} origin_over_deck={:6.3} landed_height={} provisional={:6.3}",
                p.class_name, pad.position[1], pad.floor_y, f.position[1] - pad.floor_y,
                p.landed_height.map_or("-".to_string(), |h| format!("{h:6.3}")),
                -p.contact_bounds_min[1] + crate::space::flight::PROVISIONAL_GEAR_CLEARANCE_Y,
            );
        }
    }
}

// Every craft of a prepared Clone Wars space mission standing on its pad: rounds
// along lines from the middle of its bay outwards and back. Each is stopped alike
// both ways. Of the lines that cross nothing drawn (each drawn triangle tried in
// turn, apart from the hull the rounds meet), all pass the Republic gunship but in
// Classic, where its closed hull stops them. Lines something else in the hangar
// stops are left out.
#[test]
#[ignore = "requires the prepared Space Assault missions"]
fn prepared_parked_craft_stop_rounds_alike_from_both_sides() {
    if !prepared() {
        return;
    }
    let mut drawn = std::collections::BTreeMap::new();
    let mut bay = Vec::new();
    for ai in ["enhanced", "off", "classic"] {
        let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), bfe_family::GameFamily::Swbf2);
        let options = Options {
            family: GameFamily::Swbf2, mode: "ass".into(), practice_target: None, map: "spa7".into(),
            side: "rep".into(), unit: None, seed: 81, heroes: false, enhanced: ai == "enhanced", name: None,
            bots: Bots::read(ai, "medium", "full"),
        };
        let selection = MissionSelection { family: GameFamily::Swbf2, map: "spa7".into(), era: "cw".into(), mode: "ass".into(), seed: 81 };
        let mut world = World::new();
        let preferences = MissionPreferences { bots_per_team: Some(0), direct_spawn: true, ..Default::default() };
        let (admitted, journal, _) = admit_developer_mission(&mut world, &files, &options, &selection, preferences).unwrap();
        // The display reads the mission's own query.
        let query = &journal.resources.query;
        assert_eq!(crate::world::admit::query_draws_hulls(&bfe_content::mission::Query::parse(query)), ai != "classic", "{query}");
        world.step_init(&admitted.setup);
        let id = crate::units::f3::collision_world_in(&world.units);
        let space = world.space().unwrap();
        let parked: Vec<usize> = space.fighters.iter().filter(|f| f.alive && f.state == SpaceFlightState::Landed).map(|f| f.id).collect();
        assert!(!parked.is_empty());
        for f in &space.fighters {
            let profile = &space.profiles[f.profile_index];
            let Some(hull) = profile.parked_hull else { continue };
            let tree = &world.collision.state.trees[hull.tree as usize];
            let crate::collision::Corners::F32(p) = &world.collision.state.positions[tree.positions] else { panic!("f32") };
            let at = |i: u32| -> [f64; 3] { std::array::from_fn(|k| f64::from(p[i as usize * 3 + k])) };
            let triangles: Vec<[[f64; 3]; 3]> = tree.index.as_chunks::<3>().0.iter().map(|t| [at(t[0]), at(t[1]), at(t[2])]).collect();
            drawn.entry(profile.class_name.clone()).or_insert(triangles);
        }
        for craft in parked {
            let space = world.space().unwrap();
            let f = space.fighters[craft].clone();
            let profile = space.profiles[f.profile_index].clone();
            let class = profile.class_name.clone();
            // The places a player enters the battle at in a craft that stands here.
            let spawns: Vec<_> = (0..profile.spawn_point_count).filter_map(|slot| f.mobile_spawn_on_deck(&profile, slot, &mut world.collision, id)).collect();
            let spawns = spawns.iter().filter(|p| f.encloses(&profile, &world.collision.state, [p[0], p[1], p[2]], 0.9)).count();
            // Where a man standing on the deck round it is closed in.
            let deck = f.position[1] - profile.rest_height();
            let closed = (-20..=20).flat_map(|x| (-20..=20).map(move |z| (x, z)))
                .filter(|&(x, z)| f.encloses(&profile, &world.collision.state, [f.position[0] + f64::from(x) * 0.5, deck, f.position[2] + f64::from(z) * 0.5], 0.9)).count();
            let world_at = |p| crate::collision::apply_matrix4(&f.matrix, p);
            let mut lines = Vec::new();
            for z in [0.5, 1.75, 3.0] {
                for y in [-1.4, -1.0, -0.6, -0.2] {
                    for pitch in [-0.2, 0.0, 0.2] {
                        for i in 0..36 {
                            let turn = f64::from(i) * std::f64::consts::PI / 18. + 0.01;
                            let flat = 12. * v8math::cos(pitch);
                            lines.push(([0., y, z], [flat * v8math::cos(turn), y + 12. * v8math::sin(pitch), z + flat * v8math::sin(turn)]));
                        }
                    }
                }
            }
            let mut cast = |alive: bool| -> Vec<[bool; 2]> {
                let mut space = world.space.take().unwrap();
                space.fighters[craft].alive = alive;
                space.fighters[craft].sync_collision_body(&profile, &mut world.collision, id, world.movement.flags_mut());
                world.space = Some(space);
                lines.iter().map(|&(a, b)| {
                    let (a, b) = (world_at(a), world_at(b));
                    let mut stopped = |a: [f64; 3], b: [f64; 3]| {
                        let d: [f64; 3] = std::array::from_fn(|k| b[k] - a[k]);
                        let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                        crate::units::native::ordnance_cast_in(&mut world, id, a, d.map(|v| v / length), length, None, false, false).is_some()
                    };
                    [stopped(a, b), stopped(b, a)]
                }).collect()
            };
            let (without, with) = (cast(false), cast(true));
            let (mut clear, mut open, mut solid, mut through) = (0, 0, 0, 0);
            for ((&(a, b), without), with) in lines.iter().zip(without).zip(with) {
                if without != [false; 2] { continue; }
                assert_eq!(with[0], with[1], "{class} ai={ai} {a:?} {b:?}");
                if drawn[&class].iter().any(|t| crosses(a, b, t)) {
                    solid += 1;
                    through += usize::from(!with[0]);
                } else {
                    clear += 1;
                    open += usize::from(!with[0]);
                }
            }
            println!("BAY {class:32} ai={ai:8} nothing drawn: {open}/{clear} pass; something drawn: {through}/{solid} pass; closed-in places {closed}, spawns {spawns}");
            if class.contains("gunship") && class.starts_with("rep") { bay.push((ai, clear, open)); }
        }
    }
    assert!(!bay.is_empty());
    for (ai, clear, open) in bay {
        assert!(clear > 100 && open == if ai == "classic" { 0 } else { clear }, "{ai}: {open}/{clear}");
    }
}

// Whether the line from `a` to `b` crosses triangle `t`, from either side.
fn crosses(a: [f64; 3], b: [f64; 3], t: &[[f64; 3]; 3]) -> bool {
    let sub = |a: [f64; 3], b: [f64; 3]| -> [f64; 3] { std::array::from_fn(|k| a[k] - b[k]) };
    let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (d, e1, e2) = (sub(b, a), sub(t[1], t[0]), sub(t[2], t[0]));
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det == 0. { return false; }
    let from = sub(a, t[0]);
    let q = cross(from, e1);
    let (u, v, at) = (dot(from, p) / det, dot(d, q) / det, dot(e2, q) / det);
    u >= 0. && v >= 0. && u + v <= 1. && (0. ..=1.).contains(&at)
}

// Measurement, not a check: each Space craft's drawn lowest point in its parked
// pose (the takeoff clip's first frame, posed as the client poses it), against
// its LandedHeight: how far the drawn craft would hang over (+) or sink into (-)
// the deck it rests on.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_parked_craft_drawn_gaps() {
    if !prepared() {
        return;
    }
    use bfe_content::value::Object;
    use std::rc::Rc;
    let mut seen = std::collections::BTreeSet::new();
    for (map, era) in [("spa1", "gcw"), ("spa6", "cw"), ("spa8", "gcw")] {
        let files = bfe_content::files::DirFiles::from_resolved_root(prepared_root(), bfe_family::GameFamily::Swbf2);
        let side = if era == "cw" { "rep" } else { "all" };
        let query = format!("?map={map}&side={side}&era={era}&ai=classic&seed=81&mission={map}{}_ass", &era[..1]);
        let battle = bfe_content::battle::Battle::load_for_family(&bfe_content::battle::Loader::new(&files), GameFamily::Swbf2, map, &query).unwrap();
        let floors = battle.swbf2.as_ref().map(|s| s.craft_model_floors.clone()).unwrap_or_default();
        for s in &battle.sides {
            let read = |name: &str| bfe_content::files::Files::read(&files, &format!("sides/{}/{name}", s.name));
            let (Some(json), Some(buf), Some(index)) = (read("craftrigs.json"), read("craftrigs.bin"), read("craftrigs_index.bin")) else { continue };
            let rigs = bfe_content::json::parse_bytes(&json).unwrap();
            for rig in bfe_content::content::craft_rigs(&battle, &s.name, &rigs, &buf, &index).unwrap() {
                let Some(def) = s.units.get(&rig.class) else { continue };
                if !matches!(def.get("base").and_then(bfe_content::Value::as_str), Some("flyer" | "commandflyer")) || !seen.insert(rig.class.clone()) {
                    continue;
                }
                let bones = bfe_content::Value::Object(Rc::new(Object::from_written(vec![(Rc::from("bones"), rig.bones.clone())])));
                let desc = bfe_pose::rig::content::hull_records(&bfe_content::Value::Null, &bones, &[], Vec::new(), true);
                let root = desc.bones.iter().position(|b| matches!(b.name.to_ascii_lowercase().as_str(), "dummyroot" | "dummy_root")).unwrap_or(0);
                let mut hull = bfe_pose::rig::hull::HullRig::new(&desc);
                let node = hull.tree.node_mut(hull.root);
                node.matrix_auto_update = false;
                node.matrix = three::Matrix4::default();
                for (i, &n) in hull.bones.iter().enumerate() {
                    let node = hull.tree.node_mut(n);
                    node.copy_quaternion(&hull.bind_q[i]);
                    node.position = hull.bind_p[i];
                }
                if let Some(source) = &rig.takeoff {
                    let clip = bfe_pose::rig::content::clip(source);
                    let mut pose = bfe_pose::Pose::new(hull.bones.len(), root as i32);
                    pose.add(&clip, 0.0, 1.0, false);
                    pose.apply_out();
                    for (i, &n) in hull.bones.iter().enumerate() {
                        if pose.w[i] > 1e-6 {
                            let q = &pose.out[7 * i..];
                            let node = hull.tree.node_mut(n);
                            node.set_quaternion(q[0], q[1], q[2], q[3]);
                            node.position.set(q[4], q[5], q[6]);
                        }
                    }
                }
                hull.tree.update_matrix_world(hull.root, true);
                let mut bottom = f64::INFINITY;
                for part in &rig.parts {
                    let bone = part.record.get("bone").and_then(bfe_content::Value::as_str);
                    let m = hull.named(bone).map(|id| hull.tree.node(id).matrix_world.elements);
                    for v in part.data.chunks_exact(8) {
                        let (x, y, z) = (f64::from(v[0]), f64::from(v[1]), f64::from(v[2]));
                        let h = m.map_or(y, |m| m[1] * x + m[5] * y + m[9] * z + m[13]);
                        bottom = bottom.min(h);
                    }
                }
                let floor = floors.iter().find(|(m, _)| m.eq_ignore_ascii_case(&rig.model)).map(|&(_, f)| f);
                let landed = crate::space::flight::class_landed_height(def, floor);
                // The clip's own move of the root bone at its first and last frames.
                let root_moves: Vec<String> = [0.0, 1.0].iter().map(|&lift| {
                    let Some(source) = &rig.takeoff else { return "-".to_string() };
                    let clip = bfe_pose::rig::content::clip(source);
                    let mut pose = bfe_pose::Pose::new(hull.bones.len(), root as i32);
                    pose.add(&clip, lift * source.duration, 1.0, false);
                    pose.apply_out();
                    if pose.w[root] <= 1e-6 {
                        return "none".to_string();
                    }
                    let q = &pose.out[7 * root..];
                    let b = hull.bind_p[root];
                    format!("({:+.3},{:+.3},{:+.3})", q[4] - b.x, q[5] - b.y, q[6] - b.z)
                }).collect();
                let root_name = desc.bones.get(root).map_or("-".to_string(), |b| b.name.clone());
                // The lowest drawn point at lift 0 and 1 with the root kept where it binds.
                let bottoms: Vec<String> = [0.0, 1.0].iter().map(|&lift| {
                    let Some(source) = &rig.takeoff else { return "-".to_string() };
                    let clip = bfe_pose::rig::content::clip(source);
                    let mut pose = bfe_pose::Pose::new(hull.bones.len(), root as i32);
                    pose.add(&clip, lift * source.duration, 1.0, false);
                    pose.apply_out();
                    for (i, &n) in hull.bones.iter().enumerate() {
                        let node = hull.tree.node_mut(n);
                        if pose.w[i] > 1e-6 {
                            let q = &pose.out[7 * i..];
                            node.set_quaternion(q[0], q[1], q[2], q[3]);
                            node.position.set(q[4], q[5], q[6]);
                        } else {
                            node.copy_quaternion(&hull.bind_q[i]);
                            node.position = hull.bind_p[i];
                        }
                        if i == root {
                            node.position = hull.bind_p[i];
                        }
                    }
                    hull.tree.update_matrix_world(hull.root, true);
                    let mut low = (f64::INFINITY, "", [0.0; 3]);
                    for part in &rig.parts {
                        let bone = part.record.get("bone").and_then(bfe_content::Value::as_str);
                        let m = hull.named(bone).map(|id| hull.tree.node(id).matrix_world.elements);
                        for v in part.data.chunks_exact(8) {
                            let (x, y, z) = (f64::from(v[0]), f64::from(v[1]), f64::from(v[2]));
                            let p = m.map_or([x, y, z], |m| [
                                m[0] * x + m[4] * y + m[8] * z + m[12],
                                m[1] * x + m[5] * y + m[9] * z + m[13],
                                m[2] * x + m[6] * y + m[10] * z + m[14],
                            ]);
                            if p[1] < low.0 {
                                low = (p[1], bone.unwrap_or("-"), p);
                            }
                        }
                    }
                    format!("{:.3}@{}({:.2},{:.2})", low.0, low.1, low.2[0], low.2[2])
                }).collect();
                println!("STRIPPED {map} {:32} bottom_lift0={} bottom_lift1={}", rig.class, bottoms[0], bottoms[1]);
                println!(
                    "DRAWN {map} {:32} bind_floor={:7.3} parked_bottom={:7.3} landed_height={} gap={} root={root_name} root_move_lift0={} lift1={}",
                    rig.class, floor.unwrap_or(f64::NAN), bottom,
                    landed.map_or("-".into(), |h| format!("{h:6.3}")),
                    landed.map_or("-".into(), |h| format!("{:+6.3}", h + bottom)),
                    root_moves[0], root_moves[1],
                );
            }
        }
    }
}

/// The prepared Space Assault missions with their sides and their two soldier
/// classes each.
const SPACE_MISSIONS: [(&str, &str); 6] = [("spa1", "gcw"), ("spa3", "cw"), ("spa6", "cw"), ("spa7", "cw"), ("spa8", "gcw"), ("spa9", "gcw")];

fn space_classes(era: &str) -> [(&'static str, [&'static str; 2]); 2] {
    if era == "cw" {
        [("rep", ["rep_inf_ep3_pilot", "rep_inf_ep3_marine"]), ("cis", ["cis_inf_pilot", "cis_inf_marine"])]
    } else {
        [("all", ["all_inf_pilot", "all_inf_marine"]), ("imp", ["imp_inf_pilot", "imp_inf_marine"])]
    }
}

pub(super) fn put_soldier(world: &mut World, unit: Ref<Unit>, at: [f64; 3]) {
    if let Some(crate::gen::UnitBody::Soldier(body)) = world.sim.store.unit.get_mut(unit).map(|u| &mut u.soldier) {
        body.previous = at;
        body.position = at;
        body.settled = at;
        body.velocity = [0.; 3];
    }
}

// Measurement, not a check: on every prepared Space Assault mission, for each
// side and soldier class, the player stands at the exit point of each parked
// craft and presses use through the same calls the player's key goes through.
// One BOARD line per craft: its class, team, pad, distance from the player's
// spawn, and yes or the reason for no.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_boarding_matrix() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    let modes = std::env::var("BFE_BOARD_MODES").unwrap_or_else(|_| "ass,1flag".into());
    // BFE_BOARD_BOTS: bots a team, flying; the test starts five seconds in.
    let bots: u32 = std::env::var("BFE_BOARD_BOTS").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        for mode in modes.split(',') {
            for (side, classes) in space_classes(era) {
                for class in classes {
                    let mut b = match Battle::start_on((map, era, side), mode, class, bots, if bots > 0 { Flying::Both } else { Flying::Nobody }) {
                        Ok(b) => b,
                        Err(e) => { println!("BOARD {map} {mode} {side} {class} admission failed: {e}"); continue }
                    };
                    for _ in 0..if bots > 0 { 300 } else { 3 } {
                        b.advance();
                    }
                    let Some(key) = b.world.space_player_unit(b.admitted.handles.player) else {
                        println!("BOARD {map} {mode} {side} {class} no player unit");
                        continue;
                    };
                    let team = key.validate(&b.world.sim.store).map(|u| u.team as i32).unwrap_or(-1);
                    let spawn = b.world.space_unit_position(key.reference()).unwrap();
                    let parked: Vec<usize> = b.world.space().unwrap().fighters.iter()
                        .filter(|f| f.alive && f.state == SpaceFlightState::Landed).map(|f| f.id).collect();
                    let (mut home_yes, mut home_all) = (0, 0);
                    for id in parked {
                        let (cls, craft_team, pad, points, from_spawn) = {
                            let space = b.world.space().unwrap();
                            let f = &space.fighters[id];
                            let p = &space.profiles[f.profile_index];
                            let pad = space.pads.get(f.pad_index).map_or(String::from("-"), |p| format!("{}(team {}) pad_y={:.2} deck_y={:.2}", p.name, p.team, p.position[1], p.floor_y));
                            let pad = format!("{pad} craft_y={:.2}", f.position[1]);
                            // The exit point, then a metre out from each side of the hull, at its bottom.
                            let (r, u, fw) = (f.right(), f.up(), f.forward());
                            let (lo, hi) = (p.contact_bounds_min, p.contact_bounds_max);
                            let at = |x: f64, z: f64| -> [f64; 3] { std::array::from_fn(|i| f.position[i] + r[i] * x + u[i] * lo[1] + fw[i] * z) };
                            let mid = [(lo[0] + hi[0]) / 2., (lo[2] + hi[2]) / 2.];
                            let points = [("exit", f.dismount_position(p)), ("right", at(hi[0] + 1., mid[1])), ("left", at(lo[0] - 1., mid[1])),
                                ("front", at(mid[0], hi[2] + 1.)), ("back", at(mid[0], lo[2] - 1.))];
                            (p.class_name.clone(), f.team, pad, points, distance(spawn, f.position))
                        };
                        let mut results = Vec::new();
                        for (name, point) in points {
                            if b.world.space().unwrap().fighters[id].state != SpaceFlightState::Landed {
                                results.push(format!("{name}:gone({:?})", b.world.space().unwrap().fighters[id].state));
                                continue;
                            }
                            // Dropped there, the soldier settles on whatever deck is there.
                            put_soldier(&mut b.world, key.reference(), [point[0], point[1] + 0.5, point[2]]);
                            for _ in 0..60 {
                                b.world.space_drive_unit(key.reference(), None, 0., 0., false, None);
                                b.advance();
                            }
                            if !key.validate(&b.world.sim.store).is_ok_and(|u| u.alive && !u.combat.dead) {
                                results.push(format!("{name}:killed"));
                                break;
                            }
                            let feet = b.world.space_unit_position(key.reference()).unwrap();
                            let nearest = b.world.space_nearest_boardable(feet, team);
                            let result = match nearest {
                                None if craft_team != team => "no(team)".to_string(),
                                None => "no(none)".to_string(),
                                Some(n) => match b.world.space_board_person(&key, n) {
                                    Some(seat) => {
                                        let r = if seat.fighter == id { "yes".to_string() } else { format!("other({n})") };
                                        assert!(b.world.space_leave_seat(seat).is_some());
                                        r
                                    }
                                    None if n != id => format!("no(nearest {n})"),
                                    None => format!("no(reach feet_y={:.2})", feet[1]),
                                },
                            };
                            results.push(format!("{name}:{result}"));
                        }
                        let any = results.iter().any(|r| r.ends_with(":yes"));
                        let result = format!("{} {}", if any { "yes" } else { "NO" }, results.join(" "));
                        let home = from_spawn < 300.;
                        if home {
                            home_all += 1;
                            home_yes += usize::from(result.starts_with("yes"));
                        }
                        println!("BOARD {map} {mode} {side} {class} player_team={team} craft={id} {cls} craft_team={craft_team} pad={pad} from_spawn={from_spawn:.0} home={home} -> {result}");
                    }
                    println!("BOARDSUM {map} {mode} {era} {side} {class} player_team={team} home_boardable={home_yes}/{home_all}");
                }
            }
        }
    }
}

// Measurement, not a check: on every prepared Space Assault mission, each
// side's player takes each craft class parked in his hangar, is set hovering
// over each registered landing region, lands, gets out and stands. One LAND
// line per landing: where the craft rests against the deck the soldier then
// stands on (sink < 0 = the craft's LandedHeight point under that deck), and
// where the soldier was put out and came to stand.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_landing_heights() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        for (side, [class, _]) in space_classes(era) {
            let mut b = match Battle::start_on((map, era, side), "ass", class, 0, Flying::Nobody) {
                Ok(b) => b,
                Err(e) => { println!("LAND {map} {side} admission failed: {e}"); continue }
            };
            for _ in 0..3 {
                b.advance();
            }
            let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
            let team = key.validate(&b.world.sim.store).map(|u| u.team as i32).unwrap();
            let spawn = b.world.space_unit_position(key.reference()).unwrap();
            let mut seen = std::collections::BTreeSet::new();
            let crafts: Vec<usize> = b.world.space().unwrap().fighters.iter()
                .filter(|f| f.alive && f.state == SpaceFlightState::Landed && f.team == team && distance(spawn, f.position) < 300.)
                .filter(|f| seen.insert(b.world.space().unwrap().profiles[f.profile_index].class_name.clone()))
                .map(|f| f.id).collect();
            let zones: Vec<_> = b.world.space().unwrap().bounds.landing_zones.clone();
            let pads: Vec<_> = b.world.space().unwrap().pads.clone();
            for id in crafts {
                let (parked, parked_turn) = { let f = &b.world.space().unwrap().fighters[id]; (f.position, f.quaternion) };
                // Inside each hangar: 20 m and 35 m ahead of each pad (the way its craft face), over that pad's deck.
                for pad in &pads {
                    let m = &pad.matrix;
                    let grid: Vec<[f64; 3]> = [20., 35.].iter().map(|&a| [pad.position[0] + m[8] * a, pad.floor_y, pad.position[2] + m[10] * a]).collect();
                    let zone = zones.iter().find(|z| z.contains([grid[0][0], pad.floor_y + 2., grid[0][2]])).map_or("-".to_string(), |z| z.name.clone());
                    for (point, spot) in grid.iter().enumerate() {
                        let (cls, rest, at_seat, alive) = {
                            let space = b.world.space().unwrap();
                            let f = &space.fighters[id];
                            let p = &space.profiles[f.profile_index];
                            (p.class_name.clone(), p.rest_height(), f.seat_world_position(p, 0), f.alive)
                        };
                        if !alive {
                            println!("LAND {map} {side} craft {id} lost");
                            break;
                        }
                        put_soldier(&mut b.world, key.reference(), at_seat);
                        let Some(seat) = b.world.space_board_seat(&key, id, 0) else {
                            let u = b.world.sim.store.unit.get(key.reference()).map(|u| (u.alive, u.combat.dead));
                            let f = &b.world.space().unwrap().fighters[id];
                            println!("LAND {map} {side} {cls} could not board player={u:?} craft_state={:?} pilot={}", f.state, f.pilot.is_some());
                            break;
                        };
                        let floor = spot[1];
                        let hover = [spot[0], floor + rest + 5., spot[2]];
                        let ray_y = {
                            let w = &mut *b.world;
                            let space = w.space.as_deref().unwrap();
                            let ignore = space.fighters[id].kernel_body.map_or(-1, |k| k as i32);
                            crate::space::flight::cast_flyer_ray(hover, [0., -1., 0.], 64., ignore, &space.bounds, &mut w.collision, space.collision_world)
                                .map(|(_, hit, _)| hit.py)
                        };
                        {
                            let f = &mut b.world.space_mut().unwrap().fighters[id];
                            f.position = hover;
                            f.velocity = [0.; 3];
                            f.airspeed = 0.;
                            f.gear = 0.;
                            f.state = SpaceFlightState::Flying;
                            f.state_time = 0.;
                        }
                        let mut landed = None;
                        for t in 0..900 {
                            let f = &b.world.space().unwrap().fighters[id];
                            if f.state == SpaceFlightState::Landed || !f.alive {
                                landed = Some(t);
                                break;
                            }
                            let input = SpacePilotInput { takeoff_or_land: f.state == SpaceFlightState::Flying && !f.action_held, ..Default::default() };
                            b.world.space_control_seat(seat, input);
                            b.advance();
                        }
                        let (craft, state) = { let f = &b.world.space().unwrap().fighters[id]; (f.position, f.state) };
                        let head = format!("LAND {map} {side} {cls} pad={}(team {}) zone={zone} point={point} at=({:.0},{:.0}) pad_deck={:.2} ray_y={}",
                            pad.name, pad.team, spot[0], spot[2], floor, ray_y.map_or("-".into(), |y| format!("{y:.2}")));
                        let (Some(ticks), SpaceFlightState::Landed) = (landed, state) else {
                            println!("{head} not landed state={state:?} y={:.2}", craft[1]);
                            // Set down level on the deck at this point (an exit needs a deck under it), a tick
                            // to place its hull there, and out; with no clear side there, the same on its
                            // own pad. The next landing then starts from a seat that can be left.
                            for at in [[spot[0], floor + rest, spot[2]], parked] {
                                if let Some(f) = b.world.space_mut().unwrap().fighters.get_mut(id).filter(|f| f.alive) {
                                    f.state = SpaceFlightState::Landed;
                                    f.position = at;
                                    f.quaternion = parked_turn;
                                    f.velocity = [0.; 3];
                                }
                                b.advance();
                                if b.world.space_leave_seat(seat).is_some() {
                                    break;
                                }
                            }
                            continue;
                        };
                        let Some(exit) = b.world.space_leave_seat(seat) else {
                            println!("{head} landed but could not leave");
                            continue;
                        };
                        for _ in 0..60 {
                            b.world.space_drive_unit(key.reference(), None, 0., 0., false, None);
                            b.advance();
                        }
                        let stood = b.world.space_unit_position(key.reference()).unwrap();
                        let bottom = craft[1] - rest;
                        println!(
                            "{head} ticks={ticks} craft_y={:.2} rest={rest:.2} rest_point={bottom:.2} over_ray={} over_pad_deck={:+.2} exit_y={:.2} stood_y={:.2} exit_vs_stood={:+.2} stood_vs_rest_point={:+.2}",
                            craft[1], ray_y.map_or("-".into(), |y| format!("{:+.2}", bottom - y)), bottom - floor, exit[1], stood[1], exit[1] - stood[1], stood[1] - bottom,
                        );
                    }
                }
            }
        }
    }
}

// Measurement, not a check: with the mission's bots flying, how many craft
// stand parked in each team's hangar (alive, landed, within 300 m of a pad
// of that team) every five seconds for two minutes from the start, with their crews.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_parked_census() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        let [(side, [class, _]), _] = space_classes(era);
        let Ok(mut b) = Battle::start_on((map, era, side), "ass", class, 16, Flying::Both) else { continue };
        for second in 0..=120 {
            if second % 5 == 0 {
                let space = b.world.space().unwrap();
                let mut line = format!("PARKED {map} t={second:3}");
                for team in [1, 2] {
                    let home: Vec<_> = space.pads.iter().filter(|p| p.team == team).map(|p| p.position).collect();
                    let near = |q: [f64; 3]| home.iter().any(|&p| distance(p, q) < 300.);
                    let landed = space.fighters.iter().filter(|f| f.alive && f.team == team && f.state == SpaceFlightState::Landed && near(f.position));
                    let (mut empty, mut bot) = (0, 0);
                    for f in landed {
                        if f.occupied() { bot += 1 } else { empty += 1 }
                    }
                    let alive = space.fighters.iter().filter(|f| f.alive && f.team == team).count();
                    line += &format!(" team{team}: parked_empty={empty} parked_crewed={bot} alive={alive}");
                }
                println!("{line}");
            }
            for _ in 0..60 {
                b.advance();
            }
        }
    }
}

// Measurement, not a check: time to die on a set pass. On Space Mygeeto with the
// mission's bots flying (16 a side), the human Republic pilot boards a parked
// craft (BFE_TTD_CRAFT, default arc170; also vwing, gunship), takes off, and flies
// at full throttle without boost or evasion at a point 250 m over the CIS ship's
// sensor, then straight on along that line, for at most two minutes. Seeds
// BFE_SEEDS (default 1..=12). One TTD line per seed: seconds from clearing the
// hangar's region to death (or "alive"), hull every 5 s, enemy craft pointing at
// him within 800 m every 5 s, and the hull lost by source (craft class or ship
// object name).
#[test]
#[ignore = "requires the prepared Space Assault mission; prints a table"]
fn prepared_space_time_to_die() {
    if !prepared() {
        return;
    }
    let want = std::env::var("BFE_TTD_CRAFT").unwrap_or_else(|_| "arc170".into());
    let seeds: Vec<u32> = std::env::var("BFE_SEEDS").ok()
        .map_or_else(|| (1..=12).collect(), |s| s.split(',').filter_map(|v| v.parse().ok()).collect());
    for seed in seeds {
        let Ok(mut b) = Battle::start_seeded(("spa6", "cw", "rep"), "ass", PILOT, 16, Flying::Both, seed) else { continue };
        b.advance();
        let key = b.world.space_player_unit(b.admitted.handles.player).unwrap();
        let Some(id) = b.world.space().unwrap().fighters.iter()
            .find(|f| f.alive && f.team == 1 && f.state == SpaceFlightState::Landed && !f.occupied()
                && b.world.space().unwrap().profiles[f.profile_index].class_name.contains(want.as_str()))
            .map(|f| f.id) else { println!("TTD seed={seed} no parked {want}"); continue };
        let at_seat = { let s = b.world.space().unwrap(); let f = &s.fighters[id]; f.seat_world_position(&s.profiles[f.profile_index], 0) };
        put_soldier(&mut b.world, key.reference(), at_seat);
        let Some(seat) = b.world.space_board_seat(&key, id, 0) else { println!("TTD seed={seed} could not board"); continue };
        let class = { let s = b.world.space().unwrap(); s.profiles[s.fighters[id].profile_index].class_name.clone() };
        let sensor = b.world.space_building_by_name("cis_cap1_sensor2").unwrap();
        let point = b.world.space().unwrap().buildings.iter().find(|a| a.building_index == sensor).unwrap().center;
        let goal = [point[0], point[1] + 250., point[2]];
        let (mut took_off, mut clear, mut line, mut dir) = (None, None::<u32>, String::new(), None::<[f64; 3]>);
        let start_hits = b.human_hits.len();
        let mut died = None;
        while b.tick < 60 * 150 {
            let space = b.world.space().unwrap();
            let f = &space.fighters[id];
            if !(f.alive && f.generation == seat.generation) {
                died = Some(b.tick);
                break;
            }
            if clear.is_none() && f.state == SpaceFlightState::Flying && space.bounds.landing_zone_at(f.position).is_none() {
                clear = Some(b.tick);
            }
            if let Some(c) = clear {
                if (b.tick - c).is_multiple_of(300) {
                    let chasers = space.fighters.iter().filter(|o| {
                        if !o.alive || o.team != 2 || o.state != SpaceFlightState::Flying {
                            return false;
                        }
                        let d = distance(o.position, f.position);
                        let to: [f64; 3] = std::array::from_fn(|i| (f.position[i] - o.position[i]) / v8math::max(d, 1e-6));
                        let fw = o.forward();
                        d < 800. && to[0] * fw[0] + to[1] * fw[1] + to[2] * fw[2] > 0.9
                    }).count();
                    line += &format!(" t{}={:.0}%/{chasers}", (b.tick - c) / 60, 100. * f.health / f.max_health);
                }
                if b.tick - c >= 60 * 120 {
                    break;
                }
            }
            let input = match took_off {
                None if f.state == SpaceFlightState::Landed => SpacePilotInput { takeoff_or_land: !f.action_held, ..Default::default() },
                None if f.state == SpaceFlightState::Flying => { took_off = Some(b.tick); SpacePilotInput { throttle: 1.0, ..Default::default() } }
                None => SpacePilotInput::default(),
                Some(t) if b.tick - t < 110 => SpacePilotInput { throttle: 1.0, ..Default::default() },
                Some(_) => {
                    // At the point, keep the line it was flown on.
                    if dir.is_none() && distance(f.position, goal) < 150. {
                        dir = Some(f.forward());
                    }
                    let to = dir.map_or(goal, |d| std::array::from_fn(|i| f.position[i] + d[i] * 1000.));
                    aim(f, to, 1., false)
                }
            };
            b.world.space_control_seat(seat, input);
            b.advance();
        }
        let mut by: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
        for (_, hull, _, from) in &b.human_hits[start_hits..] {
            *by.entry(from.clone()).or_default() += hull;
        }
        let ttd = match (died, clear) {
            (Some(d), Some(c)) => format!("{:.1}", f64::from(d - c) / 60.),
            (Some(_), None) => "died_in_hangar".into(),
            (None, _) => "alive".into(),
        };
        println!("TTD {class} seed={seed} ttd={ttd} hits={}{line} by={by:?}", b.human_hits.len() - start_hits);
    }
}

/// Whether two craft standing on a deck share floor: their collision boxes,
/// turned by their headings, overlap seen from above (separating axes) and
/// their heights overlap.
fn decks_overlap(space: &crate::space::SpaceBattlefield, a: &SpaceFighter, b: &SpaceFighter) -> bool {
    let rect = |f: &SpaceFighter| {
        let p = &space.profiles[f.profile_index];
        let (lo, hi) = (p.contact_bounds_min, p.contact_bounds_max);
        let (r, n) = (f.right(), f.forward());
        let flat = |v: [f64; 3]| { let l = v8math::max(v8math::hypot(v[0], v[2]), 1e-9); [v[0] / l, v[2] / l] };
        let (r, n) = (flat(r), flat(n));
        let corners: Vec<[f64; 2]> = [(lo[0], lo[2]), (hi[0], lo[2]), (hi[0], hi[2]), (lo[0], hi[2])].iter()
            .map(|&(x, z)| [f.position[0] + r[0] * x + n[0] * z, f.position[2] + r[1] * x + n[1] * z]).collect();
        (corners, [r, n], [f.position[1] + lo[1], f.position[1] + hi[1]])
    };
    let (ca, axa, ya) = rect(a);
    let (cb, axb, yb) = rect(b);
    if ya[1] < yb[0] || yb[1] < ya[0] {
        return false;
    }
    axa.iter().chain(axb.iter()).all(|ax| {
        let span = |c: &[[f64; 2]]| c.iter().map(|p| p[0] * ax[0] + p[1] * ax[1]).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), d| (v8math::min(l, d), v8math::max(h, d)));
        let (sa, sb) = (span(&ca), span(&cb));
        sa.0 < sb.1 && sb.0 < sa.1
    })
}

// Measurement, not a check: over seeds (BFE_SEEDS, default 1..=12) of every
// Space Assault mission with its bots flying (BFE_MINUTES, default 5), how
// often two craft share deck floor. One OVERLAP line per new pair: who came
// last (a craft landing onto another, a craft made on a pad another stands
// on, or neither), the pad or landing region, and both classes and teams.
// One LANDINGS line per seed: craft that set down, by team.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_landing_overlaps() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    let seeds: Vec<u32> = std::env::var("BFE_SEEDS").ok()
        .map_or_else(|| (1..=12).collect(), |s| s.split(',').filter_map(|v| v.parse().ok()).collect());
    let minutes: u32 = std::env::var("BFE_MINUTES").ok().and_then(|s| s.parse().ok()).unwrap_or(5);
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        let [(side, [class, _]), _] = space_classes(era);
        for &seed in &seeds {
            let Ok(mut b) = Battle::start_seeded((map, era, side), "ass", class, 16, Flying::Both, seed) else {
                println!("OVERLAP {map} seed={seed} admission failed");
                continue;
            };
            let mut seen = std::collections::BTreeSet::new();
            let mut pairs = std::collections::BTreeSet::new();
            let mut state: Vec<(u32, SpaceFlightState)> = Vec::new();
            let (mut landings, mut overlaps) = ([0u32; 3], [0u32; 3]);
            for tick in 0..minutes * 3600 {
                b.advance();
                if tick % 10 != 0 {
                    continue;
                }
                let space = b.world.space().unwrap();
                // What happened since the last look: craft made (new generation) or set down.
                let mut fresh = Vec::new();
                let mut set_down = Vec::new();
                state.resize(space.fighters.len(), (u32::MAX, SpaceFlightState::Flying));
                for f in space.fighters.iter().filter(|f| f.alive) {
                    let (generation, was) = state[f.id];
                    if seen.insert((f.id, f.generation)) && f.state == SpaceFlightState::Landed && generation != f.generation {
                        fresh.push(f.id);
                    } else if f.state == SpaceFlightState::Landed && was != SpaceFlightState::Landed {
                        set_down.push(f.id);
                        landings[f.team.clamp(0, 2) as usize] += 1;
                    }
                    state[f.id] = (f.generation, f.state);
                }
                let resting = |f: &&SpaceFighter| f.alive && matches!(f.state, SpaceFlightState::Landed | SpaceFlightState::Landing);
                let craft: Vec<&SpaceFighter> = space.fighters.iter().filter(resting).collect();
                for (i, a) in craft.iter().enumerate() {
                    for c in &craft[i + 1..] {
                        if !decks_overlap(space, a, c) {
                            continue;
                        }
                        let key = (a.id, a.generation, c.id, c.generation);
                        if !pairs.insert(key) {
                            continue;
                        }
                        let (last, how) = if fresh.contains(&c.id) { (c, "made_on_occupied_pad") } else if fresh.contains(&a.id) { (a, "made_on_occupied_pad") }
                            else if set_down.contains(&c.id) || c.state == SpaceFlightState::Landing { (c, "landed_onto") }
                            else if set_down.contains(&a.id) || a.state == SpaceFlightState::Landing { (a, "landed_onto") } else { (c, "other") };
                        let other = if last.id == a.id { c } else { a };
                        overlaps[last.team.clamp(0, 2) as usize] += 1;
                        let zone = space.bounds.landing_zone_at(last.position).map_or("-".to_string(), |z| z.name.clone());
                        let class = |f: &SpaceFighter| space.profiles[f.profile_index].class_name.clone();
                        println!(
                            "OVERLAP {map} seed={seed} t={:.1} {how} last={}(team {}, {:?}, crew={}) on={}(team {}, {:?}, crew={}) zone={zone} pad={} dy={:+.2} flat={:.1}",
                            f64::from(tick) / 60., class(last), last.team, last.state, last.occupied(), class(other), other.team, other.state, other.occupied(),
                            space.pads.get(other.pad_index).map_or("-", |p| p.name.as_str()), last.position[1] - other.position[1],
                            v8math::hypot(last.position[0] - other.position[0], last.position[2] - other.position[2]),
                        );
                    }
                }
            }
            println!("LANDINGS {map} seed={seed} team1={} team2={} overlaps team1={} team2={}", landings[1], landings[2], overlaps[1], overlaps[2]);
        }
    }
}

// Measurement, not a check: the deck a landing craft finds in every hangar.
// Over a grid round each pad (3 m over its deck), the craft's downward deck
// ray against the same ray through every collision. One DECK line per point
// where they differ or the craft's ray finds no deck at the pad's height.
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_hangar_decks() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        let [(side, [class, _]), _] = space_classes(era);
        let Ok(mut b) = Battle::start_on((map, era, side), "ass", class, 0, Flying::Nobody) else { continue };
        b.advance();
        let w = &mut *b.world;
        let space = w.space.as_deref().unwrap();
        let (mut same, mut odd) = (0, 0);
        for pad in &space.pads {
            let m = pad.matrix;
            for i in -4..=4 {
                for k in -2..=6 {
                    let (x, z) = (f64::from(i) * 6., f64::from(k) * 6.);
                    let at = [pad.position[0] + m[0] * x + m[8] * z, pad.floor_y + 3., pad.position[2] + m[2] * x + m[10] * z];
                    let flyer = crate::space::flight::cast_flyer_ray(at, [0., -1., 0.], 64., -1, &space.bounds, &mut w.collision, space.collision_world)
                        .map(|(code, hit, _)| (code, hit.py));
                    let any = w.collision.ray_hit(space.collision_world as u32,
                        crate::collision::Ray { ox: at[0], oy: at[1], oz: at[2], dx: 0., dy: -1., dz: 0. }, 64., -1).map(|(code, hit)| (code, hit.py));
                    let deck = |y: Option<f64>| y.is_some_and(|y| (y - pad.floor_y).abs() < 0.6);
                    if flyer.map(|h| h.1) == any.map(|h| h.1) && deck(flyer.map(|h| h.1)) {
                        same += 1;
                        continue;
                    }
                    odd += 1;
                    let zone = space.bounds.landing_zones.iter().find(|z| z.contains([at[0], pad.floor_y + 2., at[2]]));
                    println!("DECK {map} pad={}(team {}) off=({x:+.0},{z:+.0}) at=({:.1},{:.1}) pad_deck={:.2} flyer={flyer:?} all={any:?} zone={:?}",
                        pad.name, pad.team, at[0], at[2], pad.floor_y, zone.map(|z| (z.name.clone(), z.floor_y)));
                }
            }
        }
        println!("DECKSUM {map} same_deck={same} other={odd}");
    }
}

// Measurement, not a check: each landing region seen from above, one REGION
// row per 3 m strip: the height the craft's deck ray finds under each 3 m cell
// against the deck of the region's nearest pad ('.' within 0.6 m, '+' higher,
// a digit for every 3 m lower, '_' nothing within 64 m).
#[test]
#[ignore = "requires the prepared Space Assault missions; prints a table"]
fn prepared_space_landing_region_maps() {
    if !prepared() {
        return;
    }
    let only = std::env::var("BFE_BOARD_MAP").ok();
    for (map, era) in SPACE_MISSIONS {
        if only.as_deref().is_some_and(|m| m != map) {
            continue;
        }
        let [(side, [class, _]), _] = space_classes(era);
        let Ok(mut b) = Battle::start_on((map, era, side), "ass", class, 0, Flying::Nobody) else { continue };
        b.advance();
        let w = &mut *b.world;
        let space = w.space.as_deref().unwrap();
        for zone in &space.bounds.landing_zones {
            let Some(pad) = space.pads.iter().min_by(|a, c| distance(a.position, zone.center).total_cmp(&distance(c.position, zone.center))) else { continue };
            let deck = pad.floor_y;
            let m = zone.matrix;
            println!("REGION {map} {} team={} recorded_floor={:?} deck={deck:.2} (pad {}) half={:?}", zone.name, zone.team, zone.floor_y, pad.name, zone.half_extents);
            let (nx, nz) = ((zone.half_extents[0] / 3.).ceil() as i32, (zone.half_extents[2] / 3.).ceil() as i32);
            for k in -nz..=nz {
                let mut row = String::new();
                for i in -nx..=nx {
                    let (x, z) = (f64::from(i) * 3., f64::from(k) * 3.);
                    let at = [m[0] * x + m[8] * z + m[12], deck + 3., m[2] * x + m[10] * z + m[14]];
                    let hit = crate::space::flight::cast_flyer_ray(at, [0., -1., 0.], 64., -1, &space.bounds, &mut w.collision, space.collision_world)
                        .map(|(_, hit, _)| hit.py - deck);
                    row.push(match hit {
                        None => '_',
                        Some(d) if d.abs() < 0.6 => '.',
                        Some(d) if d > 0. => '+',
                        Some(d) => char::from_digit(((-d / 3.).ceil() as u32).min(9), 10).unwrap(),
                    });
                }
                println!("REGION {map} {} z={:+4.0} {row}", zone.name, f64::from(k) * 3.);
            }
        }
    }
}
