//! Read the shared effect arena before it is reused. Map cards and steam
//! have planar attributes. Rolling dust uses interleaved particle records.
use crate::online::trails::{CAPACITY, TRAILS};
use crate::online::steam::{Batches, VOLUMES, VOLUME_VALUES, WISPS, WISP_SOURCES, WISP_VALUES};
use bfe_environment::layout::squares;
use bfe_render::effects as fx;
use bytemuck::{Pod, Zeroable};

const CARD_VALUES: usize = 10;
const CARD_CORNERS: usize = 4;
const CARD_WORDS: usize = squares::CAPACITY * 6 + CARD_VALUES * CARD_CORNERS;

#[derive(Clone, Copy)]
pub(super) struct CardBatch {
    handle: u32,
    pub image: usize,
    pub at: usize,
    pub count: usize,
}

// Matches Steam in atmosphere.wgsl. The seed rows in each source's block
// are consecutive vec4s in the shader. Both clocks and wake sets come from
// the actual draw packets, even when their values happen to be identical.
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub(super) struct Vent {
    pub origin_kind: [f32; 4],
    pub direction: [f32; 4],
    pub extent: [f32; 4],
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub(super) struct Steam {
    pub clocks: [f32; 4],
    pub wakes: [[f32; 4]; 8],
    pub motion: [[f32; 4]; 8],
    pub vents: [Vent; VOLUMES],
    pub sources: [[f32; 4]; WISP_SOURCES],
    pub directions: [[f32; 4]; WISP_SOURCES],
    pub wisp_wakes: [[f32; 4]; 8],
    pub wisp_motion: [[f32; 4]; 8],
    pub seeds: [[[f32; 4]; WISPS / WISP_SOURCES]; WISP_SOURCES],
}

#[derive(Default)]
pub(in crate::graphics::world) struct Frame {
    pub(super) trails: Vec<[f32; 16]>,
    pub(super) batches: Vec<CardBatch>,
    pub(super) cards: Vec<f32>,
    pub(super) steam: Option<Box<Steam>>,
    pub(super) volumes: u32,
    pub(super) wisps: Option<(u32, usize)>,
}

fn integer(value: f64) -> Option<usize> {
    let n = value as usize;
    (n as f64 == value).then_some(n)
}

struct Draws<'a> {
    rows: &'a [f64],
    data: &'a [f32],
}

impl<'a> Draws<'a> {
    fn new(input: &'a [f64], data: &'a [f32]) -> Self {
        let n = input
            .get(fx::IN_DRAWS)
            .and_then(|&v| integer(v))
            .unwrap_or(0);
        let rows = input.get(fx::DRAW_AT..).unwrap_or_default();
        let end = rows.len().min(n.min(fx::MAX_DRAWS) * fx::DRAW_STRIDE);
        Self {
            rows: &rows[..end],
            data,
        }
    }

    fn row(&self, kind: usize, handle: u32) -> Option<&'a [f64; fx::DRAW_STRIDE]> {
        self.rows
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .find(|r| r[0] == kind as f64 && r[1] == handle as f64)
    }

    fn packet(
        &self,
        row: &[f64],
        limit: usize,
        stride: usize,
        tail: usize,
    ) -> Option<(usize, &'a [f32], &'a [f32])> {
        let count = integer(row[2])?;
        if count == 0 || count > limit {
            return None;
        }
        // KIND_INTO has no partial-upload field. Its data offset is one
        // word earlier and its texture handle occupies the ordinary offset.
        let at = if row[0] == fx::KIND_INTO as f64 {
            integer(row[3])?
        } else {
            if row[3] != 0. {
                return None;
            }
            integer(row[4])?
        };
        let words = self.data.get(at..)?.get(..count * stride + tail)?;
        if !words.iter().all(|w| w.is_finite()) {
            return None;
        }
        let (planes, values) = words.split_at(count * stride);
        Some((count, planes, values))
    }
}

impl Frame {
    /// Each rolling unit publishes its own clock and ground tint after
    /// the active prefix. Repeat those four words per instance so all
    /// visible rolls can share a draw and both eyes see the same ages.
    pub(super) fn trails(&mut self, handle: Option<u32>, input: &[f64], data: &[f32]) {
        self.trails.clear();
        let Some(id) = handle else { return };
        let draws = Draws::new(input, data);
        let batches = draws
            .rows
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .filter(|row| row[0] == fx::KIND_BATCH as f64 && row[1] == f64::from(id));
        for row in batches.take(TRAILS) {
            let Some((_, particles, clock_tint)) = draws.packet(row, CAPACITY, 12, 4) else {
                continue;
            };
            for src in particles.as_chunks::<12>().0 {
                if src[7] <= 0. || src[8] <= 0. || src[10] <= 0. {
                    continue;
                }
                let mut instance = [0.; 16];
                instance[..12].copy_from_slice(src);
                instance[12..].copy_from_slice(clock_tint);
                self.trails.push(instance);
            }
        }
    }

    pub(super) fn publish(
        &mut self,
        cards: impl IntoIterator<Item = (u32, usize)>,
        steam: Option<Batches>,
        input: &[f64],
        data: &[f32],
    ) {
        self.batches.clear();
        self.cards.clear();
        self.volumes = 0;
        self.wisps = None;
        let draws = Draws::new(input, data);
        // The host admits the fog band first, then the dust classes, in
        // increasing batch ID. Preserve its far-to-near order within each.
        // Only live draws count against the arena limit.
        // A late class can be the only visible one on a large map.
        self.batches
            .extend(cards.into_iter().map(|(handle, image)| CardBatch {
                handle,
                image,
                at: 0,
                count: 0,
            }));
        self.cards
            .reserve_exact(self.batches.len().min(fx::MAX_DRAWS) * CARD_WORDS);
        for batch in &mut self.batches {
            let Some((count, planes, values)) = draws
                .row(fx::KIND_BATCH, batch.handle)
                .and_then(|r| draws.packet(r, squares::CAPACITY, 6, CARD_VALUES))
            else {
                continue;
            };
            batch.at = self.cards.len();
            batch.count = count;
            self.cards.extend_from_slice(planes);
            // A tiny per-vertex stream shares the tint and both axes
            // across all instances. The two large planes stay intact.
            for _ in 0..CARD_CORNERS {
                self.cards.extend_from_slice(values);
            }
        }
        if let Some(owner) = steam {
            self.publish_steam(&draws, owner);
        }
    }

    // The buffer always fits every vent and seed. Without a smoke draw the
    // shader only reads through the final active box, even on a warm target.
    pub(super) fn steam_bytes(&self) -> Option<&[u8]> {
        use std::mem::{offset_of, size_of};
        let values = self.steam.as_deref().filter(|_| self.volumes != 0)?;
        let end = match self.wisps {
            Some((n, _)) => offset_of!(Steam, seeds) + n as usize * size_of::<[f32; 4]>(),
            None => offset_of!(Steam, vents) + self.volumes as usize * size_of::<Vent>(),
        };
        Some(&bytemuck::bytes_of(values)[..end])
    }

    fn publish_steam(&mut self, draws: &Draws<'_>, owner: Batches) {
        // A clipped draw list may contain just the offscreen draw. Never
        // composite a previous frame's target or an unrelated batch.
        let Some(into) = draws
            .row(fx::KIND_INTO, owner.volume)
            .filter(|row| row[4] == owner.target as f64)
        else {
            return;
        };
        let Some((count, planes, volume)) = draws.packet(into, VOLUMES, 10, VOLUME_VALUES) else {
            return;
        };
        let Some((_, _, composite)) = draws
            .row(fx::KIND_BATCH, owner.composite)
            .and_then(|r| draws.packet(r, 1, 0, 3))
        else {
            return;
        };
        if composite[2] < 0.5
            || composite[..2] != volume[1..3]
            || composite[0] <= 0.
            || composite[1] <= 0.
        {
            return;
        }
        let steam = self.steam.get_or_insert_with(|| Box::new(Steam::zeroed()));
        steam.clocks = [volume[0], volume[3], 0., 0.];
        steam
            .wakes
            .copy_from_slice(volume[4..36].as_chunks::<4>().0);
        steam
            .motion
            .copy_from_slice(volume[36..68].as_chunks::<4>().0);
        let (origins, rest) = planes.split_at(3 * count);
        let (directions, rest) = rest.split_at(3 * count);
        let (extents, kinds) = rest.split_at(3 * count);
        for (i, vent) in steam.vents[..count].iter_mut().enumerate() {
            let span = i * 3..i * 3 + 3;
            let direction = &directions[span.clone()];
            let extent = &extents[span.clone()];
            if direction == [0.; 3] || extent.iter().any(|&n| n <= 0.) {
                return;
            }
            vent.origin_kind[..3].copy_from_slice(&origins[span]);
            vent.origin_kind[3] = kinds[i];
            vent.direction[..3].copy_from_slice(direction);
            vent.extent[..3].copy_from_slice(extent);
        }
        self.volumes = count as u32;

        let Some((handle, image)) = owner.wisps else {
            return;
        };
        let Some((n, seeds, wisp)) = draws
            .row(fx::KIND_BATCH, handle)
            .and_then(|r| draws.packet(r, WISPS, 4, WISP_VALUES))
        else {
            return;
        };
        let seeds = seeds.as_chunks::<4>().0;
        if seeds
            .iter()
            .any(|s| !(0.0..WISP_SOURCES as f32).contains(&s[0]) || s[0].fract() != 0.)
        {
            return;
        }
        steam.clocks[2] = wisp[0];
        steam.clocks[3] = wisp[WISP_VALUES - 1];
        steam
            .sources
            .copy_from_slice(wisp[1..37].as_chunks::<4>().0);
        steam
            .directions
            .copy_from_slice(wisp[37..73].as_chunks::<4>().0);
        steam
            .wisp_wakes
            .copy_from_slice(wisp[73..105].as_chunks::<4>().0);
        steam
            .wisp_motion
            .copy_from_slice(wisp[105..137].as_chunks::<4>().0);
        steam.seeds.as_flattened_mut()[..n].copy_from_slice(seeds);
        self.wisps = Some((n as u32, image));
    }
}
