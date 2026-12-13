//! Opaque world-space triangles only write depth. Group them once by the
//! hardware cull mode, independent of the colour material and cascade.
use super::super::{Blend, Pipeline, Resident, IDENTITY, SOLID};
use std::ops::Range;
use wgpu::{Face, IndexFormat, RenderPass};

// Same order as the authored sides: front, back, both.
pub(super) const CULL: [Option<Face>; 3] = [Some(Face::Back), Some(Face::Front), None];

fn side(authored: u8, mirrored: bool) -> usize {
    if authored < 2 {
        usize::from(authored) ^ usize::from(mirrored)
    } else {
        2
    }
}

// Only fixed world meshes go through this check. Live placements can
// change their transform and winding after upload.
pub(super) fn fixed(blend: Blend, transforms: &[[f32; 16]], double_sided: bool) -> Option<usize> {
    (blend == Blend::Opaque && transforms == [IDENTITY]).then_some(if double_sided { 2 } else { 0 })
}

#[derive(Default)]
pub(in crate::graphics::world) struct Opaque {
    ranges: [Vec<Range<u32>>; 3],
}

impl Opaque {
    pub(in crate::graphics::world) fn clear(&mut self) {
        for ranges in &mut self.ranges {
            ranges.clear();
        }
    }

    pub(in crate::graphics::world) fn push(
        &mut self,
        indices: Range<u32>,
        face: u8,
        mirrored: bool,
    ) {
        let ranges = &mut self.ranges[side(face, mirrored)];
        // Keep holes (including non-casters and cutouts) and never complete
        // a partial triangle with indices from a different draw.
        if let Some(last) = ranges
            .last_mut()
            .filter(|r| r.end == indices.start && r.len().is_multiple_of(3))
        {
            last.end = indices.end;
        } else {
            ranges.push(indices);
        }
    }
}

// Both paths consume the same posed vertices and indices. A cutout draw
// also binds identity slot zero, even for a heated piece.
pub(super) fn draw_actors(pass: &mut RenderPass<'_>, world: &Resident, pipeline: &Pipeline) {
    let batches = &world.opaque_casters.ranges;
    if !world.casters.is_empty() {
        world.draw_actors(pass, false, SOLID, false);
    } else if batches.iter().all(Vec::is_empty) {
        return;
    } else {
        pass.set_vertex_buffer(0, world.vertices.slice(..));
        pass.set_index_buffer(world.indices.slice(..), IndexFormat::Uint32);
    }
    for (ranges, program) in batches.iter().zip(&pipeline.opaque_caster) {
        if !ranges.is_empty() {
            pass.set_pipeline(program);
            for range in ranges {
                pass.draw_indexed(range.clone(), 0, 0..1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_culling_matches_the_caster_fragment_for_every_side() {
        for authored in 0..=3 {
            for mirrored in [true, false] {
                for ccw in [true, false] {
                    let front = ccw != mirrored;
                    let discard = authored < 2 && front != (authored == 0);
                    let face = if ccw { Face::Front } else { Face::Back };
                    assert_eq!(CULL[side(authored, mirrored)] == Some(face), discard);
                }
            }
        }
    }

    #[test]
    fn only_adjacent_triangles_with_the_same_effective_face_merge() {
        let mut batches = Opaque::default();
        batches.push(0..3, 0, false);
        batches.push(3..9, 1, true);
        batches.push(12..15, 0, false); // 9..12 belongs to a cutout.
        batches.push(15..18, 0, true);
        batches.push(18..21, 1, false);
        batches.push(21..24, 2, true);
        batches.push(24..27, 3, false);
        batches.push(27..31, 0, false);
        batches.push(31..34, 0, false);
        assert_eq!(batches.ranges[0], [0..9, 12..15, 27..31, 31..34]);
        assert_eq!(
            batches.ranges[1].as_slice(),
            std::slice::from_ref(&(15..21))
        );
        assert_eq!(
            batches.ranges[2].as_slice(),
            std::slice::from_ref(&(21..27))
        );
        batches.clear();
        assert!(batches.ranges.iter().all(Vec::is_empty));
    }

    #[test]
    fn fixed_geometry_requires_one_identity_and_no_alpha_test() {
        let mut mirror = IDENTITY;
        mirror[0] = -1.;
        assert_eq!(fixed(Blend::Opaque, &[IDENTITY], false), Some(0));
        assert_eq!(fixed(Blend::Opaque, &[IDENTITY], true), Some(2));
        assert_eq!(fixed(Blend::Cutout, &[IDENTITY], true), None);
        assert_eq!(fixed(Blend::Opaque, &[mirror], false), None);
        assert_eq!(fixed(Blend::Opaque, &[IDENTITY, mirror], true), None);
    }
}
