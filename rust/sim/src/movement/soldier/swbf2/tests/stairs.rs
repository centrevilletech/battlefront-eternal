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
        let t = dz.atan2(dx);
        let r = dx.hypot(dz);
        let (tx, tz) = (-t.sin(), t.cos());
        let pull = (4.5 - r) * 0.5;
        (tx + pull * t.cos()).atan2(tz + pull * t.sin())
    });
    let rises: Vec<f64> = path.windows(2).map(|w| w[1].y - w[0].y).collect();
    let on_ramp = |p: V3| p.z > 0.3 && p.x > -1.6;
    for (i, pair) in rises.windows(2).enumerate() {
        if !on_ramp(path[i + 2]) {
            continue;
        }
        // Up the ramp the climb per tick changes only as the faces do; a lift
        // onto the face ahead of the feet adds up to 0.14 m in one tick and the
        // body drops back in the next.
        assert!(pair[1] > -0.01, "the body dropped back {:.3} after climbing {:.3} at {:?}", pair[1], pair[0], path[i + 2]);
        assert!((pair[1] - pair[0]).abs() < 0.05, "climb {:.3} then {:.3} at {:?}", pair[0], pair[1], path[i + 2]);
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
