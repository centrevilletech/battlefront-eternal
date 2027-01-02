//! Stable matrix offsets for one native battle. The frame limit counts
//! submitted draws, while these producers reserve their own worst cases
//! before submission. First-person flashes also use the particle slots.
use super::{blades, holograms, particles, shields};

pub(super) const POSTS: usize = particles::MODEL_DRAWS;
pub(super) const BLADES: usize = POSTS + holograms::MATRICES;
pub(super) const SHIELDS: usize = BLADES + blades::MATRICES;
pub(super) const BASINS: usize = SHIELDS + 2 * shields::BUBBLES;
pub(crate) const WATER: usize = BASINS + 2;
const END: usize = WATER + 8;

pub(crate) fn reserve(matrices: &mut Vec<f64>) {
    if matrices.len() < END * 16 {
        matrices.resize(END * 16, 0.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_producers_do_not_overwrite_earlier_transforms() {
        let mut bank = vec![0.; bfe_render::effects::MATRICES_LEN];
        reserve(&mut bank);
        for (first, count) in [
            (0, particles::MODEL_DRAWS),
            (POSTS, holograms::MATRICES),
            (BLADES, blades::MATRICES),
            (SHIELDS, 2 * shields::BUBBLES),
            (BASINS, 2),
            (WATER, 8),
        ] {
            let region = &mut bank[first * 16..(first + count) * 16];
            assert!(region.iter().all(|&v| v == 0.));
            region.fill(1.);
        }
        assert!(bank[..END * 16].iter().all(|&v| v == 1.));
    }
}
