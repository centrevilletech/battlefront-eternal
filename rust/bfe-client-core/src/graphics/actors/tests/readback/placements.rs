//! World placements and live hulls in the two independent projection bands.
use super::*;

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn distant_ship_parts_use_the_same_pose_once_and_drop_with_the_source() {
    let (device, queue) = gpu();
    let pipe = Pipeline::new(&device);
    let target = Target::new(&device, [SIZE; 2]);
    let (mut world, mut actors, mut record) = actor_scene();
    let bones = [IDENTITY.map(|v| v as f32); 2];
    let mut bank = input(&[]);
    bank[frame::AMBIENT..][..3].fill(1.);
    bank[frame::FADE..][..2].copy_from_slice(&[15., 30.]);
    bank[frame::PROJECTION + 10] = 0.02;
    let view = View {
        values: bank[..frame::LEN].try_into().unwrap(),
    };
    world.far_projection = Some([0.0005, 0.]);
    actors.ship_projection = Some([0.0005, 0.]);
    for (x, ship, asteroid) in [
        (-0.5, true, false),
        (0.5, true, false),
        // A late asteroid must reach the distant pass without also
        // admitting the ordinary near-only actor in front of its range.
        (0.5, false, true),
        (0.5, false, false),
    ] {
        record[draw::REC_WORLD + 12] = x;
        record[draw::REC_WORLD + 14] = -900.;
        actors.ship_parts = 0..usize::from(ship);
        actors.asteroid_parts = 1..1 + usize::from(asteroid);
        let distant = ship || asteroid;
        let count = 1 + usize::from(asteroid);
        let mut rows = input(&[record, record][..count]);
        rows[..frame::LEN].copy_from_slice(&view.values);
        actors.pose(&rows, bones.as_flattened(), 0..count);
        assert_eq!(actors.vertices.len(), usize::from(distant) * 3);
        if distant {
            assert!(actors.draws[0].far && !actors.draws[0].near);
        }
        let resident = world.prepare(&device, &queue, &pipe, &mut actors).unwrap();
        let draws = pipe.draw(&device, &queue, resident, &view, &target);
        // A ship adds one geometry draw and one full-screen backdrop.
        let far_draws = 2 * usize::from(distant);
        assert_eq!(draws, 1 + far_draws);
        let image = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + if x < 0. { 16 } else { 48 });
        // The near wall keeps winning the independent near depth contest.
        assert_eq!(&image[at..at + 4], &[0, 255, 0, 255]);
        // Clip the near plane out without moving the far camera.
        let mut open = view;
        open.values[frame::PROJECTION + 10] = 2.;
        assert_eq!(
            pipe.draw(&device, &queue, resident, &open, &target),
            far_draws
        );
        let exposed = read_pixels(&device, &queue, &target.color);
        if distant {
            assert_eq!(&exposed[at..at + 4], &[255, 0, 0, 255]);
        } else {
            assert!(exposed[at] < 16);
        }
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn instanced_prop_reuses_geometry_tracks_velocity_and_survives_the_far_switch() {
    let (device, queue) = gpu();
    let pipeline = Pipeline::new(&device);
    let mut target = Target::new(&device, [SIZE; 2]);
    let motion = materials::texture(
        &device,
        "placed motion",
        [SIZE; 2],
        TextureFormat::Rg16Float,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    );
    target.motion = motion.create_view(&Default::default());
    let mesh = Mesh {
        vertices: [[-0.2, -0.2, 0.], [0.2, -0.2, 0.], [0., 0.2, 0.]]
            .map(|position| Vertex {
                position,
                color: [1., 0., 0., 1.],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![IDENTITY.map(|v| v as f32)],
        texture: None,
        bump: None,
        finish: Default::default(),
        blend: Blend::Opaque,
        sky: false,
        double_sided: true,
        far: false,
        lighting: crate::graphics::map::Lighting::Unlit,
        terrain: None,
    };
    let mut world = World::new(Map {
        meshes: vec![mesh],
        ..Default::default()
    });
    let mut actors = Actors::default();
    let view = View {
        values: input(&[])[..frame::LEN].try_into().unwrap(),
    };
    world.far_projection = Some([0.0005, 0.]);
    for (x, z, gain, expected, velocity) in [
        (-0.5, 0., 1., 255u8, 0u16),
        (0.5, 0., 0.5, 128, 0x3800),
        (0.5, 0., 1., 255, 0),
        (5., 0., 1., 0, 0),
        (0.5, -900., 1., 255, 0),
    ] {
        let mut record = row(17);
        record[draw::REC_WORLD + 12] = x;
        record[draw::REC_WORLD + 14] = z;
        record[draw::REC_LOOK + 3] = gain;
        world.test_placement(record, Some([500., 560.]));
        let resident = world
            .prepare(&device, &queue, &pipeline, &mut actors)
            .unwrap();
        let count = pipeline.draw(&device, &queue, resident, &view, &target);
        assert_eq!(count, usize::from(x < 1.));
        let image = read_pixels(&device, &queue, &target.color);
        let at = 4 * (32 * 64 + if x < 0. { 16 } else { 48 });
        if x > 1. {
            assert!(image[at] < 16);
            continue;
        }
        assert!(
            image[at].abs_diff(expected) <= 1,
            "{x} {z} got {}",
            image[at]
        );
        if z == 0. {
            let pixels = read_pixels(&device, &queue, &motion);
            let horizontal = u16::from_le_bytes([pixels[at], pixels[at + 1]]);
            assert!((horizontal & 0x7fff).abs_diff(velocity) <= 1);
        }
    }
}
