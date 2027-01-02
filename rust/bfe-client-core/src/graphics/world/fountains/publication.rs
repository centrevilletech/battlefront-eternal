//! Only live rows authorize a draw. The owner keeps its old values when
//! no fountain is visible, and the draw arena may fill between two layers.
use super::LAYERS;
use crate::online::fountains::{Fountains, Publication};
use bfe_render::{effects as fx, fountain_resources::FOUNTAINS, math::Frustum};
use bytemuck::{Pod, Zeroable};

pub(super) const JET_WORDS: usize = 42;
pub(super) const WATER_WORDS: usize = 100;
pub(super) const SPRAY_WORDS: usize = 86;
pub(super) const SPLASHES: usize = 8 * 24;
pub(super) type Centres = [[f64; 4]; FOUNTAINS];

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub(super) struct Values {
    // Each of the three publications has its own clock. W enables the
    // authored foam image once the material bank has also accepted it.
    pub clocks: [f32; 4],
    pub sky_tier: [f32; 4],
    pub sun: [f32; 4],
    pub sunlight: [f32; 4],
    pub sources: [[f32; 4]; FOUNTAINS],
    // Tier, outer pool, index in the original (sparse) source list.
    pub levels: [[f32; 4]; FOUNTAINS],
    pub basins: [[f32; 4]; FOUNTAINS],
    pub wakes: [[f32; 4]; 8],
    pub motion: [[f32; 4]; 8],
    pub spray_sources: [[f32; 4]; FOUNTAINS],
    pub spray_wakes: [[f32; 4]; 8],
    pub spray_motion: [[f32; 4]; 8],
}

#[derive(Clone, Copy, Default)]
pub(super) struct Draws {
    pub basins: [bool; 2],
    pub jets: [bool; LAYERS.len()],
    pub shown: u32,
    pub splashes: bool,
}

impl Draws {
    pub(super) fn active(self) -> bool {
        self.shown != 0 || self.basins.contains(&true)
    }
}

#[derive(Default)]
pub(in crate::graphics::world) struct Frame {
    pub(super) foam: Option<usize>,
    pub(super) anisotropy: u16,
    pub(super) draws: Draws,
    pub(super) data: Option<Box<Data>>,
}

pub(super) struct Data {
    pub values: Values,
    pub centres: Centres,
    pub seeds: [[f32; 4]; SPLASHES],
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(in crate::graphics::world) struct Plan {
    pub basins: bool,
    pub jets: bool,
    pub splashes: bool,
}

impl Plan {
    pub(in crate::graphics::world) fn active(self) -> bool {
        self.basins || self.jets || self.splashes
    }
}

#[derive(Default)]
pub(super) struct Bounds {
    pub pools: [[f32; 4]; FOUNTAINS],
    pub nozzles: [[f32; 4]; FOUNTAINS],
    splashes: [[f32; 4]; 8],
}

impl Bounds {
    pub(super) fn has_splashes(&self) -> bool {
        self.splashes.iter().any(|s| s[3] > 0.)
    }

    pub(super) fn update(&mut self, data: &Data, draws: Draws) {
        let v = &data.values;
        self.pools = v.basins;
        self.nozzles = v.sources;
        self.splashes.fill([0.; 4]);
        if !draws.splashes {
            return;
        }
        // Match FountainSpray's lifetime and test for water around a nozzle.
        // Avoid drawing 192 clipped quads while nobody is wading.
        for (i, &[x, y, z, born]) in v.spray_wakes.iter().enumerate() {
            let age = v.clocks[2] - born;
            if age <= 0. || age >= 0.7 {
                continue;
            }
            let mut level = y + 0.15;
            for &[sx, sy, sz, visible] in &v.spray_sources {
                let d = (x - sx).hypot(z - sz);
                if visible > 0.5 && d < 6.3 && (level - sy).abs() < 1.8 {
                    level = sy + if d < 3.9 { 0.58 } else { -0.25 };
                    // Upward speeds span 2..4 m/s. Center the sphere on
                    // the falling arc, with room for the stretched quad.
                    let height = level + (3. - 7.5 * age) * age;
                    let spread = 2.7 * v.spray_motion[i][3].abs() * age;
                    self.splashes[i] = [x, height, z, spread.hypot(age) + 0.08];
                }
            }
        }
    }

    pub(super) fn plan(&self, draws: Draws, frustum: &Frustum) -> Plan {
        let shown = |x, y, z, radius| frustum.sphere(&[x, y, z].map(f64::from), f64::from(radius));
        let splashes = draws.splashes
            && self
                .splashes
                .iter()
                .any(|&[x, y, z, radius]| radius > 0. && shown(x, y, z, radius));
        let basins = draws.basins.contains(&true)
            && (splashes
                || self.pools.iter().any(|&[x, y, z, radius]| {
                    radius > 0. && shown(x, y + 0.4, z, radius.max(4.) + 0.1)
                }));
        // The publication used the prior camera. Reject an eye only when
        // the entire 9 m envelope used by MapEffects is outside its view.
        let jets = draws.shown != 0
            && self
                .nozzles
                .iter()
                .any(|&[x, y, z, enabled]| enabled > 0.5 && shown(x, y + 2., z, 9.));
        Plan {
            basins,
            jets,
            splashes,
        }
    }
}

impl Frame {
    pub(in crate::graphics::world) fn counts(&self) -> [usize; 4] {
        [
            self.draws.basins.iter().filter(|&&on| on).count(),
            self.draws.shown as usize,
            self.draws.jets.iter().filter(|&&on| on).count(),
            usize::from(self.draws.splashes) * SPLASHES,
        ]
    }

    pub(in crate::graphics::world) fn clear(&mut self) {
        self.draws = Draws::default();
    }

    pub(in crate::graphics::world) fn publish(
        &mut self,
        owner: Option<&Fountains>,
        input: &[f64],
        data: &[f32],
        anisotropy: u16,
    ) {
        self.anisotropy = anisotropy.clamp(1, 16);
        if let Some(owner) = owner.and_then(Fountains::published) {
            self.read(&owner, input, data);
        } else {
            self.clear();
        }
    }

    pub(super) fn read(&mut self, owner: &Publication<'_>, input: &[f64], data: &[f32]) {
        self.clear();
        let Some(rows) = input.get(fx::DRAW_AT..) else {
            return;
        };
        let count = input[fx::IN_DRAWS] as usize;
        if count == 0 || count as f64 != input[fx::IN_DRAWS] {
            return;
        }
        let rows = rows
            .as_chunks::<{ fx::DRAW_STRIDE }>()
            .0
            .iter()
            .take(count.min(fx::MAX_DRAWS));
        let Some(words) = data.get(owner.at..) else {
            return;
        };
        let mut captured = false;
        let mut splash = false;
        let mut into = None;
        let mut layers = [0.; LAYERS.len()];
        let water = JET_WORDS + 3;
        let spray = water + WATER_WORDS;
        let at = owner.at as f64;
        for row in rows {
            let [kind, id, n, from, offset, size, ..] = *row;
            // The producer emits an INTO immediately followed by its
            // composite. A later composite belongs to a different layer.
            let preceding = into.take();
            if kind == fx::KIND_MODEL as f64 && from == at + water as f64 {
                for (flag, model) in self.draws.basins.iter_mut().zip(owner.basins) {
                    *flag |= id == f64::from(model);
                }
            } else if kind == fx::KIND_COPY as f64 && id == f64::from(owner.behind) {
                captured = n > 0. && from > 0. && offset == 0.;
            } else if kind == fx::KIND_BATCH as f64 && id == f64::from(owner.splashes) {
                splash = n == SPLASHES as f64 && from == 0. && offset == at + spray as f64;
            } else if kind == fx::KIND_BATCH as f64 && id == f64::from(owner.composite) {
                if let Some((index, amount, packed)) = preceding {
                    if n == 1.
                        && from == 0.
                        && offset == at + JET_WORDS as f64
                        && composite(words, packed)
                    {
                        layers[index] = amount;
                    }
                }
            } else if captured && (kind == fx::KIND_INTO as f64 || kind == fx::KIND_BATCH as f64) {
                let Some(i) = owner.jets.iter().position(|&batch| id == f64::from(batch)) else {
                    continue;
                };
                // Each INTO points straight at the shared parameters in
                // word 3. BATCH reserves that word for the upload start.
                if LAYERS[i].soft() {
                    if kind == fx::KIND_INTO as f64
                        && from == at
                        && offset == f64::from(owner.target)
                    {
                        into = Some((i, n, size));
                    }
                } else if kind == fx::KIND_BATCH as f64 && from == 0. && offset == at {
                    layers[i] = n;
                }
            }
        }
        if !self.draws.basins.contains(&true) && !layers.iter().any(|&n| n > 0.) {
            return;
        }
        let data = self.data.get_or_insert_with(|| {
            Box::new(Data {
                values: Values::zeroed(),
                centres: *owner.centres,
                seeds: [[0.; 4]; SPLASHES],
            })
        });
        data.centres = *owner.centres;
        data.values = Values::zeroed();
        if self.draws.basins.contains(&true) && !data.water(words.get(water..spray)) {
            self.draws.basins = [false; 2];
        }
        if let Some(shown) = data.jets(words) {
            self.draws.jets = layers.map(|n| n == f64::from(shown));
            if self.draws.jets.contains(&true) {
                self.draws.shown = shown;
            }
        }
        self.draws.splashes =
            splash && self.draws.basins.contains(&true) && data.spray(words.get(spray..));
    }
}

fn composite(words: &[f32], packed: f64) -> bool {
    let Some(&[w, h, enabled]) = words.get(JET_WORDS..).and_then(|v| v.first_chunk::<3>()) else {
        return false;
    };
    enabled.is_finite()
        && enabled >= 0.5
        && packed.is_finite()
        && w > 0.
        && h > 0.
        && f64::from(w) * 65536. + f64::from(h) == packed
}

impl Data {
    fn jets(&mut self, words: &[f32]) -> Option<u32> {
        let v = words.get(..JET_WORDS)?;
        if !v.iter().all(|n| n.is_finite()) || v[36] < 0.5 || v[37] < 0.5 {
            return None;
        }
        let sources = v[1..21].as_chunks::<4>().0;
        let shown = sources.iter().filter(|s| s[3] > 0.5).count();
        if shown == 0 {
            return None;
        }
        let mut used = [false; FOUNTAINS];
        for (i, &index) in v[31..31 + shown].iter().enumerate() {
            let slot = index as usize;
            let &source = sources.get(slot)?;
            if slot as f32 != index
                || used[slot]
                || source[3] <= 0.5
                || v[21 + slot] <= v[26 + slot]
            {
                return None;
            }
            used[slot] = true;
            self.values.sources[i] = source;
            self.values.levels[i] = [v[21 + slot], v[26 + slot], index, 0.];
        }
        self.values.clocks[0] = v[0];
        Some(shown as u32)
    }

    fn water(&mut self, words: Option<&[f32]>) -> bool {
        let Some(v) = words.filter(|v| v.iter().all(|x| x.is_finite())) else {
            return false;
        };
        let out = &mut self.values;
        out.clocks[1] = v[0];
        out.clocks[3] = v[99];
        out.sky_tier = [v[1], v[2], v[3], v[98]];
        out.sun[..3].copy_from_slice(&v[8..11]);
        out.sunlight[..3].copy_from_slice(&v[11..14]);
        out.wakes.copy_from_slice(v[14..46].as_chunks::<4>().0);
        out.motion.copy_from_slice(v[46..78].as_chunks::<4>().0);
        out.basins.copy_from_slice(v[78..98].as_chunks::<4>().0);
        out.basins.iter().any(|b| b[3] > 0.)
            && self
                .centres
                .iter()
                .zip(out.basins)
                .all(|(original, row)| original.map(|n| n as f32) == row)
    }

    fn spray(&mut self, words: Option<&[f32]>) -> bool {
        let Some(words) = words.and_then(|w| w.get(..SPLASHES * 4 + SPRAY_WORDS)) else {
            return false;
        };
        let (seeds, v) = words.split_at(SPLASHES * 4);
        let seeds = seeds.as_chunks::<4>().0;
        if !words.iter().all(|x| x.is_finite())
            || v[85] < 0.5
            || seeds.iter().any(|s| {
                !(0.0..8.).contains(&s[0])
                    || s[0].fract() != 0.
                    || s[1..].iter().any(|v| !(0.0..=1.).contains(v))
            })
        {
            return false;
        }
        self.seeds.copy_from_slice(seeds);
        self.values.clocks[2] = v[0];
        self.values
            .spray_sources
            .copy_from_slice(v[1..21].as_chunks::<4>().0);
        self.values
            .spray_wakes
            .copy_from_slice(v[21..53].as_chunks::<4>().0);
        self.values
            .spray_motion
            .copy_from_slice(v[53..85].as_chunks::<4>().0);
        true
    }
}
