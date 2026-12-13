//! Reconstructed fixture lighting. The scene's selector owns source order,
//! ranking and occlusion. Each part keeps the same four choices in both eyes.
use super::World;
use crate::{
    graphics::{
        actors::Actors,
        map::{Lighting, Mesh},
    },
    lamps::{placement_key, Lamps, Object, WORLD_KEY},
};
use bfe_content_native::loader::MaterialKind;
use bfe_render::instances as draw;
use std::ops::Range;

mod gpu;
pub(super) use gpu::{Bindings, Resident};
#[cfg(test)]
mod tests;

// An ordinary actor and the first-person append can each fill the record
// bank. Row zero always means no lamps. Static bases follow both appends.
const ACTORS: usize = 2 * draw::MAX_RECORDS;
const STATIC: usize = ACTORS + 1;
type Point = [f64; 3];
type Emitter = [f32; 8];

/// Same two aligned vec4s as LampSelection. Zero ends the compact list.
/// Gain is applied independently of the lamp light on actor materials.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    Default,
    PartialEq,
    Debug,
    bytemuck::Pod,
    bytemuck::Zeroable
)]
struct Selection {
    ids: [u32; 4],
    brightness: f32,
    world: u32,
    padding: [u32; 2],
}

impl Selection {
    fn new(values: [f32; 5], sources: usize, brightness: f32, world: bool) -> Self {
        let count = values[4];
        if !matches!(count, 1. | 2. | 3. | 4.) || !brightness.is_finite() {
            return Self::default();
        }
        let mut ids = [0; 4];
        let mut n = 0;
        for &id in &values[..count as usize] {
            if (0.0..u32::MAX as f32).contains(&id) && id.fract() == 0. && (id as usize) < sources {
                ids[n] = id as u32 + 1;
                n += 1;
            }
        }
        if n == 0 {
            return Self::default();
        }
        Self {
            ids,
            brightness,
            world: u32::from(world),
            padding: [0; 2],
        }
    }
}

/// Compact while posing, before a record can split into material groups or
/// be sorted for blending. No need to carry record offsets through sorting.
#[derive(Default)]
pub(in crate::graphics) struct Rows {
    sources: usize,
    selected: Vec<Selection>,
}

impl Rows {
    fn enable(&mut self, sources: usize) {
        self.sources = sources;
        if sources != 0 && self.selected.capacity() == 0 {
            self.selected.reserve_exact(ACTORS);
        }
    }

    pub(in crate::graphics) fn clear(&mut self) {
        self.selected.clear();
    }

    pub(in crate::graphics) fn append(
        &mut self,
        row: &[f64; draw::REC_STRIDE],
        lighting: Lighting,
        brightness: f32,
    ) -> [u8; 4] {
        if self.sources == 0
            || !matches!(lighting, Lighting::Lit | Lighting::LitWithoutShadow)
            || !matches!(row[draw::REC_KIND], 1. | 2. | 3. | 4.)
            || self.selected.len() >= ACTORS
            || row[draw::REC_EXTRA + 13] <= 0.
        {
            return [0; 4];
        }
        // Lamps::instances has already applied the object's visibility rays.
        let mut values = [0.; 5];
        values[4] = row[draw::REC_EXTRA + 13] as f32;
        for (i, id) in values[..4].iter_mut().enumerate() {
            *id = row[draw::REC_EXTRA + 16 + i] as f32;
        }
        let selection = Selection::new(values, self.sources, brightness, false);
        if selection.ids[0] == 0 {
            return [0; 4];
        }
        self.selected.push(selection);
        (self.selected.len() as u32).to_le_bytes()
    }
}

struct Bucket {
    source: usize,
    handle: Option<u32>,
}

struct Placement {
    slot: usize,
    position: Point,
}

#[derive(Default)]
pub(in crate::graphics) struct Frame {
    // World buckets are registered before the placed models. Their actual
    // programs are resolved later and can drop the lamp variant on mods.
    worlds: Vec<Bucket>,
    placed: Vec<Placement>,
    sources: Vec<Emitter>,
    selected: Vec<Selection>,
    dirty: Option<Range<usize>>,
    enabled: bool,
}

fn tag(mesh: &mut Mesh, slot: usize) {
    // The second normalized byte field is reserved for terrain weights.
    // Non-terrain meshes can carry an exact u32 via WGSL pack4x8unorm.
    let key = (slot as u32).to_le_bytes();
    for vertex in &mut mesh.vertices {
        vertex.weights1 = key;
    }
}

fn eligible(mesh: &Mesh) -> bool {
    !mesh.far
        && !mesh.sky
        && mesh.terrain.is_none()
        && mesh.lighting == Lighting::Lit
        && !mesh.vertices.is_empty()
        && !mesh.indices.is_empty()
        && !mesh.transforms.is_empty()
}

impl Frame {
    pub(super) fn active_sources(&self) -> usize {
        if self.enabled {
            self.sources.len()
        } else {
            0
        }
    }

    pub(super) fn first_slot(mesh: &Mesh) -> Option<usize> {
        if !eligible(mesh) {
            return None;
        }
        (u32::from_le_bytes(mesh.vertices[0].weights1) as usize).checked_sub(STATIC)
    }

    pub(super) fn move_placement(&mut self, slot: usize, position: Point) {
        match self.placed.binary_search_by_key(&slot, |p| p.slot) {
            Ok(i) => self.placed[i].position = position,
            // The admission-time broad phase can reject a moving prop before
            // it comes into range. Its original GPU slot remains reserved.
            Err(i) if slot < self.selected.len() => {
                self.placed.insert(i, Placement { slot, position })
            }
            Err(_) => {}
        }
    }

    pub(in crate::graphics) fn world_mesh(
        &mut self,
        mesh: &mut Mesh,
        source: usize,
        kind: MaterialKind,
        flags: u32,
    ) {
        if mesh.terrain.is_some() {
            return;
        }
        if eligible(mesh) && kind == MaterialKind::Dynamic && flags & 1 != 0 {
            tag(mesh, STATIC + self.worlds.len());
            self.worlds.push(Bucket {
                source,
                handle: None,
            });
        } else if mesh.lighting == Lighting::Lit {
            // Custom meshes may carry spurious terrain attributes.
            tag(mesh, 0);
        }
    }

    pub(in crate::graphics) fn placed(&mut self, meshes: &mut [Mesh]) {
        for mesh in meshes {
            if !eligible(mesh) {
                continue;
            }
            // Each placement is a rigid record on GL. The vertex base plus
            // the real instance index also works when culling trims a prefix.
            let start = self.worlds.len() + self.placed.len();
            tag(mesh, STATIC + start);
            for (i, transform) in mesh.transforms.iter().enumerate() {
                self.placed.push(Placement {
                    slot: start + i,
                    position: std::array::from_fn(|k| f64::from(transform[12 + k])),
                });
            }
        }
    }

    fn bind(&mut self, source: usize, handle: u32) {
        if let Ok(i) = self.worlds.binary_search_by_key(&source, |b| b.source) {
            self.worlds[i].handle = Some(handle);
        }
    }

    fn load(&mut self, emitters: impl ExactSizeIterator<Item = Emitter>) {
        let n = self.worlds.len() + self.placed.len();
        if emitters.len() == 0 || !gpu::fits(&wgpu::Limits::default(), emitters.len(), n) {
            return;
        }
        // Keep unusable sources in place so later GL indices cannot shift.
        self.sources.extend(emitters.map(|v| {
            if v.iter().all(|c| c.is_finite()) && v[3] > 0. {
                v
            } else {
                [0.; 8]
            }
        }));
        self.selected.resize(n, Selection::default());
        self.prune_placements();
    }

    // Cold broad phase for the map's fixed transforms. A cache entry for
    // every distant prop would keep a large hash table alive indefinitely.
    // Reject only by distance. A wall can be removed later in the battle.
    fn prune_placements(&mut self) {
        if self.placed.is_empty() {
            return;
        }
        let mut sorted: Vec<_> = self.sources.iter().filter(|s| s[3] > 0.).collect();
        sorted.sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        let radius = sorted.iter().map(|s| f64::from(s[3])).fold(0., f64::max);
        self.placed.retain(|prop| {
            let p = prop.position;
            if !p.iter().all(|x| x.is_finite()) {
                return false;
            }
            // The selector has the original f64 sources. Allow for rounding
            // of both position and radius in the uploaded f32 table.
            let scale = p.map(f64::abs).into_iter().fold(radius, f64::max);
            let slack = 4. * f64::from(f32::EPSILON) * scale;
            let lo = sorted.partition_point(|s| f64::from(s[0]) < p[0] - radius - slack);
            sorted[lo..]
                .iter()
                .take_while(|s| f64::from(s[0]) <= p[0] + radius + slack)
                .any(|s| {
                    let distance2 = (0..3)
                        .map(|k| (p[k] - f64::from(s[k])).powi(2))
                        .sum::<f64>();
                    distance2 <= (f64::from(s[3]) + slack).powi(2)
                })
        });
    }

    fn begin(
        &mut self,
        lamps: &mut Lamps,
        world_ids: &[u32],
        actors: &mut Rows,
        visible: &mut impl FnMut(Point, Point) -> bool,
    ) {
        lamps.begin();
        if lamps.enabled && self.sources.is_empty() {
            self.load(lamps.emitters());
        }
        self.enabled = lamps.enabled && !self.sources.is_empty();
        actors.enable(if self.enabled { self.sources.len() } else { 0 });
        if !self.enabled {
            return;
        }

        self.select_static(world_ids, |key, position| {
            lamps.select(key, position, visible)
        });
    }

    fn select_static(
        &mut self,
        world_ids: &[u32],
        mut select: impl FnMut(Object, Point) -> [f32; 5],
    ) {
        // GL supplies one identity-origin selection to every eligible bucket.
        let world = if world_ids.is_empty() || self.worlds.is_empty() {
            Selection::default()
        } else {
            let values = select(WORLD_KEY, [0.; 3]);
            Selection::new(values, self.sources.len(), 1., true)
        };
        // Handles normally follow admission order. Keep the fallback for
        // reused handles, but avoid scanning every program for each bucket.
        let sorted = world.ids[0] != 0 && world_ids.is_sorted();
        for (i, bucket) in self.worlds.iter().enumerate() {
            let active = world.ids[0] != 0
                && bucket.handle.is_some_and(|id| {
                    if sorted {
                        world_ids.binary_search(&id).is_ok()
                    } else {
                        world_ids.contains(&id)
                    }
                });
            let value = if active { world } else { Selection::default() };
            store(&mut self.selected, &mut self.dirty, i, value);
        }

        for prop in &self.placed {
            let values = select(placement_key(prop.slot as u32), prop.position);
            let value = Selection::new(values, self.sources.len(), 1., false);
            store(&mut self.selected, &mut self.dirty, prop.slot, value);
        }
    }
}

fn store(rows: &mut [Selection], dirty: &mut Option<Range<usize>>, slot: usize, value: Selection) {
    if rows[slot] == value {
        return;
    }
    rows[slot] = value;
    let changed = dirty.get_or_insert(slot..slot + 1);
    changed.start = changed.start.min(slot);
    changed.end = changed.end.max(slot + 1);
}

impl World {
    pub(crate) fn bind_lamp_world(&mut self, source: usize, handle: u32) {
        self.lamps.bind(source, handle);
    }

    pub(crate) fn begin_lamps(
        &mut self,
        lamps: &mut Lamps,
        world_ids: &[u32],
        actors: &mut Actors,
        visible: &mut impl FnMut(Point, Point) -> bool,
    ) -> bool {
        self.lamps
            .begin(lamps, world_ids, &mut actors.lamps, visible);
        self.lamps.enabled
    }

    #[cfg(test)]
    pub(in crate::graphics) fn test_lamps(
        &mut self,
        actors: &mut Actors,
        sources: &[Emitter],
        world: [f32; 5],
        placed: &[[f32; 5]],
    ) {
        let frame = &mut self.lamps;
        if frame.sources.is_empty() {
            frame.load(sources.iter().copied());
        }
        frame.enabled = !sources.is_empty();
        actors.lamps.enable(sources.len());
        if !frame.enabled {
            return;
        }
        assert_eq!(
            frame.sources, sources,
            "the source table is fixed for a map"
        );
        for (i, row) in frame.selected.iter_mut().enumerate() {
            let is_world = i < frame.worlds.len();
            let values = if is_world {
                world
            } else {
                placed
                    .get(i - frame.worlds.len())
                    .copied()
                    .unwrap_or_default()
            };
            *row = Selection::new(values, sources.len(), 1., is_world);
        }
        frame.dirty = (!frame.selected.is_empty()).then_some(0..frame.selected.len());
    }
}
