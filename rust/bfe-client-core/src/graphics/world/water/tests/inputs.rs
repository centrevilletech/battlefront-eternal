use super::*;

#[test]
fn depth_range_is_independent_of_the_main_lens_and_surface_limits() {
    let water = publication();
    let view = camera_at([2., 24.96875, 90.]);
    let seen = view::survey(&water.source, water.mode, &view, [64; 2], [0.; 2], false);
    assert!(!seen.near && seen.far);
    let mut draw = Draw {
        scattering_far: [0.2, 0.5, 0.7, 1.],
        ..Draw::default()
    };
    draw.publish(&water);
    draw.lens(&view, water.mode, seen, None);
    assert_eq!(draw.span, [0.2, 80., 80., 140.]);
    assert_eq!(draw.scattering_far, [0.2, 0.5, 0.7, 300.]);

    // The readback places water at 94 m and a distant panel at 105 m.
    // In the authored projection the water wins. Extending only the
    // scenery projection to 1200 m puts the panel ahead in depth.
    let stored = |z: f32, far: f32| (far - 2. * far / z) / (far - 2.);
    let surface = stored(94., draw.scattering_far[3]);
    assert!((surface - 0.985292).abs() < 1e-6);
    assert!(stored(105., 1200.) < surface && surface < stored(105., 300.));
    assert!(stored(94., 1200.) < stored(105., 1200.));
}

#[test]
fn audit_reads_the_display_phase_without_advancing_waves_or_contacts() {
    let mut frame = Frame::default();
    assert!(frame.audit().is_null());
    let mut water = publication();
    let mut view = camera_at([2., 2., -2.]);
    for time in [10., 10.125] {
        view.values[camera::TIME] = time;
        water.prepare(&view, &[(1, [2., -0.25, -2.], [0.; 3])]);
        water.phase.update::<V8, _>(&mut Rock::default());
    }
    let wave = water.phase.result[out::WAVE];
    frame.published = Some(Box::new(water));
    let audit = frame.audit();
    assert_eq!(audit["surfaceTime"], 0.125);
    assert_eq!(audit["wave"], wave);
    assert_eq!(audit["normalFrames"], json!([1., 2., 0.25]));
    assert_eq!(audit["maskFrames"], json!([0., 1., 0.75]));
    assert_eq!(audit["waders"], 1);
    assert_eq!(audit["wakeQuads"], 0);
    assert_eq!(frame.audit(), audit);
    assert_eq!(frame.time(), 0.125);
}
