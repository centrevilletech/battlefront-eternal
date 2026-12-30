//! Culling spheres that move with a model's bones.
use super::Part;
use bfe_render::{instances as draw, math::sphere_to_world};
use three::{Box3, Vector3};

/// One sphere per bone encloses the vertices it moves in the bind pose. With nonnegative
/// weights that sum to one, a blended vertex lies between its positions on those bones.
#[derive(Clone)]
pub struct PosedBounds(Box<[(usize, [f64; 3], f64)]>);

impl PosedBounds {
    pub fn new(part: &Part) -> Self {
        let mut bones = std::collections::BTreeMap::<u16, Vec<[f64; 3]>>::new();
        for ((at, joints), weights) in part.positions.as_chunks::<3>().0.iter()
            .zip(part.joints.as_chunks::<4>().0).zip(part.weights.as_chunks::<4>().0)
        {
            for (&joint, _) in joints.iter().zip(weights).filter(|(joint, weight)| **weight != 0. && usize::from(**joint) * 16 < part.bones.len()) {
                bones.entry(joint).or_default().push(at.map(f64::from));
            }
        }
        // On one bone the part keeps the size its batch was given. On several, the bones' own
        // spheres already hold it as they part, without that allowance.
        let room = if bones.len() == 1 { 1.35 } else { 1. };
        Self(bones.into_iter().map(|(bone, points)| {
            let center = middle(points.iter().map(|&p| (p, 0.)));
            let radius = farthest(points.iter().map(|&p| (p, 0.)), &center);
            (usize::from(bone), center, radius * room)
        }).collect())
    }

    /// Enclose the part in world space using the current skin matrices.
    fn posed(&self, skin: &[f32]) -> Option<([f64; 3], f64)> {
        let carried = |&(bone, center, radius): &(usize, [f64; 3], f64)| {
            let skin = &skin[bone * 16..][..16];
            let matrix = std::array::from_fn(|k| f64::from(skin[k]));
            let (center, _) = sphere_to_world(&matrix, &center, 0.);
            (center, radius * stretch(&matrix))
        };
        if let [one] = &self.0[..] {
            return Some(carried(one));
        }
        if self.0.is_empty() {
            return None;
        }
        let center = middle(self.0.iter().map(carried));
        Some((center, farthest(self.0.iter().map(carried), &center)))
    }

    /// Store the world sphere in the row's coordinates for both renderers.
    pub fn place(&self, skin: &[f32], row: &mut [f64; draw::REC_STRIDE]) {
        let Some((center, radius)) = self.posed(skin) else { return };
        let inverse = std::array::from_fn(|k| row[draw::REC_BIND_INVERSE + k]);
        let (center, _) = sphere_to_world(&inverse, &center, 0.);
        // Undo the exact factor sphere_to_world will apply when reading the row.
        // The inverse's longest axis would inflate the radius under uneven scale.
        let world = three::Matrix4 { elements: std::array::from_fn(|k| row[draw::REC_WORLD + k]) };
        let radius = radius / world.get_max_scale_on_axis();
        // A model scaled to nothing has no inverse and keeps the bounds it had.
        if radius.is_finite() && center.iter().all(|v| v.is_finite()) {
            row[draw::REC_SPHERE..draw::REC_SPHERE + 3].copy_from_slice(&center);
            row[draw::REC_SPHERE + 3] = radius;
        }
    }
}

/// A joint turning under uneven scale can stretch a diagonal more than any axis.
/// The largest absolute row sum of M transpose times M bounds the squared stretch.
/// For perpendicular axes this gives the length of the longest axis after the square root.
fn stretch(m: &[f64; 16]) -> f64 {
    use jsrt::conv::js_max;
    let dot = |a: usize, b: usize| m[a] * m[b] + m[a + 1] * m[b + 1] + m[a + 2] * m[b + 2];
    let (xy, xz, yz) = (dot(0, 4).abs(), dot(0, 8).abs(), dot(4, 8).abs());
    let longest = js_max(dot(0, 0) + xy + xz, dot(4, 4) + xy + yz);
    js_max(longest, dot(8, 8) + xz + yz).sqrt()
}

/// The middle of the box round some spheres.
fn middle(spheres: impl Iterator<Item = ([f64; 3], f64)>) -> [f64; 3] {
    let mut bounds = Box3::default();
    for ([x, y, z], r) in spheres {
        bounds.expand_by_point(&Vector3::new(x - r, y - r, z - r));
        bounds.expand_by_point(&Vector3::new(x + r, y + r, z + r));
    }
    let center = bounds.get_center(&mut Vector3::default());
    [center.x, center.y, center.z]
}

/// How far from `center` some spheres reach.
fn farthest(spheres: impl Iterator<Item = ([f64; 3], f64)>, center: &[f64; 3]) -> f64 {
    spheres.map(|(at, radius)| distance(&at, center) + radius).fold(0., |most, reach| if reach > most { reach } else { most })
}

fn distance(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    Vector3::new(a[0], a[1], a[2]).distance_to(&Vector3::new(b[0], b[1], b[2]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_render::math::{mul, Frustum};
    use three::{CoordinateSystem, Matrix4};

    /// A gun's mesh as the packs have some: skinned to its bones but hung on the model's root.
    /// Joint 0 is the root, 1 the gun and 2 its barrel, all bound at (0, 2, 0).
    fn gun(joints: [u16; 3], weights: [f32; 4]) -> Part {
        let matrix = Matrix4::default().elements;
        Part {
            instance: 0, attachment: None, model: "gun".into(), source: 0, geometry_key: "gun/0".into(), colours: None,
            matrix, positions: vec![0., 2., 0., 0.2, 2., 2., 0., 2.2, 4.], normals: vec![0.; 9], uv: vec![0.; 6],
            index: vec![0, 1, 2], joints: joints.iter().flat_map(|&j| [j, 2, 0, 0]).collect(),
            weights: weights.repeat(3), bones: vec![0.; 48], bind_inverse: matrix, center: [0.1, 2.1, 2.], radius: 2.75,
        }
    }

    /// The gun turned by `yaw` and `pitch` about its pivot, its barrel drawn back by `kick`.
    fn skin(world: &Matrix4, yaw: f64, pitch: f64, kick: f64) -> Vec<f32> {
        let moved = |m: &Matrix4, x, y, z| { let mut by = Matrix4::default(); by.make_translation(x, y, z); let mut m = *m; m.multiply(&by); m };
        let (mut turn, mut raise) = (Matrix4::default(), Matrix4::default());
        turn.make_rotation_y(yaw);
        raise.make_rotation_x(pitch);
        let mut pivot = moved(world, 0., 2., 0.);
        pivot.multiply(&turn).multiply(&raise);
        [*world, moved(&pivot, 0., -2., 0.), moved(&pivot, 0., -2., -kick)].iter().flat_map(|m| m.elements.map(|v| v as f32)).collect()
    }

    fn drawn(part: &Part, skin: &[f32]) -> Vec<[f64; 3]> {
        part.positions.as_chunks::<3>().0.iter().enumerate().map(|(v, at)| {
            let mut sum = [0.; 3];
            for k in 0..4 {
                let bone = std::array::from_fn(|i| f64::from(skin[usize::from(part.joints[v * 4 + k]) * 16 + i]));
                let (p, _) = sphere_to_world(&bone, &at.map(f64::from), 0.);
                for i in 0..3 { sum[i] += p[i] * f64::from(part.weights[v * 4 + k]); }
            }
            sum
        }).collect()
    }

    fn row(part: &Part, world: &Matrix4) -> [f64; draw::REC_STRIDE] {
        let mut row = [0.; draw::REC_STRIDE];
        let mut inverse = *world;
        inverse.invert();
        row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&world.elements);
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
        row[draw::REC_SPHERE..draw::REC_SPHERE + 3].copy_from_slice(&part.center);
        row[draw::REC_SPHERE + 3] = part.radius;
        row
    }

    /// The row's sphere as the renderers read it.
    fn culled(row: &[f64; draw::REC_STRIDE]) -> ([f64; 3], f64) {
        let world = std::array::from_fn(|k| row[draw::REC_WORLD + k]);
        sphere_to_world(&world, &std::array::from_fn(|k| row[draw::REC_SPHERE + k]), row[draw::REC_SPHERE + 3])
    }

    fn standing() -> Matrix4 {
        let (mut world, mut turn) = (Matrix4::default(), Matrix4::default());
        world.make_translation(40., 7., -300.);
        turn.make_rotation_y(0.6);
        world.multiply(&turn);
        world
    }

    #[test]
    fn bounds_hold_a_turned_raised_and_kicked_gun_on_any_of_its_bones() {
        let world = standing();
        // All on the gun; the root, the gun and the barrel by vertex; and blended with the barrel.
        for (joints, weights) in [([1, 1, 1], [1., 0., 0., 0.]), ([0, 1, 2], [1., 0., 0., 0.]), ([0, 1, 1], [0.25, 0.75, 0., 0.])] {
            let part = gun(joints, weights);
            let bounds = PosedBounds::new(&part);
            let (mut left, mut still) = (0.0_f64, row(&part, &world));
            for step in 0..240 {
                let yaw = f64::from(step % 12) * 0.55;
                let pitch = [-1.2, -0.5, 0., 0.5, 1.2][step as usize / 12 % 5];
                let skin = skin(&world, yaw, pitch, f64::from(step / 60) * 0.5);
                let mut row = row(&part, &world);
                bounds.place(&skin, &mut row);
                let farthest = |row: &[f64; draw::REC_STRIDE]| {
                    let (center, radius) = culled(row);
                    drawn(&part, &skin).iter().map(|p| distance(p, &center) - radius).fold(f64::NEG_INFINITY, f64::max)
                };
                assert!(farthest(&row) < 1e-4, "{joints:?} yaw {yaw} pitch {pitch}: {}", farthest(&row));
                assert!(culled(&row).1 < 4.5, "no larger than the gun needs");
                left = left.max(farthest(&still));
            }
            // At rest nothing changes for a part on one bone.
            bounds.place(&skin(&world, 0., 0., 0.), &mut still);
            if joints == [1, 1, 1] {
                let (center, radius) = culled(&row(&part, &world));
                assert!(distance(&culled(&still).0, &center) < 1e-4 && (culled(&still).1 - radius).abs() < 0.05);
            }
            assert!(left > 0.5, "the root's bounds let the gun out by {left}");
        }
    }

    #[test]
    fn a_turned_gun_is_drawn_where_it_is_and_skipped_where_it_was() {
        let part = gun([1, 1, 1], [1., 0., 0., 0.]);
        let world = Matrix4::default();
        let mut row = row(&part, &world);
        let look = |x: f64, z: f64| {
            let (mut projection, mut view) = (Matrix4::default(), Matrix4::default());
            projection.make_perspective(-0.3, 0.3, 0.3, -0.3, 1., 50., CoordinateSystem::WebGL);
            view.make_translation(-x, -2., -z);
            Frustum::from_matrix(&mul(&projection.elements, &view.elements))
        };
        // At rest it points along +z. Turned round, it is past the other side of its pivot.
        let (front, back) = (look(0., 5.8), look(0., -0.8));
        let seen = |view: &Frustum, row: &[f64; draw::REC_STRIDE]| { let (center, radius) = culled(row); view.sphere(&center, radius) };
        assert!(seen(&front, &row) && !seen(&back, &row));
        let skin = skin(&world, std::f64::consts::PI, 0., 0.);
        assert!(drawn(&part, &skin).iter().any(|p| back.sphere(p, 0.)), "the turned gun is in the picture");
        PosedBounds::new(&part).place(&skin, &mut row);
        assert!(seen(&back, &row));
        let away = look(9., -0.8);
        assert!(!seen(&away, &row), "a gun out of the picture is still skipped");
    }

    #[test]
    fn a_joint_turning_under_a_stretched_parent_keeps_a_close_fit() {
        let mut part = gun([1, 1, 1], [0.5, 0.5, 0., 0.]);
        part.positions = vec![-1., 2., -1., 0., 2., 0., 1., 2., 1.];
        let bounds = PosedBounds::new(&part);
        for scale in [4., -4.] {
            let mut parent = Matrix4::default();
            parent.make_scale(scale, 1., 1.);
            // A 45 degree turn aligns the diagonal with the stretched axis.
            let skin = skin(&parent, std::f64::consts::FRAC_PI_4, 0., 0.);
            for node in [Matrix4::default(), parent] {
                let mut row = row(&part, &node);
                bounds.place(&skin, &mut row);
                let (center, radius) = culled(&row);
                for point in drawn(&part, &skin) {
                    assert!(distance(&point, &center) <= radius + 1e-5, "{point:?} outside {radius}");
                }
                assert!(radius < 5.7, "the parent stretched the sphere twice: {radius}");
            }
        }
    }

    #[test]
    fn a_model_scaled_to_nothing_keeps_its_bounds() {
        let part = gun([0, 1, 2], [1., 0., 0., 0.]);
        let nothing = Matrix4 { elements: [0.; 16] };
        let mut row = row(&part, &nothing);
        PosedBounds::new(&part).place(&[0.; 48], &mut row);
        assert_eq!(row[draw::REC_SPHERE..draw::REC_SPHERE + 4], [0.1, 2.1, 2., 2.75]);
    }
}
