//! SkyProbe.update for a dry Enhanced sea and distant sky traffic.
//! Each owner has its own cube and cadence. Near, far and both eyes
//! share all six filtered faces from a single centre-eye publication.
use super::{
    pipelines::{image, sampler, sampler_entry, texture_entry},
    Pipelines, View,
};
use crate::graphics::world::{materials, visibility, COLOR, DEPTH};
use bfe_render::{
    cameras::{
        layout::{camera, role, shader_frame as frame},
        Cameras,
    },
    frame_plan::{
        layout::{facts, state},
        FramePlan,
    },
    math::Frustum,
};
use std::cell::RefCell;
use wgpu::*;

const EDGE: u32 = 128;
const FACES: usize = 6;
const MIP_SHADER: &str = include_str!("../../mip.wgsl");

// GL's cube cameras and WebGPU's screen Y have opposite texture origins.
// Reflect the lookup about the XZ plane and swap the Y faces. This retains
// the original triangle winding, including single-sided dome artwork.
const LAYERS: [u32; FACES] = [0, 1, 3, 2, 4, 5];

struct Face {
    matrices: [f64; 32],
    camera: Buffer,
    group: BindGroup,
    color: TextureView,
    mips: Box<[(TextureView, BindGroup)]>,
}

pub(in crate::graphics::world) struct Probe {
    pub(in crate::graphics::world) bind: BindGroup,
    edge: u32,
    faces: [Face; FACES],
    depth: TextureView,
    motion: TextureView,
    filter: RenderPipeline,
    schedule: RefCell<FramePlan>,
}

fn due(plan: &mut FramePlan, view: &View, seconds: f64) -> bool {
    let input = &mut plan.facts;
    input[facts::PROBE_ENABLED] = 1.;
    input[facts::PROBE_GENERATION] = 1.;
    input[facts::PROBE_TIME] = seconds;
    input[facts::PROBE_EYE..facts::PROBE_EYE + 3]
        .copy_from_slice(&view.values[frame::EYE..frame::TIME]);
    plan.select();
    plan.state[state::PROBE_CAPTURE] != 0.
}

// Cube children have fixed local orientation. Ask the game's camera owner
// for the projection and inverse at the origin once, then translate that
// rigid view in f64 for each capture without retaining a second camera bank.
fn bases() -> [[f64; 32]; FACES] {
    let mut cameras = Cameras::default();
    cameras.probe(0);
    std::array::from_fn(|face| {
        let start = (role::PROBE0 + face) * camera::LEN;
        let values = &cameras.output[start..start + camera::LEN];
        let mut matrices = [0.; 32];
        matrices[..16].copy_from_slice(&values[camera::PROJECTION..camera::PROJECTION + 16]);
        matrices[16..].copy_from_slice(&values[camera::INVERSE..camera::INVERSE + 16]);
        matrices
    })
}

fn uniforms(view: &View, matrices: &[f64; 32], edge: u32) -> [f32; 244] {
    let mut values = [0.; 244];
    values[..frame::LEN].copy_from_slice(&view.values.map(|x| x as f32));
    values[..32].copy_from_slice(&matrices.map(|x| x as f32));
    let eye = &view.values[frame::EYE..frame::TIME];
    for row in 0..3 {
        let i = frame::VIEW + row;
        values[i + 12] =
            -(matrices[i] * eye[0] + matrices[i + 4] * eye[1] + matrices[i + 8] * eye[2]) as f32;
    }
    values[frame::RESOLUTION..frame::RESOLUTION + 2].fill(edge as f32);
    values.copy_within(..frame::TIME + 1, frame::LEN);
    // No temporal offset, asymmetric headset lens or display mip bias.
    values[241] = 1.;
    values
}

fn mip_filter(device: &Device, input: &BindGroupLayout) -> RenderPipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sky cube filter"),
        bind_group_layouts: &[Some(input)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("sky cube filter"),
        source: ShaderSource::Wgsl(MIP_SHADER.into()),
    });
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("sky cube filter"),
        layout: Some(&layout),
        vertex: VertexState {
            module: &module,
            entry_point: Some("triangle"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some("downsample"),
            compilation_options: Default::default(),
            targets: &[Some(COLOR.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Probe {
    pub(super) fn new(device: &Device, pipes: &Pipelines) -> Self {
        let material = &pipes.loaded().dry;
        Self::with_layout(
            device,
            &pipes.camera,
            &material.layout,
            &material.sampler,
            EDGE,
        )
    }

    /// Both material layouts bind a filtering sampler at 1 and a cube at 4.
    /// Traffic can allocate its smaller cube without loading sea programs.
    pub(in crate::graphics::world) fn with_layout(
        device: &Device,
        camera_layout: &BindGroupLayout,
        layout: &BindGroupLayout,
        linear: &Sampler,
        edge: u32,
    ) -> Self {
        debug_assert!(edge.is_power_of_two());
        let levels = edge.ilog2() + 1;
        let cube = device.create_texture(&TextureDescriptor {
            label: Some("filtered sky cube"),
            size: Extent3d {
                width: edge,
                height: edge,
                depth_or_array_layers: FACES as u32,
            },
            mip_level_count: levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: COLOR,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = cube.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::Cube),
            ..Default::default()
        });
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: Some("reflected sky cube"),
            layout,
            entries: &[sampler(1, linear), image(4, &view)],
        });
        let input = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("one cube level"),
            entries: &[texture_entry(0, TextureViewDimension::D2), sampler_entry()],
        });
        let filter = mip_filter(device, &input);
        let orientations = bases();
        let faces = std::array::from_fn(|i| {
            let camera = device.create_buffer(&BufferDescriptor {
                label: Some("sky cube camera"),
                size: std::mem::size_of::<[f32; 244]>() as BufferAddress,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("sky cube camera"),
                layout: camera_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                }],
            });
            let level = |mip| {
                cube.create_view(&TextureViewDescriptor {
                    dimension: Some(TextureViewDimension::D2),
                    base_array_layer: LAYERS[i],
                    array_layer_count: Some(1),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            };
            let color = level(0);
            let mut previous = color.clone();
            let mips = (1..levels)
                .map(|mip| {
                    let group = device.create_bind_group(&BindGroupDescriptor {
                        label: Some("sky cube downsample"),
                        layout: &input,
                        entries: &[image(0, &previous), sampler(1, linear)],
                    });
                    previous = level(mip);
                    (previous.clone(), group)
                })
                .collect();
            Face {
                matrices: orientations[i],
                camera,
                group,
                color,
                mips,
            }
        });
        let scratch = |format| {
            materials::texture(
                device,
                "sky cube scratch",
                [edge; 2],
                format,
                TextureUsages::RENDER_ATTACHMENT,
                1,
            )
            .create_view(&Default::default())
        };
        Self {
            bind,
            edge,
            faces,
            filter,
            depth: scratch(DEPTH),
            motion: scratch(TextureFormat::Rg16Float),
            schedule: Default::default(),
        }
    }

    pub(in crate::graphics::world) fn invalidate(&mut self) {
        self.schedule.get_mut().state[state::PROBE_GENERATION] = 0.;
    }

    pub(in crate::graphics::world) fn capture_sky(
        &self,
        device: &Device,
        queue: &Queue,
        view: &View,
        seconds: f64,
        mut draw_sky: impl FnMut(&mut RenderPass<'_>, &Frustum),
    ) -> bool {
        let mut plan = self.schedule.borrow_mut();
        if !due(&mut plan, view, seconds) {
            return false;
        }
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("sky cube capture"),
        });
        for face in &self.faces {
            let values = uniforms(view, &face.matrices, self.edge);
            queue.write_buffer(&face.camera, 0, bytemuck::cast_slice(&values));
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("sky cube face"),
                color_attachments: &[
                    Some(attachment(
                        &face.color,
                        Color {
                            r: 0.04,
                            g: 0.06,
                            b: 0.09,
                            a: 1.,
                        },
                        StoreOp::Store,
                    )),
                    Some(attachment(
                        &self.motion,
                        Color::TRANSPARENT,
                        StoreOp::Discard,
                    )),
                ],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &face.group, &[]);
            draw_sky(&mut pass, &visibility::camera(&values));
        }
        for face in &self.faces {
            for (target, source) in face.mips.iter() {
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("sky cube mip"),
                    color_attachments: &[Some(attachment(
                        target,
                        Color::TRANSPARENT,
                        StoreOp::Store,
                    ))],
                    ..Default::default()
                });
                pass.set_pipeline(&self.filter);
                pass.set_bind_group(0, source, &[]);
                pass.draw(0..3, 0..1);
            }
        }
        queue.submit([encoder.finish()]);
        plan.complete(true);
        true
    }
}

fn attachment(view: &TextureView, color: Color, store: StoreOp) -> RenderPassColorAttachment<'_> {
    RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            load: LoadOp::Clear(color),
            store,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_render::{cameras::layout::input, math::transform4};

    fn sample() -> View {
        let mut view = View {
            values: [0.; frame::LEN],
        };
        view.values[frame::EYE..frame::TIME].copy_from_slice(&[3.125, 7., -9.375]);
        view.values[frame::TIME] = 41.;
        view
    }

    #[test]
    fn refresh_cadence_uses_the_last_successful_capture_and_vertical_travel() {
        let mut view = sample();
        let mut plan = FramePlan::default();
        assert!(due(&mut plan, &view, 0.));
        plan.complete(false);
        assert!(due(&mut plan, &view, 0.));
        plan.complete(true);
        view.values[frame::EYE] += 100.;
        view.values[frame::EYE + 1] += 3.99;
        assert!(!due(&mut plan, &view, 0.5));
        view.values[frame::EYE + 1] = 11.;
        assert!(due(&mut plan, &view, 0.5));
        plan.complete(true);
        assert!(!due(&mut plan, &view, 1.499));
        assert!(due(&mut plan, &view, 1.5));
    }

    #[test]
    fn sky_traffic_and_sea_keep_independent_clocks_and_edge_lengths() {
        let mut view = sample();
        let mut sea = FramePlan::default();
        let mut traffic = FramePlan::default();
        assert!(due(&mut sea, &view, 0.125));
        assert!(due(&mut traffic, &view, view.values[frame::TIME]));
        sea.complete(true);
        traffic.complete(true);
        view.values[frame::TIME] += 1.25;
        assert!(!due(&mut sea, &view, 0.125));
        assert!(due(&mut traffic, &view, view.values[frame::TIME]));
        let face = &bases()[0];
        for edge in [64, EDGE] {
            let values = uniforms(&view, face, edge);
            assert_eq!(values[frame::TIME], 42.25);
            assert_eq!(
                &values[frame::RESOLUTION..frame::RESOLUTION + 2],
                &[edge as f32; 2]
            );
        }
    }

    #[test]
    fn translated_faces_match_native_cameras_without_headset_shift_or_jitter() {
        let view = sample();
        let mut cameras = Cameras::default();
        cameras.input[input::POSITION..input::POSITION + 3]
            .copy_from_slice(&view.values[frame::EYE..frame::TIME]);
        cameras.main();
        cameras.probe(0);
        let basis = bases();
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            for (face, matrices) in basis.iter().enumerate() {
                let values = uniforms(&view, matrices, EDGE);
                let start = (role::PROBE0 + face) * camera::LEN;
                let native = &cameras.output[start..start + camera::LEN];
                for i in 0..16 {
                    assert_eq!(values[i], native[camera::PROJECTION + i] as f32);
                    assert!((values[16 + i] - native[camera::INVERSE + i] as f32).abs() < 1e-5);
                }
                assert_eq!(&values[200..236], &values[..36]);
                assert_eq!(&values[236..239], &[0.; 3]);
                assert_eq!(
                    &values[frame::RESOLUTION..frame::RESOLUTION + 2],
                    &[128.; 2]
                );
            }
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn mirror_y_matches_the_cube_sampler_on_all_sides_and_at_both_poles() {
        // Direction, physical array layer and top-left UV obtained by a
        // WebGPU cube lookup at (direction.x, -direction.y, direction.z).
        let rays = [
            ([1., 0.25, -0.5], 0, [0.75, 0.625]),
            ([-1., 0.25, -0.5], 1, [0.25, 0.625]),
            ([0.5, 1., 0.25], 3, [0.75, 0.375]),
            ([0.5, -1., 0.25], 2, [0.75, 0.625]),
            ([0.5, 0.25, 1.], 4, [0.75, 0.625]),
            ([0.5, 0.25, -1.], 5, [0.25, 0.625]),
        ];
        for (face, matrices) in bases().into_iter().enumerate() {
            let ([x, y, z], layer, uv) = rays[face];
            assert_eq!(LAYERS[face], layer);
            let view = transform4(matrices[16..].try_into().unwrap(), [x, y, z, 0.]);
            let clip = transform4(matrices[..16].try_into().unwrap(), view);
            assert!(clip[3] > 0.);
            assert!((0.5 + 0.5 * clip[0] / clip[3] - uv[0]).abs() < 1e-9);
            assert!((0.5 - 0.5 * clip[1] / clip[3] - uv[1]).abs() < 1e-9);
        }
    }
}
