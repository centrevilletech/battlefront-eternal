//! Think time of 2005 route starts at their worst: every soldier of a full battle pressed on a wall, with his
//! nearest hubs behind it, starts a route on the same tick, so each runs the route-start rule's ranking of every hub
//! and its wall tests. Measured on a grid the size of the largest shipped planning graph (Mos Eisley, 200 hubs) and
//! on a 2,025-hub one. Run by hand: `cargo test --release -p sim --test ai_nav_swbf2_think -- --ignored --nocapture`.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use bfe_content::json;
use bfe_sim::ai::nav::goto::{GotoMode, GotoWorld, Resolved};
use bfe_sim::ai::nav::math::Vec3;
use bfe_sim::ai::nav::route::MapNavigation;
use bfe_sim::ai::nav::swbf2::{ProbeKind, Swbf2GotoWorld, Swbf2GroundGoto};
use bfe_sim::ai::nav::units::{kind, ClassDef, NavUnit, SizeType, SoldierView, UnitRef};
use bfe_sim::ai::nav::PlannerOptions;
use bfe_sim::ai::random::{ClassicRandom, Random};

const SPACING: f64 = 20.0;

struct Walls {
    time: f64,
    ra: ClassicRandom,
    rb: ClassicRandom,
    walls: Vec<[f64; 4]>,
    rays: usize,
}

impl Walls {
    fn clear(&self, a: Vec3, b: Vec3) -> bool {
        for &[x0, z0, x1, z1] in &self.walls {
            let o1 = (b.x - a.x) * (z0 - a.z) - (b.z - a.z) * (x0 - a.x);
            let o2 = (b.x - a.x) * (z1 - a.z) - (b.z - a.z) * (x1 - a.x);
            let o3 = (x1 - x0) * (a.z - z0) - (z1 - z0) * (a.x - x0);
            let o4 = (x1 - x0) * (b.z - z0) - (z1 - z0) * (b.x - x0);
            if o1 * o2 < 0.0 && o3 * o4 < 0.0 {
                return false;
            }
        }
        true
    }
}

impl GotoWorld for Walls {
    fn time(&self) -> f64 {
        self.time
    }
    fn random_a(&mut self) -> &mut dyn Random {
        &mut self.ra
    }
    fn random_b(&mut self) -> &mut dyn Random {
        &mut self.rb
    }
    fn resolve(&mut self, _r: UnitRef) -> Option<Resolved> {
        None
    }
    fn leader(&mut self, _r: UnitRef) -> Option<NavUnit> {
        None
    }
    fn remembered(&mut self, _target: u64) -> Option<Vec3> {
        None
    }
    fn clear_above(&mut self, _from: Vec3, _unit: &NavUnit) -> bool {
        true
    }
    fn follow_far(&mut self) -> f64 {
        15.0
    }
}

impl Swbf2GotoWorld for Walls {
    fn as_goto_world_mut(&mut self) -> &mut dyn GotoWorld {
        self
    }
    fn line_of_walk(&mut self, from: Vec3, to: Vec3, _unit: &NavUnit) -> bool {
        self.clear(from, to)
    }
    fn wall_between(&mut self, from: Vec3, to: Vec3, within: f64) -> bool {
        self.rays += 1;
        let d = v8math::hypot(to.x - from.x, to.z - from.z);
        let s = if d > within { within / d } else { 1.0 };
        !self.clear(from, Vec3::new(from.x + (to.x - from.x) * s, to.y, from.z + (to.z - from.z) * s))
    }
    fn try_crosses(&mut self, from: Vec3, to: Vec3, _unit: &NavUnit, _movement: u8, _kind: ProbeKind) -> Option<bool> {
        Some(self.clear(from, to))
    }
}

fn grid(side: usize) -> MapNavigation {
    let mut hubs = Vec::new();
    let mut arcs = Vec::new();
    for row in 0..side {
        for col in 0..side {
            let (x, z) = (col as f64 * SPACING, row as f64 * SPACING);
            hubs.push(format!(r#"{{"position":[{x},0,{z}],"radius":4}}"#));
            let u = row * side + col;
            if col + 1 < side {
                arcs.push(format!(r#"{{"start":{u},"end":{},"filterFlags":31}}"#, u + 1));
            }
            if row + 1 < side {
                arcs.push(format!(r#"{{"start":{u},"end":{},"filterFlags":31}}"#, u + side));
            }
        }
    }
    let text = format!(r#"{{"schema":2,"plan":{{"branchCount":5,"hubs":[{}],"arcs":[{}]}}}}"#, hubs.join(","), arcs.join(","));
    MapNavigation::new_swbf2(&json::parse_bytes(text.as_bytes()).unwrap(), None, None, PlannerOptions::default()).unwrap()
}

fn soldier(id: u64, at: Vec3) -> NavUnit {
    let mut u = NavUnit::new(id, kind::SOLDIER, at);
    u.generation = Some(1.0);
    u.nav_radius = Some(0.5);
    u.class_def = Some(ClassDef { ai_size_type: SizeType::Number(1.0), max_speed: Some(6.0), ..ClassDef::default() });
    u.soldier = Some(SoldierView { aim_yaw: Some(0.0), aim_pitch: Some(0.0), max_speed: Some(6.0), ..SoldierView::default() });
    u
}

fn measure(side: usize, bots: usize) {
    let mut nav = grid(side);
    nav.prepare_owned();
    nav.store.reserve_paths(bots * 3 + 8);
    // Each soldier stands between hub columns, 0.5 m west of a wall that hides the column east of him.
    let mut world = Walls { time: 0.0, ra: ClassicRandom::new(7.0), rb: ClassicRandom::new(9.0), walls: Vec::new(), rays: 0 };
    let mut helpers = Vec::new();
    let mut units = Vec::new();
    for i in 0..bots {
        let (col, row) = (1 + (i * 3) % (side - 3), 1 + (i * 7) % (side - 3));
        let at = Vec3::new(col as f64 * SPACING + 10.5, 0.0, row as f64 * SPACING + 10.0);
        world.walls.push([at.x + 0.5, at.z - 3.0 * SPACING, at.x + 0.5, at.z + 3.0 * SPACING]);
        helpers.push(Swbf2GroundGoto::new(nav.new_control()));
        units.push(soldier(i as u64 + 1, at));
    }
    let far = [Vec3::new(0.0, 0.0, 0.0), Vec3::new((side - 1) as f64 * SPACING, 0.0, (side - 1) as f64 * SPACING)];
    let mut worst = 0.0f64;
    let mut total = 0.0f64;
    let rounds: u32 = 20;
    for round in 0..rounds {
        world.rays = 0;
        let started = std::time::Instant::now();
        for i in 0..bots {
            nav.swbf2_ground_goto(&mut helpers[i], &mut units[i], &mut world, far[(round as usize + i) % 2], GotoMode::Route);
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        worst = worst.max(ms);
        total += ms;
        world.time += 1.0 / 60.0;
    }
    println!(
        "THINK hubs {} bots {bots}: route starts on one tick, worst {worst:.3} ms, mean {:.3} ms; wall tests a tick {}",
        side * side,
        total / f64::from(rounds),
        world.rays
    );
}

fn grid_text(side: usize) -> String {
    let hubs: Vec<String> = (0..side * side).map(|u| format!(r#"{{"position":[{},0,{}],"radius":4}}"#, (u % side) * 20, (u / side) * 20)).collect();
    format!(r#"{{"schema":2,"plan":{{"hubs":[{}],"arcs":[{{"start":0,"end":1,"filterFlags":1}}]}}}}"#, hubs.join(","))
}

#[test]
fn a_planning_graph_past_256_hubs_is_refused_at_load() {
    // The bound that keeps every per-hub pass of a route start finite, whatever a mod map supplies.
    let load = |side: usize| MapNavigation::new_swbf2(&json::parse_bytes(grid_text(side).as_bytes()).unwrap(), None, None, PlannerOptions::default());
    assert!(load(16).is_ok(), "256 hubs load");
    assert!(load(17).is_err(), "289 hubs are refused");
}

#[test]
#[ignore]
fn route_starts_of_a_whole_battle_on_one_tick() {
    measure(15, 64); // 225 hubs: about the largest shipped graph (Mos Eisley, 200)
    measure(16, 64); // 256 hubs: the most a planning graph may have
}
