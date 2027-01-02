//! The map's SunFlare sits at sky layer 0.5. Later layers, distant
//! scenery and the near scene cover its light in normal draw order.
use super::{bloom, buffer, Blend, Mesh, Pipeline, View, World, ADD, COLOR, DEPTH, SKY};
use crate::sun_host::{disc_aim, SunHost};
use bfe_content_native::loader::{self, MaterialKind};
use bfe_render::math::Frustum;
use wgpu::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod readback;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    aim: [f32; 4],
    disc: [f32; 4],
    rings: [[f32; 4]; 3],
    radii: [f32; 4],
    glare: [f32; 4],
    spike: [f32; 4],
}

pub(super) struct Frame {
    authored: [f64; 3],
    before: usize,
    params: Params,
    pub(super) visible: bool,
}

// map::world::append keeps all nonempty sky meshes, sorted by skyLayer.
// A model at exactly 0.5 sorts after the flare (GL material key 0).
fn before_flare(meshes: &[loader::Mesh]) -> usize {
    meshes
        .iter()
        .filter(|m| {
            m.material.kind == MaterialKind::Sky
                && m.geometry.vertices != 0
                && !m.geometry.indices.is_empty()
                && m.material.record["skyLayer"].as_f64().unwrap_or(0.) < 0.5
        })
        .count()
}

impl Frame {
    fn new(authored: [f64; 3], before: usize, picture: &[f64; 27]) -> Option<Self> {
        // SunHost::new has already resolved defaults, alpha, the copy
        // limit and the map's travel direction. Only sunRadii needs padding.
        let words = picture.map(|v| v as f32);
        if !words.iter().all(|v| v.is_finite()) {
            return None;
        }
        let row = |at: usize| std::array::from_fn(|i| words[at + i]);
        let [x, y, z] = authored.map(|v| v as f32);
        Some(Self {
            authored,
            before,
            visible: true,
            params: Params {
                aim: [x, y, z, 0.],
                disc: row(0),
                rings: [row(4), row(8), row(12)],
                radii: [words[16], words[17], words[18], 0.],
                glare: row(19),
                spike: row(23),
            },
        })
    }

    fn publish(&mut self, sunlight: [f64; 3], enhanced: bool) {
        let [x, y, z] = disc_aim(self.authored, sunlight, enhanced).map(|v| v as f32);
        self.params.aim = [x, y, z, f32::from(enhanced)];
        self.visible = true;
    }
}

impl World {
    pub(crate) fn admit_flare(&mut self, sun: &SunHost, input: &[f64], meshes: &[loader::Mesh]) {
        self.flare = sun
            .picture(input)
            .and_then(|(authored, picture)| Frame::new(authored, before_flare(meshes), picture));
    }

    // Modern frames skip SunHost::frame entirely. The live host already
    // accounts for the map-specific mod opt-out, independently of sky seams.
    pub(crate) fn set_flare(&mut self, view: &View, sun: Option<&SunHost>) {
        let Some(frame) = &mut self.flare else { return };
        match sun {
            Some(sun) => frame.publish(view.sun_direction(), sun.enhanced),
            None => frame.visible = false,
        }
    }
}

pub(super) struct Pipelines {
    layout: BindGroupLayout,
    variants: [RenderPipeline; 2],
}

impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sun flare material"),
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
        let pipeline = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("sun flare"),
            bind_group_layouts: &[Some(camera), Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sun flare"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("../camera.wgsl"), include_str!("flare.wgsl")).into(),
            ),
        });
        let add = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let variants = [COLOR, bloom::WIDE].map(|format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("sun flare"),
                layout: Some(&pipeline),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(ColorTargetState {
                            format,
                            blend: Some(BlendState {
                                color: add,
                                alpha: BlendComponent {
                                    src_factor: BlendFactor::Zero,
                                    ..add
                                },
                            }),
                            write_mask: ColorWrites::ALL,
                        }),
                        // Keep the underlying sky's unjittered motion.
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
        });
        Self { layout, variants }
    }
}

pub(super) struct Resident {
    visible: bool,
    before: usize,
    params: Params,
    data: Buffer,
    bind: BindGroup,
}

impl Resident {
    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        frame: Option<&Frame>,
    ) {
        let Some(frame) = frame.filter(|f| f.visible) else {
            if let Some(resident) = slot {
                resident.visible = false;
            }
            return;
        };
        if let Some(resident) = slot {
            resident.visible = true;
            resident.before = frame.before;
            if resident.params != frame.params {
                queue.write_buffer(&resident.data, 0, bytemuck::bytes_of(&frame.params));
                resident.params = frame.params;
            }
            return;
        }
        let data = buffer(
            device,
            "sun flare",
            bytemuck::bytes_of(&frame.params),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sun flare"),
            layout: &pipes.layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: data.as_entire_binding(),
            }],
        });
        *slot = Some(Self {
            visible: true,
            before: frame.before,
            params: frame.params,
            data,
            bind,
        });
    }
}

impl Pipeline {
    /// Draw once at the beginning of the first bank, even when a map has
    /// no dome. The ordered sky can contain both alpha and additive artwork.
    pub(super) fn draw_sky(
        &self,
        pass: &mut RenderPass<'_>,
        world: &super::Resident,
        wide: bool,
        frustum: &Frustum,
    ) -> usize {
        let format = usize::from(wide);
        let sun = world.flare.as_ref().filter(|f| f.visible);
        let draw_flare = |pass: &mut RenderPass<'_>| {
            let Some(flare) = sun else { return 0 };
            pass.set_pipeline(&self.flare.variants[format]);
            pass.set_bind_group(1, &flare.bind, &[]);
            pass.draw(0..4, 0..1);
            1
        };
        if let Some(draws) = self.draw_storm_sky(pass, world, wide, draw_flare) {
            return draws;
        }
        let sky = &world.meshes[0][SKY];
        let layers = |pass: &mut RenderPass<'_>, meshes: &[Mesh]| {
            let mut active = None;
            let mut draws = 0;
            for mesh in meshes {
                let style = if mesh.key.blend == Blend::Add {
                    ADD
                } else {
                    SKY
                };
                if active != Some(style) {
                    active = Some(style);
                    pass.set_pipeline(&self.pipelines[format][0][style]);
                }
                draws += usize::from(mesh.draw(pass, frustum));
            }
            draws
        };
        let Some(flare) = sun else {
            return layers(pass, sky);
        };
        let (dome, horizon) = sky.split_at(flare.before.min(sky.len()));
        let draws = layers(pass, dome) + draw_flare(pass);
        pass.set_bind_group(2, &world.shadows.receiver, &[]);
        pass.set_bind_group(3, world.lamps.group(&self.lamps), &[]);
        draws + layers(pass, horizon)
    }
}
