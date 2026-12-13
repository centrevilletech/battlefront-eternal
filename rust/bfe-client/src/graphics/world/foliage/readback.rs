//! Offscreen readbacks through map upload, the real near pass, the two
//! scene formats, and the depth-only caster. No game install or GL context.
use super::{tests::camera, *};
use crate::graphics::{
    actors::Actors,
    map::{Image, Map, Mesh, Vertex},
    materials,
    world::{Sample, Target, IDENTITY},
};
use bfe_render::{
    cameras::layout::shader_frame as slot,
    post_chain::layout::facts,
    static_cards::{Cards, Definition},
};
use three::{CoordinateSystem, Matrix4};

const EDGE: u32 = 64;
const CLEAR: [u8; 4] = [10, 15, 23, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

struct Gpu {
    device: Device,
    queue: Queue,
    pipes: Pipeline,
    target: Target,
}

impl Gpu {
    fn new() -> Self {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                Backends::METAL
            } else {
                Backends::VULKAN
            },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
        let pipes = Pipeline::new(&device);
        let mut target = Target::new(&device, [EDGE; 2]);
        target.motion = materials::texture(
            &device,
            "foliage test motion",
            [EDGE; 2],
            TextureFormat::Rg16Float,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        Self {
            device,
            queue,
            pipes,
            target,
        }
    }

    fn read(&self, texture: &Texture) -> Vec<u8> {
        let pitch = EDGE
            * if texture.format() == bloom::WIDE {
                8
            } else {
                4
            };
        let data = self.device.create_buffer(&BufferDescriptor {
            label: Some("foliage readback"),
            size: BufferAddress::from(pitch * EDGE),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut src = texture.as_image_copy();
        if texture.format() == DEPTH {
            src.aspect = TextureAspect::DepthOnly;
        }
        encoder.copy_texture_to_buffer(
            src,
            TexelCopyBufferInfo {
                buffer: &data,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(pitch),
                    ..Default::default()
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        data.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let bytes = data.slice(..).get_mapped_range().unwrap().to_vec();
        data.unmap();
        bytes
    }

    fn draw(&self, world: &mut World, sample: Sample<'_>, expected: usize) -> Vec<u8> {
        let resident = world
            .prepare(
                &self.device,
                &self.queue,
                &self.pipes,
                &mut Actors::default(),
            )
            .unwrap();
        let (encoder, draws) =
            self.pipes
                .encode(&self.device, &self.queue, resident, sample, &self.target);
        assert_eq!(draws, expected);
        self.queue.submit([encoder.finish()]);
        let cache = self.target.bloom.borrow();
        self.read(
            cache
                .as_ref()
                .map_or(&self.target.color, |c| c.scene.texture()),
        )
    }

    fn mono(&self, world: &mut World, view: &View, expected: usize) -> Vec<u8> {
        world.set_foliage(view, None, None);
        self.draw(world, still(view), expected)
    }

    // A deterministic, front-facing light makes the caster coverage directly
    // comparable to the camera. The live cascade textures lack COPY_SRC.
    fn shadow(&self, world: &World) -> Vec<u8> {
        let mut projection = Matrix4::default();
        projection.make_orthographic(-4., 4., 4., -4., 0., 256., CoordinateSystem::WebGPU);
        let mut data = [0f32; 36];
        data[..16].copy_from_slice(&projection.elements.map(|v| v as f32));
        let uniform = buffer(
            &self.device,
            "foliage test sun",
            bytemuck::cast_slice(&data),
            BufferUsages::UNIFORM,
        );
        let light = self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("foliage test sun"),
            layout: &self.pipes.caster.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let depth = materials::texture(
            &self.device,
            "foliage test shadow",
            [EDGE; 2],
            DEPTH,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("foliage test caster"),
                color_attachments: &[],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &depth.create_view(&Default::default()),
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &light, &[]);
            world
                .resident
                .as_ref()
                .unwrap()
                .foliage
                .cast(&mut pass, &self.pipes.foliage);
        }
        self.queue.submit([encoder.finish()]);
        self.read(&depth)
    }
}

fn still(view: &View) -> Sample<'_> {
    Sample {
        view,
        previous: view,
        offset: [0.; 3],
        headset: false,
    }
}

fn pixel(data: &[u8], x: usize, y: usize) -> [u8; 4] {
    data.as_chunks::<4>().0[y * EDGE as usize + x]
}

fn image(alpha: u8) -> Image {
    Image::rgba(1, 1, vec![255, 255, 255, alpha])
}

fn batch(grass: bool, texture: usize, size: f64, alpha: f64) -> Batch {
    let def = Definition {
        alpha: Some(alpha),
        num_parts: Some(1),
        wiggle_speed: Some(1.),
        wiggle_amount: Some(0.25),
        ..Default::default()
    };
    let card = [0., 0., 0., 1., size, size, 0., 1., 0.];
    Batch {
        cards: Cards::new(grass, &card, &def).unwrap(),
        texture,
        grass,
        rows: vec![],
        bounds: vec![],
    }
}

fn plant(class: &mut Batch, x: f32, y: f32, [r, g, b]: [f32; 3], reach: f32) {
    // The leaf shader places the centre 0.1 m toward the viewer.
    let z = if class.grass { -10. } else { -10.1 };
    class
        .rows
        .push([x, y, z, r, g, b, 1., 0., 0., 0., 1., 0., 0., 0., 1., reach]);
    class
        .bounds
        .push([x, y, z, x, y, z, 3., f32::INFINITY, reach].map(f64::from));
}

fn coverage(gpu: &Gpu) {
    let mut map = Map {
        textures: vec![image(102), image(204), image(255)],
        ..Default::default()
    };
    for (row, alpha) in [0.3, 0.5, 1.].into_iter().enumerate() {
        for col in 0..3 {
            let mut class = batch(false, col, 1.5, alpha);
            plant(
                &mut class,
                col as f32 * 2. - 2.,
                3. - row as f32 * 2.,
                [1.; 3],
                0.,
            );
            if (row, col) == (1, 1) {
                // Same image, draw and card. Patch tint is independent.
                plant(&mut class, -1., -3., [1.5, 0., 0.], 0.);
                plant(&mut class, 1., -3., [0., 1., 0.], 0.);
            }
            map.plants.classes.push(class);
        }
    }
    let mut boundary = batch(false, 2, 1.5, 0.25);
    plant(&mut boundary, -3., -3., [1.; 3], 0.);
    map.plants.classes.push(boundary);
    let mut world = World::new(map);
    let mut view = camera(0., 0.);
    view.values[slot::SUN_DIRECTION + 2] = -1.;
    view.values[slot::SHADOW_STRENGTH] = 1.;
    world.set_sun(&view, 1, 64, None, None);
    let rgba = gpu.mono(&mut world, &view, 10);
    assert_eq!(world.foliage.counts(), [0, 12, 0]);
    let depth = gpu.read(gpu.target.depth.texture());
    let shadow = gpu.shadow(&world);
    let visible = [[false, false, true], [false, true, true], [true; 3]];
    for (row, samples) in visible.into_iter().enumerate() {
        for (col, survives) in samples.into_iter().enumerate() {
            let (x, y) = (16 + col * 16, 8 + row * 16);
            assert_eq!(pixel(&rgba, x, y), if survives { [255; 4] } else { CLEAR });
            for buffer in [&depth, &shadow] {
                let z = f32::from_le_bytes(pixel(buffer, x, y));
                let expected = if survives { 10. / 256. } else { 1. };
                assert!((z - expected).abs() < 1e-5, "depth at ({x},{y}) was {z}");
            }
        }
    }
    assert_eq!(pixel(&rgba, 8, 56), CLEAR);
    assert_eq!(f32::from_le_bytes(pixel(&shadow, 8, 56)), 1.);
    assert_eq!(pixel(&rgba, 24, 56), RED);
    assert_eq!(pixel(&rgba, 40, 56), GREEN);
    world.foliage.omit();
    let omitted = gpu.draw(&mut world, still(&view), 0);
    assert_eq!(pixel(&omitted, 24, 56), CLEAR);
    world.anisotropy = 4;
    assert_eq!(gpu.mono(&mut world, &view, 10), rgba);
    world.set_post(true, 1., false, 1., &[0.; facts::LEN]);
    let wide = gpu.mono(&mut world, &view, 10);
    let bright = wide.as_chunks::<8>().0[56 * EDGE as usize + 24];
    // Binary16 1.5 survives the map's HDR pass before bloom.
    assert_eq!(u16::from_le_bytes([bright[0], bright[1]]), 0x3e00);
}

fn transforms_and_atlas(gpu: &Gpu) {
    let yellow = [255, 255, 0, 255];
    let colors = [RED, GREEN, [0, 0, 255, 255], yellow];
    let atlas = Image::rgba(
        8,
        8,
        (0..64)
            .flat_map(|i| colors[i / 32 * 2 + i % 8 / 4])
            .collect(),
    );

    // This patch turns by 90 degrees around Z. HeightScale halves both
    // the local Y offset and height. Turn -1 on the second card adds a
    // depth slope of .3 per metre along its displaced width.
    let a = [0., 0., 0., 1., 2., 2., 0., 1., 1.];
    let b = [0., -8., 0., 1., 2., 2., 0., 1., 2.];
    let mut rotated = batch(false, 0, 2., 0.5);
    rotated.cards = Cards::new(
        false,
        [a, b].as_flattened(),
        &Definition {
            num_parts: Some(4),
            height_scale: Some(0.5),
            ..Default::default()
        },
    )
    .unwrap();
    plant(&mut rotated, -2., 0., [1.; 3], 40.);
    rotated.rows[0][6..12].copy_from_slice(&[0., 1., 0., -1., 0., 0.]);

    // A single-image class mirrors odd parts across the entire image.
    let mut mirrored = batch(false, 0, 2., 0.5);
    mirrored.cards = Cards::new(
        false,
        &a,
        &Definition {
            num_parts: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    plant(&mut mirrored, 0., -2., [1.; 3], 40.);
    let mut world = World::new(Map {
        textures: vec![atlas],
        plants: Plants {
            classes: vec![rotated, mirrored],
            canopy: None,
        },
        ..Default::default()
    });
    let rgba = gpu.mono(&mut world, &camera(0., 0.), 2);
    let depth = gpu.read(gpu.target.depth.texture());
    for (y, height) in [(27, 0.5625), (36, -0.5625)] {
        assert_eq!(pixel(&rgba, 16, y), yellow);
        assert_eq!(pixel(&rgba, 48, y), RED);
        let z = f32::from_le_bytes(pixel(&depth, 48, y)) * 256.;
        assert!((z - (10. + 0.3 * height)).abs() < 0.001, "card depth {z}");
    }
    assert_eq!(pixel(&rgba, 22, 32), CLEAR);
    assert_eq!(pixel(&rgba, 54, 32), CLEAR);
    assert_eq!(pixel(&rgba, 28, 44), GREEN);
    assert_eq!(pixel(&rgba, 36, 44), RED);
    assert_eq!(pixel(&rgba, 28, 52), yellow);
}

fn motion_and_reach(gpu: &Gpu) {
    let mut grass = batch(true, 0, 2., 0.5);
    let mut leaf = batch(false, 0, 2., 0.5);
    plant(&mut grass, -1.75, -1., [1., 0., 0.], 40.);
    plant(&mut leaf, 1.75, 0., [0., 1., 0.], 0.);
    let mut world = World::new(Map {
        textures: vec![image(255)],
        plants: Plants {
            classes: vec![grass, leaf],
            canopy: None,
        },
        ..Default::default()
    });
    let start = camera(0., 0.);
    let old = gpu.mono(&mut world, &start, 2);
    assert_eq!(pixel(&old, 9, 25), RED);
    assert_eq!(pixel(&old, 39, 25), GREEN);
    let wind = camera(0., std::f64::consts::FRAC_PI_2);
    world.set_foliage(&wind, None, None);
    let new = gpu.draw(
        &mut world,
        Sample {
            previous: &start,
            ..still(&wind)
        },
        2,
    );
    assert_eq!(pixel(&new, 9, 25), CLEAR);
    assert_eq!(pixel(&new, 27, 25), RED);
    assert_eq!(pixel(&new, 39, 25), CLEAR);
    assert_eq!(pixel(&new, 55, 25), GREEN);
    let velocity = gpu.read(gpu.target.motion.texture());
    let horizontal = |image: &[u8], x, y| {
        let [a, b, c, d] = pixel(image, x, y);
        assert!(u16::from_le_bytes([c, d]) & 0x7fff < 0x0400);
        u16::from_le_bytes([a, b])
    };
    // At y=25.5 the top's sway contributes 14.5/16 of a 4 px shift.
    // At the foot it contributes 0.5/16. The two values are exact binary16.
    assert!(horizontal(&velocity, 46, 25).abs_diff(0x2b40) <= 2);
    assert!(horizontal(&velocity, 46, 39).abs_diff(0x1800) <= 2);
    assert!(horizontal(&velocity, 18, 25).abs_diff(0x251b) <= 3);
    gpu.draw(
        &mut world,
        Sample {
            offset: [0.015625, -0.015625, 0.],
            ..still(&wind)
        },
        2,
    );
    let motion = gpu.read(gpu.target.motion.texture());
    assert!(horizontal(&motion, 46, 25) & 0x7fff < 0x0400);

    // Grass is three quarters tall at 30 m. Leaf opacity is 0.3125.
    let mid = gpu.mono(&mut world, &camera(20., 0.), 2);
    assert_eq!(pixel(&mid, 18, 25), CLEAR);
    assert_eq!(pixel(&mid, 18, 30), RED);
    assert_eq!(pixel(&mid, 46, 32), GREEN);
    let mut short = camera(20., 0.);
    short.values[slot::FADE + 1] = 35.;
    let faded = gpu.mono(&mut world, &short, 2);
    assert_eq!(pixel(&faded, 18, 30), RED);
    assert_eq!(pixel(&faded, 46, 32), CLEAR);
    let beyond = gpu.mono(&mut world, &camera(30.1, 0.), 1);
    assert_eq!(world.foliage.counts(), [0, 1, 0]);
    assert_eq!(pixel(&beyond, 46, 32), CLEAR);
    let empty = gpu.mono(&mut world, &camera(50.1, 0.), 0);
    assert_eq!(pixel(&empty, 18, 30), CLEAR);

    let mut fog = start;
    fog.values[slot::FOG_RANGE + 1] = 20.;
    fog.values[slot::FOG_COLOR + 2] = 1.;
    let fogged = gpu.mono(&mut world, &fog, 2);
    let [red, green, blue, _] = pixel(&fogged, 46, 32);
    assert_eq!(red, 0);
    assert!(green.abs_diff(128) <= 1 && blue.abs_diff(128) <= 1);

    let mut eyes = [start; 2];
    eyes[0].values[12] = -0.25;
    eyes[1].values[12] = 0.25;
    world.set_foliage(&start, Some(&eyes), None);
    for (eye, here, other) in [(&eyes[0], 38, 54), (&eyes[1], 54, 38)] {
        let stereo = gpu.draw(
            &mut world,
            Sample {
                headset: true,
                ..still(eye)
            },
            2,
        );
        assert_eq!(pixel(&stereo, here, 32), GREEN);
        assert_eq!(pixel(&stereo, other, 32), CLEAR);
    }
}

fn patch_distance(gpu: &Gpu) {
    let mut grass = batch(true, 0, 2., 0.5);
    grass.cards = Cards::new(
        true,
        &[0., -0.5, 0., 1., 2., 2., 0., 1., 0.],
        &Definition {
            num_parts: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    plant(&mut grass, -1.75, -1., [1., 0., 0.], 20.);
    plant(&mut grass, 1.75, -1., [0., 1., 0.], 40.);
    let mut world = World::new(Map {
        textures: vec![image(255)],
        plants: Plants {
            classes: vec![grass],
            canopy: None,
        },
        ..Default::default()
    });
    let before = camera(9.5, 0.);
    let both = gpu.mono(&mut world, &before, 1);
    assert_eq!(world.foliage.counts(), [2, 0, 0]);
    // The red patch has under one pixel left. The compensating rise
    // on the sunk bottom edge keeps the green patch above y = -1.
    assert_eq!(pixel(&both, 18, 39), RED);
    assert_eq!(pixel(&both, 18, 38), CLEAR);
    assert_eq!(pixel(&both, 46, 29), GREEN);
    assert_eq!(pixel(&both, 46, 41), CLEAR);
    let one = gpu.mono(&mut world, &camera(10.1, 0.), 1);
    assert_eq!(world.foliage.counts(), [1, 0, 0]);
    assert_eq!(pixel(&one, 18, 39), CLEAR);
    assert_eq!(pixel(&one, 46, 29), GREEN);
    assert_eq!(gpu.mono(&mut world, &before, 1), both);
}

fn replacement(gpu: &Gpu) {
    let billboard = Mesh {
        vertices: [(-3., -3.), (3., -3.), (-3., 3.), (3., 3.)]
            .map(|(x, y)| Vertex {
                position: [x, y, -20.],
                color: [1., 0., 0., 1.],
                weights0: [0, 0, 0x54, 0x43],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2, 2, 1, 3],
        transforms: vec![IDENTITY],
        texture: None,
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: Blend::Cutout,
        sky: false,
        double_sided: true,
        far: false,
        lighting: Lighting::Unlit,
    };
    let mut world = World::new(Map {
        meshes: vec![billboard],
        textures: vec![image(255)],
        plants: Plants {
            classes: vec![],
            canopy: Some(0),
        },
        ..Default::default()
    });
    let near = camera(0., 0.);
    let original = gpu.mono(&mut world, &near, 1);
    assert_eq!(pixel(&original, 32, 32), RED);
    assert_eq!(pixel(&original, 47, 32), RED);

    // One visible leaf and the remaining slots degenerate. A pixel within
    // the old billboard but outside that leaf must be empty at close range.
    let center = [0., 0., -20.].repeat(LEAVES);
    let mut size = vec![0.; 2 * LEAVES];
    size[..2].fill(2.);
    let shade = [0., 1., 0.].repeat(LEAVES);
    world.foliage.crowns = Some(Box::new(Crowns::new([[0., 0., -20., 5.]].into_iter())));
    let publish = |world: &mut World, z| {
        let view = camera(z, 0.);
        world.set_foliage(&view, None, None);
        world
            .foliage
            .crowns
            .as_mut()
            .unwrap()
            .publish(&view, None, [0., 0., z], |_| (&center, &size, &shade));
        gpu.draw(world, still(&view), if z > 205. { 1 } else { 2 })
    };
    let close = publish(&mut world, 0.);
    assert_eq!(pixel(&close, 32, 32), GREEN);
    assert_eq!(pixel(&close, 47, 32), CLEAR);
    // Recreating the shared receiver must restore even a stationary mask.
    let mut sun = near;
    sun.values[slot::SUN_DIRECTION + 2] = -1.;
    sun.values[slot::SHADOW_STRENGTH] = 1.;
    for count in [1, 0] {
        world.set_sun(&sun, count, 64, None, None);
        assert_eq!(publish(&mut world, 0.), close);
    }
    let transition = publish(&mut world, 160.);
    let mut colors = [0; 2];
    for y in 28..36 {
        for x in 28..36 {
            let value = pixel(&transition, x, y);
            colors[0] += usize::from(value == RED);
            colors[1] += usize::from(value == GREEN);
        }
    }
    assert!(
        colors[0] > 8 && colors[1] > 8 && colors.iter().sum::<usize>() >= 62,
        "{colors:?}"
    );
    assert_eq!(publish(&mut world, 206.), original);
    assert_eq!(publish(&mut world, 0.), close);
    assert_eq!(gpu.mono(&mut world, &near, 1), original);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn foliage_color_motion_depth_casters_stereo_and_tree_replacement() {
    let gpu = Gpu::new();
    coverage(&gpu);
    transforms_and_atlas(&gpu);
    motion_and_reach(&gpu);
    patch_distance(&gpu);
    replacement(&gpu);
}
