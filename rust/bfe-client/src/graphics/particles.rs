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
    live: usize,
}

impl Frame {
    pub(super) fn counts(&self) -> [usize; 2] {
        let tracers = self.tracers.len();
        [self.live - tracers, tracers]
    }

    pub(super) fn omit_sprites(&mut self) {
        self.draws.clear();
        self.order.clear();
    }

    pub(crate) fn new(swbf2: bool, tracks: &[f32]) -> Self {
        Self {
            swbf2,
            order: Order::new(tracks, SORT_ROWS).with_near_fade(swbf2),
            draws: Vec::with_capacity(fx::MAX_DRAWS),
            emitters: Vec::with_capacity(MAX_EMITTERS * OWNER_WORDS),
            // One original prefix plus at most one extra copy per live
            // instance when the main view would fragment a draw.
            sprites: Vec::with_capacity(2 * SORT_ROWS),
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
        self.live = self.sprites.len();
        self.draws.sort_unstable_by_key(|d| (d.order, d.batch));
    }

    #[cfg(test)]
    pub(super) fn pack(&mut self, axis: [f32; 3]) {
        self.order.sort(axis);
        self.pack_sorted();
    }

    pub(super) fn pack_view(&mut self, view: &crate::scene::View) {
        use bfe_render::math;
        // Match the precision and pixel angle used at submission. The
        // render target and temporal offset are chosen after publication.
        // A changed resolution, jitter, mirror or other eye can still
        // require a fresh order against this shared instance upload.
        let camera = view.values.map(|v| v as f32);
        let projection = std::array::from_fn(|i| f64::from(camera[i]));
        let matrix = std::array::from_fn(|i| f64::from(camera[16 + i]));
        let clip = math::mul(&projection, &matrix);
        sort_camera(&mut self.order, &camera, &clip);
        self.pack_sorted();
    }

    /// Gather scattered bolt strips in each gap between smoke rows.
    /// Preserve the original ranges for other views.
    fn pack_sorted(&mut self) {
        self.sprites.truncate(self.live);
        if self.order.split().0.is_empty() {
            return;
        }
        let mut starts = [0; fx::MAX_DRAWS];
        for draw in &self.draws {
            starts[draw.record] = draw.instances.start;
        }
        self.order.pack_runs(|run| {
            let base = if run[0].kind == Kind::Capsule {
                self.tracers.start
            } else {
                starts[run[0].draw as usize]
            };
            let slot = self.sprites.len() as u32 - base;
            for row in run {
                self.sprites.push(self.sprites[base as usize + row.index as usize]);
            }
            slot
        });
    }
}

fn sort_camera(order: &mut Order, camera: &[f32], clip: &bfe_render::math::Mat4) {
    let angle = if camera[67] > 0. {
        2. / (camera[5].abs() * camera[67]).max(1.)
    } else {
        0. // No target size yet. Use the streak's published pixel angle.
    };
    order.sort_view([camera[18], camera[22], camera[26]], camera[30], clip, angle);
}

// A mirror can clear all of the smoke that was split in the main view.
// Use the longest consecutive range available in either representation.
fn ranges(mut rows: &[fx::particle_order::Row]) -> impl Iterator<Item = Range<u32>> + '_ {
    std::iter::from_fn(move || {
        let first = rows.first()?;
        let (mut original, mut packed) = (true, true);
        let mut n = 1;
        for pair in rows.windows(2) {
            let a = original && pair[0].index + 1 == pair[1].index;
            let b = packed && pair[0].slot + 1 == pair[1].slot;
            if !a && !b { break; }
            (original, packed) = (a, b);
            n += 1;
        }
        let start = if original { u32::from(first.index) } else { first.slot };
        rows = &rows[n..];
        Some(start..start + n as u32)
    })
}
