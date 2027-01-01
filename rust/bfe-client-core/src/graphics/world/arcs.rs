//! Replay the lightning owner's live records for both eyes. Classic ribbons
//! carry their own texture coordinates and tint. Enhanced bolts, sparks and
//! arm effects share a capsule format but use different depth attachments.
use super::{bloom, Blend, Key, Materials, World, ADDITIVE, COLOR, DEPTH};
use crate::{
    graphics::map::Lighting,
    online::lightning::{FLOATS, VIEW_CAPSULES},
};
use bfe_presentation::effects::lightning_layout::{lightning_capsule as ca, lightning_limits as lim};
use bfe_render::{effects as fx, view};
use wgpu::*;

// Three aligned uniform rows, then world and view instances, then the
// Classic meshes' separate attribute planes and packed index words.
// The owner reserves eight material words per batch, enough for this header.
const HEADER: usize = 12;
const PARAMS: usize = 5;
const WORD: BufferAddress = std::mem::size_of::<f32>() as BufferAddress;
const HEADER_BYTES: BufferAddress = HEADER as BufferAddress * WORD;

#[derive(Clone, Copy)]
struct Ribbon {
    key: super::order::Effect,
    image: usize,
    first: usize,
    vertices: usize,
    indices: u32,
}

#[derive(Default)]
pub(super) struct Frame {
    words: Vec<f32>,
    counts: [u32; 2],
    ribbons: Vec<Ribbon>,
}

impl World {
    pub(crate) fn set_arcs(
        &mut self,
        source: Option<(u32, &[(u32, usize)])>,
        input: &[f64],
        view_input: &[f64],
        data: &[f32],
    ) {
        self.arcs.publish(source, input, view_input, data);
    }
}

fn integer(value: f64) -> Option<usize> {
    let n = value as usize;
    (n as f64 == value).then_some(n)
}

fn draws(
    input: &[f64],
    count: usize,
    first: usize,
    stride: usize,
    limit: usize,
) -> impl Iterator<Item = &[f64]> {
    let n = input.get(count).and_then(|&v| integer(v)).unwrap_or(0);
    input
        .get(first..)
        .unwrap_or_default()
        .chunks_exact(stride)
        .take(n.min(limit))
}

fn batch(data: &[f32], at: f64, count: f64, limit: usize) -> Option<&[f32]> {
    let n = integer(count)?;
    if n == 0 || n > limit {
        return None;
    }
    data.get(integer(at)?..)?.get(..n * ca::STRIDE + PARAMS)
}

fn ribbon(ordinal: usize, row: &[f64], images: &[(u32, usize)], data: &[f32]) -> Option<Ribbon> {
    let &(_, image) = images.iter().find(|(id, _)| row[1] == *id as f64)?;
    let vertices = integer(row[2])?;
    let indices = integer(row[3])?;
    if vertices == 0 || vertices > lim::VERTICES || indices == 0 || indices > lim::VERTICES * 3 {
        return None;
    }
    let first = integer(row[4])?;
    data.get(first..)?.get(..9 * vertices + indices)?;
    Some(Ribbon {
        key: super::order::Effect::new(row, ordinal),
        image,
        first,
        vertices,
        indices: indices as u32,
    })
}

impl Frame {
    pub(super) fn counts(&self) -> [u32; 3] {
        [
            self.ribbons.iter().map(|r| r.indices / 3).sum(),
            self.counts[0],
            self.counts[1],
        ]
    }

    fn publish(
        &mut self,
        source: Option<(u32, &[(u32, usize)])>,
        input: &[f64],
        view_input: &[f64],
        data: &[f32],
    ) {
        self.words.clear();
        self.counts = [0; 2];
        self.ribbons.clear();
        let Some((id, images)) = source else { return };

        // Mesh and batch handles belong to independent tables. All Classic
        // textures together share the original vertex and index budgets.
        let mut vertices = 0;
        let mut indices = 0;
        let mut batches = [None; 2];
        for (ordinal, row) in draws(
            input,
            fx::IN_DRAWS,
            fx::DRAW_AT,
            fx::DRAW_STRIDE,
            fx::MAX_DRAWS,
        )
        .enumerate()
        {
            if row[0] == fx::KIND_MESH as f64 && self.ribbons.len() < lim::BOLTS {
                let Some(draw) = ribbon(ordinal, row, images, data) else {
                    continue;
                };
                if vertices + draw.vertices <= lim::VERTICES
                    && indices + draw.indices as usize <= lim::VERTICES * 3
                {
                    vertices += draw.vertices;
                    indices += draw.indices as usize;
                    self.ribbons.push(draw);
                }
            } else if row[0] == fx::KIND_BATCH as f64 && row[1] == id as f64 && row[3] == 0. {
                batches[0] = batch(data, row[4], row[2], lim::CAPSULES);
            }
        }
        for row in draws(
            view_input,
            view::IN_DRAWS,
            view::IN_FIRST_DRAW,
            view::DRAW,
            view::MAX_DRAWS,
        ) {
            if row[view::D_PROGRAM] == view::VIEW_BATCH && row[view::D_BATCH] == id as f64 {
                batches[1] = batch(
                    data,
                    row[view::D_BATCH_AT],
                    row[view::D_BATCH_COUNT],
                    VIEW_CAPSULES,
                );
                break;
            }
        }
        if self.ribbons.is_empty() && batches.iter().all(Option::is_none) {
            return;
        }

        // Allocate only on first use, including room for a later switch of
        // look. Upload only the live prefix. Keep the GL instance order.
        self.ribbons.reserve_exact(
            images
                .len()
                .min(lim::BOLTS)
                .saturating_sub(self.ribbons.len()),
        );
        self.words.reserve_exact(FLOATS);
        self.words.resize(HEADER, 0.);
        for (bank, batch) in batches.into_iter().enumerate() {
            let Some(words) = batch else { continue };
            let (instances, lens) = words.split_at(words.len() - PARAMS);
            self.counts[bank] = (instances.len() / ca::STRIDE) as u32;
            self.words[4 * bank..4 * bank + 4].copy_from_slice(&lens[..4]);
            self.words[8 + bank] = lens[4];
            self.words.extend_from_slice(instances);
        }
        self.words[10] = self.counts[0] as f32;
        for draw in &mut self.ribbons {
            let words = &data[draw.first..][..9 * draw.vertices + draw.indices as usize];
            draw.first = self.words.len();
            let (attributes, indices) = words.split_at(9 * draw.vertices);
            self.words.extend_from_slice(attributes);
            // GL's dynamic mesh loader clamps each bit-packed index to the
            // last live vertex. The GPU reads these same bytes as Uint32.
            let last = draw.vertices as u32 - 1;
            self.words.extend(
                indices
                    .iter()
                    .map(|v| f32::from_bits(v.to_bits().min(last))),
            );
        }
        debug_assert!(self.words.len() <= FLOATS);
    }
}

pub(super) struct Pipelines {
    material: BindGroupLayout,
    lens: BindGroupLayout,
    pub(super) ribbons: [[RenderPipeline; 2]; 2],
    capsules: [RenderPipeline; 2],
}

impl Pipelines {
    pub(super) fn new(
        device: &Device,
        camera: &BindGroupLayout,
        depth: &BindGroupLayout,
        material: &BindGroupLayout,
    ) -> Self {
        let lens = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("lightning lenses"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(HEADER_BYTES),
                },
                count: None,
            }],
        });
        let mesh = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("lightning ribbons"),
            bind_group_layouts: &[Some(camera), Some(material)],
            immediate_size: 0,
        });
        let arc = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("lightning capsules"),
            bind_group_layouts: &[Some(camera), Some(depth), Some(&lens)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("lightning"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("../camera.wgsl"), include_str!("arcs.wgsl")).into(),
            ),
        });
        const PLANES: [Option<VertexBufferLayout<'static>>; 3] = [
            Some(VertexBufferLayout {
                array_stride: 3 * WORD,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0 => Float32x3],
            }),
            Some(VertexBufferLayout {
                array_stride: 2 * WORD,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![1 => Float32x2],
            }),
            Some(VertexBufferLayout {
                array_stride: 4 * WORD,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![2 => Float32x4],
            }),
        ];
        const CAPSULE: [Option<VertexBufferLayout<'static>>; 1] = [Some(VertexBufferLayout {
            array_stride: ca::STRIDE as BufferAddress * WORD,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![
                0 => Float32x3, 1 => Float32x3, 2 => Float32x3,
                3 => Float32x3, 4 => Float32x4, 5 => Float32x4
            ],
        })];
        let make = |format, enhanced: bool, cull_mode| {
            let blend = if enhanced {
                BlendState::PREMULTIPLIED_ALPHA_BLENDING
            } else {
                // The GL ribbon uses SRC_ALPHA, ONE for both RGB and alpha.
                BlendState {
                    color: ADDITIVE.color,
                    alpha: ADDITIVE.color,
                }
            };
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(if enhanced {
                    "lightning capsules"
                } else {
                    "lightning ribbons"
                }),
                layout: Some(if enhanced { &arc } else { &mesh }),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some(if enhanced { "capsule" } else { "ribbon" }),
                    compilation_options: Default::default(),
                    buffers: if enhanced { &CAPSULE } else { &PLANES },
                },
                primitive: PrimitiveState {
                    cull_mode,
                    topology: if enhanced {
                        PrimitiveTopology::TriangleStrip
                    } else {
                        PrimitiveTopology::TriangleList
                    },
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
                    entry_point: Some(if enhanced { "radiance" } else { "tint" }),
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
        };
        let ribbons = [COLOR, bloom::WIDE]
            .map(|format| [Face::Front, Face::Back].map(|cull| make(format, false, Some(cull))));
        let capsules = [COLOR, bloom::WIDE].map(|format| make(format, true, None));
        Self {
            material: material.clone(),
            lens,
            ribbons,
            capsules,
        }
    }
}

pub(super) struct Resident {
    data: Buffer,
    lens: BindGroup,
    counts: [u32; 2],
    ribbons: Vec<(Ribbon, BindGroup)>,
}

impl Resident {
    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &mut Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        if frame.words.is_empty() {
            if let Some(active) = slot {
                active.counts = [0; 2];
                active.ribbons.clear();
            }
            return Ok(());
        }
        if slot.is_none() {
            let size = FLOATS as BufferAddress * WORD;
            if size > device.limits().max_buffer_size {
                return Err("lightning exceeds adapter buffer capacity".into());
            }
            let data = device.create_buffer(&BufferDescriptor {
                label: Some("lightning instances and ribbons"),
                size,
                usage: BufferUsages::UNIFORM
                    | BufferUsages::VERTEX
                    | BufferUsages::INDEX
                    | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let lens = device.create_bind_group(&BindGroupDescriptor {
                label: Some("lightning lenses"),
                layout: &pipes.lens,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &data,
                        offset: 0,
                        size: BufferSize::new(HEADER_BYTES),
                    }),
                }],
            });
            *slot = Some(Self {
                data,
                lens,
                counts: [0; 2],
                ribbons: Vec::new(),
            });
        }
        let active = slot.as_mut().unwrap();
        queue.write_buffer(&active.data, 0, bytemuck::cast_slice(&frame.words));
        active.counts = frame.counts;
        active.ribbons.clear();
        for &draw in &frame.ribbons {
            if draw.image < materials.images.len() {
                let key = Key::new(Some(draw.image), Blend::Add, Lighting::Unlit, false, None);
                active
                    .ribbons
                    .push((draw, materials.group(device, &pipes.material, key).clone()));
            }
        }
        Ok(())
    }

    pub(super) fn key(&self) -> Option<super::order::Effect> {
        // All ribbon textures share the additive pass, order and sort center.
        self.ribbons.first().map(|(ribbon, _)| ribbon.key)
    }

    pub(super) fn draw_ribbon(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
    ) -> usize {
        for (draw, material) in &self.ribbons {
            let n = draw.vertices;
            let [p, uv, color, indices, end] =
                [0, 3 * n, 5 * n, 9 * n, 9 * n + draw.indices as usize]
                    .map(|offset| (draw.first + offset) as BufferAddress * WORD);
            pass.set_bind_group(1, material, &[]);
            pass.set_vertex_buffer(0, self.data.slice(p..uv));
            pass.set_vertex_buffer(1, self.data.slice(uv..color));
            pass.set_vertex_buffer(2, self.data.slice(color..indices));
            pass.set_index_buffer(self.data.slice(indices..end), IndexFormat::Uint32);
            for pipeline in &pipes.ribbons[usize::from(wide)] {
                pass.set_pipeline(pipeline);
                pass.draw_indexed(0..draw.indices, 0, 0..1);
            }
        }
        self.ribbons.len() * 2
    }

    pub(super) fn has_capsules(&self, view: bool) -> bool {
        self.counts[usize::from(view)] != 0
    }

    pub(super) fn draw_capsules(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
        view: bool,
    ) -> usize {
        let count = self.counts[usize::from(view)];
        if count == 0 {
            return 0;
        }
        let first = if view { self.counts[0] } else { 0 };
        let end = first + count;
        let bytes = end as BufferAddress * ca::STRIDE as BufferAddress * WORD;
        pass.set_pipeline(&pipes.capsules[usize::from(wide)]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_bind_group(2, &self.lens, &[]);
        pass.set_vertex_buffer(0, self.data.slice(HEADER_BYTES..HEADER_BYTES + bytes));
        pass.draw(0..4, first..end);
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: Option<(u32, &[(u32, usize)])> = Some((7, &[(7, 4), (8, 1)]));
    const LENS: [f32; PARAMS] = [0.12, 0.5, 2.5, 0.01, 0.102];

    fn effects(draws: &[[f64; 5]]) -> Vec<f64> {
        let mut input = vec![0.; fx::DRAW_AT + draws.len() * fx::DRAW_STRIDE];
        input[fx::IN_DRAWS] = draws.len() as f64;
        for (row, draw) in input[fx::DRAW_AT..]
            .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
            .0
            .iter_mut()
            .zip(draws)
        {
            row[..5].copy_from_slice(draw);
            row[5] = lim::CAPSULES as f64;
        }
        input
    }

    fn arms(count: usize, at: usize) -> Vec<f64> {
        let mut input = vec![0.; view::IN_FIRST_DRAW + 2 * view::DRAW];
        input[view::IN_DRAWS] = 2.;
        for (row, program) in input[view::IN_FIRST_DRAW..]
            .as_chunks_mut::<{ view::DRAW }>()
            .0
            .iter_mut()
            .zip([-1., view::VIEW_BATCH])
        {
            row[view::D_PROGRAM] = program;
            row[view::D_BATCH] = 7.;
            row[view::D_BATCH_COUNT] = count as f64;
            row[view::D_BATCH_AT] = at as f64;
            row[view::D_BATCH_CAPACITY] = lim::CAPSULES as f64;
        }
        input
    }

    #[test]
    fn a_live_bolt_keeps_its_texture_planes_and_joint_normals_across_look_changes() {
        use bfe_presentation::effects::{
            lightning::{Definition, EmptyCollision, Lightning},
            lightning_layout::{
                lightning_counts as h, lightning_frame as f, lightning_spawn as sp,
            },
        };
        let mut owner = Lightning::default();
        let def = owner.definition(Definition {
            width: Some(0.25),
            fade_time: Some(0.6),
            break_distance: Some(1.),
            texture_size: Some(0.5),
            color: Some([128., 192., 255., 220.]),
            ..Default::default()
        });
        owner.frame[f::DT] = 0.06;
        owner.spawn[sp::START..sp::START + 3].copy_from_slice(&[-3., 0., -4.]);
        owner.spawn[sp::END..sp::END + 3].copy_from_slice(&[3., 0., -4.]);
        owner.spawn[sp::CHARGE] = 1.;
        owner.spawn[sp::FOLLOW_UNIT] = -1.;
        owner.add(def, true, true, &mut || 0.5, &mut EmptyCollision);
        owner.step(&mut || 0.5, &mut EmptyCollision);
        let vertices = owner.counts[h::VERTICES] as usize;
        let indices = owner.counts[h::INDICES] as usize;
        assert!(vertices > 0 && indices > 0);
        let mut data = vec![-1.; 11];
        data.extend_from_slice(&owner.positions[..vertices * 3]);
        data.extend_from_slice(&owner.uvs[..vertices * 2]);
        data.extend_from_slice(&owner.colors[..vertices * 4]);
        data.extend(owner.indices[..indices].iter().copied().map(f32::from_bits));
        let input = effects(&[
            [fx::KIND_MESH as f64, 20., 3., 3., 0.],
            [
                fx::KIND_MESH as f64,
                8.,
                vertices as f64,
                indices as f64,
                11.,
            ],
        ]);
        let mut frame = Frame::default();
        frame.publish(SOURCE, &input, &[], &data);
        let draw = frame.ribbons[0];
        assert_eq!(
            (draw.image, draw.vertices, draw.indices),
            (1, vertices, indices as u32)
        );
        assert_eq!(&frame.words[HEADER..], &data[11..]);
        assert_eq!(frame.counts, [0; 2]);

        owner.frame[f::ENHANCED] = 1.;
        owner.step(&mut || 0.5, &mut EmptyCollision);
        let n = owner.counts[h::CAPSULES] as usize;
        assert!(n > 1);
        let instances = &owner.capsules[..n * ca::STRIDE];
        assert_ne!(&instances[ca::NB..ca::NB + 3], &[0.; 3]);
        let mut data = instances.to_vec();
        data.extend_from_slice(&LENS);
        let input = effects(&[[fx::KIND_BATCH as f64, 7., n as f64, 0., 0.]]);
        let (_, calls) =
            bfe_test_alloc::measure_thread(|| frame.publish(SOURCE, &input, &[], &data));
        assert_eq!(calls, 0);
        assert!(frame.ribbons.is_empty());
        assert_eq!(frame.counts, [n as u32, 0]);
        assert_eq!(&frame.words[HEADER..], instances);
        assert_eq!(&frame.words[..4], &LENS[..4]);
        assert_eq!(frame.words[8], LENS[4]);
    }

    #[test]
    fn view_and_world_have_separate_lenses_and_only_counted_draws_survive() {
        let mut data = vec![0.25; 2 * ca::STRIDE];
        data.extend_from_slice(&LENS);
        let mut view_input = arms(1, data.len());
        data.extend_from_slice(&[0.75; ca::STRIDE]);
        data.extend_from_slice(&[0., 0., 1., 0.02, 0.306]);
        let mut input = effects(&[[fx::KIND_BATCH as f64, 7., 2., 0., 0.]]);
        let mut frame = Frame::default();
        frame.publish(SOURCE, &input, &view_input, &data);
        assert_eq!(frame.counts, [2, 1]);
        assert_eq!(
            &frame.words[4..HEADER],
            &[0., 0., 1., 0.02, 0.102, 0.306, 2., 0.]
        );
        assert_eq!(
            &frame.words[HEADER..HEADER + 2 * ca::STRIDE],
            &[0.25; 2 * ca::STRIDE]
        );
        assert_eq!(&frame.words[HEADER + 2 * ca::STRIDE..], &[0.75; ca::STRIDE]);

        input[fx::IN_DRAWS] = 0.;
        frame.publish(SOURCE, &input, &view_input, &data);
        assert_eq!(frame.counts, [0, 1]);
        assert_eq!(frame.words[10], 0.);
        assert_eq!(&frame.words[HEADER..], &[0.75; ca::STRIDE]);
        view_input[view::IN_DRAWS] = 1.;
        frame.publish(SOURCE, &input, &view_input, &data);
        assert!(frame.words.is_empty());
        assert_eq!(frame.counts, [0; 2]);
    }

    #[test]
    fn absent_handles_truncated_and_oversized_payloads_do_not_start_a_draw() {
        let mut frame = Frame::default();
        let input = effects(&[
            [fx::KIND_MESH as f64, 99., 3., 3., 0.],
            [fx::KIND_MODEL as f64, 7., 3., 3., 0.],
            [fx::KIND_BATCH as f64, 8., 1., 0., 0.],
            [fx::KIND_BATCH as f64, 7., 1., 0., -1.],
            [fx::KIND_BATCH as f64, 7., 1., 1., 0.],
            [fx::KIND_MESH as f64, 7., f64::MAX, 3., 0.],
        ]);
        let data = [0.; 32];
        frame.publish(SOURCE, &input, &arms(VIEW_CAPSULES + 1, 0), &data);
        assert!(frame.words.is_empty());
        let input = effects(&[
            [fx::KIND_MESH as f64, 7., 3., 3., 0.],
            [fx::KIND_BATCH as f64, 7., 1., 0., 5.],
        ]);
        let view = arms(1, 5);
        frame.publish(SOURCE, &input, &view, &data[..29]);
        assert!(frame.words.is_empty());
        assert_eq!(frame.words.capacity(), 0);
        frame.publish(SOURCE, &input, &view, &data);
        assert_eq!(frame.ribbons[0].image, 4);
        assert_eq!(frame.counts, [1, 1]);
        frame.publish(None, &input, &view, &data);
        assert!(frame.ribbons.is_empty() && frame.words.is_empty());
        assert_eq!(frame.counts, [0; 2]);
    }

    #[test]
    fn distinct_textures_keep_local_indices_and_share_the_mesh_budget() {
        let mut frame = Frame::default();
        let input = effects(&[
            [fx::KIND_MESH as f64, 8., 3., 3., 30.],
            [fx::KIND_MESH as f64, 7., 3., 3., 0.],
            [fx::KIND_MESH as f64, 8., lim::VERTICES as f64, 3., 0.],
        ]);
        let mut data = vec![0.; lim::VERTICES * 9 + 3];
        data[0] = 0.25;
        data[30] = 0.5;
        data[57] = f32::from_bits(7);
        frame.publish(SOURCE, &input, &[], &data);
        let (_, calls) =
            bfe_test_alloc::measure_thread(|| frame.publish(SOURCE, &input, &[], &data));
        assert_eq!(calls, 0);
        assert_eq!(frame.counts(), [2, 0, 0]);
        assert_eq!(frame.words.len(), HEADER + 60);
        let [a, b] = frame.ribbons.as_slice() else {
            panic!()
        };
        assert_eq!((a.image, a.first, frame.words[a.first]), (1, HEADER, 0.5));
        assert_eq!(
            (b.image, b.first, frame.words[b.first]),
            (4, HEADER + 30, 0.25)
        );
        assert_eq!(frame.words[a.first + 27].to_bits(), 2);
    }

    #[test]
    fn the_complete_publication_reuses_storage_and_clamps_packed_indices() {
        let mut frame = Frame::default();
        let mut data = vec![0.; FLOATS];
        let v = lim::VERTICES;
        let n = lim::CAPSULES;
        data[v * 9] = f32::from_bits(u32::MAX);
        data[v * 9 + 1] = f32::from_bits(42);
        let world = v * 12;
        let view = arms(VIEW_CAPSULES, world + n * ca::STRIDE + 8);
        let input = effects(&[
            [fx::KIND_MESH as f64, 7., v as f64, (v * 3) as f64, 0.],
            [fx::KIND_BATCH as f64, 7., n as f64, 0., world as f64],
        ]);
        let warm = effects(&[[fx::KIND_BATCH as f64, 7., 1., 0., 0.]]);
        frame.publish(SOURCE, &warm, &[], &data);
        let (_, calls) = bfe_test_alloc::measure_thread(|| {
            frame.publish(SOURCE, &[], &[], &[]);
            frame.publish(SOURCE, &input, &view, &data);
        });
        assert_eq!(calls, 0);
        let first = HEADER + (n + VIEW_CAPSULES) * ca::STRIDE;
        assert_eq!(frame.words.len(), first + v * 12);
        assert_eq!(frame.words[first + v * 9].to_bits(), v as u32 - 1);
        assert_eq!(frame.words[first + v * 9 + 1].to_bits(), 42);
    }
}
