//! Sort indices into the published geometry. Nothing here owns GPU handles.
//! Keep the original ordinal even after batching by image or by blend mode.
use bfe_render::{effects, instances, math, transparent};
use std::{cmp::Ordering, ops::Range};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(in crate::graphics) struct Key {
    pub(super) center: [f64; 3],
    group: f64,
    render: f64,
    id: f64,
}

impl Key {
    pub(super) fn at(center: [f64; 3], id: usize) -> Self {
        Self {
            center,
            id: id as f64,
            ..Default::default()
        }
    }

    pub(super) fn instance(row: &[f64; instances::REC_STRIDE], center: [f64; 3]) -> Self {
        let i = instances::REC_BLEND;
        Self {
            center,
            group: row[i + 1],
            render: row[i + 2],
            id: row[i + 3],
        }
    }

    pub(super) fn view(slot: usize) -> Self {
        // The foreground producer supplies an explicit sequence, including
        // flash draws interleaved with references to the blended arm parts.
        Self {
            render: slot as f64,
            ..Default::default()
        }
    }

    pub(super) fn shield(center: [f32; 3], id: usize) -> Self {
        Self {
            render: 4.,
            ..Self::at(center.map(f64::from), id)
        }
    }

    pub(super) fn shock(center: [f64; 3], id: usize) -> Self {
        Self {
            render: 6.,
            ..Self::at(center, id)
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::graphics) struct Effect {
    pub(super) key: Key,
    pub(super) row: u32,
}

impl Effect {
    /// The sort center belongs to the producer. It can differ from the
    /// model origin and from the center of the compacted vertex stream.
    pub(in crate::graphics) fn new(row: &[f64], ordinal: usize) -> Self {
        let k = &row[effects::DRAW_KEY..];
        Self {
            key: Key {
                group: k[0],
                render: k[1],
                center: [k[2], k[3], k[4]],
                id: k[5],
            },
            row: ordinal as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tie {
    // GL emits the world buckets, effects, then the instance bank.
    // Within that bank the placed records precede the live ones.
    Bucket(u32),
    Effect(u32),
    Placed(u32),
    Actor(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Draw {
    Mesh {
        bank: u8,
        phase: u8,
        mesh: u32,
        slot: u32,
    },
    Model(u32),
    Post {
        mesh: u32,
        slot: u32,
        mirrored: bool,
    },
    Shell {
        slot: u32,
        aura: bool,
    },
    Shaft,
    Shock(u32),
    Ribbon,
}

#[derive(Clone, Copy)]
struct Item {
    key: [f64; 4],
    tie: Tie,
    serial: u32,
    draw: Draw,
}

impl Item {
    fn compare(&self, other: &Self) -> Ordering {
        transparent::compare(&self.key, &other.key)
            .then_with(|| self.tie.cmp(&other.tie))
            .then_with(|| self.serial.cmp(&other.serial))
    }
}

#[derive(Default)]
pub(in crate::graphics::world) struct List {
    clip: math::Mat4,
    distant: bool,
    entries: Vec<Item>,
}

impl List {
    pub(super) fn begin(&mut self, camera: &[f32; 244], distant: bool) {
        self.entries.clear();
        // Includes the actual bank's projection and the eye's view matrix,
        // including an oblique mirror. Jitter only moves raster X and Y.
        let projection = std::array::from_fn(|i| f64::from(camera[i]));
        let view = std::array::from_fn(|i| f64::from(camera[16 + i]));
        self.clip = math::mul(&projection, &view);
        self.distant = distant;
    }

    pub(super) fn push(&mut self, key: Key, tie: Tie, draw: Draw) {
        let mut z = transparent::three_z(&self.clip, None, &key.center);
        if self.distant {
            // FarPass uses Vector3.applyMatrix4. The near list uses Vector4
            // without a divide. A center at the eye can still enclose pixels.
            let m = &self.clip;
            let [x, y, depth] = key.center;
            let w = m[3] * x + m[7] * y + m[11] * depth + m[15];
            z *= w.recip();
        }
        // Never feed a non-transitive NaN comparator to sort_unstable_by.
        // Invalid values tie at a finite fallback, then use the original ID.
        let key = [key.group, key.render, z, key.id].map(|x| if x.is_finite() { x } else { 0. });
        let serial = self.entries.len() as u32;
        self.entries.push(Item {
            key,
            tie,
            serial,
            draw,
        });
    }

    pub(super) fn effect(&mut self, effect: Effect, draw: Draw) {
        self.push(effect.key, Tie::Effect(effect.row), draw);
    }

    pub(super) fn sort(&mut self) {
        self.entries.sort_unstable_by(Item::compare);
    }

    pub(super) fn runs(&self) -> Runs<'_> {
        Runs(&self.entries)
    }
}

/// Only ascending, contiguous instance slots may share a direct indexed
/// draw. Keep the original base instance for lighting and motion. Two-pass
/// source-over surfaces must finish both sides before the next placement.
pub(super) struct Runs<'a>(&'a [Item]);

impl Runs<'_> {
    pub(super) fn next(
        &mut self,
        can_merge: impl FnOnce(Draw) -> bool,
    ) -> Option<(Draw, Range<u32>)> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        let draw = first.draw;
        let start = match draw {
            Draw::Mesh { slot, .. } | Draw::Post { slot, .. } => slot,
            _ => return Some((draw, 0..1)),
        };
        let mut end = start + 1;
        if can_merge(draw) {
            while let Some((next, rest)) = self.0.split_first() {
                let mut expected = draw;
                match &mut expected {
                    Draw::Mesh { slot, .. } | Draw::Post { slot, .. } => *slot = end,
                    _ => unreachable!(),
                }
                if next.draw != expected {
                    break;
                }
                self.0 = rest;
                end += 1;
            }
        }
        Some((draw, start..end))
    }
}
