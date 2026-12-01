//! Stairs whose collision is a ramp of faces (Jabba's Palace's curved staircase
//! is a turning ramp of twisted triangles under its drawn steps) and a real
//! riser: the body climbs both without bobbing.

use super::*;

/// Flat ground for z <= `end` at height 0 and `tris` as building faces, one
/// polygon each, wound to face up.
fn built(end: f32, tris: &[[[f32; 3]; 3]]) -> (u32, collision::State) {
    let floor = vec![-40., 0., -40., 40., 0., -40., 40., 0., end, -40., 0., end];
    let floor_indices = vec![0, 2, 1, 0, 3, 2];
    let mut positions = Vec::new();
    for &[a, b, c] in tris {
        let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let up = u[2] * v[0] - u[0] * v[2];
        for p in if up > 0. { [a, b, c] } else { [a, c, b] } {
            positions.extend_from_slice(&p);
        }
    }
    let indices: Vec<u32> = (0..tris.len() as u32 * 3).collect();
    let polygons: Vec<u32> = (0..tris.len() as u32).collect();
    let buildings = build(Positions::F32(&positions), &indices);
    let terrain = build(Positions::F32(&floor), &floor_indices);
    let map = MapCollision {
        tri_bounds: triangle_bounds(&positions, &indices),
        grid: Some(TriangleGrid::new(&floor, &floor_indices).expect("fixture terrain")),
        positions: positions.into(),
        indices: indices.into(),
        polygons: polygons.into(),
        masks: Vec::new().into(),
        has_terrain: true,
        terrain_positions: floor.into(),
        terrain_indices: floor_indices.into(),
        kill_y: -200.,
    };
    let mut collision = collision::CollisionOwner::new();
    let world = collision.native_install(&map, &buildings, Some(&terrain)).unwrap().world;
    (world, collision.state)
}

/// Two triangles of a quad given by its corners in order around it.
fn quad(a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]) -> [[[f32; 3]; 3]; 2] {
    [[a, b, c], [a, c, d]]
}

/// A ramp that turns a quarter circle left about (-2, 0) while it rises 2 m,
/// between radii 3 and 6, in `segments` twisted quads; a flat top beyond it.
fn turning_ramp(segments: usize) -> Vec<[[f32; 3]; 3]> {
    let at = |r: f32, k: usize| {
        let t = std::f32::consts::FRAC_PI_2 * k as f32 / segments as f32;
        [-2. + r * t.cos(), 2. * k as f32 / segments as f32, r * t.sin()]
    };
    let mut tris: Vec<_> = (0..segments).flat_map(|k| quad(at(3., k), at(6., k), at(6., k + 1), at(3., k + 1))).collect();
    tris.extend(quad([-2., 2., 3.], [-9., 2., 3.], [-9., 2., 6.], [-2., 2., 6.]));
    tris
}

/// Puts the rig at `start` and walks it forward for `ticks`, turned each tick
/// by `heading` (from the body's place), giving the body's places.
fn walk(rig: &mut Rig, start: V3, ticks: usize, heading: impl Fn(V3) -> f64) -> Vec<V3> {
    rig.mover().position = start;
    rig.mover().settled = start;
    rig.tick(Input::default(), Actions::default());
    (0..ticks).map(|_| {
        let at = rig.mover().position;
        rig.mover().aim_yaw = heading(at);
        rig.tick(Input { forward: 1., ..Input::default() }, Actions::default());
        rig.mover().position
    }).collect()
}

#[test]
fn walking_up_a_turning_ramp_of_faces_never_bobs_the_body() {
    let mut rig = Rig::on(built(0., &turning_ramp(16)));
    // Around the ramp's middle (radius 4.5): face along the circle, leaning in
    // toward that radius.
    let path = walk(&mut rig, V3::new(2.5, 0., -2.), 150, |p| {
        if p.z < 0. {
            return 0.;
        }
        if p.x < -2. {
            return -std::f64::consts::FRAC_PI_2;
        }
        let (dx, dz) = (p.x + 2., p.z);
        let t = v8math::atan2(dz, dx);
        let r = v8math::hypot(dx, dz);
        let (sin, cos) = (v8math::sin(t), v8math::cos(t));
        let pull = (4.5 - r) * 0.5;
        v8math::atan2(-sin + pull * cos, cos + pull * sin)
    });
    let rises: Vec<f64> = path.windows(2).map(|w| w[1].y - w[0].y).collect();
    let on_ramp = |p: V3| p.z > 0.3 && p.x > -1.6;
    for (i, pair) in rises.windows(2).enumerate() {
        if !on_ramp(path[i + 2]) {
            continue;
        }
        // Up the ramp the body climbs smoothly without lifting onto the face
        // ahead (or onto the flat landing ahead) and dropping back.
        assert!(pair[1] > -0.01, "the body dropped back {:.3} after climbing {:.3} at {:?}", pair[1], pair[0], path[i + 2]);
        assert!((pair[1] - pair[0]).abs() < 0.05, "climb {:.3} then {:.3} at {:?}", pair[0], pair[1], path[i + 2]);
    }
    // Check the top transition (x in [-2.6, -1.6]) never pops by more than 0.05 m in one tick.
    for (i, pair) in rises.windows(2).enumerate() {
        let p = path[i + 2];
        if p.x <= -1.6 && p.x >= -2.6 {
            assert!((pair[1] - pair[0]).abs() < 0.05, "top-edge pop {:.3} then {:.3} at {:?}", pair[0], pair[1], p);
        }
    }
    let top = path.last().unwrap();
    assert!(top.x < -4.5 && (top.y - 2.).abs() < 0.05, "reached the top: {top:?}");
}

#[test]
fn a_real_riser_is_still_stepped_onto() {
    // Floor to z 2, a 0.3 m riser, a flat tread beyond it.
    let mut tris = quad([-4., 0., 2.], [4., 0., 2.], [4., 0.3, 2.], [-4., 0.3, 2.]).to_vec();
    tris.extend(quad([-4., 0.3, 2.], [4., 0.3, 2.], [4., 0.3, 12.], [-4., 0.3, 12.]));
    let mut rig = Rig::on(built(2., &tris));
    let path = walk(&mut rig, V3::new(0., 0., -3.), 120, |_| 0.);
    let top = path.last().unwrap();
    assert!(top.z > 6. && (top.y - 0.3).abs() < 0.03, "{top:?}");
    assert!(path.windows(2).all(|w| w[1].y >= w[0].y - 0.01), "the body never drops back on a riser");
}

/// Floor to z 2, a riser of `height`, a tread rising at `degrees` for 1.2 m, then a level top.
fn sloped_step(height: f32, degrees: f32) -> Vec<[[f32; 3]; 3]> {
    let rise = 1.2 * v8math::tan(f64::from(degrees) * std::f64::consts::PI / 180.) as f32;
    let top = height + rise;
    let mut tris = quad([-4., 0., 2.], [4., 0., 2.], [4., height, 2.], [-4., height, 2.]).to_vec();
    tris.extend(quad([-4., height, 2.], [4., height, 2.], [4., top, 3.2], [-4., top, 3.2]));
    tris.extend(quad([-4., top, 3.2], [4., top, 3.2], [4., top, 40.], [-4., top, 40.]));
    tris
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Approach { Standing, Crouched, Rolling }

/// Whether the body walks (or rolls) from the floor over the riser onto the level top within 3 s.
fn gets_over(height: f32, degrees: f32, approach: Approach) -> (bool, V3) {
    let mut rig = Rig::on(built(2., &sloped_step(height, degrees)));
    let start = V3::new(0., 0., -2.);
    rig.mover().position = start;
    rig.mover().settled = start;
    rig.tick(Input::default(), Actions::default());
    let forward = Input { forward: 1., ..Input::default() };
    if approach == Approach::Crouched {
        rig.tick(Input { crouch: true, ..forward }, Actions::default());
    }
    for tick in 0..180 {
        let roll = approach == Approach::Rolling && tick == 12;
        rig.tick(forward, Actions { roll, ..Actions::default() });
    }
    let at = rig.mover().position;
    let top = f64::from(height) + 1.2 * v8math::tan(f64::from(degrees) * std::f64::consts::PI / 180.);
    (at.z > 4. && (at.y - top).abs() < 0.1, at)
}

#[test]
fn risers_with_sloped_treads_are_climbed_standing_crouched_and_rolling() {
    let mut failed = Vec::new();
    for height in [0.15, 0.3, 0.45] {
        for degrees in [0., 19., 26., 35.] {
            for approach in [Approach::Standing, Approach::Crouched, Approach::Rolling] {
                let (over, _at) = gets_over(height, degrees, approach);
                if !over {
                    failed.push((height, degrees, approach));
                }
            }
        }
    }
    assert!(failed.is_empty(), "stopped at {failed:?}");
}

#[test]
fn tall_riser_and_thin_wall_before_higher_floor_are_not_climbed() {
    // A 0.50 m riser exceeds STEP_HEIGHT (0.45 m) and must stop the body.
    let mut tall = quad([-4., 0., 2.], [4., 0., 2.], [4., 0.5, 2.], [-4., 0.5, 2.]).to_vec();
    tall.extend(quad([-4., 0.5, 2.], [4., 0.5, 2.], [4., 0.5, 12.], [-4., 0.5, 12.]));
    let mut rig = Rig::on(built(2., &tall));
    let path = walk(&mut rig, V3::new(0., 0., -2.), 120, |_| 0.);
    let end = path.last().unwrap();
    assert!(end.z < 2.0 && end.y < 0.2, "climbed a 0.50 m wall: {end:?}");

    // A 2.0 m tall thin wall at z = 2.0..2.08 with a 0.30 m floor right behind it must not be stepped through.
    let mut wall = quad([-4., 0., 2.], [4., 0., 2.], [4., 2., 2.], [-4., 2., 2.]).to_vec();
    wall.extend(quad([-4., 0., 2.08], [4., 0., 2.08], [4., 2., 2.08], [-4., 2., 2.08]));
    wall.extend(quad([-4., 0.3, 2.08], [4., 0.3, 2.08], [4., 0.3, 12.], [-4., 0.3, 12.]));
    let mut rig = Rig::on(built(2., &wall));
    let path = walk(&mut rig, V3::new(0., 0., -2.), 120, |_| 0.);
    let end = path.last().unwrap();
    assert!(end.z < 2.0 && end.y < 0.2, "stepped through a thin wall: {end:?}");
}

#[test]
fn narrow_peaked_door_sill_is_climbed() {
    // A 0.30 m high, 0.24 m deep peaked door sill that slopes down on the far side.
    let mut tris = quad([-4., 0., 2.], [4., 0., 2.], [4., 0.3, 2.], [-4., 0.3, 2.]).to_vec();
    tris.extend(quad([-4., 0.3, 2.], [4., 0.3, 2.], [4., 0.12, 2.24], [-4., 0.12, 2.24]));
    tris.extend(quad([-4., 0., 2.24], [4., 0., 2.24], [4., 0., 20.], [-4., 0., 20.]));
    let mut rig = Rig::on(built(2., &tris));
    let path = walk(&mut rig, V3::new(0., 0., -2.), 120, |_| 0.);
    let end = path.last().unwrap();
    assert!(end.z > 5.0 && end.y.abs() < 0.05, "stopped at narrow peaked sill: {end:?}");
}

#[test]
fn mid_roll_into_low_vertical_kerb_climbs_straight_over() {
    // A 0.24 m kerb hit at full roll speed (~10.5 m/s) where the lower sphere clips
    // the top edge of the vertical riser face with contact normal.y > 0.6.
    let mut tris = quad([-4., 0., 2.], [4., 0., 2.], [4., 0.24, 2.], [-4., 0.24, 2.]).to_vec();
    tris.extend(quad([-4., 0.24, 2.], [4., 0.24, 2.], [4., 0.24, 40.], [-4., 0.24, 40.]));
    let mut rig = Rig::on(built(2., &tris));
    let start = V3::new(0., 0., 0.2);
    rig.mover().position = start;
    rig.mover().settled = start;
    rig.tick(Input::default(), Actions::default());
    let forward = Input { forward: 1., ..Input::default() };
    for tick in 0..120 {
        let roll = tick == 10;
        rig.tick(forward, Actions { roll, ..Actions::default() });
    }
    let end = rig.mover().position;
    assert!(end.z > 8.0 && (end.y - 0.24).abs() < 0.05, "failed mid-roll over 0.24 m kerb: {end:?}");
}
