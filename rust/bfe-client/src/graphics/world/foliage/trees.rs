//! Select source groups with the game's retained selector. Both eyes share
//! one ranked list, one instance buffer and the matching original-card mask.
use super::{selection, View};
use bfe_render::{
    cameras::layout::shader_frame as frame,
    scene::layout::{
        scene_canopy_header as h, scene_canopy_selection as s, scene_canopy_view as v,
    },
    scene_canopies::CanopySelection,
    static_layout::{CANOPIES_LEAVES as LEAVES, CANOPIES_MAX_GROUPS as GROUPS},
};

pub(super) type Leaf = [f32; 8];
pub(super) type Groups = [f32; GROUPS];
pub(super) const CAPACITY: usize = GROUPS * LEAVES;

pub(super) struct Crowns {
    primary: CanopySelection,
    secondary: Option<Box<CanopySelection>>,
    pub ids: Groups,
    pub leaves: Vec<Leaf>,
    pub count: usize,
}

fn selector(spheres: impl ExactSizeIterator<Item = [f64; 4]>) -> CanopySelection {
    let mut result = CanopySelection::default();
    result.reserve(spheres.len(), 1);
    for (dst, src) in result.bounds.as_chunks_mut::<4>().0.iter_mut().zip(spheres) {
        *dst = src;
    }
    result
}

// Use the eye's own exact asymmetric frustum. Rank by the same centre in
// both lists so the closest twelve of their union fit in the existing slots.
fn select(
    selector: &mut CanopySelection,
    view: &View,
    eye: [f64; 3],
    candidates: &mut [(usize, f64)],
) -> usize {
    let values = &mut selector.view;
    values[v::GENERATION] = 1.;
    // CanopySelection caches the camera by world and projection. In stereo,
    // moving the other eye can change the ranking centre independently.
    if values[v::EYE..v::EYE + 3] != eye {
        values[v::CAMERA] += 1.;
    }
    values[v::ENABLED] = 1.;
    values[v::LAYERS] = 1.;
    values[v::NODE_LAYERS] = 1.;
    values[v::PROJECTION..v::PROJECTION + 16]
        .copy_from_slice(&view.values[frame::PROJECTION..][..16]);
    values[v::VIEW..v::VIEW + 16].copy_from_slice(&view.values[frame::VIEW..][..16]);
    values[v::WORLD..v::WORLD + 16].copy_from_slice(&selection::world(view).elements);
    values[v::EYE..v::EYE + 3].copy_from_slice(&eye);
    let count = selector.select();
    for (dst, row) in candidates[..count]
        .iter_mut()
        .zip(selector.output[h::STRIDE..].as_chunks::<{ s::STRIDE }>().0)
    {
        *dst = (row[s::ID] as usize, row[s::DISTANCE]);
    }
    count
}

impl Crowns {
    pub fn new(spheres: impl ExactSizeIterator<Item = [f64; 4]>) -> Self {
        Self {
            primary: selector(spheres),
            secondary: None,
            ids: [0.; GROUPS],
            leaves: vec![[0.; 8]; CAPACITY],
            count: 0,
        }
    }

    pub fn publish<'a>(
        &mut self,
        view: &View,
        eyes: Option<&[View; 2]>,
        eye: [f64; 3],
        leaves: impl Fn(usize) -> (&'a [f32], &'a [f32], &'a [f32]),
    ) {
        let mut candidates = [(0, 0.); GROUPS * 2];
        let first = eyes.map_or(view, |pair| &pair[0]);
        let mut count = select(&mut self.primary, first, eye, &mut candidates);
        if let Some([_, right]) = eyes {
            let other = self.secondary.get_or_insert_with(|| {
                Box::new(selector(
                    self.primary.bounds.as_chunks::<4>().0.iter().copied(),
                ))
            });
            count += select(other, right, eye, &mut candidates[count..]);
            candidates[..count].sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        }
        self.count = 0;
        for &(id, _) in &candidates[..count] {
            let key = (id + 1) as f32;
            if self.ids[..self.count].contains(&key) {
                continue;
            }
            let slot = self.count;
            self.count += 1;
            if self.ids[slot] != key {
                self.ids[slot] = key;
                let (center, size, shade) = leaves(id);
                for (i, leaf) in self.leaves[slot * LEAVES..][..LEAVES]
                    .iter_mut()
                    .enumerate()
                {
                    leaf[..3].copy_from_slice(&center[i * 3..][..3]);
                    leaf[3..5].copy_from_slice(&size[i * 2..][..2]);
                    leaf[5..].copy_from_slice(&shade[i * 3..][..3]);
                }
            }
            if self.count == GROUPS {
                break;
            }
        }
        self.ids[self.count..].fill(0.);
    }
}
