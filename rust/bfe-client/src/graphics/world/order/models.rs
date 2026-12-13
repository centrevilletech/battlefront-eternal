//! A pose, including the first-person append, can feed several eyes.
//! Keep the original world-space key only for records which actually blend.
use super::{
    list::{Draw, Key, List, Tie},
    Faces,
};
use crate::graphics::{
    actors,
    map::Blend,
    materials::{self, Materials},
};
use bfe_render::{instances as draw, view};
use std::ops::Range;
use wgpu::{BindGroupLayout, Device};

#[derive(Clone, Copy)]
struct Record {
    key: Key,
    effect: Option<u32>,
    back_first: bool,
}

#[derive(Default)]
pub(in crate::graphics) struct Publication {
    records: Vec<Record>,
    view: Vec<Option<u32>>,
    view_start: usize,
}

impl Publication {
    pub(in crate::graphics) fn clear(&mut self) {
        self.records.clear();
        self.begin_view();
    }

    pub(in crate::graphics) fn begin_view(&mut self) {
        self.view_start = self.records.len();
        self.view.clear();
    }

    /// Count references before any wgpu-specific cull or missing model can
    /// compact the view list. A skipped arm must leave the next index intact.
    pub(in crate::graphics) fn view_row(&mut self, row: &[f64; draw::REC_STRIDE]) {
        if matches!(
            row[draw::REC_KIND],
            draw::KIND_BLENDED | draw::KIND_BLENDED_RIGID
        ) {
            self.view.push(None);
        }
    }

    pub(in crate::graphics) fn actor(
        &mut self,
        row: &[f64; draw::REC_STRIDE],
        center: [f64; 3],
        blend: Blend,
        single_pass: bool,
    ) -> Option<u32> {
        if !matches!(blend, Blend::Alpha | Blend::Add) {
            return None;
        }
        let slot = self.records.len() as u32;
        if let Some(view) = self.view.last_mut() {
            *view = Some(slot);
        }
        self.records.push(Record {
            key: Key::instance(row, center),
            effect: None,
            back_first: row[draw::REC_FLAGS] as u32 & 3 == 2 && !single_pass,
        });
        Some(slot)
    }

    /// The foreground list is already ordered. Resolve its references
    /// before appending flashes, which share storage but use model IDs.
    pub(in crate::graphics) fn view_order(&mut self, rows: &[f64]) {
        for (slot, row) in rows[view::IN_FIRST_DRAW..]
            .as_chunks::<{ view::DRAW }>()
            .0
            .iter()
            .take((rows[view::IN_DRAWS] as usize).min(view::MAX_DRAWS))
            .enumerate()
        {
            if row[view::D_PROGRAM] == -1. {
                let index = row[view::D_GEOMETRY] as usize;
                if self.view.is_empty() {
                    if let Some(part) = self.records[self.view_start..].get_mut(index) {
                        part.key = Key::view(slot);
                    }
                } else if let Some(&Some(index)) = self.view.get(index) {
                    self.records[index as usize].key = Key::view(slot);
                }
            }
        }
    }

    pub(in crate::graphics) fn effect(&mut self, source: super::Effect) -> u32 {
        let slot = self.records.len() as u32;
        self.records.push(Record {
            key: source.key,
            effect: Some(source.row),
            // Both ACTOR_GLOW and ACTOR_BASIC declare back then front.
            back_first: true,
        });
        slot
    }
}

impl super::Effect {
    pub(in crate::graphics) fn view(slot: usize) -> Self {
        Self {
            key: Key::view(slot),
            row: slot as u32,
        }
    }
}

/// A faded character may have several material groups in one geometry
/// record. Draw all of its back groups before the first front group.
struct Group {
    faces: Faces,
    indices: Range<u32>,
}

pub(super) struct Model {
    pub(super) phase: usize,
    piece: u32,
    record: Record,
    publication: u32,
    groups: Range<usize>,
}

impl Model {
    pub(super) fn emit(&self, list: &mut List, index: u32) {
        let tie = self.record.effect.map_or(Tie::Actor(index), Tie::Effect);
        list.push(self.record.key, tie, Draw::Model(index));
    }
}

#[derive(Default)]
pub(in crate::graphics::world) struct Models {
    pub(super) banks: [Vec<Model>; 3],
    groups: Vec<Group>,
}

impl Models {
    pub(in crate::graphics::world) fn clear(&mut self) {
        for bank in &mut self.banks {
            bank.clear();
        }
        self.groups.clear();
    }

    pub(in crate::graphics::world) fn active(&self, bank: usize) -> bool {
        !self.banks[bank].is_empty()
    }

    /// Faded opaque costumes and cutouts still write depth in sorted order.
    pub(in crate::graphics::world) fn writes_near_depth(&self) -> bool {
        self.banks[1].iter().any(|m| m.phase == super::super::SOLID)
    }

    pub(in crate::graphics::world) fn push(
        &mut self,
        device: &Device,
        layout: &BindGroupLayout,
        materials: &mut Materials,
        key: materials::Key,
        actors: &actors::Actors,
        draw: &actors::Draw,
    ) {
        let publication = draw.order.expect("blended actor key");
        let record = actors.order.records[publication as usize];
        let faces = Faces::new(
            device,
            layout,
            materials,
            key,
            record.back_first,
            draw.mirrored,
        );
        let start = self.groups.len();
        self.groups.push(Group {
            faces,
            indices: draw.indices.clone(),
        });
        let mut admit = |bank: usize| {
            let entries = &mut self.banks[bank];
            if let Some(last) = entries.last_mut().filter(|m| m.publication == publication) {
                debug_assert_eq!(last.groups.end, start);
                last.groups.end = start + 1;
            } else {
                entries.push(Model {
                    phase: super::super::phase(key),
                    piece: draw.piece,
                    record,
                    publication,
                    groups: start..start + 1,
                });
            }
        };
        if draw.near {
            admit(1 + usize::from(draw.view));
        }
        if draw.far {
            admit(0);
        }
    }

    pub(super) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, model: &Model) -> usize {
        let groups = &self.groups[model.groups.clone()];
        let slots = model.piece..model.piece + 1;
        if model.record.back_first {
            for group in groups {
                let back = group.faces.back.as_ref().expect("paired actor material");
                pass.set_bind_group(1, back, &[]);
                pass.draw_indexed(group.indices.clone(), 0, slots.clone());
            }
        }
        for group in groups {
            pass.set_bind_group(1, &group.faces.front, &[]);
            pass.draw_indexed(group.indices.clone(), 0, slots.clone());
        }
        groups.len() * (1 + usize::from(model.record.back_first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_faces_require_an_actual_double_sided_blend_and_respect_single_pass_sources() {
        let mut keys = Publication::default();
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_FLAGS] = 2.;
        for blend in [Blend::Opaque, Blend::Cutout] {
            assert_eq!(keys.actor(&row, [0.; 3], blend, false), None);
        }
        for (flags, single_pass, paired) in [
            (2., false, true),
            (10., false, true),
            (2., true, false),
            (0., false, false),
            (1., false, false),
        ] {
            row[draw::REC_FLAGS] = flags;
            let i = keys
                .actor(&row, [0.; 3], Blend::Alpha, single_pass)
                .unwrap();
            assert_eq!(keys.records[i as usize].back_first, paired);
        }
        let i = keys.effect(super::super::Effect::view(3));
        assert!(keys.records[i as usize].back_first);
        keys.clear();
        assert_eq!(keys.actor(&row, [0.; 3], Blend::Add, false), Some(0));
    }

    #[test]
    fn first_person_indices_resolve_after_world_publication_and_ignore_unrelated_handles() {
        let mut keys = Publication::default();
        let mut row = [0.; draw::REC_STRIDE];
        keys.actor(&row, [0., 0., 3.], Blend::Alpha, false);
        keys.begin_view();
        keys.view_row(&row); // an opaque part
        row[draw::REC_KIND] = draw::KIND_BLENDED;
        keys.view_row(&row);
        keys.actor(&row, [0., 0., 1.], Blend::Alpha, false);
        keys.view_row(&row); // a culled part
        keys.view_row(&row);
        keys.actor(&row, [0., 0., 2.], Blend::Add, false);
        let mut rows = vec![0.; view::IN_FIRST_DRAW + 4 * view::DRAW];
        rows[view::IN_DRAWS] = 4.;
        for (r, (program, index)) in rows[view::IN_FIRST_DRAW..]
            .as_chunks_mut::<{ view::DRAW }>()
            .0
            .iter_mut()
            .zip([(-1., 2.), (0., 1.), (-1., 0.), (-1., 1.)])
        {
            r[view::D_PROGRAM] = program;
            r[view::D_GEOMETRY] = index;
        }
        keys.view_order(&rows);
        keys.effect(super::super::Effect::view(1));
        assert_eq!(keys.records[0].key.center, [0., 0., 3.]);
        assert_eq!(keys.records[1].key, Key::view(2));
        assert_eq!(keys.records[2].key, Key::view(0));
        assert_eq!(keys.records[3].key, Key::view(1));
    }

    #[test]
    fn warmed_pose_reuses_records_and_blended_view_indices() {
        let mut keys = Publication::default();
        let mut row = [0.; draw::REC_STRIDE];
        row[draw::REC_KIND] = draw::KIND_BLENDED_RIGID;
        let mut pose = || {
            keys.clear();
            for i in 0..1024 {
                keys.actor(&row, [0., 0., f64::from(i)], Blend::Alpha, false);
            }
            keys.begin_view();
            for i in 0..32 {
                keys.view_row(&row);
                keys.actor(&row, [0., 0., f64::from(i)], Blend::Add, false);
            }
            keys.records.len()
        };
        assert_eq!(pose(), 1056);
        let (len, allocations) = bfe_test_alloc::measure_thread(pose);
        assert_eq!((len, allocations), (1056, 0));
    }
}
