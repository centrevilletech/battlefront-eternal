use super::*;
use bfe_render::interface::Instrument::{self, *};

const GROUPS: [Instrument; 23] = [
    Teams,
    FriendlyScore,
    OpposingScore,
    Clock,
    Target,
    Radar,
    Systems,
    Flags,
    Capture,
    Health,
    Equipment,
    Primary,
    Secondary,
    PrimaryLabel,
    SecondaryLabel,
    Jetpack,
    Seating,
    Prompt,
    Offer,
    Messages,
    Chat,
    Stats,
    Performance,
];

fn quad(units: Screen, origin: Screen, [w, h]: Screen) -> [[f32; 3]; 4] {
    [[0., 0.], [0., h], [w, 0.], [w, h]]
        .map(|offset| vertex([0, 1].map(|i| origin[i] + offset[i] / units[i])))
}

fn project(panel: &Panel, group: Instrument, units: Screen, origin: Screen) -> [Screen; 4] {
    let mut data = quad(units, origin, [136., 84.]);
    panel.instruments.place(&mut data, group, units);
    data.map(|v| screen(panel, v))
}

#[test]
fn changing_mirror_aspect_or_the_publishers_pin_does_not_move_visor_groups() {
    let frame = Frame::new(views(0.63, [10., 1.5, 80.], 0.1), Sight::default(), 1.);
    let normal = Panel::pair(&frame, camera(), [1024, 768]).unwrap();
    for size in [[540, 960], [1920, 1080], [5120, 1440], [1024, 1024]] {
        let next = Panel::pair(&frame, camera(), size).unwrap();
        let [w, h] = size.map(f64::from);
        let unit = (w / 1024.).min(h / 768.);
        for viewport in [
            [w / unit, h / unit],
            [1024., (768. * (h / w + 0.25)).floor()],
        ] {
            for role in GROUPS {
                for i in 0..2 {
                    let before = project(&normal[i], role, [1024., 768.], [0.1, 0.3]);
                    let after = project(&next[i], role, viewport, [0.82, 0.9]);
                    for (a, b) in before.into_iter().zip(after) {
                        close(a, b);
                    }
                }
            }
        }
    }
}

#[test]
fn all_persistent_panels_fit_both_canted_lenses_without_crossing_the_sight() {
    for yaw in [0., 0.9, std::f64::consts::PI] {
        for cant in [-0.16, 0., 0.16] {
            let mut pair = views(yaw, [5., 2., -40.], cant);
            pair[0].values[frame::PROJECTION] *= 1.9;
            pair[1].values[frame::PROJECTION + 5] *= 2.1;
            let frame = Frame::new(pair, Sight::default(), 1.);
            for panel in Panel::pair(&frame, camera(), [1024, 768]).unwrap() {
                let center = screen(&panel, vertex([0.5, 0.5]));
                for role in GROUPS {
                    let mut large = quad([1024., 768.], [0.; 2], [1600., 720.]);
                    panel.instruments.place(&mut large, role, [1024., 768.]);
                    let points = large.map(|v| screen(&panel, v));
                    assert!(
                        points.iter().flatten().all(|v| (0.01..0.99).contains(v)),
                        "{role:?} {points:?}"
                    );
                    assert!(
                        (0..2).any(|i| {
                            points.iter().all(|p| p[i] < center[i] - 0.02)
                                || points.iter().all(|p| p[i] > center[i] + 0.02)
                        }),
                        "{role:?} {points:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn tactical_map_is_centered_square_and_resists_outlying_labels() {
    let frame = Frame::new(views(0., [0.; 3], 0.), Sight::default(), 1.);
    for size in [[1920, 1080], [768, 1024], [3840, 1080]] {
        let [left, right] = Panel::pair(&frame, camera(), size).unwrap();
        for (eye, panel) in [left, right].into_iter().enumerate() {
            let units = [1024., 768. * f64::from(size[1]) / f64::from(size[0])];
            let mut vertices = [
                quad(units, [0.1; 2], [450., 450.]),
                quad(units, [1.3; 2], [66., 20.]),
            ]
            .concat();
            panel.instruments.place(&mut vertices, TacticalMap, units);
            let tl = screen(&panel, vertices[0]);
            let br = screen(&panel, vertices[3]);
            let view = &frame.views[eye];
            let p = &view.values[frame::PROJECTION..];
            close(
                [0, 1].map(|i| (tl[i] + br[i]) * 0.5),
                expected(view, [0., 0., -1.5]),
            );
            let half = 0.280 * frame.instrument_fit().unwrap();
            close([(br[0] - tl[0]) / p[0], (br[1] - tl[1]) / p[5]], [half; 2]);
        }
    }
}

#[test]
fn the_map_is_round_at_a_fixed_depth_and_its_contacts_cannot_steer_it() {
    let frame = Frame::new(views(0., [0.; 3], 0.), Sight::default(), 1.);
    let units = [1365., 768.];
    // The first limiting edge is the right lens's left edge. Intersect
    // that ray with the 1.5 m plane at the largest selectable size.
    let width = ((1. - 0.18) * 1.5 / 1.04 - 0.032) / (0.65 * 1.2);
    for (panel, view) in Panel::pair(&frame, camera(), [1920, 1080])
        .unwrap()
        .iter()
        .zip(&frame.views)
    {
        let map = quad(units, [0.85, 0.04], [160.; 2]);
        let mut art = map.to_vec();
        art.extend(quad(units, [0.96, 0.11], [42., 21.]));
        let mut alone = map;
        panel.instruments.place(&mut alone, Radar, units);
        panel.instruments.place(&mut art, Radar, units);
        assert_eq!(alone, &art[..4]);
        let tl = screen(panel, art[0]);
        let br = screen(panel, art[3]);
        let p = &view.values[frame::PROJECTION..];
        assert!(((br[0] - tl[0]) / p[0] - (br[1] - tl[1]) / p[5]).abs() < 1e-6);
        close(
            [0, 1].map(|i| (tl[i] + br[i]) * 0.5),
            expected(view, [0.444 * width, 0.316 * width, -1.5]),
        );
    }
}

#[test]
fn the_authored_perspective_survives_and_bad_units_leave_a_group_alone() {
    let frame = Frame::new(views(0., [0.; 3], 0.), Sight::default(), 1.);
    let [left, right] = Panel::pair(&frame, camera(), [960, 540]).unwrap();
    let mut art = quad([1024., 640.], [0.05; 2], [150., 50.]);
    art[2][2] -= 45.;
    art[3][2] -= 45.;
    let mut moved = art;
    left.instruments.place(&mut moved, Health, [f64::NAN, 0.]);
    assert_eq!(art, moved);
    left.instruments.place(&mut moved, Health, [1024., 640.]);
    assert_ne!(art, moved);
    assert_eq!(art.map(|v| v[2]), moved.map(|v| v[2]));
    right.instruments.place(&mut art, Health, [1024., 640.]);
    assert_eq!(art, moved);
}

#[test]
fn only_the_instruments_grow_and_both_eyes_share_the_limit() {
    let pose = views(0., [0.; 3], 0.);
    let sight = Sight {
        aim: Some([0., 0., -1000.]),
        lock: None,
    };
    let measured = |scale, narrow| {
        let mut eyes = pose;
        if narrow {
            eyes[1].values[frame::PROJECTION] *= 3.;
        }
        let mut frame = Frame::new(eyes, sight, 1.);
        frame.instrument_scale = scale;
        let panels = Panel::pair(&frame, camera(), [1600, 900]).unwrap();
        let mut sizes = [0.; 2];
        for i in 0..2 {
            let panel = &panels[i];
            let mut aim = [vertex([0.5; 2])];
            panel.place(&mut aim, [0.5; 2], frame.aim.unwrap()[i]);
            close(
                screen(panel, aim[0]),
                expected(&eyes[i], sight.aim.unwrap()),
            );
            let rect = project(panel, Equipment, [1024., 768.], [0.1; 2]);
            assert!(rect.iter().flatten().all(|v| (0.01..0.99).contains(v)));
            sizes[i] = (rect[2][0] - rect[0][0]) / eyes[i].values[frame::PROJECTION];
        }
        assert!((sizes[0] - sizes[1]).abs() < 1e-6);
        sizes[0]
    };
    for narrow in [false, true] {
        let normal = measured(1., narrow);
        for (scale, ratio) in [
            (0.2, 0.8),
            (1.05, 1.05),
            (1.2, 1.2),
            (3., 1.2),
            (f64::NAN, 1.),
        ] {
            assert!((measured(scale, narrow) / normal - ratio).abs() < 1e-5);
        }
    }
    assert!(measured(1.2, true) < measured(1., false));
}
