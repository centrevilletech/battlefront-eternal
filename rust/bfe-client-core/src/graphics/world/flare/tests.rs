use super::*;
use bfe_content_native::geometry::Geometry;
use serde_json::json;

#[test]
fn the_admitted_picture_matches_the_catalog_and_pads_only_the_radii() {
    // SunHost::picture skips the two camera sources and the dynamic aim.
    let spec = bfe_render::programs::spec("effects/sun-s2").unwrap();
    assert_eq!(
        spec.uniforms,
        &[
            ("projectionMatrix", 16),
            ("viewMatrix", 16),
            ("sunAim", 4),
            ("sunDisc", 4),
            ("sunRing0", 4),
            ("sunRing1", 4),
            ("sunRing2", 4),
            ("sunRadii", 3),
            ("sunFlare", 4),
            ("sunSpike", 4),
        ]
    );
    let mut source = std::array::from_fn(|i| (i + 1) as f64);
    let frame = Frame::new([0., 0., -1.], 2, &source).unwrap();
    let rows: [[f32; 4]; 8] = bytemuck::cast(frame.params);
    assert_eq!(rows[0], [0., 0., -1., 0.]);
    assert_eq!(rows[1], [1., 2., 3., 4.]);
    assert_eq!(rows[2], [5., 6., 7., 8.]);
    assert_eq!(rows[3], [9., 10., 11., 12.]);
    assert_eq!(rows[4], [13., 14., 15., 16.]);
    assert_eq!(rows[5], [17., 18., 19., 0.]);
    assert_eq!(rows[6], [20., 21., 22., 23.]);
    assert_eq!(rows[7], [24., 25., 26., 27.]);
    for invalid in [f64::NAN, f64::INFINITY, f64::MAX] {
        source[26] = invalid;
        assert!(Frame::new([0., 0., -1.], 0, &source).is_none());
    }
}

#[test]
fn a_live_look_change_uses_the_outdoor_light_without_a_gl_frame() {
    let mut frame = Frame::new([0., 0., -1.], 0, &[0.; 27]).unwrap();
    let light = [0., -3., 4.];
    frame.visible = false;
    let (_, activity) = bfe_test_alloc::measure_thread_activity(|| {
        frame.publish(light, true);
        assert!(frame.visible);
        assert_eq!(frame.params.aim, [0., 0.6, -0.8, 1.]);
        frame.publish(light, false);
        assert_eq!(frame.params.aim, [0., 0., -1., 0.]);
        for missing in [[0.; 3], [f64::NAN, 0., 1.]] {
            frame.publish(missing, true);
            assert_eq!(frame.params.aim, [0., 0., -1., 1.]);
        }
    });
    assert_eq!(activity, 0);
}

#[test]
fn the_split_counts_drawable_dome_parts_including_the_default_layer() {
    let mesh = |layer| loader::Mesh {
        name: String::new(),
        geometry: Geometry {
            vertices: 3,
            indices: vec![0, 1, 2],
            attributes: vec![],
            buffers: vec![],
            groups: vec![],
        },
        material: loader::Material {
            kind: MaterialKind::Sky,
            extended: None,
            blend: loader::Blend::Opaque,
            cutout: false,
            double_sided: false,
            flags: 0,
            far: true,
            texture: None,
            bump: None,
            detail: None,
            record: json!({"skyLayer": layer}),
        },
    };
    let mut parts = [
        mesh(3.),
        mesh(0.),
        mesh(0.5),
        mesh(0.25),
        mesh(0.),
        mesh(0.),
        mesh(0.),
        mesh(0.),
    ];
    parts[3].material.blend = loader::Blend::Additive;
    parts[4].material.kind = MaterialKind::Terrain;
    parts[5].geometry.vertices = 0;
    parts[6].geometry.indices.clear();
    parts[7].material.record = json!({});
    assert_eq!(before_flare(&parts), 3);
    assert_eq!(before_flare(&[]), 0);
}
