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

// Ranks alternate between bolts and smoke. Rank two is ordinary material
// order. Rank one is a bolt behind the first smoke in a tile.
pub(super) const ORDINARY: u32 = 2;
pub(super) const FRONT: u32 = u32::MAX;

#[derive(Clone, Copy, Default)]
struct Tile {
    air: u32,
    smoke: u32,
    shot: u32,
    nearest: f32,
    under: bool,
}

#[derive(Default)]
pub(super) struct Grid {
    mask: [u32; SIDE],
    cells: Vec<Tile>,
}

impl Grid {
    pub fn new() -> Self {
        Self {
            cells: vec![Tile::default(); SIDE * SIDE],
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.mask.fill(0);
        self.cells.fill(Tile::default());
    }

    pub fn mark(&mut self, rect: Rect) {
        let mask = rect.mask();
        for y in rect.rows() {
            self.mask[y] |= mask;
        }
    }

    pub fn overlaps(&self, rect: Rect) -> bool {
        let mask = rect.mask();
        rect.rows().any(|y| self.mask[y] & mask != 0)
    }

    fn tiles(&mut self, rect: Rect) -> impl Iterator<Item = &mut Tile> {
        let start = rect.x[0] as usize;
        let end = rect.x[1] as usize;
        self.cells[rect.y[0] as usize * SIDE..rect.y[1] as usize * SIDE]
            .as_chunks_mut::<SIDE>()
            .0
            .iter_mut()
            .flat_map(move |row| row[start..end].iter_mut())
    }

    // Carry a raised puff's rank across its whole footprint and on to
    // nearer sprites. A flash shares the order but cannot hide a shot.
    pub fn airborne(&mut self, rect: Rect, smoke_depth: Option<f32>) -> u32 {
        let rank = self
            .tiles(rect)
            .map(|t| if smoke_depth.is_some() { t.air.max(t.shot + 1) } else { t.air })
            .max()
            .unwrap_or(0)
            .max(ORDINARY);
        for t in self.tiles(rect) {
            t.air = rank;
            if let Some(depth) = smoke_depth {
                t.smoke = rank;
                t.nearest = depth;
            }
        }
        rank
    }

    pub fn shot(&mut self, rect: Rect) -> u32 {
        let rank = self.tiles(rect).map(|t| t.smoke + 1).max().unwrap_or(1);
        for t in self.tiles(rect) {
            t.shot = t.shot.max(rank);
        }
        rank
    }

    pub fn finish_shot(&mut self, rect: Rect, depth: f32, rank: u32) -> u32 {
        if !self.tiles(rect).any(|t| t.smoke != 0 && t.nearest > depth) {
            return FRONT;
        }
        if rank == 1 {
            for t in self.tiles(rect) {
                t.under = true;
            }
        }
        rank
    }

    pub fn ground(&mut self, rect: Rect) -> u32 {
        if self.tiles(rect).any(|t| t.under) {
            0
        } else {
            ORDINARY
        }
    }
}
