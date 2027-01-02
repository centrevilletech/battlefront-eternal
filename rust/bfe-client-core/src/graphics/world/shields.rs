//! Energy shields use the game's actual shells and contact history. Projection,
//! the inside test and face selection belong to the eye being rendered.
use super::{bloom, buffer, Materials, World, ADDITIVE, COLOR, DEPTH};
use crate::{
    graphics::primitive::attribute,
    online::shields::{Shields, Visible, BUBBLES},
    render_bridge::Bridge,
};
use bfe_render::actor_resources::Geometry;
use std::collections::HashMap;
use wgpu::*;

#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
#[repr(C)]
struct Params {
    center_time: [f32; 4],
    scale_birth: [f32; 4],
    color_map: [f32; 4],
    specular_enhanced: [f32; 4],
    direction_charge: [f32; 4],
    sunlight_flash: [f32; 4],
    fade: [f32; 4],
    impacts: [[f32; 4]; 6],
    contacts: [[f32; 4]; 3],
}

impl Params {
    fn from_shell(shell: &Visible) -> Self {
        let pack = |[x, y, z]: [f32; 3], w| [x, y, z, w];
        Self {
            center_time: pack(shell.center, shell.time),
            scale_birth: pack(shell.scale, shell.birth),
            color_map: pack(shell.color, f32::from(shell.image.is_some())),
            specular_enhanced: pack(shell.specular, f32::from(shell.enhanced)),
            direction_charge: pack(shell.direction, shell.charge),
            sunlight_flash: pack(shell.sunlight, shell.flash),
            fade: [shell.fade, 0., 0., 0.],
            impacts: shell.impacts,
            contacts: std::array::from_fn(|k| {
                let i = k * 2;
                [
                    shell.powers[i],
                    shell.blasts[i],
                    shell.powers[i + 1],
                    shell.blasts[i + 1],
                ]
            }),
        }
    }

    fn inside(&self, eye: &[f32]) -> bool {
        (0..3)
            .map(|i| {
                let d = (eye[i] - self.center_time[i]) / self.scale_birth[i];
                d * d
            })
            .sum::<f32>()
            < 1.
    }
}

struct Shape {
    vertices: Vec<[f32; 5]>,
    indices: Vec<u32>,
}

impl Shape {
    fn new(mesh: &Geometry) -> Result<Self, String> {
        let positions = attribute::<3>(mesh, "position").ok_or("missing shield positions")?;
        let uvs = attribute::<2>(mesh, "uv").ok_or("missing shield UVs")?;
        if positions.len() != mesh.facts.count
            || uvs.len() != mesh.facts.count
            || mesh.index.is_empty()
        {
            return Err("shield primitive has invalid attributes".into());
        }
        let vertices = positions
            .into_iter()
            .zip(uvs)
            .map(|([x, y, z], [u, v])| [x, y, z, u, v])
            .collect();
        Ok(Self {
            vertices,
            indices: mesh.index.clone(),
        })
    }
}

#[derive(Default)]
pub(super) struct Frame {
    pending: Option<[Shape; 2]>,
    admitted: bool,
    pub(super) shells: Vec<Visible>,
}

impl World {
    pub(crate) fn set_shields(&mut self, source: &Shields, bridge: &Bridge) -> Result<(), String> {
        let frame = &mut self.shields;
        frame.shells.clear();
        if !frame.admitted {
            let Some([field, aura]) = source.spheres() else {
                return Ok(());
            };
            let shape = |id| {
                Shape::new(
                    bridge
                        .actor_source_data(id)
                        .ok_or("missing shield source")?,
                )
            };
            frame.pending = Some([shape(field)?, shape(aura)?]);
            frame.admitted = true;
            frame.shells.reserve(BUBBLES);
        }
        source.visit(bridge, |shell| {
            if shell.fade > 0. && shell.scale.iter().all(|&s| s.is_finite() && s > 0.) {
                frame.shells.push(shell);
            }
        });
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_shields(&mut self, shells: Vec<Visible>) {
        use bfe_render::actor_resources::Record;
        let sphere = |width, height| {
            let record = Record {
                kind: "sphere".into(),
                radius: Some(1.),
                width_segments: Some(width),
                height_segments: Some(height),
                ..Default::default()
            };
            Shape::new(&Geometry::new(&record, &[], &[]).unwrap()).unwrap()
        };
        if !self.shields.admitted {
            self.shields.pending = Some([sphere(80, 48), sphere(48, 24)]);
            self.shields.admitted = true;
        }
        self.shields.shells = shells;
    }
}

pub(super) struct Pipelines {
    variants: [[RenderPipeline; 3]; 2],
    layout: BindGroupLayout,
    sampler: Sampler,
}

impl Pipelines {
    pub fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shield parameters and field texture"),
            entries: &[0, 1, 2].map(|binding| BindGroupLayoutEntry {
                binding,
                count: None,
                visibility: if binding == 0 {
                    ShaderStages::VERTEX_FRAGMENT
                } else {
                    ShaderStages::FRAGMENT
                },
                ty: match binding {
                    0 => BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    1 => BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    _ => BindingType::Sampler(SamplerBindingType::Filtering),
                },
            }),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("shield layout"),
            bind_group_layouts: &[Some(camera), Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("shield field and aura"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("../camera.wgsl"), include_str!("shields.wgsl")).into(),
            ),
        });
        let variants = [COLOR, bloom::WIDE].map(|format| {
            ["exterior", "interior", "aura"].map(|pass| {
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(pass),
                    layout: Some(&pipeline_layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some(if pass == "aura" { "veil" } else { "shell" }),
                        compilation_options: Default::default(),
                        buffers: &[Some(VertexBufferLayout {
                            array_stride: 20,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                        })],
                    },
                    primitive: PrimitiveState {
                        cull_mode: Some(if pass == "interior" {
                            Face::Front
                        } else {
                            Face::Back
                        }),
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
                        module: &module,
                        entry_point: Some(pass),
                        compilation_options: Default::default(),
                        targets: &[
                            Some(ColorTargetState {
                                format,
                                blend: Some(if pass == "aura" {
                                    ADDITIVE
                                } else {
                                    BlendState::ALPHA_BLENDING
                                }),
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
            })
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            variants,
            sampler,
        }
    }
}

struct Mesh {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
}

pub(super) struct Resident {
    meshes: [Mesh; 2],
    materials: HashMap<Option<usize>, BindGroup>,
    params: Buffer,
    values: Vec<Params>,
    draws: Vec<(Option<usize>, bool)>,
}

impl Resident {
    pub fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &mut Frame,
    ) -> Result<(), String> {
        if let Some(shapes) = frame.pending.take() {
            let meshes = shapes.map(|shape| Mesh {
                vertices: buffer(
                    device,
                    "shield sphere",
                    bytemuck::cast_slice(&shape.vertices),
                    BufferUsages::VERTEX,
                ),
                indices: buffer(
                    device,
                    "shield triangles",
                    bytemuck::cast_slice(&shape.indices),
                    BufferUsages::INDEX,
                ),
                count: shape.indices.len() as u32,
            });
            let params = device.create_buffer(&BufferDescriptor {
                label: Some("shield state"),
                size: (std::mem::size_of::<Params>() * BUBBLES) as BufferAddress,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            *slot = Some(Self {
                meshes,
                params,
                materials: HashMap::new(),
                values: Vec::with_capacity(BUBBLES),
                draws: Vec::with_capacity(BUBBLES),
            });
        }
        let Some(gpu) = slot else {
            return Ok(());
        };
        if frame.shells.len() > BUBBLES {
            return Err("shield publication exceeds reserved shell slots".into());
        }
        gpu.values.clear();
        gpu.draws.clear();
        for shell in &frame.shells {
            gpu.materials.entry(shell.image).or_insert_with(|| {
                let image = shell
                    .image
                    .and_then(|i| materials.images.get(i))
                    .unwrap_or(&materials.white);
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("shield material"),
                    layout: &pipes.layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: gpu.params.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::TextureView(image),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::Sampler(&pipes.sampler),
                        },
                    ],
                })
            });
            gpu.values.push(Params::from_shell(shell));
            gpu.draws.push((shell.image, shell.aura));
        }
        if !gpu.values.is_empty() {
            queue.write_buffer(&gpu.params, 0, bytemuck::cast_slice(&gpu.values));
        }
        Ok(())
    }

    pub(super) fn emit(&self, list: &mut super::order::List, camera: &[f32]) {
        for (i, value) in self.values.iter().enumerate() {
            let [x, y, z, _] = value.center_time;
            list.shell([x, y, z], i, false);
            if self.draws[i].1 && !value.inside(&camera[32..35]) {
                list.shell([x, y, z], i, true);
            }
        }
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        camera: &[f32],
        i: usize,
        aura: bool,
    ) -> usize {
        let variants = &pipes.variants[usize::from(wide)];
        let inside = self.values[i].inside(&camera[32..35]);
        let mesh = &self.meshes[usize::from(aura)];
        pass.set_pipeline(&variants[if aura { 2 } else { usize::from(inside) }]);
        pass.set_bind_group(1, &self.materials[&self.draws[i].0], &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.count, 0, i as u32..i as u32 + 1);
        1
    }
}
