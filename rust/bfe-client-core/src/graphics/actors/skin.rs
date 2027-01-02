//! The same column-major bind matrices and four weights as the battle instance pass.
use bfe_render::math;

/// Fold the two bind transforms into each joint once per pose. The instance
/// pass rounds the input matrices to shader precision before multiplying.
pub(crate) fn fold_bone(inverse: &[f64; 16], bone: &[f32; 16], bind: &[f64; 16]) -> [f32; 16] {
    let inverse = inverse.map(|x| x as f32 as f64);
    let bind = bind.map(|x| x as f32 as f64);
    let local = math::mul(&inverse, &bone.map(f64::from));
    math::mul(&local, &bind).map(|x| x as f32)
}

/// An unused weight can carry a sentinel joint. Only fetch joints that
/// contribute to this vertex, and never read the next actor's palette.
pub(crate) fn skin(
    position: [f32; 3],
    normal: [f32; 3],
    joints: [u16; 4],
    weights: [f32; 4],
    palette: &[[f32; 16]],
) -> Option<([f32; 3], [f32; 3])> {
    let mut point = [0.; 3];
    let mut direction = [0.; 3];
    for (joint, weight) in joints.into_iter().zip(weights) {
        if weight == 0. {
            continue;
        }
        let m = palette.get(usize::from(joint))?;
        for i in 0..3 {
            let apply = |[x, y, z]: [f32; 3]| m[i] * x + m[i + 4] * y + m[i + 8] * z;
            point[i] += weight * (apply(position) + m[i + 12]);
            direction[i] += weight * apply(normal);
        }
    }
    Some((point, direction))
}
