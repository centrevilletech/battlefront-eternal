//! Select a fixed-resolution XeSS preset from actual runtime recommendations.
//! Preset ratios have changed between SDK releases and rounding is device-specific.

/// xess_quality_settings_t in Intel's xess.h.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Preset {
    UltraPerformance = 100,
    Performance = 101,
    Balanced = 102,
    Quality = 103,
    UltraQuality = 104,
    UltraQualityPlus = 105,
    AntiAliasing = 106,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Resolutions {
    pub optimal: [u32; 2],
    pub min: [u32; 2],
    pub max: [u32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Config {
    pub input: [u32; 2],
    pub output: [u32; 2],
    pub quality: Preset,
}

impl Config {
    pub fn select(
        output: [u32; 2],
        scale: f32,
        min_height: u32,
        limit: u32,
        mut query: impl FnMut(Preset) -> Result<Option<Resolutions>, String>,
    ) -> Result<Self, String> {
        if !(scale > 0. && scale <= 1.) {
            return Err("XeSS requires a render scale in (0, 1]".into());
        }
        if output.iter().any(|&v| v == 0 || v > limit) {
            return Err(format!("Unsupported XeSS output size {output:?}"));
        }
        let presets = [
            Preset::UltraPerformance,
            Preset::Performance,
            Preset::Balanced,
            Preset::Quality,
            Preset::UltraQuality,
            Preset::UltraQualityPlus,
            Preset::AntiAliasing,
        ];
        let mut rejected = None;
        let mut best = None;
        let mut distance = f32::INFINITY;
        for quality in presets {
            let native = quality == Preset::AntiAliasing;
            if (scale == 1. && !native) || (scale < 1. && native && min_height == 0) {
                continue;
            }
            // A context or device failure still aborts the search. A runtime
            // may omit individual recommendations on an otherwise usable GPU.
            let Some(Resolutions { optimal, min, max }) = query(quality)? else {
                continue;
            };
            if (0..2).any(|i| {
                optimal[i] == 0
                    || optimal[i] > output[i]
                    || !(min[i]..=max[i]).contains(&optimal[i])
            }) || (native && optimal != output)
            {
                rejected = Some(format!(
                    "Invalid XeSS {quality:?} recommendation {optimal:?} ({min:?}..={max:?}) for {output:?}"
                ));
                continue;
            }
            if optimal[1] < min_height {
                continue;
            }
            let error = (optimal[0] as f32 / output[0] as f32 - scale).abs();
            if error < distance {
                distance = error;
                best = Some(Self {
                    input: optimal,
                    output,
                    quality,
                });
            }
        }
        best.ok_or_else(|| {
            rejected.unwrap_or_else(|| {
                format!("No XeSS preset available at {output:?}, minimum height {min_height}")
            })
        })
    }

    /// The renderer stores current minus previous UV. XeSS needs displacement
    /// to the previous frame in pixels of the low-resolution velocity buffer.
    pub fn velocity_scale(self) -> [f32; 2] {
        self.input.map(|v| -(v as f32))
    }

    pub fn jitter_phases(self) -> u32 {
        // Round up so an odd output width still meets Intel's minimum period.
        let ratio = self.output[0] as f64 / self.input[0] as f64;
        (8. * ratio * ratio).ceil() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recommendation(quality: Preset) -> Result<Resolutions, String> {
        // Deliberately nonstandard ratios and odd sizes to catch baked-in math.
        let optimal = match quality {
            Preset::UltraPerformance => [650, 366],
            Preset::Performance => [870, 490],
            Preset::Balanced => [997, 561],
            Preset::Quality => [1144, 644],
            Preset::UltraQuality => [1281, 721],
            Preset::UltraQualityPlus => [1480, 833],
            Preset::AntiAliasing => [1921, 1081],
        };
        Ok(Resolutions {
            optimal,
            min: optimal,
            max: [1921, 1081],
        })
    }

    #[test]
    fn uses_reported_pixels_for_preset_and_motion() {
        let output = [1921, 1081];
        for (scale, quality) in [
            (0.34, Preset::UltraPerformance),
            (0.45, Preset::Performance),
            (0.5, Preset::Balanced),
            (0.59, Preset::Quality),
            (0.67, Preset::UltraQuality),
            (0.99, Preset::UltraQualityPlus),
            (1., Preset::AntiAliasing),
        ] {
            let config =
                Config::select(output, scale, 0, 4096, |p| recommendation(p).map(Some)).unwrap();
            assert_eq!(config.quality, quality);
            assert_eq!(config.input, recommendation(quality).unwrap().optimal);
        }
        let config = Config::select(output, 0.5, 0, 4096, |p| recommendation(p).map(Some)).unwrap();
        assert_eq!(config.velocity_scale(), [-997., -561.]);
        assert_eq!(config.jitter_phases(), 30);
    }

    #[test]
    fn unavailable_or_invalid_presets_do_not_hide_a_working_neighbor() {
        let config = Config::select([1921, 1081], 0.51, 0, 4096, |quality| match quality {
            Preset::Balanced => Ok(None),
            Preset::Performance => Ok(Some(Resolutions::default())),
            other => recommendation(other).map(Some),
        })
        .unwrap();
        assert_eq!(config.quality, Preset::Quality);
        let fatal = Config::select([1921, 1081], 0.55, 0, 4096, |quality| {
            if quality == Preset::Balanced {
                Err("lost context".into())
            } else {
                recommendation(quality).map(Some)
            }
        });
        assert_eq!(fatal.unwrap_err(), "lost context");
    }

    #[test]
    fn adaptive_presets_respect_actual_recommended_height_and_can_use_native() {
        let select = |scale, minimum| {
            Config::select([1921, 1081], scale, minimum, 4096, |p| {
                recommendation(p).map(Some)
            })
            .unwrap()
            .quality
        };
        assert_eq!(select(0.62, 720), Preset::UltraQuality);
        assert_eq!(select(0.75, 900), Preset::AntiAliasing);
        assert_eq!(select(0.5, 0), Preset::Balanced);
    }

    #[test]
    fn bad_requests_never_reach_the_sdk() {
        for scale in [-1., 0., 1.01, f32::INFINITY, f32::NAN] {
            assert!(Config::select([1280, 720], scale, 0, 4096, |_| unreachable!()).is_err());
        }
        for output in [[0, 10], [10, 0], [4097, 1], [1, 4097]] {
            assert!(Config::select(output, 1., 0, 4096, |_| unreachable!()).is_err());
        }
    }

    #[test]
    fn checks_sdk_result_before_allocating_or_dispatching() {
        for optimal in [[0, 1], [32, 1], [129, 64], [100, 65], [128, 80]] {
            let query = |_| {
                Ok(Resolutions {
                    optimal,
                    min: [64, 32],
                    max: [128, 64],
                })
            };
            assert!(Config::select([128, 64], 0.5, 0, 1024, |p| query(p).map(Some)).is_err());
        }
        assert!(Config::select([128, 64], 1., 0, 1024, |_| {
            Ok(Some(Resolutions {
                optimal: [64, 32],
                min: [64, 32],
                max: [128, 64],
            }))
        })
        .is_err());
        let failure = Config::select([128, 64], 1., 0, 1024, |_| Err("driver error".into()));
        assert_eq!(failure.unwrap_err(), "driver error");
    }
}
