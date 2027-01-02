//! Replay the Enhanced jetpack owner's attached nozzles and detached wake.
//! Each pack has its own clocks, even when several share a single draw.
use super::{bloom, buffer, World, COLOR, DEPTH};
use crate::online::jetpacks::FLOATS;
use bfe_presentation::visual_effects_layout::{visual_limits as lim, volume_nozzle, wake_particle};
use bfe_render::{effect_layout as layout, effect_resources, effects as fx};
use wgpu::{util::DeviceExt, *};

#[cfg(test)]
mod tests;

type Handles = (u32, [u32; 3]);

// Each instance carries its batch's three trailing material values. The
// producer reserves one nozzle batch and three wake batches per pack.
const PARAMS: usize = 3;
type Instance = [f32; wake_particle::STRIDE + PARAMS];
const STRIDE: BufferAddress = std::mem::size_of::<Instance>() as BufferAddress;
const WAKES: usize = lim::WAKE_COMBUSTION + lim::WAKE_SMOKE + lim::WAKE_EMBERS;
const PACK_WORDS: usize =
    lim::NOZZLES * volume_nozzle::STRIDE + WAKES * wake_particle::STRIDE + 4 * PARAMS;
const PACKS: usize = FLOATS / PACK_WORDS;
const MAX_INSTANCES: usize = PACKS * (lim::NOZZLES + WAKES);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    Smoke,
    Flame,
    Fire,
}

#[derive(Default)]
pub(super) struct Frame {
    instances: Vec<Instance>,
    counts: [u32; 4],
}

impl World {
    pub(crate) fn set_jetpacks(&mut self, source: Option<Handles>, input: &[f64], data: &[f32]) {
        self.jetpacks.publish(source, input, data);
    }
}

impl Frame {
    /// Nozzles, combustion, smoke and embers in the owner's handle order.
    pub(super) fn counts(&self) -> [u32; 4] {
        self.counts
    }

    fn offsets(&self) -> [u32; 4] {
        let [nozzles, combustion, smoke, embers] = self.counts();
        let fire = smoke + nozzles;
        [0, smoke, fire, fire + combustion + embers]
    }

    fn publish(&mut self, source: Option<Handles>, input: &[f64], data: &[f32]) {
        self.instances.clear();
        self.counts = [0; 4];
        let Some((flame, [combustion, smoke, embers])) = source else {
            return;
        };
        let Some(rows) = input.get(fx::DRAW_AT..) else {
            return;
        };
        let n = input[fx::IN_DRAWS] as usize;
        if n as f64 != input[fx::IN_DRAWS] {
            return;
        }
        let draws = rows
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .take(n.min(fx::MAX_DRAWS));

        // Jetpacks::finish gives every pack the same sort center. Keep
        // publication order within each handle at orders 8, 10 and 11.
        // Only the two additive pools can share an instanced draw.
        for (id, pool, limit) in [
            (smoke, Some(1), lim::WAKE_SMOKE),
            (flame, None, lim::NOZZLES),
            (combustion, Some(0), lim::WAKE_COMBUSTION),
            (embers, Some(2), lim::WAKE_EMBERS),
        ] {
            let mut packs = 0;
            let first = self.instances.len();
            for row in draws.clone() {
                if row[0] != fx::KIND_BATCH as f64 || row[1] != id as f64 || row[3] != 0. {
                    continue;
                }
                let count = row[2] as usize;
                let at = row[4] as usize;
                if count == 0 || count > limit || count as f64 != row[2] || at as f64 != row[4] {
                    continue;
                }
                let Some(words) = data.get(at..) else {
                    continue;
                };
                if self.append(words, count, pool) {
                    packs += 1;
                    if packs == PACKS {
                        break;
                    }
                }
            }
            let slot = pool.map_or(0, |i| i + 1);
            self.counts[slot] = (self.instances.len() - first) as u32;
        }
    }

    fn append(&mut self, words: &[f32], count: usize, pool: Option<usize>) -> bool {
        let (kind, stride) = if pool.is_some() {
            (layout::WAKE, wake_particle::STRIDE)
        } else {
            (layout::FLAME, volume_nozzle::STRIDE)
        };
        let Some(batch) = words.get(..count * stride + PARAMS) else {
            return false;
        };
        let (planes, params) = batch.split_at(count * stride);
        if !batch.iter().all(|word| word.is_finite())
            || match pool {
                Some(i) => params[1] != i as f32 || params[2] <= 0.,
                None => params[1] <= 0.,
            }
        {
            return false;
        }

        if self.instances.capacity() == 0 {
            self.instances.reserve_exact(MAX_INSTANCES);
        }
        for i in 0..count {
            let mut instance = [0.; wake_particle::STRIDE + PARAMS];
            let mut offset = 0;
            for &(_, width) in layout::PRODUCERS[kind].0 {
                let width = width as usize;
                let start = count * offset + i * width;
                instance[offset..offset + width].copy_from_slice(&planes[start..start + width]);
                offset += width;
            }
            instance[stride..stride + PARAMS].copy_from_slice(params);
            self.instances.push(instance);
        }
        true
    }
}

pub(super) struct Pipelines {
    noise: BindGroupLayout,
    variants: [[RenderPipeline; 3]; 2],
}

impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout, depth: &BindGroupLayout) -> Self {
        let noise = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("jetpack density field"),
            entries: &[0, 1].map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                ty: if binding == 0 {
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D3,
                        multisampled: false,
                    }
                } else {
                    BindingType::Sampler(SamplerBindingType::Filtering)
                },
                count: None,
            }),
        });
        let wake = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("jetpack wake"),
            bind_group_layouts: &[Some(camera), Some(depth)],
            immediate_size: 0,
        });
        let flame = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("jetpack volume"),
            bind_group_layouts: &[Some(camera), Some(depth), Some(&noise)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("jetpacks"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../camera.wgsl"),
                    include_str!("particle_noise.wgsl"),
                    include_str!("jetpacks.wgsl")
                )
                .into(),
            ),
        });
        const WAKE: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
            array_stride: STRIDE,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x2, 4 => Float32x3],
        })];
        const FLAME: [Option<VertexBufferLayout<'static>>; 2] = [
            Some(VertexBufferLayout {
                array_stride: STRIDE,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32x2, 4 => Float32x3],
            }),
            Some(VertexBufferLayout {
                array_stride: 12,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![5 => Float32x3],
            }),
        ];
        let variants = [COLOR, bloom::WIDE].map(|format| {
            [Layer::Smoke, Layer::Flame, Layer::Fire].map(|layer| {
                let volume = layer == Layer::Flame;
                let (label, blend) = match layer {
                    Layer::Smoke => ("jetpack smoke", BlendState::ALPHA_BLENDING),
                    Layer::Flame => ("jetpack flame", BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    // Combustion and embers already include opacity in their radiance.
                    Layer::Fire => ("jetpack fire", BlendState::ADDITIVE),
                };
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(if volume { &flame } else { &wake }),
                    vertex: VertexState {
                        module: &shader,
                        entry_point: Some(if volume { "nozzle" } else { "wake" }),
                        compilation_options: Default::default(),
                        buffers: if volume { &FLAME } else { &WAKE },
                    },
                    primitive: PrimitiveState {
                        topology: if volume {
                            PrimitiveTopology::TriangleList
                        } else {
                            PrimitiveTopology::TriangleStrip
                        },
                        cull_mode: (!volume).then_some(Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(CompareFunction::LessEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(FragmentState {
                        module: &shader,
                        entry_point: Some(if volume { "flame" } else { "wisp" }),
                        compilation_options: Default::default(),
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
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
        });
        Self { noise, variants }
    }
}

pub(super) struct Resident {
    instances: Buffer,
    offsets: [u32; 4],
    vertices: Buffer,
    indices: Buffer,
    index_count: u32,
    noise: BindGroup,
}

impl Resident {
    fn new(device: &Device, queue: &Queue, pipes: &Pipelines) -> Result<Self, String> {
        let size = STRIDE * MAX_INSTANCES as BufferAddress;
        if size > device.limits().max_buffer_size {
            return Err("jetpacks exceed adapter buffer capacity".into());
        }
        let shape = effect_resources::Descriptor::new(layout::FLAME, 0, false)?
            .geometry(layout::FLAME)
            .ok_or("missing jetpack flame geometry")?;
        let image = device.create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("jetpack density field"),
                size: Extent3d {
                    width: 32,
                    height: 32,
                    depth_or_array_layers: 32,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D3,
                format: TextureFormat::R8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            util::TextureDataOrder::LayerMajor,
            &effect_resources::flame_noise(),
        );
        let sampler = device.create_sampler(&SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let noise = device.create_bind_group(&BindGroupDescriptor {
            label: Some("jetpack density field"),
            layout: &pipes.noise,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&image.create_view(&Default::default())),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        Ok(Self {
            instances: device.create_buffer(&BufferDescriptor {
                label: Some("jetpack instances"),
                size,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            offsets: [0; 4],
            vertices: buffer(
                device,
                "flame box",
                bytemuck::cast_slice(&shape.data),
                BufferUsages::VERTEX,
            ),
            indices: buffer(
                device,
                "flame faces",
                bytemuck::cast_slice(&shape.index),
                BufferUsages::INDEX,
            ),
            index_count: shape.index.len() as u32,
            noise,
        })
    }

    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        frame: &Frame,
    ) -> Result<(), String> {
        if frame.instances.is_empty() {
            if let Some(gpu) = slot {
                gpu.offsets = [0; 4];
            }
            return Ok(());
        }
        let gpu = match slot {
            Some(gpu) => gpu,
            slot => slot.insert(Self::new(device, queue, pipes)?),
        };
        queue.write_buffer(&gpu.instances, 0, bytemuck::cast_slice(&frame.instances));
        gpu.offsets = frame.offsets();
        Ok(())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.offsets[3] == 0
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
        layer: Layer,
    ) -> usize {
        let i = layer as usize;
        let instances = self.offsets[i]..self.offsets[i + 1];
        if instances.is_empty() {
            return 0;
        }
        pass.set_pipeline(&pipes.variants[usize::from(wide)][i]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        if layer == Layer::Flame {
            pass.set_bind_group(2, &self.noise, &[]);
            pass.set_vertex_buffer(1, self.vertices.slice(..));
            pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint16);
            pass.draw_indexed(0..self.index_count, 0, instances);
        } else {
            pass.draw(0..4, instances);
        }
        1
    }
}
