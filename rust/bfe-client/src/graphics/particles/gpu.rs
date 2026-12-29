//! Instance one quad per sprite. Project in the vertex stage to preserve
//! the correct facing, streak width and depth in each OpenXR eye.
use super::{fx, Frame, Kind, Order, Sprite, MAX_EMITTERS, OWNER_WORDS, SORT_ROWS};
use std::cell::RefCell;
use crate::graphics::{
    bloom,
    map::{Blend, Lighting},
    materials::{Key, Materials, COLOR},
    world::{self, DEPTH},
};
use std::ops::Range;
use wgpu::{util::DeviceExt, *};

pub(in crate::graphics) struct Pipelines {
    layout: BindGroupLayout,
    pub(in crate::graphics) depth: BindGroupLayout,
    pub(in crate::graphics) no_depth: BindGroup,
    variants: [[RenderPipeline; 2]; 2],
    tracers: [RenderPipeline; 2],
}

fn depth_group(device: &Device, layout: &BindGroupLayout, view: &TextureView) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("opaque depth for particles"),
        layout,
        entries: &[BindGroupEntry {
            binding: 0,
            resource: BindingResource::TextureView(view),
        }],
    })
}

impl Pipelines {
    pub fn bind_depth(&self, device: &Device, view: &TextureView) -> BindGroup {
        depth_group(device, &self.depth, view)
    }

    pub fn new(device: &Device, camera: &BindGroupLayout, material: &BindGroupLayout) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("particle animation"),
            entries: &[0, 1].map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }),
        });
        let depth = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("soft particle depth"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Depth,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let no_depth = depth_group(
            device,
            &depth,
            &crate::graphics::materials::texture(
                device,
                "unused depth for hard particles",
                [1, 1],
                DEPTH,
                TextureUsages::TEXTURE_BINDING,
                1,
            )
            .create_view(&Default::default()),
        );
        let pipeline = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("particles"),
            bind_group_layouts: &[Some(camera), Some(&depth), Some(material), Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("particles"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../camera.wgsl"),
                    include_str!("sprites.wgsl"),
                    include_str!("tracers.wgsl")
                )
                .into(),
            ),
        });
        const ATTRIBUTES: [VertexAttribute; 7] = vertex_attr_array![
            0 => Float32x3, 1 => Uint32, 2 => Float32x4, 3 => Float32x4,
            4 => Float32x3, 5 => Float32x3, 6 => Float32x4
        ];
        let tracer_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("luminous streaks"),
            bind_group_layouts: &[Some(camera), Some(&depth)],
            immediate_size: 0,
        });
        let make = |format, blend, traced: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("instanced sprites"),
                layout: Some(if traced { &tracer_layout } else { &pipeline }),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some(if traced { "streak" } else { "vertex" }),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: std::mem::size_of::<Sprite>() as _,
                        step_mode: VertexStepMode::Instance,
                        attributes: &ATTRIBUTES,
                    })],
                    compilation_options: Default::default(),
                },
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(if traced { "radiance" } else { "fragment" }),
                    targets: &[
                        Some(ColorTargetState {
                            format,
                            blend: Some(blend),
                            write_mask: ColorWrites::ALL,
                        }),
                        Some(ColorTargetState {
                            format: TextureFormat::Rg16Float,
                            blend: None,
                            write_mask: ColorWrites::empty(),
                        }),
                    ],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let variants = [COLOR, bloom::WIDE].map(|format| {
            [BlendState::ALPHA_BLENDING, world::ADDITIVE].map(|blend| make(format, blend, false))
        });
        let tracers = [COLOR, bloom::WIDE]
            .map(|format| make(format, BlendState::PREMULTIPLIED_ALPHA_BLENDING, true));
        Self {
            layout,
            depth,
            no_depth,
            variants,
            tracers,
        }
    }
}

pub(in crate::graphics) struct Resident {
    emitters: Buffer,
    animation: BindGroup,
    instances: Buffer,
    draws: Vec<(usize, bool, BindGroup, Range<u32>)>,
    by_record: [usize; fx::MAX_DRAWS],
    order: RefCell<Order>,
    tracers: Range<u32>,
}

impl Resident {
    pub fn new(device: &Device, pipes: &Pipelines, frame: &mut Frame) -> Result<Self, String> {
        let bytes: &[u8] = bytemuck::cast_slice(frame.order.tracks());
        if bytes.len() > device.limits().max_storage_buffer_binding_size as usize {
            return Err("particle animation tracks exceed adapter limits".into());
        }
        let tracks = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("particle tracks"),
            contents: if bytes.is_empty() { &[0; 16] } else { bytes },
            usage: BufferUsages::STORAGE,
        });
        let emitters = device.create_buffer(&BufferDescriptor {
            label: Some("particle emitters"),
            size: std::mem::size_of::<[f32; MAX_EMITTERS * OWNER_WORDS]>() as BufferAddress,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let animation = device.create_bind_group(&BindGroupDescriptor {
            label: Some("particle tracks and emitters"),
            layout: &pipes.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tracks.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: emitters.as_entire_binding(),
                },
            ],
        });
        let instances = device.create_buffer(&BufferDescriptor {
            label: Some("particle instances"),
            size: 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Ok(Self {
            emitters,
            animation,
            instances,
            draws: Vec::with_capacity(fx::MAX_DRAWS),
            by_record: [0; fx::MAX_DRAWS],
            order: RefCell::new(Order::new(&[], SORT_ROWS)),
            tracers: 0..0,
        })
    }

    pub fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        layout: &BindGroupLayout,
        materials: &mut Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        self.draws.clear();
        self.order.get_mut().copy_frame(&frame.order);
        self.tracers = frame.tracers.clone();
        if frame.sprites.is_empty() {
            return Ok(());
        }
        if !frame.emitters.is_empty() {
            queue.write_buffer(&self.emitters, 0, bytemuck::cast_slice(&frame.emitters));
        }
        world::upload(
            device,
            queue,
            &mut self.instances,
            bytemuck::cast_slice(&frame.sprites),
        )?;
        for draw in &frame.draws {
            let Some(mat) = frame.materials[draw.batch] else {
                continue;
            };
            let blend = if mat.additive {
                Blend::Add
            } else {
                Blend::Alpha
            };
            let key = Key::new(Some(mat.image), blend, Lighting::Unlit, false, None);
            let group = materials.group(device, layout, key);
            self.by_record[draw.record] = self.draws.len();
            self.draws
                .push((draw.record, mat.additive, group.clone(), draw.instances.clone()));
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.draws.is_empty() && self.tracers.is_empty()
    }

    pub fn draw_sprites(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        layers: &world::Layers<'_>,
        camera: &[f32; 244],
        frustum: &bfe_render::math::Frustum,
    ) -> usize {
        if self.draws.is_empty() {
            return 0;
        }
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.set_bind_group(1, layers.depth, &[]);
        let mut order = self.order.borrow_mut();
        let angle = 2. / (camera[5].abs() * camera[67]).max(1.);
        order.sort_view([camera[18], camera[22], camera[26]], camera[30], frustum, angle);
        let mut count = 0;
        for (record, add, group, instances) in &self.draws {
            if order.includes(*record) {
                if *record == order.anchor() {
                    count += self.draw_rows(pass, pipes, layers, order.split().0);
                }
            } else {
                pass.set_pipeline(&pipes.variants[usize::from(layers.wide)][usize::from(*add)]);
                pass.set_bind_group(2, group, &[]);
                pass.set_bind_group(3, &self.animation, &[]);
                pass.draw(0..6, instances.clone());
                count += 1;
            }
        }
        count
    }

    // Each eye and reflection addresses the same immutable instance upload.
    // Coalesce adjacent rows only when their buffer slots are contiguous.
    fn draw_rows(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        layers: &world::Layers<'_>,
        rows: &[fx::particle_order::Row],
    ) -> usize {
        let mut count = 0;
        let wide = layers.wide;
        for run in rows.chunk_by(|a, b| a.draw == b.draw && a.slot + 1 == b.slot) {
            let first = run[0];
            if first.kind == Kind::Sniper {
                let start = u32::from(first.slot);
                count += layers.draw_streaks(pass, Some(start..start + run.len() as u32));
                pass.set_vertex_buffer(0, self.instances.slice(..));
                continue;
            }
            let base = if first.kind == Kind::Capsule {
                pass.set_pipeline(&pipes.tracers[usize::from(wide)]);
                self.tracers.start
            } else {
                let (_, add, group, instances) = &self.draws[self.by_record[first.draw as usize]];
                pass.set_pipeline(&pipes.variants[usize::from(wide)][usize::from(*add)]);
                pass.set_bind_group(2, group, &[]);
                pass.set_bind_group(3, &self.animation, &[]);
                instances.start
            };
            let start = base + u32::from(first.slot);
            pass.draw(0..6, start..start + run.len() as u32);
            count += 1;
        }
        count
    }

    pub fn orders_sniper(&self) -> bool {
        self.order.borrow().includes_sniper()
    }

    pub fn draw_tracers(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        layers: &world::Layers<'_>,
    ) -> usize {
        if self.tracers.is_empty() && !self.orders_sniper() {
            return 0;
        }
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.set_bind_group(1, layers.depth, &[]);
        let order = self.order.borrow();
        let (sprites, front) = order.split();
        if !sprites.is_empty() {
            return self.draw_rows(pass, pipes, layers, front);
        }
        pass.set_pipeline(&pipes.tracers[usize::from(layers.wide)]);
        pass.draw(0..6, self.tracers.clone());
        1
    }
}
