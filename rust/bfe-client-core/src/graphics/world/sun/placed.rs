//! Placed models share the colour instance buffer. The depth pass uses
//! contiguous subranges of that buffer so an excluded copy between two
//! casters cannot leak into either the full or moving-only map.
use super::{frame, RegionalShadow, Sun, View};
use super::super::{Blend, Mesh, Pipeline, Resident, SOLID};
use wgpu::{BindGroup, Device, RenderPass};
use bfe_render::{instances as draw, math::Frustum};
use std::ops::Range;

type Record = [f64; draw::REC_STRIDE];
type Volume = ([f64; 16], [f64; 3], Option<f64>);

#[derive(PartialEq)]
struct Selection {
    eye: [f64; 3],
    sun: [f64; 3],
    distance: f64,
    // An overflow light selection can put a different volume in the same slot.
    region: Option<Volume>,
}

#[derive(Default)]
pub(super) struct Placed {
    last: Option<Selection>,
    batches: Vec<Batch>,
    ranges: Vec<Range<u32>>,
}

struct Batch {
    runs: Range<usize>,
    cutout: bool,
}

// Mesh order is fixed at upload. Avoid walking every material bank again
// on every frame and every cascade, especially on heavily instanced maps.
#[derive(Default)]
pub(super) struct Sources {
    groups: Vec<(usize, usize, usize)>,
}

impl Sources {
    fn new(banks: &[Vec<Mesh>]) -> Self {
        let mut sources = Self::default();
        for (phase, meshes) in banks.iter().enumerate().skip(SOLID) {
            for (index, mesh) in meshes.iter().enumerate() {
                if let Some(group) = mesh.group {
                    sources.groups.push((phase, index, group));
                }
            }
        }
        sources
    }
}

pub(super) struct Caster {
    phase: usize,
    index: usize,
    group: usize,
    material: Option<BindGroup>,
    visible: Range<u32>,
}

impl Caster {
    // Both maps use the same projection. Cull the group just once.
    pub(super) fn cull(&mut self, meshes: &[Vec<Mesh>], frustum: &Frustum) {
        self.visible = meshes[self.phase][self.index]
            .placements
            .visible(frustum)
            .unwrap_or_default();
    }
}

impl Sun {
    // A stationary camera and static props keep their selection. Moving the
    // eye alone needn't republish any transforms or material state.
    pub(in crate::graphics::world) fn select_props(
        &mut self,
        view: &View,
        distance: f64,
        region: Option<&RegionalShadow>,
        changed: bool,
        records: &[Record],
        groups: impl Iterator<Item = impl Iterator<Item = (usize, bool)>>,
    ) {
        if self.quality.count == 0 {
            self.placed.last = None;
            return;
        }
        let selection = Selection {
            eye: view.values[frame::EYE..][..3].try_into().unwrap(),
            sun: view.sun_direction(),
            distance,
            region: region.map(|r| (r.volume.inverse, r.volume.half, r.volume.radius)),
        };
        if !changed && self.placed.last.as_ref() == Some(&selection) {
            return;
        }
        let casters = &mut self.placed;
        casters.batches.clear();
        casters.ranges.clear();
        casters.batches.reserve(groups.size_hint().0);
        casters.ranges.reserve(records.len());
        for group in groups {
            let first = casters.ranges.len();
            let mut cutout = false;
            for (index, (id, near)) in group.enumerate() {
                let Some(row) = records.get(id).filter(|_| near) else {
                    continue;
                };
                if row[draw::REC_FLAGS] as u32 & draw::NO_SHADOW != 0
                    || !(1. ..=4.).contains(&row[draw::REC_KIND])
                {
                    continue;
                }
                let at = row[draw::REC_WORLD + 12..][..3].try_into().unwrap();
                let d = crate::shadows::shadow_distance(selection.eye, at, selection.sun, distance);
                if d < distance && region.is_none_or(|r| r.volume.instance(row)) {
                    // A blended material can independently request alpha
                    // testing in the depth pass, just like a fading actor.
                    cutout = row[draw::REC_FLAGS] as u32 & 4 != 0 && row[draw::REC_TEXTURES] >= 0.;
                    let index = index as u32;
                    if let Some(run) = casters.ranges[first..]
                        .last_mut()
                        .filter(|r| r.end == index)
                    {
                        run.end += 1;
                    } else {
                        casters.ranges.push(index..index + 1);
                    }
                }
            }
            casters.batches.push(Batch {
                runs: first..casters.ranges.len(),
                cutout,
            });
        }
        casters.last = Some(selection);
    }
}

impl Placed {
    pub(super) fn selected(&self) -> bool {
        self.last.is_some()
    }

    // Resolve the much smaller active set once, before replaying it across
    // cascades. Paired translucent faces use the single original caster side.
    pub(super) fn prepare(&self, world: &mut Resident, device: &Device, pipeline: &Pipeline) {
        let active = &mut world.shadows.props;
        active.clear();
        if !self.selected() {
            world.shadows.sources = None;
            return;
        }
        let sources = world
            .shadows
            .sources
            .get_or_insert_with(|| Sources::new(&world.meshes[1]));
        active.reserve(sources.groups.len());
        for &(phase, index, group) in &sources.groups {
            let Some(batch) = self.batches.get(group) else {
                continue;
            };
            if batch.runs.is_empty() {
                continue;
            }
            let mut key = world.meshes[1][phase][index].key;
            let blend = if batch.cutout {
                Blend::Cutout
            } else {
                Blend::Opaque
            };
            let material = (key.blend != blend).then(|| {
                key.blend = blend;
                world
                    .materials
                    .group(device, &pipeline.materials, key)
                    .clone()
            });
            active.push(Caster {
                phase,
                index,
                group,
                material,
                visible: 0..0,
            });
        }
    }

    pub(super) fn draw(&self, world: &Resident, pass: &mut RenderPass<'_>) {
        for caster in &world.shadows.props {
            let mesh = &world.meshes[1][caster.phase][caster.index];
            self.draw_group(mesh, caster, pass);
        }
    }

    fn draw_group(&self, mesh: &Mesh, caster: &Caster, pass: &mut RenderPass<'_>) {
        let visible = &caster.visible;
        if visible.is_empty() {
            return;
        }
        let batch = &self.batches[caster.group];
        let mut bound = false;
        for run in &self.ranges[batch.runs.clone()] {
            let span = run.start.max(visible.start)..run.end.min(visible.end);
            if span.is_empty() {
                continue;
            }
            if !bound {
                pass.set_vertex_buffer(0, mesh.vertices.slice(..));
                pass.set_vertex_buffer(1, mesh.instances.slice(..));
                pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.set_bind_group(
                    1,
                    caster.material.as_ref().unwrap_or(&mesh.material.front),
                    &[],
                );
                bound = true;
            }
            pass.draw_indexed(0..mesh.count, 0, span);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_render::{shader, static_depth::Region};
    use three::Matrix4;

    fn prop(kind: f64, x: f64, y: f64) -> Record {
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_KIND] = kind;
        row[draw::REC_WORLD..][..16].copy_from_slice(&Matrix4::default().elements);
        row[draw::REC_WORLD + 12] = x;
        row[draw::REC_WORLD + 13] = y;
        row
    }

    fn camera() -> View {
        let mut view = View {
            values: [0.; shader::FRAME_FLOATS],
        };
        view.values[frame::SUN_DIRECTION + 1] = -1.;
        view.values[frame::SHADOW_STRENGTH] = 1.;
        view
    }

    #[test]
    fn interleaved_copies_keep_their_instance_numbers_and_projected_range() {
        let mut view = camera();
        let mut sun = Sun::default();
        sun.update(&view, 2, 1024, None, None);
        let mut rows = [
            prop(2., 0., 120.), // The shadow of this high prop lands at the eye.
            prop(2., 70., 0.),
            prop(2., 1., 0.),
            prop(2., 2., 0.),
            prop(2., 3., 0.),
            prop(2., 4., 0.),
            prop(draw::KIND_BLENDED_RIGID, 10., 0.),
            prop(0., 0., 0.),
        ];
        rows[2][draw::REC_FLAGS] = f64::from(draw::NO_SHADOW);
        rows[6][draw::REC_FLAGS] = 4.;
        let groups = || {
            [
                &[
                    (3, true),
                    (0, true),
                    (2, true),
                    (4, false),
                    (5, true),
                    (1, true),
                ][..],
                &[(6, true)],
                &[(7, true), (99, true)],
            ]
            .into_iter()
            .map(|group| group.iter().copied())
        };
        sun.select_props(&view, 70., None, true, &rows, groups());
        let placed = &sun.placed;
        assert_eq!(placed.ranges, [0..2, 4..5, 0..1]);
        assert_eq!(placed.batches[0].runs, 0..2);
        assert_eq!(placed.batches[1].runs, 2..3);
        assert!(placed.batches[1].cutout);
        assert!(placed.batches[2].runs.is_empty());
        // An eye change alone must refresh caster distance. A correction
        // to the source flag must also take effect with a stationary eye.
        view.values[frame::EYE] = 100.;
        sun.select_props(&view, 70., None, false, &rows, groups());
        assert_eq!(sun.placed.ranges.len(), 1);
        assert_eq!(sun.placed.ranges[0], 5..6);
        rows[6][draw::REC_TEXTURES] = -1.;
        sun.select_props(&view, 350., None, true, &rows, groups());
        assert_eq!(sun.placed.ranges, [0..2, 4..6, 0..1]);
        assert!(!sun.placed.batches[1].cutout);
        sun.update(&view, 0, 0, None, None);
        sun.select_props(&view, 350., None, false, &rows, groups());
        assert!(!sun.placed.selected());
    }

    #[test]
    fn doorway_admission_uses_bounds_and_tracks_a_repacked_light() {
        let view = camera();
        let mut sun = Sun::default();
        let mut light = RegionalShadow {
            slot: 4,
            direction: [0., -1., 0.],
            volume: Region {
                inverse: Matrix4::default().elements,
                half: [5.; 3],
                radius: None,
            },
        };
        let mut rows = [prop(2., 10., 0.), prop(2., 12., 0.), prop(1., 10., 0.)];
        rows[0][draw::REC_BOX..][..6].copy_from_slice(&[-1., -1., -1., 1., 1., 1.]);
        rows[2][draw::REC_SPHERE + 3] = 1.;
        let groups = || std::iter::once((0..rows.len()).map(|id| (id, true)));
        sun.update(&view, 1, 1024, Some(&light), None);
        sun.select_props(&view, 70., Some(&light), true, &rows, groups());
        assert_eq!(sun.placed.ranges, [0..1, 2..3]);
        light.volume.inverse[12] = -12.;
        sun.select_props(&view, 70., Some(&light), false, &rows, groups());
        assert_eq!(sun.placed.ranges.len(), 1);
        assert_eq!(sun.placed.ranges[0], 0..3);
        light.volume.radius = Some(1.);
        light.volume.inverse[12] = -20.;
        sun.select_props(&view, 70., Some(&light), false, &rows, groups());
        assert!(sun.placed.ranges.is_empty());
    }
}
