//! Sun depth is generated once per simulation pose. Both eyes sample the
//! same fitted cascades and the same texel-snapped windows.
mod fit;
mod opaque;
mod placed;
mod rooms;
pub(super) use opaque::Opaque;
use super::{geometry, Resident, DEPTH, SOLID};
use crate::{scene::View, shadows::RegionalShadow};
use bfe_render::{core::UNIT_SHADOW_MAPS, shader, shadow::UNIT_MAP_DIVISOR};
use bfe_render::cameras::layout::shader_frame as frame;
use three::Vector3;
use wgpu::{util::DeviceExt, *};

const MAX: usize = 4;

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) struct Quality {
    edge: u32,
    count: u32,
    units: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Receiver {
    matrix: [[f32; 16]; MAX],
    settings: [f32; 4],
    ground_reach: [f32; 4],
    depth: [f32; 4],
    ends: [f32; MAX],
    planes: [[[f32; 4]; 3]; MAX],
}

// Mirrors the caster projection in sun.wgsl. Clipping in light-local space
// keeps the roof outside an interior light from shadowing the entire room.
#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct Projection {
    matrix: [f32; 16],
    inverse: [f32; 16],
    extent: [f32; 4],
}

impl Projection {
    fn regional(light: &RegionalShadow) -> Self {
        let volume = light.volume;
        // Same doorway allowance as static_depth::Region.
        let [x, y, z] = volume.half;
        let extent = match volume.radius {
            Some(r) => [r + 4., 0., 0., 2.],
            None => [x + 4., y + 4., z + 4., 1.],
        };
        Self {
            inverse: volume.inverse.map(|v| v as f32),
            extent: extent.map(|v| v as f32),
            ..Default::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Sun {
    quality: Quality,
    windows: fit::Windows,
    placed: placed::Placed,
    regions: Vec<bfe_render::static_depth::Region>,
    active_room: Option<usize>,
    uniforms: Receiver,
    projection: Projection,
    lights: Option<Box<[f32; shader::LIGHT2_FLOATS]>>,
    revision: u32,
}

impl super::World {
    pub(crate) fn set_shadow_views(&mut self, eyes: Option<&[View; 2]>, space: bool) {
        self.sun.windows.views(eyes, space);
    }
}

impl Sun {
    pub(super) fn set_ground_reach(&mut self, reach: Option<[f64; 4]>) {
        self.uniforms.ground_reach = reach.unwrap_or_default().map(|v| v as f32);
    }

    pub(super) fn far_terrain(&self, reduced: bool) -> super::terrain::Far {
        super::terrain::Far {
            reduced,
            ground_end: self.uniforms.ground_reach[3],
            authored_start: self.lights.as_ref().map_or(0., |data| data[shader::LIGHT2_LOCAL_META + 2]),
        }
    }

    pub(super) fn counts(&self) -> [usize; 3] {
        self.lights.as_ref().map_or([0; 3], |data| [
            data[shader::LIGHT2_META] as usize,
            data[shader::LIGHT2_LOCAL_META] as usize,
            data[shader::LIGHT2_META + 2] as usize,
        ])
    }

    pub(super) fn near_fog(&self) -> Option<[f32; 4]> {
        self.lights.as_ref().filter(|data| data[shader::LIGHT2_NEAR_FOG_COLOR + 3] > 0.5)
            .map(|data| std::array::from_fn(|i| data[shader::LIGHT2_NEAR_FOG_RANGE + i]))
    }

    pub(super) fn omit_near_fog(&mut self) {
        if let Some(data) = &mut self.lights {
            data[shader::LIGHT2_NEAR_FOG_COLOR + 3] = 0.;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    fn set_lights(&mut self, lights: Option<&[f64; shader::LIGHT2_FLOATS]>, slot: Option<usize>) {
        // Most worlds fit the entire light bank. Reuse its GPU upload until
        // the scene repacks a large map or changes the active shadow light.
        let Some(lights) = lights else {
            if self.lights.take().is_some() {
                self.revision = self.revision.wrapping_add(1);
            }
            return;
        };
        let mut changed = self.lights.is_none();
        let data = self
            .lights
            .get_or_insert_with(|| Box::new([0.; shader::LIGHT2_FLOATS]));
        for (i, (out, &v)) in data.iter_mut().zip(lights).enumerate() {
            let value = if i == shader::LIGHT2_META + 2 {
                slot.map_or(0., |s| (s + 1) as f32)
            } else {
                v as f32
            };
            changed |= *out != value;
            *out = value;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn update(
        &mut self,
        view: &View,
        count: usize,
        edge: usize,
        region: Option<&RegionalShadow>,
        lights: Option<&[f64; shader::LIGHT2_FLOATS]>,
    ) {
        let count = count.min(MAX);
        let mut direction = Vector3::default();
        let mut eye = Vector3::default();
        let strength = view.values[frame::SHADOW_STRENGTH].clamp(0., 1.);
        if let Some(region) = region {
            direction.from_array(&region.direction, 0);
        } else {
            direction.from_array(&view.values, frame::SUN_DIRECTION);
        }
        eye.from_array(&view.values, frame::EYE);
        if count == 0
            || edge == 0
            || strength <= 0.
            || direction.length_sq() < 1e-8
            || !direction.length_sq().is_finite()
            || !eye.length_sq().is_finite()
            || !strength.is_finite()
        {
            self.disable(lights);
            return;
        }
        // Apply the same pole handling as Shadows::publish for a vertical
        // hangar light. Outdoor directions follow the common look-at math.
        if region.is_some() && direction.x.hypot(direction.z) < 1e-4 {
            direction.z = 1e-3;
        }
        direction.normalize();
        self.quality = Quality {
            edge: edge as u32,
            count: count as u32,
            units: if lights.is_some() {
                count.min(UNIT_SHADOW_MAPS) as u32
            } else {
                0
            },
        };
        self.uniforms.settings = [
            count as f32,
            strength as f32,
            1. / edge as f32,
            self.quality.units as f32,
        ];
        let slot = region.map(|r| r.slot);
        if !self
            .windows
            .fit(view, direction, slot, self.quality, &mut self.uniforms)
        {
            self.disable(lights);
            return;
        }
        self.set_lights(lights, slot);
        self.projection = region.map(Projection::regional).unwrap_or_default();
        self.active_room = region.and_then(|r| self.room(&r.volume));
    }

    fn disable(&mut self, lights: Option<&[f64; shader::LIGHT2_FLOATS]>) {
        self.quality = Quality::default();
        self.uniforms.settings = [0.; 4];
        self.projection = Projection::default();
        self.active_room = None;
        self.windows.invalidate();
        self.set_lights(lights, None);
    }
}

pub(super) fn receiver_layout(device: &Device) -> BindGroupLayout {
    let uniform = BindingType::Buffer {
        ty: BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let depth = BindingType::Texture {
        sample_type: TextureSampleType::Depth,
        view_dimension: TextureViewDimension::D2Array,
        multisampled: false,
    };
    let bindings = [
        uniform,
        depth,
        BindingType::Sampler(SamplerBindingType::Comparison),
        uniform,
        depth,
        uniform,
        BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: false },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        BindingType::Sampler(SamplerBindingType::NonFiltering),
    ];
    let entries: [_; 8] = std::array::from_fn(|i| BindGroupLayoutEntry {
        binding: i as u32,
        visibility: if i == 5 {
            ShaderStages::VERTEX
        } else {
            ShaderStages::FRAGMENT
        },
        ty: bindings[i],
        count: None,
    });
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("sun shadow inputs"),
        entries: &entries,
    })
}

pub(super) fn pipeline(
    device: &Device,
    camera: &BindGroupLayout,
    materials: &BindGroupLayout,
) -> (RenderPipeline, [RenderPipeline; 3]) {
    let module = device.create_shader_module(include_wgsl!("sun.wgsl"));
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sun depth layout"),
        bind_group_layouts: &[Some(camera), Some(materials)],
        immediate_size: 0,
    });
    let mut desc = RenderPipelineDescriptor {
        label: Some("sun depth including cutouts"),
        layout: Some(&layout),
        vertex: VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &geometry(false)[..2],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    };
    let caster = device.create_render_pipeline(&desc);
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("opaque sun depth layout"),
        bind_group_layouts: &[Some(camera)],
        immediate_size: 0,
    });
    let positions = [Some(VertexBufferLayout {
        array_stride: std::mem::size_of::<super::Vertex>() as BufferAddress,
        step_mode: VertexStepMode::Vertex,
        attributes: &super::MESH_ATTRIBUTES[..1],
    })];
    desc.label = Some("opaque sun depth");
    desc.layout = Some(&layout);
    desc.vertex.entry_point = Some("opaque");
    desc.vertex.buffers = &positions;
    desc.fragment = None;
    let opaque = opaque::CULL.map(|cull_mode| {
        desc.primitive.cull_mode = cull_mode;
        device.create_render_pipeline(&desc)
    });
    (caster, opaque)
}

struct Layer {
    depth: TextureView,
    units: Option<TextureView>,
    camera: CasterView,
    regional: Option<CasterView>,
}

// Static triangles and model bounds are admitted as a whole. Animated
// cards and independent previews can still use the shader volume clip.
// Both views use the same matrix and depth attachment.
struct CasterView {
    buffer: Buffer,
    group: BindGroup,
    last: Projection,
}

impl CasterView {
    fn new(device: &Device, layout: &BindGroupLayout) -> Self {
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("shadow projection"),
            size: std::mem::size_of::<Projection>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow projection"),
            layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        Self {
            buffer,
            group,
            last: Projection::default(),
        }
    }

    fn write(&mut self, queue: &Queue, projection: Projection) {
        if projection != self.last {
            queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&projection));
            self.last = projection;
        }
    }
}

fn depth_pass<'a>(
    encoder: &'a mut CommandEncoder,
    view: &TextureView,
    include_world: bool,
    index: usize,
) -> RenderPass<'a> {
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(if include_world {
            "sun cascade"
        } else {
            "moving casters only"
        }),
        color_attachments: &[],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(1.),
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    });
    if !include_world && index == 2 {
        let edge = (view.texture().width() / 2).max(1) as f32;
        pass.set_viewport(0., 0., edge, edge, 0., 1.);
    }
    pass
}

pub(super) struct Maps {
    quality: Quality,
    uploaded: Receiver,
    layers: Vec<Layer>,
    sources: Option<placed::Sources>,
    props: Vec<placed::Caster>,
    statics: rooms::Room,
    rooms: Vec<rooms::Room>,
    revision: u32,
    pub receiver: BindGroup,
    pub inputs: Inputs,
}

pub(super) struct Inputs {
    uniforms: Buffer,
    lights: Buffer,
    tree_groups: Buffer,
    view: TextureView,
    unit_view: TextureView,
    compare: Sampler,
    taps: Sampler,
}

impl Inputs {
    pub fn bind(&self, device: &Device, layout: &BindGroupLayout, far: &TextureView) -> BindGroup {
        let resources = [
            self.uniforms.as_entire_binding(),
            BindingResource::TextureView(&self.view),
            BindingResource::Sampler(&self.compare),
            self.lights.as_entire_binding(),
            BindingResource::TextureView(&self.unit_view),
            self.tree_groups.as_entire_binding(),
            BindingResource::TextureView(far),
            BindingResource::Sampler(&self.taps),
        ];
        let entries: [_; 8] = std::array::from_fn(|i| BindGroupEntry {
            binding: i as u32,
            resource: resources[i].clone(),
        });
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("world lighting and horizon"),
            layout,
            entries: &entries,
        })
    }
}

impl Maps {
    pub fn new(device: &Device, pipeline: &super::Pipeline, sun: &Sun) -> Self {
        Self::allocate(
            device,
            &pipeline.caster.get_bind_group_layout(0),
            &pipeline.receiver,
            sun,
        )
    }

    fn allocate(
        device: &Device,
        camera_layout: &BindGroupLayout,
        receiver_layout: &BindGroupLayout,
        sun: &Sun,
    ) -> Self {
        let quality = sun.quality;
        let uniform = |size| {
            device.create_buffer(&BufferDescriptor {
                label: Some("sun transforms"),
                size,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        // The disabled binding costs one depth texel. No shadow pass runs.
        let array = |label, edge: u32, count: u32| {
            device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width: edge.max(1),
                    height: edge.max(1),
                    depth_or_array_layers: count.max(1),
                },
                format: DEPTH,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let depth = array("sun cascades", quality.edge, quality.count);
        let units = array(
            "moving casters",
            if quality.units == 0 {
                1
            } else {
                quality.edge / UNIT_MAP_DIVISOR as u32
            },
            quality.units,
        );
        let all_layers = |tex: &Texture| {
            tex.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let view = all_layers(&depth);
        let unit_view = all_layers(&units);
        let compare = device.create_sampler(&SamplerDescriptor {
            label: Some("filtered sunlight"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            compare: Some(CompareFunction::LessEqual),
            ..Default::default()
        });
        // The terrain boundary is active even when shadows are disabled.
        let uniforms = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("map projections and terrain boundary"),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            contents: bytemuck::bytes_of(&sun.uniforms),
        });
        let tree_groups = uniform(std::mem::size_of::<[f32; 12]>() as BufferAddress);
        let lights = uniform(std::mem::size_of::<[f32; shader::LIGHT2_FLOATS]>() as BufferAddress);
        let taps = device.create_sampler(&SamplerDescriptor {
            label: Some("sun receiver plane taps"),
            ..Default::default()
        });
        let inputs = Inputs {
            uniforms,
            view,
            unit_view,
            compare,
            taps,
            lights,
            tree_groups,
        };
        let receiver = inputs.bind(
            device,
            receiver_layout,
            &super::horizon::Snapshot::empty(device),
        );
        let layers = (0..quality.count)
            .map(|index| {
                let single = |tex: &Texture| {
                    tex.create_view(&TextureViewDescriptor {
                        base_array_layer: index,
                        array_layer_count: Some(1),
                        dimension: Some(TextureViewDimension::D2),
                        ..Default::default()
                    })
                };
                Layer {
                    depth: single(&depth),
                    units: (index < quality.units).then(|| single(&units)),
                    camera: CasterView::new(device, camera_layout),
                    regional: None,
                }
            })
            .collect();
        Self {
            quality,
            uploaded: sun.uniforms,
            layers,
            sources: None,
            props: Vec::new(),
            statics: Default::default(),
            rooms: sun.regions.iter().map(|_| rooms::Room::default()).collect(),
            inputs,
            revision: 0,
            receiver,
        }
    }

    pub fn draw(
        device: &Device,
        queue: &Queue,
        pipeline: &super::Pipeline,
        world: &mut Resident,
        sun: &Sun,
    ) {
        if world.shadows.quality != sun.quality {
            let mut next = Self::new(device, pipeline, sun);
            // Mesh indices and room ranges follow the resident geometry
            // across changes of resolution and quality, including Off.
            next.sources = world.shadows.sources.take();
            next.statics = std::mem::take(&mut world.shadows.statics);
            next.rooms = std::mem::take(&mut world.shadows.rooms);
            world.shadows = next;
        }
        let inputs = &world.shadows.inputs;
        world.foliage.write_groups(queue, &inputs.tree_groups);
        if world.shadows.revision != sun.revision {
            if let Some(data) = sun.lights.as_deref() {
                queue.write_buffer(&inputs.lights, 0, bytemuck::cast_slice(data));
            } else {
                queue.write_buffer(&inputs.lights, 0, &[0; shader::LIGHT2_FLOATS * 4]);
            }
            world.shadows.revision = sun.revision;
        }
        if world.shadows.uploaded != sun.uniforms {
            queue.write_buffer(&inputs.uniforms, 0, bytemuck::bytes_of(&sun.uniforms));
            world.shadows.uploaded = sun.uniforms;
        }
        if sun.quality.count == 0 {
            return;
        }
        sun.placed.prepare(world, device, pipeline);
        let room = sun.active_room.and_then(|id| world.shadows.rooms.get(id));
        let regional = sun.projection.extent[3] != 0.;
        let clip_static = regional && room.is_none();
        let statics = room.or_else(|| sun.placed.selected().then_some(&world.shadows.statics));
        let clip_cards = regional && world.foliage.active();
        for (layer, &matrix) in world.shadows.layers.iter_mut().zip(&sun.uniforms.matrix) {
            layer.camera.write(
                queue,
                Projection {
                    matrix,
                    ..Default::default()
                },
            );
            if clip_static || clip_cards {
                layer
                    .regional
                    .get_or_insert_with(|| {
                        CasterView::new(device, &pipeline.caster.get_bind_group_layout(0))
                    })
                    .write(
                        queue,
                        Projection {
                            matrix,
                            ..sun.projection
                        },
                    );
            }
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        for (index, layer) in world.shadows.layers.iter().enumerate() {
            let clipped = layer.regional.as_ref().unwrap_or(&layer.camera);
            let frustum = super::visibility::shadow(&sun.uniforms.matrix[index]);
            for prop in &mut world.shadows.props {
                prop.cull(&world.meshes[1], &frustum);
            }
            let mut draw = |view: &TextureView, include_world| {
                let mut pass = depth_pass(&mut encoder, view, include_world, index);
                pass.set_pipeline(&pipeline.caster);
                let camera = if include_world && clip_static {
                    clipped
                } else {
                    &layer.camera
                };
                pass.set_bind_group(0, &camera.group, &[]);
                if include_world {
                    let meshes = &world.meshes[1][SOLID];
                    if let Some(statics) = statics {
                        statics.draw(&mut pass, meshes, &frustum, pipeline, clip_static);
                    } else {
                        // Independent previews have no scenery records.
                        for mesh in meshes {
                            if mesh.key.casts_shadow() {
                                mesh.draw(&mut pass, &frustum);
                            }
                        }
                    }
                    if clip_static {
                        pass.set_bind_group(0, &layer.camera.group, &[]);
                    }
                }
                sun.placed.draw(world, &mut pass);
                opaque::draw_actors(&mut pass, world, pipeline);
                if include_world {
                    if clip_cards {
                        pass.set_bind_group(0, &clipped.group, &[]);
                    }
                    world.foliage.cast(&mut pass, &pipeline.foliage);
                }
            };
            draw(&layer.depth, true);
            if let Some(units) = &layer.units {
                draw(units, false);
            }
        }
        queue.submit([encoder.finish()]);
    }
}

#[cfg(test)]
mod readback;
#[cfg(test)]
mod tests;
