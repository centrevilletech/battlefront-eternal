use super::*;

#[test]
#[ignore = "requires a wgpu adapter"]
fn native_and_temporal_presentations_reuse_a_skinned_mesh_without_stale_positions() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    target.post_view.output = [SIZE; 2];
    let (mut world, mut actors, record) = actor_scene();
    let mut bank = input(&[record]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    let mut first = None;
    for (temporal, x) in [(false, 0.), (true, 0.5), (false, 0.), (true, 0.)] {
        target.post_view.temporal = temporal;
        actors.track_motion(temporal);
        let mut bone = IDENTITY.map(|v| v as f32);
        bone[12] = x;
        actors.pose(&bank, [bone; 2].as_flattened(), 0..1);
        assert_eq!(actors.previous.is_empty(), !temporal);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        assert_eq!(pipeline.draw(&device, &queue, resident, &view, &target), 2);
        let pixels = read_pixels(&device, &queue, &target.color);
        let red = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|&&p| p == [255, 0, 0, 255])
            .count();
        assert_eq!(red, 72);
        if x == 0. {
            assert_eq!(first.get_or_insert_with(|| pixels.clone()), &pixels);
        } else {
            assert_ne!(first.as_ref(), Some(&pixels));
        }
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn opaque_msaa_resolves_real_coverage_and_steps_aside_for_temporal_or_downsampling() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, record) = actor_scene();
    let mut bank = input(&[record]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    let bones = [IDENTITY.map(|v| v as f32); 2];
    for (samples, temporal, width, expected) in [
        (1, false, SIZE, false),
        (4, false, SIZE, true),
        (4, true, SIZE, false),
        (4, false, SIZE / 2, false),
        (4, false, SIZE * 2, true),
        (1, false, SIZE, false),
    ] {
        world.options.samples = samples;
        target.post_view.output = [width; 2];
        target.post_view.temporal = temporal;
        actors.pose(&bank, bones.as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        // An eye with its own reconstruction also suspends MSAA. Switching
        // back to native spatial drawing must restore the requested samples.
        assert_eq!(
            pipeline.draw(&device, &queue, resident, &view, &target),
            2 + usize::from(expected),
            "eye {samples}x, temporal={temporal}, width={width}",
        );
        let (encoder, draws) = pipeline.encode(
            &device,
            &queue,
            resident,
            Sample {
                view: &view,
                previous: &view,
                offset: [0.; 3],
                headset: false,
            },
            &target,
        );
        queue.submit([encoder.finish()]);
        assert_eq!(
            draws,
            2 + usize::from(expected),
            "{samples}x, temporal={temporal}, width={width}"
        );
        let pixels = read_pixels(&device, &queue, &target.color);
        let mut edge = 0;
        let mut solid = 0;
        for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
            assert_eq!([b, a], [0, 255]);
            assert!((254..=256).contains(&(u16::from(r) + u16::from(g))));
            edge += usize::from(r > 0 && g > 0);
            solid += usize::from(r == 255);
        }
        assert!((35..=95).contains(&solid), "{solid} solid pixels");
        if expected {
            assert!((10..=55).contains(&edge), "{edge} mixed pixels");
        } else {
            assert_eq!(edge, 0);
        }
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn page_blur_includes_world_and_hud_but_leaves_the_dialog_and_kept_pause_separate() {
    use crate::graphics::{antialias::Filter, composite::Composite};
    let (device, queue) = gpu();
    let image = || {
        materials::texture(
            &device,
            "page test",
            [SIZE; 2],
            materials::COLOR,
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST
                | TextureUsages::TEXTURE_BINDING,
            1,
        )
        .create_view(&Default::default())
    };
    let source = image();
    let scratch = [image(), image()];
    let pause = image();
    let modal = image();
    let output = image();
    let mut layers = Composite::new(&device);
    layers.upload(&device, [SIZE; 2]);
    let mut world = Vec::new();
    let mut hud = Vec::new();
    let mut dialog = Vec::new();
    for y in 0..SIZE {
        for x in 0..SIZE {
            world.extend([if x < 32 { 255 } else { 0 }, 0, 0, 255]);
            // This is GL's bottom-up interface.
            hud.extend(if y < 24 { [0, 255, 0, 255] } else { [0; 4] });
            dialog.extend(if x == 31 && y == 48 {
                [0, 0, 255, 255]
            } else {
                [0; 4]
            });
        }
    }
    materials::write(&queue, source.texture(), &world);
    materials::write(&queue, &layers.overlay, &hud);
    layers.antialias = Filter::Quality;
    layers.blur(&device, &queue, &source, &scratch, &pause, 4.);
    let p = read_pixels(&device, &queue, pause.texture());
    let pixel = |a: &[u8], x: usize, y: usize| -> [u8; 4] { a.as_chunks::<4>().0[64 * y + x] };
    assert_eq!(pixel(&p, 6, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&p, 32, 62), [0, 255, 0, 255]);
    assert!((80..=180).contains(&pixel(&p, 32, 15)[0]));
    assert!((80..=180).contains(&pixel(&p, 50, 40)[1]));
    layers.antialias = Filter::Off;
    materials::write(&queue, &layers.overlay, &vec![0; world.len()]);
    layers.blur(&device, &queue, &pause, &scratch, &modal, 6.);
    let m = read_pixels(&device, &queue, modal.texture());
    assert!(pixel(&m, 36, 15)[0] > pixel(&p, 36, 15)[0]);
    materials::write(&queue, &layers.overlay, &dialog);
    layers.compose(
        &device,
        &queue,
        Some(&modal),
        &output,
        materials::COLOR,
        None,
        None,
    );
    let final_frame = read_pixels(&device, &queue, output.texture());
    assert_eq!(pixel(&final_frame, 31, 15), [0, 0, 255, 255]);
    assert_eq!(pixel(&final_frame, 32, 15), pixel(&m, 32, 15));
    assert_eq!(read_pixels(&device, &queue, pause.texture()), p);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_smaller_distant_bank_preserves_the_sky_and_full_resolution_actor_coverage() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    let (_, mut actors, record) = actor_scene();
    let mut world = World::new(Map {
        meshes: vec![sky_layer(1, Blend::Opaque, 0.)],
        textures: vec![
            Image::rgba(1, 1, vec![255, 0, 0, 255]),
            Image::rgba(1, 1, vec![0, 255, 0, 255]),
        ],
        ..Default::default()
    });
    let mut bank = input(&[record]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    let bones = [IDENTITY.map(|v| v as f32); 2];
    let mut reference = None;
    for (size, expected_draws) in [(SIZE, 2), (33, 3), (33, 3), (SIZE, 2)] {
        target.post_view.output = [size; 2];
        actors.pose(&bank, bones.as_flattened(), 0..1);
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let (encoder, draws) = pipeline.encode(
            &device,
            &queue,
            resident,
            Sample {
                view: &view,
                previous: &view,
                offset: [0.; 3],
                headset: false,
            },
            &target,
        );
        assert_eq!(draws, expected_draws);
        queue.submit([encoder.finish()]);
        let pixels = read_pixels(&device, &queue, &target.color);
        let mut red = 0;
        for &[r, g, b, a] in pixels.as_chunks::<4>().0 {
            assert_eq!([b, a], [0, 255]);
            assert_eq!(u16::from(r) + u16::from(g), 255);
            red += usize::from(r == 255);
        }
        assert_eq!(red, 72);
        if let Some(old) = &reference {
            assert_eq!(old, &pixels);
        } else {
            reference = Some(pixels);
        }
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn turning_locks_arm_motion_and_only_stamps_the_covered_depth_for_reconstruction() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    target.motion = materials::texture(
        &device,
        "arm motion",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
        1,
    )
    .create_view(&Default::default());
    let (mut world, mut actors, mut record) = actor_scene();
    record[draw::REC_WORLD + 14] = -1.;
    let mut bank = input(&[record]);
    bank[frame::AMBIENT..frame::AMBIENT + 3].fill(1.);
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    let mut previous = view;
    previous.values[frame::VIEW + 12] = 0.3;
    let bones = [IDENTITY.map(|v| v as f32); 2];
    for (visible, temporal) in [(true, true), (false, true), (true, false), (true, true)] {
        target.post_view.temporal = temporal;
        target.post_view.output = [SIZE; 2];
        actors.pose(&bank, &[], 0..0);
        if visible {
            actors.append_view(&bank, bones.as_flattened(), 1, Arms::OWN);
        }
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let (encoder, _) = pipeline.encode(
            &device,
            &queue,
            resident,
            Sample {
                view: &view,
                previous: &previous,
                offset: [0.; 3],
                headset: false,
            },
            &target,
        );
        queue.submit([encoder.finish()]);
        let image = read_pixels(&device, &queue, &target.color);
        let velocity = read_pixels(&device, &queue, target.motion.texture());
        let depth = read_pixels(&device, &queue, target.depth.texture());
        let mut locked = 0;
        for (i, &[r, g, _, _]) in image.as_chunks::<4>().0.iter().enumerate() {
            let u = u16::from_le_bytes([velocity[i * 4], velocity[i * 4 + 1]]);
            let z = f32::from_le_bytes(depth.as_chunks::<4>().0[i]);
            if r > g {
                assert_eq!(u & 0x7fff, 0);
                assert_eq!(z == 0., temporal);
                locked += 1;
            } else {
                assert_ne!(u & 0x7fff, 0);
                assert!((z - 0.9).abs() < 1e-5);
            }
        }
        assert_eq!(locked, if visible { 72 } else { 0 });
    }
}
