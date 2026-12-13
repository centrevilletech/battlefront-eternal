use super::*;

fn eye_sample(columns: &[[f32; 4]; 3], [x, y]: Screen) -> Screen {
    let [u, v, w] = [0, 1, 2].map(|i| {
        f64::from(columns[0][i]) * x + f64::from(columns[1][i]) * y + f64::from(columns[2][i])
    });
    assert!(w > 0.);
    [0.5 + 0.5 * u / w, 0.5 - 0.5 * v / w]
}

// Unproject a left-eye sample into the common physical plane independently
// of the compositor. The head faces down -Z for this fixture.
fn on_visor(view: &View, [u, v]: Screen) -> Screen {
    let mut matrix = Matrix4::default();
    matrix.from_array(&view.values, frame::PROJECTION);
    let mut camera = Matrix4::default();
    camera.from_array(&view.values, frame::VIEW);
    matrix.multiply(&camera).invert();
    let mut ray = Vector3::new(u * 2. - 1., 1. - 2. * v, 0.);
    ray.apply_matrix4(&matrix);
    let x = view.values[frame::EYE];
    let t = -panel::DISTANCE / ray.z;
    [x + t * (ray.x - x), t * ray.y].map(|p| p / panel::DISTANCE)
}

#[test]
fn a_centered_crop_preserves_aspect_all_instruments_and_valid_eye_pixels() {
    let sizes = [
        [1920, 1080],
        [547, 883],
        [768, 768],
        [5120, 1440],
        [1921, 817],
    ];
    for cant in [-0.18, 0., 0.16] {
        for scale in [0.8, 1., 1.2] {
            let mut pose = views(0., [0.; 3], cant);
            pose[1].values[frame::PROJECTION + 5] *= 1.5;
            let mut frame = Frame::new(pose, Sight::default(), 1.);
            frame.instrument_scale = scale;
            let mirror = frame.mirror().unwrap();
            for size in sizes {
                let placement = mirror.placement(size);
                let [x, y, w, h] = placement.viewport.map(f64::from);
                assert!(x >= 0. && y >= 0. && w > 0. && h > 0.);
                assert!(x.min(y) < 1e-4);
                assert!((2. * x + w - f64::from(size[0])).abs() < 0.001);
                assert!((2. * y + h - f64::from(size[1])).abs() < 0.001);
                let sample = |at| {
                    let uv = eye_sample(&placement.transform, at);
                    assert!(uv.iter().all(|v| (-1e-6..=1.000001).contains(v)), "{uv:?}");
                    on_visor(&pose[0], uv)
                };
                close(sample([0.; 2]), [0.; 2]);
                let [dx, dy] = sample([1.; 2]);
                assert!((dx / dy - w / h).abs() < 1e-5);
                assert!(dx >= 0.552 * frame.instrument_fit().unwrap());
                assert!(dy >= 0.514 * frame.instrument_fit().unwrap());
                for sx in [-1., 1.] {
                    for sy in [-1., 1.] {
                        close(sample([sx, sy]), [dx * sx, dy * sy]);
                    }
                }
            }
        }
    }
}

#[test]
fn the_spectator_framing_survives_zoom_and_head_movement() {
    let camera = |yaw: f64, center, zoom| {
        let pose = views(yaw, center, 0.10);
        let [x, y, z] = center;
        let sight = Sight {
            aim: Some([x - yaw.sin() * 10., y, z - yaw.cos() * 10.]),
            lock: None,
        };
        let frame = Frame::new(pose, sight, zoom);
        if zoom > 1. {
            assert_ne!(
                frame.views[0].values[frame::PROJECTION],
                pose[0].values[frame::PROJECTION]
            );
        }
        frame.mirror().unwrap().placement([1280, 720])
    };
    let fixed = camera(0., [0.; 3], 1.);
    for zoom in [1., 4.] {
        let moved = camera(1.4, [46., 5., -479.], zoom);
        for point in [[0.; 2], [1.; 2], [-0.5, 0.25]] {
            close(
                eye_sample(&fixed.transform, point),
                eye_sample(&moved.transform, point),
            );
        }
    }
}
