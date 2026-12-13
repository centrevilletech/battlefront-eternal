//! GPU evidence for special passes. Compare the image with the same effect
//! removed, including the frame after an emitter stops publishing.
use super::*;
use crate::online::shields::Visible;

fn bubble(enhanced: bool, pulse: f32) -> Visible {
    let mut shield = Visible {
        image: None,
        center: [0., 0., 0.],
        scale: [0.5, 0.7, 0.5],
        color: [0.1, 0.3, 1.],
        specular: [0.; 3],
        direction: [0., -1., 0.],
        sunlight: [1.; 3],
        time: 2.,
        fade: 1.,
        charge: 1.,
        enhanced,
        aura: enhanced,
        birth: 2.,
        flash: 0.,
        impacts: [[0.; 4]; 6],
        powers: [0.; 6],
        blasts: [0.; 6],
    };
    // The last contact checks the odd lane of the last packed pair.
    shield.impacts[5] = [0., 0., 1., 1.99];
    shield.powers[5] = pulse;
    shield.blasts[5] = 1.;
    shield
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn shields_show_charge_hits_and_only_one_face_per_eye() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, _) = actor_scene();
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Give the shader a nonzero eye-to-shell distance while preserving
    // the fixture's orthographic projection and plane depth.
    view.values[frame::VIEW + 14] = -2.;
    view.values[14] = 2.;
    let mut show = |shells: Vec<Visible>, inside: bool| {
        view.values[frame::EYE + 2] = if inside { 0. } else { 2. };
        world.test_shields(shells);
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        let count = pipe.draw(&device, &queue, scene, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        (count, pixels)
    };
    let blue = |img: &[u8]| {
        img.as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[2] as u32)
            .sum::<u32>()
    };
    let center = |img: &[u8]| img[4 * (32 * 64 + 32) + 2];
    let (_, empty) = show(Vec::new(), false);
    let (normal, classic) = show(vec![bubble(false, 0.)], false);
    assert_eq!(normal, 2);
    assert!(blue(&classic) > 5000);
    let mut drained = bubble(false, 0.);
    drained.charge = 0.;
    assert_eq!(show(vec![drained], false).1, empty);
    let (outside, active) = show(vec![bubble(true, 0.)], false);
    assert_eq!(outside, 3, "plane, shell and aura");
    let (inside, cockpit) = show(vec![bubble(true, 0.)], true);
    assert_eq!(inside, 2, "aura hidden from inside");
    assert!(center(&cockpit) > 0 && center(&cockpit) < 25);
    assert!(blue(&cockpit) > 0 && cockpit != active);
    let (_, hit) = show(vec![bubble(true, 1.)], false);
    assert!(
        blue(&hit) > blue(&active) + 10000,
        "missing expanding impact"
    );
    assert!(center(&hit) > 100, "missing forward blast");
    assert_eq!(show(vec![], false).1, empty);
}

// Colored wall at 15 m and a green foreground edge at 5 m. Positions are
// specified in NDC so a displaced pixel has an unambiguous reference.
pub(super) fn wall(x: [f32; 2], z: f32, colors: [[f32; 4]; 2]) -> Mesh {
    let vertices = [(0, -1.), (1, -1.), (1, 1.), (0, 1.)]
        .map(|(side, y)| Vertex {
            position: [-z * x[side], -z * y, z],
            color: colors[side],
            ..Default::default()
        })
        .to_vec();
    Mesh {
        vertices,
        indices: vec![0, 1, 2, 0, 2, 3],
        transforms: vec![IDENTITY.map(|v| v as f32)],
        texture: None,
        bump: None,
        finish: Default::default(),
        blend: Blend::Opaque,
        sky: false,
        double_sided: false,
        far: false,
        lighting: crate::graphics::map::Lighting::Unlit,
        terrain: None,
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn near_geometry_dissolves_into_the_fixed_distant_image() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    // Orthographic projection, looking toward negative world Z.
    view.values[frame::PROJECTION + 10] = -1.;
    view.values[frame::FADE..][..2].copy_from_slice(&[0., 1.]);
    // The intermediate green panel must never leak through the red one.
    // Drawing a blended panel alone should use the square of its fade.
    for (middle, blend, color) in [
        (false, Blend::Opaque, [0u8, 0, 255]),
        (true, Blend::Opaque, [0, 0, 255]),
        (false, Blend::Alpha, [0, 0, 255]),
        (true, Blend::Opaque, [255, 255, 0]),
    ] {
        let [r, g, b] = color.map(|x| f32::from(x) / 255.);
        let mut far = wall([-1., 1.], -0.9, [[r, g, b, 1.]; 2]);
        far.far = true;
        let mut meshes = vec![far];
        if middle {
            meshes.push(wall([-1., 1.], -0.7, [[0., 1., 0., 1.]; 2]));
        }
        let mut front = wall([-1., 1.], -0.5, [[1., 0., 0., 1.]; 2]);
        front.blend = blend;
        meshes.push(front);
        let mut world = World::new(Map {
            meshes,
            ..Default::default()
        });
        let mut actors = Actors::default();
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        pipe.draw(&device, &queue, scene, &view, &target);
        let pixels = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + 32);
        let actual = &pixels[at..at + 3];
        let weight = if blend == Blend::Alpha { 0.25 } else { 0.5 };
        let expected = [
            weight + r * (1. - weight),
            g * (1. - weight),
            b * (1. - weight),
        ];
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(&x, y)| x.abs_diff((y * 255.).round() as u8) <= 1),
            "extra panel {middle}, {blend:?}, distant {color:?}: {actual:?}"
        );
    }
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn a_distant_backdrop_keeps_motion_but_never_occludes_near_geometry() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    target.motion = materials::texture(
        &device,
        "distant motion readback",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    )
    .create_view(&Default::default());
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[frame::PROJECTION + 10] = -1.;
    let mut previous = view;
    previous.values[frame::VIEW + 12] = -0.25;
    // The distant blue panel projects in front of the red one. Its depth
    // must be gone when the near projection starts, even on a camera pan.
    let mut far = wall([-4., 4.], -0.25, [[0., 0., 1., 1.]; 2]);
    far.far = true;
    let front = wall([-1., 0.], -0.5, [[1., 0., 0., 1.]; 2]);
    let mut world = World::new(Map {
        meshes: vec![far, front],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
    for (output, fade) in [(SIZE, true), (33, true), (SIZE, false), (SIZE, true)] {
        target.post_view.output = [output; 2];
        target.post_view.temporal = true;
        view.values[frame::FADE + 1] = f64::from(fade);
        let (encoder, _) = pipe.encode(
            &device,
            &queue,
            scene,
            Sample {
                view: &view,
                previous: &previous,
                offset: [0.; 3],
                headset: false,
            },
            &target,
        );
        queue.submit([encoder.finish()]);
        let color = read_pixels(&device, &queue, &target.color);
        let depth = read_pixels(&device, &queue, target.depth.texture());
        let motion = read_pixels(&device, &queue, target.motion.texture());
        // The projection maps clip Z = 0.5 into the GPU depth range at 0.75.
        for (x, z) in [(24, 0.75), (40, 1.)] {
            let at = 4 * (32 * 64 + x);
            let red = if x == 40 {
                0
            } else if fade {
                128
            } else {
                255
            };
            assert!(color[at].abs_diff(red) <= 1 && color[at + 2].abs_diff(255 - red) <= 1);
            assert_eq!(f32::from_le_bytes(depth[at..at + 4].try_into().unwrap()), z);
            // One quarter of a clip unit is one eighth of the viewport.
            let speed = u16::from_le_bytes([motion[at], motion[at + 1]]);
            assert!(speed.abs_diff(0x3000) <= 1, "x={x}, motion={speed:#x}");
        }
    }
}

pub(super) fn stages() -> (World, Actors, View) {
    let gradient = wall([-1., 1.], -15., [[0., 0., 1., 1.], [1., 0., 0., 1.]]);
    let foreground = wall([-1., -0.125], -5., [[0., 1., 0., 1.]; 2]);
    let mut world = World::new(Map {
        lamps: Default::default(),
        placements: Default::default(),
        plants: Default::default(),
        ocean: Default::default(),
        traffic: Default::default(),
        seamed_skies: vec![],
        water: None,
        meshes: vec![gradient, foreground],
        textures: vec![Image::rgba(1, 1, vec![255; 4])],
    });
    world.options.soft_particles = false;
    let mut view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    view.values[..16].copy_from_slice(&[
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., -1.006018, -1., 0., 0., -0.6018054, 0.,
    ]);
    view.values[frame::FADE..frame::FADE + 2].copy_from_slice(&[20., 100.]);
    let mut actors = Actors::default();
    actors.enable(&[17]);
    (world, actors, view)
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn heat_and_refraction_bend_the_scene_without_crossing_the_near_edge() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut view) = stages();
    let mut sprite = [0.; 21];
    sprite[2] = -10.;
    sprite[3..7].fill(1.);
    sprite[7] = 4.;
    sprite[19..21].fill(1.);
    let mut images = Vec::new();
    for (time, haze, blur) in [
        (0., false, false),
        (0., false, true),
        (0., true, false),
        (0.5, true, false),
        (0., true, true),
        (0., false, false),
    ] {
        let rows = [sprite];
        let mut batches = vec![];
        if blur {
            batches.push((false, 0, [2., 0.], &rows[..]));
        }
        if haze {
            batches.push((true, 0, [1., 0.], &rows[..]));
        }
        view.values[frame::TIME] = time;
        world.test_distortion(&batches);
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        let draws = pipe.draw(&device, &queue, scene, &view, &target);
        assert_eq!(draws > 2, haze || blur);
        let pixels = read_pixels(&device, &queue, &target.color);
        for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            if i % 64 < 28 {
                assert_eq!(*pixel, [0, 255, 0, 255], "distorted a foreground pixel {i}");
            } else if i % 64 >= 32 {
                assert_eq!(pixel[1], 0, "foreground leaked into the wall at {i}");
            }
        }
        images.push(pixels);
    }
    assert_eq!(images[0], images[5], "stale scene copy");
    for (a, b) in [(0, 1), (0, 2), (2, 3), (1, 4), (2, 4)] {
        let changed = images[a]
            .iter()
            .zip(&images[b])
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > 12,
            "only {changed} changed channels between {a} and {b}"
        );
    }
    let red = 4 * (32 * 64 + 40);
    assert!(
        images[1][red] > images[0][red] + 20,
        "refraction didn't move right"
    );
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn lightning_respects_world_occlusion_and_independent_foreground_depth() {
    use bfe_render::{effects as fx, view};
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, eye) = stages();
    world.options.soft_particles = true;
    let mut input = vec![0.; fx::DRAW_AT + fx::DRAW_STRIDE];
    let mut arm = vec![0.; view::IN_FIRST_DRAW + view::DRAW];
    let record = &mut arm[view::IN_FIRST_DRAW..];
    record[view::D_PROGRAM] = view::VIEW_BATCH;
    record[view::D_BATCH] = 7.;
    record[view::D_BATCH_COUNT] = 1.;
    record[view::D_BATCH_CAPACITY] = 16384.;
    let mut classic = vec![
        -3., -3., -6., 3., -3., -6., 0., 3., -6., 0., 0., 1., 0., 0.5, 1.,
    ];
    classic.extend_from_slice(&[1., 1., 1., 0.5].repeat(3));
    classic.extend([0, 1, 2].map(f32::from_bits));
    let beam = [
        -3., 0., -6., 3., 0., -6., 0., 0., 0., 0., 0., 0., 0.2, 0.5, 1., 1., 0.15, 0.45, 0.7, 0.,
        0.12, 0.5, 2.5, 0.03125, 0.102,
    ];
    let mut images = Vec::new();
    for mode in [0, 1, 2, 3, 0] {
        let ribbon = mode == 1;
        let program = if ribbon {
            fx::KIND_MESH
        } else {
            fx::KIND_BATCH
        };
        input[fx::IN_DRAWS] = f64::from(mode == 1 || mode == 2);
        arm[view::IN_DRAWS] = f64::from(mode == 3);
        input[fx::DRAW_AT..fx::DRAW_AT + 6].copy_from_slice(&[
            program as f64,
            7.,
            if ribbon { 3. } else { 1. },
            if ribbon { 3. } else { 0. },
            0.,
            16384.,
        ]);
        world.set_arcs(
            Some((7, &[(7, 0)])),
            &input,
            &arm,
            if ribbon { &classic } else { &beam },
        );
        let scene = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        let draws = pipe.draw(&device, &queue, scene, &eye, &target);
        assert_eq!(draws, 2 + usize::from(mode != 0) + usize::from(ribbon));
        images.push(read_pixels(&device, &queue, &target.color));
    }
    assert_eq!(images[0], images[4]);
    let left = 4 * (32 * 64 + 22);
    let right = 4 * (32 * 64 + 36);
    for (i, img) in images.iter().enumerate().take(4).skip(1) {
        assert!(
            img[right + 1] > images[0][right + 1] + 50,
            "no light in mode {i}"
        );
        assert_eq!(img[left + 2] > 0, i == 3, "world occlusion in mode {i}");
    }
}
