//! Consume the battle's existing particle publications. Simulation, emitter
//! clocks, socket transforms and lifetimes stay with the presentation owner.
//! Only live rows cross to wgpu, once per frame for both eyes.
mod gpu;
#[cfg(test)]
mod order_tests;
pub(super) use gpu::{Pipelines, Resident};
use crate::online::particles::{Recipe, SORT_ROWS};
use bfe_render::effects as fx;
use fx::particle_order::{Kind, Order};
use std::ops::Range;

const ANALYTIC: u32 = 1;
const NEAR_FADE: u32 = 2;
const BOLT: u32 = 4;
const OWNER_WORDS: usize = 12;
const MAX_EMITTERS: usize = 1024;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Sprite {
    position: [f32; 3],
    flags: u32,
    color: [f32; 4],
    shape: [f32; 4],
    axis: [f32; 3],
    axis2: [f32; 3],
    frame: [f32; 4],
}

#[derive(Clone, Copy)]
struct Material {
    image: usize,
    flags: u32,
    additive: bool,
}

struct Draw {
    record: usize,
    batch: usize,
    order: u32,
    instances: Range<u32>,
}

#[derive(Default)]
pub(crate) struct Frame {
    swbf2: bool,
    materials: Vec<Option<Material>>,
    tracer_handle: Option<usize>,
    tracers: Range<u32>,
    emitters: Vec<f32>,
    sprites: Vec<Sprite>,
    draws: Vec<Draw>,
    order: Order,
    destinations: Vec<u32>,
}

impl Frame {
    pub(super) fn counts(&self) -> [usize; 2] {
        let tracers = self.tracers.len();
        [self.sprites.len() - tracers, tracers]
    }

    pub(super) fn omit_sprites(&mut self) {
        self.draws.clear();
        self.order.clear();
    }

    pub(crate) fn new(swbf2: bool, tracks: &[f32]) -> Self {
        Self {
            swbf2,
            order: Order::new(tracks, SORT_ROWS),
            draws: Vec::with_capacity(fx::MAX_DRAWS),
            emitters: Vec::with_capacity(MAX_EMITTERS * OWNER_WORDS),
            sprites: Vec::with_capacity(SORT_ROWS),
            destinations: Vec::with_capacity(SORT_ROWS),
            ..Self::default()
        }
    }

    pub(crate) fn register(&mut self, handle: u32, recipe: Recipe) {
        let kind = Kind::sprite(recipe.analytic, recipe.bolt, recipe.additive);
        self.order.register(handle, kind);
        let index = handle as usize;
        if index >= self.materials.len() {
            self.materials.resize(index + 1, None);
        }
        let flags = if recipe.boosted_bolt() {
            BOLT
        } else if self.swbf2 {
            NEAR_FADE
        } else {
            0
        };
        self.materials[index] = Some(Material {
            image: recipe.image,
            flags: flags | if recipe.analytic { ANALYTIC } else { 0 },
            additive: recipe.additive,
        });
    }

    pub(crate) fn register_tracers(&mut self, handle: u32) {
        self.tracer_handle = Some(handle as usize);
        self.order.register(handle, Kind::Capsule);
    }

    pub(crate) fn register_sniper(&mut self, handle: u32) {
        self.order.register(handle, Kind::Sniper);
    }

    // Enhanced light streaks publish four planes instead of interleaved
    // sprites. Keep both endpoints and the original color and taper.
    fn append_tracers(&mut self, rows: &[f32], count: usize) {
        if count > rows.len() / 14 {
            return;
        }
        let start = self.sprites.len() as u32;
        let (heads, rows) = rows.split_at(3 * count);
        let (tails, rows) = rows.split_at(3 * count);
        let (colors, sizes) = rows.split_at(4 * count);
        for i in 0..count {
            self.sprites.push(Sprite {
                position: heads.as_chunks::<3>().0[i],
                axis: tails.as_chunks::<3>().0[i],
                shape: sizes.as_chunks::<4>().0[i],
                color: colors.as_chunks::<4>().0[i],
                flags: 0,
                frame: [0.; 4],
                axis2: [0.; 3],
            });
        }
        self.tracers = start..self.sprites.len() as u32;
    }

    pub(crate) fn publish(&mut self, input: &[f64], data: &[f32]) {
        self.order.collect(input, data);
        self.emitters.clear();
        self.sprites.clear();
        self.draws.clear();
        self.tracers = 0..0;
        if input[fx::IN_OWNERS] > 0. {
            let owner = &input[fx::OWNER_AT..];
            let count = (owner[2] as usize).min(MAX_EMITTERS);
            if let Some(rows) = data
                .get(owner[3] as usize..)
                .and_then(|d| d.get(..count * OWNER_WORDS))
            {
                self.emitters.extend_from_slice(rows);
            }
        }
        for (record, draw) in input[fx::DRAW_AT..]
            .as_chunks::<{ fx::DRAW_STRIDE }>().0.iter()
            .take((input[fx::IN_DRAWS] as usize).min(fx::MAX_DRAWS))
            .enumerate()
        {
            if draw[0] != fx::KIND_BATCH as f64 {
                continue;
            }
            let batch = draw[1] as usize;
            let Some(rows) = data.get(draw[4] as usize..) else {
                continue;
            };
            let count = draw[2] as usize;
            if count > SORT_ROWS - self.sprites.len()
                && (self.tracer_handle == Some(batch) || self.materials.get(batch).is_some_and(Option::is_some))
            {
                // The admitted pools fit in full. Refuse a malformed
                // excess batch without growing or indexing a partial run.
                self.order.clear();
                continue;
            }
            if self.tracer_handle == Some(batch) {
                self.append_tracers(rows, count);
                continue;
            }
            let Some(&Some(material)) = self.materials.get(batch) else {
                continue;
            };
            let first = self.sprites.len() as u32;
            let flags = material.flags;
            // The game publishes two interleaved formats. The analytic one
            // supplies velocity and birth metadata in place of axes and UVs.
            if flags & ANALYTIC != 0 {
                for row in rows.as_chunks::<18>().0.iter().take(count) {
                    let emitter = row[16];
                    if !(0.0..(self.emitters.len() / OWNER_WORDS) as f32).contains(&emitter) {
                        continue;
                    }
                    self.sprites.push(Sprite {
                        position: row[..3].try_into().unwrap(),
                        flags,
                        color: row[6..10].try_into().unwrap(),
                        shape: row[10..14].try_into().unwrap(),
                        axis: row[3..6].try_into().unwrap(),
                        axis2: [0.; 3],
                        frame: row[14..18].try_into().unwrap(),
                    });
                }
            } else {
                for row in rows.as_chunks::<21>().0.iter().take(count) {
                    self.sprites.push(Sprite {
                        position: row[..3].try_into().unwrap(),
                        flags,
                        color: row[3..7].try_into().unwrap(),
                        shape: row[7..11].try_into().unwrap(),
                        axis: row[11..14].try_into().unwrap(),
                        axis2: row[14..17].try_into().unwrap(),
                        frame: row[17..21].try_into().unwrap(),
                    });
                }
            }
            let end = self.sprites.len() as u32;
            if first < end {
                self.draws.push(Draw {
                    record,
                    batch,
                    order: draw[fx::DRAW_KEY + 5] as u32,
                    instances: first..end,
                });
            }
        }
        self.draws.sort_unstable_by_key(|d| (d.order, d.batch));
    }

    #[cfg(test)]
    pub(super) fn pack(&mut self, axis: [f32; 3]) {
        self.order.sort(axis);
        self.pack_sorted();
    }

    pub(super) fn pack_view(&mut self, view: &crate::scene::View) {
        use bfe_render::math::{self, Frustum};
        let projection = std::array::from_fn(|i| view.values[i]);
        let matrix = std::array::from_fn(|i| view.values[16 + i]);
        let frustum = Frustum::from_matrix(&math::mul(&projection, &matrix));
        self.order.sort_view(
            [2, 6, 10].map(|i| matrix[i] as f32), matrix[14] as f32, &frustum, 0.,
        );
        self.pack_sorted();
    }

    /// Scattered births on either side of one bolt should still take
    /// only two smoke draws. Permute each material in place before upload.
    fn pack_sorted(&mut self) {
        if self.order.split().0.is_empty() {
            return;
        }
        let mut starts = [0; fx::MAX_DRAWS];
        for draw in &self.draws {
            starts[draw.record] = draw.instances.start;
        }
        self.destinations.clear();
        self.destinations.extend(0..self.sprites.len() as u32);
        self.order.pack(|row, slot| {
            if row.kind == Kind::Sniper {
                return false; // the separate sniper upload stays in owner order
            }
            let base = if row.kind == Kind::Capsule {
                self.tracers.start
            } else {
                starts[row.draw as usize]
            };
            self.destinations[(base + u32::from(row.slot)) as usize] = base + u32::from(slot);
            true
        });
        for i in 0..self.destinations.len() {
            while self.destinations[i] as usize != i {
                let to = self.destinations[i] as usize;
                self.sprites.swap(i, to);
                self.destinations.swap(i, to);
            }
        }
    }
}
