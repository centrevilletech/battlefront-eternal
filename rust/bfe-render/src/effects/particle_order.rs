//! Keep each particle batch in first-use order and each instance in published
//! order. Only bolt rows can move. Both renderers use the same insertion
//! points, computed separately for each eye or reflection.
use super::{DRAW_AT, DRAW_KEY, DRAW_STRIDE, IN_DRAWS, IN_OWNERS, KIND_BATCH, MAX_DRAWS, OWNER_AT};
use crate::math::Mat4;
mod coverage;
use coverage::{Grid, Projection, Rect};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sprite,
    Additive,
    Analytic,
    AnalyticAdditive,
    Bolt,
    Capsule,
    Sniper,
}

impl Kind {
    pub fn sprite(analytic: bool, bolt: bool, additive: bool) -> Self {
        match (bolt, analytic, additive) {
            (true, _, _) => Self::Bolt,
            (_, true, true) => Self::AnalyticAdditive,
            (_, true, false) => Self::Analytic,
            (_, false, true) => Self::Additive,
            (_, false, false) => Self::Sprite,
        }
    }

    fn enhanced(self) -> bool {
        matches!(self, Self::Capsule | Self::Sniper)
    }

    pub(super) fn bolt(self) -> bool {
        self == Self::Bolt || self.enhanced()
    }

    pub(super) fn stride(self) -> usize {
        match self {
            Self::Capsule => 14,
            Self::Analytic | Self::AnalyticAdditive | Self::Sniper => 18,
            _ => 21,
        }
    }
}

#[derive(Clone, Copy)]
enum Layer {
    Smoke(f32),
    Shot {
        tail: [f32; 3],
        radius: f32,
        angle: f32,
    },
    // Additive flashes, flat effects and the sniper's vapour and sparks.
    Fixed,
}

#[derive(Clone, Copy)]
pub struct Row {
    pub draw: u16,
    pub index: u16,
    pub slot: u32,
    pub kind: Kind,
}

#[derive(Clone, Copy)]
struct Particle {
    center: [f32; 3],
    layer: Layer,
    row: Row,
}

#[derive(Default, Clone)]
struct Batch {
    // Offset into the publication, independent of the eye and GPU layout.
    start: usize,
    active: bool,
    // Keep the original transparent list entry for each non-bolt material.
    range: std::ops::Range<usize>,
}

#[derive(Clone, Copy, PartialEq)]
struct View {
    axis: [f32; 3],
    offset: f32,
    clip: Mat4,
    pixel_angle: f32,
}

#[derive(Default)]
pub struct Order {
    kinds: Vec<Option<Kind>>,
    tracks: Vec<f32>,
    batches: Vec<Batch>,
    particles: Vec<Particle>,
    // Indices of bolt strips grouped by head, shared by all views.
    shots: Vec<usize>,
    grid: Grid,
    // (Insert before this particle, original strip index).
    insertions: Vec<(usize, usize)>,
    rows: Vec<Row>,
    front: usize,
    view: Option<View>,
    sniper: bool,
}

impl Order {
    pub fn new(tracks: &[f32], capacity: usize) -> Self {
        Self {
            tracks: tracks.to_vec(),
            batches: vec![Batch::default(); MAX_DRAWS],
            particles: Vec::with_capacity(capacity),
            shots: Vec::with_capacity(capacity),
            grid: Grid::new(capacity),
            insertions: Vec::with_capacity(capacity),
            rows: Vec::with_capacity(capacity),
            ..Self::default()
        }
    }

    pub fn register(&mut self, handle: u32, kind: Kind) {
        let i = handle as usize;
        if self.kinds.len() <= i {
            self.kinds.resize(i + 1, None);
        }
        self.kinds[i] = Some(kind);
    }

    pub fn tracks(&self) -> &[f32] {
        &self.tracks
    }

    pub fn includes(&self, draw: usize) -> bool {
        !self.rows.is_empty() && self.batches[draw].active
    }

    pub fn includes_sniper(&self) -> bool {
        !self.rows.is_empty() && self.sniper
    }

    /// A consumed bolt batch has no range of its own. Its rows now draw
    /// alongside the smoke or, for unoccluded Enhanced shots, after refraction.
    pub fn for_draw(&self, draw: usize) -> &[Row] {
        if self.rows.is_empty() {
            return &[];
        }
        &self.rows[self.batches[draw].range.clone()]
    }

    pub fn clear(&mut self) {
        self.particles.clear();
        self.shots.clear();
        self.rows.clear();
        self.front = 0;
        self.view = None;
        self.sniper = false;
    }

    pub fn copy_frame(&mut self, source: &Self) {
        self.clear();
        if !source.particles.is_empty() && source.particles.len() <= self.particles.capacity() {
            self.particles.extend_from_slice(&source.particles);
            self.shots.extend_from_slice(&source.shots);
            self.rows.extend_from_slice(&source.rows);
            self.batches.clone_from_slice(&source.batches);
            self.front = source.front;
            self.view = source.view;
            self.sniper = source.sniper;
        }
    }

    /// OpenGL can upload each smoke or flash batch directly. Gather just
    /// the bolt materials, whose rows can now be out of order.
    pub fn pack(&mut self, mut place: impl FnMut(&Row, u32) -> bool) {
        if self.rows.is_empty() {
            return;
        }
        let mut next = [0; MAX_DRAWS];
        for row in &mut self.rows {
            if row.kind.bolt() {
                let slot = &mut next[row.draw as usize];
                if place(row, *slot) {
                    row.slot = *slot;
                }
                *slot += 1;
            }
        }
    }

    /// wgpu retains the original prefix and packs scattered bolt runs.
    /// Remember both addresses for other views of the same upload.
    pub fn pack_runs(&mut self, mut append: impl FnMut(&[Row]) -> u32) {
        for run in self.rows.chunk_by_mut(|a, b| a.draw == b.draw) {
            let first = run[0];
            if !first.kind.bolt() || first.kind == Kind::Sniper {
                continue;
            }
            let start = self.batches[first.draw as usize].start;
            let scattered = run.windows(2).any(|w| w[0].index + 1 != w[1].index);
            let base = if scattered {
                append(run)
            } else {
                u32::from(first.index)
            };
            for (i, row) in run.iter_mut().enumerate() {
                row.slot = base + i as u32;
                self.particles[start + row.index as usize].row.slot = row.slot;
            }
        }
    }

    pub fn split(&self) -> (&[Row], &[Row]) {
        self.rows.split_at(self.front)
    }

    pub fn collect(&mut self, input: &[f64], data: &[f32]) {
        self.clear();
        if self.kinds.is_empty() || self.batches.is_empty() {
            return;
        }
        self.batches.fill(Batch::default());
        let draws = input[DRAW_AT..].as_chunks::<DRAW_STRIDE>().0;
        let draws = &draws[..(input[IN_DRAWS] as usize).min(draws.len()).min(MAX_DRAWS)];
        let mut bolt = false;
        let mut alpha = false;
        let mut capsule = false;
        let mut materials = [0; MAX_DRAWS];
        let mut n = 0;
        for (i, d) in draws.iter().enumerate() {
            if d[0] != KIND_BATCH as f64 || (d[2] as usize) == 0 || d[3] != 0. {
                continue;
            }
            let Some(&Some(kind)) = self.kinds.get(d[1] as usize) else {
                continue;
            };
            if kind == Kind::Capsule {
                if capsule {
                    return; // the Enhanced upload has a single range
                }
                capsule = true;
            }
            if kind == Kind::Sniper {
                if self.sniper {
                    return;
                }
                self.sniper = true;
            }
            bolt |= kind.bolt();
            alpha |= matches!(kind, Kind::Sprite | Kind::Analytic);
            materials[n] = i;
            n += 1;
        }
        if !bolt || !alpha {
            return;
        }
        let emitters = if input[IN_OWNERS] > 0. {
            let owner = &input[OWNER_AT..];
            data.get(owner[3] as usize..)
                .and_then(|d| d.get(..(owner[2] as usize).min(1024) * 12))
                .unwrap_or_default()
        } else {
            &[]
        };
        // Match the ordinary draw path. Sort material keys once, never
        // the (potentially thousands of) instances within those materials.
        let materials = &mut materials[..n];
        materials.sort_unstable_by_key(|&i| {
            let d = &draws[i];
            let handle = d[1] as usize;
            let kind = self.kinds[handle].unwrap();
            if kind.enhanced() {
                (u32::MAX, i, i)
            } else {
                (d[DRAW_KEY + 5] as u32, handle, i)
            }
        });
        let mut smoke = false;
        for &i in materials.iter() {
            let d = &draws[i];
            let kind = self.kinds[d[1] as usize].unwrap();
            let count = d[2] as usize;
            let stride = kind.stride();
            let source = data.get(d[4] as usize..).unwrap_or_default();
            // Malformed or oversized packets use the ordinary checked
            // batch path. Never grow a store or use a partial permutation.
            if count > self.particles.capacity() - self.particles.len()
                || count > u16::MAX as usize
                || count > d[5] as usize
                || count > source.len() / stride
                || (kind.enhanced() && !source.get(count * stride).is_some_and(|n| n.is_finite()))
            {
                self.clear();
                return;
            }
            self.batches[i].active = true;
            self.batches[i].start = self.particles.len();
            for index in 0..count {
                let Some((center, layer)) =
                    position(kind, source, index, count, emitters, &self.tracks)
                else {
                    self.clear();
                    return;
                };
                smoke |= matches!(layer, Layer::Smoke(_));
                if matches!(layer, Layer::Shot { .. }) {
                    self.shots.push(self.particles.len());
                }
                self.particles.push(Particle {
                    center,
                    layer,
                    row: Row {
                        draw: i as u16,
                        index: index as u16,
                        slot: index as u32,
                        kind,
                    },
                });
            }
        }
        if !smoke || self.shots.is_empty() {
            self.clear();
            return;
        }
        self.shots
            .sort_unstable_by_key(|&i| self.particles[i].center.map(f32::to_bits));
    }

    /// Depth-only fixtures put all rows on the same viewing ray.
    pub fn sort(&mut self, axis: [f32; 3]) {
        let mut clip = [0.; 16];
        clip[15] = 1.;
        self.sort_view(axis, 0., &clip, 0.);
    }

    pub fn sort_view(&mut self, axis: [f32; 3], offset: f32, clip: &Mat4, pixel_angle: f32) {
        if self.shots.is_empty() {
            return;
        }
        let view = View {
            axis,
            offset,
            clip: *clip,
            pixel_angle,
        };
        if self.view == Some(view) {
            return;
        }
        self.view = Some(view);
        self.rows.clear();
        self.front = 0;
        self.insertions.clear();
        self.grid.clear();
        let projection = Projection::new(clip);
        let depth = |[x, y, z]: [f32; 3]| {
            let d = axis[0] * x + axis[1] * y + axis[2] * z;
            if d.is_finite() {
                d
            } else {
                0.
            }
        };
        for (i, p) in self.particles.iter().enumerate() {
            match p.layer {
                Layer::Smoke(radius) => {
                    let rect = projection.bounds(p.center, p.center, radius);
                    self.grid.push(rect, depth(p.center), i);
                }
                Layer::Fixed if p.row.kind == Kind::Sniper => {
                    self.insertions.push((usize::MAX, i));
                }
                _ => {}
            }
        }

        // The glow and core may have different lengths. Test their union
        // once so that even a tail crossing keeps both in the same gap.
        let particles = &self.particles;
        let mut crossing = false;
        for group in self
            .shots
            .chunk_by(|&a, &b| particles[a].center == particles[b].center)
        {
            let z = depth(particles[group[0]].center);
            let mut bounds = Rect::default();
            for &i in group {
                let p = &particles[i];
                if let Layer::Shot {
                    tail,
                    radius,
                    angle,
                } = p.layer
                {
                    let margin = if p.row.kind.enhanced() {
                        10. * angle.max(pixel_angle) * (z + offset).abs()
                    } else {
                        0.
                    };
                    bounds = bounds.union(projection.bounds(p.center, tail, radius + margin));
                }
            }
            if bounds.empty() {
                continue;
            }
            let overlaps = self.grid.overlaps(bounds);
            crossing |= overlaps;
            // Negative view Z is forward. A puff at equal depth goes
            // underneath the bolt. If smoke itself is out of depth order,
            // the first nearer puff wins, even if a farther one follows.
            let before = if overlaps {
                self.grid.first_nearer(bounds, z)
            } else {
                None
            };
            for &i in group {
                let at = before.unwrap_or_else(|| {
                    if particles[i].row.kind.enhanced() {
                        usize::MAX
                    } else if overlaps {
                        particles.len()
                    } else {
                        i // unrelated Classic bolt keeps its first-use position
                    }
                });
                self.insertions.push((at, i));
            }
        }
        if !crossing {
            return; // use the original batches, including offscreen rows
        }

        // Sort just the strips. Publication index breaks ties in material
        // then instance order. Merge in a single forward pass.
        self.insertions.sort_unstable();
        let mut shots = self.insertions.iter().copied().peekable();
        for batch in &mut self.batches {
            batch.range = 0..0;
        }
        let mut last = None;
        for (i, p) in particles.iter().enumerate() {
            if p.row.kind.bolt() {
                continue;
            }
            let draw = p.row.draw as usize;
            let range = &mut self.batches[draw].range;
            if p.row.index == 0 {
                range.start = self.rows.len();
                last = Some(draw);
            }
            while let Some((_, shot)) = shots.next_if(|&(at, _)| at <= i) {
                self.rows.push(particles[shot].row);
            }
            self.rows.push(p.row);
            range.end = self.rows.len();
        }
        // Trailing Classic shots follow the last material. Enhanced front
        // rows keep their own transparent list entries after refraction.
        while let Some((_, shot)) = shots.next_if(|&(at, _)| at < usize::MAX) {
            self.rows.push(particles[shot].row);
        }
        self.front = self.rows.len();
        if let Some(draw) = last {
            self.batches[draw].range.end = self.front;
        }
        for (_, shot) in shots {
            let row = particles[shot].row;
            let range = &mut self.batches[row.draw as usize].range;
            if range.end == 0 {
                range.start = self.rows.len();
            }
            self.rows.push(row);
            range.end = self.rows.len();
        }
    }
}

fn position(
    kind: Kind,
    source: &[f32],
    i: usize,
    count: usize,
    emitters: &[f32],
    tracks: &[f32],
) -> Option<([f32; 3], Layer)> {
    let row = &source[i * kind.stride()..];
    let mut head: [f32; 3] = row[..3].try_into().unwrap();
    let layer = match kind {
        Kind::Capsule | Kind::Sniper => {
            let (tail, size) = if kind == Kind::Capsule {
                head = source[3 * i..][..3].try_into().unwrap();
                (&source[3 * (count + i)..], &source[10 * count + 4 * i..])
            } else {
                // SniperTrace publishes kind 1 for vapour. Kind 2 is
                // shared by bolts (positive fade-in) and sparks (zero).
                if row[12] == 1. || (row[12] == 2. && row[15] == 0.) {
                    return Some((head, Layer::Fixed));
                }
                (&row[3..], &row[10..])
            };
            Layer::Shot {
                tail: tail[..3].try_into().unwrap(),
                radius: 4. * size[0].max(size[1]),
                angle: source[kind.stride() * count],
            }
        }
        // Glow and core have different lengths but share a head.
        Kind::Bolt => {
            let mut axis = [row[11], row[12] + 1e-6, row[13]];
            let length = axis.iter().map(|v| v * v).sum::<f32>().sqrt();
            if length > 0. {
                axis.iter_mut().for_each(|v| *v /= length);
            } else {
                axis = [0., 1., 0.];
            }
            Layer::Shot {
                tail: if row[10] > 0.5 {
                    std::array::from_fn(|k| head[k] - axis[k] * row[9])
                } else {
                    head
                },
                radius: std::f32::consts::SQRT_2 * row[7].abs() * row[14].abs().max(1.),
                angle: 0.,
            }
        }
        Kind::Analytic | Kind::AnalyticAdditive => {
            // Validate the same emitter as the GPU upload, but additive
            // tracks and ground decals never need CPU animation or projection.
            if !(0.0..(emitters.len() / 12) as f32).contains(&row[16]) {
                return None;
            }
            if kind == Kind::AnalyticAdditive || row[13] >= 4. {
                return Some((head, Layer::Fixed));
            }
            let track = tracks.as_chunks::<256>().0.get(row[17] as usize)?;
            if track[4] > 1.5 {
                return Some((head, Layer::Fixed));
            }
            let emitter = &emitters.as_chunks::<12>().0[row[16] as usize];
            let (p, radius) = analytic(row, emitter, track);
            head = p;
            Layer::Smoke(radius)
        }
        _ if kind == Kind::Additive || row[10] > 1.5 => Layer::Fixed,
        _ if row[10] > 0.5 => Layer::Smoke(row[9].abs() + row[7].abs() * row[14].abs().max(1.)),
        _ => Layer::Smoke(std::f32::consts::SQRT_2 * row[7].abs()),
    };
    Some((head, layer))
}

// Bounds from the same rebased clock, velocity and size keys, and local
// transform as particle-analytic.vert and sprites.wgsl. Spawn coordinates
// alone can be at the origin even when the smoke is across the map.
fn analytic(row: &[f32], emitter: &[f32; 12], track: &[f32; 256]) -> ([f32; 3], f32) {
    let mut p: [f32; 3] = row[..3].try_into().unwrap();
    let mut v: [f32; 3] = row[3..6].try_into().unwrap();
    let mut left = (emitter[8] - row[14]).max(0.);
    for key in track[16..80]
        .as_chunks::<8>()
        .0
        .iter()
        .take(track[0] as usize)
    {
        if left <= 0. {
            break;
        }
        let dt = key[0].max(0.).min(left);
        let f = if key[0] > 0. { dt / key[0] } else { 1. };
        for k in 0..3 {
            let change = match key[1] {
                1. => key[4 + k],
                2. => key[4 + k] - v[k],
                3. => v[k] * (key[4] - 1.),
                _ => 0.,
            };
            p[k] += (v[k] + change * (0.5 * f)) * dt;
            v[k] += change * f;
        }
        left -= dt;
    }
    for k in 0..3 {
        p[k] += v[k] * left;
    }
    if track[7] > 0.5 {
        let [x, y, z, w]: [f32; 4] = emitter[4..8].try_into().unwrap();
        let cross = |[a, b, c]: [f32; 3]| [y * c - z * b, z * a - x * c, x * b - y * a];
        let t = cross(p);
        let u = cross(std::array::from_fn(|k| t[k] + w * p[k]));
        p = std::array::from_fn(|k| p[k] + 2. * u[k]);
    }
    let mut size = row[10];
    left = (emitter[8] - row[14]).max(0.);
    for key in track[80..144]
        .as_chunks::<8>()
        .0
        .iter()
        .take(track[1] as usize)
    {
        let f = if key[0] > 0. {
            (left / key[0]).min(1.)
        } else {
            1.
        };
        match key[1] {
            1. => size *= 1. + (key[4] - 1.) * f,
            2. => size += key[4] * f,
            3. => size += (key[4] - size) * f,
            _ => {}
        }
        if f < 1. {
            break;
        }
        left -= key[0];
    }
    let mut radius = std::f32::consts::SQRT_2 * (size * emitter[9]).abs();
    if track[4] == 1. {
        radius += track[6].abs() * v.iter().map(|n| n * n).sum::<f32>().sqrt();
    }
    (
        std::array::from_fn(|k| p[k] + emitter[k] * track[5]),
        radius,
    )
}
