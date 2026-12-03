//! What a soldier's tick asks of the collision world,
//! answered from the ray kernel's own copies of it: the ground under a point,
//! the first hit along a ray, the polygons near a sphere, and whether a
//! sphere overlaps anything. Bodies are switched on and off by a plain
//! JavaScript field, so the caller hands in each one's `enabled`, by its
//! place in the world's order, before the tick.

use super::soldier::{js_hypot2, PART_CACHES, V3};
use crate::collision::spheres::{closest_point_to_point, gather_masked, ground, overlaps_sphere_masked, GatherCache, Gathered, Polygon, Tri};
use crate::collision::{triangle_normal, world_candidates_into, world_cast_ray_masked, State, MISS, TERRAIN};
use crate::collision::MAX_BODIES;
use bfe_content::collision::mask;

/// What a contact may hurt him on: terrain counts in
/// full, a building's or prop's upward share only; a moving body not at all.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Terrain,
    Building,
}

/// A cast's hit: CollisionWorld.cast's point, normal (facing back along the
/// ray) and whether it was the terrain.
#[derive(Clone, Copy)]
pub struct CastHit {
    pub point: V3,
    pub normal: V3,
    pub terrain: bool,
}

/// CollisionWorld.ground's one exact column it remembers (lastGround).
pub struct GroundCache {
    x: f64,
    z: f64,
    top: f64,
    hit: Option<(f64, V3)>,
    // Cast scratch follows this scene's ground cache. Sharing module scratch
    // here would make an explicitly borrowed movement owner reach another
    // collision owner's in-flight query.
    cast: CastBuffers,
}

struct CastBuffers {
    candidates: Vec<u32>,
    enabled: Vec<u8>,
}

impl Default for GroundCache {
    fn default() -> GroundCache {
        GroundCache { x: f64::NAN, z: f64::NAN, top: f64::NAN, hit: None, cast: CastBuffers { candidates: vec![0; MAX_BODIES], enabled: vec![0; MAX_BODIES] } }
    }
}

impl GroundCache {
    /// CONFIGURE_ACTOR starts a new body/seat query domain. Invalidate the
    /// cached column without replacing the scene's retained cast scratch.
    pub fn reset(&mut self) {
        self.x=f64::NAN;self.z=f64::NAN;self.top=f64::NAN;self.hit=None;
    }
}

pub struct Scene<'a> {
    pub s: &'a mut State,
    pub world: usize,
    /// Each body's `enabled`, by its place in the world's order.
    pub flags: &'a [u8],
    pub gathered: &'a mut Gathered,
    /// The mover's gather caches, one per body part.
    pub caches: &'a mut [GatherCache; PART_CACHES],
    pub ground_cache: &'a mut GroundCache,
}

impl Scene<'_> {
    /// ground(x, z, top): the terrain's height and face normal (its y made
    /// positive) straight under (x, z), searched down from `top`.
    pub fn ground(&mut self, x: f64, z: f64, top: f64) -> Option<(f64, V3)> {
        self.s.worlds[self.world].grid?;
        let cached = &mut *self.ground_cache;
        if cached.x == x && cached.z == z && cached.top == top {
            return cached.hit;
        }
        cached.x = x;
        cached.z = z;
        cached.top = top;
        let hit = ground(self.s, self.world, x, z, top).map(|(height, normal)| (height, V3::from(normal)));
        cached.hit = hit;
        hit
    }

    /// cast(origin, direction, far, out): the first hit against the
    /// buildings, the enabled bodies and the terrain.
    pub fn cast(&mut self, origin: V3, direction: V3, far: f64) -> Option<CastHit> {
        let buffers = &mut self.ground_cache.cast;
        let (candidates, enabled) = (&mut buffers.candidates[..], &mut buffers.enabled[..]);
        cast_in(self.s, self.world, self.flags, origin, direction, far, candidates, enabled)
    }

    /// gather(center, radius, false, the part's cache, ignore): the polygons
    /// near a body sphere, in `polygons()`.
    pub fn gather(&mut self, center: V3, radius: f64, cache: usize, ignore: i64) -> usize {
        gather_masked(self.s, self.world, center.arr(), radius, None, Some(&mut self.caches[cache]), usize::try_from(ignore).ok(), self.flags, mask::SOLDIER, self.gathered)
    }

    /// Gather polygons near a sphere without reading or updating a part cache.
    pub fn gather_uncached(&mut self, center: V3, radius: f64, ignore: Option<usize>) -> usize {
        gather_masked(self.s, self.world, center.arr(), radius, None, None, ignore, self.flags, mask::SOLDIER, self.gathered)
    }

    pub fn polygons(&self) -> &[Polygon] {
        self.gathered.list()
    }

    pub fn polygons_mut(&mut self) -> &mut [Polygon] {
        self.gathered.list_mut()
    }

    #[inline(always)]
    pub fn closest_point(&self, tri: &Tri, p: V3) -> [f64; 3] {
        closest_point_to_point(tri.a, tri.b, tri.c, p.arr())
    }

    /// Triangle.getNormal of a gathered polygon's triangle.
    pub fn triangle_normal(&self, polygon: usize, tri: usize) -> [f64; 3] {
        let t = &self.gathered.list()[polygon].tris[tri];
        triangle_normal(t.a, t.b, t.c)
    }

    /// overlapsSphere(center, radius): whether anything comes within radius.
    pub fn overlaps_sphere(&mut self, center: V3, radius: f64) -> bool {
        overlaps_sphere_masked(self.s, self.world, center.arr(), radius, None, self.flags, mask::SOLDIER)
    }
}

fn cast_in(s: &mut State, world: usize, flags: &[u8], origin: V3, direction: V3, far: f64, candidates: &mut [u32], enabled: &mut [u8]) -> Option<CastHit> {
        let ray = crate::collision::Ray { ox: origin.x, oy: origin.y, oz: origin.z, dx: direction.x, dy: direction.y, dz: direction.z };
        let count = world_candidates_into(s, world, &ray, -1, false, false, candidates);
        // The candidates' enabled flags, as rayCandidates writes them.
        for c in 0..count {
            enabled[c] = flags[candidates[c] as usize];
        }
        let (code, hit) = world_cast_ray_masked(s, world, &ray, far, js_hypot2(direction.x, direction.z), &candidates[..count], &enabled[..count], mask::SOLDIER);
        if code == MISS {
            return None;
        }
        Some(CastHit { point: V3::new(hit.px, hit.py, hit.pz), normal: V3::new(hit.nx, hit.ny, hit.nz), terrain: code == TERRAIN })
}
