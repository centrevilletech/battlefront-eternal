//! What the hull phase asks of the battle, answered in the module itself
//! where it can be (rust/sim/src/vehicles/module.rs): the collision world's
//! queries from the module's own copy of it (rust/sim/src/collision, which
//! JavaScript's CollisionWorld fills and queries through src/ray-kernel.js),
//! and the map's water and death regions from the map's own data, built as
//! the content crate builds them. Each answer is the one the JavaScript the
//! hulls called gives, to the last bit, because it
//! runs the same code: the kernel functions collision.js's ray paths call,
//! in the order they call them, over the same inputs.

use crate::gen::{Body, F2BodyHeader, F2BodyToggle, F2BodyPlaced};
use crate::store::Ref;
use super::{BodyId, Ground, Hit};
use crate::collision::spheres::{self, box_apply_matrix4, Bounds, GatherCache, Gathered, Probes, Pushed};
use crate::collision::{self, broad, State, MAX_BODIES, MISS, TERRAIN};
use bfe_content::regions::BuiltRegion;
use bfe_content::value::Value;
use std::collections::HashSet;
use three::{Matrix4, Quaternion, Vector3};
use v8math::{abs, floor, hypot, max, min};

/// A hull's body in the kernel: its slot there, its bounds in its own frame
/// (`body.localBounds`), and the kernel's gather caches of its wall probes
/// and of its springs (-1 for a probe without one).
#[derive(Clone, Debug)]
pub struct Collider {
    pub kernel: u32,
    pub local_bounds: Bounds,
    pub walls: Vec<i64>,
    pub springs: Vec<i64>,
}

/// CollisionWorld.ground's one exact column it remembers (lastGround), kept
/// for the hulls' own queries as the soldiers' movement keeps one for
/// theirs (rust/sim/src/movement/scene.rs): the terrain never changes, so
/// a remembered column's answer is the one a new query would give.
struct GroundCache {
    x: f64,
    z: f64,
    top: f64,
    hit: Option<(f64, [f64; 3])>,
}

impl Default for GroundCache {
    fn default() -> GroundCache {
        GroundCache { x: f64::NAN, z: f64::NAN, top: f64::NAN, hit: None }
    }
}

/// The hulls' view of the module's collision world.
pub struct Collision {
    /// The kernel's world (rayWorld) and the vehicle-only
    /// barriers' fixed set (rays.fixedSet of blockerSet), if any.
    pub world: usize,
    pub blockers: Option<usize>,
    /// Prediction owns its enabled-byte reservation. Authoritative queries
    /// receive the movement owner's bytes with each operation.
    flags: Vec<u8>,
    /// Each kernel slot's place in the world's order (-1: not in it), for
    /// the order's version `places_for`.
    place_of: Vec<i32>,
    places_for: Option<u64>,
    /// The bodies' numbers both ways: the store's (BodyId, the bridge's
    /// body slots) and the kernel's.
    kernel_of: Vec<i32>,
    ref_of: Vec<i32>,
    /// Qualified identity is shared by the unit and vehicle collision owners.
    bodies: Vec<Option<(Ref<Body>, u32)>>,
    /// The hulls' bodies, by BodyId.
    colliders: Vec<Option<Collider>>,
    ground: GroundCache,
    /// Kernel slots whose flag or place the hulls changed since JavaScript
    /// last took them (marks by slot).
    toggled: Vec<u32>,
    placed: Vec<u32>,
    marks: Vec<u8>,
    gathered: Gathered,
    prepared: Option<u64>,
    gathered_prepared: bool,
    near: Vec<u32>,
    // Each query context owns its cast order and eligibility scratch.
    candidates: Vec<u32>,
    enabled: Vec<u8>,
    points: Vec<[f64; 3]>,
}

const TOGGLED: u8 = 1;
const PLACED: u8 = 2;

// CollisionWorld's page cache keys must stay inside the admitted bank.
fn retained_cache(caches: &mut [GatherCache], id: i64) -> Option<&mut GatherCache> {
    caches.get_mut(usize::try_from(id).ok()?)
}

// rayPushWalls borrows each probe's own cache. Sort only the stack-held keys
// so split_at_mut can prove their disjointness while preserving probe order.
fn wall_caches<'a>(mut bank: &'a mut [GatherCache], walls: &[i64]) -> Option<[Option<&'a mut GatherCache>; 256]> {
    let mut keys = [(0usize, 0usize); 256];
    if walls.len() > keys.len() { return None; }
    let mut count = 0;
    for (i, &id) in walls.iter().enumerate() {
        if id < 0 { continue; }
        keys[count] = (usize::try_from(id).ok()?, i);
        count += 1;
    }
    keys[..count].sort_unstable_by_key(|&(id, _)| id);
    let mut caches = [const { None }; 256];
    let mut start = 0;
    for &(id, probe) in &keys[..count] {
        let offset = id.checked_sub(start)?;
        let (_, tail) = bank.split_at_mut_checked(offset)?;
        let (cache, tail) = tail.split_first_mut()?;
        caches[probe] = Some(cache);
        bank = tail;
        start = id.checked_add(1)?;
    }
    Some(caches)
}

impl Collision {
    /// predictionCollision shares immutable collider/cache handles, but owns
    /// enabled flags and query scratch. A private hull never publishes changes.
    /// Construction is cold; ordinary frames only refresh flags in this view.
    pub fn prediction_view(&self) -> Self {
        let mut view = Self::new(self.world, self.blockers);
        view.kernel_of.clone_from(&self.kernel_of);
        view.ref_of.clone_from(&self.ref_of);
        view.bodies.clone_from(&self.bodies);
        view.colliders.clone_from(&self.colliders);
        view
    }

    /// Import the client's body order once, before any pending ticks replay.
    /// Query-local toggles remain private even when a replay exits early.
    pub fn prediction_flags(&mut self, flags: &[f64]) -> bool {
        if flags.len() > self.flags.len() { return false; }
        for (out, &flag) in self.flags.iter_mut().zip(flags) {
            if flag != 0.0 && flag != 1.0 { return false; }
            *out = flag as u8;
        }
        true
    }

    /// New replicas may add opaque bodies after a pilot's session was born.
    /// Refresh names without copying authoritative transforms or body flags.
    pub fn prediction_names(&mut self, source: &Self) {
        if self.world == source.world {
            self.kernel_of.clone_from(&source.kernel_of);
            self.ref_of.clone_from(&source.ref_of);
            self.bodies.clone_from(&source.bodies);
        }
    }
    pub fn new(world: usize, blockers: Option<usize>) -> Collision {
        Collision {
            world,
            blockers,
            flags: vec![0; MAX_BODIES],
            place_of: Vec::new(),
            places_for: None,
            kernel_of: Vec::new(),
            ref_of: Vec::new(),
            bodies: Vec::new(),
            colliders: Vec::new(),
            ground: GroundCache::default(),
            toggled: Vec::new(),
            placed: Vec::new(),
            marks: Vec::new(),
            gathered: Gathered::new(),
            prepared: None,
            gathered_prepared: false,
            near: Vec::new(),
            candidates: vec![0; MAX_BODIES],
            enabled: vec![0; MAX_BODIES],
            points: Vec::new(),
        }
    }

    /// Body `body` (the store's number) is kernel slot `kernel`.
    pub fn name_body(&mut self, body: u32, kernel: u32) {
        let (b, k) = (body as usize, kernel as usize);
        if self.kernel_of.len() <= b {
            self.kernel_of.resize(b + 1, -1);
        }
        if self.ref_of.len() <= k {
            self.ref_of.resize(k + 1, -1);
        }
        // Rebinding either namespace retires the old edge. A late body must
        // never inherit an earlier body's generation through a reused slot.
        let old_kernel = self.kernel_of[b];
        if old_kernel >= 0 && old_kernel != kernel as i32 {
            self.ref_of[old_kernel as usize] = -1;
        }
        let old_body = self.ref_of[k];
        if old_body >= 0 && old_body != body as i32 {
            self.kernel_of[old_body as usize] = -1;
        }
        self.kernel_of[b] = kernel as i32;
        self.ref_of[k] = body as i32;
    }

    /// CollisionWorld.rayBodies binds both identities at construction, even
    /// for variants admitted after vehicle topology was prepared.
    /// The kernel slot a store body was bound to (`bind_body`), for an
    /// observer that keeps the client's enabled flags beside the world.
    pub(crate) fn kernel_of(&self, body: Ref<Body>) -> Option<u32> {
        self.bodies.get(body.slot as usize).copied().flatten().filter(|(bound, _)| bound.gen == body.gen).map(|(_, kernel)| kernel)
    }
    pub fn bind_body(&mut self, body: Ref<Body>, kernel: u32) -> bool {
        if body.slot as usize >= MAX_BODIES || kernel as usize >= MAX_BODIES { return false; }
        if self.bodies.get(body.slot as usize).copied().flatten().is_some_and(|(old,_)|
            old.gen != body.gen && body.gen.wrapping_sub(old.gen) >= 1 << 31) { return false; }
        self.name_body(body.slot, kernel);
        let slot = body.slot as usize;
        if self.bodies.len() <= slot { self.bodies.resize(slot + 1, None); }
        self.bodies[slot] = Some((body, kernel));
        true
    }

    /// Seat casts must reject stale identities, including a store slot reused
    /// before its replacement has been named. Missing bodies are not terrain.
    pub fn body_reference(&self, slot: u32) -> Option<Ref<Body>> {
        let (body, bound_kernel) = self.bodies.get(slot as usize).copied().flatten()?;
        let kernel = *self.kernel_of.get(slot as usize)?;
        (kernel >= 0 && kernel as u32 == bound_kernel && self.ref_of.get(kernel as usize) == Some(&(slot as i32))).then_some(body)
    }

    /// Kernel hits and public body slots use the same qualified bijection.
    pub fn kernel_reference(&self, kernel: usize) -> Option<Ref<Body>> {
        let slot = *self.ref_of.get(kernel)?;
        if slot < 0 || self.kernel_of.get(slot as usize).copied()!=Some(kernel as i32) { return None; }
        self.body_reference(slot as u32)
    }

    /// A hull's body: its kernel slot (named with it), bounds and caches.
    pub fn add_collider(&mut self, body: BodyId, collider: Collider) {
        self.name_body(body, collider.kernel);
        let b = body as usize;
        if self.colliders.len() <= b {
            self.colliders.resize(b + 1, None);
        }
        self.colliders[b] = Some(collider);
    }

    /// CollisionWorld construction sizes native wall-query storage from the
    /// loaded level. A new part of the map must not allocate on first contact.
    /// The client's prediction prepares through the module's cache bank,
    /// reached only for a collider that retains caches.
    pub fn prepare(&mut self, s: &State) {
        // Native prediction owns its query scratch and gathers directly.
        self.prepare_with(s, Some(&mut []));
    }
    // The gather caches are the collision owner's bank, lent by the caller:
    // a native host has no process-global world to take them from.
    pub fn prepare_with(&mut self, s: &State, mut caches: Option<&mut [GatherCache]>) {
        let w = &s.worlds[self.world];
        let has_colliders = self.colliders.iter().any(Option::is_some);
        if self.prepared != Some(w.version) {
            let n = s.bodies.len();
            self.placed.reserve(n.saturating_sub(self.placed.len()));
            self.toggled.reserve(n.saturating_sub(self.toggled.len()));
            self.place_of.reserve(n.saturating_sub(self.place_of.len()));
            self.marks.reserve(n.saturating_sub(self.marks.len()));
            self.prepared = Some(w.version);
            self.gathered_prepared = false;
        }
        if has_colliders && !self.gathered_prepared {
            self.gathered.prepare(s, self.world, self.blockers);
            let terrain_near = w.grid.map_or(0, |g| s.grids[g].stamp.len().min(4096));
            self.near.reserve(terrain_near.saturating_sub(self.near.len()));
            self.gathered_prepared = true;
        }
        if !has_colliders { return; }
        let statics = w.statics.map_or(0, |set| s.sets[set].polygons.len());
        let blockers = self.blockers.map_or(0, |set| s.sets[set].polygons.len());
        for c in self.colliders.iter().flatten() {
            self.points.reserve(c.walls.len().saturating_sub(self.points.len()));
            for &id in c.walls.iter().chain(&c.springs) {
                if id >= 0 {
                    let bank: &mut [GatherCache] = match caches.as_deref_mut() { Some(bank) => bank, None => spheres::caches() };
                    if let Some(cache) = retained_cache(bank, id) {
                        cache.reserve(statics,blockers,w.order.len() + w.prepared.len());
                    }
                }
            }
        }
    }

    pub fn collider(&self, body: BodyId) -> Option<&Collider> {
        self.colliders.get(body as usize).and_then(Option::as_ref)
    }

    /// Body `body`'s kernel slot, if JavaScript named it (the units'
    /// phase: the body a soldier falls through).
    pub fn kernel_slot(&self, body: BodyId) -> Option<usize> {
        self.kernel(body)
    }

    fn kernel(&self, body: BodyId) -> Option<usize> {
        match self.kernel_of.get(body as usize) {
            Some(&k) if k >= 0 => Some(k as usize),
            _ => None,
        }
    }

    /// The place of kernel slot `k` in the world's order now, if it is in it.
    fn place(&mut self, s: &State, k: usize) -> Option<usize> {
        let w = &s.worlds[self.world];
        if self.places_for != Some(w.version) {
            self.place_of.clear();
            self.place_of.resize(s.bodies.len(), -1);
            for (place, &slot) in w.order.iter().enumerate() {
                self.place_of[slot as usize] = place as i32;
            }
            self.places_for = Some(w.version);
        }
        match self.place_of.get(k) {
            Some(&p) if p >= 0 => Some(p as usize),
            _ => None,
        }
    }

    fn mark(&mut self, k: usize, what: u8) {
        if self.marks.len() <= k {
            self.marks.resize(k + 1, 0);
        }
        if self.marks[k] & what == 0 {
            self.marks[k] |= what;
            if what == TOGGLED { self.toggled.push(k as u32) } else { self.placed.push(k as u32) }
        }
    }

    /// The flags and places the hulls changed since the last call, into
    /// `out`: how many bodies were toggled and how many placed, then each
    /// toggled body's kernel slot and flag, then each placed body's slot,
    /// bounds (6), matrix (16) and inverse (16). The marks are cleared.
    pub fn take_changes_in(&mut self, s: &mut State, flags: &[u8], out: &mut Vec<f64>) {
        out.clear();
        let (toggled, placed) = (self.toggled.len(), self.placed.len());
        let mut heap = Vec::new();
        out.resize(F2BodyHeader::WORDS,0.0);
        F2BodyHeader { toggled: toggled as u32, placed: placed as u32 }.put(out,&mut heap);
        for i in 0..toggled {
            let k = self.toggled[i] as usize;
            let enabled = self.place(s,k).is_some_and(|p| flags[p] != 0);
            let at = out.len(); out.resize(at + F2BodyToggle::WORDS,0.0);
            F2BodyToggle { kernel: k as u32, enabled }.put(&mut out[at..],&mut heap);
        }
        for &k in &self.placed {
            let b = &s.bodies[k as usize];
            let at = out.len(); out.resize(at + F2BodyPlaced::WORDS,0.0);
            F2BodyPlaced { kernel: k, min: [b.bounds[0],b.bounds[1],b.bounds[2]], max: [b.bounds[3],b.bounds[4],b.bounds[5]],
                matrix: b.matrix, inverse: b.inverse }.put(&mut out[at..],&mut heap);
        }
        for &k in self.toggled.iter().chain(&self.placed) {
            self.marks[k as usize] = 0;
        }
        self.toggled.clear();
        self.placed.clear();
    }

    /// CollisionWorld.overlapsSphere for the Classic exit search. Use the
    /// same enabled order as casts; a candidate must see earlier crew exits.
    pub fn overlaps_sphere_in(&mut self, s: &mut State, flags: &[u8], center: &Vector3, radius: f64, ignore: Option<BodyId>) -> bool {
        let ignore = ignore.map(|b| self.kernel(b).expect("a named seat body"));
        spheres::overlaps_sphere_masked(s, self.world, [center.x, center.y, center.z], radius, ignore, flags, bfe_content::collision::mask::SOLDIER)
    }

    /// CollisionWorld.cast(origin, direction, far, out, ignoreBody) as its
    /// ray path runs it (rayCast): the candidates through the broad phase,
    /// each one's enabled flag, then the cast.
    pub fn cast_in(&mut self, s: &mut State, flags: &[u8], origin: &Vector3, direction: &Vector3, far: f64, ignore: Option<BodyId>) -> Option<Option<Hit>> {
        self.cast_masked_in(s, flags, origin, direction, far, ignore, bfe_content::collision::mask::VEHICLE)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cast_masked_in(&mut self, s: &mut State, flags: &[u8], origin: &Vector3, direction: &Vector3, far: f64, ignore: Option<BodyId>, category: u8) -> Option<Option<Hit>> {
        let ignore = match ignore {
            Some(b) => self.kernel(b)? as i64,
            None => -1,
        };
        let ray = collision::Ray { ox: origin.x, oy: origin.y, oz: origin.z, dx: direction.x, dy: direction.y, dz: direction.z };
        let count = broad::world_candidates_near_into(s, self.world, &ray, far, ignore, false, false, &mut self.candidates);
        // The candidates' flags, as rayCandidates writes them.
        for (c, flag) in self.enabled.iter_mut().enumerate().take(count) {
            *flag = flags[self.candidates[c] as usize];
        }
        let (code, hit) = collision::world_cast_ray_masked(s, self.world, &ray, far, hypot(direction.x, direction.z), &self.candidates[..count], &self.enabled[..count], category);
        if code == MISS {
            return Some(None);
        }
        let body = if code >= 0 {
            match self.ref_of.get(code as usize) {
                Some(&r) if r >= 0 => Some(r as BodyId),
                // A world-animated prop is world geometry, not a vehicle hull.
                _ if s.bodies.get(code as usize).is_some_and(|b| b.prop) => None,
                // A body JavaScript has not named: the import names it.
                _ => return None,
            }
        } else {
            None
        };
        Some(Some(Hit {
            distance: hit.distance,
            point: Vector3::new(hit.px, hit.py, hit.pz),
            normal: Vector3::new(hit.nx, hit.ny, hit.nz),
            terrain: code == TERRAIN,
            body,
        }))
    }

    /// VehiclesWorld.pushWalls over the kernel (rayPushWalls):
    /// the hull's probes through its own caches, the barriers, the bodies'
    /// flags now. None: the hull's body is not one this knows.
    #[allow(clippy::too_many_arguments)]
    pub fn push_walls_in(&mut self, s: &mut State, flags: &[u8], bank: Option<&mut [GatherCache]>, body: BodyId, probes: &[Vector3], radius: f64, q: &Quaternion, own: Option<&Quaternion>, previous: &Vector3, position: &mut Vector3, velocity: &mut Vector3, terrain: bool, collision: Option<([f64; 3], [f64; 3])>) -> Option<(bool, f64)> {
        let walls = &self.colliders.get(body as usize)?.as_ref()?.walls;
        if walls.len() < probes.len() {
            return None;
        }
        let walls = walls.get(..probes.len())?;
        if walls.len() > 256 { return None; }
        // Uncached probes need only this query's scratch. Retained keys must
        // be both bounded and distinct before lending several mutable caches.
        let mut caches = match bank {
            Some(bank) if walls.iter().any(|&id| id >= 0) => wall_caches(bank, walls)?,
            _ => [const { None }; 256],
        };
        self.points.clear();
        self.points.extend(probes.iter().map(|p| [p.x, p.y, p.z]));
        let p = Probes { points: &self.points, radius, q: [q.x, q.y, q.z, q.w], own: own.map(|o| [o.x, o.y, o.z, o.w]), previous: [previous.x, previous.y, previous.z], terrain, collision };
        let mut h = Pushed { position: [position.x, position.y, position.z], velocity: [velocity.x, velocity.y, velocity.z], undo_turn: false, damage: 0.0 };
        let n = s.worlds.get(self.world)?.order.len();
        let flags = flags.get(..n)?;
        spheres::push_walls_masked(s, self.world, &p, &mut caches[..probes.len()], self.blockers, flags, bfe_content::collision::mask::VEHICLE, &mut h, &mut self.gathered, &mut self.near);
        position.set(h.position[0], h.position[1], h.position[2]);
        velocity.set(h.velocity[0], h.velocity[1], h.velocity[2]);
        Some((h.undo_turn, h.damage))
    }

    /// CollisionWorld.ground(x, z, top) (rayGroundHit through the column
    /// it remembers).
    pub fn ground(&mut self, s: &mut State, x: f64, z: f64, top: f64) -> Option<Ground> {
        s.worlds[self.world].grid?;
        let cached = &mut self.ground;
        if !(cached.x == x && cached.z == z && cached.top == top) {
            cached.x = x;
            cached.z = z;
            cached.top = top;
            cached.hit = spheres::ground(s, self.world, x, z, top);
        }
        cached.hit.map(|(height, n)| Ground { height, normal: Vector3::new(n[0], n[1], n[2]) })
    }

    /// The polygons near a hover's spring `index` (CollisionWorld.gather
    /// through the spring's cache, with the barriers: rayGather), into
    /// `out`. None: the hull's body is not one this knows.
    pub fn spring_polygons_in(&mut self, s: &mut State, flags: &[u8], bank: Option<&mut [GatherCache]>, body: BodyId, index: usize, center: &Vector3, radius: f64) -> Option<&[spheres::Polygon]> {
        let id = *self.collider(body)?.springs.get(index).unwrap_or(&-1);
        let cache = match bank { Some(bank) if id >= 0 => Some(retained_cache(bank, id)?), _ => None };
        let n = s.worlds.get(self.world)?.order.len();
        let flags = flags.get(..n)?;
        spheres::gather_masked(s, self.world, [center.x, center.y, center.z], radius, self.blockers, cache, None, flags, bfe_content::collision::mask::VEHICLE, &mut self.gathered);
        // CollisionWorld.gather already retains every triangle. A second
        // owned copy grows on first contact with each new part of the map.
        Some(self.gathered.list())
    }

    /// CollisionWorld.moveBody(body, matrix): its matrix, inverse and bounds,
    /// placed in the kernel (rays.place, body_set). None: not a hull's body
    /// this knows.
    pub fn move_body(&mut self, s: &mut State, body: BodyId, matrix: &Matrix4) -> Option<()> {
        let c = self.collider(body)?;
        let (k, local) = (c.kernel as usize, c.local_bounds);
        let mut inverse = *matrix;
        inverse.invert();
        let bounds = box_apply_matrix4(&local, &matrix.elements);
        let fixed = {
            let b = &mut s.bodies[k];
            b.bounds = bounds;
            if b.moving {
                b.matrix = matrix.elements;
                b.inverse = inverse.elements;
                false
            } else {
                true
            }
        };
        if fixed {
            s.fixed_version += 1;
        }
        self.mark(k, PLACED);
        Some(())
    }

    /// `body.enabled = enabled` for a body in the world's order. None: a
    /// body this cannot place.
    pub fn enable_body_in(&mut self, s: &State, flags: &mut [u8], body: BodyId, enabled: bool) -> Option<()> {
        let k = self.kernel(body)?;
        let p = self.place(s, k)?;
        flags[p] = enabled as u8;
        self.mark(k, TOGGLED);
        Some(())
    }

    /// `body.enabled` for a body in the world's order.
    pub fn body_enabled_in(&mut self, s: &State, flags: &[u8], body: BodyId) -> Option<bool> {
        let k = self.kernel(body)?;
        let p = self.place(s, k)?;
        Some(flags[p] != 0)
    }
}

impl Collision {
    // facade shims: prediction retains private flags until its callers convert.
    pub fn take_changes(&mut self, s: &mut State, out: &mut Vec<f64>) {
        let flags = std::mem::take(&mut self.flags);
        let result = self.take_changes_in(s, &flags, out);
        self.flags = flags;
        result
    }
    pub fn overlaps_sphere(&mut self, s: &mut State, center: &Vector3, radius: f64, ignore: Option<BodyId>) -> bool {
        let flags = std::mem::take(&mut self.flags);
        let result = self.overlaps_sphere_in(s, &flags, center, radius, ignore);
        self.flags = flags;
        result
    }
    pub fn cast(&mut self, s: &mut State, origin: &Vector3, direction: &Vector3, far: f64, ignore: Option<BodyId>) -> Option<Option<Hit>> {
        let flags = std::mem::take(&mut self.flags);
        let result = self.cast_in(s, &flags, origin, direction, far, ignore);
        self.flags = flags;
        result
    }
    #[allow(clippy::too_many_arguments)]
    pub fn push_walls(&mut self, s: &mut State, body: BodyId, probes: &[Vector3], radius: f64, q: &Quaternion, own: Option<&Quaternion>, previous: &Vector3, position: &mut Vector3, velocity: &mut Vector3, terrain: bool, collision: Option<([f64; 3], [f64; 3])>) -> Option<(bool, f64)> {
        let flags = std::mem::take(&mut self.flags);
        let bank = None;
        let result = self.push_walls_in(s, &flags, bank, body, probes, radius, q, own, previous, position, velocity, terrain, collision);
        self.flags = flags;
        result
    }
    pub fn spring_polygons(&mut self, s: &mut State, body: BodyId, index: usize, center: &Vector3, radius: f64) -> Option<&[spheres::Polygon]> {
        let flags = std::mem::take(&mut self.flags);
        let bank = None;
        let found = self.spring_polygons_in(s, &flags, bank, body, index, center, radius).is_some();
        self.flags = flags;
        found.then(|| self.gathered.list())
    }
    pub fn enable_body(&mut self, s: &State, body: BodyId, enabled: bool) -> Option<()> {
        let mut flags = std::mem::take(&mut self.flags);
        let result = self.enable_body_in(s, &mut flags, body, enabled);
        self.flags = flags;
        result
    }
    pub fn body_enabled(&mut self, s: &State, body: BodyId) -> Option<bool> {
        let flags = std::mem::take(&mut self.flags);
        let result = self.body_enabled_in(s, &flags, body);
        self.flags = flags;
        result
    }
}

/// The map's water as a world's hulls meet it.
#[derive(Clone)]
pub struct Water {
    cell: f64,
    offset: [f64; 2],
    grid: f64,
    /// Its cells' numbers (`j * grid + i`), as the Set holds them.
    cells: HashSet<u64>,
}

/// A number as a Set compares it (SameValueZero): -0 is 0.
fn set_key(x: f64) -> u64 {
    if x == 0.0 {
        0
    } else if x.is_nan() {
        f64::NAN.to_bits()
    } else {
        x.to_bits()
    }
}

impl Water {
    /// WaterState.over(x, z): whether (x, z) is over a water cell (off the
    /// grid, the nearest edge cell).
    pub fn over(&self, x: f64, z: f64) -> bool {
        let n = self.grid;
        let i = min(max(floor((x + self.offset[0]) / self.cell), 0.0), n - 1.0);
        let j = min(max(floor((z + self.offset[1]) / self.cell), 0.0), n - 1.0);
        self.cells.contains(&set_key(j * n + i))
    }
}

/// What the hulls ask of the map: its water and its death regions.
#[derive(Clone)]
pub struct MapRules {
    pub water: Option<Water>,
    /// The water's level this phase (`water.level`: it bobs).
    pub level: f64,
    pub kill_y: f64,
    pub regions: Vec<BuiltRegion>,
    /// Battlefront II (2005): the world's damage regions, in its order.
    pub damage: Vec<bfe_content::regions::DamageRegion>,
    /// Union world-space axis-aligned bounds of all active damage regions, for fast rejection.
    pub damage_bounds: Option<([f64; 3], [f64; 3])>,
    /// True if any positive-rate damage region had overflowing world-space bounds and must bypass AABB rejection.
    pub damage_unbounded: bool,
    /// Battlefront II (2005): the world's named regions a mission script may make deadly.
    pub named: Vec<(String, BuiltRegion)>,
    /// Active AddDeathRegion calls (at most [`SCRIPTED_DEATH`]), matching setup's 32-slot count.
    pub scripted_names: Vec<String>,
    /// Deduplicated indices into [`Self::named`] for every region matching [`Self::scripted_names`].
    pub scripted: Vec<usize>,
}

/// The most regions a 2005 mission script can have deadly at once.
pub const SCRIPTED_DEATH: usize = 32;

/// Why a mission script's death-region toggle was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptRegionError {
    UnknownName,
    LimitReached,
}

fn number(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

impl MapRules {
    /// From the map's data as JSON: `water` (cell, offset, grid and the
    /// WaterState's cell numbers, or null) and the death regions as game.js
    /// picks them (`deathRegions`, `mission.deathRegions`); and the kill
    /// height under the battlefield.
    pub fn from_json(map: &Value, kill_y: f64) -> MapRules {
        let water = map.get("water").filter(|w| w.truthy()).map(|w| {
            let offset = w.get("offset");
            Water {
                cell: number(w.get("cell")),
                offset: [number(offset.and_then(|o| o.at(0))), number(offset.and_then(|o| o.at(1)))],
                grid: number(w.get("grid")),
                cells: w.get("cells").and_then(Value::as_array).unwrap_or(&[]).iter().map(|c| set_key(number(Some(c)))).collect(),
            }
        });
        let regions = bfe_content::regions::death_regions(map).into_iter().map(|(_, built)| built).collect();
        let damage = bfe_content::regions::damage_regions(map);
        let mut damage_bounds: Option<([f64; 3], [f64; 3])> = None;
        let mut damage_unbounded = false;
        for d in &damage {
            if !(d.rate > 0.0 && d.rate.is_finite() && d.scales.iter().any(|&s| s > 0.0 && s.is_finite())) {
                continue;
            }
            let Some((lo, hi)) = d.built.bounds else {
                damage_unbounded = true;
                continue;
            };
            damage_bounds = Some(match damage_bounds {
                None => (lo, hi),
                Some((mut u_lo, mut u_hi)) => {
                    for k in 0..3 {
                        u_lo[k] = min(u_lo[k], lo[k]);
                        u_hi[k] = max(u_hi[k], hi[k]);
                    }
                    (u_lo, u_hi)
                }
            });
        }
        let named = bfe_content::regions::script_regions(map);
        let mut rules = MapRules {
            water,
            level: f64::NAN,
            kill_y,
            regions,
            damage,
            damage_bounds,
            damage_unbounded,
            named,
            scripted_names: Vec::new(),
            scripted: Vec::new(),
        };
        for name in map.get("scriptedDeath").and_then(Value::as_array).unwrap_or(&[]) {
            if let Some(name) = name.as_str() {
                let _ = rules.script_death_region(name, true);
            }
        }
        rules
    }

    /// inDeathRegion(p): below the kill height, or in a death region of the map's or the mission script's.
    pub fn in_death_region(&self, p: &Vector3) -> bool {
        p.y < self.kill_y || self.regions.iter().any(|r| in_region(r, p))
            || self.scripted.iter().any(|&i| in_region(&self.named[i].1, p))
    }

    /// Whether a point is in a region the mission script made deadly (AddDeathRegion), the 2005 rule alone.
    pub fn in_script_death_region(&self, p: &Vector3) -> bool {
        self.scripted.iter().any(|&i| in_region(&self.named[i].1, p))
    }

    /// AddDeathRegion(name) (`add`) and RemoveRegion(name): a 2005 mission script makes every world region of
    /// that name deadly, or no longer deadly. Both setup and runtime count active calls against [`SCRIPTED_DEATH`]
    /// (32), so duplicate world regions sharing one name consume one slot while all matching boxes toggle together.
    pub fn script_death_region(&mut self, name: &str, add: bool) -> Result<(), ScriptRegionError> {
        let has_match = self.named.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        if !has_match {
            return Err(ScriptRegionError::UnknownName);
        }
        if add {
            if self.scripted_names.len() >= SCRIPTED_DEATH {
                return Err(ScriptRegionError::LimitReached);
            }
            self.scripted_names.push(name.to_ascii_lowercase());
            for (i, (n, _)) in self.named.iter().enumerate() {
                if n.eq_ignore_ascii_case(name) && !self.scripted.contains(&i) {
                    self.scripted.push(i);
                }
            }
        } else {
            self.scripted_names.retain(|n| !n.eq_ignore_ascii_case(name));
            let named = &self.named;
            self.scripted.retain(|&i| !named[i].0.eq_ignore_ascii_case(name));
        }
        Ok(())
    }

    /// The damage a second the earliest damage region a body's sphere (centre `c`, radius `r`) reaches into
    /// does to its kind of health (0 person, 1 animal, 2 droid, 3 vehicle, 4 building); 0 outside them.
    /// The game hurts a body once a frame however many of them overlap, by the earliest in the world's order.
    pub fn region_damage(&self, c: &Vector3, r: f64, kind: usize) -> f64 {
        if !(r > 0.0 && r.is_finite()) {
            return 0.0;
        }
        if !self.damage_unbounded {
            let Some(union) = self.damage_bounds else { return 0.0 };
            if !sphere_hits_bounds(union, c, r) {
                return 0.0;
            }
        }
        for d in &self.damage {
            let rate = d.rate_for(kind);
            if rate > 0.0
                && d.built.bounds.is_none_or(|b| sphere_hits_bounds(b, c, r))
                && sphere_in_region(&d.built, c, r)
            {
                return rate;
            }
        }
        0.0
    }
}

fn sphere_hits_bounds((lo, hi): ([f64; 3], [f64; 3]), c: &Vector3, r: f64) -> bool {
    c.x + r >= lo[0] && c.x - r <= hi[0]
        && c.y + r >= lo[1] && c.y - r <= hi[1]
        && c.z + r >= lo[2] && c.z - r <= hi[2]
}

/// Whether a body's sphere reaches into a region, as the 2005 game tests what a damage region holds: the
/// sphere's centre nearer the region's shape than its radius (strictly). For a box this is the game's own
/// test; for a cylinder and a sphere the same rule on their shapes.
pub fn sphere_in_region(built: &BuiltRegion, c: &Vector3, r: f64) -> bool {
    if !(r > 0.0 && r.is_finite()) {
        return false;
    }
    let kind = built.kind.as_ref().and_then(Value::as_str);
    let positive = |v: f64| v > 0.0 && v.is_finite();
    if kind == Some("sphere") {
        if !positive(built.radius) {
            return false;
        }
        let mut d = *c;
        d.sub(&Vector3::new(built.center.x, built.center.y, built.center.z));
        return d.length() < built.radius + r;
    }
    let half = |i: usize| built.half.get(i).copied().unwrap_or(f64::NAN);
    match kind {
        Some("cylinder") => if !(positive(built.radius) && positive(half(1))) { return false; }
        Some("box") => if !(positive(half(0)) && positive(half(1)) && positive(half(2))) { return false; }
        _ => return false,
    }
    let local = collision::apply_matrix4(&built.inverse.elements, [c.x, c.y, c.z]);
    let out = |v: f64, h: f64| max(abs(v) - h, 0.0);
    let d2 = match kind {
        Some("cylinder") => { let a = out(hypot(local[0], local[2]), built.radius); let b = out(local[1], half(1)); a * a + b * b }
        Some("box") => { let (a, b, e) = (out(local[0], half(0)), out(local[1], half(1)), out(local[2], half(2))); a * a + b * b + e * e }
        _ => return false,
    };
    d2 < r * r
}

/// inRegion(built, point).
pub fn in_region(built: &BuiltRegion, point: &Vector3) -> bool {
    let kind = built.kind.as_ref().and_then(Value::as_str);
    if kind == Some("sphere") {
        let mut d = *point;
        d.sub(&Vector3::new(built.center.x, built.center.y, built.center.z));
        return d.length() < built.radius;
    }
    let local = collision::apply_matrix4(&built.inverse.elements, [point.x, point.y, point.z]);
    // `const [a, b, c] = built.half`: undefined (NaN in a comparison) past its end.
    let half = |i: usize| built.half.get(i).copied().unwrap_or(f64::NAN);
    match kind {
        Some("cylinder") => hypot(local[0], local[2]) < built.radius && abs(local[1]) < half(1),
        Some("box") => abs(local[0]) < half(0) && abs(local[1]) < half(1) && abs(local[2]) < half(2),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    // CollisionWorld eligibility belongs to the caller. Reusing one query
    // bank must never redirect an earlier world's enabled-byte reservation.
    #[test]
    fn body_queries_borrow_independent_flag_banks() {
        let mut state = crate::collision::State::default();
        for _ in 0..2 {
            state.bodies.push(crate::collision::Body { tree: 0, moving: false, prop: false, prop_closed: false,
                offset: 0.0, bounds: [0.0; 6], matrix: [0.0; 16], inverse: [0.0; 16] });
        }
        state.worlds.push(crate::collision::World { tree: 0, terrain: None,
            grid: None, order: vec![0, 1], prepared: Vec::new(), version: 0,
            statics: None, broad: Default::default() });
        let mut query = super::Collision::new(0, None);
        query.name_body(0, 0); query.name_body(1, 1);
        let first = [1, 0]; let mut second = [0, 1];
        assert_eq!(query.body_enabled_in(&state, &first, 0), Some(true));
        assert_eq!(query.body_enabled_in(&state, &second, 0), Some(false));
        query.enable_body_in(&state, &mut second, 0, true).unwrap();
        assert_eq!(first, [1, 0]); assert_eq!(second, [1, 1]);
        let mut out = Vec::new();
        query.take_changes_in(&mut state, &second, &mut out);
        assert_eq!(crate::gen::F2BodyHeader::take(&out, &[]).toggled, 1);
        assert!(crate::gen::F2BodyToggle::take(&out[crate::gen::F2BodyHeader::WORDS..], &[]).enabled);
        assert_eq!(query.body_enabled_in(&state, &first, 1), Some(false));
    }

    use super::*;

    #[test]
    fn retained_cache_refuses_out_of_bounds_keys() {
        let mut caches = vec![GatherCache::new(0.75)];
        assert!(retained_cache(&mut caches, 0).is_some());
        assert!(retained_cache(&mut caches, 1).is_none());
        assert!(retained_cache(&mut caches, i64::MAX).is_none());
        assert!(retained_cache(&mut caches, -1).is_none());
    }

    #[test]
    fn wall_queries_refuse_excess_and_repeated_caches() {
        let mut caches = vec![GatherCache::new(0.75), GatherCache::new(0.75)];
        let first = &mut caches[0] as *mut GatherCache;
        let second = &mut caches[1] as *mut GatherCache;
        let ordered = wall_caches(&mut caches, &[1, -1, 0]).unwrap();
        assert_eq!(ordered[0].as_deref().unwrap() as *const GatherCache, second.cast_const());
        assert!(ordered[1].is_none());
        assert_eq!(ordered[2].as_deref().unwrap() as *const GatherCache, first.cast_const());
        assert!(wall_caches(&mut caches, &[0, 0]).is_none());
        assert!(wall_caches(&mut caches, &[2]).is_none());
        assert!(wall_caches(&mut caches, &[i64::MAX]).is_none());
        assert!(wall_caches(&mut caches, &[-1; 257]).is_none());
    }

    fn rules(json: &str, kill_y: f64) -> MapRules {
        MapRules::from_json(&bfe_content::json::parse(json).unwrap(), kill_y)
    }

    #[test]
    fn late_collision_body_names_share_the_seat_cast_bank() {
        let mut collision = Collision::new(0, None);
        let hull = Ref::new(2, 1);
        assert!(collision.bind_body(hull, 7));
        // Late CollisionWorld bodies updated only the numeric mapping,
        // leaving the seat world's separate reference vector at length three.
        let late = Ref::new(4096, 3);
        assert!(collision.bind_body(late, 19));
        assert_eq!(collision.body_reference(late.slot), Some(late));
        assert_eq!(collision.body_reference(u32::MAX), None);
        assert!(!collision.bind_body(Ref::new(u32::MAX, 1), 19));
        assert!(!collision.bind_body(late, u32::MAX));
        assert_eq!(collision.body_reference(hull.slot), Some(hull));
    }

    #[test]
    fn body_rebinding_rejects_old_generations_and_both_old_mapping_edges() {
        let mut collision = Collision::new(0, None);
        let old = Ref::new(4, 2);
        let next = Ref::new(4, 3);
        assert!(collision.bind_body(old, 8));
        assert!(collision.bind_body(next, 9));
        assert!(!collision.bind_body(old, 8));
        assert_eq!(collision.body_reference(4), Some(next));
        assert_eq!(collision.ref_of[8], -1);
        let replacement = Ref::new(12, 1);
        assert!(collision.bind_body(replacement, 9));
        assert_eq!(collision.body_reference(4), None);
        assert_eq!(collision.body_reference(12), Some(replacement));
        // Legacy numeric naming may move geometry but cannot grant a body
        // reference until its exact construction generation is bound.
        collision.name_body(12, 10);
        assert_eq!(collision.body_reference(12), None);
    }

    #[test]
    fn water_cells_as_the_set_holds_them() {
        // grid 4, cell 10, offset 20: x in [-20, 20) maps to columns 0..3.
        let r = rules(r#"{"water":{"cell":10,"offset":[20,20],"grid":4,"cells":[0,5,15]}}"#, -110.0);
        let w = r.water.as_ref().unwrap();
        assert!(w.over(-20.0, -20.0)); // (0, 0) -> 0
        assert!(!w.over(-5.0, -15.0)); // (1, 0) -> 1: not a cell
        assert!(w.over(-5.0, -5.0)); // (1, 1) -> 5
        assert!(w.over(1000.0, 1000.0)); // clamped to (3, 3) -> 15
        assert!(w.over(-1000.0, -1000.0)); // clamped to (0, 0)
        assert!(!w.over(f64::NAN, 0.0));
        assert!(!w.over(1000.0, -1000.0)); // (3, 0) -> 3
    }

    #[test]
    fn death_regions_by_kind() {
        let map = r#"{"deathRegions":[
            {"name":"deathregion1","type":"sphere","size":[0.1,5,0.1],"center":[10,0,0]},
            {"name":"Sarlac01","type":"cylinder","size":[3,2,4],"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,-50,0,0,1]},
            {"name":"other","type":"box","size":[1,1,1],"center":[0,100,0]},
            {"name":"deathregion2","type":"box","size":[2,1,3],"center":[0,50,0]}],
            "mission":{"deathRegions":["sarlac01"]}}"#;
        let r = rules(map, -110.0);
        assert_eq!(r.regions.len(), 3);
        assert!(r.in_death_region(&Vector3::new(10.0, 4.0, 0.0)));
        assert!(!r.in_death_region(&Vector3::new(10.0, 6.0, 0.0)));
        assert!(r.in_death_region(&Vector3::new(-50.0, 1.0, 4.9)));
        assert!(!r.in_death_region(&Vector3::new(-50.0, 2.5, 0.0)));
        assert!(!r.in_death_region(&Vector3::new(0.0, 100.0, 0.0)), "not a death region: name and script leave it out");
        assert!(r.in_death_region(&Vector3::new(1.9, 50.5, -2.9)));
        assert!(!r.in_death_region(&Vector3::new(2.1, 50.5, 0.0)));
        assert!(r.in_death_region(&Vector3::new(0.0, -110.5, 0.0)));
        assert!(!r.in_death_region(&Vector3::new(0.0, -110.0, 0.0)));
    }
}

#[cfg(test)]
mod swbf2_region_tests {
    use super::*;

    fn rules(json: &str) -> MapRules {
        MapRules::from_json(&bfe_content::json::parse(json).unwrap(), -110.0)
    }

    #[test]
    fn a_damage_region_hurts_each_kind_by_its_scale() {
        // Mustafar's lava: 1000 a second, 200 times for soldiers and vehicles; Polis Massa's open space:
        // 60 a second to soldiers only. A kind the name does not scale takes nothing.
        let r = rules(r#"{"damageRegions":[
            {"name":"damageregion damagerate=1000 personscale=200 animalscale=200 droidscale=200 vehiclescale=200","type":"box","size":[10,5,10],"center":[0,0,0]},
            {"name":"DamageRegion DamageRate=60 PersonScale=1","type":"box","size":[100,5,100],"center":[0,0,0]},
            {"name":"damageregion damagerate=20 personscale=1","type":"sphere","size":[0.1,0.1,6.3],"center":[0,50,0]},
            {"name":"lavaregion damagerate=5 personscale=1","type":"box","size":[100,100,100],"center":[0,0,0]}]}"#);
        assert_eq!(r.damage.len(), 3, "only regions named damageregion");
        // A body's sphere of radius 0.5.
        let lava = Vector3::new(1.0, 1.0, 1.0);
        assert_eq!(r.region_damage(&lava, 0.5, 0), 200_000.0);
        assert_eq!(r.region_damage(&lava, 0.5, 2), 200_000.0);
        assert_eq!(r.region_damage(&lava, 0.5, 3), 200_000.0);
        assert_eq!(r.region_damage(&lava, 0.5, 4), 0.0, "no building scale");
        // The earliest region the sphere reaches into is the one that hurts, however many overlap.
        let open = Vector3::new(50.0, 1.0, 50.0);
        assert_eq!(r.region_damage(&open, 0.5, 0), 60.0);
        assert_eq!(r.region_damage(&open, 0.5, 3), 0.0, "a vehicle takes nothing there");
        assert_eq!(r.region_damage(&Vector3::new(0.0, 55.0, 0.0), 0.5, 0), 20.0, "a sphere's radius is its size's length");
        assert_eq!(r.region_damage(&Vector3::new(0.0, 57.0, 0.0), 0.5, 0), 0.0);
        // Above the boxes' top (5): a sphere whose bottom dips into them is in; one clear of them is not.
        assert_eq!(r.region_damage(&Vector3::new(0.0, 5.4, 0.0), 0.5, 0), 200_000.0);
        assert_eq!(r.region_damage(&Vector3::new(0.0, 6.0, 0.0), 0.5, 0), 0.0);
        assert_eq!(r.region_damage(&lava, 0.0, 0), 0.0, "the game's test is strict: a body without size is never in");
        assert!(!r.in_death_region(&lava), "a damage region does not kill outright");
    }

    #[test]
    fn a_mission_script_makes_a_named_region_deadly_and_safe_again() {
        let r = &mut rules(r#"{"scriptRegions":[
            {"name":"Fall","type":"box","size":[10,5,10],"center":[0,0,0]},
            {"name":"deathregion","type":"box","size":[10,5,10],"center":[100,0,0]}],
            "scriptedDeath":["fall"]}"#);
        // A region named deathregion is deadly only when the script names it.
        assert!(r.in_death_region(&Vector3::new(1.0, 1.0, 1.0)), "named by the setup");
        assert!(!r.in_death_region(&Vector3::new(100.0, 1.0, 0.0)));
        assert_eq!(r.script_death_region("DeathRegion", true), Ok(()));
        assert!(r.in_death_region(&Vector3::new(100.0, 1.0, 0.0)));
        assert_eq!(r.script_death_region("nowhere", true), Err(ScriptRegionError::UnknownName));
        assert_eq!(r.script_death_region("deathregion", true), Ok(()), "added twice");
        assert_eq!(r.script_death_region("deathregion", false), Ok(()));
        assert!(!r.in_death_region(&Vector3::new(100.0, 1.0, 0.0)), "a removal drops every entry of the name");
        assert!(r.in_death_region(&Vector3::new(1.0, 1.0, 1.0)));
        for _ in 1..SCRIPTED_DEATH {
            assert_eq!(r.script_death_region("fall", true), Ok(()));
        }
        assert_eq!(r.scripted_names.len(), SCRIPTED_DEATH);
        assert_eq!(r.script_death_region("fall", true), Err(ScriptRegionError::LimitReached));
        assert!(!r.in_death_region(&Vector3::new(1.0, -6.0, 1.0)), "under the box and above the kill height");
        assert!(r.in_death_region(&Vector3::new(1.0, -111.0, 1.0)));
    }

    #[test]
    fn duplicate_region_names_all_toggle() {
        let r = &mut rules(r#"{"scriptRegions":[
            {"name":"death6","type":"box","size":[5,5,5],"center":[0,0,0]},
            {"name":"death6","type":"box","size":[5,5,5],"center":[100,0,0]}]}"#);
        assert_eq!(r.script_death_region("death6", true), Ok(()));
        assert!(r.in_death_region(&Vector3::new(0.0, 0.0, 0.0)));
        assert!(r.in_death_region(&Vector3::new(100.0, 0.0, 0.0)), "every matching region activates");
        assert_eq!(r.script_death_region("death6", false), Ok(()));
        assert!(!r.in_death_region(&Vector3::new(0.0, 0.0, 0.0)));
        assert!(!r.in_death_region(&Vector3::new(100.0, 0.0, 0.0)));
    }

    #[test]
    fn zero_volume_regions_and_non_positive_radii_do_nothing() {
        let r = rules(r#"{"damageRegions":[
            {"name":"damageregion damagerate=100 personscale=1","type":"box","size":[0,0,0],"center":[0,0,0]},
            {"name":"damageregion damagerate=100 personscale=1","type":"box","size":[10,0,10],"center":[50,0,0]},
            {"name":"damageregion damagerate=100 personscale=1","type":"sphere","size":[0,0,0],"center":[100,0,0]},
            {"name":"damageregion damagerate=100 personscale=1","type":"cylinder","size":[5,0,5],"center":[150,0,0]},
            {"name":"damageregion damagerate=100 personscale=1","type":"cylinder","size":[0,10,0],"center":[200,0,0]},
            {"name":"damageregion damagerate=30 personscale=1","type":"cylinder","size":[0,10,0.1],"center":[250,0,0]},
            {"name":"damageregion damagerate=50 personscale=1","type":"box","size":[5,5,5],"center":[300,0,0]},
            {"name":"damageregion damagerate=50 personscale=1","type":"cylinder","size":[5,5,0],"center":[350,0,0]},
            {"name":"damageregion damagerate=50 personscale=1","type":"sphere","size":[0,0,5],"center":[400,0,0]}]}"#);
        for x in [0.0, 50.0, 100.0, 150.0, 200.0] {
            assert_eq!(r.region_damage(&Vector3::new(x, 0.0, 0.0), 0.95, 0), 0.0, "zero-volume at x={x}");
        }
        assert_eq!(r.region_damage(&Vector3::new(250.0, 0.0, 0.0), 0.95, 0), 30.0);
        for x in [300.0, 350.0, 400.0] {
            for bad_r in [-1.0, 0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert_eq!(r.region_damage(&Vector3::new(x, 0.0, 0.0), bad_r, 0), 0.0, "bad radius {bad_r} at x={x}");
            }
        }
    }

    #[test]
    fn negative_and_overflowing_region_rates_do_nothing() {
        let huge = "9".repeat(310);
        let json = format!(r#"{{"damageRegions":[
            {{"name":"damageregion damagerate=-100 personscale=-2","type":"box","size":[10,10,10],"center":[0,0,0]}},
            {{"name":"damageregion damagerate={huge}","type":"box","size":[10,10,10],"center":[50,0,0]}}]}}"#);
        let r = rules(&json);
        assert_eq!(r.region_damage(&Vector3::new(0.0, 0.0, 0.0), 0.5, 0), 0.0, "negative * negative must not hurt");
        let v = r.region_damage(&Vector3::new(50.0, 0.0, 0.0), 0.5, 0);
        assert_eq!(v, 0.0, "overflowed rate * 0 scale must be 0, got {v}");
        let mut overflow = r.damage[0].clone();
        overflow.rate = 1e200;
        overflow.scales[0] = 1e200;
        assert_eq!(overflow.rate_for(0), 0.0, "finite * finite overflowing to infinity must return 0");
    }

    #[test]
    fn zero_scale_region_does_not_mask_later_damaging_region() {
        let r = rules(r#"{"damageRegions":[
            {"name":"damageregion damagerate=60 personscale=1","type":"box","size":[10,10,10],"center":[0,0,0]},
            {"name":"damageregion damagerate=1000 vehiclescale=200","type":"box","size":[10,10,10],"center":[0,0,0]},
            {"name":"damageregion damagerate=0 personscale=1","type":"box","size":[10,10,10],"center":[50,0,0]},
            {"name":"damageregion damagerate=40 personscale=1","type":"box","size":[10,10,10],"center":[50,0,0]}]}"#);
        let at = Vector3::new(0.0, 0.0, 0.0);
        assert_eq!(r.region_damage(&at, 0.5, 3), 200_000.0, "vehicle must not be masked by person-only region");
        assert_eq!(r.region_damage(&at, 0.5, 0), 60.0, "earliest damaging region still wins for persons");
        assert_eq!(r.region_damage(&Vector3::new(50.0, 0.0, 0.0), 0.5, 0), 40.0, "zero-rate region must not mask later region");
    }

    #[test]
    fn cylinder_rotated_matrix_and_nan_position_damage_tests() {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let json = format!(r#"{{"damageRegions":[
            {{"name":"damageregion damagerate=30 personscale=1","type":"cylinder","size":[2,5,0],"center":[0,10,0]}},
            {{"name":"damageregion damagerate=40 personscale=1","type":"box","size":[4,2,1],"matrix":[{c},0,{c},0, 0,1,0,0, -{c},0,{c},0, 30,0,0,1]}},
            {{"name":"damageregion damagerate=50 personscale=1","type":"cylinder","size":[1.5,4,0],"matrix":[1,0,0,0, 0,{c},{c},0, 0,-{c},{c},0, 60,0,0,1]}}]}}"#);
        let r = rules(&json);

        // Unrotated cylinder: center (0, 10, 0), radius 2, half_y 5 (y in [5, 15]).
        assert_eq!(r.region_damage(&Vector3::new(2.4, 10.0, 0.0), 0.5, 0), 30.0, "radial inside cylinder + r");
        assert_eq!(r.region_damage(&Vector3::new(2.6, 10.0, 0.0), 0.5, 0), 0.0, "radial outside cylinder + r");
        assert_eq!(r.region_damage(&Vector3::new(0.0, 15.4, 0.0), 0.5, 0), 30.0, "above top cap within r");
        assert_eq!(r.region_damage(&Vector3::new(0.0, 15.6, 0.0), 0.5, 0), 0.0, "above top cap past r");
        // Corner of cylinder (radial offset 0.4, vertical offset 0.4 -> hypot = 0.566 > 0.5 -> outside!).
        assert_eq!(r.region_damage(&Vector3::new(2.4, 15.4, 0.0), 0.5, 0), 0.0, "cylinder cap corner distance > r");

        // 45-degree rotated box at (30, 0, 0), local half (4, 2, 1):
        // Along local X (+x, +z) at distance 3.5 -> local (3.5, 0, 0) inside half 4.
        let along_x = Vector3::new(30.0 + 3.5 * c, 0.0, 3.5 * c);
        assert_eq!(r.region_damage(&along_x, 0.5, 0), 40.0, "along rotated box long axis");
        // Along local Z (-x, +z) at distance 2.0 -> local (0, 0, 2.0) outside half 1 + 0.5.
        let along_z = Vector3::new(30.0 - 2.0 * c, 0.0, 2.0 * c);
        assert_eq!(r.region_damage(&along_z, 0.5, 0), 0.0, "outside rotated box thin axis");

        // Tilted cylinder at (60, 0, 0), axis tilted 45 deg in YZ plane, half_y 4:
        let along_axis = Vector3::new(60.0, 3.0 * c, 3.0 * c);
        assert_eq!(r.region_damage(&along_axis, 0.5, 0), 50.0, "along tilted cylinder axis");
        let off_axis = Vector3::new(60.0, -3.0 * c, 3.0 * c);
        assert_eq!(r.region_damage(&off_axis, 0.5, 0), 0.0, "perpendicular to tilted cylinder axis");

        // NaN and infinite query coordinates do nothing.
        for bad in [
            Vector3::new(f64::NAN, 10.0, 0.0),
            Vector3::new(0.0, f64::NAN, 0.0),
            Vector3::new(0.0, 10.0, f64::INFINITY),
            Vector3::new(f64::NEG_INFINITY, 10.0, 0.0),
        ] {
            assert_eq!(r.region_damage(&bad, 0.95, 0), 0.0, "non-finite position {bad:?}");
        }
    }

    #[test]
    fn damage_bounds_match_rotated_boxes_cylinders_and_spheres() {
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let json = format!(r#"{{"damageRegions":[
            {{"name":"damageregion damagerate=10 personscale=1","type":"box","size":[4,2,1],"matrix":[{c},0,{c},0, 0,1,0,0, -{c},0,{c},0, 10,5,20,1]}},
            {{"name":"damageregion damagerate=30 personscale=1","type":"cylinder","size":[2,5,0],"matrix":[1,0,0,0, 0,{c},{c},0, 0,-{c},{c},0, -20,10,-15,1]}},
            {{"name":"damageregion damagerate=20 personscale=1","type":"sphere","size":[0,0,3],"center":[0,40,0]}}]}}"#);
        let r = rules(&json);
        assert!(r.damage_bounds.is_some());
        // Grid-sweep around every region and verify bounded region_damage equals brute-force sphere_in_region.
        for &(cx, cy, cz) in &[(10.0, 5.0, 20.0), (-20.0, 10.0, -15.0), (0.0, 40.0, 0.0), (200.0, 200.0, 200.0)] {
            for ix in -6..=6 {
                for iy in -4..=4 {
                    for iz in -6..=6 {
                        let p = Vector3::new(cx + ix as f64, cy + iy as f64, cz + iz as f64);
                        let brute = r.damage.iter()
                            .find_map(|d| (d.rate_for(0) > 0.0 && sphere_in_region(&d.built, &p, 0.95)).then(|| d.rate_for(0)))
                            .unwrap_or(0.0);
                        assert_eq!(r.region_damage(&p, 0.95, 0), brute, "mismatch at {p:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn thirty_two_setup_death_regions_with_duplicates_all_activate() {
        // Setup allows 32 AddDeathRegion calls; when one name has 4 duplicate boxes (like yav1's death6),
        // runtime admission must activate all 32 names (all 35 boxes) without silently dropping later names.
        let mut regs = Vec::new();
        let mut names = Vec::new();
        for box_i in 0..4 {
            regs.push(format!(r#"{{"name":"death0","type":"box","size":[2,2,2],"center":[{},0,0]}}"#, box_i * 10));
        }
        names.push("\"death0\"".to_string());
        for i in 1..SCRIPTED_DEATH {
            regs.push(format!(r#"{{"name":"death{i}","type":"box","size":[2,2,2],"center":[{},50,0]}}"#, i * 10));
            names.push(format!("\"death{i}\""));
        }
        let json = format!(r#"{{"scriptRegions":[{}],"scriptedDeath":[{}]}}"#, regs.join(","), names.join(","));
        let mut r = rules(&json);
        for box_i in 0..4 {
            assert!(r.in_death_region(&Vector3::new((box_i * 10) as f64, 0.0, 0.0)), "duplicate box {box_i} of death0 must be deadly");
        }
        for i in 1..SCRIPTED_DEATH {
            assert!(r.in_death_region(&Vector3::new((i * 10) as f64, 50.0, 0.0)), "setup death region {i} must not be silently dropped");
        }
        // 33rd call at runtime must report LimitReached.
        assert_eq!(r.script_death_region("death0", true), Err(ScriptRegionError::LimitReached));
    }
}

#[cfg(test)]
mod native_query_owners {
    use super::*;
    #[test]
    fn wall_and_spring_queries_borrow_the_world_cache_bank() {
        let mut w = crate::world::owner::World::new();
        w.collision.state.worlds.push(crate::collision::World { tree: 0, terrain: None, grid: None,
            order: Vec::new(), prepared: Vec::new(), version: 0, statics: Some(0), broad: Default::default() });
        w.collision.state.positions.push(crate::collision::Corners::F32(Vec::new()));
        w.collision.state.trees.push(crate::collision::Tree { roots: Vec::new(), positions: 0, index: Vec::new(), indexed: false, indirect: Vec::new(), polygons: Vec::new(), masks: Vec::new() });
        w.collision.state.sets.push(spheres::FixedSet { tree: 0, bounds: Vec::new(), polygons: Vec::new(), offset: 0. });
        w.collision.gathers.caches.push(GatherCache::new(0.75));
        w.collision.gathers.caches.push(GatherCache::new(0.75));
        let mut collision = Collision::new(0, None);
        collision.add_collider(0, Collider { kernel: 0, local_bounds: [0.; 6], walls: vec![0], springs: vec![1] });
        collision.prepare_with(&w.collision.state, Some(&mut w.collision.gathers.caches));
        let mut position = Vector3::default(); let mut velocity = Vector3::default();
        let probes = [Vector3::default()]; let q = Quaternion::default();
        for _ in 0..100 {
            assert!(collision.push_walls_in(&mut w.collision.state, &[], Some(&mut w.collision.gathers.caches),
                0, &probes, 1., &q, None, &Vector3::default(), &mut position, &mut velocity, false, None).is_some());
            assert!(collision.spring_polygons_in(&mut w.collision.state, &[], Some(&mut w.collision.gathers.caches), 0, 0, &position, 1.).unwrap().is_empty());
        }
        // A stale cache key refuses rather than borrowing another world's bank.
        assert!(collision.spring_polygons_in(&mut w.collision.state, &[], Some(&mut []), 0, 0, &position, 1.).is_none());
        collision.prepare(&w.collision.state);
        assert!(collision.spring_polygons(&mut w.collision.state, 0, 0, &position, 1.).unwrap().is_empty());
    }

    #[test]
    fn fleet_collision_200_shared_moving_bodies_skips_empty_colliders_and_bounds_vehicle_gather() {
        use bfe_content::bvh::{build as build_bvh, Positions};
        use bfe_content::install::CollisionKernel;
        use crate::ai::owned::tests::phase::{ALLOCATIONS, COUNTING};

        let count_allocs = |f: &mut dyn FnMut()| -> usize {
            ALLOCATIONS.with(|n| n.set(0));
            COUNTING.with(|on| on.set(true));
            f();
            COUNTING.with(|on| on.set(false));
            ALLOCATIONS.with(std::cell::Cell::get)
        };

        let mut w = crate::world::owner::World::new();
        let empty_pos = w.collision.positions(&[]);
        let empty_bvh = build_bvh(Positions::F32(&[]), &[]);
        let empty_tree = w.collision.tree(empty_pos, &[], &empty_bvh);
        let world_id = w.collision.world_new(empty_tree, -1, -1) as usize;
        let empty_set = w.collision.set_new(empty_tree, 0, 0.0);
        w.collision.world_statics(world_id as u32, empty_set);

        // Shared 2,500-tri/2,500-poly asteroid tree (vertical wall faces near local z = 0,
        // plus horizontal deck faces at local y = 0 so both push_walls and spring_polygons hit).
        let rock_tris = 2500usize;
        let mut rock_pos = Vec::with_capacity(rock_tris * 9);
        let mut rock_idx = Vec::with_capacity(rock_tris * 3);
        let mut rock_polys = Vec::with_capacity(rock_tris);
        for t in 0..rock_tris {
            let base = (t * 3) as u32;
            if t < 12 {
                let x0 = -1.2 + (t as f32) * 0.2;
                rock_pos.extend_from_slice(&[x0, -2.0, 0.0, x0 + 0.2, -2.0, 0.0, x0, 2.0, 0.0]);
            } else {
                let x0 = 3.0 + ((t - 12) as f32) * 0.004;
                rock_pos.extend_from_slice(&[x0, 0.0, -1.0, x0 + 0.004, 0.0, -1.0, x0, 0.0, 1.0]);
            }
            rock_idx.extend_from_slice(&[base, base + 1, base + 2]);
            rock_polys.push(t as u32);
        }
        let rock_pos_id = w.collision.positions(&rock_pos);
        let rock_bvh = build_bvh(Positions::F32(&rock_pos), &rock_idx);
        let rock_tree = w.collision.tree(rock_pos_id, &rock_idx, &rock_bvh);
        w.collision.tree_polygon_ids(rock_tree, rock_tris as u32).copy_from_slice(&rock_polys);

        let asteroid_count = 200usize;
        for i in 0..asteroid_count {
            let tx = (i as f64) * 40.0;
            let mut m = [0.0f64; 16];
            m[0] = 1.0; m[5] = 1.0; m[10] = 1.0; m[15] = 1.0; m[12] = tx;
            let mut inv = m;
            inv[12] = -tx;
            let slot = w.collision.state.bodies.len();
            w.collision.state.bodies.push(crate::collision::Body {
                tree: rock_tree as usize,
                moving: true,
                prop: true,
                prop_closed: false,
                offset: ((i + 1) as f64) * 16_777_216.0,
                bounds: [tx - 1.5, -2.0, -1.5, tx + 14.0, 2.0, 1.5],
                matrix: m,
                inverse: inv,
            });
            w.collision.state.worlds[world_id].order.push(slot as u32);
        }
        w.collision.state.worlds[world_id].version += 1;

        // 1. Space-map path (0 ground vehicle colliders): f2_init_in -> prepare_collision_in
        //    must skip Gathered::prepare and keep zero gather/near scratch, while still sizing
        //    body toggle/place buffers for zero-alloc prop toggles.
        crate::vehicles::module::veh_collision_in(&mut w, world_id as i32, -1);
        for i in 0..asteroid_count as u32 {
            w.fleet.collision.as_mut().unwrap().name_body(i, i);
        }
        let pads = w.sim.strings.intern_str("[]");
        crate::vehicles::module::f2::f2_init_in(&mut w, pads.0, 0.0, 0.0);
        {
            let c = w.fleet.collision.as_ref().unwrap();
            assert_eq!(c.gathered.capacity(), 0, "0-collider space map must not allocate Gathered slots");
            assert_eq!(c.gathered.spare_count(), 0, "0-collider space map must not allocate Gathered spares");
            assert_eq!(c.near.capacity(), 0, "gridless space map must not allocate terrain near buffer");
            assert!(c.prepared.is_some());
            assert!(!c.gathered_prepared);
        }
        let mut flags = vec![1u8; asteroid_count];
        let mut changes_out = Vec::with_capacity(4096);
        // Warm place_of cache once (first call after version bump writes into pre-reserved place_of).
        w.fleet.collision.as_mut().unwrap().enable_body_in(&w.collision.state, &mut flags, 0, false).unwrap();
        w.fleet.collision.as_mut().unwrap().take_changes_in(&mut w.collision.state, &flags, &mut changes_out);
        let toggle_allocs = count_allocs(&mut || {
            let c = w.fleet.collision.as_mut().unwrap();
            c.enable_body_in(&w.collision.state, &mut flags, 10, false).unwrap();
            c.enable_body_in(&w.collision.state, &mut flags, 10, true).unwrap();
            c.take_changes_in(&mut w.collision.state, &flags, &mut changes_out);
        });
        assert_eq!(toggle_allocs, 0, "prop body toggles on 0-collider space map must stay zero-alloc");

        // 2. Late collider registration (same world.version!): prepare_collision_in must now
        //    prepare Gathered with bounded pooled capacity and zero asteroid spares, and run
        //    hot push_walls_in / spring_polygons_in against moving asteroids with zero allocations.
        let wall_cache = w.collision.cache_new(0.75).into();
        let spring_cache = w.collision.cache_new(0.75).into();
        w.fleet.collision.as_mut().unwrap().add_collider(
            asteroid_count as u32,
            Collider { kernel: 0, local_bounds: [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0], walls: vec![wall_cache], springs: vec![spring_cache] },
        );
        crate::vehicles::module::prepare_collision_in(&mut w);
        {
            let c = w.fleet.collision.as_ref().unwrap();
            assert_eq!(c.gathered.capacity(), 512, "vehicle Gathered capacity must stay bounded (not 500,000)");
            assert_eq!(c.gathered.spare_count(), 0, "1-tri asteroid polygons must not retain spares");
            assert_eq!(c.near.capacity(), 0, "gridless world must keep near buffer at 0");
            assert!(c.gathered_prepared);
        }

        let target_x = 120.0 * 40.0;
        let probes = [Vector3::new(0.0, 0.0, 0.0)];
        let q = Quaternion::default();
        let prev = Vector3::new(target_x, 0.0, 0.4);
        let mut position = Vector3::new(target_x, 0.0, 0.4);
        let mut velocity = Vector3::new(0.0, 0.0, -3.0);
        let mut spring_count = 0usize;
        let hot_allocs = count_allocs(&mut || {
            let c = w.fleet.collision.as_mut().unwrap();
            assert!(c.push_walls_in(
                &mut w.collision.state, &flags, Some(&mut w.collision.gathers.caches),
                asteroid_count as u32, &probes, 1.0, &q, None, &prev, &mut position, &mut velocity, false, None,
            ).is_some());
            let polys = c.spring_polygons_in(
                &mut w.collision.state, &flags, Some(&mut w.collision.gathers.caches),
                asteroid_count as u32, 0, &Vector3::new(target_x + 3.05, 0.2, 0.0), 1.0,
            ).unwrap();
            spring_count = polys.len();
        });
        assert_eq!(hot_allocs, 0, "vehicle push_walls_in / spring_polygons_in must allocate 0 bytes");
        assert!(position.z >= 1.0, "vehicle wall probe must still be pushed out of moving asteroid: {position:?}");
        assert!(spring_count > 0, "vehicle spring_polygons_in must still hit moving asteroid");
    }
}
