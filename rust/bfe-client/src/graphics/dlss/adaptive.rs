//! Scale within the bounds of the active NGX feature. The two axes in the
//! SDK's RangeInclusive are independent, unlike Rust's array ordering.
use std::ops::RangeInclusive;

pub(super) fn input(
    output: [u32; 2],
    scale: f32,
    min_height: u32,
    preferred: [u32; 2],
    limits: RangeInclusive<[u32; 2]>,
) -> Option<[u32; 2]> {
    if preferred.contains(&0) || (0..2).any(|i| preferred[i] > output[i]) {
        return None;
    }
    if min_height == 0 {
        return Some(preferred);
    }
    let (mut lo, mut hi) = limits.into_inner();
    lo[1] = lo[1].max(min_height);
    let mut floor = 0_f64;
    let mut ceiling = 1_f64;
    for i in 0..2 {
        hi[i] = hi[i].min(output[i]);
        lo[i] = lo[i].max(1);
        if hi[i] < lo[i] {
            // Some drivers give no dynamic range. A valid recommendation
            // remains usable if it already meets the adaptive floor.
            return (preferred[1] >= min_height).then_some(preferred);
        }
        floor = floor.max(f64::from(lo[i]) / f64::from(output[i]));
        ceiling = ceiling.min(f64::from(hi[i]) / f64::from(output[i]));
    }
    let scale = f64::from(scale).max(floor).min(ceiling);
    // A fixed preset on an odd-sized display can differ from exact aspect
    // by a pixel. Clamp each rounded axis to that preset's legal range.
    let size = std::array::from_fn(|i| {
        ((f64::from(output[i]) * scale).round() as u32).clamp(lo[i], hi[i])
    });
    if (0..2).any(|i| (f64::from(size[i]) - f64::from(output[i]) * scale).abs() > 1.) {
        return (preferred[1] >= min_height).then_some(preferred);
    }
    Some(size)
}

#[cfg(test)]
mod tests {
    use super::input;

    #[test]
    fn use_real_bounds_instead_of_rounding_a_small_reduction_down_to_quality() {
        let output = [1600, 900];
        let quality = [1067, 600];
        let range = [840, 473]..=output;
        assert_eq!(
            input(output, 0.95, 720, quality, range.clone()),
            Some([1520, 855])
        );
        assert_eq!(
            input(output, 0.75, 720, quality, range.clone()),
            Some([1280, 720])
        );
        assert_eq!(input(output, 0.6, 0, quality, range), Some(quality));
        assert_eq!(input(output, 0.95, 720, quality, quality..=quality), None);
        assert_eq!(
            input(output, 0.95, 720, quality, [850, 530]..=[1580, 710]),
            None
        );
    }

    #[test]
    fn native_and_odd_fixed_extents_preserve_the_exact_sdk_pixel_counts() {
        let output = [1921, 1081];
        let quality = [1281, 721];
        assert_eq!(
            input(output, 0.68, 720, quality, quality..=quality),
            Some(quality)
        );
        assert_eq!(
            input(output, 1., 720, output, output..=output),
            Some(output)
        );
        assert_eq!(
            input(output, 0.8, 720, quality, [0; 2]..=[0; 2]),
            Some(quality)
        );
        assert_eq!(input(output, 0.7, 720, [0, 721], quality..=output), None);
    }
}
