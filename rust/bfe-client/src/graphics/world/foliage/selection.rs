//! The GL selector owns a private VAO. Keep the same authored patch order,
//! radial and view-depth rules here, but stream only visible u32 instance IDs.
//! A single head-centred pose turns both eyes' cards and the shadow caster.
use super::View;
use bfe_render::{
    cameras::layout::shader_frame as slot,
    foliage::BOUNDS,
    math::{self, Frustum},
};
use std::collections::HashMap;
use three::{Matrix4, Quaternion};

#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Basis {
    eye_time: [f32; 4],
    right_end: [f32; 4],
    up_stereo: [f32; 4],
    back: [f32; 4],
}

pub(super) struct Camera {
    pub basis: Basis,
    pub eye: [f64; 3],
    back: [f64; 3],
    end: f64,
    left: Frustum,
    right: Option<Frustum>,
}

fn frustum(view: &View) -> Frustum {
    let projection = std::array::from_fn(|i| view.values[slot::PROJECTION + i]);
    let matrix = std::array::from_fn(|i| view.values[slot::VIEW + i]);
    Frustum::from_matrix(&math::mul(&projection, &matrix))
}

pub(super) fn world(view: &View) -> Matrix4 {
    let mut matrix = Matrix4::default();
    matrix.from_array(&view.values, slot::VIEW).invert();
    matrix
}

fn position(view: &View) -> [f64; 3] {
    std::array::from_fn(|i| view.values[slot::EYE + i])
}

impl Camera {
    pub fn new(view: &View, eyes: Option<&[View; 2]>) -> Self {
        // OpenXR adds room translation and head rotation after publishing
        // the player camera. The optical axes can differ on canted displays.
        let (matrix, eye, left, right) = if let Some([a, b]) = eyes {
            let mut rotation = Quaternion::default();
            rotation.set_from_rotation_matrix(&world(a));
            let mut other = Quaternion::default();
            other.set_from_rotation_matrix(&world(b));
            rotation.slerp(&other, 0.5);
            let mut matrix = Matrix4::default();
            matrix.make_rotation_from_quaternion(&rotation);
            let (a_eye, b_eye) = (position(a), position(b));
            let eye = std::array::from_fn(|i| (a_eye[i] + b_eye[i]) * 0.5);
            (matrix, eye, frustum(a), Some(frustum(b)))
        } else {
            (world(view), position(view), frustum(view), None)
        };
        let axis = |at: usize| std::array::from_fn(|i| matrix.elements[at + i]);
        let row = |[x, y, z]: [f64; 3], w: f64| [x, y, z, w].map(|n| n as f32);
        let end = view.values[slot::FADE + 1];
        let back = axis(8);
        Self {
            basis: Basis {
                eye_time: row(eye, view.values[slot::TIME]),
                right_end: row(axis(0), end),
                up_stereo: row(axis(4), f64::from(eyes.is_some())),
                back: row(back, 0.),
            },
            eye,
            back,
            end,
            left,
            right,
        }
    }

    // Paused views and stationary cameras can advance wind without walking
    // every nearby patch. Optical and distance setting changes still invalidate.
    pub fn same_visibility(&self, other: &Self) -> bool {
        let same = |a: &Frustum, b: &Frustum| {
            a.planes
                .iter()
                .zip(&b.planes)
                .all(|(a, b)| a.c == b.c && a.n == b.n)
        };
        self.eye == other.eye
            && self.back == other.back
            && self.end == other.end
            && same(&self.left, &other.left)
            && match (&self.right, &other.right) {
                (Some(a), Some(b)) => same(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    fn visible(&self, b: &[f64; BOUNDS], grass: bool) -> bool {
        let [x, y, z, cx, cy, cz, radius, cull, authored] = *b;
        let delta = [x - self.eye[0], y - self.eye[1], z - self.eye[2]];
        if cull.is_finite() && delta[0].hypot(delta[2]) > cull {
            return false;
        }
        let max = if authored == 0. || authored.is_nan() {
            self.end
        } else {
            authored
        };
        let depth = -(delta[0] * self.back[0] + delta[1] * self.back[1] + delta[2] * self.back[2]);
        let margin = if grass { 0. } else { 20. };
        if depth > max + margin || depth < -5. - margin {
            return false;
        }
        let center = [cx, cy, cz];
        radius < 0.
            || self.left.sphere(&center, radius)
            || self.right.is_some_and(|eye| eye.sphere(&center, radius))
    }
}

pub(super) struct Patches {
    bounds: Vec<[f64; BOUNDS]>,
    cell: f64,
    cells: HashMap<[i32; 2], Vec<u32>>,
    unbounded: Vec<u32>,
    pub selected: Vec<u32>,
    next: Vec<u32>,
}

fn cell_of(x: f64, z: f64, width: f64) -> [i32; 2] {
    [x, z].map(|v| (v / width).floor() as i32)
}

impl Patches {
    pub fn new(bounds: Vec<[f64; BOUNDS]>) -> Self {
        // Every finite horizontal reach fits the surrounding nine cells.
        // Hand-placed classes can have no radial bound or no test sphere.
        let cell = bounds
            .iter()
            .map(|b| b[7])
            .filter(|v| v.is_finite())
            .fold(8., f64::max);
        let mut cells: HashMap<_, Vec<_>> = HashMap::new();
        let mut unbounded = Vec::new();
        for (i, b) in bounds.iter().enumerate() {
            if b[7].is_finite() {
                cells
                    .entry(cell_of(b[0], b[2], cell))
                    .or_default()
                    .push(i as u32);
            } else {
                unbounded.push(i as u32);
            }
        }
        let capacity = bounds.len();
        Self {
            bounds,
            cell,
            cells,
            unbounded,
            selected: Vec::with_capacity(capacity),
            next: Vec::with_capacity(capacity),
        }
    }

    // Return just the changed prefix/suffix interval for the retained ID buffer.
    // A shorter identical prefix needs a new draw count and no queue write.
    pub fn select(&mut self, camera: &Camera, grass: bool) -> std::ops::Range<usize> {
        self.next.clear();
        let mut test = |ids: &[u32]| {
            self.next.extend(
                ids.iter()
                    .copied()
                    .filter(|&id| camera.visible(&self.bounds[id as usize], grass)),
            );
        };
        test(&self.unbounded);
        if !self.cells.is_empty() {
            let [cx, cz] = cell_of(camera.eye[0], camera.eye[2], self.cell);
            for x in cx.saturating_sub(1)..=cx.saturating_add(1) {
                for z in cz.saturating_sub(1)..=cz.saturating_add(1) {
                    if let Some(ids) = self.cells.get(&[x, z]) {
                        test(ids);
                    }
                }
            }
            self.next.sort_unstable();
        }
        let first = self
            .next
            .iter()
            .zip(&self.selected)
            .take_while(|(a, b)| a == b)
            .count();
        let mut end = self.next.len();
        while end > first && self.selected.get(end - 1) == Some(&self.next[end - 1]) {
            end -= 1;
        }
        std::mem::swap(&mut self.selected, &mut self.next);
        first..end
    }
}
