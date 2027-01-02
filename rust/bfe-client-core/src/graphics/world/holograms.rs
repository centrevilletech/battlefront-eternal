//! Command-post and construction-pad effects. The host owns visibility,
//! team selection, capture fades and the animation clock. Only the camera
//! and billboard orientation differ when replaying its draws for an eye.
use crate::graphics::primitive::attribute;
use super::{bloom, buffer, materials, Materials, World, ADDITIVE, COLOR, DEPTH};
use crate::{
    online::holograms::{Holograms, Picture, MATRICES},
    render_bridge::Bridge,
};
use bfe_render::{actor_resources::Geometry, effects as fx};
use std::{collections::BTreeMap, ops::Range};
use wgpu::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    transform: [f32; 16],
    tint: [f32; 4],
    animation: [f32; 2],
}

struct Shape {
    vertices: Vec<[f32; 5]>,
    indices: Vec<u32>,
    picture: Picture,
}

impl Shape {
    fn new(source: &Geometry, picture: Picture) -> Option<Self> {
        if source.index.is_empty() || matches!(picture, Picture::Flare(None)) {
            return None;
        }
        let positions = attribute::<3>(source, "position")?;
        let uv = attribute::<2>(source, "uv")?;
        if positions.len() != source.facts.count || uv.len() != source.facts.count {
            return None;
        }
        let vertices = positions
            .into_iter()
            .zip(uv)
            .map(|([x, y, z], [u, v])| {
                // The game's gradient upload flips Y. Preserve its bright foot.
                let v = if matches!(picture, Picture::Beam) {
                    1. - v
                } else {
                    v
                };
                [x, y, z, u, v]
            })
            .collect();
        Some(Self {
            vertices,
            indices: source.index.clone(),
            picture,
        })
    }
}

struct Batch {
    picture: Picture,
    instances: Vec<Instance>,
    keys: Vec<(super::order::Effect, bool)>,
}
#[derive(Default)]
pub(super) struct Frame {
    batches: BTreeMap<u32, Batch>,
    pending: Option<(Vec<Shape>, Vec<u8>)>,
}

impl World {
    pub(super) fn hologram_count(&self) -> usize {
        self.holograms
            .batches
            .values()
            .map(|b| b.instances.len())
            .sum()
    }

    pub(crate) fn set_holograms(&mut self, posts: &Holograms, bridge: &Bridge) {
        let frame = &mut self.holograms;
        if frame.batches.is_empty() {
            let mut shapes = Vec::new();
            for (&id, &(source, picture)) in &posts.sources {
                let Some(shape) = bridge
                    .actor_source_data(source)
                    .and_then(|s| Shape::new(s, picture))
                else {
                    continue;
                };
                frame.batches.insert(
                    id,
                    Batch {
                        picture,
                        instances: Vec::new(),
                        keys: Vec::new(),
                    },
                );
                shapes.push(shape);
            }
            if shapes.is_empty() {
                return;
            }
            frame.pending = Some((shapes, posts.art().to_vec()));
        }
        let fx = &bridge.r.effects;
        frame.publish(&fx.input, &fx.matrices, |at| posts.appearance(&fx.data, at));
    }
}

impl Frame {
    fn publish(
        &mut self,
        input: &[f64],
        matrices: &[f64],
        appearance: impl Fn(usize) -> Option<([f32; 4], f32)>,
    ) {
        for batch in self.batches.values_mut() {
            batch.instances.clear();
            batch.keys.clear();
        }
        for (ordinal, row) in input[fx::DRAW_AT..]
            .as_chunks::<{ fx::DRAW_STRIDE }>().0.iter()
            .take(input[fx::IN_DRAWS] as usize)
            .enumerate()
        {
            if row[0] != fx::KIND_MODEL as f64 {
                continue;
            }
            let Some(batch) = self.batches.get_mut(&(row[1] as u32)) else {
                continue;
            };
            let Some((tint, scroll)) = appearance(row[3] as usize) else {
                continue;
            };
            if tint[3] <= 0. {
                continue;
            }
            let Some(transform) = matrices
                .get(row[2] as usize..)
                .and_then(|m| m.first_chunk::<16>())
            else {
                continue;
            };
            let sprite = matches!(batch.picture, Picture::Halo | Picture::Flare(_));
            batch.keys.push((super::order::Effect::new(row, ordinal), bfe_render::math::mirrors(transform)));
            batch.instances.push(Instance {
                transform: transform.map(|v| v as f32),
                tint,
                animation: [scroll, f32::from(sprite)],
            });
        }
    }
}

pub(super) struct Pipelines {
    material: BindGroupLayout,
    variants: [[RenderPipeline; 2]; 2],
    clamp: Sampler,
    repeat: Sampler,
}

impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let material = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("hologram image"),
            entries: &[0, 1].map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                count: None,
                ty: if binding == 0 {
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    }
                } else {
                    BindingType::Sampler(SamplerBindingType::Filtering)
                },
            }),
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("post holograms"),
            bind_group_layouts: &[Some(camera), Some(&material)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("post holograms"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../camera.wgsl"),
                    include_str!("holograms.wgsl")
                )
                .into(),
            ),
        });
        const ATTRIBUTES: [VertexAttribute; 6] = vertex_attr_array![
            2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4,
            6 => Float32x4, 7 => Float32x2
        ];
        let variants = [COLOR, bloom::WIDE].map(|format| [Face::Front, Face::Back].map(|cull| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("post holograms"),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(VertexBufferLayout {
                            array_stride: 20,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                        }),
                        Some(VertexBufferLayout {
                            array_stride: std::mem::size_of::<Instance>() as _,
                            step_mode: VertexStepMode::Instance,
                            attributes: &ATTRIBUTES,
                        }),
                    ],
                },
                primitive: PrimitiveState { cull_mode: Some(cull), ..Default::default() },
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
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(ColorTargetState {
                            format,
                            blend: Some(ADDITIVE),
                            write_mask: ColorWrites::ALL,
                        }),
                        Some(ColorTargetState {
                            format: TextureFormat::Rg16Float,
                            blend: None,
                            write_mask: ColorWrites::empty(),
                        }),
                    ],
                }),
                cache: None,
                multiview_mask: None,
            })
        }));
        let sampler = |mode| {
            device.create_sampler(&SamplerDescriptor {
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        Self {
            material,
            variants,
            clamp: sampler(AddressMode::ClampToEdge),
            repeat: sampler(AddressMode::Repeat),
        }
    }
}

struct Mesh {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
    texture: BindGroup,
    instances: Range<u32>,
}

pub(super) struct Resident {
    meshes: Vec<Mesh>,
    instances: Buffer,
    staging: Vec<Instance>,
    keys: Vec<(super::order::Effect, bool)>,
}

impl Resident {
    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &mut Frame,
    ) -> Result<(), String> {
        if let Some((shapes, art)) = frame.pending.take() {
            let procedural = |size, pixels: &[u8]| {
                let texture = materials::texture(
                    device,
                    "post art",
                    size,
                    COLOR,
                    TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    1,
                );
                materials::write(queue, &texture, pixels);
                texture.create_view(&Default::default())
            };
            let (halo, beam) = art.split_at(128 * 128 * 4);
            let halo = procedural([128, 128], halo);
            let beam = procedural([4, 64], beam);
            let mut meshes = Vec::with_capacity(shapes.len());
            for shape in shapes {
                let vertices: &[u8] = bytemuck::cast_slice(&shape.vertices);
                let indices: &[u8] = bytemuck::cast_slice(&shape.indices);
                if vertices.len().max(indices.len()) as BufferAddress
                    > device.limits().max_buffer_size
                {
                    return Err("hologram exceeds device buffer capacity".into());
                }
                let view = match shape.picture {
                    Picture::Beam => &beam,
                    Picture::Halo => &halo,
                    Picture::Flare(id) | Picture::Logo(id) => id
                        .and_then(|id| materials.images.get(id))
                        .unwrap_or(&materials.white),
                };
                let sampler = if matches!(shape.picture, Picture::Logo(_)) {
                    &pipes.repeat
                } else {
                    &pipes.clamp
                };
                let texture = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("post image"),
                    layout: &pipes.material,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(view),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::Sampler(sampler),
                        },
                    ],
                });
                meshes.push(Mesh {
                    vertices: buffer(device, "post vertices", vertices, BufferUsages::VERTEX),
                    indices: buffer(device, "post indices", indices, BufferUsages::INDEX),
                    count: shape.indices.len() as u32,
                    texture,
                    instances: 0..0,
                });
            }
            let instances = device.create_buffer(&BufferDescriptor {
                label: Some("post instances"),
                size: (MATRICES * std::mem::size_of::<Instance>()) as _,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            *slot = Some(Self {
                meshes,
                instances,
                staging: Vec::with_capacity(MATRICES),
                keys: Vec::with_capacity(MATRICES),
            });
        }
        let Some(gpu) = slot else { return Ok(()) };
        // The source map and the batches are both ordered by model handle.
        gpu.staging.clear();
        gpu.keys.clear();
        for (mesh, batch) in gpu.meshes.iter_mut().zip(frame.batches.values()) {
            let first = gpu.staging.len() as u32;
            gpu.staging.extend_from_slice(&batch.instances);
            gpu.keys.extend_from_slice(&batch.keys);
            mesh.instances = first..gpu.staging.len() as u32;
        }
        if gpu.staging.len() > MATRICES {
            return Err("hologram publication exceeds its instance limit".into());
        }
        if !gpu.staging.is_empty() {
            queue.write_buffer(&gpu.instances, 0, bytemuck::cast_slice(&gpu.staging));
        }
        Ok(())
    }

    pub(super) fn emit(&self, list: &mut super::order::List) {
        for (mesh, source) in self.meshes.iter().enumerate() {
            for slot in source.instances.clone() {
                let (key, mirrored) = self.keys[slot as usize];
                list.post(key, mesh, slot, mirrored);
            }
        }
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        mesh: usize,
        slots: Range<u32>,
        mirrored: bool,
    ) -> usize {
        let mesh = &self.meshes[mesh];
        pass.set_bind_group(1, &mesh.texture, &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_vertex_buffer(1, self.instances.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), IndexFormat::Uint32);
        for side in 0..2 {
            pass.set_pipeline(&pipes.variants[usize::from(wide)][side ^ usize::from(mirrored)]);
            pass.draw_indexed(0..mesh.count, 0, slots.clone());
        }
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_render::actor_resources::{Record, Part};

    #[test]
    fn beam_gradient_is_bright_at_the_foot_and_logo_uvs_are_unchanged() {
        let cylinder = Record {
            kind: "cylinder".into(),
            height: Some(4.),
            ..Default::default()
        };
        let cone = Geometry::new(&cylinder, &[], &[]).unwrap();
        let beam = Shape::new(&cone, Picture::Beam).unwrap();
        assert_eq!(beam.vertices[0], [0., 4., 0.35, 0., 0.]);
        assert_eq!(beam.vertices[17], [0., 0., 0.05, 0., 1.]);
        assert_eq!(beam.indices, cone.index);

        let model = Record {
            kind: "model".into(),
            parts: vec![Part {
                vertex_count: 3,
                index_count: 3,
                ..Default::default()
            }],
            ..Default::default()
        };
        let values = [1., 2., 3., 0., 1., 0., 0.25, 0.75].repeat(3);
        let source = Geometry::new(&model, &values, &[1, 2, 0]).unwrap();
        let logo = Shape::new(&source, Picture::Logo(None)).unwrap();
        assert_eq!(logo.vertices[2], [1., 2., 3., 0.25, 0.75]);
        assert_eq!(logo.indices, [1, 2, 0]);
    }

    #[test]
    fn only_published_post_models_keep_the_current_owner_and_fade() {
        let mut frame = Frame::default();
        frame.batches.insert(
            7,
            Batch {
                picture: Picture::Logo(Some(4)),
                instances: vec![],
                keys: vec![],
            },
        );
        frame.batches.insert(
            9,
            Batch {
                picture: Picture::Halo,
                instances: vec![],
                keys: vec![],
            },
        );
        let mut input = vec![0.; fx::DRAW_AT + 3 * fx::DRAW_STRIDE];
        input[fx::IN_DRAWS] = 3.;
        for (n, row) in input[fx::DRAW_AT..]
            .as_chunks_mut::<{ fx::DRAW_STRIDE }>().0.iter_mut()
            .enumerate()
        {
            row[0] = fx::KIND_MODEL as f64;
            row[1] = [7., 9., 8.][n];
            row[2] = 16.;
            row[3] = n as f64;
        }
        let mut matrices = [0.; 32];
        matrices[16 + 12] = 42.;
        let team = [0.1, 0.3, 1., 0.6];
        frame.publish(&input, &matrices, |at| {
            Some((team, if at == 0 { 0.75 } else { 0. }))
        });
        let record = &frame.batches[&7].instances[0];
        assert_eq!(record.transform[12], 42.);
        assert_eq!(record.tint, team);
        assert_eq!(record.animation, [0.75, 0.]);
        assert_eq!(frame.batches[&9].instances[0].animation, [0., 1.]);

        frame.publish(&input, &matrices, |at| {
            Some(([1., 0., 0., if at == 0 { 1. } else { 0. }], 0.))
        });
        assert_eq!(frame.batches[&7].instances[0].tint, [1., 0., 0., 1.]);
        assert!(frame.batches[&9].instances.is_empty());
        input[fx::IN_DRAWS] = 0.;
        frame.publish(&input, &matrices, |_| unreachable!());
        assert!(frame.batches.values().all(|b| b.instances.is_empty()));
    }
}
