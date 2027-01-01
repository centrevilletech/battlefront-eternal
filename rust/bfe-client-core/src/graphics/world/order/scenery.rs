//! The map compacts repeated props into batches. Their record numbers,
//! centers and admissions still belong to individual placements.
use super::{
    list::{Draw, Key, List, Tie},
    super::{visibility, Mesh, ADD, ALPHA},
};
use bfe_content_native::{loader::MaterialKind, BattleContent, GameFamily};
use bfe_render::{instances as draw, math};

#[derive(Default)]
pub(in crate::graphics) struct Buckets {
    ids: Vec<(u32, bool)>,
    paired_props: bool,
}

impl Buckets {
    /// Scene admission counts both the sky (moved to the front by the
    /// uploader) and folded terrain overviews (absent from the mesh list).
    pub(in crate::graphics) fn new(content: &BattleContent) -> Self {
        let mut ids = Vec::with_capacity(content.world.len());
        let mut skies = 0;
        for (id, source) in content
            .world
            .iter()
            .filter(|s| {
                s.material.kind == MaterialKind::Sky
                    || (s.geometry.vertices != 0 && !s.geometry.indices.is_empty())
            })
            .enumerate()
        {
            let material = &source.material;
            if material.kind == MaterialKind::Sky {
                skies += usize::from(
                    source.geometry.vertices != 0 && !source.geometry.indices.is_empty(),
                );
            } else if !(material.kind == MaterialKind::Terrain
                && material.far
                && source.name == "far-terrain")
            {
                let paired = material.extended.is_none() || material.double_sided;
                ids.push((id as u32, paired));
            }
        }
        ids.splice(..0, std::iter::repeat_n((0, false), skies));
        Self {
            ids,
            paired_props: content.family == GameFamily::Swbf2,
        }
    }

    /// Look up the uploaded mesh for a non-sky admission. Sky placeholders
    /// precede the sorted IDs, and a folded terrain overview leaves a gap.
    pub(in crate::graphics::world) fn mesh_index(&self, id: u32) -> Option<usize> {
        let index = self.ids.partition_point(|&(n, _)| n <= id).checked_sub(1)?;
        (self.ids[index].0 == id).then_some(index)
    }

    pub(in crate::graphics::world) fn resolve(
        &self,
        index: usize,
        placed: bool,
        double: bool,
    ) -> (u32, bool) {
        if placed {
            (index as u32, double && self.paired_props)
        } else {
            self.ids
                .get(index)
                .copied()
                .unwrap_or((index as u32, double))
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::graphics::world) struct Placed {
    row: u32,
    key: Option<Key>,
    near: bool,
    far: bool,
}

impl Placed {
    pub(in crate::graphics::world) fn new(row: usize) -> Self {
        Self {
            row: row as u32,
            key: None,
            near: true,
            far: false,
        }
    }

    pub(in crate::graphics::world) fn publish(
        &mut self,
        record: &[f64; draw::REC_STRIDE],
        world: &math::Mat4,
        near: bool,
        far: bool,
    ) -> bool {
        let s = &record[draw::REC_SPHERE..];
        let center = math::sphere_to_world(world, &[s[0], s[1], s[2]], 0.).0;
        let next = Self {
            key: Some(Key::instance(record, center)),
            near,
            far,
            ..*self
        };
        if *self == next {
            return false;
        }
        *self = next;
        true
    }
}

pub(in crate::graphics::world) struct Scenery {
    pub(in crate::graphics::world) id: u32,
    pub(in crate::graphics::world) placed: Box<[Placed]>,
}

impl Scenery {
    fn key(&self, slot: usize, distant: bool, center: [f64; 3]) -> Option<(Key, Tie)> {
        if let Some(placed) = self.placed.get(slot) {
            if !(if distant { placed.far } else { placed.near }) {
                return None;
            }
            let key = placed
                .key
                .unwrap_or_else(|| Key::at(center, placed.row as usize));
            Some((key, Tie::Placed(placed.row)))
        } else {
            Some((Key::at(center, self.id as usize), Tie::Bucket(slot as u32)))
        }
    }
}

impl List {
    pub(super) fn scenery(
        &mut self,
        meshes: &[Vec<Mesh>; 4],
        source: usize,
        distant: bool,
        frustum: &math::Frustum,
    ) {
        for (phase, items) in meshes.iter().enumerate().take(ADD + 1).skip(ALPHA) {
            for (mesh, m) in items.iter().enumerate() {
                if !(if source == 1 && distant {
                    m.far
                } else {
                    m.near
                }) {
                    continue;
                }
                let visibility::Placements::Static(bounds) = &m.placements else {
                    continue;
                };
                for (slot, bounds) in bounds.iter().enumerate() {
                    let Some(center) = bounds.visible_center(frustum) else {
                        continue;
                    };
                    let Some((key, tie)) = m.order.key(slot, distant, center) else {
                        continue;
                    };
                    self.push(
                        key,
                        tie,
                        Draw::Mesh {
                            bank: source as u8,
                            phase: phase as u8,
                            mesh: mesh as u32,
                            slot: slot as u32,
                        },
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_uses_the_static_mesh_index_after_sky_reordering() {
        let buckets = Buckets {
            ids: vec![(0, false), (0, false), (0, true), (1, true), (3, false)],
            ..Default::default()
        };
        assert_eq!(buckets.mesh_index(0), Some(2));
        assert_eq!(buckets.mesh_index(1), Some(3));
        assert_eq!(buckets.mesh_index(2), None);
        assert_eq!(buckets.mesh_index(3), Some(4));
        assert_eq!(buckets.mesh_index(4), None);
    }

    #[test]
    fn moving_placed_keys_use_the_authored_sphere_and_individual_admissions() {
        let mut scenery = Scenery {
            id: 8,
            placed: Box::new([Placed::new(13), Placed::new(8)]),
        };
        let bounds = [9., 9., 9.];
        assert_eq!(
            scenery.key(0, false, bounds),
            Some((Key::at(bounds, 13), Tie::Placed(13)))
        );
        assert_eq!(scenery.key(1, true, bounds), None);
        let mut record = [0.; draw::REC_STRIDE];
        record[draw::REC_SPHERE..][..4].copy_from_slice(&[1., 2., -3., 7.]);
        record[draw::REC_BLEND..].copy_from_slice(&[2., 3., 4., 99.]);
        let mut m = [
            -2., 0., 0., 0., 0., 3., 0., 0., 0., 0., 1., 0., 11., 5., 8., 1.,
        ];
        assert!(scenery.placed[0].publish(&record, &m, false, true));
        assert!(!scenery.placed[0].publish(&record, &m, false, true));
        assert_eq!(scenery.key(0, false, bounds), None);
        assert_eq!(
            scenery.key(0, true, bounds),
            Some((Key::instance(&record, [9., 11., 5.]), Tie::Placed(13)))
        );
        assert!(scenery.key(1, false, bounds).is_some());
        m[14] = 10.;
        assert!(scenery.placed[0].publish(&record, &m, true, false));
        assert_eq!(
            scenery.key(0, false, bounds).unwrap().0.center,
            [9., 11., 7.]
        );
        assert!(scenery.placed[0].publish(&record, &m, false, false));
        assert!(scenery.key(0, false, bounds).is_none() && scenery.key(0, true, bounds).is_none());
    }
}
