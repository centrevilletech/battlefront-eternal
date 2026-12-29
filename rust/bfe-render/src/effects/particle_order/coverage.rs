//! Conservative tile bounds in the current eye. A shared tile can cause an
//! extra split, but two disjoint tile ranges cannot affect one another.
use crate::math::Mat4;

const SIDE: usize = u32::BITS as usize;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Rect {
    x: [u8; 2],
    y: [u8; 2],
}

impl Rect {
    pub fn empty(self) -> bool {
        self.x[0] == self.x[1] || self.y[0] == self.y[1]
    }

    pub fn union(self, other: Self) -> Self {
        if self.empty() {
            return other;
        }
        if other.empty() {
            return self;
        }
        let merge = |a: [u8; 2], b: [u8; 2]| [a[0].min(b[0]), a[1].max(b[1])];
        Self {
            x: merge(self.x, other.x),
            y: merge(self.y, other.y),
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.x[0] < other.x[1]
            && self.x[1] > other.x[0]
            && self.y[0] < other.y[1]
            && self.y[1] > other.y[0]
    }

    fn mask(self) -> u32 {
        if self.empty() {
            return 0;
        }
        (u32::MAX << self.x[0]) & (u32::MAX >> (SIDE - self.x[1] as usize))
    }

    fn rows(self) -> std::ops::Range<usize> {
        self.y[0] as usize..self.y[1] as usize
    }
}

pub(super) struct Projection {
    clip: [f32; 16],
    scale: [f32; 4],
}

impl Projection {
    pub fn new(matrix: &Mat4) -> Self {
        let clip = matrix.map(|v| v as f32);
        let scale = std::array::from_fn(|i| {
            (clip[i].powi(2) + clip[4 + i].powi(2) + clip[8 + i].powi(2)).sqrt()
        });
        Self { clip, scale }
    }

    // Bound the whole segment, including its end caps. Project the
    // radius onto each clip plane before dividing by homogeneous W.
    pub fn bounds(&self, head: [f32; 3], tail: [f32; 3], radius: f32) -> Rect {
        let m = &self.clip;
        let project = |[x, y, z]: [f32; 3]| -> [f32; 4] {
            std::array::from_fn(|i| x * m[i] + y * m[4 + i] + z * m[8 + i] + m[12 + i])
        };
        let a = project(head);
        let b = if head == tail { a } else { project(tail) };
        let r = self.scale.map(|s| s * radius.max(0.));
        for k in 0..3 {
            let reach = r[k] + r[3];
            if (a[k] - a[3]).min(b[k] - b[3]) > reach || (-a[k] - a[3]).min(-b[k] - b[3]) > reach {
                return Rect::default();
            }
        }
        if a[3].min(b[3]) <= r[3] {
            // Straddling the eye plane. Neither endpoint alone suffices.
            return Rect {
                x: [0, SIDE as u8],
                y: [0, SIDE as u8],
            };
        }
        let tiles = |k: usize| {
            let extent = |p: [f32; 4]| {
                let c = p[k] / p[3];
                let d = (r[k] + c.abs() * r[3]) / (p[3] - r[3]);
                (c - d, c + d)
            };
            let (l, h) = extent(a);
            let (u, v) = extent(b);
            let tile = |p: f32| (((p + 1.) * (SIDE / 2) as f32) as usize).min(SIDE - 1) as u8;
            [tile(l.min(u)), tile(h.max(v)) + 1]
        };
        Rect {
            x: tiles(0),
            y: tiles(1),
        }
    }
}

// Keep the puffs in draw order. The mask rejects unrelated shots and
// each block lets a long search skip puffs that are all farther away.
const BLOCK: usize = 32;

struct Puff {
    screen: Rect,
    depth: f32,
    before: usize,
}

#[derive(Default)]
pub(super) struct Grid {
    mask: [u32; SIDE],
    puffs: Vec<Puff>,
    nearest: Vec<f32>,
}

impl Grid {
    pub fn new(capacity: usize) -> Self {
        Self {
            puffs: Vec::with_capacity(capacity),
            nearest: Vec::with_capacity(capacity.div_ceil(BLOCK)),
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.mask.fill(0);
        self.puffs.clear();
        self.nearest.clear();
    }

    pub fn push(&mut self, screen: Rect, depth: f32, before: usize) {
        if screen.empty() {
            return;
        }
        let mask = screen.mask();
        for y in screen.rows() {
            self.mask[y] |= mask;
        }
        if self.puffs.len().is_multiple_of(BLOCK) {
            self.nearest.push(depth);
        } else if let Some(z) = self.nearest.last_mut() {
            *z = z.max(depth);
        }
        self.puffs.push(Puff {
            screen,
            depth,
            before,
        });
    }

    pub fn overlaps(&self, rect: Rect) -> bool {
        let mask = rect.mask();
        rect.rows().any(|y| self.mask[y] & mask != 0)
    }

    pub fn first_nearer(&self, rect: Rect, depth: f32) -> Option<usize> {
        self.puffs
            .chunks(BLOCK)
            .zip(&self.nearest)
            .filter(|&(_, &nearest)| nearest > depth)
            .find_map(|(puffs, _)| {
                puffs
                    .iter()
                    .find(|p| p.depth > depth && p.screen.intersects(rect))
                    .map(|p| p.before)
            })
    }
}
