//! Isolated offscreen harness for the same layouts, formats and depth
//! conventions as Pipeline::encode. No battle, GL bridge or window required.
use super::{Frame, Pipelines, Resident, Source};
use crate::graphics::{
    bloom,
    map::Image,
    materials::{self, Materials, COLOR},
    world::DEPTH,
};
use wgpu::*;

pub(super) const EDGE: u32 = 128;
const PIXELS: u32 = EDGE * EDGE;
const MOTION: TextureFormat = TextureFormat::Rg16Float;

pub(super) struct Gpu {
    device: Device,
    queue: Queue,
    pipes: Pipelines,
    materials: Materials,
    camera: Buffer,
    eye: BindGroup,
    depth: BindGroup,
    copied_depth: TextureView,
}

pub(super) struct Pixels {
    pub rgba: Vec<[f32; 4]>,
    pub motion: Vec<[f32; 2]>,
    pub depth: Vec<f32>,
    pub draws: usize,
}

fn half(bytes: &[u8]) -> f32 {
    let word = u16::from_le_bytes([bytes[0], bytes[1]]);
    let exponent = (word >> 10) & 31;
    assert_ne!(exponent, 31, "non-finite ocean output");
    let sign = if word & 0x8000 == 0 { 1. } else { -1. };
    let fraction = f32::from(word & 1023) / 1024.;
    sign * (f32::from(exponent != 0) + fraction) * 2f32.powi(i32::from(exponent.max(1)) - 15)
}

impl Gpu {
    pub(super) fn new() -> Self {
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
        let layout = |visibility, ty| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("ocean test layout"),
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility,
                    ty,
                    count: None,
                }],
            })
        };
        let camera_layout = layout(
            ShaderStages::VERTEX_FRAGMENT,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        );
        let depth_layout = layout(
            ShaderStages::FRAGMENT,
            BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
        );
        let pipes = Pipelines::new(&camera_layout, &depth_layout);
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("ocean readback camera"),
            size: 244 * 4,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let eye = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ocean test camera"),
            layout: &camera_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        // Clear the snapshot independently of the live depth attachment.
        let copied_depth = materials::texture(
            &device,
            "test soft depth",
            [EDGE; 2],
            DEPTH,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            1,
        )
        .create_view(&Default::default());
        let depth = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ocean test spray depth"),
            layout: &depth_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&copied_depth),
            }],
        });
        let solid = [[8_u8, 32, 135, 255], [240, 3, 6, 255], [255, 0, 0, 255]]
            .map(|rgba| Image::rgba(1, 1, rgba.to_vec()));
        let mut images = Vec::from(solid);
        // The fourth material has a dark and a bright half. Use this to
        // distinguish UV animation from geometric movement at equal time.
        images.push(Image::rgba(
            8,
            8,
            (0..64)
                .flat_map(|i| [if i % 8 < 4 { 20u8 } else { 196u8 }, 32, 135, 255])
                .collect(),
        ));
        let materials = Materials::new(&device, &queue, images, vec![]).unwrap();
        Self {
            device,
            queue,
            pipes,
            materials,
            camera,
            eye,
            depth,
            copied_depth,
        }
    }

    pub(super) fn soft_depth(&self, value: f32) {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let _clear = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("independent soft intersection depth"),
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.copied_depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(value),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
        self.queue.submit([encoder.finish()]);
    }

    pub(super) fn upload(&self, source: Source) -> Option<Resident> {
        Resident::upload(
            &self.device,
            &self.queue,
            &self.pipes,
            &self.materials,
            source,
        )
        .unwrap()
    }

    pub(super) fn publish(
        &self,
        sea: &mut Resident,
        frame: Option<&Frame>,
        panorama: bool,
        light: [f32; 4],
    ) {
        sea.prepare(
            &self.device,
            &self.queue,
            &self.pipes,
            frame,
            panorama.then_some(&self.materials.images[2]),
            light,
        );
    }

    /// A uniform-color dome makes stale probe faces and empty mips visible.
    /// Top lighting switches it to green above and red below, so a sign
    /// error or wrong pole slice can no longer pass on a solid color.
    pub(super) fn dome(&self) -> RenderPipeline {
        let layout = self
            .device
            .create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("test sky"),
                bind_group_layouts: &[Some(&self.pipes.camera)],
                immediate_size: 0,
            });
        let module = self.device.create_shader_module(ShaderModuleDescriptor {
            label: Some("test sky"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../../../camera.wgsl"),
                    r#"
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32((i << 1u) & 2u) * 2. - 1., f32(i & 2u) * 2. - 1., 1., 1.);
}
@fragment fn fragment() -> @location(0) vec4f {
    if camera.top.r > .5 {
        let up = -camera.view[1].z;
        return vec4f(max(-up, 0.), max(up, 0.), 1. - abs(up), 1.);
    }
    return vec4f(camera.ambient.rgb, 1.);
}
"#
                )
                .into(),
            ),
        });
        self.device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("test sky"),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(COLOR.into()),
                        Some(ColorTargetState {
                            format: MOTION,
                            blend: None,
                            write_mask: ColorWrites::empty(),
                        }),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            })
    }

    pub(super) fn capture(&self, sea: &Resident, frame: &Frame, dome: &RenderPipeline) -> usize {
        let mut faces = 0;
        let captured = sea.dry_probe().unwrap().capture_sky(
            &self.device,
            &self.queue,
            &frame.view,
            frame.seconds,
            |pass, _| {
                pass.set_pipeline(dome);
                pass.draw(0..3, 0..1);
                faces += 1;
            },
        );
        assert_eq!(captured, faces == 6);
        faces
    }

    pub(super) fn render(
        &self,
        sea: &Resident,
        camera: &[f32; 244],
        wide: bool,
        clear_depth: f32,
        spray: bool,
    ) -> Pixels {
        self.queue
            .write_buffer(&self.camera, 0, bytemuck::cast_slice(camera));
        let texture = |format| {
            materials::texture(
                &self.device,
                "ocean test output",
                [EDGE; 2],
                format,
                TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                1,
            )
            .create_view(&Default::default())
        };
        let color = texture(if wide { bloom::WIDE } else { COLOR });
        let motion = texture(MOTION);
        let depth = texture(DEPTH);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let draws = {
            let attachment = |view, value| {
                Some(RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(value),
                        store: StoreOp::Store,
                    },
                })
            };
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("isolated ocean"),
                color_attachments: &[
                    attachment(&color, Color::TRANSPARENT),
                    attachment(
                        &motion,
                        Color {
                            r: 0.25,
                            g: -0.5,
                            b: 0.,
                            a: 0.,
                        },
                    ),
                ],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(clear_depth),
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.eye, &[]);
            if spray {
                sea.draw_spray(&mut pass, &self.pipes, wide, &self.depth)
            } else {
                sea.draw(&mut pass, &self.pipes, wide)
            }
        };
        let stride = if wide { 8 } else { 4 };
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("sea, motion and depth readback"),
            size: BufferAddress::from((stride + 8) * PIXELS),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (view, width, offset) in [
            (&color, stride, 0),
            (&motion, 4, stride),
            (&depth, 4, stride + 4),
        ] {
            let texture = view.texture();
            let mut src = texture.as_image_copy();
            if texture.format() == DEPTH {
                src.aspect = TextureAspect::DepthOnly;
            }
            encoder.copy_texture_to_buffer(
                src,
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: BufferAddress::from(offset * PIXELS),
                        bytes_per_row: Some(width * EDGE),
                        ..Default::default()
                    },
                },
                texture.size(),
            );
        }
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        let (color, rest) = bytes.split_at((stride * PIXELS) as usize);
        let (motion, depth) = rest.split_at((4 * PIXELS) as usize);
        let result = Pixels {
            rgba: color
                .chunks_exact(stride as usize)
                .map(|p| {
                    std::array::from_fn(|i| {
                        if wide {
                            half(&p[2 * i..])
                        } else {
                            f32::from(p[i]) / 255.
                        }
                    })
                })
                .collect(),
            motion: motion
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| [half(p), half(&p[2..])])
                .collect(),
            depth: depth
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes)
                .collect(),
            draws,
        };
        drop(bytes);
        buffer.unmap();
        result
    }
}
