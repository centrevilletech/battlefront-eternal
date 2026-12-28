//! Bind the shared scenery records to the renderer's instanced meshes.
//! Model batches can interleave records. Preserve their original slot numbers
//! for visibility, lighting, history and the near/distant overlap in space.
use super::{lamps, order, visibility, Mesh, Resident, World};
use crate::{graphics::map, static_scene::Admission};
use bfe_content_native::placed::Part;
use bfe_render::{instances as draw, math};
use three::Matrix4;

type Record = [f64; draw::REC_STRIDE];
type Transform = [f32; 16];

pub(in crate::graphics) struct Binding {
    row: usize,
    // A rigid attachment may have its bone baked into the instance matrix.
    // Store only the local offset so a moving parent does not apply it twice.
    local: Option<Box<[f64; 16]>>,
}

impl Binding {
    pub(in crate::graphics) fn new(row: usize, part: &Part, initial: Option<Transform>) -> Self {
        let local = initial
            .filter(|m| *m != part.matrix.map(|f| f as f32))
            .and_then(|m| {
                let mut inverse = Matrix4 {
                    elements: part.matrix,
                };
                inverse.invert();
                let local = math::mul(&inverse.elements, &m.map(f64::from));
                (local[15].abs() > 1e-8 && local.iter().all(|f| f.is_finite()))
                    .then(|| Box::new(local))
            });
        Self { row, local }
    }

    fn matrix(&self, world: &[f64; 16]) -> Transform {
        self.local
            .as_ref()
            .map_or(*world, |local| math::mul(world, local))
            .map(|f| f as f32)
    }
}

/// Locations 6–9 hold the current transform. Three affine rows suffice for
/// motion. Location 13 carries near/far admission, pulse and the placement
/// code (0 for world, 1 for props, 2 for props receiving full shadows).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Instance {
    now: Transform,
    previous: [f32; 12],
    state: [f32; 4],
}

impl Instance {
    pub(super) fn fixed(now: Transform) -> Self {
        Self::new(now, now, [1., 1., 1., 0.])
    }

    fn new(now: Transform, old: Transform, state: [f32; 4]) -> Self {
        let previous = std::array::from_fn(|k| old[k / 4 + 4 * (k % 4)]);
        Self {
            now,
            previous,
            state,
        }
    }
}

struct Group {
    bindings: Vec<Binding>,
    order: Box<[order::Placed]>,
    order_dirty: bool,
    instances: Vec<Instance>,
    local: visibility::Bounds,
    lamps: Option<usize>,
    dirty: bool,
    bounds_dirty: bool,
}

#[derive(Default)]
pub(in crate::graphics) struct Frame {
    pub(in crate::graphics) buckets: order::Buckets,
    first: usize,
    groups: Vec<Group>,
    published: bool,
    far_count: usize,
    moved: usize,
}

impl Frame {
    pub(in crate::graphics) fn new(
        first: usize,
        meshes: &[map::Mesh],
        bindings: Vec<Vec<Binding>>,
    ) -> Self {
        debug_assert_eq!(meshes.len(), bindings.len());
        let groups = meshes
            .iter()
            .zip(bindings)
            .map(|(mesh, bindings)| {
                debug_assert_eq!(mesh.transforms.len(), bindings.len());
                let instances = mesh
                    .transforms
                    .iter()
                    .map(|&m| Instance::new(m, m, [1., 0., 1., 1.]))
                    .collect();
                Group {
                    order: if matches!(mesh.blend, map::Blend::Alpha | map::Blend::Add) {
                        bindings.iter().map(|b| order::Placed::new(b.row)).collect()
                    } else {
                        Box::default()
                    },
                    order_dirty: false,
                    instances,
                    bindings,
                    local: visibility::Bounds::local(&mesh.vertices),
                    lamps: lamps::Frame::first_slot(mesh),
                    dirty: false,
                    bounds_dirty: false,
                }
            })
            .collect();
        Self {
            first,
            groups,
            ..Default::default()
        }
    }

    pub(super) fn lookup(&self, mesh: usize) -> Option<(usize, &[Instance])> {
        let group = mesh.checked_sub(self.first)?;
        Some((group, &self.groups.get(group)?.instances))
    }

    pub(super) fn order(&self, group: Option<usize>) -> Box<[order::Placed]> {
        group
            .map(|i| self.groups[i].order.clone())
            .unwrap_or_default()
    }

    pub(super) fn counts(&self) -> [usize; 2] {
        [self.moved, self.far_count]
    }

    fn apply(
        &mut self,
        (records, first): (&[Record], usize),
        eye: [f64; 3],
        space: Option<[f64; 2]>,
        portals: Option<&crate::portals::PortalCuller>,
        lamps: &mut lamps::Frame,
        floor: Option<&crate::floor_shadow::FloorShadow>,
    ) {
        self.far_count = 0;
        self.moved = 0;
        for group in &mut self.groups {
            for (index, (binding, instance)) in
                group.bindings.iter().zip(&mut group.instances).enumerate()
            {
                if binding.row < first {
                    continue;
                }
                let Some(row) = records.get(binding.row) else {
                    continue;
                };
                let world = row[draw::REC_WORLD..].first_chunk::<16>().unwrap();
                let now = binding.matrix(world);
                let visible = portals.is_none_or(|p| p.record_visible(binding.row))
                    && now.iter().all(|f| f.is_finite());
                let [near, far] = if !visible {
                    [false, false]
                } else if let Some(band) = space {
                    bands(row, world, eye, band)
                } else {
                    [true, false]
                };
                if let Some(key) = group.order.get_mut(index) {
                    group.order_dirty |= key.publish(row, world, near, far);
                }
                self.far_count += usize::from(far);
                let gain = row[draw::REC_LOOK + 3] as f32;
                let pose = if visible { now } else { instance.now };
                // The floor test follows the shared record, even for a
                // rigid attachment with an extra local bone transform.
                let placed = if self.published && pose == instance.now && instance.state[0] > 0. {
                    instance.state[3]
                } else {
                    let receive = row[draw::REC_RECEIVE_SHADOW] > 0.5
                        && floor.is_none_or(|f| f.receives(row));
                    1. + f32::from(receive)
                };
                let state = [f32::from(near), f32::from(far), gain, placed];
                let old = if self.published && (instance.state[0] > 0. || instance.state[1] > 0.) {
                    instance.now
                } else {
                    pose
                };
                let next = Instance::new(pose, old, state);
                if next.now != instance.now {
                    self.moved += 1;
                    group.bounds_dirty = true;
                    if let Some(base) = group.lamps {
                        lamps.move_placement(
                            base + index,
                            std::array::from_fn(|i| f64::from(pose[12 + i])),
                        );
                    }
                }
                if *instance != next {
                    *instance = next;
                    group.dirty = true;
                }
            }
        }
        self.published = true;
    }

    pub(super) fn upload(&mut self, queue: &wgpu::Queue, world: &mut Resident) {
        world.distant_placements = self.far_count != 0;
        for mesh in world.meshes[1].iter_mut().flatten() {
            if let Some(index) = mesh.group {
                let group = &mut self.groups[index];
                if group.order_dirty {
                    mesh.order.placed.copy_from_slice(&group.order);
                    group.order_dirty = false;
                }
                if group.dirty {
                    group.upload(queue, mesh);
                    group.dirty = false;
                    group.bounds_dirty = false;
                }
            }
        }
    }
}

impl Group {
    fn upload(&self, queue: &wgpu::Queue, mesh: &mut Mesh) {
        // Changes to pulse, visibility or motion history don't move a box.
        if self.bounds_dirty {
            if let visibility::Placements::Static(boxes) = &mut mesh.placements {
                for (bounds, m) in boxes.iter_mut().zip(&self.instances) {
                    *bounds = self.local.transformed(&m.now);
                }
            }
        }
        mesh.near = self.instances.iter().any(|i| i.state[0] > 0.);
        mesh.far = self.instances.iter().any(|i| i.state[1] > 0.);
        queue.write_buffer(&mesh.instances, 0, bytemuck::cast_slice(&self.instances));
    }
}

fn bands(row: &Record, world: &[f64; 16], eye: [f64; 3], range: [f64; 2]) -> [bool; 2] {
    let sphere = &row[draw::REC_SPHERE..];
    let (center, radius) =
        math::sphere_to_world(world, &[sphere[0], sphere[1], sphere[2]], sphere[3]);
    let d = (0..3)
        .map(|i| (center[i] - eye[i]).powi(2))
        .sum::<f64>()
        .sqrt();
    crate::static_scene::placement_bands(
        row[draw::REC_KIND],
        d,
        radius,
        (range[0] - 30.).max(0.),
        range[1],
    )
}

impl World {
    pub(crate) fn place_scenery(
        &mut self,
        source: &Admission,
        view: &crate::scene::View,
        space: Option<[f64; 2]>,
        stereo: bool,
        floor: Option<&crate::floor_shadow::FloorShadow>,
        region: Option<&crate::shadows::RegionalShadow>,
    ) {
        let eye = view.values[bfe_render::cameras::layout::shader_frame::EYE..][..3]
            .try_into()
            .unwrap();
        // Do not use a single eye's visibility mask for both sides of a
        // doorway. Each eye still has its own frustum and depth tests.
        let portals = (!stereo && source.portals.is_active()).then_some(&source.portals);
        let update = !self.placements.published
            || space.is_some()
            || source.ground_anims.is_some()
            || source.bird_flock.is_some()
            || !source.animations.is_empty()
            || !source.energy_records.is_empty()
            || source.portals.is_active();
        // Fish occupy the last records and never cast shadows. Moving just
        // those leaves the static transforms and shadow selection intact.
        let first = if update { Some(0) } else {
            source.fish.as_ref().map(|fish| source.records.len().saturating_sub(fish.record_count()))
        };
        if let Some(first) = first {
            self.placements
                .apply((&source.records, first), eye, space, portals, &mut self.lamps, floor);
        }
        let groups = self.placements.groups.iter().map(|group| {
            group
                .bindings
                .iter()
                .zip(&group.instances)
                .map(|(binding, instance)| (binding.row, instance.state[0] > 0.))
        });
        self.sun.select_props(
            view,
            source.shadow_distance,
            region,
            update,
            &source.records,
            groups,
        );
    }
}

#[cfg(test)]
impl World {
    pub(in crate::graphics) fn test_placement(&mut self, row: Record, band: Option<[f64; 2]>) {
        if self.placements.groups.is_empty() {
            let meshes = &self.pending.as_ref().unwrap().meshes;
            self.placements = Frame::new(
                0,
                meshes,
                vec![vec![Binding {
                    row: 0,
                    local: None,
                }]],
            );
        }
        self.placements
            .apply((&[row], 0), [0.; 3], band, None, &mut self.lamps, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_follows_parent_rotation_and_keeps_the_last_affine_rows() {
        let mut local = super::super::IDENTITY.map(f64::from);
        local[12] = 12.;
        let binding = Binding {
            row: 1,
            local: Some(Box::new(local)),
        };
        let m = binding.matrix(&[
            0., 1., 0., 0., -1., 0., 0., 0., 0., 0., 1., 0., 3., 2., 1., 1.,
        ]);
        assert_eq!(m[12..], [3., 14., 1., 1.]);
        let current = Instance::new(super::super::IDENTITY, m, [1.; 4]);
        assert_eq!(
            current.previous,
            [0., -1., 0., 3., 1., 0., 0., 14., 0., 0., 1., 1.]
        );
        assert_eq!(std::mem::size_of::<Instance>(), 128);
    }

    #[test]
    fn solid_sections_overlap_and_transparent_sections_change_bands_once() {
        let mut record = [0.; draw::REC_STRIDE];
        let mut matrix = super::super::IDENTITY.map(f64::from);
        record[draw::REC_SPHERE + 3] = 60.;
        matrix[14] = -480.;
        let admitted = |r: &Record, m: &[f64; 16]| bands(r, m, [0.; 3], [500., 560.]);
        assert_eq!(admitted(&record, &matrix), [true, true]);
        matrix[14] = -630.;
        assert_eq!(admitted(&record, &matrix), [false, true]);
        for kind in [draw::KIND_BLENDED, draw::KIND_BLENDED_RIGID] {
            record[draw::REC_KIND] = kind;
            matrix[14] = -529.9;
            assert_eq!(admitted(&record, &matrix), [true, false]);
            matrix[14] = -530.;
            assert_eq!(admitted(&record, &matrix), [false, true]);
        }
    }
}
