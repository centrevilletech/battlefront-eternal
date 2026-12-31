//! Windowless tests through the actual World upload, mirror, pass split and
//! post chain. No content pack, simulation or display server is required.
use super::*;
use crate::graphics::{
    actors::Actors,
    bloom::HDR_FACTS,
    map::{Blend, Image, Lighting, Map, Mesh, Vertex},
    world::{Pipeline, Sample, World, IDENTITY},
};

const EDGE: u32 = 64;
const CLEAR: [u8; 3] = [10, 15, 23];

fn scene(textured: bool, meshes: Vec<Mesh>) -> World {
    let mut water = Water {
        surface: bfe_content_native::water::surface(&map(), 1, 1).unwrap(),
        main: textured.then_some(0),
        frames: Default::default(),
        look: bytemuck::Zeroable::zeroed(),
    };
    water.look.tint = [0.5, 0.75, 0.8, 1.];
    water.look.tile_velocity = [1., 1., 0., 0.];
    water.look.mask_tile_velocity = water.look.tile_velocity;
    water.look.reflection = [0.2, 0.9, 1., 0.];
    water.look.available[3] = f32::from(textured);
    let textures = [
        [200, 100, 50, 255],
        [0, 0, 255, 255],
        [0, 255, 0, 255],
        [255, 0, 0, 255],
        [255, 255, 255, 128],
    ]
    .map(|rgba| Image::rgba(1, 1, rgba.to_vec()));
    let mut world = World::new(Map {
        water: Some(water),
        meshes,
        textures: textures.into(),
        ..Default::default()
    });
    world.water_frame.published = Some(Box::new(publication()));
    world.far_projection = Some([-302. / 298., -1200. / 298.]);
    world
}

fn panel(id: usize, depth: f32, right: f32) -> Mesh {
    // Sky follows the eye. All other panels are centred at x = 2, z = 2 - depth.
    let sky = id == 1;
    let base = if sky { 0. } else { 2. };
    Mesh {
        vertices: [(-2., -2.), (right, -2.), (right, 2.), (-2., 2.)]
            .map(|(x, y)| Vertex {
                position: [base + depth * x, depth * y, base - depth],
                color: if sky { [1., 0., 0., 0.] } else { [1.; 4] },
                uv: [0.5; 2],
                weights0: [255; 4],
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
        transforms: vec![IDENTITY],
        texture: Some(id),
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: if id == 4 { Blend::Alpha } else { Blend::Opaque },
        sky,
        double_sided: true,
        far: id == 2,
        lighting: Lighting::Effect,
    }
}

struct Gpu {
    device: Device,
    queue: Queue,
    pipes: Pipeline,
    target: Target,
}

impl Gpu {
    fn new() -> Self {
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN | Backends::METAL,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
        let pipes = Pipeline::new(&device);
        let mut target = Target::new(&device, [EDGE; 2]);
        target.motion = materials::texture(
            &device,
            "water motion test",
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

    fn prepare<'a>(
        &self,
        world: &'a mut World,
        view: &View,
        quality: Quality,
    ) -> &'a crate::graphics::world::Resident {
        let water = world.water_frame.published.as_mut().unwrap();
        water.mode.quality = quality;
        water.prepare(view, &[]);
        water.phase.update::<V8, _>(&mut Rock::default());
        world.water_frame.set_views(view, None, [[EDGE; 2]; 2]);
        world
            .prepare(
                &self.device,
                &self.queue,
                &self.pipes,
                &mut Actors::default(),
            )
            .unwrap()
    }

    fn draw(&self, world: &mut World, view: &View, quality: Quality, headset: bool) -> usize {
        let resident = self.prepare(world, view, quality);
        let mut previous = *view;
        previous.values[8] += 0.25;
        let sample = Sample {
            view,
            previous: &previous,
            offset: [0.5 / EDGE as f32, 0., -0.3],
            headset,
        };
        let (encoder, draws) =
            self.pipes
                .encode(&self.device, &self.queue, resident, sample, &self.target);
        self.queue.submit([encoder.finish()]);
        draws
    }

    fn read(&self, image: &Texture, origin: Origin3d, extent: Extent3d, bytes: &mut [u8]) {
        let copy = self.device.create_buffer(&BufferDescriptor {
            label: Some("water readback"),
            size: bytes.len() as wgpu::BufferAddress,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let layout = TexelCopyBufferLayout {
            bytes_per_row: (extent.height > 1).then_some(bytes.len() as u32 / extent.height),
            ..Default::default()
        };
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                origin,
                ..image.as_image_copy()
            },
            TexelCopyBufferInfo {
                buffer: &copy,
                layout,
            },
            extent,
        );
        self.queue.submit([encoder.finish()]);
        copy.slice(..)
            .map_async(MapMode::Read, |status| status.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        bytes.copy_from_slice(&copy.slice(..).get_mapped_range().unwrap());
        copy.unmap();
    }

    fn pixel(&self, image: &Texture, x: u32, y: u32) -> [u8; 8] {
        let mut bytes = [0; 8];
        self.read(
            image,
            Origin3d { x, y, z: 0 },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            &mut bytes,
        );
        bytes
    }

    fn check(&self, image: &Texture, x: u32, y: u32, rgb: [u8; 3]) {
        let sample = self.pixel(image, x, y);
        for (i, expected) in rgb.into_iter().enumerate() {
            let value = if image.format() == bloom::WIDE {
                let word = u16::from_le_bytes([sample[2 * i], sample[2 * i + 1]]);
                let exponent = (word >> 10) & 31;
                assert!(exponent < 31 && word & 0x8000 == 0);
                let mantissa = f32::from(exponent != 0) + f32::from(word & 1023) / 1024.;
                (255. * mantissa * 2f32.powi(i32::from(exponent.max(1)) - 15)).round() as u8
            } else {
                sample[i]
            };
            assert!(
                value.abs_diff(expected) <= 2,
                "({x}, {y}), channel {i} = {value}, expected {expected}"
            );
        }
    }
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn a_sky_layer_is_multiplied_by_the_color_its_vertices_carry() {
    let gpu = Gpu::new();
    let mut dome = panel(1, 4., 2.);
    for v in &mut dome.vertices {
        v.weights0 = [255, 255, 128, 255];
    }
    let mut clouds = panel(1, 4., 2.);
    clouds.texture = Some(4);
    clouds.blend = Blend::Alpha;
    for v in &mut clouds.vertices {
        v.weights0 = [128, 0, 0, 128];
    }
    let mut world = scene(false, vec![dome, clouds, panel(2, 96., 2.), panel(3, 8., 2.)]);
    let resident = gpu.prepare(&mut world, &camera_at([2., 2., 2.]), Quality::Low);
    let mirrors = resident.water.as_ref().unwrap().mirrors.borrow();
    let image = mirrors[0].sample(&camera_at([2., 2., 2.])).unwrap();
    // Half red over half blue. Half texture alpha times half vertex alpha covers a quarter.
    gpu.check(image.view.texture(), 256, 96, [32, 0, 96]);
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn planar_mirror_clips_below_water_and_ultra_adds_opaque_and_translucent_near_objects() {
    let gpu = Gpu::new();
    let mut world = scene(
        false,
        vec![
            panel(1, 4., 2.),
            panel(2, 96., 2.),
            panel(3, 8., 2.),
            panel(4, 6., 0.),
        ],
    );
    let view = camera_at([2., 2., 2.]);
    for (quality, refresh, size) in [
        (Quality::Low, true, [512, 256]),
        (Quality::High, true, [32, 32]),
        (Quality::High, true, [32, 32]),
        (Quality::High, false, [32, 32]),
        (Quality::Ultra, true, [64, 64]),
        (Quality::Ultra, true, [64, 64]),
    ] {
        let resident = gpu.prepare(&mut world, &view, quality);
        let mirrors = resident.water.as_ref().unwrap().mirrors.borrow();
        let image = mirrors[0].sample(&view).unwrap();
        let tex = image.view.texture();
        assert_eq!([tex.width(), tex.height()], size);
        assert_eq!(image.draws > 0, refresh);
        gpu.check(tex, size[0] / 2, size[1] * 3 / 8, [0, 0, 255]);
        let ultra = quality == Quality::Ultra;
        gpu.check(
            tex,
            size[0] * 3 / 8,
            size[1] * 3 / 4,
            if ultra { [255, 0, 0] } else { [0, 255, 0] },
        );
        gpu.check(
            tex,
            size[0] * 5 / 8,
            size[1] * 3 / 4,
            if ultra { [255, 128, 128] } else { [0, 255, 0] },
        );
    }
    let below = camera_at([2., -2., -1.]);
    let resident = gpu.prepare(&mut world, &below, Quality::Ultra);
    let mirrors = resident.water.as_ref().unwrap().mirrors.borrow();
    assert!(mirrors[0].sample(&below).is_none());
    assert!(mirrors[0].sample(&view).is_none());
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn textured_low_reaches_the_distant_bank_with_motion_and_without_scene_copies() {
    let gpu = Gpu::new();
    let mut world = scene(true, Vec::new());
    for wide in [false, true] {
        world.set_post(wide, 1., false, 1., &HDR_FACTS);
        for (eye, row) in [([2., 2., 2.], 48), ([2., 24.96875, 90.], 40)] {
            let view = camera_at(eye);
            gpu.draw(&mut world, &view, Quality::Low, true);
            let bloom = gpu.target.bloom.borrow();
            let image = bloom
                .as_ref()
                .map_or(&gpu.target.color, |chain| chain.scene.texture());
            assert_eq!(image.format() == bloom::WIDE, wide);
            gpu.check(image, 32, row, [100, 75, 40]);
            let m = gpu.pixel(gpu.target.motion.texture(), 32, row);
            assert!(u16::from_le_bytes([m[0], m[1]]).abs_diff(0x3000) <= 1);
            assert_eq!(u16::from_le_bytes([m[2], m[3]]) & 0x7fff, 0);
            let cache = gpu.target.water.borrow();
            let eye = cache.as_ref().unwrap();
            assert!(!eye.plan.copy_depth && !eye.reflected);
        }
        let past = camera_at([2., 40., 150.]);
        gpu.draw(&mut world, &past, Quality::Low, true);
        let bloom = gpu.target.bloom.borrow();
        let image = bloom
            .as_ref()
            .map_or(&gpu.target.color, |chain| chain.scene.texture());
        gpu.check(image, 32, 40, CLEAR);
    }
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn extending_only_the_scenery_lens_changes_distant_water_occlusion() {
    let gpu = Gpu::new();
    let view = camera_at([2., 24.96875, 90.]);
    // At row 40 the ray meets the water at z = -4 (94 m). The panel
    // helper starts from z = 2, so a 17 m offset places it at 105 m.
    let mut world = scene(true, vec![panel(2, 17., 2.)]);
    for (far, rgb) in [(300., [100, 75, 40]), (1200., [0, 255, 0])] {
        world.far_projection = Some([-(far + 2.) / (far - 2.), -4. * far / (far - 2.)]);
        gpu.draw(&mut world, &view, Quality::Low, true);
        gpu.check(&gpu.target.color, 32, 40, rgb);
    }
}

fn down_at([x, y, z]: [f64; 3]) -> View {
    let mut view = camera_at([x, y, z]);
    let v = &mut view.values[camera::VIEW..][..16];
    v[5] = 0.;
    v[6] = 1.;
    v[9] = -1.;
    v[10] = 0.;
    v[13] = z;
    v[14] = -y;
    view
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn underwater_screen_follows_occupancy_and_keeps_desktop_reconstruction_pristine() {
    let gpu = Gpu::new();
    let mut world = scene(false, Vec::new());
    // Face the bottom, with all flat geometry behind the camera. Only the
    // screen pass can turn this otherwise clear view into underwater color.
    let wet = down_at([2., -2., -2.]);
    let dry = down_at([-2., -2., -2.]);
    let tint = [19, 37, 70];
    let deep = [38, 102, 106];
    for quality in [Quality::Low, Quality::High, Quality::Ultra] {
        for ocean in [false, true] {
            world.water_frame.published.as_mut().unwrap().mode.ocean = ocean;
            for (view, immersed) in [(&dry, false), (&wet, true)] {
                gpu.draw(&mut world, view, quality, true);
                let expected = if !immersed {
                    CLEAR
                } else if quality == Quality::Low {
                    tint
                } else if ocean {
                    CLEAR
                } else {
                    deep
                };
                gpu.check(&gpu.target.color, 32, 32, expected);
            }
        }
    }
    let mut draws = gpu.draw(&mut world, &wet, Quality::Low, false);
    let before = draws;
    let result = gpu.pipes.tint_desktop(
        &gpu.device,
        &gpu.queue,
        &gpu.target,
        gpu.target.view.clone(),
        &mut draws,
    );
    assert_eq!(draws, before + 1);
    gpu.check(result.texture(), 32, 32, tint);
    gpu.check(&gpu.target.color, 32, 32, CLEAR);
    // The flag belongs to a single prepared eye.
    let second = gpu.pipes.tint_desktop(
        &gpu.device,
        &gpu.queue,
        &gpu.target,
        gpu.target.view.clone(),
        &mut draws,
    );
    assert_eq!(second.texture(), &gpu.target.color);
    assert_eq!(draws, before + 1);

    world.water_frame.published.as_mut().unwrap().mode.ocean = false;
    world.set_post(true, 1., false, 1., &HDR_FACTS);
    gpu.draw(&mut world, &wet, Quality::Ultra, true);
    let bloom = gpu.target.bloom.borrow();
    let wide = bloom.as_ref().unwrap().scene.texture();
    assert_eq!(wide.format(), bloom::WIDE);
    gpu.check(wide, 32, 32, deep);
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn ultra_samples_the_reflected_panel_in_the_surface_and_keeps_the_eyes_separate() {
    let gpu = Gpu::new();
    let view = camera_at([2., 2., 2.]);
    let mut empty = scene(false, Vec::new());
    let mut wall = panel(3, 8., 2.);
    // The selected pixel's direct ray passes under this wall. Its reflection
    // intersects the red panel. No opaque refraction can supply that red.
    for vertex in &mut wall.vertices {
        vertex.position[1] = vertex.position[1].max(0.);
    }
    let mut world = scene(false, vec![wall]);
    let red = |world: &mut World, wide| {
        world.set_post(wide, 1., false, 1., &HDR_FACTS);
        gpu.draw(world, &view, Quality::Ultra, true);
        let bloom = gpu.target.bloom.borrow();
        let image = bloom
            .as_ref()
            .map_or(&gpu.target.color, |chain| chain.scene.texture());
        let p = gpu.pixel(image, 32, 48);
        if wide {
            u16::from_le_bytes([p[0], p[1]])
        } else {
            p[0] as u16
        }
    };
    for wide in [false, true] {
        let before = red(&mut empty, wide);
        let after = red(&mut world, wide);
        // Both channels are positive, so the packed half values are ordered.
        assert!(
            after > before + 10,
            "red channel before {before}, after {after}"
        );
    }

    let mut pair = [camera_at([1.97, 2., 2.]), camera_at([2.03, 2., 2.])];
    pair[0].values[8] = -0.08;
    pair[1].values[8] = 0.11;
    let sizes = [[64, 64], [80, 72]];
    world.water_frame.set_views(&view, Some(&pair), sizes);
    let resident = world
        .prepare(&gpu.device, &gpu.queue, &gpu.pipes, &mut Actors::default())
        .unwrap();
    let mirrors = resident.water.as_ref().unwrap().mirrors.borrow();
    let left = mirrors[0].sample(&pair[0]).unwrap();
    let right = mirrors[1].sample(&pair[1]).unwrap();
    assert_eq!(left.view.texture().width(), sizes[0][0]);
    assert_eq!(right.view.texture().height(), sizes[1][1]);
    assert_ne!(left.view.texture(), right.view.texture());
    assert_ne!(left.projection, right.projection);
    assert!(mirrors[0].sample(&pair[1]).is_none());
    assert!(mirrors[1].sample(&pair[0]).is_none());
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn a_wake_and_two_shore_batches_change_their_own_pixels_without_touching_motion() {
    let gpu = Gpu::new();
    let mut world = scene(false, Vec::new());
    let mut view = down_at([4., 4., -4.]);
    let water = world.water_frame.published.as_mut().unwrap();
    water.phase = bfe_environment::surfaces::Phase::new(true);
    water.mode.shore = 1.;
    water.mode.rings = true;
    let mut wall = Rock::default();
    for now in [0., 0.1, 0.2] {
        view.values[camera::TIME] = now;
        water.prepare(&view, &[(1, [2., -0.25, -4.], [3., 0., 0.])]);
        water.phase.update::<V8, _>(&mut wall);
    }
    assert!(water.phase.result[out::QUADS] > 0.);
    assert_eq!(water.phase.shore.count, 5);
    let capture = |world: &mut World| {
        let draws = gpu.draw(world, &view, Quality::High, true);
        let read = |image: &Texture| {
            let mut pixels = vec![0u8; (EDGE * EDGE * 4) as usize];
            gpu.read(image, Origin3d::default(), image.size(), &mut pixels);
            pixels
        };
        (
            draws,
            read(&gpu.target.color),
            read(gpu.target.motion.texture()),
        )
    };
    let (with, wet, motion) = capture(&mut world);
    let water = world.water_frame.published.as_mut().unwrap();
    water.mode.shore = 0.;
    water.mode.rings = false;
    let (without, dry, old_motion) = capture(&mut world);
    assert_eq!(with, without + 3);
    assert_eq!(motion, old_motion);
    let mut counts = [0; 3];
    for (i, (a, b)) in wet
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dry.as_chunks::<4>().0)
        .enumerate()
    {
        if a[..3].iter().zip(b).all(|(&x, &y)| x.abs_diff(y) <= 1) {
            continue;
        }
        let x = i as u32 % EDGE;
        let y = i as u32 / EDGE;
        // Looking down at an 8 m square, the feet occupy column 16.
        // The sampled rock wall starts at column 32 and faces +X.
        if (8..26).contains(&x) && (24..41).contains(&y) {
            counts[0] += 1;
        } else if (31..40).contains(&x) {
            counts[1] += 1;
        } else {
            counts[2] += 1;
        }
    }
    assert!(
        counts[0] > 4 && counts[1] > 4 && counts[2] == 0,
        "{counts:?}"
    );
}

#[test]
#[ignore = "requires a graphics adapter, including software Vulkan"]
fn near_water_only_uses_distance_fog_when_the_map_requests_it() {
    let gpu = Gpu::new();
    for near_fog in [false, true] {
        let mut world = scene(true, Vec::new());
        let mut data = map();
        data["look"]["nearFog"] = json!(near_fog);
        let state = crate::online::water::from_data(&data);
        let water = world.water_frame.published.as_mut().unwrap();
        water.source = Source::new(&state, &data, 300., [0.; 4]).into();
        for (eye, row, near) in [([2., 2., 2.], 48, true), ([2., 24.96875, 90.], 40, false)] {
            let mut view = camera_at(eye);
            view.values[camera::FOG_RANGE..][..2].copy_from_slice(&[0., 1.]);
            view.values[camera::FOG_COLOR..][..3].copy_from_slice(&[0., 0., 1.]);
            gpu.draw(&mut world, &view, Quality::Low, true);
            let expected = if near && !near_fog { [100, 75, 40] } else { [0, 0, 255] };
            gpu.check(&gpu.target.color, 32, row, expected);
        }
    }
}
