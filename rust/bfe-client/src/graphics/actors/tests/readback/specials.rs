//! Dedicated passes through the real scene pipeline and its retained resources.
use super::*;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn jetpack_flame_combustion_smoke_and_embers_stop_together() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    use bfe_render::effects as fx;
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[..16].copy_from_slice(&[
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1.002002, -1., 0., 0., -0.2002002, 0.,
    ]); // near 0.1, far 100
    view.values[frame::FOG_RANGE..frame::FOG_RANGE + 2].copy_from_slice(&[5., 100.]);
    let handles = Some((7, [8, 9, 10]));
    let mut rows = [0.; fx::INPUT_LEN];
    let mut data: Vec<f32> = Vec::new();
    let mut add = |id: u32, order: f64, values: &[f32]| {
        let at = fx::DRAW_AT + rows[fx::IN_DRAWS] as usize * fx::DRAW_STRIDE;
        rows[fx::IN_DRAWS] += 1.;
        rows[at..at + 6].copy_from_slice(&[
            fx::KIND_BATCH as f64,
            id as f64,
            1.,
            0.,
            data.len() as f64,
            1.,
        ]);
        rows[at + fx::DRAW_KEY + 1] = order;
        rows[at + fx::DRAW_KEY + 5] = id as f64;
        data.extend_from_slice(values);
    };
    // Nozzle, axis, bend, radius, phase, time, power, hasDepth.
    add(
        7,
        10.,
        &[
            -0.65, 0.35, -1.3, 0., -1., 0., 0.06, 0., 0., 0.075, 1., 0.25, 1., 1.,
        ],
    );
    // Birth xyz/time, flow xyz/life, axis xyz/radius, seed/opacity, time/kind/drag.
    add(
        8,
        11.,
        &[
            -0.21, 0., -1.3, 0., 0., -0.1, 0., 1., 0., -1., 0., 0.19, 1., 1., 0.15, 0., 7.,
        ],
    );
    add(
        9,
        8.,
        &[
            0.21, 0., -1.3, 0., 0., -0.1, 0., 1., 0., -1., 0., 0.19, 2., 1., 0.15, 1., 3.,
        ],
    );
    add(
        10,
        11.,
        &[
            0.65, 0., -1.3, 0., 0., -0.1, 0., 1., 0., -1., 0., 0.08, 3., 1., 0.15, 2., 1.8,
        ],
    );
    world.options.soft_particles = true;

    let mut render = |source| {
        world.set_jetpacks(source, &rows, &data);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let count = pipeline.draw(&device, &queue, resident, &view, &target);
        (count, read_pixels(&device, &queue, &target.color))
    };
    let clean = render(None);
    let (count, image) = render(handles);
    assert_eq!(count, clean.0 + 3);
    for x in [16, 27, 37, 48] {
        let delta = (0..64)
            .flat_map(|y| (x - 4..=x + 4).map(move |u| 4 * (y * 64 + u)))
            .map(|at: usize| {
                (0..3)
                    .map(|k| image[at + k].abs_diff(clean.1[at + k]))
                    .max()
                    .unwrap()
            })
            .max()
            .unwrap();
        assert!(delta > 3, "effect at column {x} has peak change {delta}");
    }
    assert_eq!(clean, render(None));
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn sniper_trail_and_pulse_follow_both_eyes() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    use bfe_render::effects as fx;
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[..16].copy_from_slice(&[
        1.,
        0.,
        0.,
        0.,
        0.,
        1.,
        0.,
        0.,
        0.,
        0.,
        -100.1 / 99.9,
        -1.,
        0.,
        0.,
        -20. / 99.9,
        0.,
    ]);
    view.values[frame::VIEW + 14] = -4.8;
    view.values[frame::EYE + 2] = 4.8;
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[5., 100.]);
    let mut rows = [0.; fx::DRAW_AT + 2 * fx::DRAW_STRIDE];
    rows[fx::IN_DRAWS] = 2.;
    for (row, (id, at, order)) in rows[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
        .iter_mut()
        .zip([(7., 0., 11.), (16., 19., 12.)])
    {
        row[..6].copy_from_slice(&[fx::KIND_BATCH as f64, id, 1., 0., at, 1.]);
        row[fx::DRAW_KEY + 1] = order;
        row[fx::DRAW_KEY + 5] = id;
    }
    let data: [f32; 33] = [
        1.35, 0., 1.8, -1.35, 0., 1.8, 1., 0.04, 0., 1.4, 0.06, 0.24, 0., 0.25, 0.06, 0.5, 1., 0.,
        0.03125, 0., 0.98, 1.8, 0., 0., 0., 0.12, 0.3, 1., 1.6, 0.50, 0., 0., 0.35,
    ];
    world.set_sniper(Some([7, 16]), &rows, &data);
    let resident = world
        .prepare(&device, &queue, &pipeline, &mut actors)
        .unwrap();
    for shift in [-0.375, 0.375] {
        view.values[frame::VIEW + 12] = shift;
        view.values[frame::EYE] = -shift;
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 3);
        let pixels = read_pixels(&device, &queue, &target.color);
        let rgba = pixels.as_chunks::<4>().0;
        let x = if shift < 0. { 28 } else { 36 };
        assert!(rgba[32 * 64 + x][0] > 128);
        assert!(rgba[21 * 64 + x][2] > 100);
        assert_eq!(rgba[21 * 64 + 64 - x], [0, 255, 0, 255]);
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn debris_fire_and_arcs_respect_occlusion_soft_particles_and_release() {
    use bfe_render::effects as fx;
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::PROJECTION + 10] = -1.;
    view.values[frame::PROJECTION + 14] = -2.;
    view.values[frame::VIEW + 10] = -1.;
    view.values[frame::VIEW + 14] = -2.;
    view.values[frame::EYE + 2] = -2.;
    view.values[frame::SUN_DIRECTION + 1] = -1.;
    view.values[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    view.values[frame::FOG_RANGE..frame::FOG_RANGE + 2].copy_from_slice(&[10., 20.]);
    let mut rows = [0.; fx::INPUT_LEN];
    rows[fx::IN_DRAWS] = 3.;
    for (row, (first, order)) in rows[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
        .iter_mut()
        .zip([
            ([fx::KIND_BATCH as f64, 3., 1., 0., 0., 1536.], 11.),
            ([fx::KIND_BATCH as f64, 5., 1., 0., 17., 1536.], 9.),
            ([fx::KIND_MESH as f64, 3., 4., 6., 41., 0.], 12.),
        ])
    {
        row[..6].copy_from_slice(&first);
        row[fx::DRAW_KEY + 1] = order;
        row[fx::DRAW_KEY + 5] = row[1];
    }
    let mut data: Vec<f32> = vec![
        // Warm flash at (-0.5, 0.25), then the hot clock.
        -0.5, 0.25, 0.75, 0., 0., 0., 0., 1., 0.22, 0.22, 0., 1., 2., 0., 0.25, 0., 0.2,
        // Smoke at (+0.5, 0.25), then its clock and wind.
        0.5, 0.25, 0.65, 0., 0., 0., 0., 1., 0.25, 0.25, 0., 1., 0., 0., 1., -10., 0.25, 0., 0., 0.,
        0.2, 0.55, 0., 0.32, // Three vertex planes. Two edges of a horizontal ribbon.
        -0.65, -0.5, 0.55, -0.65, -0.5, 0.55, 0.65, -0.5, 0.55, 0.65, -0.5, 0.55, 1.3, 0., 0., 1.3,
        0., 0., 1.3, 0., 0., 1.3, 0., 0., -1., 0., 0.11, 0.15, 1., 0., 0.11, 0.15, -1., 1., 0.11,
        0.15, 1., 1., 0.11, 0.15,
    ];
    data.extend([0, 1, 2, 1, 3, 2].map(f32::from_bits));
    assert_eq!(data.len(), 87);
    // Isolate a large delayed flash. The green wall should stay untouched
    // until birth, and outside the circular halo even at peak intensity.
    rows[fx::IN_DRAWS] = 1.;
    let mut delayed = data.clone();
    delayed[3] = 0.21;
    delayed[8..10].fill(0.5);
    delayed[14] = 1.6;
    world.options.soft_particles = false;
    for clock in [0.2, 0.21] {
        delayed[16] = clock;
        world.set_destruction(Some([3, 5, 3]), &rows, &delayed);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let rgba = pixels.as_chunks::<4>().0;
        assert_eq!(rgba[24 * 64 + 16][0] > 0, clock >= delayed[3]);
        // Inside the quad but beyond its radius, near the right edge.
        assert_eq!(rgba[18 * 64 + 31], [0, 255, 0, 255]);
    }
    rows[fx::IN_DRAWS] = 3.;
    for (soft, hidden, clear) in [
        (false, false, false),
        (true, false, false),
        (false, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        world.options.soft_particles = soft;
        if hidden {
            for index in [2, 19, 43, 46, 49, 52] {
                data[index] = 0.95;
            }
        }
        if clear {
            rows[fx::IN_DRAWS] = 0.;
        }
        world.set_destruction(Some([3, 5, 3]), &rows, &data);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        for dx in [-4i32, 4] {
            view.values[frame::VIEW + 12] = dx as f64 / 32.;
            view.values[frame::EYE] = -dx as f64 / 32.;
            let count = pipeline.draw(&device, &queue, resident, &view, &target);
            assert_eq!(count, if clear { 1 } else { 4 });
            let pixels = read_pixels(&device, &queue, &target.color);
            let rgba = pixels.as_chunks::<4>().0;
            if hidden || clear {
                assert!(rgba.iter().all(|&p| p == [0, 255, 0, 255]));
                continue;
            }
            let at = |x: i32, y: i32| rgba[(y * 64 + x + dx) as usize];
            let (flash, smoke, arc) = (at(16, 24), at(48, 24), at(32, 48));
            assert!(flash[0] > flash[2] && flash[1] == 255, "{flash:?}");
            assert!(if soft {
                (8..30).contains(&flash[0])
            } else {
                flash[0] > 90
            });
            assert!(
                if soft { smoke[1] > 190 } else { smoke[1] < 160 },
                "{smoke:?}"
            );
            assert!(arc[2] > arc[0] && arc[0] > 25 && arc[1] == 255, "{arc:?}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn only_heated_piece_materials_glow_scorch_and_dissolve() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);

    let (mut world, mut actors, mut record) = actor_scene();
    let bones = [IDENTITY.map(|x| x as f32); 2];
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    actors.pieces.admit(83);
    let mut sample = |program, heat, soot, dissolve| {
        record[draw::REC_PROGRAM] = program;
        record[draw::REC_EXTRA + 4..draw::REC_EXTRA + 13]
            .copy_from_slice(&[heat, 1., 1., soot, 0., 0., 0., 0.3, dissolve]);
        actors.pose(&input(&[record]), bones.as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, resident, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let i = 4 * (32 * 64 + 32);
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    };
    let ordinary = sample(79., 1., 1., 1.);
    assert_eq!(ordinary, [255, 0, 0]);
    let glow = sample(83., 1., 0., 0.);
    assert!(glow[1] > 60 && glow[2] > 20, "{glow:?}");
    assert!(sample(83., 0., 1., 0.)[0] < 160);
    assert_eq!(sample(83., 0., 0., 1.), [0, 255, 0]);
    assert_eq!(ordinary, sample(79., 1., 1., 1.));
}
