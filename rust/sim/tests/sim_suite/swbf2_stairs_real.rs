//! Integration tests of the 2005 soldier step rule against prepared 2005 map
//! collision (`BFE_SWBF2_PREPARED`). Geometry features are discovered directly
//! from each map's collision mesh without fixed map coordinates.

use bfe_content::{
    bvh::{build, Positions},
    collision::{mask, CollisionLayerBytes, MapCollision},
};
use bfe_family::GameFamily;
use bfe_sim::{
    collision::{CollisionOwner, State as CollisionState},
    movement::{
        soldier::{
            swbf2::{
                Actions, ControlSpeed, State as ProfileState, Step, Tuning,
                DEFAULT_GETUP_BACK_SECONDS, DEFAULT_GETUP_FRONT_SECONDS,
            },
            Input, Mover, V3,
        },
        MovementOwner,
    },
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

const DT: f64 = 1.0 / 60.0;

fn swbf2_tuning() -> Tuning {
    let speed = |forward, strafe, turn| ControlSpeed { forward, strafe, turn };
    Tuning {
        stand: speed(1.0, 1.0, 1.0),
        crouch: speed(0.5, 0.5, 1.0),
        sprint: speed(1.75, 0.4, 0.5),
        jump: speed(0.04, 0.04, 0.4),
        jet: speed(0.8, 0.65, 0.4),
        jetpack: None,
        roll: speed(0.0, 0.0, 0.4),
        tumble: speed(0.0, 0.0, 0.2),
        sprint_accelerate_time: 0.25,
        energy_capacity: 60.0,
        energy_floor: 0.0,
        energy_restore: 6.0,
        energy_restore_idle: 9.0,
        energy_drain_sprint: 16.0,
        energy_min_sprint: 8.0,
        energy_cost_jump: 2.0,
        energy_cost_jump_sprint: None,
        energy_cost_roll: 12.0,
        jump_height: 2.0,
        jump_forward_speed_factor: 1.25,
        jump_strafe_speed_factor: 0.75,
        roll_speed_factor: 2.0,
        roll_frames: 20,
        recover_from_tumble: false,
        getup_front_seconds: DEFAULT_GETUP_FRONT_SECONDS,
        getup_back_seconds: DEFAULT_GETUP_BACK_SECONDS,
    }
}

fn load_map(root: &Path, map_name: &str) -> (MapCollision, u32, CollisionState) {
    let dir = root.join("maps").join(map_name);
    let pos = fs::read(dir.join("collision.bin")).expect("collision.bin");
    let idx = fs::read(dir.join("collision_index.bin")).expect("collision_index.bin");
    let poly = fs::read(dir.join("collision_poly.bin")).expect("collision_poly.bin");
    let mask_bytes = fs::read(dir.join("collision_mask.bin")).ok();
    let terr_pos = fs::read(dir.join("terrain_collision.bin")).ok();
    let terr_idx = fs::read(dir.join("terrain_collision_index.bin")).ok();
    let terrain = match (terr_pos.as_deref(), terr_idx.as_deref()) {
        (Some(p), Some(i)) if !p.is_empty() && !i.is_empty() => Some((p, i)),
        _ => None,
    };
    let layer = CollisionLayerBytes {
        positions: &pos,
        indices: &idx,
        polygons: &poly,
        masks: mask_bytes.as_deref(),
    };
    let map = MapCollision::load_composed(&[layer], terrain, None).expect("load_composed");
    let buildings = build(Positions::F32(&map.positions), &map.indices);
    let terrain_tree = map
        .has_terrain
        .then(|| build(Positions::F32(&map.terrain_positions), &map.terrain_indices));
    let mut owner = CollisionOwner::new();
    let installed = bfe_content::install::install(&mut owner, &map, &buildings, terrain_tree.as_ref())
        .expect("install");
    (map, installed.world, owner.state)
}

struct RealRig {
    collision: CollisionState,
    movement: MovementOwner,
    id: u32,
    tuning: Tuning,
    state: ProfileState,
}

impl RealRig {
    fn new(world: u32, collision: CollisionState) -> Self {
        let tuning = swbf2_tuning();
        let mut movement = MovementOwner::new();
        movement.select_family(GameFamily::Swbf2).unwrap();
        let id = movement.new_mover(world as usize, |mover| {
            mover.grounded = true;
            mover.max_speed = 7.0;
            mover.max_strafe = 5.0;
            mover.dive_time = 0.6;
        });
        Self {
            collision,
            movement,
            id,
            tuning,
            state: ProfileState::new(&tuning),
        }
    }

    fn place(&mut self, pos: V3, yaw: f64) {
        self.state = ProfileState::new(&self.tuning);
        let m = self.movement.mover(self.id);
        m.position = pos;
        m.settled = pos;
        m.velocity = V3::ZERO;
        m.aim_yaw = yaw;
        m.grounded = true;
        for _ in 0..30 {
            self.tick(Input::default(), Actions::default());
        }
    }

    fn tick(&mut self, input: Input, actions: Actions) {
        self.movement
            .advance_profiled(
                &mut self.collision,
                self.id,
                &input,
                DT,
                Some(Step {
                    override_: None,
                    actions,
                    tuning: &self.tuning,
                    state: &mut self.state,
                }),
            )
            .unwrap();
    }

    fn mover(&mut self) -> &mut Mover {
        self.movement.mover(self.id)
    }
}

struct TriInfo {
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
    center: [f64; 3],
    abs_ny: f64,
}

fn solid_triangles(map: &MapCollision) -> Vec<TriInfo> {
    let mut out = Vec::new();
    let tri_count = map.indices.len() / 3;
    for ti in 0..tri_count {
        if let Some(&m) = map.masks.get(ti) {
            if !mask::matches(m, mask::SOLDIER) {
                continue;
            }
        }
        let get = |k: usize| -> [f64; 3] {
            let vi = map.indices[ti * 3 + k] as usize * 3;
            [
                f64::from(map.positions[vi]),
                f64::from(map.positions[vi + 1]),
                f64::from(map.positions[vi + 2]),
            ]
        };
        let (a, b, c) = (get(0), get(1), get(2));
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let nx = u[1] * v[2] - u[2] * v[1];
        let ny = u[2] * v[0] - u[0] * v[2];
        let nz = u[0] * v[1] - u[1] * v[0];
        let len = v8math::sqrt(nx * nx + ny * ny + nz * nz);
        if len < 1e-6 {
            continue;
        }
        out.push(TriInfo {
            a,
            b,
            c,
            center: [
                (a[0] + b[0] + c[0]) / 3.0,
                (a[1] + b[1] + c[1]) / 3.0,
                (a[2] + b[2] + c[2]) / 3.0,
            ],
            abs_ny: (ny / len).abs(),
        });
    }
    out
}

fn column_hits(tris: &[TriInfo], grid: &BTreeMap<(i32, i32), Vec<usize>>, x: f64, z: f64) -> Vec<(f64, f64)> {
    let mut hits = Vec::new();
    let gx = (x / 2.0).floor() as i32;
    let gz = (z / 2.0).floor() as i32;
    let Some(list) = grid.get(&(gx, gz)) else { return hits };
    for &ti in list {
        let t = &tris[ti];
        if t.abs_ny < 0.55 {
            continue;
        }
        let (a, b, c) = (t.a, t.b, t.c);
        let d = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        if d.abs() < 1e-8 {
            continue;
        }
        let u = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / d;
        let v = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / d;
        let w = 1.0 - u - v;
        if u >= -1e-4 && v >= -1e-4 && w >= -1e-4 {
            let y = u * a[1] + v * b[1] + w * c[1];
            hits.push((y, t.abs_ny));
        }
    }
    hits
}

/// Discovers a connected turning ramp of sloped walkable triangles (at least
/// 3 m rise and 90 degrees of turn in XZ) and returns height-ordered centerline
/// waypoints climbing it from foot to top.
fn discover_turning_staircase(tris: &[TriInfo], grid: &BTreeMap<(i32, i32), Vec<usize>>) -> Vec<V3> {
    let mut vert_tris: BTreeMap<(i32, i32, i32), Vec<usize>> = BTreeMap::new();
    for (ti, t) in tris.iter().enumerate() {
        if !(0.72 < t.abs_ny && t.abs_ny < 0.96) {
            continue;
        }
        for p in [t.a, t.b, t.c] {
            let key = (
                v8math::round(p[0] * 50.0) as i32,
                v8math::round(p[1] * 50.0) as i32,
                v8math::round(p[2] * 50.0) as i32,
            );
            vert_tris.entry(key).or_default().push(ti);
        }
    }
    let mut adj: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for group in vert_tris.values() {
        for &a in group {
            for &b in group {
                if a != b {
                    adj.entry(a).or_default().insert(b);
                }
            }
        }
    }
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    let mut best: Vec<V3> = Vec::new();
    let mut best_turn = 0.0;
    for (ti, t) in tris.iter().enumerate() {
        if !(0.72 < t.abs_ny && t.abs_ny < 0.96) || seen.contains(&ti) {
            continue;
        }
        let mut q = VecDeque::from([ti]);
        seen.insert(ti);
        let mut comp = Vec::new();
        while let Some(u) = q.pop_front() {
            comp.push(u);
            if let Some(nbrs) = adj.get(&u) {
                for &w in nbrs {
                    if seen.insert(w) {
                        q.push_back(w);
                    }
                }
            }
        }
        if comp.len() < 20 {
            continue;
        }
        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        for &u in &comp {
            let y = tris[u].center[1];
            if y < y_min { y_min = y; }
            if y > y_max { y_max = y; }
        }
        let span = y_max - y_min;
        if span < 3.0 {
            continue;
        }
        // Group triangles into 0.55 m height slices to trace the staircase centerline.
        let mut slices: BTreeMap<i32, ([f64; 3], usize)> = BTreeMap::new();
        for &u in &comp {
            let c = tris[u].center;
            let bin = ((c[1] - y_min) / 0.55).floor() as i32;
            let e = slices.entry(bin).or_insert(([0.0; 3], 0));
            e.0[0] += c[0];
            e.0[1] += c[1];
            e.0[2] += c[2];
            e.1 += 1;
        }
        let pts: Vec<V3> = slices
            .values()
            .map(|(s, n)| V3::new(s[0] / *n as f64, s[1] / *n as f64, s[2] / *n as f64))
            .collect();
        if pts.len() < 5 {
            continue;
        }
        // Interior staircases sit beneath a ceiling rather than on an open rooftop.
        let covered = pts
            .iter()
            .filter(|p| {
                column_hits(tris, grid, p.x, p.z)
                    .iter()
                    .any(|&(y, _)| y > p.y + 2.0 && y < p.y + 12.0)
            })
            .count();
        if covered * 2 < pts.len() {
            continue;
        }
        let mut net_turn = 0.0;
        let mut prev_heading: Option<f64> = None;
        for w in pts.windows(2) {
            let (dx, dz) = (w[1].x - w[0].x, w[1].z - w[0].z);
            if v8math::hypot(dx, dz) < 0.3 {
                continue;
            }
            let h = v8math::atan2(dx, dz);
            if let Some(p) = prev_heading {
                let mut d = h - p;
                while d > std::f64::consts::PI { d -= std::f64::consts::TAU; }
                while d < -std::f64::consts::PI { d += std::f64::consts::TAU; }
                net_turn += d;
            }
            prev_heading = Some(h);
        }
        if net_turn.abs() >= 2.0 && net_turn.abs() > best_turn {
            best_turn = net_turn.abs();
            best = pts;
        }
    }
    best
}

fn spatial_grid(tris: &[TriInfo]) -> BTreeMap<(i32, i32), Vec<usize>> {
    let mut grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
    for (ti, t) in tris.iter().enumerate() {
        let x0 = (v8math::min(v8math::min(t.a[0], t.b[0]), t.c[0]) / 2.0).floor() as i32;
        let x1 = (v8math::max(v8math::max(t.a[0], t.b[0]), t.c[0]) / 2.0).floor() as i32;
        let z0 = (v8math::min(v8math::min(t.a[2], t.b[2]), t.c[2]) / 2.0).floor() as i32;
        let z1 = (v8math::max(v8math::max(t.a[2], t.b[2]), t.c[2]) / 2.0).floor() as i32;
        for gx in x0..=x1 {
            for gz in z0..=z1 {
                grid.entry((gx, gz)).or_default().push(ti);
            }
        }
    }
    grid
}

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn real_2005_turning_staircase_climbs_without_bob() {
    let Some(root) = std::env::var_os("BFE_SWBF2_PREPARED") else { return };
    let (map, world, collision) = load_map(Path::new(&root), "tat3");
    let tris = solid_triangles(&map);
    let grid = spatial_grid(&tris);
    let waypoints = discover_turning_staircase(&tris, &grid);
    assert!(waypoints.len() >= 6, "expected a turning staircase in prepared tat3 collision");

    let mut rig = RealRig::new(world, collision);
    // Start slightly up onto the lower ramp (waypoint 1) aimed toward waypoint 2.
    let start = waypoints[1];
    let init_yaw = v8math::atan2(waypoints[2].x - start.x, waypoints[2].z - start.z);
    rig.place(V3::new(start.x, start.y + 0.15, start.z), init_yaw);
    let settled = rig.mover().position;

    let mut path = Vec::new();
    let mut target = 2usize;
    let mut air_ticks = 0usize;
    for _ in 0..360 {
        let p = rig.mover().position;
        while target < waypoints.len()
            && v8math::hypot(waypoints[target].x - p.x, waypoints[target].z - p.z) < 0.9
        {
            target += 1;
        }
        if target >= waypoints.len() {
            break;
        }
        rig.mover().aim_yaw = v8math::atan2(waypoints[target].x - p.x, waypoints[target].z - p.z);
        rig.tick(Input { forward: 1.0, ..Input::default() }, Actions::default());
        if !rig.mover().grounded {
            air_ticks += 1;
        }
        path.push(rig.mover().position);
    }

    let climbed = path.last().unwrap().y - settled.y;
    assert!(climbed > 3.0, "expected > 3.0 m climb up discovered staircase, got {climbed:.2} m");
    let dys: Vec<f64> = path.windows(2).map(|w| w[1].y - w[0].y).collect();
    let mut max_lift_drop = 0.0f64;
    let mut max_lift = 0.0f64;
    for pair in dys.windows(2) {
        if pair[0] > max_lift {
            max_lift = pair[0];
        }
        if pair[0] > 0.05 && pair[1] < -0.02 {
            let rev = (pair[0] - pair[1]).abs();
            if rev > max_lift_drop {
                max_lift_drop = rev;
            }
        }
    }
    assert!(
        max_lift_drop < 0.05 && max_lift < 0.15 && air_ticks <= 8,
        "staircase bobbed: max_lift_drop={max_lift_drop:.3} max_lift={max_lift:.3} air_ticks={air_ticks}"
    );
}

#[test]
#[ignore = "requires prepared 2005 content (BFE_SWBF2_PREPARED)"]
fn real_2005_sloped_top_riser_is_climbed_standing_crouched_and_rolling() {
    let Some(root) = std::env::var_os("BFE_SWBF2_PREPARED") else { return };
    let (map, world, collision) = load_map(Path::new(&root), "nab2");
    let tris = solid_triangles(&map);
    let grid = spatial_grid(&tris);

    // Discover an open-air 0.25..0.44 m riser onto a 20..40 deg sloped top.
    let mut candidate: Option<(V3, V3, f64)> = None;
    'search: for t in &tris {
        if !(0.766 <= t.abs_ny && t.abs_ny <= 0.940) {
            continue;
        }
        let (cx, cy, cz) = (t.center[0], t.center[1], t.center[2]);
        for (dx, dz) in [(0.6, 0.0), (-0.6, 0.0), (0.0, 0.6), (0.0, -0.6)] {
            let near = column_hits(&tris, &grid, cx + dx, cz + dz);
            let Some(low_y) = near
                .iter()
                .filter(|&&(y, ny)| ny > 0.94 && (0.28..=0.43).contains(&(cy - y)))
                .map(|&(y, _)| y)
                .fold(None, |acc: Option<f64>, y| Some(acc.map_or(y, |a| v8math::max(a, y))))
            else {
                continue;
            };
            let above_top = column_hits(&tris, &grid, cx, cz)
                .iter()
                .any(|&(y, _)| y > cy + 0.05 && y < cy + 2.2);
            let above_near = near.iter().any(|&(y, _)| y > low_y + 0.05 && y < low_y + 2.2);
            if above_top || above_near {
                continue;
            }
            let ax = cx + dx * 3.0;
            let az = cz + dz * 3.0;
            let far = column_hits(&tris, &grid, ax, az);
            let flat_approach = far.iter().any(|&(y, ny)| ny > 0.94 && (y - low_y).abs() < 0.12);
            let above_far = far.iter().any(|&(y, _)| y > low_y + 0.05 && y < low_y + 2.2);
            if !flat_approach || above_far {
                continue;
            }
            let yaw = v8math::atan2(-dx, -dz);
            candidate = Some((V3::new(ax, low_y + 0.05, az), V3::new(cx, cy, cz), yaw));
            break 'search;
        }
    }
    let (start, top, yaw) = candidate.expect("expected an open-air sloped-top riser in prepared nab2 collision");
    let mut rig = RealRig::new(world, collision);
    let forward = Input { forward: 1.0, ..Input::default() };

    for mode in ["standing", "crouched", "rolling"] {
        rig.place(start, yaw);
        let base_y = rig.mover().position.y;
        if mode == "crouched" {
            rig.tick(Input { crouch: true, ..forward }, Actions::default());
        }
        let mut max_y = base_y;
        for tick in 0..120 {
            let roll = mode == "rolling" && tick == 10;
            rig.tick(forward, Actions { roll, ..Actions::default() });
            let y = rig.mover().position.y;
            if y > max_y {
                max_y = y;
            }
        }
        let rise = max_y - base_y;
        assert!(
            rise > 0.22,
            "sloped-top riser ({start:?} -> {top:?}) blocked in {mode} mode: rise={rise:.3} m"
        );
    }
}
