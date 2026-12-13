//! Immutable map geometry and fixed generator streams. Only the compact
//! visible-slot table in the uniform changes as the camera moves.
use super::{buffer, kind, materials, publication::Centres, Layer, LAYERS};
use crate::graphics::{compressed::MipFilter, map::Image};
use bfe_render::{fountain_resources as source, pixel_math::V8};
use wgpu::*;

pub(super) fn atlas(device: &Device, queue: &Queue) -> TextureView {
    let mut encoder = device.create_command_encoder(&Default::default());
    let filter = MipFilter::new(device);
    let texture = materials::upload_image(
        device,
        queue,
        &mut encoder,
        &filter,
        Image::rgba(256, 128, source::atlas::<V8>()),
    )
    .expect("the fixed two-cell fountain atlas fits a WebGPU texture");
    queue.submit([encoder.finish()]);
    texture
}

pub(super) struct Mesh {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
}

impl Mesh {
    fn new(device: &Device, vertices: &[f32], indices: &[u16]) -> Self {
        Self {
            vertices: buffer(
                device,
                "fountain surface",
                bytemuck::cast_slice(vertices),
                BufferUsages::VERTEX,
            ),
            indices: buffer(
                device,
                "fountain triangles",
                bytemuck::cast_slice(indices),
                BufferUsages::INDEX,
            ),
            count: indices.len() as u32,
        }
    }

    fn grid(device: &Device, kind: usize) -> Self {
        let base = source::geometry(kind, 2).unwrap().base.unwrap();
        Self::new(device, &base.data, &base.index)
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, first: u32, count: u32) {
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint16);
        pass.draw_indexed(0..self.count, 0, first..first + count);
    }
}

// The outer water follows each authored radius. Keep the f64 intermediates
// used by the publisher for both discs, including the 1 cm lift over stock.
pub(super) fn pool(centres: &Centres, tier: bool) -> (Vec<f32>, Vec<u16>) {
    let basins: Vec<_> = centres.iter().copied().filter(|b| b[3] > 0.).collect();
    if tier {
        let (v, i) = source::basin_tiers::<V8>(&basins);
        return (v, i.into_iter().map(|v| v as u16).collect());
    }
    const SIDES: u16 = 32;
    let mut points = Vec::new();
    let mut indices = Vec::new();
    for [x, y, z, r] in basins {
        let base = (points.len() / 3) as u16;
        let level = (y + 0.01) as f32;
        points.extend([x as f32, level, z as f32]);
        for k in 0..=SIDES {
            let angle = f64::from(k) / f64::from(SIDES) * std::f64::consts::TAU;
            points.extend([
                (x + angle.cos() * r) as f32,
                level,
                (z + angle.sin() * r) as f32,
            ]);
        }
        for k in 1..=SIDES {
            indices.extend([base, base + k + 1, base + k]);
        }
    }
    (points, indices)
}

// Preserve seed order and splash-event phases. The fourth lane identifies
// the visible source block and draw half. No per-eye instance upload.
pub(super) fn seeds(layer: Layer) -> Option<(Vec<[f32; 4]>, u32)> {
    let (kind, variant) = layer.descriptor();
    let stride = match kind {
        kind::JET_PARTICLES => 3,
        kind::JET_ROPES => 1,
        _ => return None,
    };
    let g = source::geometry(kind, variant)?;
    let rows = g
        .rows
        .chunks_exact(stride)
        .enumerate()
        .map(|(i, seed)| {
            let mut row = [0.; 4];
            row[..stride].copy_from_slice(seed);
            row[3] = (i / g.per + (variant as usize & 1) * source::FOUNTAINS) as f32;
            row
        })
        .collect();
    Some((rows, g.per as u32))
}

struct Stream {
    buffer: Buffer,
    per: u32,
}

pub(super) struct Geometry {
    pub pools: [Mesh; 2],
    core: Mesh,
    film: Mesh,
    strip: Mesh,
    streams: [Option<Stream>; LAYERS.len()],
}

impl Geometry {
    pub(super) fn new(device: &Device, centres: &Centres) -> Self {
        let streams = LAYERS.map(|layer| {
            seeds(layer).map(|(rows, per)| Stream {
                buffer: buffer(
                    device,
                    "fountain fixed seeds",
                    bytemuck::cast_slice(&rows),
                    BufferUsages::VERTEX,
                ),
                per,
            })
        });
        Self {
            pools: [false, true].map(|tier| {
                let (v, i) = pool(centres, tier);
                Mesh::new(device, &v, &i)
            }),
            core: Mesh::grid(device, kind::JET_CORE),
            film: Mesh::grid(device, kind::JET_FILM),
            strip: Mesh::grid(device, kind::JET_ROPES),
            streams,
        }
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, index: usize, shown: u32) {
        match LAYERS[index] {
            Layer::Core => self.core.draw(pass, 0, shown),
            Layer::Film(near) => {
                self.film
                    .draw(pass, u32::from(near) * source::FOUNTAINS as u32, shown);
            }
            layer => {
                let stream = self.streams[index].as_ref().unwrap();
                let count = stream.per * shown;
                if matches!(layer, Layer::Ropes(_)) {
                    pass.set_vertex_buffer(1, stream.buffer.slice(..));
                    self.strip.draw(pass, 0, count);
                } else {
                    pass.set_vertex_buffer(0, stream.buffer.slice(..));
                    pass.draw(0..4, 0..count);
                }
            }
        }
    }
}
