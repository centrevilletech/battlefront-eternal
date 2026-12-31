//! The fish of a battle's water: up to twenty at once, swimming a little way
//! ahead of the camera, and the dead ones a blast in the water floats up. Only ever drawn: no
//! part of the battle reads them. Each is two rigid parts, a body and a tail that bends behind
//! it, in the two renderers' shared placement pass, so all fish of a type share two instanced draws.
use super::{Part, Placements};
use crate::{geometry::Geometry, loader::{material, material_swbf2_extended, MaterialKind, Mesh}, BattleContent, GameFamily};
use bfe_render::instances as draw;
use serde_json::json;
use std::f64::consts::{FRAC_PI_2, TAU};
use v8math::{hypot, max, min, sin, sin_cos};

const MODEL: &str = "@water/fish";
pub const COUNT: usize = 20;
const PARTS: usize = 2;
/// A new fish joins only while more places than this are free.
const SPARE: usize = 10;
/// The fish turn and float by the step, so they always take the same one.
const STEP: f64 = 1. / 60.;
const SPEED: f64 = 3.;
/// Seconds a fish outlives its last time in view.
const UNSEEN: f64 = 5.;
/// The body's third of the picture (of half a length), and where its last column is.
const COLUMN: f64 = 0.333;
const REAR: f64 = 0.5 - 2. * COLUMN;
/// Where a hidden fish is kept.
const AWAY: f64 = -1e5;

/// One type of fish: its length in metres and its picture (an index of the texture library).
#[derive(Clone, Copy, Debug)]
pub struct Kind {
    pub size: f64,
    pub texture: usize,
}

/// The water a fish swims in.
pub trait Water {
    /// The surface's height now.
    fn level(&self) -> f64;
    /// The ground's height under the water there; None where there is no water.
    fn bed(&mut self, x: f64, z: f64) -> Option<f64>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Swims,
    /// Dead, on its way up at this speed.
    Rises(f64),
    /// Dead, turning over by this much a step.
    Floats(f64),
}

#[derive(Clone, Copy, Debug)]
struct Fish {
    kind: usize,
    state: State,
    at: [f64; 3],
    yaw: f64,
    /// What a swimmer turns by each step while its way is blocked; how far over a dead one is.
    turn: f64,
    phase: f64,
    /// Seconds since it last turned, and since it was last in view.
    turned: f64,
    unseen: f64,
}

pub struct Shoal {
    kinds: Vec<Kind>,
    fish: [Option<Fish>; COUNT],
    /// Which way the water carries what floats on it.
    drift: [f64; 2],
    seed: u32,
    owed: f64,
    epoch: f64,
}

fn heading(yaw: f64) -> [f64; 2] {
    let (s, c) = sin_cos(yaw);
    [s, c]
}

/// The fish's two meshes, a metre long: the body to its third column, and the tail from there to
/// its end a unit behind. Both sides of each, a little fuller along the middle.
fn shape(tail: bool) -> (Vec<f32>, Vec<f32>, Vec<u32>) {
    let columns: &[(f64, f64, f64)] = if tail { &[(0., 0.666, 1.), (1., 1., 0.)] }
        else { &[(0.5, 0., 0.), (0.5 - COLUMN, 0.333, 1.), (REAR, 0.666, 1.)] };
    let (mut points, mut uv, mut index) = (Vec::new(), Vec::new(), Vec::new());
    for side in [1., -1.] {
        let first = (points.len() / 3) as u32;
        for &(z, u, full) in columns {
            for (row, y) in [0.25, 0., -0.25].into_iter().enumerate() {
                let x = if row == 1 { side * full * 0.05 } else { 0. };
                points.extend([x as f32, y as f32, z as f32]);
                uv.extend([u as f32, row as f32 * 0.5]);
            }
        }
        for quad in (0..columns.len() as u32 - 1).flat_map(|c| [0, 1].map(|r| first + c * 3 + r)) {
            index.extend([quad, quad + 1, quad + 3, quad + 1, quad + 4, quad + 3]);
        }
    }
    (points, uv, index)
}

impl Shoal {
    /// Append after all world props, as the birds are, so no authored prop changes its place.
    pub fn admit(content: &mut BattleContent, placed: &mut Placements) -> Result<Option<Self>, String> {
        if content.fish.is_empty() || placed.parts.len() + content.fish.len() * COUNT * PARTS > 65536 {
            return Ok(None);
        }
        let kinds = content.fish.clone();
        let shapes = [false, true].map(shape);
        for (k, kind) in kinds.iter().enumerate() {
            for (part, (points, uv, index)) in shapes.iter().enumerate() {
                let vertices: Vec<_> = points.as_chunks::<3>().0.iter().zip(uv.as_chunks::<2>().0)
                    .flat_map(|(&[x, y, z], &[u, v])| [x, y, z, 0., 1., 0., u, v]).flat_map(f32::to_le_bytes).collect();
                let bytes: Vec<_> = index.iter().copied().flat_map(u32::to_le_bytes).collect();
                let record = json!({"vertexOffset":0,"vertexCount":points.len() / 3,"indexOffset":0,"indexCount":index.len()});
                let geometry = Geometry::model(&record, &vertices, &bytes)?;
                // Unlit, cut out by its picture, both sides drawn.
                let (unlit, picture) = (MaterialKind::Unlit, Some(kind.texture));
                content.models.push(Mesh {
                    name: format!("{MODEL}/{}", k * PARTS + part),
                    geometry,
                    material: if content.family == GameFamily::Swbf2 { material_swbf2_extended(record, unlit, 2, picture, None)? }
                        else { material(record, unlit, 2, picture, None) },
                });
            }
        }
        // The pose goes through the shared records in apply(), as the birds' does.
        let identity = three::Matrix4::default().elements;
        for k in 0..kinds.len() {
            for _ in 0..COUNT {
                for (part, (points, uv, index)) in shapes.iter().enumerate() {
                    let n = points.len() / 3;
                    placed.parts.push(Part {
                        instance: usize::MAX, attachment: None, model: MODEL.into(), source: k * PARTS + part,
                        geometry_key: format!("{MODEL}/{}", k * PARTS + part), colours: None, matrix: identity,
                        positions: points.clone(), normals: [0., 1., 0.].repeat(n), uv: uv.clone(), index: index.clone(),
                        joints: vec![0; 4 * n], weights: [1., 0., 0., 0.].repeat(n),
                        bones: identity.map(|v| v as f32).to_vec(), bind_inverse: identity, center: [0.; 3], radius: 1.,
                    });
                }
            }
        }
        let flow = &content.map["water"]["look"]["Velocity"];
        let flow = [0, 1].map(|i| flow[i].as_f64().filter(|v| v.is_finite()).unwrap_or(0.));
        let length = hypot(flow[0], flow[1]);
        let drift = if length > 0. { flow.map(|v| v / length) } else { [0.; 2] };
        Ok(Some(Self::new(kinds, drift)))
    }

    fn new(kinds: Vec<Kind>, drift: [f64; 2]) -> Self {
        Self { kinds, fish: [None; COUNT], drift, seed: 0x9e37_79b9, owed: 0., epoch: 0. }
    }

    /// A rematch can keep the same scenery. Start its water afresh.
    pub fn sync_epoch(&mut self, epoch: f64) {
        if self.epoch != epoch {
            *self = Self::new(std::mem::take(&mut self.kinds), self.drift);
            self.epoch = epoch;
        }
    }

    pub fn record_count(&self) -> usize {
        COUNT * PARTS * self.kinds.len()
    }

    /// From 0 to 1, from the fish's own sequence.
    fn random(&mut self) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        f64::from(self.seed) / f64::from(u32::MAX)
    }

    /// A place up to `radius` from the middle, any way round.
    fn near(&mut self, [x, z]: [f64; 2], radius: f64) -> [f64; 2] {
        let (dx, dz) = (0.5 - self.random(), 0.5 - self.random());
        let reach = self.random() * radius / max(hypot(dx, dz), 1e-9);
        [x + dx * reach, z + dz * reach]
    }

    fn put(&mut self, kind: usize, state: State, at: [f64; 3]) {
        let (yaw, phase) = (self.random() * TAU, self.random() * TAU);
        if let Some(free) = self.fish.iter_mut().find(|f| f.is_none()) {
            *free = Some(Fish { kind, state, at, yaw, turn: 0., phase, turned: 3., unseen: 0. });
        }
    }

    /// A blast kills none of the fish swimming there. It floats up dead ones, more for a wider blast.
    pub fn blast(&mut self, at: [f64; 3], radius: f64, water: &mut impl Water) {
        if self.fish.iter().all(Option::is_some) { return; }
        let level = water.level();
        let wet = |bed: f64| bed < level && bed <= at[1];
        if !(radius.is_finite() && radius > 0. && at[1] <= level + 0.3 && water.bed(at[0], at[2]).is_some_and(wet)) {
            return;
        }
        for _ in 0..=min(radius / 2., 8.) as usize {
            let kind = self.any_kind();
            let speed = 0.15 + 0.15 * self.random();
            let [x, z] = self.near([at[0], at[2]], min(radius / 2., 4.));
            if water.bed(x, z).is_some_and(wet) {
                self.put(kind, State::Rises(speed), [x, at[1], z]);
            }
        }
    }

    fn any_kind(&mut self) -> usize {
        ((self.random() * self.kinds.len() as f64) as usize).min(self.kinds.len() - 1)
    }

    /// Move the fish on by a frame. `ahead` is the level way the camera looks; `seen` whether a
    /// sphere is in its view.
    pub fn frame(&mut self, dt: f64, eye: [f64; 3], ahead: [f64; 2], water: &mut impl Water, seen: impl Fn(&[f64; 3], f64) -> bool) {
        self.owed = min(self.owed + max(dt, 0.), 8. * STEP);
        while self.owed >= STEP {
            self.owed -= STEP;
            for i in 0..COUNT {
                let Some(mut fish) = self.fish[i].take() else { continue };
                fish.unseen = if seen(&fish.at, self.kinds[fish.kind].size) { 0. } else { fish.unseen + STEP };
                if fish.unseen < UNSEEN && self.step(&mut fish, water) {
                    self.fish[i] = Some(fish);
                }
            }
            if self.fish.iter().filter(|f| f.is_none()).count() > SPARE {
                let [x, z] = self.near([eye[0] + 35. * ahead[0], eye[2] + 35. * ahead[1]], 10.);
                let kind = self.any_kind();
                if let Some(bed) = water.bed(x, z).filter(|bed| water.level() - *bed >= self.kinds[kind].size / 2.) {
                    self.put(kind, State::Swims, [x, (bed + water.level()) / 2., z]);
                }
            }
        }
    }

    /// One step of a fish; false once it is gone.
    fn step(&mut self, fish: &mut Fish, water: &mut impl Water) -> bool {
        let (level, size) = (water.level(), self.kinds[fish.kind].size);
        match fish.state {
            State::Swims => {
                fish.phase = (fish.phase + 12. * STEP) % TAU;
                let [x, z] = heading(fish.yaw);
                let bed = water.bed(fish.at[0] + x * size, fish.at[2] + z * size);
                let half = size / 2.;
                if let Some(bed) = bed.filter(|bed| *bed < level) {
                    if fish.at[1] - half < bed || fish.at[1] + half > level {
                        fish.at[1] = (bed + level) / 2.;
                    }
                }
                // Too shallow ahead and shelving, or the water's edge: turn until the way is clear.
                let blocked = bed.is_none_or(|bed| level - bed < size && water.bed(fish.at[0], fish.at[2]).is_none_or(|here| bed > here));
                if blocked {
                    if fish.turned > 2. {
                        let turn = self.random() * 0.375 * FRAC_PI_2 + FRAC_PI_2 / 8.;
                        fish.turn = if self.random() < 0.5 { turn } else { -turn };
                    }
                    fish.yaw = (fish.yaw + fish.turn) % TAU;
                    fish.turned = 0.;
                } else {
                    fish.turned += STEP;
                }
                let [x, z] = heading(fish.yaw);
                let (x, z) = (fish.at[0] + x * SPEED * STEP, fish.at[2] + z * SPEED * STEP);
                // A sharp bank or a falling surface can leave no room even after the turn.
                let Some(bed) = water.bed(x, z).filter(|bed| level - *bed >= half) else { return false };
                fish.at = [x, max(bed + half / 2., min(fish.at[1], level - half / 2.)), z];
                true
            }
            State::Rises(speed) => {
                fish.at[1] += speed * STEP;
                if fish.at[1] >= level {
                    fish.state = State::Floats((0.5 - self.random()) * 0.125);
                }
                true
            }
            State::Floats(spin) => {
                fish.phase = (fish.phase + 2. * STEP) % TAU;
                fish.turn += spin;
                let [x, z] = self.drift;
                fish.at = [fish.at[0] + x * STEP, level + sin(fish.phase) * 0.01 * size, fish.at[2] + z * STEP];
                // It goes where the water ends or the ground comes up.
                water.bed(fish.at[0], fish.at[2]).is_some_and(|bed| bed < level)
            }
        }
    }

    /// The body's and the tail's placement.
    fn pose(&self, fish: &Fish) -> [[f64; 16]; PARTS] {
        let size = self.kinds[fish.kind].size;
        let place = |[x, y, z]: [[f64; 3]; 3], at: [f64; 3]| {
            let mut m = [0.; 16];
            for k in 0..3 {
                (m[k], m[4 + k], m[8 + k], m[12 + k]) = (x[k] * size, y[k] * size, z[k] * size, at[k]);
            }
            m[15] = 1.;
            m
        };
        let ([fx, fz], beat) = (heading(fish.yaw), sin(fish.phase));
        // The body points the way it swims, and the rest of it swings about that.
        let (axes, swung, at) = if fish.state == State::Swims {
            let [sx, sz] = heading(fish.yaw + beat * FRAC_PI_2 / 4.);
            // Drawn where it is now, between two steps.
            let (on, off) = (SPEED * self.owed, beat * size * 0.07);
            let at = [fish.at[0] + fx * on + fz * off, fish.at[1], fish.at[2] + fz * on - fx * off];
            ([[sz, 0., -sx], [0., 1., 0.], [fx, 0., fz]], [sx, 0., sz], at)
        } else {
            // On its side, turning over about its own x axis, which now points up.
            let ((s, c), up) = (sin_cos(fish.turn), [-fz, 0., fx]);
            let forward = [fx * c - up[0] * s, 0., fz * c - up[2] * s];
            ([[0., 1., 0.], [up[0] * c + fx * s, 0., up[2] * c + fz * s], forward], forward, fish.at)
        };
        let joint: [f64; 3] = std::array::from_fn(|k| at[k] + axes[2][k] * REAR * size);
        let tail = std::array::from_fn(|k| (at[k] - swung[k] * 0.5 * size - joint[k]) / size);
        [place(axes, at), place([axes[0], axes[1], tail], joint)]
    }

    /// Publish the poses, for both eyes, mirrors and either renderer.
    pub fn apply(&self, records: &mut [[f64; draw::REC_STRIDE]]) {
        let rows = self.record_count();
        let Some(first) = records.len().checked_sub(rows) else { return };
        let mut hidden = [0.; 16];
        (hidden[13], hidden[15]) = (AWAY, 1.);
        for (i, pair) in records[first..].as_chunks_mut::<PARTS>().0.iter_mut().enumerate() {
            let poses = self.fish[i % COUNT].filter(|f| f.kind == i / COUNT).map_or([hidden; PARTS], |f| self.pose(&f));
            for (row, pose) in pair.iter_mut().zip(poses) {
                row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(&pose);
                row[draw::REC_FLAGS] = f64::from(row[draw::REC_FLAGS] as u32 | draw::NO_SHADOW);
                // The game draws its fish at four fifths of their picture's brightness.
                row[draw::REC_LOOK + 3] = 0.8;
            }
        }
    }
}

#[cfg(test)]
mod tests;
