//! MetalFX uses output/input scale factors. The game's render scale is the inverse.
#[derive(Debug, Clone, Copy)]
pub(super) struct ScaleRange {
    min: f32,
    max: f32,
}

impl ScaleRange {
    pub(super) fn new(min: f32, max: f32) -> Result<Self, String> {
        if !(min.is_finite() && min > 0. && max.is_finite() && max >= min.max(1.)) {
            return Err(format!(
                "MetalFX reported invalid scale limits {min}..={max}"
            ));
        }
        Ok(Self { min, max })
    }

    pub(super) fn input(
        self,
        output: [u32; 2],
        scale: f32,
        max_dimension: u32,
    ) -> Result<[u32; 2], String> {
        if output.iter().any(|&n| n == 0 || n > max_dimension) {
            return Err(format!(
                "Invalid MetalFX output size {output:?} (limit {max_dimension})"
            ));
        }
        if !(scale > 0. && scale <= 1.) {
            return Err(format!(
                "Invalid MetalFX render scale {scale}, expected (0, 1]"
            ));
        }
        if scale == 1. && self.min > 1. {
            return Err("MetalFX native-resolution anti-aliasing is unavailable".into());
        }
        // A legal menu scale can be smaller than the device supports, e.g.
        // 25% on a Mac limited to 2x. Return the closest supported extent.
        // Round toward the interior at the endpoints for odd display sizes.
        let mut input = [0; 2];
        for (n, pixels) in input.iter_mut().zip(output) {
            let size = pixels as f32;
            let lower = (size / self.max).ceil() as u32;
            let upper = pixels.min((size / self.min).floor() as u32);
            if lower == 0 || lower > upper {
                return Err(format!(
                    "No MetalFX input extent for {output:?} at scale {scale}"
                ));
            }
            *n = ((size * scale).round() as u32).clamp(lower, upper);
        }
        Ok(input)
    }
}

/// MetalFX wants the vector pointing back to the previous frame in *input*
/// pixels. The scene supplies current minus previous UV with the same axes.
pub(super) fn motion_scale(input: [u32; 2]) -> [f32; 2] {
    input.map(|size| -(size as f32))
}

/// Apple recommends one extra mip level of detail for temporal reconstruction.
pub(super) fn mip_bias(scale: f32) -> f32 {
    scale.log2() - 1.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_extents_include_native_aa_and_odd_displays() {
        let scales = ScaleRange::new(1., 3.).unwrap();
        let display = [1921, 1081];
        assert_eq!(scales.input(display, 1., 4096).unwrap(), display);
        assert_eq!(scales.input(display, 0.5, 4096).unwrap(), [961, 541]);
        assert_eq!(scales.input(display, 1. / 3., 4096).unwrap(), [641, 361]);
        assert_eq!(
            scales.input([1920, 1080], 2. / 3., 4096).unwrap(),
            [1280, 720]
        );
    }

    #[test]
    fn menu_scales_choose_a_stable_supported_size_on_each_device() {
        let display = [1921, 1081];
        for max in [2., 3., 4.] {
            let range = ScaleRange::new(1., max).unwrap();
            let mut previous = [0, 0];
            for percentage in (25..=100).step_by(5) {
                let scale = percentage as f32 / 100.;
                let input = range.input(display, scale, 4096).unwrap();
                assert_eq!(input, range.input(display, scale, 4096).unwrap());
                for axis in 0..2 {
                    assert!(input[axis] >= previous[axis]);
                    let ratio = display[axis] as f32 / input[axis] as f32;
                    assert!((1.0..=max).contains(&ratio));
                }
                previous = input;
            }
            assert_eq!(previous, display);
        }
        let ventura = ScaleRange::new(1., 2.).unwrap();
        assert_eq!(ventura.input(display, 0.25, 4096).unwrap(), [961, 541]);
        let fixed = ScaleRange::new(2., 2.).unwrap();
        assert!(fixed.input(display, 0.5, 4096).is_err());
        assert!(fixed.input([1280, 720], 1., 4096).is_err());
    }

    #[test]
    fn invalid_or_unsupported_sizes_never_reach_the_native_api() {
        let scales = ScaleRange::new(1., 2.).unwrap();
        for scale in [0., -1., 1.01, f32::NAN, f32::INFINITY] {
            assert!(scales.input([1920, 1080], scale, 4096).is_err());
        }
        for output in [[0, 120], [120, 0], [4097, 120], [120, u32::MAX]] {
            assert!(scales.input(output, 0.5, 4096).is_err());
        }
        for (min, max) in [
            (0., 1.),
            (2., 1.),
            (1., f32::NAN),
            (f32::NAN, 2.),
            (1., f32::INFINITY),
        ] {
            assert!(ScaleRange::new(min, max).is_err());
        }
    }

    #[test]
    fn motion_reprojects_in_input_pixels() {
        let [sx, sy] = motion_scale([1280, 720]);
        assert_eq!([sx * (10. / 1280.), sy * (-9. / 720.)], [-10., 9.]);
    }

    #[test]
    fn mip_bias_includes_the_temporal_offset() {
        assert_eq!(mip_bias(1.), -1.);
        assert_eq!(mip_bias(0.5), -2.);
        assert!((mip_bias(2. / 3.) + 1.58496).abs() < 0.00001);
    }
}
