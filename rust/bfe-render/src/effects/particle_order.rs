//! Both renderers receive one draw per material. Split only where bolts
//! cross alpha particles, keeping the original material and instance order
//! between crossings. The frame packet and its draw budget stay unchanged.
use super::{DRAW_AT, DRAW_KEY, DRAW_STRIDE, IN_DRAWS, IN_OWNERS, KIND_BATCH, MAX_DRAWS, OWNER_AT};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sprite,
    Analytic,
    Bolt,
    Capsule,
}

impl Kind {
    pub fn sprite(analytic: bool, bolt: bool, additive: bool) -> Option<Self> {
        if bolt {
            Some(Self::Bolt)
        } else if additive {
            None
        } else if analytic {
            Some(Self::Analytic)
        } else {
            Some(Self::Sprite)
        }
    }

    fn bolt(self) -> bool {
        matches!(self, Self::Bolt | Self::Capsule)
    }
}

#[derive(Clone, Copy)]
pub struct Row {
    center: [f32; 3],
    depth: f32,
    order: u32,
    pub draw: u16,
    pub index: u16,
    pub slot: u16,
    pub kind: Kind,
}

#[derive(Default)]
pub struct Order {
    kinds: Vec<Option<Kind>>,
    tracks: Vec<f32>,
    rows: Vec<Row>,
    active: Vec<bool>,
    anchor: usize,
    front: usize,
    axis: Option<[f32; 3]>,
}

impl Order {
    pub fn new(tracks: &[f32], capacity: usize) -> Self {
        Self {
            tracks: tracks.to_vec(),
            rows: Vec::with_capacity(capacity),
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

    /// Keep the group at the first smoke material's original position
    /// among unrelated effects, independent of where the bolts started.
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    pub fn includes(&self, draw: usize) -> bool {
        !self.rows.is_empty() && self.active[draw]
    }

    pub fn clear(&mut self) {
        self.rows.clear();
        self.front = 0;
        self.axis = None;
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
        }
    }

    /// Pack each material in the main view's run order for a single shared
    /// upload. Other views can still sort by the original instance indices.
    pub fn pack(&mut self, mut place: impl FnMut(&Row, u16)) {
        let mut next = [0; MAX_DRAWS];
        for row in &mut self.rows {
            let slot = &mut next[row.draw as usize];
            place(row, *slot);
            row.slot = *slot;
            *slot += 1;
        }
    }

    /// Capsules in front of every alpha sprite keep their usual place
    /// after refraction. Only occluded capsules move into the sprite pass.
    pub fn split(&self) -> (&[Row], &[Row]) {
        self.rows.split_at(self.front)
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
            if kind.bolt() {
                bolt = true;
            } else {
                // Flat decals (including soldier shadows) and sky layers
                // alone must not move Enhanced bolts across a scene copy.
                let source = data.get(d[4] as usize..).unwrap_or_default();
                let (stride, shape) = if kind == Kind::Analytic {
                    (18, 13)
                } else {
                    (21, 10)
                };
                if source
                    .chunks_exact(stride)
                    .take(d[2] as usize)
                    .all(|r| r[shape] >= 1.5)
                {
                    continue;
                }
                let id = d[DRAW_KEY + 5];
                if first.is_none_or(|old| id < old) {
                    first = Some(id);
                    self.anchor = i;
                }
            }
            self.active[i] = true;
        }
        if !bolt || first.is_none() {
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
        for (i, d) in draws.iter().enumerate().filter(|(i, _)| self.active[*i]) {
            let kind = self.kinds[d[1] as usize].unwrap();
            let count = d[2] as usize;
            let stride = match kind {
                Kind::Capsule => 14,
                Kind::Analytic => 18,
                _ => 21,
            };
            let source = data.get(d[4] as usize..).unwrap_or_default();
            // Malformed or oversized packets use the ordinary checked
            // batch path. Never grow a store or use a partial permutation.
            if count > self.rows.capacity() - self.rows.len()
                || count > u16::MAX as usize
                || count > d[5] as usize
                || count > source.len() / stride
            {
                self.rows.clear();
                return;
            }
            for index in 0..count {
                // Classic glow and core may have different lengths. Their
                // common head keeps the glow below the unit-gain core.
                let center = match kind {
                    Kind::Capsule => source[3 * index..][..3].try_into().unwrap(),
                    Kind::Analytic => {
                        let Some(p) = analytic(&source[index * stride..], emitters, &self.tracks)
                        else {
                            self.rows.clear();
                            return;
                        };
                        p
                    }
                    _ => source[stride * index..][..3].try_into().unwrap(),
                };
                self.rows.push(Row {
                    center,
                    depth: 0.,
                    order: if kind == Kind::Capsule {
                        u32::MAX
                    } else {
                        d[DRAW_KEY + 5] as u32
                    },
                    draw: i as u16,
                    index: index as u16,
                    slot: index as u16,
                    kind,
                });
            }
        }
    }

    /// Negative view Z is forward. Translation is common to every row.
    pub fn sort(&mut self, axis: [f32; 3]) {
        if self.rows.is_empty() || self.axis == Some(axis) {
            return;
        }
        self.axis = Some(axis);
        for row in &mut self.rows {
            let [x, y, z] = row.center;
            let depth = axis[0] * x + axis[1] * y + axis[2] * z;
            row.depth = if depth.is_finite() && depth != 0. {
                depth
            } else {
                0.
            };
        }
        self.rows.sort_unstable_by(|a, b| {
            a.depth
                .total_cmp(&b.depth)
                .then_with(|| a.kind.bolt().cmp(&b.kind.bolt()))
        });
        // No smoke lies between any two bolts in the same span. Restore
        // the retained batches (including the glow-before-core tie) there.
        for span in self
            .rows
            .chunk_by_mut(|a, b| a.kind.bolt() == b.kind.bolt())
        {
            span.sort_unstable_by_key(|r| (r.order, r.draw, r.index));
        }
        self.front = self.rows.len();
        while self.front > 0 && self.rows[self.front - 1].kind == Kind::Capsule {
            self.front -= 1;
        }
    }
}

// Position only, from the same rebased clock, velocity keys and local
// transform as particle-analytic.vert and sprites.wgsl. Spawn coordinates
// alone can be at the origin even when the smoke is across the map.
fn analytic(row: &[f32], emitters: &[f32], tracks: &[f32]) -> Option<[f32; 3]> {
    if !(0.0..(emitters.len() / 12) as f32).contains(&row[16]) {
        return None;
    }
    let emitter = emitters.as_chunks::<12>().0.get(row[16] as usize)?;
    let track = tracks.as_chunks::<256>().0.get(row[17] as usize)?;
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
    Some(std::array::from_fn(|k| p[k] + emitter[k] * track[5]))
}
