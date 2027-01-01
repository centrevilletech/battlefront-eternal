//! The world animations of a 2005 battle on the ground: the props its world
//! file animates (Utapau's fans, Naboo's hanging lamps, Kashyyyk's sea gate,
//! and on the maps without terrain, which the Space battlefield's runtime
//! steps, the Death Star's bridges and compactor walls, Mustafar's lava
//! platform and paddles, Tantive IV's engine turbines) and the groups that
//! move them. The groups on from the start play from the battle's first
//! tick; the others wait for the mission script's `PlayAnimation`,
//! `PauseAnimation` and `RewindAnimation`, served here for both runtimes.
//! Each tick places the props by the groups' clocks and moves their
//! collision bodies with them, so a soldier is blocked, pushed and carried
//! by a prop where it is drawn. The groups' clocks are part of the battle:
//! every client draws the props from them (`wire::world_anim` for a map with
//! terrain, the Space record's clocks for one without). A 2004 battle has
//! none.
use crate::space::world_anim::SpaceWorldAnims;
use crate::world::owner::World;

/// A map with terrain's world animations (a map without terrain keeps them in
/// its Space battlefield).
pub struct GroundAnims {
    pub(crate) anims: SpaceWorldAnims,
    /// A generated asteroid's live building id and its animation object.
    /// Neither index is necessarily the placement's source index.
    asteroids: Vec<(usize, usize)>,
}

/// A mission script's call on an animation group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationCall {
    Play,
    Pause,
    Rewind,
}

impl GroundAnims {
    /// The world animations of a battle, bound to its props' collision
    /// bodies; None when the map animates nothing that is placed.
    pub fn admit(
        battle: &bfe_content::battle::Battle,
        prop_kernels: &[(usize, u8, u32)],
        prop_local_bounds: &[(u32, crate::collision::spheres::Bounds)],
    ) -> Option<Box<Self>> {
        let (anims, _) = crate::space::build_space_world_anims(battle, prop_kernels, prop_local_bounds);
        if anims.is_empty() {
            return None;
        }
        let live = if crate::wire::world_anim::asteroids::count(battle) == 0 {
            Vec::new()
        } else {
            crate::world::admit::rows::props::live_sources(battle)
        };
        Some(Box::new(Self::bind(anims, &live)))
    }

    /// Bind by source placement once, including rocks with no collision mesh.
    /// Live building sources are in increasing placement order.
    pub fn bind(anims: SpaceWorldAnims, live: &[usize]) -> Self {
        let asteroids = anims.objects.iter().enumerate().filter_map(|(index, object)| {
            if !anims.has_asteroid_motion(index) {
                return None;
            }
            Some((live.binary_search(&object.prop_instance).ok()?, index))
        }).collect();
        Self { anims, asteroids }
    }

    pub fn animations(&self) -> &SpaceWorldAnims {
        &self.anims
    }

    /// Pose the ground view at the displayed tick, including replay seeks.
    pub fn pose_from_clocks(&mut self, clocks: &[(u16, u8, u32)], tick: f64) {
        self.anims.pose_from_clocks(clocks, tick);
    }

    /// Both damage queries and live models follow these same moving props.
    pub fn asteroid_poses(&self) -> impl ExactSizeIterator<Item = (usize, &[f64; 16])> {
        self.asteroids.iter().map(|&(id, index)| (id, &self.anims.objects[index].live_matrix))
    }
}

/// A mission's call by group name on `anims`; false for a name it has no group of.
fn call(anims: &mut SpaceWorldAnims, name: &str, call: AnimationCall) -> bool {
    match call {
        AnimationCall::Play => anims.script_play(name),
        AnimationCall::Pause => anims.script_pause(name),
        AnimationCall::Rewind => anims.script_rewind(name),
    }
}

impl World {
    /// The battle's world animation runtime: a map without terrain's Space
    /// battlefield's, else a map with terrain's own; None for a 2004 battle.
    pub(crate) fn world_anims(&self) -> Option<&SpaceWorldAnims> {
        match self.space.as_deref() {
            Some(space) => Some(&space.world_anims),
            None => self.battle.ground_anims.as_deref().map(|g| &g.anims),
        }
    }

    /// A mission's call on an animation group of the battle (the script's
    /// own, or one made from outside it by tools and tests); false without
    /// the group.
    pub fn world_animation_call(&mut self, name: &str, call_made: AnimationCall) -> bool {
        match self.space.as_deref_mut() {
            Some(space) => call(&mut space.world_anims, name, call_made),
            None => self.battle.ground_anims.as_deref_mut().is_some_and(|g| call(&mut g.anims, name, call_made)),
        }
    }

    /// Asks the mission to run its function `name` (taking no arguments) on
    /// the next rules tick, as the event that calls it would (Kashyyyk's
    /// `PlayAnimDown` when its gate panel dies): tools and tests. False for a
    /// battle without a mission script.
    pub fn mission_call(&mut self, name: &str) -> bool {
        let Some(rules) = crate::battle::f4_tail::event_rules_mut_in(&mut self.battle).and_then(|r| r.mission_mut()) else { return false };
        rules.host_mut().requested_calls.push(name.to_string());
        true
    }

    /// The battle's group clocks now, as [`SpaceWorldAnims::applied_clocks`]
    /// gives them; false (and `out` empty) for a battle without world animations.
    pub fn world_animation_clocks(&self, out: &mut Vec<(u16, u8, u32)>) -> bool {
        out.clear();
        let Some(anims) = self.world_anims() else { return false };
        anims.applied_clocks(anims.sim_tick, out);
        true
    }

    /// The battle's group names, in the map's group order.
    pub fn world_animation_groups(&self) -> Vec<String> {
        self.world_anims().map_or_else(Vec::new, |a| a.group_names().map(str::to_string).collect())
    }

    /// Each animated prop of the battle: its name, prop instance, place now
    /// and, when it has one, its first collision body's world box.
    pub fn world_animation_props(&self, mut visit: impl FnMut(&str, usize, &[f64; 16], Option<[f64; 6]>)) {
        let Some(anims) = self.world_anims() else { return };
        for object in &anims.objects {
            let body = object.bodies.iter().flatten().next()
                .and_then(|&(kernel, _)| self.collision.state.bodies.get(kernel as usize)).map(|body| body.bounds);
            visit(&object.name, object.prop_instance, &object.live_matrix, body);
        }
    }

    /// Each vehicle (the store's order): its index, class name, place, whether
    /// it hovers, and whether it walks (tools and tests).
    pub fn vehicle_places(&self, mut visit: impl FnMut(usize, &str, [f64; 3], bool, bool)) {
        for (index, (_, vehicle)) in self.sim.store.vehicle.iter().enumerate() {
            let name = String::from_utf16_lossy(self.sim.strings.units(vehicle.name));
            let hovers = !vehicle.flying && (vehicle.repulsor || vehicle.hover > 0.0);
            visit(index, &name, vehicle.position, hovers, !vehicle.flying && vehicle.walking);
        }
    }

    /// Stands vehicle `index` ([`Self::vehicle_places`]' order) at `at`, still
    /// and awake (tools and tests); false without it.
    pub fn place_vehicle(&mut self, index: usize, at: [f64; 3]) -> bool {
        let Some(r) = self.sim.store.vehicle.iter().nth(index).map(|(r, _)| r) else { return false };
        let Some(vehicle) = self.sim.store.vehicle.get_mut(r) else { return false };
        (vehicle.position, vehicle.previous, vehicle.velocity) = (at, at, [0.0; 3]);
        vehicle.sleeping = Some(false);
        crate::vehicles::module::f2::mark_in(&mut self.fleet, r);
        true
    }

    /// Places a landed deployed item at `at` upright on `+Y` (tools and tests).
    pub fn place_test_item(&mut self, at: [f64; 3]) -> Option<u32> {
        let item = crate::gen::Item {
            def: crate::store::DefId(0),
            mine: true,
            position: at,
            previous: at,
            velocity: [0.0; 3],
            yaw: 0.0,
            up: [0.0, 1.0, 0.0],
            landed: true,
            sinking: false,
            radius: 0.2,
            center: Some([0.0; 3]),
            turn: Some([0.0, 0.0, 0.0, 1.0]),
            owner: crate::gen::ItemOwner::Null,
            team: 0.0,
            age: 1.0,
            life: f64::INFINITY,
            health: f64::INFINITY,
            gone: None,
            carrier: None,
            carrier_life: 0.0,
            carried: [0.0; 3],
            carried_up: [0.0, 1.0, 0.0],
            carried_forward: [0.0, 0.0, 1.0],
        };
        let r = self.sim.store.item.insert(item);
        Some(r.slot)
    }

    /// The world position of a live deployed item in `slot`, if still present (tools and tests).
    pub fn item_position(&self, slot: u32) -> Option<[f64; 3]> {
        self.sim.store.item.at(slot)
            .map(|(_, item)| item)
            .filter(|i| i.gone != Some(true))
            .map(|i| i.position)
    }
}

impl crate::abi::context::Context {
    /// A local battle's world animation clocks at its current tick, as
    /// [`SpaceWorldAnims::applied_clocks`] gives them; `out` None for a
    /// battle with none. Keeps `out`'s storage.
    pub fn world_anim_clocks_into(&self, out: &mut Option<Vec<(u16, u8, u32)>>) -> Result<(), crate::abi::context::Error> {
        self.world(|w| match w.world_anims() {
            Some(anims) => {
                let clocks = out.get_or_insert_with(|| Vec::with_capacity(64));
                anims.applied_clocks(anims.sim_tick, clocks);
            }
            None => *out = None,
        })
    }
}

/// Where a point inside or over `bounds` (a prop's own frame) leaves it by the
/// nearest way: through a side, `reach` past it, or (when `top`) onto the top
/// at `top_y`, which wins a tie.
fn way_out(bounds: &crate::collision::spheres::Bounds, at: [f64; 3], reach: f64, top: bool, top_y: f64) -> [f64; 3] {
    let [min_x, _, min_z, max_x, _, max_z] = *bounds;
    let mut best = if top { (v8math::max(0.0, top_y - at[1]), [at[0], top_y, at[2]]) } else { (f64::INFINITY, at) };
    for (cost, to) in [
        (max_x + reach - at[0], [max_x + reach, at[1], at[2]]),
        (at[0] - (min_x - reach), [min_x - reach, at[1], at[2]]),
        (max_z + reach - at[2], [at[0], at[1], max_z + reach]),
        (at[2] - (min_z - reach), [at[0], at[1], min_z - reach]),
    ] {
        if cost < best.0 {
            best = (cost, to);
        }
    }
    best.1
}

fn inside(bounds: &crate::collision::spheres::Bounds, p: [f64; 3]) -> bool {
    (0..3).all(|k| p[k] > bounds[k] && p[k] < bounds[k + 3])
}

/// Three mutually orthogonal unit directions skewed from all world axes so
/// interior ray casts on closed meshes avoid grazing box edges.
const SKEW_DIRS: [[f64; 3]; 3] = [
    [6.0 / 7.0, 2.0 / 7.0, 3.0 / 7.0],
    [-3.0 / 7.0, 6.0 / 7.0, 2.0 / 7.0],
    [2.0 / 7.0, -3.0 / 7.0, 6.0 / 7.0],
];

/// True when `p` (in the body's local frame) lies inside the closed,
/// outward-oriented collision mesh `tree`: majority vote of 3 skew rays whose
/// nearest hit faces away from the ray origin (`dot(dir, n) > 0`).
fn point_inside_closed(
    s: &crate::collision::State,
    tree: usize,
    bounds: &crate::collision::spheres::Bounds,
    p: [f64; 3],
    diag: f64,
    category: u8,
) -> bool {
    if !inside(bounds, p) {
        return false;
    }
    let mut votes = 0u32;
    for d in SKEW_DIRS {
        let ray = crate::collision::Ray { ox: p[0], oy: p[1], oz: p[2], dx: d[0], dy: d[1], dz: d[2] };
        if let Some(hit) = crate::collision::tree_raycast_masked(s, tree, &ray, 1e-6, diag, category) {
            if hit.nx * d[0] + hit.ny * d[1] + hit.nz * d[2] > 0.0 {
                votes += 1;
            }
        }
    }
    votes >= 2
}

/// A sky dome can turn around the whole map. Leave a body already inside
/// that shell alone. A gate or sloped deck can cut through a body even
/// with its centre already inside. Keep pushing when a face touches the
/// sphere enclosing the body in the previous pose.
fn moved_onto(
    s: &crate::collision::State,
    tree: usize,
    bounds: &crate::collision::spheres::Bounds,
    was: [f64; 3],
    radius: f64,
    diag: f64,
    category: u8,
) -> bool {
    use crate::collision::spheres::{sphere_bounds, tree_overlaps};
    !point_inside_closed(s, tree, bounds, was, diag, category)
        || tree_overlaps(s, tree, &sphere_bounds(was, radius), was, radius * radius, category)
}

/// Distance from an interior point `start` along unit direction `dir` to the
/// exterior shell of a closed mesh (stepping through internal ribs if any).
fn ray_exit_dist(
    s: &crate::collision::State,
    tree: usize,
    bounds: &crate::collision::spheres::Bounds,
    start: [f64; 3],
    dir: [f64; 3],
    diag: f64,
    category: u8,
) -> Option<f64> {
    let mut cur = start;
    let mut total = 0.0;
    for _ in 0..8 {
        let ray = crate::collision::Ray { ox: cur[0], oy: cur[1], oz: cur[2], dx: dir[0], dy: dir[1], dz: dir[2] };
        let hit = crate::collision::tree_raycast_masked(s, tree, &ray, 1e-6, diag, category)?;
        total += hit.distance;
        let step = hit.distance + 1e-3;
        cur = [cur[0] + dir[0] * step, cur[1] + dir[1] * step, cur[2] + dir[2] * step];
        if hit.nx * dir[0] + hit.ny * dir[1] + hit.nz * dir[2] > 0.0
            && !point_inside_closed(s, tree, bounds, cur, diag, category)
        {
            return Some(total);
        }
    }
    None
}

/// Finds a local-space point inside a closed prop along the vertical column
/// `[anchor.y + y_lo, anchor.y + y_hi]`: tests `probes` first, then casts a
/// downward ray across the column so even a very thin closed slab straddled
/// between probe heights is caught.
#[allow(clippy::too_many_arguments)]
fn find_closed_probe(
    s: &crate::collision::State,
    tree: usize,
    bounds: &crate::collision::spheres::Bounds,
    anchor: [f64; 3],
    y_lo: f64,
    y_hi: f64,
    probes: &[f64],
    diag: f64,
    category: u8,
) -> Option<[f64; 3]> {
    for &h in probes {
        let probe = [anchor[0], anchor[1] + h, anchor[2]];
        if point_inside_closed(s, tree, bounds, probe, diag, category) {
            return Some(probe);
        }
    }
    let bot = anchor[1] + y_lo;
    let top = anchor[1] + y_hi;
    if top > bot && bot < bounds[4] && top > bounds[1]
        && anchor[0] > bounds[0] && anchor[0] < bounds[3]
        && anchor[2] > bounds[2] && anchor[2] < bounds[5]
    {
        let ray = crate::collision::Ray {
            ox: anchor[0], oy: top, oz: anchor[2],
            dx: 0.0, dy: -1.0, dz: 0.0,
        };
        if let Some(hit) = crate::collision::tree_raycast_masked(s, tree, &ray, 1e-6, top - bot, category) {
            if hit.ny > 0.5 {
                let probe = [anchor[0], hit.py - 0.02, anchor[2]];
                if point_inside_closed(s, tree, bounds, probe, diag, category) {
                    return Some(probe);
                }
            }
        }
    }
    None
}

/// Nearest way out of a closed, outward-oriented prop from inside `probe`,
/// returning `(new_anchor_local, lifted_to_deck)`. `+Y` (onto the deck) wins
/// ties when `allow_top` is true.
#[allow(clippy::too_many_arguments)]
fn exit_closed(
    s: &crate::collision::State,
    tree: usize,
    bounds: &crate::collision::spheres::Bounds,
    anchor: [f64; 3],
    probe: [f64; 3],
    radius: f64,
    allow_top: bool,
    top_margin: f64,
    diag: f64,
    category: u8,
) -> ([f64; 3], bool) {
    let mut best_cost = f64::INFINITY;
    let mut best_pos = anchor;
    let mut best_top = false;
    if allow_top {
        if let Some(d) = ray_exit_dist(s, tree, bounds, probe, [0.0, 1.0, 0.0], diag, category) {
            let top_y = probe[1] + d + top_margin;
            let cost = v8math::max(0.0, top_y - anchor[1]);
            best_cost = cost;
            best_pos = [anchor[0], top_y, anchor[2]];
            best_top = true;
        }
    }
    for dir in [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]] {
        if let Some(d) = ray_exit_dist(s, tree, bounds, probe, dir, diag, category) {
            let shift = d + radius + 0.05;
            if shift < best_cost {
                best_cost = shift;
                best_pos = [anchor[0] + dir[0] * shift, anchor[1], anchor[2] + dir[2] * shift];
                best_top = false;
            }
        }
    }
    if best_cost.is_finite() {
        (best_pos, best_top)
    } else {
        let out = way_out(bounds, anchor, radius + 0.05, allow_top, bounds[4] + top_margin);
        (out, allow_top && out[1] > anchor[1])
    }
}

/// When a moving prop sweeps upward past an entity (either an open shell like
/// Mustafar's catwalk or a thin closed bridge jumping more than its thickness
/// in one tick), finds the crossed floor point in local space.
fn swept_floor_rescue(
    s: &crate::collision::State,
    tree: usize,
    was_local: [f64; 3],
    now_local: [f64; 3],
    category: u8,
) -> Option<[f64; 3]> {
    if now_local[1] >= was_local[1] - 1e-4 || !now_local[1].is_finite() || !was_local[1].is_finite() {
        return None;
    }
    let start = [was_local[0], was_local[1] + 0.35, was_local[2]];
    let end = [now_local[0], now_local[1] - 0.05, now_local[2]];
    let (dx, dy, dz) = (end[0] - start[0], end[1] - start[1], end[2] - start[2]);
    let len = v8math::hypot3(dx, dy, dz);
    if len <= 1e-6 || !len.is_finite() {
        return None;
    }
    let ray = crate::collision::Ray {
        ox: start[0], oy: start[1], oz: start[2],
        dx: dx / len, dy: dy / len, dz: dz / len,
    };
    let hit = crate::collision::tree_raycast_masked(s, tree, &ray, 0.0, len, category)?;
    if hit.ny.abs() > 0.65 && hit.py <= was_local[1] + 0.25 && hit.py >= now_local[1] - 0.05 {
        Some([hit.px, hit.py, hit.pz])
    } else {
        None
    }
}

/// Orientation quaternion for a deployed item upright on `up`, facing `yaw`.
fn item_turn(up: [f64; 3], yaw: f64) -> [f64; 4] {
    let mut fwd = [v8math::sin(yaw), 0.0, v8math::cos(yaw)];
    let dot = fwd[0] * up[0] + fwd[1] * up[1] + fwd[2] * up[2];
    fwd = [fwd[0] - dot * up[0], fwd[1] - dot * up[1], fwd[2] - dot * up[2]];
    let mut flen = v8math::hypot3(fwd[0], fwd[1], fwd[2]);
    if flen < 1e-4 {
        fwd = [-up[2] * up[0], -up[2] * up[1], 1.0 - up[2] * up[2]];
        flen = v8math::hypot3(fwd[0], fwd[1], fwd[2]);
    }
    if flen > 0.0 {
        fwd = [fwd[0] / flen, fwd[1] / flen, fwd[2] / flen];
    }
    let mut right = [
        up[1] * fwd[2] - up[2] * fwd[1],
        up[2] * fwd[0] - up[0] * fwd[2],
        up[0] * fwd[1] - up[1] * fwd[0],
    ];
    let rlen = v8math::hypot3(right[0], right[1], right[2]);
    if rlen > 0.0 {
        right = [right[0] / rlen, right[1] / rlen, right[2] / rlen];
    }
    let mut m = three::Matrix4::default();
    m.make_basis(
        &three::Vector3::new(right[0], right[1], right[2]),
        &three::Vector3::new(up[0], up[1], up[2]),
        &three::Vector3::new(fwd[0], fwd[1], fwd[2]),
    );
    let mut q = three::Quaternion::default();
    q.set_from_rotation_matrix(&m);
    [q.x, q.y, q.z, q.w]
}

pub(crate) fn body_active(world: &World, kernel: u32) -> bool {
    let w_idx = crate::units::f3::try_collision_world_in(&world.units).unwrap_or(0);
    if let Some(scene) = world.collision.state.worlds.get(w_idx) {
        // Admission normally installs these in kernel order. Reserved
        // bodies can shift the position, so verify it before indexing.
        let index = kernel as usize;
        if scene.order.get(index) == Some(&kernel) {
            return world.movement.flags()[index] != 0;
        }
        if let Some(order) = scene.order.iter().position(|&slot| slot == kernel) {
            return world.movement.flags()[order] != 0;
        }
    }
    world.collision.body_enabled(kernel)
}

/// Both ends must miss the padded local X interval to skip a point. For an
/// affine inverse the homogeneous divisor is constant. Keep apply_matrix4's
/// operation order, including its final scale, even for a reflected or very
/// unevenly scaled prop. A projective or invalid inverse takes the full path.
fn outside_local_x<'a>(was: &'a [f64; 16], now: &'a [f64; 16]) -> impl Fn([f64; 3], f64, f64) -> bool + 'a {
    let scale = |m: &[f64; 16]| {
        (m[3] == 0. && m[7] == 0. && m[11] == 0. && m[15] != 0. && m.iter().all(|v| v.is_finite()))
            .then(|| 1. / m[15])
    };
    let scales = scale(was).zip(scale(now));
    move |[x, y, z]: [f64; 3], lo, hi| {
        let Some((prev_w, live_w)) = scales else { return false };
        let outside = |m: &[f64; 16], w: f64| {
            let local = (m[0] * x + m[4] * y + m[8] * z + m[12]) * w;
            local <= lo || local >= hi
        };
        outside(now, live_w) && outside(was, prev_w)
    }
}

/// After the tick's world animation step:
/// - wakes sleeping ground vehicles near moved props and puts ground vehicles
///   out of narrow rising walls/gates or wide jumping platforms;
/// - puts standing soldiers and droidekas out of closed props that jumped onto
///   them (onto the deck when nearest, else out the nearest side), but not
///   out of one that already stood about them, like a sky dome, and rescues
///   them onto floors that swept upward through their feet;
/// - carries landed deployed items resting on a moved prop and puts any other
///   item out of a jumping prop.
///
/// Nothing runs in a battle without world animations.
pub(crate) fn put_out_in(world: &mut World) {
    let anims = match (world.space.as_deref(), world.battle.ground_anims.as_deref()) {
        (Some(space), _) => &space.world_anims,
        (None, Some(ground)) => &ground.anims,
        (None, None) => return,
    };
    // Visit the existing bodies in placement order. A mission can move
    // hundreds of rocks at once, each with three large pose matrices.
    let moved = anims.objects.iter()
        .filter(|o| o.prev_matrix != o.live_matrix)
        .flat_map(|o| o.bodies.iter().flatten().map(move |&(kernel, bounds)| (o, kernel, bounds)));
    for (object, kernel, bounds) in moved {
        if !body_active(world, kernel) {
            continue;
        }
        let Some((tree, prop_closed)) = world
            .collision
            .state
            .bodies
            .get(kernel as usize)
            .map(|b| (b.tree, b.prop_closed))
        else {
            continue;
        };
        let prev_mat = three::Matrix4 { elements: object.prev_matrix };
        let live_mat = three::Matrix4 { elements: object.live_matrix };
        if prev_mat.determinant() == 0.0 || live_mat.determinant() == 0.0 {
            continue;
        }
        let mut prev_inverse = prev_mat;
        prev_inverse.invert();
        let (was, now, now_inverse) = (prev_inverse.elements, object.live_matrix, object.live_inverse);
        let outside_x = outside_local_x(&was, &now_inverse);
        let local = |m: &[f64; 16], p: [f64; 3]| crate::collision::apply_matrix4(m, p);
        let [min_x, min_y, min_z, max_x, max_y, max_z] = bounds;
        let wx = max_x - min_x;
        let wz = max_z - min_z;
        let diag = v8math::hypot3(wx, max_y - min_y, wz) + 4.0;

        // 1. Ground vehicles.
        for slot in 0..world.sim.store.vehicle.slots() {
            let Some((r, vehicle)) = world.sim.store.vehicle.at_mut(slot) else { continue };
            // A craft in flight meets a moving ship by its own flight rules.
            if vehicle.flying || !vehicle.alive {
                continue;
            }
            let reach = 0.5 * v8math::max(1.0, v8math::max(vehicle.size[0], vehicle.size[2]));
            let (lo_x, hi_x) = (min_x - reach - 1.5, max_x + reach + 1.5);
            if outside_x(vehicle.position, lo_x, hi_x) { continue; }
            let (v_min_y, v_max_y) = if vehicle.bounds_min[1].is_finite()
                && vehicle.bounds_max[1].is_finite()
                && vehicle.bounds_max[1] > vehicle.bounds_min[1]
            {
                (vehicle.bounds_min[1], vehicle.bounds_max[1])
            } else {
                (-0.5, v8math::max(1.0, vehicle.size[1]))
            };
            let hover_pad = v8math::max(0.0, vehicle.hover);
            let was_local = local(&was, vehicle.position);
            let now_local = local(&now_inverse, vehicle.position);
            let near_pad_y = (v_max_y - v_min_y) + hover_pad + 1.5;
            let near = |p: [f64; 3]| {
                p[0] > lo_x
                    && p[0] < hi_x
                    && p[2] > min_z - reach - 1.5
                    && p[2] < max_z + reach + 1.5
                    && p[1] > min_y - near_pad_y
                    && p[1] < max_y + near_pad_y
            };
            if near(now_local) || near(was_local) {
                if vehicle.sleeping == Some(true) {
                    vehicle.sleeping = Some(false);
                    crate::vehicles::module::f2::mark_in(&mut world.fleet, r);
                }
            } else {
                continue;
            }
            let horiz_over = now_local[0] > min_x - reach
                && now_local[0] < max_x + reach
                && now_local[2] > min_z - reach
                && now_local[2] < max_z + reach;
            let hull_bot = now_local[1] + v_min_y;
            let hull_top = now_local[1] + v_max_y;
            let wide_top = wx >= 2.0 * reach && wz >= 2.0 * reach;
            if !wide_top {
                // Narrow wall or gate: never balance a hull atop a thin blade
                // nor let the gate rise or jump through its belly.
                if (prop_closed || !inside(&bounds, was_local))
                    && horiz_over
                    && hull_bot < max_y + hover_pad + 0.25
                    && hull_top > min_y
                {
                    let out = local(&now, way_out(&bounds, now_local, reach + 0.15, false, 0.0));
                    vehicle.position = out;
                    vehicle.previous = out;
                    vehicle.velocity = [0.0; 3];
                    vehicle.sleeping = Some(false);
                    crate::vehicles::module::f2::mark_in(&mut world.fleet, r);
                }
            } else {
                let mut placed: Option<[f64; 3]> = None;
                if prop_closed {
                    let mid_y = 0.5 * (v_min_y + v_max_y);
                    if let Some(probe) = find_closed_probe(
                        &world.collision.state,
                        tree,
                        &bounds,
                        now_local,
                        v_min_y,
                        v_max_y,
                        &[0.0, v_min_y + 0.05, mid_y, v_max_y - 0.1],
                        diag,
                        bfe_content::collision::mask::VEHICLE,
                    ).filter(|_| moved_onto(&world.collision.state, tree, &bounds,
                        [was_local[0], was_local[1] + mid_y, was_local[2]], v8math::hypot3(reach, v_max_y - mid_y, reach),
                        diag, bfe_content::collision::mask::VEHICLE)) {
                        let (out_local, _) = exit_closed(
                            &world.collision.state,
                            tree,
                            &bounds,
                            now_local,
                            probe,
                            reach + 0.15,
                            true,
                            -v_min_y + hover_pad + 0.05,
                            diag,
                            bfe_content::collision::mask::VEHICLE,
                        );
                        placed = Some(local(&now, out_local));
                    }
                }
                if placed.is_none() {
                    let was_bot = [was_local[0], was_local[1] + v_min_y, was_local[2]];
                    let now_bot = [now_local[0], now_local[1] + v_min_y, now_local[2]];
                    if let Some(hit) = swept_floor_rescue(
                        &world.collision.state,
                        tree,
                        was_bot,
                        now_bot,
                        bfe_content::collision::mask::VEHICLE,
                    ) {
                        placed = Some(local(&now, [hit[0], hit[1] - v_min_y + hover_pad + 0.05, hit[2]]));
                    }
                }
                if let Some(out) = placed {
                    vehicle.position = out;
                    vehicle.previous = out;
                    vehicle.velocity = [0.0; 3];
                    vehicle.sleeping = Some(false);
                    crate::vehicles::module::f2::mark_in(&mut world.fleet, r);
                }
            }
        }

        // 2. Soldiers and droidekas on foot.
        const SOLDIER_RADIUS: f64 = 0.57;
        const HALF_HEIGHT: f64 = 1.65 / 2.;
        const SOLDIER_PROBES: [f64; 5] = [0.005, 0.18, 0.57, 1.15, 1.48];
        for slot in 0..world.sim.store.unit.slots() {
            let Some((r, unit)) = world.sim.store.unit.at_mut(slot) else { continue };
            if unit.removed || !unit.alive || unit.combat.dead || unit.seat.is_some() {
                continue;
            }
            let feet = match &unit.soldier {
                crate::gen::UnitBody::Soldier(s) => s.position,
                crate::gen::UnitBody::Droideka(d) => d.position,
            };
            if outside_x(feet, min_x - 1.5, max_x + 1.5) { continue; }
            let was_local = local(&was, feet);
            let now_local = local(&now_inverse, feet);
            let near = |p: [f64; 3]| {
                p[0] > min_x - 1.5
                    && p[0] < max_x + 1.5
                    && p[2] > min_z - 1.5
                    && p[2] < max_z + 1.5
                    && p[1] > min_y - 2.5
                    && p[1] < max_y + 2.5
            };
            if !near(now_local) && !near(was_local) {
                continue;
            }
            // A pilot or gunner meets the prop through the ship instead.
            // Only check seats for soldiers actually near this body.
            if world.space.as_ref().is_some_and(|space| {
                space.fighters.iter().filter(|f| f.alive)
                    .flat_map(|f| std::iter::once(f.pilot).chain(f.gunners)).flatten()
                    .any(|crew| world.sim.store.owner_snapshot.get(crew.owner).is_some_and(|s| s.source_unit == r))
            }) {
                continue;
            }
            let mut placed: Option<([f64; 3], bool)> = None;
            if prop_closed {
                if let Some(probe) = find_closed_probe(
                    &world.collision.state,
                    tree,
                    &bounds,
                    now_local,
                    0.0,
                    2. * HALF_HEIGHT,
                    &SOLDIER_PROBES,
                    diag,
                    bfe_content::collision::mask::SOLDIER,
                ).filter(|_| moved_onto(&world.collision.state, tree, &bounds,
                    [was_local[0], was_local[1] + HALF_HEIGHT, was_local[2]], v8math::hypot3(SOLDIER_RADIUS, HALF_HEIGHT, 0.),
                    diag, bfe_content::collision::mask::SOLDIER)) {
                    let (out_local, to_deck) = exit_closed(
                        &world.collision.state,
                        tree,
                        &bounds,
                        now_local,
                        probe,
                        SOLDIER_RADIUS,
                        true,
                        0.02,
                        diag,
                        bfe_content::collision::mask::SOLDIER,
                    );
                    placed = Some((local(&now, out_local), to_deck));
                }
            }
            if placed.is_none() {
                if let Some(hit) = swept_floor_rescue(
                    &world.collision.state,
                    tree,
                    was_local,
                    now_local,
                    bfe_content::collision::mask::SOLDIER,
                ) {
                    placed = Some((local(&now, [hit[0], hit[1] + 0.02, hit[2]]), true));
                }
            }
            if let Some((out, to_deck)) = placed {
                let jump_dist = v8math::hypot3(out[0] - feet[0], out[1] - feet[1], out[2] - feet[2]);
                match &mut unit.soldier {
                    crate::gen::UnitBody::Soldier(s) => {
                        s.position = out;
                        s.settled = out;
                        if jump_dist >= 0.5 {
                            s.previous = out;
                            s.velocity = [0.0; 3];
                        } else {
                            s.velocity[1] = v8math::max(s.velocity[1], 0.0);
                        }
                        if to_deck {
                            s.grounded = true;
                            s.air = None;
                        }
                    }
                    crate::gen::UnitBody::Droideka(d) => {
                        d.position = out;
                        d.settled = out;
                        if jump_dist >= 0.5 {
                            d.previous = out;
                            d.velocity = [0.0; 3];
                        } else {
                            d.velocity[1] = v8math::max(d.velocity[1], 0.0);
                        }
                        if to_deck {
                            d.grounded = true;
                        }
                    }
                }
            }
        }

        // 3. Deployed items (mines, bombs, dispensers): carry items resting on
        //    this prop and put any other item out of a jumping prop.
        for slot in 0..world.sim.store.item.slots() {
            let Some((_, item)) = world.sim.store.item.at_mut(slot) else { continue };
            if item.gone == Some(true) || item.carrier.is_some() {
                continue;
            }
            let pad = item.radius + 1.0;
            if outside_x(item.position, min_x - pad, max_x + pad) { continue; }
            let was_local = local(&was, item.position);
            let now_local = local(&now_inverse, item.position);
            let near = |p: [f64; 3]| {
                p[0] > min_x - pad
                    && p[0] < max_x + pad
                    && p[2] > min_z - pad
                    && p[2] < max_z + pad
                    && p[1] > min_y - pad
                    && p[1] < max_y + pad
            };
            if !near(was_local) && !near(now_local) {
                continue;
            }
            if item.landed && near(was_local) {
                let up_local = crate::collision::transform_direction(&was, item.up);
                let reach = v8math::max(0.35, item.radius + 0.25);
                let ray = crate::collision::Ray {
                    ox: was_local[0] + up_local[0] * 0.05,
                    oy: was_local[1] + up_local[1] * 0.05,
                    oz: was_local[2] + up_local[2] * 0.05,
                    dx: -up_local[0],
                    dy: -up_local[1],
                    dz: -up_local[2],
                };
                if crate::collision::tree_raycast_masked(
                    &world.collision.state,
                    tree,
                    &ray,
                    0.0,
                    reach,
                    bfe_content::collision::mask::ORDNANCE,
                )
                .is_some()
                {
                    let new_pos = local(&now, was_local);
                    let new_up = crate::collision::transform_direction(&now, up_local);
                    let fwd_local = crate::collision::transform_direction(
                        &was,
                        [v8math::sin(item.yaw), 0.0, v8math::cos(item.yaw)],
                    );
                    let new_fwd = crate::collision::transform_direction(&now, fwd_local);
                    item.previous = item.position;
                    item.position = new_pos;
                    item.up = new_up;
                    item.yaw = v8math::atan2(new_fwd[0], new_fwd[2]);
                    if item.turn.is_some() {
                        item.turn = Some(item_turn(new_up, item.yaw));
                    }
                    continue;
                }
            }
            let margin = item.radius * 0.3 + 0.02;
            let mut placed: Option<[f64; 3]> = None;
            if prop_closed
                && point_inside_closed(
                    &world.collision.state,
                    tree,
                    &bounds,
                    now_local,
                    diag,
                    bfe_content::collision::mask::ORDNANCE,
                )
                && moved_onto(&world.collision.state, tree, &bounds, was_local, item.radius,
                    diag, bfe_content::collision::mask::ORDNANCE)
            {
                let (out_local, _) = exit_closed(
                    &world.collision.state,
                    tree,
                    &bounds,
                    now_local,
                    now_local,
                    item.radius,
                    true,
                    margin,
                    diag,
                    bfe_content::collision::mask::ORDNANCE,
                );
                placed = Some(local(&now, out_local));
            } else if let Some(hit) = swept_floor_rescue(
                &world.collision.state,
                tree,
                was_local,
                now_local,
                bfe_content::collision::mask::ORDNANCE,
            ) {
                placed = Some(local(&now, [hit[0], hit[1] + margin, hit[2]]));
            }
            if let Some(out) = placed {
                item.position = out;
                item.previous = out;
                item.velocity = [0.0; 3];
            }
        }

        // 4. Unattached grenades (e.g. a non-sticky grenade caught by a jumping
        //    platform): lift onto the deck or put out of a closed prop.
        for slot in 0..world.sim.store.grenade.slots() {
            let Some((r, g)) = world.sim.store.grenade.at_mut(slot) else { continue };
            if g.gone == Some(true) || world.ordnance.is_grenade_attached(r) {
                continue;
            }
            let pad = 1.0;
            if outside_x(g.position, min_x - pad, max_x + pad) { continue; }
            let was_local = local(&was, g.position);
            let now_local = local(&now_inverse, g.position);
            let near = |p: [f64; 3]| {
                p[0] > min_x - pad
                    && p[0] < max_x + pad
                    && p[2] > min_z - pad
                    && p[2] < max_z + pad
                    && p[1] > min_y - pad
                    && p[1] < max_y + pad
            };
            if !near(was_local) && !near(now_local) {
                continue;
            }
            let margin = 0.1;
            let mut placed: Option<[f64; 3]> = None;
            if prop_closed
                && point_inside_closed(
                    &world.collision.state,
                    tree,
                    &bounds,
                    now_local,
                    diag,
                    bfe_content::collision::mask::ORDNANCE,
                )
                && moved_onto(&world.collision.state, tree, &bounds, was_local, 0.1,
                    diag, bfe_content::collision::mask::ORDNANCE)
            {
                let (out_local, _) = exit_closed(
                    &world.collision.state,
                    tree,
                    &bounds,
                    now_local,
                    now_local,
                    0.1,
                    true,
                    margin,
                    diag,
                    bfe_content::collision::mask::ORDNANCE,
                );
                placed = Some(local(&now, out_local));
            } else if let Some(hit) = swept_floor_rescue(
                &world.collision.state,
                tree,
                was_local,
                now_local,
                bfe_content::collision::mask::ORDNANCE,
            ) {
                placed = Some(local(&now, [hit[0], hit[1] + margin, hit[2]]));
            }
            if let Some(out) = placed {
                g.position = out;
                g.previous = out;
                g.velocity = [0.0; 3];
            }
        }
    }
}

/// The tick's world animation step of a 2005 battle on a map with terrain;
/// nothing for any other (a map without terrain steps its own in its Space
/// battlefield).
pub(crate) fn step_in(world: &mut World, dt: f64) {
    let Some(mut ground) = world.battle.ground_anims.take() else { return };
    ground.anims.step(dt, &mut world.collision.state);
    // Collision is already at this tick. Blasts and melee consult the live
    // building matrix independently, including for rocks without bodies.
    if crate::units::f3::active_in(&world.units) {
        for (id, matrix) in ground.asteroid_poses() {
            crate::units::f3_props::set_building_matrix_in(world, id, *matrix);
        }
    }
    world.battle.ground_anims = Some(ground);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::world_anim::AnimatedObject;
    use bfe_content::world_anim::{WorldAnimBinding, WorldAnimClip, WorldAnimGroup, WorldAnimKey, WorldAnimations};
    use three::Matrix4;

    fn key(time: f64, y: f64) -> WorldAnimKey {
        WorldAnimKey { time, value: [0.0, y, 0.0], kind: 1, tangents: [0.0; 6] }
    }
    fn group(name: &str, clip: &str) -> WorldAnimGroup {
        WorldAnimGroup { name: name.into(), default_on: false, stop_when_controlled: false, disable_hierarchies: false,
            bindings: vec![WorldAnimBinding { clip: clip.into(), object: "lavatrap".into() }] }
    }
    fn still() -> Vec<WorldAnimKey> { vec![WorldAnimKey { time: 0.0, value: [0.0; 3], kind: 1, tangents: [0.0; 6] }] }

    /// Mustafar's lava platform as its world file has it: `lava_bridge_raise`
    /// lifts it 7 m over 4 s, `lava_bridge_drop` lowers it over 3 s, both
    /// binding the one platform; the mission plays one after pausing the other.
    pub(super) fn platform() -> SpaceWorldAnims {
        let anims = WorldAnimations {
            clips: vec![
                WorldAnimClip { name: "bridge_raise".into(), duration: 4.0, looping: false, local_translation: false,
                    positions: vec![key(0.0, -7.0), key(4.0, 0.0)], rotations: still() },
                WorldAnimClip { name: "bridge_drop".into(), duration: 3.0, looping: false, local_translation: false,
                    positions: vec![key(0.0, 0.0), key(3.0, -7.0)], rotations: still() },
            ],
            groups: vec![group("lava_bridge_raise", "bridge_raise"), group("lava_bridge_drop", "bridge_drop")],
            hierarchies: vec![],
        };
        let id = Matrix4::default().elements;
        let object = AnimatedObject { name: "LavaTrap".into(), prop_instance: 0, base_matrix: id, base_inverse: id,
            prev_matrix: id, live_matrix: id, live_inverse: id, bodies: [None; 3] };
        SpaceWorldAnims::build(&anims, vec![object])
    }

    fn height(anims: &SpaceWorldAnims) -> f64 { anims.live_matrix_of("lavatrap").unwrap()[13] }

    #[test]
    fn local_x_rejection_matches_both_full_transforms_at_strict_edges() {
        let id = Matrix4::default().elements;
        let mut reflected = Matrix4::default();
        reflected.make_scale(-0.125, 8., 3.);
        reflected.elements[4] = 0.35;
        reflected.elements[8] = -0.71;
        reflected.elements[12] = 64.;
        reflected.invert();
        let mut scaled = id;
        scaled[15] = 1.0_f64.next_up();
        for (a, b) in [(id, reflected.elements), (reflected.elements, id), (scaled, scaled)] {
            let outside = outside_local_x(&a, &b);
            for p in [[1., 0., 0.], [-1., 0., 0.], [64., 0., 0.], [-33., 7.5, 2.], [3e12, 2e11, -0.75]] {
                let x = crate::collision::apply_matrix4(&a, p)[0];
                let y = crate::collision::apply_matrix4(&b, p)[0];
                for (lo, hi) in [(x.next_down(), x.next_up()), (x, x + 1.), (x - 1., x), (-1., 1.)] {
                    assert_eq!(outside(p, lo, hi), !(lo < x && x < hi || lo < y && y < hi));
                }
            }
        }
        for (i, value) in [(3, 1.), (7, -0.5), (11, 1.), (15, 0.), (12, f64::NAN), (0, f64::INFINITY)] {
            let mut invalid = id;
            invalid[i] = value;
            assert!(!outside_local_x(&id, &invalid)([100.; 3], -1., 1.));
            assert!(!outside_local_x(&invalid, &id)([100.; 3], -1., 1.));
        }
    }

    #[test]
    fn ground_asteroids_move_collision_and_blast_targets_together() {
        use crate::combat::impacts::{BlastPacket, HitPacket};
        use crate::space::tests::{add_synthetic_box, add_synthetic_building, make_synthetic_f3_world};
        use crate::units::{f3, f3_props};
        let (mut world, scene) = make_synthetic_f3_world();
        let (body, kernel) = add_synthetic_box(&mut world, scene, [-2.; 3], [2.; 3], true);
        world.collision.state.bodies[kernel as usize].moving = true;
        add_synthetic_building(&mut world, 0, 2., 100., [-100., 0., 0.], [None; 3], false);
        add_synthetic_building(&mut world, 1, 2., 100., [0.; 3], [Some(body), None, None], false);
        add_synthetic_building(&mut world, 2, 2., 100., [0.; 3], [None; 3], false);
        let id = Matrix4::default().elements;
        let object = |source| AnimatedObject {
            name: format!("prop{source}"), prop_instance: source, base_matrix: id, base_inverse: id,
            prev_matrix: id, live_matrix: id, live_inverse: id, bodies: [None; 3],
        };
        let mut rock = object(25);
        rock.bodies[0] = Some((kernel, [-2., -2., -2., 2., 2., 2.]));
        // An ordinary building, an unbound prop and two rocks. The second
        // rock has a damage volume but no triangle body.
        let anims = SpaceWorldAnims::build_with_asteroids(
            &WorldAnimations::default(), vec![object(4), object(7), rock, object(26)],
            &[(2, [90., 0., 0., 0., 1., 0.]), (3, [-30., 0., 0., 0., 0., 0.])],
        );
        world.battle.ground_anims = Some(Box::new(GroundAnims::bind(anims, &[4, 25, 26])));
        for _ in 0..60 {
            step_in(&mut world, 1. / 60.);
        }
        // Ground movement also runs in space for soldiers outside a ship.
        // Visiting moving rocks must not build another copy of the field.
        use crate::gen::{Soldier, Unit, UnitBody, Vehicle};
        let far = [1000.; 3];
        let soldier = Soldier { position: far, ..Default::default() };
        world.sim.store.unit.insert(Unit { alive: true, soldier: UnitBody::Soldier(soldier), ..Default::default() });
        world.sim.store.vehicle.insert(Vehicle { alive: true, position: far, ..Default::default() });
        world.place_test_item(far).unwrap();
        use crate::ai::owned::tests::phase::{ALLOCATIONS, COUNTING};
        ALLOCATIONS.set(0);
        COUNTING.set(true);
        put_out_in(&mut world);
        COUNTING.set(false);
        assert_eq!(ALLOCATIONS.get(), 0);
        assert_eq!(world.collision.state.bodies[kernel as usize].matrix[12], 90.);
        assert_eq!(f3_props::melee_facts_in(&mut world, 0).position.x, -100.);
        assert_eq!(f3_props::melee_facts_in(&mut world, 1).position.x, 90.);
        assert_eq!(f3_props::melee_facts_in(&mut world, 2).position.x, -30.);
        let packet = BlastPacket {
            hit: HitPacket { damage: 25., shield: 1., scales: [1.; 5] },
            inner: 3., outer: 5., push: 0., push_inner: 0., push_outer: 0., hurt_owner: true, push_dead_only: true,
        };
        let blast = |world: &mut World, x| f3::with_services_in(world, |w, s| {
            f3_props::blast_in(w, packet, three::Vector3::new(x, 0., 0.), crate::gen::OrdnanceOwner::Null, s.unwrap());
        });
        let health = |world: &World, id| f3_props::building_core_in(world, id).unwrap().2;
        blast(&mut world, 0.);
        assert_eq!((health(&world, 1), health(&world, 2)), (100., 100.));
        blast(&mut world, 90.);
        assert_eq!((health(&world, 1), health(&world, 2)), (75., 100.));
        blast(&mut world, -30.);
        assert_eq!((health(&world, 1), health(&world, 2)), (75., 75.));
    }

    #[test]
    fn the_mission_raises_and_drops_the_platform_and_the_playing_group_places_it() {
        let mut anims = platform();
        let mut collision = crate::collision::CollisionOwner::new();
        // Nothing plays until the mission says so: the platform stands where it was placed.
        for _ in 0..30 { anims.step(1.0 / 60.0, &mut collision.state); }
        assert_eq!(height(&anims), 0.0);
        // Mustafar's PlayAnimRise, names spelt as the script spells them.
        assert!(call(&mut anims, "LAVA_BRIDGE_DROP", AnimationCall::Pause));
        assert!(call(&mut anims, "lava_bridge_raise", AnimationCall::Rewind));
        assert!(call(&mut anims, "lava_bridge_raise", AnimationCall::Play));
        assert!(!call(&mut anims, "no_such_group", AnimationCall::Play));
        for _ in 0..120 { anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&anims) - -3.5).abs() < 1e-9, "half way up after 2 s: {}", height(&anims));
        for _ in 0..300 { anims.step(1.0 / 60.0, &mut collision.state); }
        assert!(height(&anims).abs() < 1e-9, "risen and held at the top");
        // PlayAnimDrop: the drop group plays, so it places the platform
        // although the paused raise group still binds it.
        call(&mut anims, "lava_bridge_raise", AnimationCall::Pause);
        call(&mut anims, "lava_bridge_drop", AnimationCall::Rewind);
        call(&mut anims, "lava_bridge_drop", AnimationCall::Play);
        for _ in 0..90 { anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&anims) - -3.5).abs() < 1e-9, "half way down after 1.5 s");
        for _ in 0..200 { anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&anims) - -7.0).abs() < 1e-9, "dropped and held at the bottom");
    }

    #[test]
    fn a_client_places_the_props_from_the_clocks_alone_at_any_tick() {
        // The server's runtime, stepped through the mission's calls, and a
        // client's, built cold from the same data, which knows only the
        // clocks the server sends at one tick (a client joining then).
        let mut server = platform();
        let mut collision = crate::collision::CollisionOwner::new();
        let mut clocks = Vec::new();
        for tick in 1..=900u32 {
            server.step(1.0 / 60.0, &mut collision.state);
            if tick == 200 {
                server.script_pause("lava_bridge_drop");
                server.script_rewind("lava_bridge_raise");
                server.script_play("lava_bridge_raise");
            }
            if tick == 500 {
                server.script_pause("lava_bridge_raise");
                server.script_rewind("lava_bridge_drop");
                server.script_play("lava_bridge_drop");
            }
            // A call takes effect on the next tick's step: the clocks of the
            // calls' own tick are compared one tick on.
            if tick % 50 == 7 || tick == 201 || tick == 501 {
                server.applied_clocks(tick, &mut clocks);
                let mut client = platform();
                client.pose_from_clocks(&clocks, f64::from(tick));
                assert_eq!(client.live_matrix_of("lavatrap"), server.live_matrix_of("lavatrap"), "tick {tick}");
            }
        }
        // The Space record's clocks (a map without terrain) say the same.
        let record: Vec<(u8, u32)> = (0..2).map(|g| server.group_clock(g, 900).unwrap()).collect();
        let mut converted = Vec::new();
        SpaceWorldAnims::clocks_from_space_record(&record, &mut converted);
        assert_eq!(converted, clocks);
        // Between ticks a client draws a place between the two.
        server.applied_clocks(900, &mut clocks);
        let mut client = platform();
        client.pose_from_clocks(&[(1, 1, 500)], 501.5);
        let mid = height(&client);
        client.pose_from_clocks(&[(1, 1, 500)], 501.0);
        let before = height(&client);
        client.pose_from_clocks(&[(1, 1, 500)], 502.0);
        assert!(before > mid && mid > height(&client));
        // A battle whose server sends no clocks: the groups on from the start, none here.
        let mut defaults = vec![(9, 9, 9)];
        platform().default_clocks(&mut defaults);
        assert!(defaults.is_empty());
    }

    // The game's rule: a paused group places nothing more, so an object
    // stands where the group that placed it last left it, whatever the
    // groups' order; a paused group rewound stays where it stood until it
    // plays; one paused before it ever placed anything places nothing. A
    // client joining at any of these ticks places it the same from the
    // clocks.
    #[test]
    fn an_object_stands_where_the_group_that_placed_it_last_left_it() {
        let mut server = platform();
        let mut collision = crate::collision::CollisionOwner::new();
        let mut clocks = Vec::new();
        let mut tick = 0u32;
        let mut run = |server: &mut SpaceWorldAnims, ticks: u32| {
            for _ in 0..ticks {
                tick += 1;
                server.step(1.0 / 60.0, &mut collision.state);
                server.applied_clocks(tick, &mut clocks);
                let mut client = platform();
                client.pose_from_clocks(&clocks, f64::from(tick));
                assert_eq!(client.live_matrix_of("lavatrap"), server.live_matrix_of("lavatrap"), "tick {tick}");
            }
        };
        // Played and paused before any tick: it never placed the platform.
        call(&mut server, "lava_bridge_raise", AnimationCall::Play);
        call(&mut server, "lava_bridge_raise", AnimationCall::Pause);
        run(&mut server, 10);
        assert_eq!(height(&server), 0.0, "a group paused before it played placed the platform");
        // The drop (the later group) lowers it all the way and pauses ...
        call(&mut server, "lava_bridge_drop", AnimationCall::Play);
        run(&mut server, 200);
        call(&mut server, "lava_bridge_drop", AnimationCall::Pause);
        assert!((height(&server) - -7.0).abs() < 1e-9);
        // ... then the raise (the earlier group) lifts it half way and pauses.
        call(&mut server, "lava_bridge_raise", AnimationCall::Rewind);
        call(&mut server, "lava_bridge_raise", AnimationCall::Play);
        run(&mut server, 120);
        call(&mut server, "lava_bridge_raise", AnimationCall::Pause);
        run(&mut server, 30);
        assert!((height(&server) - -3.5).abs() < 1e-9, "both paused: the raise placed it last, {}", height(&server));
        // Rewinding the paused raise moves nothing until it plays again.
        call(&mut server, "lava_bridge_raise", AnimationCall::Rewind);
        run(&mut server, 30);
        assert!((height(&server) - -3.5).abs() < 1e-9, "a paused group rewound moved the platform");
        call(&mut server, "lava_bridge_raise", AnimationCall::Play);
        run(&mut server, 1);
        assert!(height(&server) < -6.9, "played again from its start");
    }

    // A client of a map without terrain hears a group the mission rewound and
    // played on the very tick it hears it: the tick before stands at the
    // clip's start too, not at its end.
    #[test]
    fn a_group_heard_on_its_starting_tick_stands_at_its_start_the_tick_before() {
        let mut client = platform();
        client.sync_from_clocks(&[(1, 500), (0, 0)], 500, None);
        let (before, now) = client.transform_pair_for_instance(0).unwrap();
        assert_eq!(now[13], -7.0, "the raise starts 7 m down");
        assert_eq!(before[13], -7.0, "the tick before stood at the clip's end");
    }
}

#[cfg(test)]
mod call_tests {
    use super::tests::platform;
    use super::*;

    // A mission calling every tick (a timer, an event firing again): Play on
    // a playing group plays on, Pause on a paused one keeps it, Rewind on a
    // paused one moves nothing; the platform rises as from one call.
    #[test]
    fn a_mission_calling_every_tick_moves_the_props_as_one_call_does() {
        let (mut once, mut spam) = (platform(), platform());
        let mut collision = crate::collision::CollisionOwner::new();
        call(&mut once, "lava_bridge_raise", AnimationCall::Play);
        for tick in 0..300 {
            call(&mut spam, "lava_bridge_raise", AnimationCall::Play);
            if tick > 200 {
                call(&mut spam, "lava_bridge_drop", AnimationCall::Pause);
            }
            once.step(1.0 / 60.0, &mut collision.state);
            spam.step(1.0 / 60.0, &mut collision.state);
            assert_eq!(once.live_matrix_of("lavatrap"), spam.live_matrix_of("lavatrap"), "tick {tick}");
        }
        call(&mut once, "lava_bridge_raise", AnimationCall::Pause);
        call(&mut spam, "lava_bridge_raise", AnimationCall::Pause);
        for _ in 0..60 {
            call(&mut spam, "lava_bridge_raise", AnimationCall::Pause);
            call(&mut spam, "lava_bridge_raise", AnimationCall::Rewind);
            once.step(1.0 / 60.0, &mut collision.state);
            spam.step(1.0 / 60.0, &mut collision.state);
            assert_eq!(once.live_matrix_of("lavatrap"), spam.live_matrix_of("lavatrap"));
        }
    }

    // A battle with no world animations (a 2004 battle, a world not yet
    // admitted, as a ScriptInit call meets it) answers every call false and
    // has no clocks.
    #[test]
    fn a_battle_without_world_animations_answers_every_call_false() {
        let mut world = World::new();
        for made in [AnimationCall::Play, AnimationCall::Pause, AnimationCall::Rewind] {
            assert!(!world.world_animation_call("lava_bridge_raise", made));
        }
        let mut clocks = vec![(1, 1, 1)];
        assert!(!world.world_animation_clocks(&mut clocks));
        assert!(clocks.is_empty() && world.world_animation_groups().is_empty());
        world.battle.ground_anims = Some(Box::new(GroundAnims::bind(platform(), &[])));
        assert!(world.world_animation_call("LAVA_BRIDGE_RAISE", AnimationCall::Play));
        assert!(!world.world_animation_call("no_such_group", AnimationCall::Play));
        // Played, not yet stepped: nothing placed, nothing published yet.
        assert!(world.world_animation_clocks(&mut clocks) && clocks.is_empty());
    }

    #[test]
    fn jumping_prop_puts_soldiers_droidekas_vehicles_and_items_out_and_carries_items() {
        use crate::collision::Body;
        use crate::gen::{Droideka, Soldier, Unit, UnitBody, Vehicle};
        use crate::space::world_anim::AnimatedObject;
        use bfe_content::bvh::{build as build_bvh, Positions};
        use bfe_content::install::CollisionKernel;
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimClip, WorldAnimGroup, WorldAnimKey, WorldAnimations};
        use three::Matrix4;

        let make_box_mesh = |lo: [f32; 3], hi: [f32; 3]| -> (Vec<f32>, Vec<u32>) {
            let pos = vec![
                lo[0], lo[1], lo[2], hi[0], lo[1], lo[2], hi[0], hi[1], lo[2], lo[0], hi[1], lo[2],
                lo[0], lo[1], hi[2], hi[0], lo[1], hi[2], hi[0], hi[1], hi[2], lo[0], hi[1], hi[2],
            ];
            let idx = vec![
                0, 2, 1, 0, 3, 2,
                4, 5, 6, 4, 6, 7,
                0, 1, 5, 0, 5, 4,
                2, 7, 6, 2, 3, 7,
                0, 4, 7, 0, 7, 3,
                1, 2, 6, 1, 6, 5,
            ];
            (pos, idx)
        };
        let setup_world = |pos: &[f32], idx: &[u32], lo: [f64; 3], hi: [f64; 3], from: [f64; 3], to: [f64; 3]| -> Box<World> {
            let mut world = World::new();
            let empty_pos = world.collision.positions(&[]);
            let empty_bvh = build_bvh(Positions::F32(&[]), &[]);
            let empty_tree = world.collision.tree(empty_pos, &[], &empty_bvh);
            let wid = world.collision.world_new(empty_tree, -1, -1);
            let p_id = world.collision.positions(pos);
            let bvh = build_bvh(Positions::F32(pos), idx);
            let tree = world.collision.tree(p_id, idx, &bvh);
            let closed = crate::collision::mesh_is_closed_outward(pos, idx);
            let id = Matrix4::default().elements;
            let body = world.collision.state.bodies.len() as u32;
            let local_bounds = [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]];
            world.collision.state.bodies.push(Body {
                tree: tree as usize,
                moving: true,
                prop: true,
                prop_closed: closed,
                offset: 16777216.0,
                bounds: local_bounds,
                matrix: id,
                inverse: id,
            });
            world.collision.state.worlds[wid as usize].order.push(body);
            world.collision.state.worlds[wid as usize].version += 1;
            world.collision.enable_body(body, true);
            world.movement.flags_mut()[0] = 1;
            let clip = WorldAnimClip {
                name: "jump".into(),
                duration: 1.0,
                looping: false,
                local_translation: false,
                positions: vec![
                    WorldAnimKey { time: 0.0, value: from, kind: 1, tangents: [0.0; 6] },
                    WorldAnimKey { time: 1.0, value: to, kind: 1, tangents: [0.0; 6] },
                ],
                rotations: vec![WorldAnimKey { time: 0.0, value: [0.0; 3], kind: 1, tangents: [0.0; 6] }],
            };
            let anims = WorldAnimations {
                clips: vec![clip],
                groups: vec![WorldAnimGroup {
                    name: "move".into(),
                    default_on: false,
                    stop_when_controlled: false,
                    disable_hierarchies: false,
                    bindings: vec![WorldAnimBinding { clip: "jump".into(), object: "prop".into() }],
                }],
                hierarchies: vec![],
            };
            let obj = AnimatedObject {
                name: "prop".into(),
                prop_instance: 0,
                base_matrix: id,
                base_inverse: id,
                prev_matrix: id,
                live_matrix: id,
                live_inverse: id,
                bodies: [Some((body, local_bounds)), None, None],
            };
            world.battle.ground_anims = Some(Box::new(GroundAnims::bind(SpaceWorldAnims::build(&anims, vec![obj]), &[])));
            world
        };
        let add_soldier = |world: &mut World, pos: [f64; 3]| {
            let mut s = Soldier::default();
            (s.position, s.previous, s.settled) = (pos, pos, pos);
            world.sim.store.unit.insert(Unit { alive: true, soldier: UnitBody::Soldier(s), ..Default::default() })
        };
        let add_droideka = |world: &mut World, pos: [f64; 3]| {
            let mut d = Droideka::default();
            (d.position, d.previous, d.settled) = (pos, pos, pos);
            world.sim.store.unit.insert(Unit { alive: true, soldier: UnitBody::Droideka(d), ..Default::default() })
        };
        let jump_prop = |world: &mut World, to: [f64; 3]| {
            let g = world.battle.ground_anims.as_mut().unwrap();
            let obj = &mut g.anims.objects[0];
            obj.prev_matrix = obj.live_matrix;
            let mut m = Matrix4::default();
            m.elements[12] = to[0];
            m.elements[13] = to[1];
            m.elements[14] = to[2];
            let mut inv = m;
            inv.invert();
            obj.live_matrix = m.elements;
            obj.live_inverse = inv.elements;
            let b = &mut world.collision.state.bodies[0];
            b.matrix = obj.live_matrix;
            b.inverse = obj.live_inverse;
            b.bounds = crate::collision::spheres::box_apply_matrix4(&obj.bodies[0].unwrap().1, &obj.live_matrix);
            put_out_in(world);
        };

        // 1. Thin closed bridge (6 x 0.34 x 6 m) jumps horizontally onto a
        //    soldier, droideka, vehicle and deployed item: deck is nearest, so
        //    all four land cleanly on top (y >= 0.0).
        let (bpos, bidx) = make_box_mesh([-3.0, -0.34, -3.0], [3.0, 0.0, 3.0]);
        let mut w1 = setup_world(&bpos, &bidx, [-3.0, -0.34, -3.0], [3.0, 0.0, 3.0], [-10.0, 0.0, 0.0], [0.0; 3]);
        jump_prop(&mut w1, [-10.0, 0.0, 0.0]);
        let s_ref = add_soldier(&mut w1, [0.0, -0.20, 0.0]);
        let d_ref = add_droideka(&mut w1, [1.0, -0.20, 0.0]);
        let mut v = Vehicle::default();
        v.alive = true;
        v.position = [-1.0, -0.15, 0.0];
        v.previous = v.position;
        v.size = [2.0, 1.5, 2.0];
        v.bounds_min = [-1.0, -0.5, -1.0];
        v.bounds_max = [1.0, 1.0, 1.0];
        v.hover = 0.5;
        let v_ref = w1.sim.store.vehicle.insert(v);
        // A sleeping hull wakes within its half-width plus 1.5 on either
        // side of the jump, but stays asleep exactly at the outer limit.
        let sleeper = |x| Vehicle { alive: true, sleeping: Some(true), size: [4.; 3],
            position: [x, 0., 0.], ..Default::default() };
        let near_start = w1.sim.store.vehicle.insert(sleeper((-16.5_f64).next_up()));
        let near_end = w1.sim.store.vehicle.insert(sleeper(6.5_f64.next_down()));
        let far = w1.sim.store.vehicle.insert(sleeper(6.5));
        let i_slot = w1.place_test_item([0.0, -0.15, 1.0]).unwrap();
        jump_prop(&mut w1, [0.0, 0.0, 0.0]);
        assert_eq!(w1.sim.store.vehicle.get(near_start).unwrap().sleeping, Some(false));
        assert_eq!(w1.sim.store.vehicle.get(near_end).unwrap().sleeping, Some(false));
        assert_eq!(w1.sim.store.vehicle.get(far).unwrap().sleeping, Some(true));
        let UnitBody::Soldier(s_after) = &w1.sim.store.unit.get(s_ref).unwrap().soldier else { unreachable!() };
        let UnitBody::Droideka(d_after) = &w1.sim.store.unit.get(d_ref).unwrap().soldier else { unreachable!() };
        let v_after = w1.sim.store.vehicle.get(v_ref).unwrap();
        let i_after = w1.item_position(i_slot).unwrap();
        assert!(s_after.position[1] >= 0.0 && s_after.grounded, "soldier on bridge deck: {:?}", s_after.position);
        assert!(d_after.position[1] >= 0.0 && d_after.grounded, "droideka on bridge deck: {:?}", d_after.position);
        assert!(v_after.position[1] >= 0.5, "vehicle on bridge deck: {:?}", v_after.position);
        assert!(i_after[1] >= 0.0, "deployed item on bridge deck: {i_after:?}");

        // 2. Narrow tall closed gate (16 x 8 x 1 m) jumps onto a standing
        //    soldier near its base: side exit is nearest, so soldier exits
        //    cleanly past |z| >= 0.5 + 0.57.
        let (gpos, gidx) = make_box_mesh([-8.0, 0.0, -0.5], [8.0, 8.0, 0.5]);
        let mut w2 = setup_world(&gpos, &gidx, [-8.0, 0.0, -0.5], [8.0, 8.0, 0.5], [0.0, -9.0, 0.0], [0.0; 3]);
        jump_prop(&mut w2, [0.0, -9.0, 0.0]);
        let s2 = add_soldier(&mut w2, [0.0, 0.2, 0.1]);
        jump_prop(&mut w2, [0.0, 0.0, 0.0]);
        let UnitBody::Soldier(s2_after) = &w2.sim.store.unit.get(s2).unwrap().soldier else { unreachable!() };
        assert!(s2_after.position[2].abs() >= 1.07, "soldier pushed cleanly outside gate side: {:?}", s2_after.position);

        // A soldier straddling a moving gate is still caught even when his
        // centre was already inside the gate on the previous tick.
        let caught = add_soldier(&mut w2, [0.0, 0.2, 0.1]);
        jump_prop(&mut w2, [0.0, 0.0, 0.05]);
        let UnitBody::Soldier(freed) = &w2.sim.store.unit.get(caught).unwrap().soldier else { unreachable!() };
        assert!((freed.position[2] - 0.05).abs() >= 1.07, "soldier left inside gate: {:?}", freed.position);

        // A sloped ramp can meet the body well inside its bounding box.
        let mut ramp = bpos.clone();
        for vertex in ramp.as_chunks_mut::<3>().0 {
            vertex[1] += vertex[0] * 0.25;
        }
        let mut deck = setup_world(&ramp, &bidx, [-3., -1.09, -3.], [3., 0.75, 3.], [0.; 3], [0., -0.12, 0.]);
        let rider = add_soldier(&mut deck, [0., -0.95, 0.]);
        jump_prop(&mut deck, [0., -0.12, 0.]);
        let UnitBody::Soldier(rider) = &deck.sim.store.unit.get(rider).unwrap().soldier else { unreachable!() };
        assert!(rider.grounded && rider.position[1] >= -0.12, "soldier in ramp: {:?}", rider.position);

        // 3. Open inverted-normal catwalk (n_y = -1.0, like Mustafar's
        //    lavatrap): soldier and deployed mine stand on it; a single-tick
        //    +4 m jump rescues the soldier onto the raised deck and carries
        //    the mine with it, and a subsequent -2 m drop keeps the mine riding.
        let fpos = vec![-5.0f32, -1.0, -5.0,  5.0, -1.0, -5.0,  5.0, -1.0, 5.0, -5.0, -1.0, 5.0];
        let fidx = vec![0u32, 1, 2, 0, 2, 3];
        let mut w3 = setup_world(&fpos, &fidx, [-5.0, -1.0, -5.0], [5.0, -1.0, 5.0], [0.0, -4.0, 0.0], [0.0; 3]);
        jump_prop(&mut w3, [0.0, -4.0, 0.0]);
        let s3 = add_soldier(&mut w3, [0.0, -5.0, 0.0]);
        let m3 = w3.place_test_item([1.0, -4.95, 0.0]).unwrap();
        jump_prop(&mut w3, [0.0, 0.0, 0.0]);
        let UnitBody::Soldier(s3_after) = &w3.sim.store.unit.get(s3).unwrap().soldier else { unreachable!() };
        let m3_up = w3.item_position(m3).unwrap();
        assert!(s3_after.position[1] >= -1.0 && s3_after.position[1] <= -0.9 && s3_after.grounded,
            "soldier rescued onto raised open catwalk: {:?}", s3_after.position);
        assert!((m3_up[1] - -0.95).abs() < 1e-6, "mine carried up with catwalk: {m3_up:?}");
        jump_prop(&mut w3, [0.0, -2.0, 0.0]);
        let m3_down = w3.item_position(m3).unwrap();
        assert!((m3_down[1] - -2.95).abs() < 1e-6, "mine carried down with catwalk: {m3_down:?}");
        jump_prop(&mut w3, [18., -2., 0.]);
        assert_eq!(w3.item_position(m3).unwrap(), [19., m3_down[1], m3_down[2]], "mine rides from the previous pose alone");

        // 4. A closed shell about the whole map, like a turning sky dome,
        //    moves with everything inside it: all four stay where they are.
        let (dpos, didx) = make_box_mesh([-90.0; 3], [90.0; 3]);
        let mut w4 = setup_world(&dpos, &didx, [-90.0; 3], [90.0; 3], [0.0; 3], [1.0, 0.0, 0.0]);
        let s4 = add_soldier(&mut w4, [3.0, 1.0, 2.0]);
        let d4 = add_droideka(&mut w4, [-3.0, 1.0, 2.0]);
        let v4 = w4.sim.store.vehicle.insert(Vehicle { alive: true, size: [2.0, 1.5, 2.0], position: [9.0, 1.0, 0.0], ..Default::default() });
        let i4 = w4.place_test_item([0.0, 1.0, 5.0]).unwrap();
        for x in [0.5, 1.0] {
            jump_prop(&mut w4, [x, 0.0, 0.0]);
        }
        let UnitBody::Soldier(s4) = &w4.sim.store.unit.get(s4).unwrap().soldier else { unreachable!() };
        let UnitBody::Droideka(d4) = &w4.sim.store.unit.get(d4).unwrap().soldier else { unreachable!() };
        assert_eq!((s4.position, d4.position), ([3.0, 1.0, 2.0], [-3.0, 1.0, 2.0]));
        assert_eq!(w4.sim.store.vehicle.get(v4).unwrap().position, [9.0, 1.0, 0.0]);
        assert_eq!(w4.item_position(i4).unwrap(), [0.0, 1.0, 5.0]);
    }
}
