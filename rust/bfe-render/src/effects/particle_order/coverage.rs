//! Tile masks reject disjoint areas cheaply. For camera-facing smoke,
//! test the projected puff against the streak before changing draw order.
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

    fn span(low: f32, high: f32) -> [u8; 2] {
        let tile = |p: f32| (((p + 1.) * (SIDE / 2) as f32) as usize).min(SIDE - 1) as u8;
        [tile(low), tile(high) + 1]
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
    flat: [f32; 3],
}

impl Projection {
    pub fn new(matrix: &Mat4, axis: [f32; 3]) -> Self {
        let clip = matrix.map(|v| v as f32);
        let scale = std::array::from_fn(|i| {
            (clip[i].powi(2) + clip[4 + i].powi(2) + clip[8 + i].powi(2)).sqrt()
        });
        // Remove the view Z component (including off-axis eye shift and
        // jitter). A billboard only expands along the camera's X and Y.
        let flat = std::array::from_fn(|i| {
            let z = clip[i] * axis[0] + clip[4 + i] * axis[1] + clip[8 + i] * axis[2];
            (scale[i] * scale[i] - z * z).max(0.).sqrt()
        });
        Self { clip, scale, flat }
    }

    fn project(&self, [x, y, z]: [f32; 3]) -> [f32; 4] {
        let m = &self.clip;
        std::array::from_fn(|i| x * m[i] + y * m[4 + i] + z * m[8 + i] + m[12 + i])
    }

    // Image plane units keep distances comparable across aspect ratios.
    fn plane(&self, p: [f32; 4]) -> [f32; 2] {
        std::array::from_fn(|i| p[i] / (p[3] * self.flat[i].max(1e-8)))
    }

    pub fn billboard(&self, center: [f32; 3], radius: f32) -> Option<(Rect, Disc)> {
        let p = self.project(center);
        let w = p[3];
        if w <= 0. || (0..3).any(|i| p[i].abs() > w + self.flat[i] * radius) {
            return None;
        }
        let span = |i: usize| {
            let r = self.flat[i] * radius;
            Rect::span((p[i] - r) / w, (p[i] + r) / w)
        };
        Some((
            Rect {
                x: span(0),
                y: span(1),
            },
            Disc {
                center: self.plane(p),
                radius: radius / w,
            },
        ))
    }

    pub fn streak(&self, head: [f32; 3], tail: [f32; 3], radius: f32) -> Streak {
        let a = self.project(head);
        let b = if head == tail { a } else { self.project(tail) };
        Streak {
            screen: self.bounds(a, b, radius),
            // A Classic streak straddling the eye has no finite projected
            // segment. Keep conservative coverage in that case.
            segment: (a[3].min(b[3]) > 0.).then(|| Segment {
                a: self.plane(a),
                b: self.plane(b),
                radius: radius / a[3].min(b[3]),
            }),
        }
    }

    pub fn stretched(&self, center: [f32; 3], radius: f32) -> Rect {
        let p = self.project(center);
        self.bounds(p, p, radius)
    }

    // Bound the whole segment, including its end caps. Project the
    // radius onto each clip plane before dividing by homogeneous W.
    fn bounds(&self, a: [f32; 4], b: [f32; 4], radius: f32) -> Rect {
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
            Rect::span(l.min(u), h.max(v))
        };
        Rect {
            x: tiles(0),
            y: tiles(1),
        }
    }
}

pub(super) struct Disc {
    center: [f32; 2],
    radius: f32,
}

struct Segment {
    a: [f32; 2],
    b: [f32; 2],
    radius: f32,
}

impl Segment {
    fn touches(&self, puff: &Disc) -> bool {
        let dx = self.b[0] - self.a[0];
        let dy = self.b[1] - self.a[1];
        let x = puff.center[0] - self.a[0];
        let y = puff.center[1] - self.a[1];
        let length_sq = dx * dx + dy * dy;
        let t = if length_sq > 0. {
            ((x * dx + y * dy) / length_sq).clamp(0., 1.)
        } else {
            0.
        };
        (x - t * dx).powi(2) + (y - t * dy).powi(2) <= (puff.radius + self.radius).powi(2)
    }
}

pub(super) struct Streak {
    pub screen: Rect,
    segment: Option<Segment>,
}

// Keep the puffs in draw order. The mask rejects unrelated shots and
// each block lets a search skip puffs all on one side of the bolt.
const BLOCK: usize = 32;

struct Puff {
    screen: Rect,
    disc: Option<Disc>,
    depth: f32,
    before: usize,
}

impl Puff {
    fn touches(&self, streak: &Streak) -> bool {
        self.screen.intersects(streak.screen)
            && match (&self.disc, &streak.segment) {
                (Some(disc), Some(segment)) => segment.touches(disc),
                _ => true,
            }
    }
}

#[derive(Default)]
pub(super) struct Grid {
    mask: [u32; SIDE],
    puffs: Vec<Puff>,
    depths: Vec<[f32; 2]>,
}

impl Grid {
    pub fn new(capacity: usize) -> Self {
        Self {
            puffs: Vec::with_capacity(capacity),
            depths: Vec::with_capacity(capacity.div_ceil(BLOCK)),
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        self.mask.fill(0);
        self.puffs.clear();
        self.depths.clear();
    }

    pub fn push(&mut self, screen: Rect, disc: Option<Disc>, depth: f32, before: usize) {
        if screen.empty() {
            return;
        }
        let mask = screen.mask();
        for y in screen.rows() {
            self.mask[y] |= mask;
        }
        if self.puffs.len().is_multiple_of(BLOCK) {
            self.depths.push([depth, depth]);
        } else if let Some([far, near]) = self.depths.last_mut() {
            *far = far.min(depth);
            *near = near.max(depth);
        }
        self.puffs.push(Puff {
            screen,
            disc,
            depth,
            before,
        });
    }

    pub fn overlaps(&self, rect: Rect) -> bool {
        let mask = rect.mask();
        rect.rows().any(|y| self.mask[y] & mask != 0)
    }

    pub fn first_nearer(&self, streak: &Streak, depth: f32) -> Option<usize> {
        self.puffs
            .chunks(BLOCK)
            .zip(&self.depths)
            .filter(|(_, range)| range[1] > depth)
            .find_map(|(puffs, _)| {
                puffs
                    .iter()
                    .find(|p| p.depth > depth && p.touches(streak))
                    .map(|p| p.before)
            })
    }

    pub fn last_farther(&self, streak: &Streak, depth: f32) -> Option<usize> {
        self.puffs
            .chunks(BLOCK)
            .zip(&self.depths)
            .rev()
            .filter(|(_, range)| range[0] <= depth)
            .find_map(|(puffs, _)| {
                puffs
                    .iter()
                    .rev()
                    .find(|p| p.depth <= depth && p.touches(streak))
                    .map(|p| p.before)
            })
    }
}
