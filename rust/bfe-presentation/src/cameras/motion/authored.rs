use super::{Keys, Motion};
use crate::cameras::math::V8;
use three::{Quaternion, Vector3};

impl Motion {
    pub fn sample_authored(keys: &[Keys], key: usize, elapsed: f64) -> (Vector3, Quaternion) {
        let mut motion = Self::new();
        motion.play(key, 1., keys);
        motion.step(elapsed.max(0.), keys);
        (motion.offset(), motion.turn::<V8>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_roll_samples_the_same_cubic_regardless_of_frame_interval() {
        let curve = Keys {
            position: vec![[4., 0., 0.]],
            slope: vec![[0.; 3]],
            turn: vec![[0.; 3]],
            turn_slope: vec![[0.; 3]],
            time: vec![0.8],
        };
        let curves = [curve];
        let sample = |t| Motion::sample_authored(&curves, 0, t).0.x;
        assert!((sample(0.2) - 0.625).abs() < 1e-12);
        assert!((sample(0.4) - 2.).abs() < 1e-12);
        assert!((sample(0.2) - 0.625).abs() < 1e-12);
    }
}
