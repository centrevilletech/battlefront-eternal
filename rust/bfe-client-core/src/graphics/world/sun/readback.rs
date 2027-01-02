//! Synthetic planes exercise the real receiver, array layouts and depth
//! viewports without a map, a game window or reading the live depth texture.
use super::*;
use super::super::{materials, COLOR, IDENTITY};

const SOURCE: &str = concat!(
    include_str!("../../camera.wgsl"),
    include_str!("receiver.wgsl"),
    include_str!("probe.wgsl"),
);

#[test]
fn shadow_buffers_match_the_shader_layouts() {
    use wgpu::naga::{front::wgsl, valid, TypeInner};
    for (source, name, size, offsets) in [
        (
            SOURCE,
            "Cascades",
            std::mem::size_of::<Receiver>(),
            &[0, 256, 272, 288, 304, 320][..],
        ),
        (
            include_str!("../sun.wgsl"),
            "Projection",
            std::mem::size_of::<Projection>(),
            &[0, 64, 128][..],
        ),
    ] {
        let module = wgsl::parse_str(source).unwrap();
        valid::Validator::new(
            valid::ValidationFlags::all(),
            valid::Capabilities::default(),
        )
        .validate(&module)
        .unwrap();
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some(name))
            .unwrap();
        let TypeInner::Struct { members, span } = &ty.inner else {
            panic!("expected a uniform struct")
        };
        assert_eq!(*span as usize, size);
        assert!(members.iter().map(|m| m.offset).eq(offsets.iter().copied()));
    }
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn depth_filters_keep_contact_and_crossfade_by_view_depth() {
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
    let camera = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: None,
        entries: &[BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let frame = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 244 * 4,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &camera,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: frame.as_entire_binding(),
        }],
    });
    let receiver = receiver_layout(&device);
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&camera), None, Some(&receiver)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("shadow receiver test"),
        source: ShaderSource::Wgsl(SOURCE.into()),
    });
    let pipeline = |name, color: bool| {
        let targets = [Some(COLOR.into())];
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(name),
            layout: color.then_some(&layout),
            vertex: VertexState {
                module: &module,
                entry_point: Some("fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: (!color).then_some(DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                targets: if color { &targets } else { &[] },
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let fill = pipeline("fill", false);
    let probe = pipeline("sample_planes", true);
    let sun = Sun {
        quality: Quality {
            count: 4,
            units: 3,
            edge: 64,
        },
        uniforms: Receiver {
            settings: [4., 1., 1. / 64., 3.],
            matrix: [IDENTITY; 4],
            planes: [[[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]]; 4],
            depth: [1., 0., 0., 0.],
            ends: [0.2, 0.4, 0.6, 0.8],
            ..Default::default()
        },
        ..Default::default()
    };
    let maps = Maps::allocate(&device, &camera, &receiver, &sun);
    let mut encoder = device.create_command_encoder(&Default::default());
    for (i, layer) in maps.layers.iter().enumerate() {
        let mut write = |target, full, cell| {
            let mut pass = depth_pass(&mut encoder, target, full, i);
            pass.set_pipeline(&fill);
            pass.draw(0..3, cell..cell + 1);
        };
        write(&layer.depth, true, i as u32);
        if let Some(view) = &layer.units {
            write(view, false, 4 + i as u32);
        }
    }
    queue.submit([encoder.finish()]);
    let image = materials::texture(
        &device,
        "shadow probes",
        [64, 5],
        COLOR,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    );
    let output = image.create_view(&Default::default());
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 64 * 5 * 4,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let read = |settings| {
        let uniforms = Receiver {
            settings,
            ..sun.uniforms
        };
        queue.write_buffer(&maps.inputs.uniforms, 0, bytemuck::bytes_of(&uniforms));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &output,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::BLACK),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&probe);
            pass.set_bind_group(0, &group, &[]);
            pass.set_bind_group(2, &maps.receiver, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            image.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(256),
                    ..Default::default()
                },
            },
            image.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(MapMode::Read, |result| result.unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        buffer.unmap();
        bytes
    };
    let full = read(sun.uniforms.settings);
    let (planes, splits) = full.split_at(64 * 3 * 4);
    for (i, pixel) in planes.as_chunks::<4>().0.iter().copied().enumerate() {
        assert_eq!(
            pixel,
            [255, 0, 255, 255],
            "plane {}, offset {}",
            i / 64,
            i % 64
        );
    }
    let check = |pixels: &[u8], x: usize, world: u8, units: u8| {
        let pair = &pixels[x * 4..][..2];
        assert!(
            pair[0].abs_diff(world) <= 1 && pair[1].abs_diff(units) <= 1,
            "depth {x}, {pair:?}"
        );
    };
    for (x, world, units) in [
        (10, 0, 255),
        (19, 128, 128),
        (20, 255, 0),
        (39, 128, 0),
        (45, 0, 0),
        (59, 0, 128),
        (60, 0, 255),
        (78, 0, 255),
        (79, 128, 255),
        (80, 255, 255),
        (81, 255, 255),
    ] {
        check(splits, x, world, units);
    }
    let one = read([1., 0.5, 1. / 64., 1.]);
    let first = &one[64 * 3 * 4..];
    check(first, 18, 128, 255);
    check(first, 19, 191, 255);
    check(first, 21, 255, 255);
    queue.write_buffer(&frame, 241 * 4, bytemuck::bytes_of(&1f32));
    let distant = read(sun.uniforms.settings);
    for pair in distant[64 * 3 * 4..].as_chunks::<4>().0 {
        assert_eq!(pair[..2], [255, 255]);
    }
}
