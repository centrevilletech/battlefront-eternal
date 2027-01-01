use super::*;

#[test]
fn a_cut_discards_history_but_normal_movement_keeps_it() {
    let mut previous = View {
        values: [0.; bfe_render::shader::FRAME_FLOATS],
    };
    for i in [0, 5, 10, 15, 16, 21, 26, 31] {
        previous.values[i] = 1.;
    }
    let mut view = previous;
    view.values[32] += 0.2;
    assert!(!cut(&view, &previous));
    let mut diagonal = previous;
    diagonal.values[32..34].copy_from_slice(&[3., 4.]);
    assert!(!cut(&diagonal, &previous));
    diagonal.values[34] = 0.1;
    assert!(cut(&diagonal, &previous));
    for (slot, change) in [
        (32, 6.),
        (33, -7.),
        (34, 20.),
        (0, 0.3),
        (5, 0.3),
        (26, -0.24),
    ] {
        let mut next = view;
        next.values[slot] += change;
        assert!(cut(&next, &previous), "changed slot {slot}");
    }
}

#[test]
fn reconstructs_the_game_camera_for_temporal_providers() {
    let mut view = View {
        values: [0.; bfe_render::shader::FRAME_FLOATS],
    };
    let (near, far, fov_y) = (0.3, 700., 1.12_f64);
    view.values[5] = (fov_y * 0.5).tan().recip();
    view.values[10] = -(far + near) / (far - near);
    view.values[14] = -2. * near * far / (far - near);
    let [n, f, lens] = lens(&view).map(f64::from);
    assert!((n - near).abs() < 0.0001 && (f - far).abs() < 0.1);
    assert!((lens - fov_y).abs() < 0.0001);
}

#[test]
fn cycling_subpixel_samples_and_stale_settings_are_safe() {
    for (input, output, period) in [(1, 1, 8), (2, 3, 18), (1, 2, 32), (1, 4, 32)] {
        for i in 0..period {
            let point = jitter(i, input, output);
            assert_eq!(point, jitter(i + period, input, output));
            assert!(point.into_iter().all(|axis| axis.abs() < 0.5));
            assert!((0..i).all(|j| point != jitter(j, input, output)));
        }
    }
    let second = jitter(1, 640, 960);
    assert_eq!(second[0], -0.25);
    assert!((second[1] + 1. / 6.).abs() < 1e-6);
    assert_eq!(Mode::from_setting("temporal"), Mode::Temporal);
    assert_eq!(Mode::from_setting("spatial"), Mode::Spatial);
    for id in ["dlss", "fsr", "metalfx", "xess"] {
        assert_eq!(
            Mode::from_setting(id),
            Mode::Device(DeviceUpscaler::from_id(id).unwrap())
        );
    }
    for id in ["off", "bilinear", "old-setting"] {
        assert_eq!(Mode::from_setting(id), Mode::Linear);
    }
}

#[test]
fn project_depth_into_a_rotated_previous_camera() {
    let mut view = View {
        values: [0.; bfe_render::shader::FRAME_FLOATS],
    };
    view.values[0] = 2.;
    view.values[5] = 1.5;
    view.values[8..10].copy_from_slice(&[0.1, 0.2]);
    for i in [16, 21, 26, 31] {
        view.values[i] = 1.;
    }
    view.values[32..35].copy_from_slice(&[1., 2., 3.]);
    let mut old = view;
    old.values[18] = 0.36;
    old.values[22] = 0.48;
    old.values[26] = 0.8;
    old.values[32..35].copy_from_slice(&[2., 0., 4.]);
    let [x, y, z, shift] = previous_depth(&view, &old);
    // Project an actual point using the current asymmetric lens, then
    // compare against the old view's Z row evaluated in world space.
    let point = [2., 1.5, -1.];
    let d = 3. - point[2];
    let u = 2. * (point[0] - 1.) / d - 0.1;
    let v = 1.5 * (point[1] - 2.) / d - 0.2;
    let predicted = (x * u + y * v + z) * d + shift;
    let actual = (2. - point[0]) * 0.36 - point[1] * 0.48 + (4. - point[2]) * 0.8;
    assert!((predicted - actual).abs() < 1e-5);
}

#[test]
fn select_only_the_reconstruction_pass_the_extent_needs() {
    let mut resolve = Resolve {
        upscalers: Upscalers::default(),
        filters: OnceCell::new(),
        history: None,
    };
    let mut select = |mode, size, output| {
        resolve.select(Settings {
            mode,
            size,
            output,
            sharpness: 0.5,
            adaptive: false,
        })
    };
    let native = [1920, 1080];
    let smaller = [1280, 720];
    let device = Mode::Device(DeviceUpscaler::Fsr);
    for mode in [device, Mode::Temporal, Mode::Spatial, Mode::Linear] {
        assert_eq!(select(mode, native, smaller), (Mode::Linear, native));
    }
    assert_eq!(
        select(Mode::Spatial, native, native),
        (Mode::Linear, native)
    );
    assert_eq!(
        select(Mode::Spatial, smaller, native),
        (Mode::Spatial, smaller)
    );
    assert_eq!(
        select(Mode::Temporal, native, native),
        (Mode::Temporal, native)
    );
    assert_eq!(select(device, smaller, native), (Mode::Temporal, smaller));
    assert_eq!(select(device, [1; 2], [1; 2]), (Mode::Temporal, [1; 2]));
    assert!(resolve.filters.get().is_none());
}

#[derive(Default, Clone)]
pub(super) struct Selective {
    pub(super) attempts: std::rc::Rc<std::cell::Cell<usize>>,
}

impl bfe_upscale::Upscaler for Selective {
    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String> {
        self.attempts.set(self.attempts.get() + 1);
        if scale == 1. {
            return Err("native AA unavailable".into());
        }
        if output[0] == 801 {
            return Ok([0, 0]);
        }
        Ok(output.map(|v| v * 2 / 3))
    }
    fn render(&mut self, _: bfe_upscale::Frame<'_>) -> Result<(), String> {
        unreachable!()
    }
}

#[test]
fn unsupported_requests_are_cached_only_until_the_extent_or_preset_changes() {
    let mut providers = Upscalers::default();
    let provider = Selective::default();
    let attempts = provider.attempts.clone();
    let kind = DeviceUpscaler::MetalFx;
    let device = Mode::Device(kind);
    providers.register(kind, Ok(provider));
    let mut resolve = Resolve::for_camera(providers);
    let mut settings = Settings {
        mode: device,
        size: [1920, 1080],
        output: [1920, 1080],
        sharpness: 0.,
        adaptive: false,
    };
    for _ in 0..5 {
        assert_eq!(resolve.select(settings), (Mode::Temporal, settings.size));
    }
    assert_eq!(attempts.get(), 1);
    assert!(resolve.upscalers.supports(kind));
    settings.size = [1250, 704];
    assert_eq!(resolve.select(settings), (device, [1280, 720]));
    assert_eq!(resolve.select(settings), (device, [1280, 720]));
    assert_eq!(attempts.get(), 2);
    settings.size = [600, 480];
    settings.output = [801, 640];
    assert_eq!(resolve.select(settings), (Mode::Temporal, settings.size));
    settings.output = [900, 720];
    assert_eq!(resolve.select(settings), (device, [600, 480]));
    assert_eq!(attempts.get(), 4);
}

#[test]
fn adaptive_floor_checks_the_returned_pixels_and_respects_manual_scale() {
    let kind = DeviceUpscaler::Dlss;
    let mut providers = Upscalers::default();
    providers.register(kind, Ok(Selective::default()));
    let mut resolve = Resolve::for_camera(providers);
    let mut settings = Settings {
        mode: Mode::Device(kind),
        size: [1520, 855],
        output: [1600, 900],
        sharpness: 0.,
        adaptive: true,
    };
    assert_eq!(resolve.select(settings), (Mode::Temporal, [1520, 855]));
    settings.adaptive = false;
    assert_eq!(resolve.select(settings), (settings.mode, [1066, 600]));
    settings.adaptive = true;
    settings.size = [960, 540];
    assert_eq!(resolve.select(settings), (settings.mode, [1066, 600]));
}
