//! Consume the game's weather publication once. A flake box, a drop or a
//! splash stays in the same place while the two eye projections change.
use super::{bloom, materials, Materials, World, COLOR, DEPTH};
use crate::online::weather::{Rain, Snow, SnowData};
use bfe_render::effects as fx;
use wgpu::*;

#[derive(Default)]
pub(super) struct Frame {
    rows: Vec<[f32; 4]>,
    image: Option<usize>,
    instances: u32,
}

// Only batches actually published by the weather host are visible. In
// particular, the cover cache may still be catching up after a long jump.
struct Publication<'a> {
    input: &'a [f64],
    data: &'a [f32],
}
impl<'a> Publication<'a> {
    fn batch(&self, id: u32, stride: usize, params: usize) -> Option<(usize, &'a [f32])> {
        let row = self
            .input
            .get(fx::DRAW_AT..)?
            .as_chunks::<{ fx::DRAW_STRIDE }>().0.iter()
            .take(*self.input.get(fx::IN_DRAWS)? as usize)
            .find(|row| row[0] == fx::KIND_BATCH as f64 && row[1] == id as f64)?;
        let count = row[2] as usize;
        let size = count.checked_mul(stride)?.checked_add(params)?;
        Some((count, self.data.get(row[4] as usize..)?.get(..size)?))
    }
}

impl World {
    pub(crate) fn set_weather(
        &mut self,
        rain: Option<&Rain>,
        snow: Option<&Snow>,
        input: &[f64],
        data: &[f32],
    ) {
        let frame = &mut self.weather;
        frame.rows.clear();
        frame.instances = 0;
        frame.image = None;
        let draws = Publication { input, data };
        if let Some(snow) = snow.and_then(Snow::published) {
            frame.snow(&draws, snow);
        }
        // A rain map has both; its host draws one of them.
        if let Some(rain) = rain.filter(|_| frame.instances == 0) {
            let (ids, cover) = rain.published();
            frame.rain(&draws, ids, cover);
        }
    }
}

// The first nine rows match Conditions in weather.wgsl. The cover cache is
// followed by either the two flake planes and cells, or seeds and impacts.
const HEADER: usize = 9;
impl Frame {
    /// The picture its quads show: the map's own for flakes and Classic's drops,
    /// None for the streaks Enhanced's rain makes for itself.
    fn picture(&self) -> Option<Option<usize>> {
        self.rows.first().filter(|row| row[2] > 0.).map(|_| self.image)
    }
    pub(super) fn counts(&self) -> [u32; 5] {
        if self.instances == 0 {
            [0; 5]
        } else if self.rows[0][2] > 0. {
            [self.instances, 0, 0, 0, 0]
        } else {
            let [sheets, drops, mist, splashes] = self.rows[6].map(|n| n as u32);
            [0, sheets, drops, mist, splashes]
        }
    }

    fn snow(&mut self, draws: &Publication<'_>, snow: SnowData<'_>) {
        let Some((count, p)) = draws.batch(snow.batch, 0, 14) else {
            return;
        };
        let flakes = p[0] as usize;
        if flakes == 0
            || count == 0
            || !count.is_multiple_of(flakes)
            || flakes != snow.flakes.len() / 8
            || count / flakes > snow.boxes.len() / 4
        {
            return;
        }
        self.image = snow.image;
        self.rows.resize(HEADER, [0.; 4]);
        self.rows[0] = [p[12], p[13], p[0], p[1]];
        self.rows[1].copy_from_slice(&p[8..12]);
        self.rows.extend_from_slice(snow.cover.as_chunks::<4>().0);
        self.rows.extend_from_slice(snow.flakes.as_chunks::<4>().0);
        self.rows
            .extend_from_slice(&snow.boxes.as_chunks::<4>().0[..count / flakes]);
        self.instances = count as u32;
    }

    fn rain(&mut self, draws: &Publication<'_>, ids: [u32; 4], cover: &[f32]) {
        let [sheets, drops, mist, impacts] = ids;
        let Some((count, data)) = draws.batch(drops, 4, 23) else {
            return;
        };
        let (seeds, p) = data.split_at(count * 4);
        // Rain::frame publishes a compact tail after the seeds. Regroup its
        // vectors into the aligned shader rows without losing their clock.
        let &[x, y, z, dx, dy, dz, wx, wz, time, range, velocity, variation, width, length, enhanced, _, cell, size, r, g, b, alpha_min, alpha_max] =
            p
        else {
            return;
        };
        let sheet = draws.batch(sheets, 0, 16);
        let sheets = if sheet.is_some() { 3 * 48 } else { 0 };
        // The mist reuses the first 48 drops' seeds.
        let mist = draws.batch(mist, 4, 23).map_or(0, |(n, _)| n.min(count));
        let splashes = draws.batch(impacts, 8, 1);
        let n = splashes.map_or(0, |(n, _)| n);
        self.rows.extend_from_slice(&[
            [cell, size, 0., 0.],
            [r, g, b, 1.],
            [x, y, z, time],
            [dx, dy, dz, range],
            [wx, wz, velocity, variation],
            [width, length, alpha_min, alpha_max],
            [sheets as f32, count as f32, mist as f32, n as f32],
            sheet.map_or([0.; 4], |(_, s)| [s[10], s[11], s[12], s[13]]),
            [
                enhanced,
                sheet.map_or(0., |(_, s)| s[9]),
                splashes.map_or(0., |(_, s)| s[n * 8]),
                0.,
            ],
        ]);
        self.rows.extend_from_slice(cover.as_chunks::<4>().0);
        self.rows.extend_from_slice(seeds.as_chunks::<4>().0);
        if let Some((n, s)) = splashes {
            // Each impact publishes a location/time, normal and the kind
            // (expanding ring or airborne droplets), in separate planes.
            for i in 0..n {
                let j = 4 * n + 3 * i;
                self.rows.push(s.as_chunks::<4>().0[i]);
                self.rows.push([s[j], s[j + 1], s[j + 2], s[n * 7 + i]]);
            }
        }
        self.instances = (sheets + count + mist + n) as u32;
    }
}

pub(super) struct Pipelines {
    layout: BindGroupLayout,
    sampler: Sampler,
    variants: [RenderPipeline; 2],
}
impl Pipelines {
    pub(super) fn new(device: &Device, camera: &BindGroupLayout, depth: &BindGroupLayout) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("weather"),
            entries: &[0, 1, 2].map(|binding| BindGroupLayoutEntry {
                binding,
                count: None,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: match binding {
                    0 => BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    1 => BindingType::Sampler(SamplerBindingType::Filtering),
                    _ => BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
            }),
        });
        let pipeline = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("weather"),
            bind_group_layouts: &[Some(camera), Some(depth), Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("weather"),
            source: ShaderSource::Wgsl(
                concat!(include_str!("../camera.wgsl"), include_str!("weather.wgsl")).into(),
            ),
        });
        let variants = [COLOR, bloom::WIDE].map(|format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("weather"),
                layout: Some(&pipeline),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleStrip,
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
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(ColorTargetState {
                            format,
                            blend: Some(BlendState::ALPHA_BLENDING),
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
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            sampler,
            variants,
        }
    }
}

pub(super) struct Resident {
    data: Buffer,
    picture: Option<Option<usize>>,
    bind: BindGroup,
    instances: u32,
}

impl Resident {
    pub(super) fn active(&self) -> bool {
        self.instances > 0
    }

    pub(super) fn update(
        slot: &mut Option<Self>,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        if frame.instances == 0 {
            if let Some(active) = slot {
                active.instances = 0;
            }
            return Ok(());
        }
        let bytes: &[u8] = bytemuck::cast_slice(&frame.rows);
        if slot
            .as_ref()
            .is_none_or(|v| v.data.size() < bytes.len() as BufferAddress || v.picture != frame.picture())
        {
            let capacity = bytes.len().next_power_of_two();
            if capacity > device.limits().max_storage_buffer_binding_size as usize {
                return Err("weather exceeds adapter buffer capacity".into());
            }
            let data = device.create_buffer(&BufferDescriptor {
                label: Some("weather conditions and instances"),
                size: capacity as BufferAddress,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let picture = frame.picture();
            let image = if let Some(own) = picture {
                own
                    .and_then(|id| materials.images.get(id))
                    .unwrap_or(&materials.white)
                    .clone()
            } else {
                const SIZE: usize = bfe_environment::layout::rain::STREAK_SIZE;
                let mut pixels = vec![0; SIZE * SIZE * 4];
                bfe_environment::weather::streaks(&mut pixels);
                let image = materials::texture(
                    device,
                    "rain streaks",
                    [SIZE as u32; 2],
                    COLOR,
                    TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                    1,
                );
                materials::write(queue, &image, &pixels);
                image.create_view(&Default::default())
            };
            let bind = device.create_bind_group(&BindGroupDescriptor {
                label: Some("precipitation"),
                layout: &pipes.layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: data.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&pipes.sampler),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&image),
                    },
                ],
            });
            *slot = Some(Self {
                data,
                picture,
                bind,
                instances: 0,
            });
        }
        let active = slot.as_mut().unwrap();
        queue.write_buffer(&active.data, 0, bytes);
        active.instances = frame.instances;
        Ok(())
    }
    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
    ) -> usize {
        if self.instances == 0 {
            return 0;
        }
        pass.set_pipeline(&pipes.variants[usize::from(wide)]);
        pass.set_bind_group(1, depth, &[]);
        pass.set_bind_group(2, &self.bind, &[]);
        pass.draw(0..4, 0..self.instances);
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packets(draws: &[[usize; 3]]) -> Vec<f64> {
        let mut input = vec![0.; fx::DRAW_AT + fx::DRAW_STRIDE * draws.len()];
        input[fx::IN_DRAWS] = draws.len() as f64;
        for (row, &[id, count, at]) in input[fx::DRAW_AT..]
            .as_chunks_mut::<{ fx::DRAW_STRIDE }>().0.iter_mut()
            .zip(draws)
        {
            row[0] = fx::KIND_BATCH as f64;
            row[1] = id as f64;
            row[2] = count as f64;
            row[4] = at as f64;
        }
        input
    }

    #[test]
    fn snow_reuses_flakes_and_only_uploads_visible_cells() {
        let input = packets(&[[7, 4, 0]]);
        let mut params = [0.; 14];
        params[..2].copy_from_slice(&[2., 0.02]);
        params[8..].copy_from_slice(&[1., 0.7, 0.6, 0.8, 1.5, 2.]);
        let source = SnowData {
            batch: 7,
            image: Some(9),
            cover: &[-1., 2., 3., 4.],
            flakes: &[0.5; 16],
            boxes: &[2., 0., 0., 0.2, 1., 2., 3., 1., 0., 0., 0., 0.],
        };
        let mut frame = Frame::default();
        frame.snow(
            &Publication {
                input: &input,
                data: &params,
            },
            source,
        );
        assert_eq!(frame.instances, 4);
        assert_eq!(frame.image, Some(9));
        // The rain of another look must not keep this picture, nor this one its streaks.
        assert_eq!(frame.picture(), Some(Some(9)));
        assert_eq!(frame.rows[0], [1.5, 2., 2., 0.02]);
        assert_eq!(frame.rows[1], [1., 0.7, 0.6, 0.8]);
        assert_eq!(frame.rows[HEADER], [-1., 2., 3., 4.]);
        assert_eq!(frame.rows.len(), HEADER + 1 + 4 + 2);
        assert_eq!(frame.rows.last(), Some(&[1., 2., 3., 1.]));
    }

    #[test]
    fn rain_uses_published_batches_and_reassembles_paired_splashes() {
        let mut frame = Frame::default();
        let ids = [4, 3, 2, 1];
        let cover = [0.; 4];
        let mut data = vec![0.; 27];
        data[..4].copy_from_slice(&[0.1, 0.2, 0.3, 0.4]);
        data[4 + 8] = 7.;
        data[4 + 14] = 1.;
        data[4 + 16..4 + 18].copy_from_slice(&[1., 2.]);
        data.extend_from_slice(&[
            1., 2., 3., 4., 1., 2., 3., 4., 0., 1., 0., 0., 1., 0., 0., 1., 4.25,
        ]);
        let truncated = packets(&[[3, 1, 0]]);
        frame.rain(
            &Publication {
                input: &truncated,
                data: &data[..26],
            },
            ids,
            &cover,
        );
        assert_eq!(frame.instances, 0);
        let input = packets(&[[3, 1, 0], [1, 2, 27]]);
        frame.rain(
            &Publication {
                input: &input,
                data: &data,
            },
            ids,
            &cover,
        );
        assert_eq!(frame.instances, 3);
        assert_eq!(frame.picture(), None);
        assert_eq!(frame.rows[6], [0., 1., 0., 2.]);
        assert_eq!(frame.rows[2][3], 7.);
        assert_eq!(frame.rows[8][2], 4.25);
        assert_eq!(frame.rows[HEADER + 1], [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(frame.rows[HEADER + 2], [1., 2., 3., 4.]);
        assert_eq!(frame.rows[HEADER + 3], [0., 1., 0., 0.]);
        assert_eq!(frame.rows[HEADER + 4], [1., 2., 3., 4.]);
        assert_eq!(frame.rows[HEADER + 5], [0., 1., 0., 1.]);
    }
}
