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
pub(crate) struct GroundAnims {
    pub(crate) anims: SpaceWorldAnims,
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
    pub(crate) fn admit(
        battle: &bfe_content::battle::Battle,
        prop_kernels: &[(usize, u8, u32)],
        prop_local_bounds: &[(u32, crate::collision::spheres::Bounds)],
    ) -> Option<Box<Self>> {
        let (anims, _) = crate::space::build_space_world_anims(battle, prop_kernels, prop_local_bounds);
        (!anims.is_empty()).then(|| Box::new(Self { anims }))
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

fn body_active(world: &mut World, kernel: u32) -> bool {
    let w_idx = crate::units::f3::collision_world_in(&world.units);
    if let Some(scene) = world.collision.state.worlds.get(w_idx) {
        if let Some(order) = scene.order.iter().position(|&slot| slot == kernel) {
            return world.movement.flags_mut()[order] != 0;
        }
    }
    world.collision.body_enabled(kernel)
}

/// After the tick's world animation step: wakes sleeping ground vehicles near
/// any moved animated prop so their suspension, legs and wall probes respond,
/// and puts a ground vehicle out of a moved prop it cannot rest atop (such as
/// a narrow rising sea gate) or penetrated during a single-tick jump. Nothing
/// runs in a battle without world animations.
pub(crate) fn put_out_in(world: &mut World) {
    let moved_props: Vec<(u32, crate::collision::spheres::Bounds, [f64; 16], [f64; 16], [f64; 16])> = {
        let anims = match (world.space.as_deref(), world.battle.ground_anims.as_deref()) {
            (Some(space), _) => &space.world_anims,
            (None, Some(ground)) => &ground.anims,
            (None, None) => return,
        };
        let mut list = Vec::new();
        for object in &anims.objects {
            if object.prev_matrix == object.live_matrix {
                continue;
            }
            for &(kernel, bounds) in object.bodies.iter().flatten() {
                list.push((kernel, bounds, object.prev_matrix, object.live_matrix, object.live_inverse));
            }
        }
        list
    };
    let mut moved_hulls = Vec::new();
    for (kernel, bounds, prev_matrix, live_matrix, live_inverse) in moved_props {
        if !body_active(world, kernel) {
            continue;
        }
        let prev_mat = three::Matrix4 { elements: prev_matrix };
        let live_mat = three::Matrix4 { elements: live_matrix };
        if prev_mat.determinant() == 0.0 || live_mat.determinant() == 0.0 {
            continue;
        }
        let mut prev_inverse = prev_mat;
        prev_inverse.invert();
        let (was, now, now_inverse) = (prev_inverse.elements, live_matrix, live_inverse);
        let local = |m: &[f64; 16], p: [f64; 3]| crate::collision::apply_matrix4(m, p);
        let [min_x, min_y, min_z, max_x, max_y, max_z] = bounds;
        let wx = max_x - min_x;
        let wz = max_z - min_z;
        for slot in 0..world.sim.store.vehicle.slots() {
            let Some((r, vehicle)) = world.sim.store.vehicle.at_mut(slot) else { continue };
            // A craft in flight meets a moving ship by its own flight rules.
            if vehicle.flying || !vehicle.alive {
                continue;
            }
            let reach = 0.5 * v8math::max(1.0, v8math::max(vehicle.size[0], vehicle.size[2]));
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
                p[0] > min_x - reach - 1.5
                    && p[0] < max_x + reach + 1.5
                    && p[2] > min_z - reach - 1.5
                    && p[2] < max_z + reach + 1.5
                    && p[1] > min_y - near_pad_y
                    && p[1] < max_y + near_pad_y
            };
            if near(now_local) || near(was_local) {
                if vehicle.sleeping == Some(true) {
                    vehicle.sleeping = Some(false);
                    moved_hulls.push(r);
                }
            } else {
                continue;
            }
            // A hull that was already inside the prop (a parked craft in a
            // moving ship's hangar) is left alone.
            if inside(&bounds, was_local) {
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
                // nor let the gate rise through its belly.
                if horiz_over && hull_bot < max_y + hover_pad + 0.25 && hull_top > min_y {
                    let out = local(&now, way_out(&bounds, now_local, reach + 0.15, false, 0.0));
                    vehicle.position = out;
                    vehicle.previous = out;
                    vehicle.velocity = [0.0; 3];
                    vehicle.sleeping = Some(false);
                    moved_hulls.push(r);
                }
            } else if horiz_over && hull_bot < max_y - 0.1 && hull_top > min_y + 0.1 {
                // Wide platform or bridge that jumped into the hull: put onto
                // the deck when nearest, else past the nearest side.
                let deck_y = max_y - v_min_y + hover_pad + 0.05;
                let out = local(&now, way_out(&bounds, now_local, reach + 0.15, true, deck_y));
                vehicle.position = out;
                vehicle.previous = out;
                vehicle.velocity = [0.0; 3];
                vehicle.sleeping = Some(false);
                moved_hulls.push(r);
            }
        }
    }
    for r in moved_hulls {
        crate::vehicles::module::f2::mark_in(&mut world.fleet, r);
    }
}

/// The tick's world animation step of a 2005 battle on a map with terrain;
/// nothing for any other (a map without terrain steps its own in its Space
/// battlefield).
pub(crate) fn step_in(world: &mut World, dt: f64) {
    let Some(ground) = world.battle.ground_anims.as_mut() else { return };
    ground.anims.step(dt, &mut world.collision.state);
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
    // clocks (review finding 11).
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
    // clip's start too, not at its end (review finding 1).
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
    // paused one moves nothing; the platform rises as from one call
    // (review finding 12).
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
    // has no clocks (review finding 12).
    #[test]
    fn a_battle_without_world_animations_answers_every_call_false() {
        let mut world = World::new();
        for made in [AnimationCall::Play, AnimationCall::Pause, AnimationCall::Rewind] {
            assert!(!world.world_animation_call("lava_bridge_raise", made));
        }
        let mut clocks = vec![(1, 1, 1)];
        assert!(!world.world_animation_clocks(&mut clocks));
        assert!(clocks.is_empty() && world.world_animation_groups().is_empty());
        world.battle.ground_anims = Some(Box::new(GroundAnims { anims: platform() }));
        assert!(world.world_animation_call("LAVA_BRIDGE_RAISE", AnimationCall::Play));
        assert!(!world.world_animation_call("no_such_group", AnimationCall::Play));
        // Played, not yet stepped: nothing placed, nothing published yet.
        assert!(world.world_animation_clocks(&mut clocks) && clocks.is_empty());
    }
}
