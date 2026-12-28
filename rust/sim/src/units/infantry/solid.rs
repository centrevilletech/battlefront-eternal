//! Clip each posed edge to the collision world before testing the swept volume.
use crate::{
    collision::spheres::blade_meets_body,
    combat::{
        combo::{
            sweep::{HitLists, MAX_TARGETS_PER_ATTACK},
            AttackDef, BladeSegment, BladeSweep, DamageSample, HitHistory, TargetId, MAX_DAMAGE_SAMPLES,
        },
        impacts::HitPacket,
    },
    gen::{Body, OrdnanceOwner, Unit},
    ordnance::{math as om, world::Hit},
    store::Ref,
    units::{f3, native, shapes::HitShape},
    world::owner::World,
};

pub(super) struct Path {
    segments: [Option<BladeSegment>; MAX_DAMAGE_SAMPLES],
    len: usize,
}

pub(super) fn cast(w: &mut World, from: [f64; 3], to: [f64; 3]) -> Option<Hit> {
    let d: [f64; 3] = std::array::from_fn(|i| to[i] - from[i]);
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length <= f64::EPSILON {
        return None;
    }
    native::ordnance_cast_in(
        w,
        f3::collision_world_in(&w.units),
        from,
        d.map(|v| v / length),
        length,
        None,
        false,
        false,
    )
}

impl Path {
    pub(super) fn new(
        w: &mut World,
        root: [f64; 3],
        samples: &[DamageSample],
        attack: &AttackDef,
        history: &mut HitHistory,
        packet: HitPacket,
        owner: Ref<Unit>,
    ) -> Self {
        let mut path = Self {
            segments: [None; MAX_DAMAGE_SAMPLES],
            len: samples.len(),
        };
        for (out, sample) in path.segments.iter_mut().zip(samples) {
            let mut blade = sample.to_segment(attack.damage_length);
            let mut blow = Blow { key: attack.attack_key, shared: attack.shared_id, packet, owner, history: &mut *history };
            blow.strike_met(w, blade, attack.damage_width);
            let shoulder = [root[0], blade.base[1], root[2]];
            let mount_hit = cast(w, shoulder, blade.base);
            let contact = mount_hit.or_else(|| cast(w, blade.base, blade.tip));
            if let Some(hit) = contact {
                if let Some(body) = hit.body {
                    blow.strike(w, body);
                }
                if mount_hit.is_some() {
                    continue;
                }
                blade.tip = hit.point;
            }
            *out = Some(blade);
        }
        path
    }

    pub(super) fn contact(
        &self,
        attack: &AttackDef,
        shapes: &[HitShape],
        mut visible: impl FnMut([f64; 3], [f64; 3]) -> bool,
    ) -> Option<[f64; 3]> {
        let mut previous = None;
        for &segment in &self.segments[..self.len] {
            if let Some(current) = segment {
                let sweep = BladeSweep::from_attack(previous.unwrap_or(current), current, attack);
                for shape in shapes {
                    if let Some(point) = sweep.hit_shape(shape) {
                        if visible(current.base, shape.center) {
                            return Some(point);
                        }
                    }
                }
            }
            previous = segment;
        }
        None
    }
}

/// A thick blade may touch a hurt volume on the far side of a thin solid.
pub(super) fn visible(w: &mut World, from: [f64; 3], center: [f64; 3]) -> bool {
    cast(w, from, center).is_none()
}

/// How far behind its hilt a blade begins to meet vehicles and buildings, in metres.
const HILT_REACH: f64 = 0.2;

/// One attack of a blade in the hand, or one pass of a thrown one, as the vehicles and buildings it
/// meets take it: each of them once.
pub(super) struct Blow<'a, const N: usize> {
    pub key: u32,
    pub shared: u32,
    pub packet: HitPacket,
    pub owner: Ref<Unit>,
    pub history: &'a mut HitLists<N>,
}

impl<const N: usize> Blow<'_, N> {
    /// Strikes every vehicle and building `blade` meets. Each is tried by itself, so nothing in front of
    /// one shields it. The authored `width` widens the blade against a hull's spheres, cylinders and
    /// boxes. Against a mesh only the blade's line counts.
    pub(super) fn strike_met(&mut self, w: &mut World, blade: BladeSegment, width: f64) {
        for body in met_bodies(w, blade, width).into_iter().flatten() {
            self.strike(w, body);
        }
    }

    fn strike(&mut self, w: &mut World, body: Ref<Body>) {
        let Some(object) = damageable(w, body) else { return };
        if !self.history.record(self.key, self.shared, 0., body_target(object)) {
            return;
        }
        let (packet, owner) = (self.packet, OrdnanceOwner::Unit(self.owner));
        f3::with_services_in(w, |w, svc| {
            let Some(svc) = svc else { return };
            crate::combat::live::hit_body_packet_in(w, body, packet, owner, None, None, svc);
        });
    }
}

/// The body that stands for the vehicle or building `body` belongs to, if it takes damage.
fn damageable(w: &mut World, body: Ref<Body>) -> Option<Ref<Body>> {
    crate::units::f3_props::damage_body_in(&w.units, body)
        .or_else(|| crate::units::f3_hulls::hull_of_in(w, body).map(|_| body))
        .or_else(|| crate::space::is_craft_body_in(w, body).then_some(body))
}

fn met_bodies(w: &mut World, blade: BladeSegment, width: f64) -> [Option<Ref<Body>>; MAX_TARGETS_PER_ATTACK] {
    let mut met = [None; MAX_TARGETS_PER_ATTACK];
    let mut count = 0;
    let along = om::normalize(om::sub(blade.tip, blade.base));
    let from = om::add_scaled(blade.base, along, -HILT_REACH);
    let world = f3::collision_world_in(&w.units);
    for place in 0..w.collision.state.worlds[world].order.len() {
        if count == met.len() {
            break;
        }
        let kernel = w.collision.state.worlds[world].order[place] as usize;
        if w.movement.flags()[place] == 0 || !blade_meets_body(&w.collision.state, kernel, from, blade.tip, width) {
            continue;
        }
        let body = w.fleet.collision.as_ref().and_then(|c| c.kernel_reference(kernel));
        if let Some(body) = body.filter(|&body| damageable(w, body).is_some()) {
            met[count] = Some(body);
            count += 1;
        }
    }
    met
}

/// Body slots are bounded by collision admission. A body is its own kind of target, distinct
/// from the unit lives in the attack's shared history.
fn body_target(body: Ref<Body>) -> TargetId {
    debug_assert!((body.slot as usize) < crate::collision::MAX_BODIES);
    TargetId::Body { generation: body.gen, slot: body.slot }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::combat::{
        combo::{self, AttackGroupId, DamageWindow, MeleeHitOutcome, MeleeTarget, WeaponMeleeSpec},
        impacts::HealthScale,
    };
    use crate::units::shapes::{Half, ShapePart, ShapeType};

    fn blow<'a>(attack: &AttackDef, history: &'a mut HitHistory, packet: HitPacket, owner: Ref<Unit>) -> Blow<'a, { combo::sweep::MAX_ACTIVE_HIT_LISTS }> {
        Blow { key: attack.attack_key, shared: attack.shared_id, packet, owner, history }
    }

    #[test]
    #[ignore = "requires prepared ground and space battles"]
    fn native_bodies_receive_their_category_damage_once() {
        if std::env::var_os("BFE_SWBF2_PREPARED").is_none() {
            return;
        }
        use crate::units::f3_props;
        let attack = AttackDef {
            attack_group: AttackGroupId(0),
            attack_key: 18,
            shared_id: 0,
            edge: 0,
            window: DamageWindow::Seconds { start: 0., end: 1. },
            damage_length: 2.,
            damage_width: 0.05,
            damage: 16.,
            push: 0.,
        };
        let packet = HitPacket {
            damage: 16.,
            scales: [1., 1., 1., 0.5, 0.25],
            shield: 1.,
        };
        let mut covered = [false; 2];
        for space in [false, true] {
            let (mut w, owner) = crate::battle::script::tests::prepared_combat_scene(space);
            for i in 0..f3_props::building_count_in(&w.units) {
                let Some(body) = f3_props::melee_body_in(&w.units, i) else {
                    continue;
                };
                let Some(prop) = f3_props::wire_building_in(&w.units, &w.battle, i) else {
                    continue;
                };
                let category = usize::from(prop.turret);
                if covered[category] || prop.health <= 16. || !prop.health.is_finite() {
                    continue;
                }
                let mut history = HitHistory::new();
                let before = prop.health;
                blow(&attack, &mut history, packet, owner).strike(&mut w, body);
                let after = f3_props::wire_building_in(&w.units, &w.battle, i)
                    .unwrap()
                    .health;
                if after == before {
                    continue;
                }
                assert_eq!(before - after, 4.);
                blow(&attack, &mut history, packet, owner).strike(&mut w, body);
                assert_eq!(
                    f3_props::wire_building_in(&w.units, &w.battle, i)
                        .unwrap()
                        .health,
                    after
                );
                covered[category] = true;
            }
        }
        assert_eq!(covered, [true; 2], "prop, turret");
    }

    #[test]
    fn a_seated_rider_is_protected_and_the_hull_takes_one_scaled_hit() {
        let (mut world, attacker, rider, vehicle) =
            crate::battle::script::tests::seated_combat_scene(false);
        assert!(!super::super::contact::eligible(
            &world,
            rider,
            world.sim.store.unit.get(rider).unwrap(),
            1.,
            true
        ));
        let hull = world.sim.store.vehicle.get(vehicle).unwrap();
        let body = hull.body;
        let before = hull.health;
        let attack = AttackDef {
            attack_key: 4,
            attack_group: AttackGroupId(0),
            shared_id: 0,
            edge: 0,
            window: DamageWindow::Seconds { start: 0., end: 1. },
            damage_length: 2.,
            damage_width: 0.03,
            damage: 16.,
            push: 0.,
        };
        let packet = HitPacket {
            damage: 16.,
            scales: [1., 1., 1., 0.5, 0.25],
            shield: 1.,
        };
        let mut history = HitHistory::new();
        for _ in 0..2 {
            blow(&attack, &mut history, packet, attacker).strike(&mut world, body);
        }
        assert_eq!(
            world.sim.store.vehicle.get(vehicle).unwrap().health,
            before - 8.
        );
        assert_eq!(world.sim.store.unit.get(rider).unwrap().combat.health, 100.);
    }

    /// A square plate across the +z axis at `z`, a metre high from `bottom`, as a body of the battle: the
    /// hull `body` when there is one, else a solid nobody owns. Its triangles carry `mask`.
    pub(in crate::units::infantry) fn plate(w: &mut World, body: Option<Ref<Body>>, z: f64, bottom: f64, mask: u8) {
        use bfe_content::{bvh, install::CollisionKernel};
        let (z, low, high) = (z as f32, bottom as f32, bottom as f32 + 1.);
        let corners = [-1., low, z, 1., low, z, 1., high, z, -1., high, z];
        let faces = [0, 1, 2, 0, 2, 3];
        let built = bvh::build(bvh::Positions::F32(&corners), &faces);
        let positions = w.collision.positions(&corners);
        let tree = w.collision.tree(positions, &faces, &built);
        w.collision.set_tree_masks(tree, &[mask; 2]);
        let kernel = w.collision.body_new(tree, 0) as u32;
        let placed = &mut w.collision.state.bodies[kernel as usize];
        placed.moving = body.is_some();
        placed.bounds = [-1., bottom, f64::from(z), 1., bottom + 1., f64::from(z)];
        placed.matrix = three::Matrix4::default().elements;
        placed.inverse = placed.matrix;
        let world = f3::collision_world_in(&w.units);
        let world = &mut w.collision.state.worlds[world];
        world.order.push(kernel);
        world.version += 1;
        let place = world.order.len() - 1;
        w.movement.flags_mut()[place] = 1;
        if let Some(body) = body {
            assert!(w.fleet.collision.as_mut().unwrap().bind_body(body, kernel));
        }
    }

    /// The width a blade is given reaches a hull's spheres, cylinders and boxes. A mesh is met by the
    /// blade's line alone, and a solid in front of the hull does not shield it.
    #[test]
    fn a_blade_meets_a_hulls_volumes_with_its_width_and_its_mesh_with_its_line() {
        use bfe_content::collision::mask::{EVERY, VOLUME};
        for (mask, bottom, shielded, met) in [
            (EVERY | VOLUME, 1.5, false, true),
            (EVERY | VOLUME, 1.9, false, false),
            (EVERY, 1.5, false, false),
            (EVERY, 0.5, false, true),
            (EVERY, 0.5, true, true),
        ] {
            let (mut w, attacker, _, vehicle) = crate::battle::script::tests::seated_combat_scene(false);
            let body = w.sim.store.vehicle.get(vehicle).unwrap().body;
            plate(&mut w, Some(body), 1., bottom, mask);
            if shielded {
                plate(&mut w, None, 0.5, 0.5, EVERY);
            }
            let attack = AttackDef {
                attack_group: AttackGroupId(0),
                attack_key: 4,
                shared_id: 0,
                edge: 0,
                window: DamageWindow::Seconds { start: 0., end: 1. },
                damage_length: 1.5,
                damage_width: 0.75,
                damage: 16.,
                push: 0.,
            };
            let packet = HitPacket { damage: 16., scales: [1., 1., 1., 0.5, 1.], shield: 1. };
            let sample = DamageSample { time: 0., position: [0., 1., 0.], direction: [0., 0., 1.] };
            let mut history = HitHistory::new();
            Path::new(&mut w, [0.; 3], &[sample; 3], &attack, &mut history, packet, attacker);
            let lost = 100. - w.sim.store.vehicle.get(vehicle).unwrap().health;
            assert_eq!(lost, if met { 8. } else { 0. }, "mask {mask} bottom {bottom} shielded {shielded}");
        }
    }

    /// A blade that meets a space craft's hull hurts it by the packet's scale
    /// for vehicles, at the battlefield's next step, parked or flying.
    #[test]
    fn a_blade_on_a_space_crafts_hull_hurts_it() {
        use crate::gen::UnitBody;
        use crate::space::flight::{SpaceFlightProfile, SpaceFlightState};
        use bfe_content::Value;
        let mut w = crate::space::tests::round_scene(
            SpaceFlightProfile::default(), &[(2, [0.0, 0.0, 20.0])], true, |_| vec![]);
        let kernel = w.space().unwrap().fighters[0].kernel_body.unwrap();
        w.fleet.collision.as_mut().unwrap().bind_body(Ref::new(kernel, 1), kernel);
        let body = w.fleet.collision.as_ref().unwrap().kernel_reference(kernel as usize).unwrap();
        let mut soldier = crate::units::class::soldier_body(&Value::Null, 117.0, 0.0, 0.0);
        soldier.position = [0.0, -0.9, -20.0];
        let mut unit = crate::gen::Unit { alive: true, team: 1.0, soldier: UnitBody::Soldier(soldier), ..Default::default() };
        (unit.combat.health, unit.combat.max_health) = (117.0, 117.0);
        (unit.bounds.center, unit.bounds.radius) = ([0.0, 0.0, -20.0], 0.9);
        let owner = f3::with_owner_rows(&mut w, |store, rows| rows.build(store, unit)).reference();
        let attack = AttackDef {
            attack_key: 9,
            attack_group: AttackGroupId(0),
            shared_id: 0,
            edge: 0,
            window: DamageWindow::Seconds { start: 0., end: 1. },
            damage_length: 2.,
            damage_width: 0.03,
            damage: 100.,
            push: 0.,
        };
        let packet = HitPacket { damage: 100., scales: [1., 1., 1., 0.5, 0.25], shield: 1. };
        for state in [SpaceFlightState::Landed, SpaceFlightState::Flying] {
            {
                let f = &mut w.space_mut().unwrap().fighters[0];
                f.alive = true;
                f.health = f.max_health;
                f.state = state;
            }
            let before = w.space().unwrap().fighters[0].health;
            blow(&attack, &mut HitHistory::new(), packet, owner).strike(&mut w, body);
            assert!(w.space_step_tick(crate::space::SPACE_FIXED_DT));
            assert_eq!(before - w.space().unwrap().fighters[0].health, 50., "{state:?}");
        }
    }

    #[test]
    fn a_rider_with_an_exposed_animated_seat_remains_a_target() {
        let (world, _, rider, _) = crate::battle::script::tests::seated_combat_scene(true);
        assert!(super::super::contact::eligible(&world, rider, world.sim.store.unit.get(rider).unwrap(), 1., true));
    }

    #[test]
    fn a_native_wall_stops_the_authored_blade_and_occludes_the_far_side() {
        let mut w = crate::battle::script::tests::combat_arena();
        let owner = w
            .sim
            .store
            .unit
            .iter()
            .find(|(_, u)| u.alive && !u.dead)
            .unwrap()
            .0;
        let attack = AttackDef {
            attack_group: AttackGroupId(0),
            attack_key: 12,
            shared_id: 0,
            edge: 0,
            window: DamageWindow::Seconds { start: 0., end: 1. },
            damage_length: 2.,
            damage_width: 0.04,
            damage: 12.,
            push: 0.,
        };
        let base = [65., 1., 3.];
        let sample = DamageSample {
            time: 0.,
            position: base,
            direction: [0., 0., 1.],
        };
        let packet = HitPacket {
            damage: 12.,
            scales: [1.; 5],
            shield: 1.,
        };
        let mut history = HitHistory::new();
        let path = Path::new(
            &mut w,
            base,
            &[sample],
            &attack,
            &mut history,
            packet,
            owner,
        );
        let segment = path.segments[0].unwrap();
        assert!((segment.tip[2] - 4.).abs() < 1e-7, "{segment:?}");
        assert!(visible(&mut w, base, [65., 1., 3.8]));
        assert!(!visible(&mut w, base, [65., 1., 4.2]));
    }

    #[test]
    fn clipped_edges_stop_at_solids_and_keep_distinct_target_lives() {
        let attack = AttackDef {
            attack_group: AttackGroupId(0),
            attack_key: 7,
            shared_id: 0,
            edge: 0,
            window: DamageWindow::Seconds { start: 0., end: 1. },
            damage_length: 2.,
            damage_width: 0.02,
            damage: 11.,
            push: 0.,
        };
        let mut path = Path {
            segments: [None; MAX_DAMAGE_SAMPLES],
            len: 1,
        };
        path.segments[0] = Some(BladeSegment {
            base: [0., 1., 0.],
            tip: [0., 1., 0.6],
        });
        let ball = |z| HitShape {
            r#type: ShapeType::Sphere,
            part: ShapePart::Body,
            center: [0., 1., z],
            radius: 0.08,
            half_size: [0.; 3],
            half: Half::F64(0.),
            yaw: 0.,
        };
        assert!(path.contact(&attack, &[ball(1.5)], |_, _| true).is_none());
        let shapes = [ball(0.2), ball(0.5)];
        assert!(path.contact(&attack, &shapes, |_, _| false).is_none());
        assert_eq!(
            path.contact(&attack, &shapes, |_, center| center[2] > 0.3),
            path.contact(&attack, &shapes[1..], |_, _| true)
        );
        let mut history = HitHistory::new();
        let weapon = WeaponMeleeSpec::default();
        for (target_id, z, should_hit) in [
            (TargetId::Life(1), 0.4, true),
            (TargetId::Life(1), 0.4, false),
            (TargetId::Life(2), 0.45, true),
            (TargetId::Life(3), 0.4, true),
        ] {
            let shapes = [ball(z)];
            let at = path.contact(&attack, &shapes, |_, _| true).unwrap();
            let target = MeleeTarget {
                target_id,
                position: [0., 1., z],
                aim_yaw: 0.,
                health_scale: HealthScale::Person,
                shapes: &shapes,
                deflect: None,
            };
            let hit = combo::sweep::apply_contact(
                [0.; 3],
                &attack,
                &weapon,
                at,
                &mut history,
                &target,
                None,
            );
            assert_eq!(matches!(hit, MeleeHitOutcome::Hit { .. }), should_hit);
        }
    }
}
