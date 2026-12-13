//! Static geometry can combine a room and the roof above it. Use GL's
//! triangle admission while the source indices are still available. Keep
//! the colour buffer for contiguous ranges and compact only split ranges.
use super::super::{Mesh, Pipeline, World};
use super::{opaque, Maps, Sun};
use crate::graphics::map;
use bfe_render::{
    instances as draw,
    math::{self, Frustum},
    static_depth::{DepthGeometry, Region},
    static_world::Geometry,
};
use std::ops::Range;
use wgpu::{util::DeviceExt, Buffer, BufferUsages, Device, IndexFormat, RenderPass};

impl World {
    pub(crate) fn set_shadow_regions(&mut self, regions: impl Iterator<Item = Region>) {
        // Several directionals can use the same room. Its triangle
        // membership depends only on the volume, not the light direction.
        self.sun.regions.clear();
        for region in regions {
            if self.sun.room(&region).is_none() {
                self.sun.regions.push(region);
            }
        }
    }
}

impl Sun {
    // The lighting bank can repack several rooms into the same slot over
    // time. Select by the authored volume, independently of that slot.
    pub(super) fn room(&self, region: &Region) -> Option<usize> {
        self.regions.iter().position(|r| {
            r.inverse == region.inverse && r.half == region.half && r.radius == region.radius
        })
    }
}

#[derive(Default)]
pub(super) struct Room {
    meshes: Vec<Draw>,
    opaque: [Vec<Draw>; 3],
}

struct Draw {
    index: usize,
    range: Range<u32>,
    compact: Option<Buffer>,
}

impl Room {
    fn push(&mut self, side: Option<usize>, draw: Draw) {
        match side {
            Some(i) => self.opaque[i].push(draw),
            None => self.meshes.push(draw),
        }
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        meshes: &[Mesh],
        frustum: &Frustum,
        pipeline: &Pipeline,
        clip: bool,
    ) {
        // An unknown volume still needs the per-fragment clip, even for
        // ordinary opaque meshes. Known rooms already selected triangles.
        for (batch, program) in self.opaque.iter().zip(&pipeline.opaque_caster) {
            draw_batch(pass, meshes, frustum, batch, (!clip).then_some(program));
        }
        pass.set_pipeline(&pipeline.caster);
        draw_batch(pass, meshes, frustum, &self.meshes, None);
    }
}

fn draw_batch(
    pass: &mut RenderPass<'_>,
    meshes: &[Mesh],
    frustum: &Frustum,
    batch: &[Draw],
    opaque: Option<&wgpu::RenderPipeline>,
) {
    let mut bind = opaque;
    for draw in batch {
        let mesh = &meshes[draw.index];
        let Some(instances) = mesh.placements.visible(frustum) else {
            continue;
        };
        let indices = draw.compact.as_ref().unwrap_or(&mesh.indices);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        if let Some(program) = bind.take() {
            pass.set_pipeline(program);
        }
        if opaque.is_none() {
            pass.set_vertex_buffer(1, mesh.instances.slice(..));
            pass.set_bind_group(1, &mesh.material.front, &[]);
        }
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(draw.range.clone(), 0, instances);
    }
}

fn geometry(vertices: &[map::Vertex], index: Vec<u32>) -> DepthGeometry {
    DepthGeometry {
        geometry: Geometry {
            vertices: vertices.iter().flat_map(|v| v.position).collect(),
            stride: 12,
            index,
            index_width: 4,
            interleaved: false,
            fabric: false,
            tree_groups: None,
            attributes: Vec::new(),
            bounds: [0.; 10],
        },
        cells: Vec::new(),
        layer: 0,
        clipped: 0,
    }
}

fn subset(depth: &DepthGeometry, volume: &Region) -> Option<(Range<u32>, Vec<u32>)> {
    let cells = depth.in_region(volume);
    match cells.as_slice() {
        [] => None,
        [only] => Some((only.first..only.end, Vec::new())),
        _ => {
            let n = cells.iter().map(|c| (c.end - c.first) as usize).sum();
            let mut indices = Vec::with_capacity(n);
            for cell in cells {
                indices.extend_from_slice(
                    &depth.geometry.index[cell.first as usize..cell.end as usize],
                );
            }
            Some((0..n as u32, indices))
        }
    }
}

impl Maps {
    pub(in crate::graphics::world) fn admit_static(
        &mut self,
        device: &Device,
        sun: &Sun,
        index: usize,
        mut mesh: map::Mesh,
    ) {
        let side = opaque::fixed(mesh.blend, &mesh.transforms, mesh.double_sided);
        self.statics.push(
            side,
            Draw {
                index,
                range: 0..mesh.indices.len() as u32,
                compact: None,
            },
        );
        if self.rooms.is_empty() {
            return;
        }
        // World meshes have one transform. An independent preview may
        // instance a mesh itself. Keep the shader clip for such inputs.
        let [transform] = mesh.transforms.as_slice() else {
            self.rooms.clear();
            return;
        };
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_KIND] = 2.;
        let world = transform.map(f64::from);
        row[draw::REC_WORLD..][..16].copy_from_slice(&world);
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for v in &mesh.vertices {
            for (k, x) in v.position.map(f64::from).into_iter().enumerate() {
                lo[k] = lo[k].min(x);
                hi[k] = hi[k].max(x);
            }
        }
        row[draw::REC_BOX..][..3].copy_from_slice(&lo);
        row[draw::REC_BOX + 3..][..3].copy_from_slice(&hi);
        let mut depth = None;
        for (room, region) in self.rooms.iter_mut().zip(&sun.regions) {
            // Reject a whole outdoor batch before touching its indices.
            if !region.instance(&row) {
                continue;
            }
            // DepthGeometry indexes the CPU vertices directly. Check once,
            // and only on meshes that overlap an authored room.
            if depth.is_none()
                && mesh
                    .indices
                    .iter()
                    .any(|&i| i as usize >= mesh.vertices.len())
            {
                return;
            }
            let depth = depth
                .get_or_insert_with(|| geometry(&mesh.vertices, std::mem::take(&mut mesh.indices)));
            let volume = Region {
                inverse: math::mul(&region.inverse, &world),
                ..*region
            };
            let Some((range, indices)) = subset(depth, &volume) else {
                continue;
            };
            let compact = (!indices.is_empty()).then(|| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("regional shadow triangles"),
                    contents: bytemuck::cast_slice(&indices),
                    usage: BufferUsages::INDEX,
                })
            });
            room.push(
                side,
                Draw {
                    index,
                    range,
                    compact,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use three::Matrix4;

    #[test]
    fn a_wall_crossing_the_doorway_keeps_whole_triangles_but_not_the_roof() {
        let vertices = [
            [3., 0., 0.],
            [15., 0., 0.],
            [15., 3., 0.],
            [0., 10., 0.],
            [2., 10., 0.],
            [2., 10., 2.],
            [-1., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
        ]
        .map(|position| map::Vertex {
            position,
            ..Default::default()
        });
        let mesh = geometry(&vertices, (0..9).collect());
        let mut volume = Region {
            inverse: Matrix4::default().elements,
            half: [1.; 3],
            radius: None,
        };
        assert_eq!(subset(&mesh, &volume), Some((0..6, vec![0, 1, 2, 6, 7, 8])));
        volume.inverse[12] = -13.;
        assert_eq!(subset(&mesh, &volume), Some((0..3, vec![])));
        volume.radius = Some(1.);
        volume.inverse[12] = -24.;
        assert!(subset(&mesh, &volume).is_none());
    }
}
