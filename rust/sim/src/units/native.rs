//! The live droideka body's clips and collision queries. Clips are copied
//! once through the pose sampler; casts and gathers use the same collision
//! world and body flags as the soldiers' movement.

use super::droideka::{DroidekaDef, DroidekaParts, ModeClips, Swbf2DroidekaDef, Swbf2DroidekaState};
use super::world::CastHit;
use crate::collision::spheres::{self, GatherCache, Gathered};
use crate::collision::{self, broad, MISS, TERRAIN};
use crate::pose::Clip;
use crate::store::word_u32;
use std::rc::Rc;
use three::Vector3;

pub struct DroidekaClass {
    def: DroidekaDef,
    clips: Rc<ModeClips>,
}

impl DroidekaClass {
    // Droideka.arm needs clips for its hidden gun, without allocating a
    // temporary body and collision caches solely to borrow that class data.
    pub fn parts(&self) -> DroidekaParts {
        DroidekaParts { def: self.def, clips: self.clips.clone(), rig: None }
    }

    pub fn set_swbf2(&mut self, swbf2: Swbf2DroidekaDef) {
        self.def.swbf2 = Some(swbf2);
    }

    /// Five optional class numbers as (present, value), followed by the
    /// fourteen modes' pose-sampler clip ids (-1 for a missing clip).
    pub fn read(poses: &crate::pose::State, row: &[f64]) -> Self {
        let input=crate::gen::F3DroidekaClass::take(row,&[]);
        let def=DroidekaDef {
            max_pitch_speed:input.max_pitch_speed,ball_turn_speed:input.ball_turn_speed,
            ball_max_lean:input.ball_max_lean,ball_acceleration:input.ball_acceleration,
            ball_rolling_friction:input.ball_rolling_friction,
            swbf2: None,
        };
        let by_mode = std::array::from_fn(|i| {
            let id = input.clips[i];
            if id < 0.0 {
                return None;
            }
            let c = &poses.clips[word_u32(id) as usize];
            Some(Rc::new(Clip { frames: c.frames, fps: c.fps, root_motion: c.root_motion, tracks: c.tracks.clone(), data: c.data.clone() }))
        });
        Self { def, clips: Rc::new(ModeClips { by_mode }) }
    }
}

/// A pooled body's gather caches persist across lives, as gatherCaches on
/// the JavaScript Droideka does. Its class's clips are shared.
pub struct DroidekaBody {
    def: DroidekaDef,
    clips: Rc<ModeClips>,
    caches: [GatherCache; 2],
    gathered: Gathered,
    pub swbf2_state: Swbf2DroidekaState,
    /// The player's lock control since the last tick: pressed, and still down.
    pub lock_control: (bool, bool),
}

impl DroidekaBody {
    pub fn new(collision: &collision::State, class: &DroidekaClass, world: usize) -> Self {
        // Droideka.touchPolygons borrows these buffers on every collision pass.
        // Construct the working set now; clear only logical counts in a tick.
        let mut gathered = Gathered::new();
        gathered.reserve(256, 16);
        let caches = std::array::from_fn(|_| {
            let mut cache = GatherCache::new(0.75);
            cache.reserve(512, 512, 512);
            cache
        });
        // Dense authored polygons receive their exact immutable capacities
        // while loading, without observing or invalidating a live gather.
        gathered.prepare_dense(collision, world, 16);
        let swbf2_state = Swbf2DroidekaState::full(class.def.swbf2.as_ref());
        Self { def: class.def, clips: class.clips.clone(), caches, gathered, swbf2_state, lock_control: (false, false) }
    }

    /// The body's native tick needs its clips. The gun rig is still posed
    /// by unitSampleMuzzles, after the aimer has run.
    pub fn parts(&self) -> DroidekaParts {
        DroidekaParts { def: self.def, clips: self.clips.clone(), rig: None }
    }

    /// The 2005 droideka's energy capacity, when this body plays in a 2005 battle.
    pub fn swbf2_energy_bar(&self) -> Option<f64> {
        self.def.swbf2.as_ref().map(|s| s.energy_bar)
    }

    // Droideka.touchPolygons consumes the same ordered triangles as page
    // prediction. Convert one borrowed triangle on the stack, not an entire
    // gather into a second set of growable vectors at each collision pass.
    pub fn visit_gathered(&mut self, s: &collision::State, flags: &[u8], world: usize, center: &Vector3, radius: f64,
        cache: usize, visit: &mut dyn FnMut(bool, f64, &[Vector3; 3])) {
        spheres::gather_masked(s, world, [center.x, center.y, center.z], radius, None,
            Some(&mut self.caches[cache]), None, flags, bfe_content::collision::mask::SOLDIER, &mut self.gathered);
        for polygon in self.gathered.list() {
            for triangle in &polygon.tris {
                visit(polygon.moving, polygon.id, &[v3(triangle.a), v3(triangle.b), v3(triangle.c)]);
            }
        }
    }

}

fn v3(p: [f64; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

pub fn cast_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, direction: &Vector3, far: f64) -> Option<CastHit> {
    cast_static_in(world_ctx, world, origin, direction, far, false)
}

pub fn cast_static_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, direction: &Vector3, far: f64, static_only: bool) -> Option<CastHit> {
    cast_static_masked_in(world_ctx, world, origin, direction, far, static_only, bfe_content::collision::mask::SOLDIER)
}

pub fn cast_static_masked_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, direction: &Vector3, far: f64, static_only: bool, category: u8) -> Option<CastHit> {
    // A soldier's crosshair and arcs look for what his rounds will meet, though they are cast
    // while the craft show soldiers the bodies he walks against. Classic keeps them on those.
    if category == bfe_content::collision::mask::ORDNANCE && !static_only && world_ctx.space.as_deref().is_some_and(|s| s.drawn_hulls) {
        return crate::space::hulls_meet(world_ctx, crate::space::flight::HullMeets::Shots, |w| {
            cast_shown_in(w, world, origin, direction, far, CastBodies::All, category)
        });
    }
    let bodies = if static_only { CastBodies::Fixed } else { CastBodies::All };
    cast_shown_in(world_ctx, world, origin, direction, far, bodies, category)
}

enum CastBodies { Fixed, Approach([f64; 3]), Scenery, All }

/// A planning ray from a future step, with the doors that step would open.
pub(crate) fn cast_approach_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, direction: &Vector3, far: f64, feet: [f64; 3]) -> Option<CastHit> {
    cast_shown_in(world_ctx, world, origin, direction, far, CastBodies::Approach(feet), bfe_content::collision::mask::SOLDIER)
}

/// Ground a soldier can walk on now, including animated bridges but excluding vehicle hulls.
pub(crate) fn scenery_below(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, far: f64) -> Option<CastHit> {
    cast_shown_in(world_ctx, world, origin, &Vector3::new(0., -1., 0.), far, CastBodies::Scenery, bfe_content::collision::mask::SOLDIER)
}

fn cast_shown_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: &Vector3, direction: &Vector3, far: f64, bodies: CastBodies, category: u8) -> Option<CastHit> {
    let s = &mut world_ctx.collision.state;
    let ray = collision::Ray { ox: origin.x, oy: origin.y, oz: origin.z, dx: direction.x, dy: direction.y, dz: direction.z };
    let candidates = &mut world_ctx.collision.candidates;
    let enabled = &mut world_ctx.collision.enabled;
    let count = broad::world_candidates_near_into(s, world, &ray, far, -1, matches!(bodies, CastBodies::Fixed | CastBodies::Approach(_)), false, candidates);
    let flags = world_ctx.movement.flags_mut();
    for (i, flag) in enabled.iter_mut().enumerate().take(count) {
        let place = candidates[i] as usize;
        *flag = flags[place];
        if let CastBodies::Approach(feet) = bodies {
            if *flag != 0 && world_ctx.battle.ground_doors.as_ref().is_some_and(|doors| doors.opens_at(s.worlds[world].order[place], feet)) {
                *flag = 0;
            }
        } else if matches!(bodies, CastBodies::Scenery) {
            let body = &s.bodies[s.worlds[world].order[place] as usize];
            if body.moving && !body.prop { *flag = 0; }
        }
    }
    let (code, hit) = collision::world_cast_ray_masked(s, world, &ray, far, v8math::hypot(direction.x, direction.z), &candidates[..count], &enabled[..count], category);
    if code == MISS {
        None
    } else {
        Some(CastHit { point: Vector3::new(hit.px, hit.py, hit.pz), normal: Vector3::new(hit.nx, hit.ny, hit.nz), distance: hit.distance, terrain: code == TERRAIN })
    }
}

/// OrdnanceWorld.cast and castMoving use the same live collision tree as
/// soldier movement, including the shooter's ignored body and moving mask.
pub fn ordnance_cast_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: [f64; 3], direction: [f64; 3], far: f64, ignore: Option<crate::store::Ref<crate::gen::Body>>, static_only: bool, moving: bool) -> Option<crate::ordnance::world::Hit> {
    if !static_only && world_ctx.space.is_some() {
        return crate::space::hulls_meet(world_ctx, crate::space::flight::HullMeets::Shots, |w| {
            ordnance_cast_parts_in(&mut w.collision, &mut w.movement, &w.fleet, world, origin, direction, far, ignore, static_only, moving)
        });
    }
    ordnance_cast_parts_in(&mut world_ctx.collision, &mut world_ctx.movement, &world_ctx.fleet,
        world, origin, direction, far, ignore, static_only, moving)
}

/// The first crossing of a closed, outward-facing rock from within is an
/// exit. A fuse on the surface also must not shield itself. Keep testing
/// other rocks in either case, including when their bounds overlap.
fn asteroid_blocks_blast(s: &collision::State, body: &collision::Body, from: [f64; 3], to: [f64; 3], span: f64) -> bool {
    let [ox, oy, oz] = collision::apply_matrix4(&body.inverse, from);
    let d = collision::sub(collision::apply_matrix4(&body.inverse, to), [ox, oy, oz]);
    let length = collision::dot(d, d).sqrt();
    if length <= 0.0 { return false; }
    let [dx, dy, dz] = d.map(|x| x / length);
    let ray = collision::Ray { ox, oy, oz, dx, dy, dz };
    let Some(hit) = collision::tree_raycast_masked(s, body.tree, &ray, 0.0, length, bfe_content::collision::mask::ORDNANCE) else { return false };
    let distance = hit.distance * span / length;
    distance > 1e-6 && distance < span - 0.05
        && !(body.prop_closed && collision::dot(d, [hit.nx, hit.ny, hit.nz]) > 0.0)
}

/// Whether cover shields a point from an explosion: a fixed body or scripted
/// asteroid between `from` and `to` (both sides of their faces,
/// the last 5 cm forgiven), or the terrain as the 2004 game tests it
/// (collision::terrain_cuts_sight). Vehicles and soldiers never shield, nor
/// `ignore`, the body of the thing being hit.
pub fn blast_sight_blocked_in(world_ctx: &mut crate::world::owner::World, world: usize, from: [f64; 3], to: [f64; 3], ignore: Option<crate::store::Ref<crate::gen::Body>>) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let span = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if span < 1e-3 {
        return false;
    }
    let ignored = match ignore {
        Some(body) => match world_ctx.fleet.collision.as_ref() {
            Some(collision) if collision.body_reference(body.slot) == Some(body) => collision.kernel_slot(body.slot).map_or(-1, |slot| slot as i64),
            _ => -1,
        },
        None => -1,
    };
    let collision_owner = &mut world_ctx.collision;
    let s = &mut collision_owner.state;
    let ray = collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: d[0] / span, dy: d[1] / span, dz: d[2] / span };
    let candidates = &mut collision_owner.candidates;
    let enabled = &mut collision_owner.enabled;
    let rocks = &collision_owner.blast_asteroids;
    let count = broad::world_candidates_near_into(s, world, &ray, span, ignored, rocks.is_empty(), false, candidates);
    let flags = world_ctx.movement.flags_mut();
    for (i, flag) in enabled.iter_mut().enumerate().take(count) {
        let place = candidates[i] as usize;
        *flag = flags[place];
        if *flag == 0 || rocks.is_empty() { continue; }
        let kernel = s.worlds[world].order[place];
        let body = &s.bodies[kernel as usize];
        if !body.moving { continue; }
        // Keep moving ships and all other animated props out of the fixed cast.
        *flag = 0;
        if collision_owner.gathers.places[kernel as usize] != 0
            && rocks.binary_search(&kernel).is_ok()
            && asteroid_blocks_blast(s, body, from, to, span)
        {
            return true;
        }
    }
    let (_, hit) = collision::world_cast_fixed_ray_masked(s, world, &ray, span, &candidates[..count], &enabled[..count], bfe_content::collision::mask::ORDNANCE);
    if hit.is_some_and(|hit| hit.distance < span - 0.05) {
        return true;
    }
    collision::terrain_cuts_sight(s, world, from, to)
}

/// Cold spawn and publication callbacks already borrow their Store. Lend
/// disjoint physical owners to the same caster without acquiring a facade.
/// A straight ray against the fixed world (buildings, props and, unless `meshes_only`, the terrain), both sides of
/// every face, of the collision category `category`: the nearest surface's distance within `far`.
pub(crate) fn fixed_cast_in(world_ctx: &mut crate::world::owner::World, world: usize, origin: [f64; 3], direction: [f64; 3], far: f64,
    category: u8, meshes_only: bool) -> Option<f64> {
    let collision_owner = &mut world_ctx.collision;
    let s = &mut collision_owner.state;
    let ray = collision::Ray { ox: origin[0], oy: origin[1], oz: origin[2], dx: direction[0], dy: direction[1], dz: direction[2] };
    let candidates = &mut collision_owner.candidates;
    let enabled = &mut collision_owner.enabled;
    let count = broad::world_candidates_near_into(s, world, &ray, far, -1, true, false, candidates);
    let flags = world_ctx.movement.flags_mut();
    for (i, flag) in enabled.iter_mut().enumerate().take(count) { *flag = flags[candidates[i] as usize]; }
    if meshes_only {
        return collision::world_cast_fixed_ray_masked(s, world, &ray, far, &candidates[..count], &enabled[..count], category).1.map(|h| h.distance);
    }
    let (code, h) = collision::world_cast_ray_masked(s, world, &ray, far, v8math::hypot(direction[0], direction[2]), &candidates[..count], &enabled[..count], category);
    (code != MISS).then_some(h.distance)
}

pub(crate) fn ordnance_cast_parts_in(collision_owner: &mut collision::CollisionOwner,
    movement: &mut crate::movement::MovementOwner, fleet: &crate::vehicles::module::Fleet,
    world: usize, origin: [f64; 3], direction: [f64; 3], far: f64,
    ignore: Option<crate::store::Ref<crate::gen::Body>>, static_only: bool, moving: bool) -> Option<crate::ordnance::world::Hit> {
    cast_parts_masked_in(collision_owner, movement, fleet, world, origin, direction, far, ignore, static_only, moving,
        bfe_content::collision::mask::ORDNANCE)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cast_parts_masked_in(collision_owner: &mut collision::CollisionOwner,
    movement: &mut crate::movement::MovementOwner, fleet: &crate::vehicles::module::Fleet,
    world: usize, origin: [f64; 3], direction: [f64; 3], far: f64,
    ignore: Option<crate::store::Ref<crate::gen::Body>>, static_only: bool, moving: bool, mask: u8) -> Option<crate::ordnance::world::Hit> {
    let ignored = match ignore {
        Some(body)=>{
            let collision=fleet.collision.as_ref()?;
            if collision.body_reference(body.slot)!=Some(body) {return None;}
            collision.kernel_slot(body.slot)? as i64
        },
        None=>-1,
    };
    let s = &mut collision_owner.state;
    let ray = collision::Ray { ox: origin[0], oy: origin[1], oz: origin[2], dx: direction[0], dy: direction[1], dz: direction[2] };
    let candidates = &mut collision_owner.candidates;
    let enabled = &mut collision_owner.enabled;
    let count = broad::world_candidates_near_into(s, world, &ray, far, ignored, static_only, moving, candidates);
    let flags = movement.flags_mut();
    for (i, flag) in enabled.iter_mut().enumerate().take(count) { *flag = flags[candidates[i] as usize]; }
    // CollisionWorld.castMoving excludes terrain and fixed meshes as well as
    // fixed body candidates. Bolts already retained their static impact at
    // launch; treating it as a moving hit would overwrite its terrain surface.
    let (code, h) = if moving { collision::world_cast_moving_ray_masked(s, world, &ray, far, &candidates[..count], &enabled[..count], mask) }
        else { collision::world_cast_ray_masked(s, world, &ray, far, v8math::hypot(direction[0], direction[2]), &candidates[..count], &enabled[..count], mask) };
    if code == MISS {return None;}
    // A stale or unknown body identity is rejected rather than indexed.
    let body=if code >= 0 {Some(fleet.collision.as_ref()?.kernel_reference(code as usize)?)}else{None};
    Some(crate::ordnance::world::Hit {distance:h.distance,point:[h.px,h.py,h.pz],normal:[h.nx,h.ny,h.nz],terrain:code==TERRAIN,body})
}
