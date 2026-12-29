//! Both renderers receive one draw per material. Project the bounds into
//! a fixed grid, then walk back to front. A bolt cuts only the smoke runs
//! in its tiles. The frame packet and its draw budget stay unchanged.
use super::{DRAW_AT, DRAW_KEY, DRAW_STRIDE, IN_DRAWS, IN_OWNERS, KIND_BATCH, MAX_DRAWS, OWNER_AT};
use crate::math::Mat4;
mod coverage;
use coverage::{Grid, Projection, Rect, FRONT, ORDINARY};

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

    fn bolt(self) -> bool {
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
    Ground(f32),
    Air(f32),
    Shot {
        tail: [f32; 3],
        radius: f32,
        angle: f32,
    },
    // The sniper batch interleaves bolt heads and tracer lines with
    // vapour and impact sparks. Leave the latter after refraction.
    Trail,
}

#[derive(Clone, Copy)]
pub struct Row {
    center: [f32; 3],
    layer: Layer,
    depth: f32,
    screen: Rect,
    rank: u32,
    order: u32,
    pub draw: u16,
    pub index: u16,
    pub slot: u32,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Order {
    kinds: Vec<Option<Kind>>,
    tracks: Vec<f32>,
    rows: Vec<Row>,
    grid: Grid,
    active: Vec<bool>,
    anchor: usize,
    front: usize,
    axis: Option<[f32; 3]>,
    sniper: bool,
    end: usize,
}

impl Order {
    pub fn new(tracks: &[f32], capacity: usize) -> Self {
        Self {
            tracks: tracks.to_vec(),
            rows: Vec::with_capacity(capacity),
            grid: Grid::new(),
            active: vec![false; MAX_DRAWS],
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

    /// Keep the group at the first non-bolt material's original position
    /// among unrelated effects, independent of where the bolts started.
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn includes(&self, draw: usize) -> bool {
        self.end != 0 && self.active[draw]
    }

    pub fn includes_sniper(&self) -> bool {
        self.end != 0 && self.sniper
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.front = 0;
        self.axis = None;
        self.sniper = false;
        self.end = 0;
    }

    /// Keep just the live positions alongside an uploaded instance buffer.
    pub fn copy_frame(&mut self, source: &Self) {
        self.clear();
        if !source.rows.is_empty() && source.rows.len() <= self.rows.capacity() {
            self.rows.extend_from_slice(&source.rows);
            self.active.copy_from_slice(&source.active);
            self.anchor = source.anchor;
            self.front = source.front;
            self.axis = source.axis;
            self.sniper = source.sniper;
            self.end = source.end;
        }
    }

    /// OpenGL packs each material in this view's run order.
    pub fn pack(&mut self, mut place: impl FnMut(&Row, u32) -> bool) {
        if self.end == 0 {
            return;
        }
        let mut next = [0; MAX_DRAWS];
        for row in &mut self.rows {
            let slot = &mut next[row.draw as usize];
            if place(row, *slot) {
                row.slot = *slot;
            }
            *slot += 1;
        }
    }

    /// The shared wgpu buffer retains every material's original prefix.
    /// Only scattered runs need an additional contiguous range.
    pub fn pack_runs(&mut self, mut append: impl FnMut(&[Row]) -> u32) {
        for row in &mut self.rows {
            row.slot = u32::from(row.index);
        }
        for run in self.rows[..self.end].chunk_by_mut(|a, b| a.draw == b.draw) {
            if run[0].kind != Kind::Sniper && run.windows(2).any(|w| w[0].index + 1 != w[1].index) {
                let base = append(run);
                for (i, row) in run.iter_mut().enumerate() {
                    row.slot = base + i as u32;
                }
            }
        }
    }

    /// Capsules in front of every alpha sprite keep their usual place
    /// after refraction. Only occluded capsules move into the sprite pass.
    pub fn split(&self) -> (&[Row], &[Row]) {
        self.rows[..self.end].split_at(self.front)
    }

    pub fn collect(&mut self, input: &[f64], data: &[f32]) {
        self.clear();
        if self.kinds.is_empty() || self.active.is_empty() {
            return;
        }
        self.active.fill(false);
        let draws = input[DRAW_AT..].as_chunks::<DRAW_STRIDE>().0;
        let draws = &draws[..(input[IN_DRAWS] as usize).min(draws.len()).min(MAX_DRAWS)];
        let mut bolt = false;
        let mut alpha = false;
        let mut capsule = false;
        let mut first = None;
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
            if kind.bolt() {
                bolt = true;
            } else {
                // A flash between two smoke materials must retain its place
                // within their span, even though it cannot obscure a bolt.
                alpha |= matches!(kind, Kind::Sprite | Kind::Analytic);
                let id = d[DRAW_KEY + 5];
                if first.is_none_or(|old| id < old) {
                    first = Some(id);
                    self.anchor = i;
                }
            }
            self.active[i] = true;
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
        let mut smoke = false;
        for (i, d) in draws.iter().enumerate().filter(|(i, _)| self.active[*i]) {
            let kind = self.kinds[d[1] as usize].unwrap();
            let count = d[2] as usize;
            let stride = kind.stride();
            let source = data.get(d[4] as usize..).unwrap_or_default();
            // Malformed or oversized packets use the ordinary checked
            // batch path. Never grow a store or use a partial permutation.
            if count > self.rows.capacity() - self.rows.len()
                || count > u16::MAX as usize
                || count > d[5] as usize
                || count > source.len() / stride
                || (kind.enhanced() && !source.get(count * stride).is_some_and(|n| n.is_finite()))
            {
                self.rows.clear();
                return;
            }
            for index in 0..count {
                let Some((center, layer)) =
                    position(kind, source, index, count, emitters, &self.tracks)
                else {
                    self.rows.clear();
                    return;
                };
                smoke |=
                    matches!(layer, Layer::Air(_)) && matches!(kind, Kind::Sprite | Kind::Analytic);
                self.rows.push(Row {
                    center,
                    layer,
                    depth: 0.,
                    screen: Rect::default(),
                    rank: ORDINARY,
                    order: if kind.enhanced() {
                        u32::MAX
                    } else {
                        d[DRAW_KEY + 5] as u32
                    },
                    draw: i as u16,
                    index: index as u16,
                    slot: index as u32,
                    kind,
                });
            }
        }
        if !smoke {
            self.rows.clear();
        }
    }

    /// Depth-only fixtures put all rows on the same viewing ray.
    pub fn sort(&mut self, axis: [f32; 3]) {
        let mut clip = [0.; 16];
        clip[15] = 1.;
        self.sort_view(axis, 0., &clip, 0.);
    }

    pub fn sort_view(&mut self, axis: [f32; 3], offset: f32, clip: &Mat4, pixel_angle: f32) {
        if self.rows.is_empty() {
            return;
        }
        let projection = Projection::new(clip);
        let mut changed = self.axis != Some(axis);
        for row in &mut self.rows {
            let [x, y, z] = row.center;
            let d = axis[0] * x + axis[1] * y + axis[2] * z;
            row.depth = if d.is_finite() && d != 0. { d } else { 0. };
            let screen = match row.layer {
                Layer::Shot {
                    tail,
                    radius,
                    angle,
                } => {
                    // Four radii around a glow widened to at least 2.5 pixels.
                    let margin = if row.kind.enhanced() {
                        10. * angle.max(pixel_angle) * (row.depth + offset).abs()
                    } else {
                        0.
                    };
                    projection.bounds(row.center, tail, radius + margin)
                }
                Layer::Air(r) if row.smoke() => projection.bounds(row.center, row.center, r),
                Layer::Ground(r) => projection.bounds(row.center, row.center, r),
                _ => Rect::default(),
            };
            changed |= screen != row.screen;
            row.screen = screen;
        }
        if !changed {
            return;
        }
        self.axis = Some(axis);
        self.front = 0;
        self.end = 0;
        self.grid.clear();
        for r in &self.rows {
            if r.smoke() {
                self.grid.mark(r.screen);
            }
        }
        if !self
            .rows
            .iter()
            .any(|r| r.shot() && self.grid.overlaps(r.screen))
        {
            return; // use every original batch, including first-use ordering
        }

        // Negative view Z is forward. At equal depths process smoke first.
        // Group different-length Classic glow/core strips by their common
        // head so that a tail crossing cannot separate them.
        self.rows.sort_unstable_by(|a, b| {
            a.depth
                .total_cmp(&b.depth)
                .then_with(|| a.shot().cmp(&b.shot()))
                .then_with(|| a.center[0].total_cmp(&b.center[0]))
                .then_with(|| a.center[1].total_cmp(&b.center[1]))
                .then_with(|| a.center[2].total_cmp(&b.center[2]))
        });
        for group in self
            .rows
            .chunk_by_mut(|a, b| a.shot() && b.shot() && a.center == b.center)
        {
            let first = group[0];
            if first.shot() {
                let bounds = group.iter().fold(Rect::default(), |s, r| s.union(r.screen));
                let rank = if self.grid.overlaps(bounds) {
                    self.grid.shot(bounds)
                } else {
                    ORDINARY
                };
                for shot in group {
                    shot.screen = bounds;
                    shot.rank = rank;
                }
            } else {
                group[0].rank = if first.smoke() {
                    self.grid.smoke(first.screen, first.depth)
                } else if first.kind.enhanced() {
                    FRONT
                } else {
                    ORDINARY
                };
            }
        }
        for r in &mut self.rows {
            if r.shot() {
                if r.rank != ORDINARY {
                    r.rank = self.grid.finish_shot(r.screen, r.depth, r.rank);
                } else if r.kind.enhanced() {
                    r.rank = FRONT;
                }
            }
        }
        for r in &mut self.rows {
            if matches!(r.layer, Layer::Ground(_)) {
                r.rank = self.grid.ground(r.screen);
            }
        }
        // Reconstruct owner order independently for this view. GPU buffer
        // layout is a batching choice and must never decide alpha blending.
        self.rows
            .sort_unstable_by_key(|r| (r.hidden(), r.rank, r.order, r.draw, r.index));
        self.end = self.rows.partition_point(|r| !r.hidden());
        self.front = self.end;
        while self.front > 0 && self.rows[self.front - 1].kind.enhanced() {
            self.front -= 1;
        }
    }
}

impl Row {
    fn shot(&self) -> bool {
        matches!(self.layer, Layer::Shot { .. })
    }
    fn smoke(&self) -> bool {
        matches!(self.layer, Layer::Air(_)) && matches!(self.kind, Kind::Sprite | Kind::Analytic)
    }
    fn hidden(&self) -> bool {
        self.shot() && self.screen.empty()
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
                    return Some((head, Layer::Trail));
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
            let track = tracks.as_chunks::<256>().0.get(row[17] as usize)?;
            let (p, radius) = analytic(row, emitters, track)?;
            head = p;
            if row[13] >= 4. || track[4] > 1.5 {
                Layer::Ground(radius)
            } else {
                Layer::Air(radius)
            }
        }
        _ if row[10] > 1.5 => Layer::Ground(std::f32::consts::SQRT_2 * row[7].abs()),
        _ if row[10] > 0.5 => Layer::Air(row[9].abs() + row[7].abs() * row[14].abs().max(1.)),
        _ => Layer::Air(std::f32::consts::SQRT_2 * row[7].abs()),
    };
    Some((head, layer))
}

// Bounds from the same rebased clock, velocity and size keys, and local
// transform as particle-analytic.vert and sprites.wgsl. Spawn coordinates
// alone can be at the origin even when the smoke is across the map.
fn analytic(row: &[f32], emitters: &[f32], track: &[f32; 256]) -> Option<([f32; 3], f32)> {
    if !(0.0..(emitters.len() / 12) as f32).contains(&row[16]) {
        return None;
    }
    let emitter = emitters.as_chunks::<12>().0.get(row[16] as usize)?;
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
    Some((
        std::array::from_fn(|k| p[k] + emitter[k] * track[5]),
        radius,
    ))
}
