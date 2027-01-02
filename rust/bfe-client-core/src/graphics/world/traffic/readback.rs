//! Drive the integrated distant pass and inspect it before bloom. All
//! colours come from the battle material table, including the probe dome.
use super::{material, Frame, Pipeline, Pose, Source, View, World};
use crate::graphics::{
    actors::Actors,
    bloom::HDR_FACTS,
    map::{Blend, Image, Lighting, Map, Mesh, Vertex},
    materials,
    world::{Sample, Target, IDENTITY},
};
use bfe_render::cameras::layout::shader_frame as camera;
use wgpu::*;

const SIZE: u32 = 64;
const DOME: [u8; 4] = [16, 32, 64, 255];
const HULL: [u8; 4] = [160, 80, 40, 255];
const FRONT: [u8; 4] = [8, 208, 144, 255];
const INDICES: [u32; 6] = [0, 1, 2, 0, 2, 3];

fn view() -> View {
    let mut view = View {
        values: [0.; camera::LEN],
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
        -101. / 99.,
        -1.,
        0.,
        0.,
        -200. / 99.,
        0.,
    ]);
    view.values[16..32].copy_from_slice(&IDENTITY.map(f64::from));
    view.values[camera::SUN_DIRECTION + 2] = -1.;
    view.values[camera::SUN_COLOR..camera::SUN_COLOR + 3].fill(0.5);
    view.values[camera::AMBIENT..camera::AMBIENT + 3].copy_from_slice(&[0.25, 0., 0.5]);
    view
}

fn panel(texture: usize, sky: bool, far: bool, [a, b]: [f32; 2]) -> Mesh {
    Mesh {
        vertices: [(a, -2.), (b, -2.), (b, 2.), (a, 2.)]
            .map(|(x, y)| Vertex {
                position: [x * 2., y * 2., -2.],
                color: if sky { [1., 0., 0., 0.] } else { [1.; 4] },
                weights0: if sky { [255; 4] } else { [0; 4] },
                ..Default::default()
            })
            .to_vec(),
        indices: INDICES.to_vec(),
        texture: Some(texture),
        transforms: vec![IDENTITY],
        sky,
        far,
        double_sided: true,
        terrain: None,
        bump: None,
        finish: Default::default(),
        blend: Blend::Opaque,
        lighting: Lighting::Unlit,
    }
}

fn scene(meshes: Vec<Mesh>) -> World {
    let textures = [
        DOME,
        HULL,
        [80, 176, 48, 128],
        [96, 80, 32, 127],
        [96, 80, 32, 128],
        [192, 0, 0, 0],
        FRONT,
    ]
    .map(|rgba| Image::rgba(1, 1, rgba.to_vec()))
    .into();
    let vertices = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
        .map(|(x, y)| [x, y, 0f32, 0., 0., 1., 0.5, 0.5]);
    let mut traffic = Frame::default();
    for (i, (image, flags)) in [
        (1, 0), (1, 1), (2, 4), (3, 2), (4, 2), (5, 128),
        (3, 3), (4, 3), (2, 5), (5, 129),
    ]
        .into_iter()
        .enumerate()
    {
        traffic.sources.push(Some(Source {
            vertices: bytemuck::cast_slice(&vertices).to_vec(),
            indices: INDICES.to_vec(),
            key: material(Some(image), flags),
        }));
        traffic.parts.push((i, i));
    }
    World::new(Map {
        meshes,
        textures,
        traffic,
        ..Default::default()
    })
}

fn plane(distance: f32, scale: f32) -> Pose {
    let mut matrix = IDENTITY;
    for axis in [0, 5, 10] {
        matrix[axis] = 0.25 * distance * scale;
    }
    matrix[14] = -distance * scale;
    Pose {
        matrix,
        look: [1., 0., f32::from(scale < 1.), scale],
        motion: [0., 0., 0., 1.],
        eye_reach: [0., 0., 0., 100.],
    }
}

fn place(world: &mut World, ships: &[(usize, bool, Pose)]) {
    let frame = &mut world.traffic;
    frame.omit();
    frame
        .flights
        .ranges
        .resize(frame.parts.len(), Default::default());
    for &(class, fading, pose) in ships {
        let first = frame.flights.poses.len() as u32;
        frame.flights.poses.push(pose);
        frame.flights.ranges[class][usize::from(fading)] = first..first + 1;
    }
}

struct Gpu {
    device: Device,
    queue: Queue,
    pipeline: Pipeline,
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
        let pipeline = Pipeline::new(&device);
        let mut target = Target::new(&device, [SIZE; 2]);
        target.motion = materials::texture(
            &device,
            "traffic motion readback",
            [SIZE; 2],
            TextureFormat::Rg16Float,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        Self {
            device,
            queue,
            pipeline,
            target,
        }
    }

    fn draw(&self, world: &mut World, eye: &View, dx: f32) -> Vec<u8> {
        let gpu = world
            .prepare(
                &self.device,
                &self.queue,
                &self.pipeline,
                &mut Actors::default(),
            )
            .unwrap();
        let mut previous = *eye;
        previous.values[8] += 0.25;
        let sample = Sample {
            view: eye,
            previous: &previous,
            offset: [dx, 0., 0.],
            headset: true,
        };
        let (encoder, _) =
            self.pipeline
                .encode(&self.device, &self.queue, gpu, sample, &self.target);
        let chain = self.target.bloom.borrow();
        let color = chain
            .as_ref()
            .map_or(&self.target.color, |c| c.scene.texture());
        self.read(encoder, color)
    }

    fn read(&self, mut encoder: CommandEncoder, image: &Texture) -> Vec<u8> {
        let pitch = SIZE
            * if image.format() == TextureFormat::Rgba16Float {
                8
            } else {
                4
            };
        let copy = self.device.create_buffer(&BufferDescriptor {
            label: Some("traffic readback"),
            size: (pitch * SIZE).into(),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            image.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &copy,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(pitch),
                    ..Default::default()
                },
            },
            image.size(),
        );
        self.queue.submit([encoder.finish()]);
        copy.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let out = copy.slice(..).get_mapped_range().unwrap().to_vec();
        copy.unmap();
        out
    }

    fn motion(&self, x: usize, y: usize, expected: [u16; 2]) {
        let encoder = self.device.create_command_encoder(&Default::default());
        let data = self.read(encoder, self.target.motion.texture());
        let [a, b, c, d] = data.as_chunks::<4>().0[y * SIZE as usize + x];
        let velocity = [u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d])];
        for (got, want) in velocity.into_iter().zip(expected) {
            let got = if want == 0 { got & 0x7fff } else { got };
            assert!(
                got.abs_diff(want) <= 2,
                "motion at {x},{y} {velocity:x?} != {expected:x?}"
            );
        }
    }
}

fn rgb(data: &[u8], x: usize, y: usize, want: [u8; 3]) {
    let got = data.as_chunks::<4>().0[y * SIZE as usize + x];
    assert!(
        got.iter().zip(want).all(|(&a, b)| a.abs_diff(b) <= 1),
        "at {x},{y} {got:?} != {want:?}"
    );
}

fn materials_and_depth(gpu: &Gpu) {
    let mut world = scene(vec![panel(0, true, true, [-2., 2.])]);
    let eye = view();
    let hull = plane(4., 1.);
    for (part, expected) in [
        (0, [160, 80, 40]),
        (1, [120, 40, 40]),
        (2, [48, 104, 56]),
        (3, [16, 32, 64]),
        (4, [96, 80, 32]),
        (5, [208, 32, 64]),
        // Lit cutouts straddle the cutoff, glass blends and glow adds.
        (6, [16, 32, 64]),
        (7, [72, 40, 32]),
        (8, [38, 60, 56]),
        (9, [160, 32, 64]),
    ] {
        place(&mut world, &[(part, false, hull)]);
        rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, expected);
    }
    // Reversing the winding hides a hull. A window is visible from either side.
    let mut reversed = hull;
    reversed.matrix[0] *= -1.;
    for (part, expected) in [(0, [16, 32, 64]), (2, [48, 104, 56])] {
        place(&mut world, &[(part, false, reversed)]);
        rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, expected);
    }

    // An additive part behind a quarter-opaque hull is blocked only for
    // the Classic solid draw. A barely visible ship keeps the sky motion.
    let mut faint = hull;
    faint.look[0] = 0.25;
    faint.motion = [-1., 0., 0., 0.];
    let mut back = plane(8., 1.);
    back.motion[3] = 0.;
    for (fade, red) in [(false, 52), (true, 244)] {
        place(&mut world, &[(0, fade, faint), (5, true, back)]);
        rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, [red, 44, 58]);
        gpu.motion(32, 32, [0x3000, 0]);
    }
    world.traffic.omit();
    rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, [16, 32, 64]);
    world.anisotropy = 4;
    place(&mut world, &[(0, false, hull), (5, false, plane(3., 1.))]);
    world.set_post(true, 1., false, 1., &HDR_FACTS);
    let hdr = gpu.draw(&mut world, &eye, 0.);
    assert_eq!(hdr.len(), 64 * 64 * 8);
    let red = hdr.as_chunks::<8>().0[32 * 64 + 32];
    // 352/255 survives in the linear RGBA16F attachment.
    assert!(u16::from_le_bytes([red[0], red[1]]).abs_diff(0x3d86) <= 2);
}

fn stereo_and_haze(gpu: &Gpu) {
    let mut world = scene(vec![panel(0, true, true, [-2., 2.])]);
    let mut ship = plane(256., 0.25);
    ship.motion = [-16., 8., 0., 1.];
    ship.look[1] = 0.5;
    world.traffic.probe_view = Some(Box::new(view()));
    place(&mut world, &[(0, false, ship)]);
    // Exaggerate IPD so using the centre-eye compression without
    // correcting for the lens baseline would displace the edge by 3 px.
    for (sign, edge, y) in [(1., 19, 34), (-1., 29, 30)] {
        let mut eye = view();
        eye.values[8] = sign * 0.125;
        eye.values[9] = sign * 0.0625;
        eye.values[camera::EYE] = sign * 8.;
        eye.values[camera::VIEW + 12] = -sign * 8.;
        for shift in [0, 1] {
            let data = gpu.draw(&mut world, &eye, shift as f32 / 32.);
            let x = edge + shift;
            rgb(&data, x - 1, y, [16, 32, 64]);
            rgb(&data, x, y, [88, 56, 52]);
            rgb(&data, x + 15, y, [88, 56, 52]);
            rgb(&data, x + 16, y, [16, 32, 64]);
            gpu.motion(x, y, [0x3100, 0x2400]);
        }
    }
}

fn occlusion(gpu: &Gpu) {
    let mut world = scene(vec![
        panel(0, true, true, [-2., 2.]),
        panel(6, false, true, [-1., -0.125]),
        panel(6, false, false, [0.125, 1.]),
    ]);
    let eye = view();
    place(&mut world, &[(0, false, plane(256., 0.25))]);
    let data = gpu.draw(&mut world, &eye, 0.);
    rgb(&data, 26, 32, [8, 208, 144]);
    rgb(&data, 32, 32, [160, 80, 40]);
    rgb(&data, 38, 32, [8, 208, 144]);

    // Both hulls have identical draw matrices at 64 m. The real distance
    // must break the depth tie even when the farther ship is drawn last.
    let a = plane(256., 0.25);
    let b = plane(512., 0.125);
    assert_eq!(a.matrix, b.matrix);
    place(&mut world, &[(0, false, a), (1, false, b)]);
    rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, [160, 80, 40]);
    place(&mut world, &[(0, false, b), (1, false, a)]);
    rgb(&gpu.draw(&mut world, &eye, 0.), 32, 32, [120, 40, 40]);

    // With only a near mesh, traffic itself must open the distant bank.
    let mut bare = scene(vec![panel(6, false, false, [0.75, 1.])]);
    bare.far_projection = Some([eye.values[10] as f32, eye.values[14] as f32]);
    let mut close = eye;
    close.values[10] = -2.;
    close.values[14] = -3.;
    place(&mut bare, &[(0, false, plane(8., 1.))]);
    rgb(&gpu.draw(&mut bare, &close, 0.), 32, 32, [160, 80, 40]);
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn traffic_materials_depth_haze_and_stereo_motion() {
    let gpu = Gpu::new();
    let mut cold = scene(vec![panel(0, true, true, [-2., 2.])]);
    rgb(&gpu.draw(&mut cold, &view(), 0.), 32, 32, [16, 32, 64]);
    assert!(cold.resident.as_ref().unwrap().traffic.is_none());
    stereo_and_haze(&gpu);
    occlusion(&gpu);
    materials_and_depth(&gpu);
}
