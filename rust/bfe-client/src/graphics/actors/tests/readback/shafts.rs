use super::*;
#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn placed_lights_and_space_dust_use_the_published_mesh_and_streak() {
    use bfe_render::effects as fx;
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut view) = super::effects::stages();
    let (mut rows, mut data) = world.test_shaft_rows();
    let px = |p: &[u8], x: usize, y: usize| p.as_chunks::<4>().0[y * 64 + x];
    let mut show = |world: &mut World, view: &View, n: usize, data: &[f32]| {
        rows[fx::IN_DRAWS] = n as f64;
        world.set_shafts(&rows, data);
        world.particles.as_mut().unwrap().publish(&rows, data);
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        assert_eq!(
            pipe.draw(&device, &queue, scene, view, &target),
            2 + n + usize::from(n == 2)
        );
        read_pixels(&device, &queue, &target.color)
    };
    let base = show(&mut world, &view, 0, &data);
    let both = show(&mut world, &view, 2, &data);
    for (x, y, g) in [(32, 36, 179), (32, 42, 243), (32, 46, 64), (40, 36, 0)] {
        assert!(px(&both, x, y)[1].abs_diff(g) <= 2);
    }
    // At the same X the shaft samples the opaque center and the flare
    // samples the transparent edge. A missing material would fail this.
    assert!(px(&both, 38, 36)[1].abs_diff(36) <= 2);
    assert_eq!(px(&both, 38, 46), px(&base, 38, 46));
    assert_eq!(px(&both, 48, 32), [255; 4]);
    assert_eq!(px(&both, 48, 29), px(&base, 48, 29));
    assert_eq!(px(&both, 26, 36), [0, 255, 0, 255]);
    let dust = show(&mut world, &view, 1, &data);
    assert_eq!(px(&dust, 32, 42), px(&base, 32, 42));
    assert_eq!(px(&dust, 48, 32), [255; 4]);
    view.values[frame::FADE..][..2].copy_from_slice(&[6., 10.]);
    let faded = show(&mut world, &view, 2, &data);
    assert!(px(&faded, 48, 32)[1].abs_diff(64) <= 2);
    assert_eq!(px(&faded, 32, 36), px(&both, 32, 36));
    view.values[frame::FADE..][..2].copy_from_slice(&[20., 100.]);
    data[0] = -1.;
    for (z, soft, red) in [(-4.85, false, 255), (-4.85, true, 128), (-5.1, true, 0)] {
        data[2] = z;
        world.options.soft_particles = soft;
        let image = show(&mut world, &view, 1, &data);
        assert!(px(&image, 16, 32)[0].abs_diff(red) <= 3);
    }
    assert!(base == show(&mut world, &view, 0, &data));

    // Keep the shared publication fixed while switching the cameras.
    use bfe_render::post_chain::layout::facts as f;
    data[0] = 5.;
    data[2] = -8.;
    rows[fx::IN_DRAWS] = 2.;
    world.set_shafts(&rows, &data);
    world.particles.as_mut().unwrap().publish(&rows, &data);
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_THRESHOLD] = 0.5;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_PASSES] = 2.;
    facts[f::HDR_WEIGHT] = 1.;
    for hdr in [false, true] {
        world.set_post(hdr, 1., false, 0.25, &facts);
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        for (eye, center) in [(-0.25, 35usize), (0.25, 29)] {
            view.values[frame::VIEW + 12] = -eye;
            view.values[frame::EYE] = eye;
            view.values[frame::PROJECTION + 8] = eye / 4.;
            for j in 0..=1 {
                let shift = j as f32 * (2. / 64.);
                let sample = Sample {
                    view: &view,
                    previous: &view,
                    offset: [shift, -shift, 0.],
                    headset: true,
                };
                let (encoder, draws) = pipe.encode(&device, &queue, scene, sample, &target);
                assert_eq!(draws, 5);
                queue.submit([encoder.finish()]);
                let p = read_pixels(&device, &queue, &target.color);
                let x = center + j;
                assert!(px(&p, x, 36 + j)[1].abs_diff(179) <= 2);
                assert!(px(&p, x, 46 + j)[1].abs_diff(64) <= 2);
                assert_eq!(px(&p, x + 16, 32 + j), [255; 4]);
                assert_eq!(
                    px(&p, x + 16, 29 + j)[1] > 3,
                    hdr,
                    "missing super-white dust halo"
                );
            }
        }
    }
}
