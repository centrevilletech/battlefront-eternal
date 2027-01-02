//! Exercise the same eye snapshots, render passes and uploads as the game.
//! Clear the opaque scene explicitly so a covered pixel has an exact reference.
use super::*;
use crate::graphics::{
    actors::Actors,
    map::{Blend, Image, Lighting, Map, Mesh, Vertex},
};

const SIZE: [u32; 2] = [256, 193];

enum Cover {
    Open,
    Wall,
    Post,
}

struct Fixture {
    device: Device,
    queue: Queue,
    pipeline: Pipeline,
    world: World,
    actors: Actors,
}

fn map() -> Map {
    // World upload requires an admitted mesh. Only the fountain passes run.
    let mesh = Mesh {
        vertices: [[-1., -1., -20.], [1., -1., -20.], [0., 1., -20.]]
            .map(|position| Vertex {
                position,
                ..Default::default()
            })
            .to_vec(),
        indices: vec![0, 1, 2],
        transforms: vec![IDENTITY],
        texture: None,
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: Blend::Opaque,
        sky: false,
        double_sided: false,
        far: false,
        lighting: Lighting::Unlit,
    };
    let foam = Image::rgba(
        2,
        2,
        [0, 255, 255, 0]
            .into_iter()
            .flat_map(|a| [255, 255, 255, a])
            .collect(),
    );
    Map {
        meshes: vec![mesh],
        textures: vec![foam],
        ..Default::default()
    }
}

impl Fixture {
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
        let mut world = World::new(map());
        world.set_fountain_foam(Some(0));
        Self {
            device,
            queue,
            pipeline,
            world,
            actors: Actors::default(),
        }
    }

    fn capture(&mut self, target: &Target, color: &TextureView, cover: Cover, eye: f32) -> Vec<u8> {
        let (device, queue, pipe) = (&self.device, &self.queue, &self.pipeline);
        let world = self
            .world
            .prepare(device, queue, pipe, &mut self.actors)
            .unwrap();
        let wide = color.texture().format() == bloom::WIDE;
        let mut view = camera();
        view[0] = 1.25;
        view[5] = 1.65;
        view[8] = eye * 0.04;
        view[28] = -eye;
        view[32] = eye;
        view[66] = target.color.width() as f32;
        view[67] = target.color.height() as f32;
        queue.write_buffer(&pipe.frames[1].0, 0, bytemuck::cast_slice(&view));
        let plan = world.fountains.plan(&visibility::camera(&view));
        let mut cmd = device.create_command_encoder(&Default::default());
        let background = Color {
            r: if wide { 1.5 } else { 0.1 },
            g: 0.2,
            b: 0.35,
            a: 1.,
        };
        pass(
            &mut cmd,
            target,
            color,
            LoadOp::Clear(background),
            LoadOp::Clear(if matches!(cover, Cover::Wall) {
                0.2
            } else {
                1.
            }),
        );
        if matches!(cover, Cover::Post) {
            foreground_post(device, &mut cmd, target);
        }
        if plan.active() {
            cmd.copy_texture_to_texture(
                target.depth.texture().as_image_copy(),
                target.sampled_depth(device).texture().as_image_copy(),
                target.color.size(),
            );
        }
        if plan.basins {
            assert!(pipe.draw_fountain_basins(device, &mut cmd, world, target, color) > 0);
        }
        if plan.jets {
            assert!(pipe.draw_fountain_jets(device, &mut cmd, world, target, color) > 0);
        }
        if plan.splashes {
            let mut draw = pass(&mut cmd, target, color, LoadOp::Load, LoadOp::Load);
            assert_eq!(
                pipe.draw_fountain_splashes(&mut draw, world, target, wide),
                1
            );
        }
        read(
            device,
            queue,
            cmd,
            color.texture(),
            if wide { 8 } else { 4 },
        )
    }

    fn draw(&mut self, target: &Target) -> Vec<u8> {
        self.capture(target, &target.view, Cover::Open, 0.)
    }

    fn resources(&self) -> Option<&Resources> {
        self.world.resident.as_ref()?.fountains.resources.as_deref()
    }
}

// A one-pixel post falls between the centers of adjacent half-size texels.
// Reuse the scene filter's triangle at depth zero to write the obstruction.
fn foreground_post(device: &Device, cmd: &mut CommandEncoder, target: &Target) {
    let vertex = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("post triangle"),
        source: ShaderSource::Wgsl(pipelines::MIP_SHADER.into()),
    });
    let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("one-pixel post"),
        layout: None,
        vertex: VertexState {
            module: &vertex,
            entry_point: Some("triangle"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: None,
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        primitive: Default::default(),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let mut pass = cmd.begin_render_pass(&RenderPassDescriptor {
        label: Some("post depth"),
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &target.depth,
            depth_ops: Some(Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    pass.set_pipeline(&pipeline);
    pass.set_scissor_rect(target.color.width() / 2, 0, 1, target.color.height());
    pass.draw(0..3, 0..1);
}

fn pass<'a>(
    cmd: &'a mut CommandEncoder,
    target: &Target,
    color: &TextureView,
    load: LoadOp<Color>,
    depth: LoadOp<f32>,
) -> RenderPass<'a> {
    let attachment = |view, load| {
        Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })
    };
    cmd.begin_render_pass(&RenderPassDescriptor {
        label: Some("fountain readback"),
        color_attachments: &[
            attachment(color, load),
            attachment(&target.motion, LoadOp::Clear(Color::TRANSPARENT)),
        ],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: &target.depth,
            depth_ops: Some(Operations {
                load: depth,
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

fn read(
    device: &Device,
    queue: &Queue,
    mut cmd: CommandEncoder,
    image: &Texture,
    stride: u32,
) -> Vec<u8> {
    let row = stride * image.width();
    let buffer = device.create_buffer(&BufferDescriptor {
        size: (row * image.height()).into(),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        label: Some("fountain readback"),
        mapped_at_creation: false,
    });
    cmd.copy_texture_to_buffer(
        image.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                bytes_per_row: Some(row),
                ..Default::default()
            },
        },
        image.size(),
    );
    queue.submit([cmd.finish()]);
    buffer
        .slice(..)
        .map_async(MapMode::Read, |result| result.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let pixels = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    buffer.unmap();
    pixels
}

fn delta(a: &[u8], b: &[u8]) -> usize {
    assert_eq!(a.len(), b.len());
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count()
}

fn snapshots(target: &Target) -> (TextureView, TextureView) {
    let slot = target.fountains.borrow();
    let copy = slot.as_ref().unwrap();
    (copy.scene.clone(), copy.mist.clone())
}

#[test]
#[ignore = "requires a Metal or Vulkan adapter"]
fn per_eye_layers_depth_foam_animation_and_empty_frames() {
    let mut rig = Fixture::new();
    let left = Target::new(&rig.device, SIZE);
    let right = Target::new(&rig.device, SIZE);
    let blank = rig.draw(&left);
    assert!(left.fountains.borrow().is_none());
    assert!(rig.resources().is_none());

    let mut packet = Packet::new(2.);
    packet.publish(&mut rig.world.fountains);
    rig.draw(&left);
    assert!(rig.resources().unwrap().seeds.is_none());
    packet.wade(0.18);
    packet.publish(&mut rig.world.fountains);
    let complete = rig.draw(&left);
    let seeds = rig.resources().unwrap().seeds.clone().unwrap();
    let left_copy = snapshots(&left);
    assert_eq!(left_copy.0.texture().mip_level_count(), 3);
    assert_eq!(left_copy.1.texture().height(), 97);
    let covered = rig.capture(&right, &right.view, Cover::Wall, 0.4);
    assert_eq!(delta(&blank, &covered), 0);
    let other = rig.capture(&right, &right.view, Cover::Open, 0.4);
    let right_copy = snapshots(&right);
    assert_ne!(left_copy.0, right_copy.0);
    assert_ne!(left_copy.1, right_copy.1);
    let parallax = delta(&complete, &other);
    assert!(parallax > 100);

    let post = rig.capture(&left, &left.view, Cover::Post, 0.);
    let center = |pixels: &[u8]| {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .skip(SIZE[0] as usize / 2)
            .step_by(SIZE[0] as usize)
            .filter(|p| **p != blank[..4])
            .count()
    };
    assert!(center(&complete) > 20 && delta(&blank, &post) > 100);
    assert_eq!(center(&post), 0);

    rig.world.fountains.draws.splashes = false;
    let without_spray = rig.draw(&left);
    let splashes = delta(&complete, &without_spray);
    rig.world.fountains.draws.jets.fill(false);
    rig.world.fountains.draws.shown = 0;
    let pools = rig.draw(&left);
    let basins = delta(&pools, &blank);
    rig.world.set_fountain_foam(None);
    let foam = delta(&pools, &rig.draw(&left));
    rig.world.set_fountain_foam(Some(0));
    rig.world.fountains.data.as_mut().unwrap().values.clocks[1] += 0.31;
    let ripples = delta(&pools, &rig.draw(&left));
    let layers = std::array::from_fn::<_, 10, _>(|i| {
        packet.publish(&mut rig.world.fountains);
        let draws = &mut rig.world.fountains.draws;
        draws.splashes = false;
        draws.basins.fill(false);
        draws.jets.fill(false);
        draws.jets[i] = true;
        delta(&blank, &rig.draw(&left))
    });
    packet.data[AT] += 0.31;
    packet.publish(&mut rig.world.fountains);
    let animation = delta(&complete, &rig.draw(&left));
    eprintln!("basins {basins}, foam {foam}, layers {layers:?}, wading {splashes}, parallax {parallax}, jet animation {animation}, pool animation {ripples}");
    assert!(basins > 100 && foam > 0 && splashes > 0);
    assert!(animation > 100 && ripples > 100);
    assert!(layers.iter().all(|n| *n > 0));
    rig.world.fountains.clear();
    assert_eq!(delta(&blank, &rig.draw(&left)), 0);
    packet.publish(&mut rig.world.fountains);
    assert!(delta(&blank, &rig.draw(&left)) > 100);
    assert_eq!(left_copy, snapshots(&left));
    assert_eq!(rig.resources().unwrap().seeds.as_ref(), Some(&seeds));
}

#[test]
#[ignore = "requires a Metal or Vulkan adapter"]
fn hdr_scene_copy_survives_format_and_target_changes() {
    let mut rig = Fixture::new();
    let mut target = Target::new(&rig.device, SIZE);
    let wide = materials::texture(
        &rig.device,
        "fountain HDR test",
        SIZE,
        bloom::WIDE,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING,
        1,
    )
    .create_view(&Default::default());
    let mut packet = Packet::new(2.);
    packet.wade(0.18);
    packet.publish(&mut rig.world.fountains);
    rig.draw(&target);
    let narrow = snapshots(&target);
    let visible = rig.capture(&target, &wide, Cover::Open, 0.);
    let hdr = snapshots(&target);
    assert_ne!(narrow.0, hdr.0);
    assert_eq!(hdr.0.texture().format(), bloom::WIDE);
    assert_eq!(hdr.1.texture().format(), COLOR);
    let covered = rig.capture(&target, &wide, Cover::Wall, 0.);
    assert_eq!(snapshots(&target), hdr);
    assert!(covered
        .as_chunks::<8>()
        .0
        .iter()
        .all(|p| *p == covered[..8]));
    // Half-float 1.5. The clear and all untouched pixels retain their headroom.
    assert_eq!(&covered[..2], &[0, 0x3e]);
    let mut changed = 0;
    let mut highlights = 0;
    for pixel in visible.as_chunks::<8>().0 {
        for (channel, pair) in pixel.as_chunks::<2>().0.iter().enumerate() {
            let half = u16::from_le_bytes(*pair);
            assert_ne!(half & 0x7c00, 0x7c00);
            // The green and blue clear values are below one. Only the
            // fountain can have written a brighter highlight here.
            if matches!(channel, 1 | 2) && (0x3c01..0x7c00).contains(&half) {
                highlights += 1;
            }
        }
        changed += usize::from(*pixel != covered[..8]);
    }
    eprintln!("HDR changed {changed}, highlights {highlights}");
    assert!(changed > 100 && highlights > 0);
    target.resize(&rig.device, [128, 91]);
    assert!(target.fountains.borrow().is_none());
    rig.draw(&target);
    let small = snapshots(&target);
    assert_eq!(small.0.texture().format(), COLOR);
    assert_eq!(small.0.texture().width(), 128);
    assert_eq!(small.1.texture().height(), 46);
}
