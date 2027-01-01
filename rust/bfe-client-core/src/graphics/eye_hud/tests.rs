mod instruments;
mod mirror;
use super::*;
use bfe_render::interface::{anchor, IDENTITY};
use three::{CoordinateSystem, Matrix4, Vector3};

pub(in crate::graphics) fn views(yaw: f64, center: Point, cant: f64) -> [View; 2] {
    [-1., 1.].map(|s| {
        let mut view = View {
            values: [0.; frame::LEN],
        };
        let dx = s * 0.032;
        let eye = [
            center[0] + dx * yaw.cos(),
            center[1],
            center[2] - dx * yaw.sin(),
        ];
        let mut m = Matrix4::default();
        m.make_rotation_y(yaw - s * cant)
            .set_position(eye[0], eye[1], eye[2])
            .invert()
            .to_array(&mut view.values, frame::VIEW);
        view.values[frame::EYE..frame::EYE + 3].copy_from_slice(&eye);
        m.make_perspective(
            -0.25,
            0.25,
            0.25,
            -0.25,
            0.25,
            100.,
            CoordinateSystem::WebGL,
        )
        .to_array(&mut view.values, frame::PROJECTION);
        let p = &mut view.values[frame::PROJECTION..];
        p[0] = 1. + s * 0.04;
        p[5] = 1.125 - s * 0.05;
        p[8] = s * 0.20 - 0.02;
        p[9] = -s * 0.10;
        view
    })
}

pub(in crate::graphics) fn camera() -> [[f32; 16]; 2] {
    let mut m = Matrix4::default();
    let t = (std::f64::consts::PI / 6.).tan();
    m.make_perspective(
        -t,
        t,
        t * 0.75,
        -t * 0.75,
        1.,
        10000.,
        CoordinateSystem::WebGL,
    );
    [m.elements, IDENTITY].map(|m| m.map(|x| x as f32))
}

pub(in crate::graphics) fn expected(view: &View, [x, y, z]: Point) -> Screen {
    let mut matrix = Matrix4::default();
    let mut p = Vector3::new(x, y, z);
    p.apply_matrix4(matrix.from_array(&view.values, frame::VIEW));
    p.apply_matrix4(matrix.from_array(&view.values, frame::PROJECTION));
    [(1. + p.x) * 0.5, (1. - p.y) * 0.5]
}

fn screen(panel: &Panel, [x, y, z]: [f32; 3]) -> Screen {
    let [projection, model] = panel.camera.map(|a| a.map(f64::from));
    let [x, y, z, w] = transform4(
        &mul(&projection, &model),
        [x.into(), y.into(), z.into(), 1.],
    );
    assert!(w > 0. && z.abs() <= w, "w={w}, z={z}");
    [(1. + x / w) * 0.5, (1. - y / w) * 0.5]
}

fn vertex([u, v]: Screen) -> [f32; 3] {
    let m = anchor(u, v, false, 768.);
    [m[12], m[13], m[14]].map(|v| v as f32)
}

fn close(actual: Screen, expected: Screen) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "{actual:?} != {expected:?}"
    );
}

#[test]
fn optics_magnify_about_each_eyes_aim_without_reprojecting_the_panels() {
    let views = views(0.17, [0.11, -0.02, 0.], 0.04);
    let aim = [28., 36., -1024.];
    let target = [0.22, 0.08, -4.];
    let sight = Sight {
        aim: Some(aim),
        lock: Some(target),
    };
    let open = Frame::new(views, sight, 1.);
    let scoped = Frame::new(views, sight, 4.);
    let before = Panel::pair(&open, camera(), [1920, 1080]).unwrap();
    let after = Panel::pair(&scoped, camera(), [1920, 1080]).unwrap();
    for eye in 0..2 {
        let pivot = expected(&views[eye], aim);
        close(scoped.aim.unwrap()[eye].unwrap(), pivot);
        let lock = expected(&views[eye], target);
        let magnified = [0, 1].map(|i| pivot[i] + 4. * (lock[i] - pivot[i]));
        close(scoped.lock.unwrap()[eye].unwrap(), magnified);
        close(expected(&scoped.views[eye], target), magnified);
        assert_eq!(before[eye].camera, after[eye].camera);
        for (i, &value) in views[eye].values.iter().enumerate() {
            if ![0, 5, 8, 9].map(|k| frame::PROJECTION + k).contains(&i) {
                assert_eq!(value, scoped.views[eye].values[i]);
            }
        }
    }
}

#[test]
fn missing_aim_bad_zoom_and_looking_away_preserve_both_display_frusta() {
    let views = views(0.02, [0.; 3], 0.03);
    let front = Some([0., 0., -1024.]);
    for (aim, zoom) in [
        (None, 8.),
        (Some([0., 0., 5.]), 8.),
        (Some([9., 0., -1.]), 4.),
        (front, f64::NAN),
        (front, f64::INFINITY),
        (front, -2.),
        (front, 1.),
    ] {
        let frame = Frame::new(views, Sight { aim, lock: None }, zoom);
        assert_eq!(frame.views.map(|v| v.values), views.map(|v| v.values));
    }
}

#[test]
fn tracked_motion_moves_world_labels_but_keeps_the_hud_at_one_head_relative_depth() {
    let aim = [28., 36., -1024.];
    let lock = [0.6, 0.1, -3.];
    let from = [0.5, 0.44];
    let mut previous = None;
    for (yaw, center) in [(0., [0.; 3]), (0.31, [0.23, -0.19, 0.16])] {
        let views = views(yaw, center, 0.055);
        let before = views.map(|v| v.values);
        let frame = Frame::new(
            views,
            Sight {
                aim: Some(aim),
                lock: Some(lock),
            },
            1.,
        );
        let panels = Panel::pair(&frame, camera(), [1920, 1080]).unwrap();
        let mut flat = [[0.; 2]; 2];
        for (eye, panel) in panels.iter().enumerate() {
            flat[eye] = screen(panel, vertex([0.14, 0.18]));
            for (target, point) in [(frame.aim, aim), (frame.lock, lock)] {
                let mut positions = [vertex(from)];
                panel.place(&mut positions, from, target.unwrap()[eye]);
                close(screen(panel, positions[0]), expected(&views[eye], point));
            }
            // A marker is attached at its pivot, not at the glyphs' centroid.
            let mut glyph = [vertex(from), vertex([0.51, 0.43])];
            let delta = [0, 1].map(|i| glyph[1][i] - glyph[0][i]);
            panel.place(&mut glyph, from, frame.lock.unwrap()[eye]);
            for i in 0..2 {
                assert!((glyph[1][i] - glyph[0][i] - delta[i]).abs() < 0.0001);
            }
        }
        assert_ne!(flat[0], flat[1]);
        assert_eq!(frame.views.map(|v| v.values), before);
        if let Some((prior_flat, prior_aim)) = previous {
            for (a, b) in flat.into_iter().zip(prior_flat) {
                close(a, b);
            }
            assert_ne!(frame.aim, prior_aim);
        }
        previous = Some((flat, frame.aim));
    }
}

#[test]
fn the_other_eye_can_see_a_name_or_flag_missing_from_the_first() {
    let mut frame = Frame::new(views(0., [0.; 3], 0.), Sight::default(), 1.);
    assert!(frame.name([0., 0., 1.]).is_none());
    let right = [3.7, 0., -4.];
    assert!(frame.name(right).is_some());
    assert_eq!(frame.name_at(0, 0), None);
    close(
        frame.name_at(0, 1).unwrap(),
        expected(&frame.views[1], right.map(f64::from)),
    );
    assert!(frame.flag([0., 0., -0.1]).is_none());
    let (pivot, distance) = frame.flag([-3.7, 0., -4.]).unwrap();
    close(frame.flag_at(1, 0).unwrap(), pivot.map(f64::from));
    assert_eq!(frame.flag_at(1, 1), None);
    assert!((distance - 3.7_f64.hypot(4.)).abs() < 1e-6);
    let mut vertices = [vertex([0.5, 0.5]), vertex([0.6, 0.6])];
    Panel::pair(&frame, camera(), [960, 540]).unwrap()[0].place(
        &mut vertices,
        [0.5, 0.5],
        frame.name_at(0, 0),
    );
    assert_eq!(
        vertices[0], vertices[1],
        "the invisible eye retained a mono quad"
    );
}

#[test]
fn actual_points_clip_at_both_planes_and_distant_aim_only_needs_a_forward_ray() {
    let lenses = views(0., [0.; 3], 0.).each_ref().map(Lens::new);
    for lens in lenses {
        for z in [-0.1, -1024.] {
            assert!(lens.visible([0., 0., z], true).is_none());
        }
        assert!(lens.visible([0., 0., -1024.], false).is_some());
        for p in [
            [0., 0., 0.],
            [0., 0., 1.],
            [f64::NAN; 3],
            [0., f64::INFINITY, -1.],
            [0., 45., -1.],
        ] {
            assert!(lens.visible(p, false).is_none(), "{p:?}");
        }
    }
}

#[test]
fn the_panel_fits_mismatched_frusta_and_keeps_source_aspect() {
    let mut pair = views(0., [0.; 3], 0.);
    pair[0].values[frame::PROJECTION] = 2.3;
    pair[1].values[frame::PROJECTION + 5] = 2.6;
    let frame = Frame::new(pair, Sight::default(), 1.);
    let panels = Panel::pair(&frame, camera(), [1920, 1080]).unwrap();
    for (view, panel) in frame.views.iter().zip(panels) {
        let tl = screen(&panel, vertex([0., 0.]));
        let br = screen(&panel, vertex([1., 1.]));
        assert!(tl
            .into_iter()
            .chain(br)
            .all(|v| (-1e-6..=1.000001).contains(&v)));
        let p = &view.values[frame::PROJECTION..];
        let aspect = (br[0] - tl[0]) * p[5] / ((br[1] - tl[1]) * p[0]);
        assert!((aspect - 16. / 9.).abs() < 1e-6);
        close(
            screen(&panel, vertex([0.5, 0.5])),
            expected(view, [0., 0., -1.5]),
        );
    }
    assert!(Panel::pair(&frame, camera(), [0, 96]).is_none());
    let mut bad = camera();
    bad[0][5] = f32::NAN;
    assert!(Panel::pair(&frame, bad, [64; 2]).is_none());
}

#[test]
fn lock_corners_interpolate_and_clip_per_eye_before_choosing_picture_size() {
    let views = views(0., [0.; 3], 0.);
    let mut frame = Frame::new(views, Sight::default(), 1.);
    let samples = [([2.6, 0., -4.], 0.5), ([3.4, 0., -4.], 0.5)];
    assert!(frame.target(samples, 0.5).is_some());
    let panels = Panel::pair(&frame, camera(), [1024, 768]).unwrap();
    for (eye, panel) in panels.iter().enumerate() {
        let [l, t, r, b] = frame.bracket[eye].unwrap();
        let top_left = expected(&views[eye], [2.5, 0.5, -4.]);
        close([l, t], top_left);
        let bottom_right = expected(&views[eye], [3.5, -0.5, -4.]);
        close([r, b], [bottom_right[0].min(1.), bottom_right[1]]);
        assert_eq!(r == 1., eye == 0);
        let mut corners = [vertex([0.5; 2]); 16];
        panel.corners(&mut corners, [0.04; 2], Some([l, t, r, b]));
        for (index, pivot) in [[l, t], [l, b], [r, t], [r, b]].into_iter().enumerate() {
            close(screen(panel, corners[index * 4 + index]), pivot);
        }
    }
    assert!(frame.target([([0., 0., 1.], 0.5); 2], 1.).is_none());
    assert_eq!(frame.bracket, [None; 2]);
}

#[test]
fn common_publication_and_projection_do_not_allocate() {
    let views = views(0.2, [0.2, 0.1, 0.], 0.);
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        let mut frame = Frame::new(views, Sight::default(), 1.);
        for _ in 0..16 {
            frame.name([0.5, 0.5, -3.]).unwrap();
        }
        for _ in 0..4 {
            frame.flag([0.25, 0.25, -2.]).unwrap();
        }
        let panels = Panel::pair(&frame, camera(), [1920, 1080]).unwrap();
        for (i, panel) in panels.iter().enumerate() {
            let mut data = [vertex([0.5, 0.5]); 4];
            panel.place(&mut data, [0.5, 0.5], frame.name_at(3, i));
            std::hint::black_box(data);
        }
    });
    assert_eq!(calls, 0);
}
