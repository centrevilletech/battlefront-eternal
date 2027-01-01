//! A ledge should shade the back wall on one side of the depth
//! discontinuity. The front surface, sky, depth and motion are controls.
use super::*;
use crate::look::Occlusion;

fn perspective(eye: usize) -> View {
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Project to different positions with the two off-axis lenses.
    view.values[..16].copy_from_slice(&[
        1.,
        0.,
        0.,
        0.,
        0.,
        0.8,
        0.,
        0.,
        if eye == 0 { 0.25 } else { -0.25 },
        0.,
        -1.006018,
        -1.,
        0.,
        0.,
        -0.6018054,
        0.,
    ]);
    view
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn contact_shadows_track_each_lens_preserve_motion_and_release_when_disabled() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut world = World::new(Map {
        meshes: vec![
            effects::wall([-2., 2.], -3., [[0.8, 0.8, 0.8, 1.]; 2]),
            effects::wall([-2., 0.], -2.7, [[0.9, 0.2, 0.1, 1.]; 2]),
        ],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let mut targets = [0, 1].map(|_| {
        let mut target = Target::new(&device, [SIZE; 2]);
        target.motion = materials::texture(
            &device,
            "occlusion motion",
            [SIZE; 2],
            TextureFormat::Rg16Float,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        target.post_view.temporal = true;
        target.post_view.output = [SIZE; 2];
        target
    });
    type Buffers = (Vec<u8>, Vec<u8>, Vec<u8>);
    let mut reference: [Option<Buffers>; 2] = [None, None];
    for mode in ["off", "high", "low", "high", "off"] {
        world.set_occlusion(Occlusion::choose(mode, None));
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        for (eye, target) in targets.iter_mut().enumerate() {
            let view = perspective(eye);
            let mut previous = view;
            previous.values[frame::VIEW + 12] -= 0.25;
            let (encoder, draws) = pipeline.encode(
                &device,
                &queue,
                resident,
                Sample {
                    view: &view,
                    previous: &previous,
                    offset: [0.001, -0.001, 0.],
                    headset: true,
                },
                target,
            );
            assert_eq!(
                draws,
                match mode {
                    "high" => 6,
                    "low" => 5,
                    _ => 2,
                }
            );
            queue.submit([encoder.finish()]);
            let pixels = read_pixels(&device, &queue, &target.color);
            let depth = read_pixels(&device, &queue, target.depth.texture());
            let motion = read_pixels(&device, &queue, target.motion.texture());
            let Some((clean, original_z, original_v)) = &reference[eye] else {
                reference[eye] = Some((pixels, depth, motion));
                continue;
            };
            assert_eq!(&depth, original_z);
            assert_eq!(&motion, original_v);
            if mode == "off" {
                assert_eq!(&pixels, clean);
                continue;
            }
            let edge = [24, 40][eye];
            let mut changed = 0;
            let a = clean.as_chunks::<4>().0;
            let b = pixels.as_chunks::<4>().0;
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                let x = i % SIZE as usize;
                if x < edge || x > edge + 17 || i < SIZE as usize || a[0] != a[1] {
                    assert_eq!(a, b, "{mode} eye {eye} pixel {i}");
                } else if a[0].saturating_sub(b[0]) > 4 {
                    changed += 1;
                }
                assert_eq!(a[3], b[3]);
            }
            assert!(changed > 35, "{mode} eye {eye} contact pixels {changed}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn a_continuous_grazing_slope_does_not_cast_a_band_across_itself() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut slope = effects::wall([-2., 2.], -2., [[0.8; 4]; 2]);
    // Keep the silhouette fixed while receding from 2 to 22 m. Near
    // the top of the panel the perspective step exceeds 30 cm per pixel.
    for v in &mut slope.vertices[2..] {
        v.position = v.position.map(|x| x * 11.);
    }
    let mut world = World::new(Map {
        meshes: vec![slope],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let target = Target::new(&device, [SIZE; 2]);
    let view = perspective(0);
    let mut render = |mode| {
        world.set_occlusion(Occlusion::choose(mode, None));
        let scene = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        pipeline.draw(&device, &queue, scene, &view, &target);
        read_pixels(&device, &queue, &target.color)
    };
    let clean = render("off");
    // Exclude the first/last rows, where only a one-sided derivative exists.
    for mode in ["low", "high"] {
        let shaded = render(mode);
        for y in 10..54 {
            let row = 4 * y * SIZE as usize;
            let last = row + 4 * SIZE as usize;
            assert!(clean[row] > 150);
            let lost = clean[row..last]
                .iter()
                .zip(&shaded[row..last])
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(lost <= 1, "{mode} row {y} delta {lost}");
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn odd_scene_contacts_use_resolved_msaa_depth_below_glass_and_survive_hdr_changes() {
    use bfe_render::post_chain::layout::facts as f;
    use crate::graphics::capture;

    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut glass = effects::wall([-2., 2.], -2.4, [[0.8, 0.1, 0.2, 1.]; 2]);
    glass.blend = Blend::Alpha;
    // A solid label rendered by the transparent pass covers half the contact.
    for v in &mut glass.vertices[..2] {
        v.position[1] = 0.;
    }
    let mut world = World::new(Map {
        meshes: vec![
            effects::wall([-2., 2.], -3., [[0.7, 0.7, 0.7, 1.]; 2]),
            effects::wall([-2., 0.], -2.7, [[0.4, 0.4, 0.4, 1.]; 2]),
            glass,
        ],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let target = Target::new(&device, [127, 95]);
    let view = perspective(0);
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_THRESHOLD] = 2.;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_PASSES] = 2.;
    facts[f::HDR_WEIGHT] = 1.;
    for (samples, hdr, blur) in [(4, false, 0), (4, true, 1), (1, true, 6), (1, false, 2)] {
        world.options.samples = samples;
        world.set_post(hdr, 1., false, 0.25, &facts);
        let mut render = |on| {
            world.set_occlusion(
                Occlusion::choose(if on { "high" } else { "off" }, None)
                    .map(|x| Occlusion { blur, ..x }),
            );
            let resident = world
                .prepare(&device, &queue, &pipeline, &mut actors)
                .unwrap();
            pipeline.draw(&device, &queue, resident, &view, &target);
            assert_eq!(target.bloom.borrow().is_some(), hdr);
            capture::rgba(&device, &queue, &target.color, false).unwrap()
        };
        let clean = render(false);
        let shaded = render(true);
        let mut contacts = 0;
        let mut protected = 0;
        for (a, b) in clean
            .as_chunks::<4>()
            .0
            .iter()
            .zip(shaded.as_chunks::<4>().0)
        {
            if a[0] > 150 && a[1] < 55 {
                assert_eq!(a, b, "glass, samples={samples}, hdr={hdr}");
                protected += 1;
            } else if a[0].saturating_sub(b[0]) > 4 {
                contacts += 1;
            }
        }
        assert!(protected > 3000, "missing label: {protected}");
        assert!(
            contacts > 60,
            "samples={samples}, hdr={hdr}, pixels={contacts}"
        );
    }
}
