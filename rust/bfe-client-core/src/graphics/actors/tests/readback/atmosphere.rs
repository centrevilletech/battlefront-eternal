//! Dedicated passes through the real scene pipeline and its retained resources.
use super::*;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn rolling_dust_respects_terrain_tint_depth_softness_expiry_and_release() {
    use bfe_render::effects as fx;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut view) = super::effects::stages();
    view.values[frame::FOG_RANGE..][..2].copy_from_slice(&[40., 100.]);
    let mut rows = [0.; fx::INPUT_LEN];
    rows[fx::IN_DRAWS] = 1.;
    rows[fx::DRAW_AT..][..6].copy_from_slice(&[fx::KIND_BATCH as f64, 12., 1., 0., 0., 160.]);
    let mut draw = |handle, depth, seconds, soft| {
        let data = [
            -2.45, 0., depth, 0., 0., 0., 0., 1., 0.75, 0., 1., 0., seconds, 1., 0., 0.,
        ];
        world.options.soft_particles = soft;
        world.set_rolling_dust(handle, &rows, &data);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        read_pixels(&device, &queue, &target.color)
    };
    // A red dust puff crosses the green wall at z = -5. It should be
    // roughly half as opaque 0.175 m in front of that wall with soft depth.
    let red = |pixels: &[u8]| -> u32 {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 64 < 26)
            .map(|(_, p)| u32::from(p[0]))
            .sum()
    };
    let empty = draw(None, -4.85, 0.2, false);
    let sharp = red(&draw(Some(12), -4.85, 0.2, false));
    let soft = red(&draw(Some(12), -4.85, 0.2, true));
    assert_eq!(red(&empty), 0);
    assert!(
        sharp > 300 && soft * 10 > sharp * 4 && soft * 10 < sharp * 6,
        "red totals {sharp} and {soft}"
    );
    assert_eq!(draw(Some(12), -5.4, 0.2, false), empty);
    assert_eq!(draw(Some(12), -4.85, 1.1, false), empty);
    assert_eq!(draw(None, -4.85, 0.2, true), empty);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn fog_dust_and_steam_obey_depth_order_fade_and_release() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    use bfe_render::effects as fx;
    use crate::online::steam::Batches;
    let (mut world, mut actors, mut view) = super::effects::stages();
    let mut rows = [0.; fx::INPUT_LEN];
    let batch = |id: u32, count: usize, at: usize| {
        [
            fx::KIND_BATCH as f64,
            id as f64,
            count as f64,
            0.,
            at as f64,
            count as f64,
        ]
    };
    let set = |rows: &mut [f64], i: usize, fields: [f64; 6], order: f64| {
        let at = fx::DRAW_AT + i * fx::DRAW_STRIDE;
        rows[at..at + 6].copy_from_slice(&fields);
        rows[at + fx::DRAW_KEY + 1] = order;
        rows[at + fx::DRAW_KEY + 5] = fields[1];
    };
    let cards = [
        1., 0., -8., 4., 0., 0.625, 0.25, 1., 0.5, 0.8, 1., 0., 0., 0., 1., 0., 3., 0., -6., 3.,
        0., 1., 1., 0.25, 0., 1., 0., -0.25, 0., 1., 0., 0.,
    ];
    set(&mut rows, 0, batch(14, 1, 0), 10.);
    set(&mut rows, 1, batch(15, 1, 16), 10.);
    rows[fx::IN_DRAWS] = 2.;

    let render = |world: &mut World, actors: &mut Actors, view: &View, draws| {
        let resident = world.prepare(&device, &queue, &pipeline, actors).unwrap();
        assert_eq!(
            pipeline.draw(&device, &queue, resident, view, &target),
            draws
        );
        read_pixels(&device, &queue, &target.color)
    };
    let sample =
        |image: &[u8], x: usize, y: usize| -> [u8; 4] { image.as_chunks::<4>().0[y * 64 + x] };
    let baseline = render(&mut world, &mut actors, &view, 2);
    world.set_atmosphere([(14, 0), (15, 0)], None, &rows, &cards);
    let image = render(&mut world, &mut actors, &view, 4);
    for (x, expected) in [
        (36, [105u8, 128, 119, 255]),
        (42, [255, 64, 0, 255]),
        (48, [255, 64, 0, 255]),
    ] {
        let rgba = sample(&image, x, 32);
        assert!(
            rgba.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
            "at {x},32 got {rgba:?}"
        );
    }
    assert_eq!(sample(&image, 48, 29), sample(&baseline, 48, 29));
    rows[fx::IN_DRAWS] = 1.;
    world.set_atmosphere([(14, 0)], None, &rows, &cards);
    view.values[frame::FADE..][..2].copy_from_slice(&[6., 10.]);
    let faded = render(&mut world, &mut actors, &view, 3);
    assert!(sample(&faded, 36, 32)[1].abs_diff(32) <= 2);
    view.values[frame::FADE..][..2].copy_from_slice(&[20., 100.]);
    let mut cloud = [
        -2.375, 0., -4.75, 2., 0., 1., 1., 0., 0., 1., 1., 0., 0., 0., 1., 0.,
    ];
    for (z, soft, red) in [
        (-4.75, false, 255u8),
        (-4.75, true, 128),
        (-5.1, false, 0),
        (-5.1, true, 0),
    ] {
        cloud[2] = z;
        world.options.soft_particles = soft;
        world.set_atmosphere([(14, 0)], None, &rows, &cloud);
        let image = render(&mut world, &mut actors, &view, 3);
        let pixel = sample(&image, 16, 32);
        assert!(
            pixel[0].abs_diff(red) <= 3,
            "{pixel:?} at z={z} soft={soft}"
        );
    }
    let owner = Batches {
        volume: 41,
        target: 73,
        composite: 42,
        wisps: Some((43, 0)),
    };
    let mut data = vec![0f32; 10 + 85 + 3 + 4 + 138];
    data[..10].copy_from_slice(&[-0.3, -1.5, -8., 0., 1., 0., 6., 5.5, 6., 0.]);
    data[10..14].copy_from_slice(&[1., 32., 32., 1.]);
    data[95..98].copy_from_slice(&[32., 32., 1.]);
    data[98..102].copy_from_slice(&[0., 0., 0., 1.]);
    data[102] = 1.;
    data[103..107].copy_from_slice(&[-0.3, -1.5, -8., 1.]);
    data[139..143].copy_from_slice(&[0., 1., 0., 0.]);
    data[239] = 1.;
    for j in 0..8 {
        data[14 + j * 4 + 3] = -100.;
        data[175 + j * 4 + 3] = -100.;
    }
    set(
        &mut rows,
        0,
        [fx::KIND_INTO as f64, 41., 1., 0., 73., 32. * 65536. + 32.],
        9.5,
    );
    set(&mut rows, 1, batch(42, 1, 95), 10.);
    set(&mut rows, 2, batch(43, 1, 98), 11.);
    world.options.soft_particles = false;
    rows[fx::IN_DRAWS] = 2.;
    world.set_atmosphere([], Some(owner), &rows, &data);

    let steam = render(&mut world, &mut actors, &view, 4);
    assert!((0..64).any(|y| (28..64).any(|x| sample(&steam, x, y)[1] > 2)));
    for y in 0..64 {
        for x in 0..28 {
            assert_eq!(sample(&steam, x, y), sample(&baseline, x, y));
        }
    }
    rows[fx::IN_DRAWS] = 3.;
    world.set_atmosphere([], Some(owner), &rows, &data);
    let wisps = render(&mut world, &mut actors, &view, 5);
    assert!(wisps != steam);
    for count in [1., 0.] {
        rows[fx::IN_DRAWS] = count;
        world.set_atmosphere([], Some(owner), &rows, &data);
        assert!(baseline == render(&mut world, &mut actors, &view, 2));
    }
}
