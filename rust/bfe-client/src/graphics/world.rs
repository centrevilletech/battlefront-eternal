//! Independent wgpu geometry submission. The game publishes one pose per
//! simulation frame. Replaying it with a new camera does not step the game.
mod arcs;
mod atmosphere;
mod audit;
mod cables;
mod destruction;
mod distortion;
mod effects;
pub(super) use effects::Layers;
mod far;
mod flare;
mod foliage;
mod foreground;
mod fountains;
mod holograms;
mod horizon;
mod jetpacks;
mod msaa;
mod occlusion;
pub(super) mod lamps;
pub(super) mod ocean;
mod opaque;
pub(super) mod order;
mod passes;
pub(super) mod placements;
mod reactive;
mod shafts;
mod shields;
pub(crate) mod shock;
mod sniper;
mod storm;
mod sun;
mod terrain;
pub(super) mod traffic;
mod visibility;
mod water;
mod weather;
pub(super) use destruction::heat;
use super::{
    actors::Actors,
    bloom, particles,
    map::{Blend, Map, Vertex},
    materials::{self, Key, Materials, COLOR},
};
use crate::scene::View;
use bfe_presentation::cameras::lens::Arms;
use std::ops::Range;
use wgpu::{util::DeviceExt, *};

pub(super) const DEPTH: TextureFormat = TextureFormat::Depth32Float;
const BACKGROUND: Color = Color { r: 0.04, g: 0.06, b: 0.09, a: 1. };
const IDENTITY: [f32; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

pub(super) struct Target {
    pub color: Texture,
    pub view: TextureView,
    pub depth: TextureView,
    pub motion: TextureView,
    reactive: Option<reactive::Mask>,
    foreground: std::cell::OnceCell<TextureView>,
    foreground_input: std::cell::OnceCell<BindGroup>,
    opaque_depth: std::cell::OnceCell<TextureView>,
    particle_depth: std::cell::OnceCell<BindGroup>,
    // Metal can sample the read-only depth attachment directly. On Vulkan
    // wgpu 30 emits a store for that attachment but only orders reads,
    // racing the shader and the next pass. Use the opaque copy there.
    pub(super) direct_particle_depth: Option<std::cell::OnceCell<BindGroup>>,
    water: std::cell::RefCell<Option<water::Copy>>,
    fountains: std::cell::RefCell<Option<fountains::Copy>>,
    horizon: std::cell::RefCell<Option<horizon::Snapshot>>,
    occlusion: std::cell::RefCell<Option<occlusion::Images>>,
    distant: std::cell::RefCell<Option<far::Scaled>>,
    samples: std::cell::RefCell<Option<msaa::Images>>,
    pub(super) bloom: std::cell::RefCell<Option<bloom::Chain>>,
    pub(super) post_view: bloom::View,
    distortion: std::cell::RefCell<distortion::Cache>,
    steam: std::cell::OnceCell<atmosphere::SteamTarget>,
    order: std::cell::RefCell<order::List>,
}
impl Target {
    pub fn new(device: &Device, size: [u32; 2]) -> Self {
        let color = materials::texture(
            device,
            "world color",
            size,
            COLOR,
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            1,
        );
        let depth = materials::texture(
            device,
            "world depth",
            size,
            DEPTH,
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            1,
        );
        let motion = materials::texture(
            device,
            "world motion",
            size,
            TextureFormat::Rg16Float,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            1,
        );
        Self {
            view: color.create_view(&Default::default()),
            color,
            depth: depth.create_view(&Default::default()),
            motion: motion.create_view(&Default::default()),
            reactive: None,
            foreground: Default::default(),
            foreground_input: Default::default(),
            opaque_depth: Default::default(),
            particle_depth: Default::default(),
            direct_particle_depth: (device.adapter_info().backend == Backend::Metal)
                .then(std::cell::OnceCell::new),
            water: Default::default(),
            fountains: Default::default(),
            horizon: Default::default(),
            occlusion: Default::default(),
            distant: Default::default(),
            samples: Default::default(),
            bloom: Default::default(),
            post_view: Default::default(),
            distortion: Default::default(),
            steam: Default::default(),
            order: Default::default(),
        }
    }

    // Water and any translucent pass that can write depth need a snapshot
    // of the opaque bank. Metal can skip it for simple particle passes.
    fn sampled_depth(&self, device: &Device) -> &TextureView {
        self.opaque_depth.get_or_init(|| {
            materials::texture(
                device,
                "opaque depth",
                [self.color.width(), self.color.height()],
                DEPTH,
                TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                1,
            )
            .create_view(&Default::default())
        })
    }

    pub fn resize(&mut self, device: &Device, size: [u32; 2]) {
        if size != [self.color.width(), self.color.height()] {
            *self = Self::new(device, size);
        }
    }
}

pub(super) struct Sample<'a> {
    pub view: &'a View,
    pub previous: &'a View,
    pub offset: [f32; 3],
    pub headset: bool,
}

pub(super) struct Pipeline {
    lamps: lamps::Bindings,
    foreground: std::cell::OnceCell<RenderPipeline>,
    reactive: [std::cell::OnceCell<RenderPipeline>; 2],
    occlusion: std::cell::OnceCell<occlusion::Pipelines>,
    distant: far::Pipelines,
    sampling: msaa::Programs,
    opaque: opaque::Programs,
    pub(super) timing: super::timing::Timing,
    frames: [(Buffer, BindGroup); 3],
    caster: RenderPipeline,
    opaque_caster: [RenderPipeline; 3],
    materials: BindGroupLayout,
    receiver: BindGroupLayout,
    pipelines: [[[RenderPipeline; 4]; 2]; 2],
    bloom: bloom::Pipelines,
    particles: particles::Pipelines,
    water: water::Pipelines,
    ocean: ocean::Pipelines,
    storm: storm::Pipelines,
    traffic: traffic::Pipelines,
    weather: weather::Pipelines,
    holograms: holograms::Pipelines,
    shields: shields::Pipelines,
    arcs: arcs::Pipelines,
    shock: shock::Pipelines,
    atmosphere: atmosphere::Pipelines,
    flare: flare::Pipelines,
    foliage: foliage::Pipelines,
    fountains: fountains::Pipelines,
    distortion: distortion::Pipelines,
    destruction: destruction::Pipelines,
    jetpacks: jetpacks::Pipelines,
    sniper: sniper::Pipelines,
    cables: [RenderPipeline; 2],
}

const SKY: usize = 0;
const SOLID: usize = 1;
const ALPHA: usize = 2;
const ADD: usize = 3;

pub(super) const ADDITIVE: BlendState = BlendState {
    color: BlendComponent {
        src_factor: BlendFactor::SrcAlpha,
        dst_factor: BlendFactor::One,
        operation: BlendOperation::Add,
    },
    alpha: BlendComponent::OVER,
};

fn phase(key: Key) -> usize {
    if key.sky {
        return SKY;
    }
    match key.blend {
        Blend::Opaque | Blend::Cutout => SOLID,
        Blend::Alpha => ALPHA,
        Blend::Add => ADD,
    }
}

const MESH_ATTRIBUTES: [VertexAttribute; 6] = vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2, 3 => Float32x4, 4 => Unorm8x4, 5 => Unorm8x4];
const MATRIX_ATTRIBUTES: [VertexAttribute; 8] = vertex_attr_array![
    6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4,
    10 => Float32x4, 11 => Float32x4, 12 => Float32x4, 13 => Float32x4
];
const MOTION_ATTRIBUTES: [VertexAttribute; 1] = vertex_attr_array![10 => Float32x3];

fn geometry(animated: bool) -> [Option<VertexBufferLayout<'static>>; 3] {
    [
        Some(VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as _,
            step_mode: VertexStepMode::Vertex,
            attributes: &MESH_ATTRIBUTES,
        }),
        Some(if animated {
            heat::LAYOUT
        } else {
            VertexBufferLayout {
                array_stride: std::mem::size_of::<placements::Instance>() as _,
                step_mode: VertexStepMode::Instance,
                attributes: &MATRIX_ATTRIBUTES,
            }
        }),
        animated.then_some(VertexBufferLayout {
            array_stride: 12,
            step_mode: VertexStepMode::Vertex,
            attributes: &MOTION_ATTRIBUTES,
        }),
    ]
}

struct GeometryPass {
    animated: usize,
    phase: usize,
    samples: u32,
    opaque: Option<opaque::Solid>,
}

fn geometry_pipeline(
    device: &Device,
    layout: &PipelineLayout,
    module: &ShaderModule,
    format: TextureFormat,
    pass: GeometryPass,
) -> RenderPipeline {
    let GeometryPass { animated, phase: i, samples, opaque } = pass;
    let blend = match i {
        // Near actors can dissolve into the already drawn background.
        SOLID if animated == 0 || samples > 1 => None,
        ADD => Some(ADDITIVE),
        _ => Some(BlendState::ALPHA_BLENDING),
    };
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(["sky", "solid and cutout", "translucent", "additive"][i]),
        layout: Some(layout),
        vertex: VertexState {
            module,
            entry_point: Some(if animated == 0 { "vertex" } else { "actor" }),
            compilation_options: Default::default(),
            buffers: &geometry(animated != 0),
        },
        primitive: PrimitiveState {
            cull_mode: opaque.and_then(opaque::Solid::cull),
            ..Default::default()
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(i == SOLID),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: MultisampleState { count: samples, alpha_to_coverage_enabled: samples > 1, ..Default::default() },
        fragment: Some(FragmentState {
            module,
            entry_point: Some(if i == SKY { "sky_fragment" } else { "fragment" }),
            compilation_options: PipelineCompilationOptions {
                constants: &[
                    ("coverage_test", f64::from(samples > 1)),
                    ("actor_heat", f64::from(animated == 1)),
                    ("opaque_near", f64::from(opaque.is_some())),
                    ("plain_model", f64::from(animated == 1 || opaque.is_some_and(|o| !o.ground))),
                ],
                ..Default::default()
            },
            targets: &[
                Some(ColorTargetState {
                    format,
                    blend,
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: TextureFormat::Rg16Float,
                    blend: None,
                    write_mask: if i == SOLID || i == SKY {
                        ColorWrites::ALL
                    } else {
                        ColorWrites::empty()
                    },
                }),
            ],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Pipeline {
    pub fn new(device: &Device) -> Self {
        let material_layout = materials::layout(device);
        let camera_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("world camera layout"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                count: None,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        });
        let frames = std::array::from_fn(|_| {
            let camera = device.create_buffer(&BufferDescriptor {
                label: Some("world camera"),
                size: std::mem::size_of::<[f32; 244]>() as _,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let frame = device.create_bind_group(&BindGroupDescriptor {
                label: Some("world camera"),
                layout: &camera_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                }],
            });
            (camera, frame)
        });
        let (caster, opaque_caster) = sun::pipeline(device, &camera_layout, &material_layout);
        let receiver = sun::receiver_layout(device);
        let lamps = lamps::Bindings::new(device);
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("world layout"),
            bind_group_layouts: &[
                Some(&camera_layout),
                Some(&material_layout),
                Some(&receiver),
                Some(&lamps.layout),
            ],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("world"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("camera.wgsl"),
                    include_str!("world/foliage/mask.wgsl"),
                    include_str!("world/sun/receiver.wgsl"),
                    include_str!("world/lighting.wgsl"),
                    include_str!("world/lamps.wgsl"),
                    include_str!("world.wgsl"),
                    include_str!("world/destruction/heat.wgsl"),
                    include_str!("world/terrain.wgsl")
                )
                .into(),
            ),
        });
        let pipelines = [COLOR, bloom::WIDE].map(|format| {
            std::array::from_fn(|animated| {
                std::array::from_fn(|phase| {
                    geometry_pipeline(device, &layout, &module, format, GeometryPass {
                        animated, phase, samples: 1, opaque: None,
                    })
                })
            })
        });
        let opaque = opaque::Programs::new(&layout, &module);
        let sampling = msaa::Programs::new(device, layout, module);
        let particles = particles::Pipelines::new(device, &camera_layout, &material_layout);
        Self {
            holograms: holograms::Pipelines::new(device, &camera_layout),
            shields: shields::Pipelines::new(device, &camera_layout),
            arcs: arcs::Pipelines::new(device, &camera_layout, &particles.depth, &material_layout),
            shock: shock::Pipelines::new(&camera_layout),
            atmosphere: atmosphere::Pipelines::new(device, &camera_layout, &particles.depth, &material_layout),
            flare: flare::Pipelines::new(device, &camera_layout),
            foliage: foliage::Pipelines::new(device, &camera_layout, &material_layout),
            fountains: fountains::Pipelines::new(device, &camera_layout),
            distortion: distortion::Pipelines::new(device, &camera_layout),
            destruction: destruction::Pipelines::new(device, &camera_layout, &particles.depth),
            jetpacks: jetpacks::Pipelines::new(device, &camera_layout, &particles.depth),
            sniper: sniper::Pipelines::new(device, &camera_layout, &particles.depth),
            cables: cables::pipelines(device, &camera_layout),
            weather: weather::Pipelines::new(device, &camera_layout, &particles.depth),
            ocean: ocean::Pipelines::new(&camera_layout, &particles.depth),
            storm: storm::Pipelines::new(device, &camera_layout, &material_layout),
            traffic: traffic::Pipelines::new(&camera_layout, &material_layout),
            particles,
            water: water::Pipelines::new(device, &camera_layout),
            bloom: bloom::Pipelines::new(device),
            frames,
            caster,
            opaque_caster,
            materials: material_layout,
            receiver,
            lamps,
            pipelines,
            distant: Default::default(),
            foreground: Default::default(),
            occlusion: Default::default(),
            reactive: Default::default(),
            sampling,
            opaque,
            timing: super::timing::Timing::new(device),
        }
    }

    #[cfg(test)]
    pub fn draw(
        &self,
        device: &Device,
        queue: &Queue,
        world: &Resident,
        view: &View,
        target: &Target,
    ) -> usize {
        let (encoder, draws) = self.encode(
            device,
            queue,
            world,
            Sample {
                view,
                previous: view,
                offset: [0.; 3],
                headset: true,
            },
            target,
        );
        queue.submit([encoder.finish()]);
        draws
    }
}

struct Mesh {
    group: Option<usize>,
    opaque: Option<opaque::Solid>,
    near: bool,
    far: bool,
    vertices: Buffer,
    instances: Buffer,
    indices: Buffer,
    count: u32,
    reduced: Option<(Buffer, u32)>,
    cells: Option<Box<terrain::Levels>>,
    placements: visibility::Placements,
    material: order::Faces,
    order: order::Scenery,
    key: Key,
}
impl Mesh {
    fn draw(&self, pass: &mut RenderPass<'_>, frustum: &bfe_render::math::Frustum) -> bool {
        self.draw_level(pass, frustum, None, None) != 0
    }
    fn draw_level(
        &self,
        pass: &mut RenderPass<'_>,
        frustum: &bfe_render::math::Frustum,
        far: Option<terrain::Far>,
        camera: Option<&[f32; 244]>,
    ) -> usize {
        let Some(range) = self.placements.visible(frustum) else {
            return 0;
        };
        let reduced = far.is_some_and(|ground| ground.reduced);
        let (indices, count) = self.reduced.as_ref().filter(|_| reduced)
            .map_or((&self.indices, self.count), |(buffer, count)| (buffer, *count));
        // A large bucket can cross the frustum even when none of its
        // occupied cells do. Bind once, at the first surviving run.
        let mut bound = false;
        let mut draw = |span| {
            if !bound {
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.set_vertex_buffer(1, self.instances.slice(..));
                pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
                pass.set_bind_group(1, &self.material.front, &[]);
                bound = true;
            }
            pass.draw_indexed(span, 0, range.clone());
        };
        if let (Some(cells), Some(camera)) = (self.cells.as_ref(), camera) {
            let level = usize::from(reduced && self.reduced.is_some());
            let Some(ranges) = cells.visible(level, frustum, camera) else { return 0 };
            if !ranges.is_empty() {
                return terrain::runs(ranges, frustum, camera, far, draw);
            }
        }
        draw(0..count);
        1
    }
}
type ActorDraw = (Range<u32>, BindGroup, u32);
type DrawList = [Vec<ActorDraw>; 4];

#[derive(Default, Clone, Copy)]
pub(crate) struct Options {
    pub occlusion: Option<crate::look::Occlusion>,
    pub bump: bool,
    pub terrain_detail: bool,
    pub reduced_far: bool,
    pub soft_particles: bool,
    pub(super) samples: u32,
}

pub(super) struct Resident {
    distant_placements: bool,
    water: Option<water::Resident>,
    ocean: Option<ocean::Resident>,
    storm: Option<storm::Resident>,
    traffic: Option<traffic::Resident>,
    weather: Option<weather::Resident>,
    holograms: Option<holograms::Resident>,
    shields: Option<shields::Resident>,
    arcs: Option<arcs::Resident>,
    shock: Option<shock::Resident>,
    shafts: shafts::Resident,
    atmosphere: atmosphere::Resident,
    flare: Option<flare::Resident>,
    foliage: foliage::Resident,
    fountains: fountains::Resident,
    distortion: distortion::Resident,
    destruction: destruction::Resident,
    jetpacks: Option<jetpacks::Resident>,
    sniper: Option<sniper::Resident>,
    cables: cables::Resident,
    particles: Option<particles::Resident>,
    post: bloom::Settings,
    look_table: Option<TextureView>,
    skip_flat_water: bool,
    view_lights: Option<effects::ViewLights>,
    options: Options,
    meshes: [[Vec<Mesh>; 4]; 2],
    far_projection: Option<[f32; 2]>,
    far_terrain: terrain::Far,
    shadows: sun::Maps,
    pub(super) materials: Materials,
    pub(super) hud: super::hud::Resident,
    pub(super) native_hud: Option<bool>,
    identity: Buffer,
    lamps: lamps::Resident,
    vertices: Buffer,
    indices: Buffer,
    previous: Buffer,
    arms: Arms,
    cockpit: bool,
    actor_fade: Option<[f32; 2]>,
    actors: [DrawList; 2],
    models: order::Models,
    ship_parts: DrawList,
    casters: Vec<ActorDraw>,
    opaque_casters: sun::Opaque,
}

fn buffer(device: &Device, label: &str, contents: &[u8], usage: BufferUsages) -> Buffer {
    device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage,
    })
}

fn reserve_buffer(device: &Device, target: &mut Buffer, size: BufferAddress) -> Result<(), String> {
    if size > target.size() {
        let limit = device.limits().max_buffer_size;
        if size > limit {
            return Err("dynamic geometry exceeds device buffer capacity".into());
        }
        *target = device.create_buffer(&BufferDescriptor {
            label: Some("animated geometry"),
            size: size.next_power_of_two().min(limit),
            usage: target.usage(),
            mapped_at_creation: false,
        });
    }
    Ok(())
}

pub(super) fn upload(
    device: &Device,
    queue: &Queue,
    target: &mut Buffer,
    data: &[u8],
) -> Result<(), String> {
    reserve_buffer(device, target, data.len() as BufferAddress)?;
    if !data.is_empty() {
        queue.write_buffer(target, 0, data);
    }
    Ok(())
}

impl Resident {
    fn draw_actors(&self, pass: &mut RenderPass<'_>, view: bool, phase: usize, motion: bool) {
        let actors = if motion {
            &self.actors[usize::from(view)][phase]
        } else {
            &self.casters
        };
        self.draw_list(pass, actors, motion)
    }

    fn draw_list(&self, pass: &mut RenderPass<'_>, actors: &[ActorDraw], motion: bool) {
        if actors.is_empty() {
            return;
        }
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_vertex_buffer(1, self.identity.slice(..));
        if motion {
            pass.set_vertex_buffer(2, self.previous.slice(..));
        }
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        for (indices, material, piece) in actors {
            pass.set_bind_group(1, material, &[]);
            pass.draw_indexed(indices.clone(), 0, *piece..*piece + 1);
        }
    }

    fn upload(
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        map: Map,
        sun: &sun::Sun,
        placed: &placements::Frame,
        mut mesh_cells: terrain::Sources,
    ) -> Result<Self, String> {
        let mut materials = Materials::new(device, queue, map.textures, map.seamed_skies)?;
        let foliage = foliage::Resident::upload(device, pipeline, &mut materials, map.plants)?;
        let water = water::Resident::upload(device, &pipeline.water, &materials, map.water)?;
        let ocean = ocean::Resident::upload(device, queue, &pipeline.ocean, &materials, map.ocean)?;
        let mut shadows = sun::Maps::new(device, pipeline, sun);
        let mut meshes: [[Vec<Mesh>; 4]; 2] = Default::default();
        for (index, m) in map.meshes.into_iter().enumerate() {
            if m.vertices.is_empty() || m.indices.is_empty() || m.transforms.is_empty() {
                continue;
            }
            let key = Key::new(m.texture, m.blend, m.lighting, m.sky, m.terrain.as_ref())
                .with_bump(m.bump)
                .with_finish(m.finish)
                .with_raster(if m.double_sided { 2 } else { 0 }, false);
            let vertices = bytemuck::cast_slice(&m.vertices);
            let indices = bytemuck::cast_slice(&m.indices);
            let fixed: Vec<_>;
            let (group, transforms) = if let Some((id, rows)) = placed.lookup(index) {
                (Some(id), rows)
            } else {
                fixed = m.transforms.iter().copied().map(placements::Instance::fixed).collect();
                (None, fixed.as_slice())
            };
            let instances = bytemuck::cast_slice(transforms);
            if [vertices, indices, instances]
                .iter()
                .any(|data| data.len() as BufferAddress > device.limits().max_buffer_size)
            {
                return Err("map mesh exceeds device buffer capacity".into());
            }
            let bank = usize::from(!m.far && !m.sky);
            let (id, paired) = placed.buckets.resolve(index, group.is_some(), m.double_sided);
            meshes[bank][phase(key)].push(Mesh {
                group,
                opaque: opaque::Solid::classify(&m, group.is_some()),
                near: true,
                far: false,
                vertices: buffer(device, "map vertices", vertices, BufferUsages::VERTEX),
                instances: buffer(device, "map placements", instances, BufferUsages::VERTEX | BufferUsages::COPY_DST),
                indices: buffer(device, "map indices", indices, BufferUsages::INDEX),
                count: m.indices.len() as u32,
                reduced: m.terrain.as_ref().filter(|t| !t.reduced.is_empty()).map(|t| (
                    buffer(device, "reduced terrain", bytemuck::cast_slice(&t.reduced), BufferUsages::INDEX),
                    t.reduced.len() as u32,
                )),
                cells: mesh_cells.remove(&index),
                placements: visibility::Placements::new(&m.vertices, &m.transforms, m.sky),
                material: order::Faces::new(
                    device, &pipeline.materials, &mut materials, key, phase(key) >= ALPHA && paired, false,
                ),
                order: order::Scenery { id, placed: placed.order(group) },
                key,
            });
            if bank == 1 && group.is_none() && key.casts_shadow() {
                shadows.admit_static(device, sun, meshes[bank][SOLID].len() - 1, m);
            }
        }
        if water.is_none() && ocean.is_none() && foliage.is_empty() && meshes.iter().flatten().all(Vec::is_empty) {
            return Err("map has no supported geometry".into());
        }
        Ok(Self {
            meshes,
            distant_placements: false,
            particles: None,
            post: Default::default(),
            look_table: None,
            skip_flat_water: false,
            view_lights: None,
            water,
            ocean,
            storm: None,
            traffic: None,
            weather: None,
            holograms: None,
            shields: None,
            arcs: None,
            shock: None,
            shafts: Default::default(),
            atmosphere: Default::default(),
            flare: None,
            foliage,
            fountains: Default::default(),
            distortion: Default::default(),
            destruction: Default::default(),
            jetpacks: None,
            sniper: None,
            cables: Default::default(),
            options: Default::default(),
            shadows,
            far_projection: None,
            far_terrain: Default::default(),
            materials,
            hud: Default::default(),
            native_hud: None,
            identity: heat::buffer(device, queue),
            lamps: Default::default(),
            vertices: buffer(
                device,
                "actor vertices",
                &[0; 4],
                BufferUsages::VERTEX | BufferUsages::COPY_DST,
            ),
            indices: buffer(
                device,
                "actor indices",
                &[0; 4],
                BufferUsages::INDEX | BufferUsages::COPY_DST,
            ),
            previous: buffer(
                device,
                "previous poses",
                &[0; 4],
                BufferUsages::VERTEX | BufferUsages::COPY_DST,
            ),
            arms: Arms::OWN,
            cockpit: false,
            actor_fade: None,
            actors: Default::default(),
            models: Default::default(),
            ship_parts: Default::default(),
            casters: Vec::new(),
            opaque_casters: Default::default(),
        })
    }

    fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        actors: &Actors,
    ) -> Result<(), String> {
        for list in self.actors.iter_mut().flatten() {
            list.clear();
        }
        for list in &mut self.ship_parts {
            list.clear();
        }
        self.casters.clear();
        self.opaque_casters.clear();
        self.models.clear();
        self.arms = actors.arms;
        self.cockpit = actors.cockpit;
        self.actor_fade = actors.fade.map(|range| range.map(|v| v as f32));
        // The shared vertex layout requires a full-length previous-position
        // binding. Only motion uses it. With single-frame reconstruction the
        // attachment is discarded, so no position copy or upload is needed.
        if actors.previous.is_empty() {
            let stride = std::mem::size_of::<[f32; 3]>() as BufferAddress;
            reserve_buffer(device, &mut self.previous, actors.vertices.len() as BufferAddress * stride)?;
        } else {
            debug_assert_eq!(actors.previous.len(), actors.vertices.len());
            upload(device, queue, &mut self.previous, bytemuck::cast_slice(&actors.previous))?;
        }
        upload(
            device,
            queue,
            &mut self.vertices,
            bytemuck::cast_slice(&actors.vertices),
        )?;
        upload(
            device,
            queue,
            &mut self.indices,
            bytemuck::cast_slice(&actors.indices),
        )?;
        actors.pieces.upload(queue, &self.identity);
        shock::Resident::update(&mut self.shock, device, queue, &pipeline.shock, &actors.shocks)?;
        for draw in &actors.draws {
            let mut key = Key::new(draw.texture, draw.blend, draw.lighting, false, None)
                .with_bump(draw.bump)
                .with_finish(draw.finish)
                .with_raster(draw.side, draw.mirrored);
            key.faded_solid = draw.order.is_some() && phase(key) == SOLID;
            match draw.caster_blend {
                Some(Blend::Opaque) => {
                    self.opaque_casters
                        .push(draw.indices.clone(), draw.side, draw.mirrored);
                }
                Some(blend) => {
                    let mut caster = key;
                    caster.blend = blend;
                    let group = self.materials.group(device, &pipeline.materials, caster);
                    self.casters.push((draw.indices.clone(), group.clone(), 0));
                }
                None => {}
            }
            if !draw.shadow_only {
                // Promoted solids keep their sort key. The single-sample
                // actor SOLID pipeline already blends and writes depth and motion.
                if draw.order.is_some() {
                    self.models.push(device, &pipeline.materials, &mut self.materials, key, actors, draw);
                    continue;
                }
                let group = self.materials.group(device, &pipeline.materials, key);
                let record = || (draw.indices.clone(), group.clone(), draw.piece);
                if draw.near {
                    self.actors[usize::from(draw.view)][phase(key)].push(record());
                }
                if draw.far {
                    self.ship_parts[phase(key)].push(record());
                }
            }
        }
        Ok(())
    }
}

/// The lifetime of a map's buffers follows the battle, including server rotation.
pub(crate) struct World {
    pub(crate) water_frame: water::Frame,
    ocean: Option<ocean::Frame>,
    storm: Option<storm::Frame>,
    traffic: traffic::Frame,
    placements: placements::Frame,
    lamps: lamps::Frame,
    capture_probe: Option<fn(&mut World, &mut Actors)>,
    pub(crate) particles: Option<Box<particles::Frame>>,
    post: bloom::Settings,
    look_table: Option<Vec<u8>>,
    skip_flat_water: bool,
    view_lights: Option<effects::ViewLights>,
    pub(crate) options: Options,
    pub(crate) water_low: bool,
    pub(crate) join_sky_seams: bool,
    weather: weather::Frame,
    holograms: holograms::Frame,
    shields: shields::Frame,
    arcs: arcs::Frame,
    shafts: shafts::Frame,
    atmosphere: atmosphere::Frame,
    flare: Option<flare::Frame>,
    foliage: foliage::Frame,
    fountains: fountains::Frame,
    distortion: distortion::Frame,
    destruction: destruction::Frame,
    jetpacks: jetpacks::Frame,
    sniper: sniper::Frame,
    cables: cables::Frame,
    pub(crate) anisotropy: u16,
    pending: Option<Map>,
    mesh_cells: terrain::Sources,
    sun: sun::Sun,
    pub(crate) presentation: Option<super::Presentation>,
    pub(super) pages: super::desktop::pages::Layers,
    pub(super) capture: Option<super::capture::Capture>,
    pub(super) mode: super::resolve::Mode,
    pub(super) antialias: super::antialias::Setting,
    pub(crate) far_projection: Option<[f32; 2]>,
    resident: Option<Resident>,
}
impl World {
    pub fn new(mut map: Map) -> Self {
        Self {
            lamps: std::mem::take(&mut map.lamps),
            placements: std::mem::take(&mut map.placements),
            water_frame: Default::default(),
            ocean: None,
            storm: None,
            traffic: std::mem::take(&mut map.traffic),
            particles: None,
            capture_probe: None,
            pending: Some(map),
            mesh_cells: Default::default(),
            post: Default::default(),
            look_table: None,
            skip_flat_water: false,
            view_lights: None,
            options: Default::default(),
            water_low: false,
            join_sky_seams: false,
            weather: Default::default(),
            holograms: Default::default(),
            shields: Default::default(),
            arcs: Default::default(),
            shafts: Default::default(),
            atmosphere: Default::default(),
            flare: None,
            foliage: Default::default(),
            fountains: Default::default(),
            distortion: Default::default(),
            destruction: Default::default(),
            jetpacks: Default::default(),
            sniper: Default::default(),
            cables: Default::default(),
            anisotropy: 1,
            sun: Default::default(),
            resident: None,
            presentation: None,
            pages: Default::default(),
            capture: None,
            mode: Default::default(),
            antialias: Default::default(),
            far_projection: None,
        }
    }

    pub(crate) fn terrain_levels(
        &mut self,
        source: usize,
        full: &[u32],
        levels: &bfe_render::static_world::Terrain,
    ) {
        let Some(map) = &mut self.pending else { return };
        for (index, mesh) in map.meshes.iter_mut().enumerate() {
            let Some(t) = mesh.terrain.as_mut().filter(|t| t.source == source) else { continue };
            // Only the original height field uses world-space cell bounds.
            if mesh.transforms.as_slice() != [IDENTITY] || mesh.indices.len() != full.len()
                || full.iter().any(|&v| v as usize >= mesh.vertices.len())
            {
                return;
            }
            mesh.indices.copy_from_slice(full);
            let indices = &levels.reduced.index;
            let mut cells = [levels.full.cells.clone(), Vec::new()];
            if t.overview.is_some() && indices.len() < full.len() && indices.len().is_multiple_of(3)
                && indices.iter().all(|&v| (v as usize) < mesh.vertices.len())
            {
                t.reduced.clone_from(indices);
                cells[1].clone_from(&levels.reduced.cells);
            }
            self.mesh_cells.insert(index, Box::new(terrain::Levels::Ground(cells)));
            return;
        }
    }

    /// Use the same weighted layer mean computed during 2005 scene admission.
    /// The 2004 terrain keeps its own baked-light reference in this slot.
    pub(crate) fn ground_mean(&mut self, mean: [f64; 3]) {
        if let Some(map) = &mut self.pending {
            for mesh in &mut map.meshes {
                if let Some(terrain) = mesh.terrain.as_mut().filter(|t| t.overview.is_some()) {
                    terrain.baked = mean.map(|v| v as f32);
                }
            }
        }
    }

    pub(crate) fn set_look_table(&mut self, table: Vec<u8>) {
        self.look_table = Some(table);
    }

    pub(crate) fn set_post(
        &mut self,
        bloom: bool,
        scale: f64,
        focus: bool,
        blur_scale: f64,
        facts: &[f64],
    ) {
        self.post = bloom::Settings::from_scene(bloom, scale, focus, blur_scale, facts);
    }

    pub(crate) fn set_ground_reach(&mut self, reach: Option<[f64; 4]>) {
        self.sun.set_ground_reach(reach);
    }

    pub(crate) fn set_sun(
        &mut self,
        view: &View,
        count: usize,
        edge: usize,
        region: Option<&crate::shadows::RegionalShadow>,
        lights: Option<&[f64; bfe_render::shader::LIGHT2_FLOATS]>,
    ) {
        self.sun.update(view, count, edge, region, lights);
    }

    pub(crate) fn set_antialiasing(&mut self, choice: &str) {
        self.antialias = super::antialias::Setting::parse(choice);
    }

    pub(crate) fn set_occlusion(&mut self, setting: Option<crate::look::Occlusion>) {
        if self.options.occlusion != setting {
            self.options.occlusion = setting;
            // The image now carries different lighting. Restart both temporal histories.
            self.capture = None;
        }
    }

    pub(crate) fn set_upscaler(&mut self, upscaler: &str) {
        self.mode = super::resolve::Mode::from_setting(upscaler);
    }

    pub(crate) fn pixels(
        &self,
        size: [i32; 2],
        overlay: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Vec<u8>, String> {
        match &self.capture {
            Some(capture) => capture.pixels(size.map(|n| n as u32), overlay),
            None => overlay(),
        }
    }

    pub(super) fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipeline: &Pipeline,
        actors: &mut Actors,
    ) -> Result<&mut Resident, String> {
        if let Some(mut map) = self.pending.take() {
            actors.finish_images(&mut map.textures)?;
            self.resident = Some(Resident::upload(
                device, queue, pipeline, map, &self.sun, &self.placements,
                std::mem::take(&mut self.mesh_cells),
            )?);
        }
        if let Some(probe) = self.capture_probe.take() {
            probe(self, actors);
        }
        let resident = self.resident.as_mut().ok_or("map upload failed")?;
        if let Some(table) = self.look_table.take() {
            resident.look_table = bloom::upload_table(device, queue, &table);
        }
        self.placements.upload(queue, resident);
        resident.far_projection = self.far_projection;
        resident.far_terrain = self.sun.far_terrain(self.options.reduced_far);
        resident.post = self.post;
        resident.view_lights = self.view_lights;
        resident.skip_flat_water = std::mem::take(&mut self.skip_flat_water);
        resident.options = self.options;
        flare::Resident::update(&mut resident.flare, device, queue, &pipeline.flare, self.flare.as_ref());
        if let Some(water) = &mut resident.water {
            water.low = self.water_low;
            self.water_frame.anisotropy = self.anisotropy;
            water.update(device, queue, &pipeline.water, &resident.materials, &self.water_frame);
        }
        if resident
            .materials
            .set_sampling(device, self.anisotropy, self.join_sky_seams)
        {
            resident.foliage.rebind(device, &pipeline.materials, &mut resident.materials);
            for mesh in resident.meshes.iter_mut().flatten().flatten() {
                mesh.material = order::Faces::new(
                    device, &pipeline.materials, &mut resident.materials, mesh.key,
                    mesh.material.back.is_some(), false,
                );
            }
        }
        if let Some(frame) = &mut self.particles {
            let gpu = match &mut resident.particles {
                Some(gpu) => gpu,
                slot => slot.insert(particles::Resident::new(
                    device,
                    &pipeline.particles,
                    frame,
                )?),
            };
            gpu.update(
                device,
                queue,
                &pipeline.materials,
                &mut resident.materials,
                frame,
            )?;
        }
        resident.update(device, queue, pipeline, actors)?;
        resident.lamps.update(device, queue, &pipeline.lamps, &mut self.lamps, &actors.lamps)?;
        resident.cables.update(device, queue, &self.cables)?;
        holograms::Resident::update(
            &mut resident.holograms,
            device,
            queue,
            &pipeline.holograms,
            &resident.materials,
            &mut self.holograms,
        )?;
        shields::Resident::update(
            &mut resident.shields,
            device,
            queue,
            &pipeline.shields,
            &resident.materials,
            &mut self.shields,
        )?;
        resident.shafts.update(device, queue, &pipeline.materials, &mut resident.materials, &self.shafts)?;
        arcs::Resident::update(
            &mut resident.arcs,
            device,
            queue,
            &pipeline.arcs,
            &mut resident.materials,
            &self.arcs,
        )?;
        resident.distortion.update(
            device, queue, &pipeline.distortion, &resident.materials, &self.distortion,
        )?;
        resident.destruction.update(device, queue, &pipeline.destruction, &self.destruction)?;
        resident.atmosphere.update(
            device, queue, &pipeline.atmosphere, &mut resident.materials, &self.atmosphere,
        )?;
        jetpacks::Resident::update(&mut resident.jetpacks, device, queue, &pipeline.jetpacks, &self.jetpacks)?;
        sniper::Resident::update(&mut resident.sniper, device, queue, &self.sniper)?;
        weather::Resident::update(
            &mut resident.weather,
            device,
            queue,
            &pipeline.weather,
            &resident.materials,
            &self.weather,
        )?;
        storm::Resident::update(
            &mut resident.storm, device, queue, &pipeline.storm, self.storm.as_ref(),
        );
        traffic::Resident::update(
            &mut resident.traffic, device, queue, pipeline, &mut self.traffic, &mut resident.materials,
        )?;
        if let Some(traffic) = &resident.traffic {
            traffic.capture(device, queue, pipeline, resident, &self.traffic);
        }
        if let Some(sea) = &mut resident.ocean {
            sea.prepare(
                device, queue, &pipeline.ocean, self.ocean.as_ref(),
                resident.storm.as_ref().and_then(storm::Resident::panorama),
                resident.storm.as_ref().and_then(storm::Resident::light).unwrap_or_default(),
            );
        }
        if let (Some(sea), Some(frame)) = (&resident.ocean, &self.ocean) {
            sea.capture(device, queue, pipeline, resident, frame);
        }
        resident.foliage.update(queue, &mut self.foliage);
        resident.fountains.update(device, queue, &pipeline.fountains, &resident.materials, &self.fountains);
        sun::Maps::draw(device, queue, pipeline, resident, &self.sun);
        water::reflect(device, queue, pipeline, resident);
        Ok(resident)
    }
}
