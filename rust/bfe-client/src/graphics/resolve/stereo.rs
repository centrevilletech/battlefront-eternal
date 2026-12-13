//! The XR swapchains are the output. Keep the HUD at that resolution and
//! reconstruct each underlying scene with its own history and SDK session.
use super::{
    DeviceUpscaler, Mode, Plan, Pipeline, Resident, Resolve, Settings, Target, Upscalers, View,
};
use wgpu::{Adapter, Device, Queue, TextureView};

type Eyes<T> = [T; 2];

#[cfg(test)]
mod readback;

pub(in crate::graphics) struct Pair {
    cameras: Eyes<Resolve>,
    images: Eyes<Option<TextureView>>,
}

pub(in crate::graphics) fn providers(
    adapter: &Adapter,
    device: &Device,
    queue: &Queue,
) -> Upscalers {
    let mut set = Upscalers::default();
    set.register(
        DeviceUpscaler::Fsr,
        bfe_fsr::Fsr::new(adapter, device, queue),
    );
    set
}

fn extent(output: [u32; 2], scale: f64, limit: u32) -> [u32; 2] {
    let scale = if scale.is_finite() {
        scale.clamp(0.25, 2.)
    } else {
        1.
    };
    let longest = output[0].max(output[1]).max(1);
    let scale = scale.min(f64::from(limit) / f64::from(longest));
    output.map(|axis| (f64::from(axis) * scale).round().max(1.) as u32)
}

impl Pair {
    pub(in crate::graphics) fn new(adapter: &Adapter, device: &Device, queue: &Queue) -> Self {
        Self {
            cameras: std::array::from_fn(|_| {
                Resolve::for_camera(providers(adapter, device, queue))
            }),
            images: [None, None],
        }
    }

    pub(in crate::graphics) fn reset(&mut self) {
        self.images = [None, None];
        for camera in &mut self.cameras {
            camera.reset();
        }
    }

    pub(in crate::graphics) fn left(&self) -> &Resolve {
        &self.cameras[0]
    }

    pub(in crate::graphics) fn image(&self, eye: usize) -> Option<&TextureView> {
        self.images[eye].as_ref()
    }

    pub(in crate::graphics) fn settings(
        &mut self,
        mut base: Settings,
        sizes: Eyes<[u32; 2]>,
        scale: f64,
        limit: u32,
    ) -> Eyes<Plan> {
        // A profile may name a desktop SDK that this runtime's device can't
        // negotiate. Make a single decision for both eyes, preserving the save.
        if let Mode::Device(kind) = base.mode {
            if !self.cameras.iter().all(|c| c.upscalers.supports(kind)) {
                base.mode = Mode::Temporal;
            }
        }
        let plans = std::array::from_fn(|i| {
            self.cameras[i].plan(Settings {
                output: sizes[i],
                size: extent(sizes[i], scale, limit),
                ..base
            })
        });
        // An unsupported size in either eye means paired built-in temporal
        // reconstruction. Retain each answer instead of retrying the good
        // eye and recreating the rejected session on every frame.
        if matches!(base.mode, Mode::Device(_)) && plans[0].mode != plans[1].mode {
            plans.map(|p| Plan {
                mode: Mode::Temporal,
                size: p.settings.size,
                ..p
            })
        } else {
            plans
        }
    }

    pub(in crate::graphics) fn draw(
        &mut self,
        gpu: (&Device, &Queue),
        pipeline: &mut Pipeline,
        world: &Resident,
        views: &Eyes<View>,
        targets: &mut Eyes<Target>,
        settings: Eyes<Plan>,
    ) -> usize {
        let (device, queue) = gpu;
        let mut draws = 0;
        let mut render = |pipeline: &Pipeline, camera: &mut Resolve, eye: usize, options: Plan| {
            let target = &mut targets[eye];
            let (count, color) =
                camera.draw_planned(gpu, &views[eye], target, options, |mut sample, target| {
                    sample.headset = true;
                    pipeline.encode(device, queue, world, sample, target)
                });
            draws += count;
            self.images[eye] =
                Some(pipeline.tint_desktop(device, queue, target, color, &mut draws));
        };

        render(pipeline, &mut self.cameras[0], 0, settings[0]);
        pipeline.timing.second_eye();
        render(pipeline, &mut self.cameras[1], 1, settings[1]);
        // A provider may reject just one asymmetric extent or fail during
        // dispatch. The failed eye already recovered in Resolve. Rerender
        // the other eye once so the two results always use the same filter.
        let active = self
            .cameras
            .each_ref()
            .map(|c| c.device_upscaler().is_some());
        if active[0] != active[1] {
            // The retry has no matching timestamp pair.
            pipeline.timing.reset();
            let eye = usize::from(active[1]);
            let recovery = self.cameras[eye].plan(Settings {
                mode: Mode::Temporal,
                ..settings[eye].settings
            });
            render(pipeline, &mut self.cameras[eye], eye, recovery);
        }
        draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejection_in_one_eye_falls_back_as_a_pair_before_world_encoding() {
        let kind = DeviceUpscaler::Fsr;
        let provider = super::super::tests::Selective::default();
        let mut pair = Pair {
            cameras: std::array::from_fn(|_| {
                let mut set = Upscalers::default();
                set.register(kind, Ok(provider.clone()));
                Resolve::for_camera(set)
            }),
            images: [None, None],
        };
        let base = Settings {
            mode: Mode::Device(kind),
            size: [320, 180],
            output: [640, 360],
            sharpness: 0.,
            adaptive: false,
        };
        for _ in 0..10 {
            let plans = pair.settings(base, [[800, 640], [801, 640]], 0.75, 2048);
            assert!(plans.iter().all(|p| p.mode == Mode::Temporal));
            assert_eq!(plans.map(|p| p.size), [[600, 480], [601, 480]]);
        }
        assert_eq!(provider.attempts.get(), 2);
        let plans = pair.settings(base, [[800, 640], [804, 640]], 0.75, 2048);
        assert!(plans.iter().all(|p| p.mode == base.mode));
        assert_eq!(plans.map(|p| p.size), [[533, 426], [536, 426]]);
        assert_eq!(provider.attempts.get(), 3);
    }

    #[test]
    fn asymmetric_sizes_scale_from_the_runtime_and_respect_the_device_limit() {
        assert_eq!(extent([1832, 1920], 0.5, 4096), [916, 960]);
        assert_eq!(extent([1931, 2003], 0.75, 4096), [1448, 1502]);
        assert_eq!(extent([2048, 2560], 2., 3840), [3072, 3840]);
        assert_eq!(extent([600, 900], f64::NAN, 8192), [600, 900]);
        assert_eq!(extent([1, 1], 0., 8192), [1, 1]);
    }
}
