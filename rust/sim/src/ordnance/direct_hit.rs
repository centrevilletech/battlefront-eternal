use super::*;
use crate::battle::script::tests::combat_arena;
use crate::units::f3;

/// Keep the arena gun's admitted damage and health scales, but throw its round
/// like a spear. The arena has a wall across x = 65 at z = 4.
#[test]
fn a_direct_hit_stops_at_the_first_soldier_or_cover() {
    for (near_z, friendly, should_hurt) in [
        (2., false, true),
        (3.6, false, true),
        (4.6, false, false),
        (2., true, false),
    ] {
        let mut w = combat_arena();
        // Warm-up can leave soldiers hurt and bolts already on their way.
        w.sim.store.ordnance.bolts.clear();
        let members = |team| {
            w.sim
                .store
                .unit
                .iter()
                .filter(|(_, u)| u.alive && !u.dead && !u.removed && u.team == team)
                .map(|(r, _)| r)
                .collect::<Vec<_>>()
        };
        let allies = members(1.);
        let enemies = members(2.);
        let owner = allies[0];
        let near = if friendly { allies[1] } else { enemies[1] };
        let far = enemies[0];
        f3::set_friendly_fire_for_test_in(&mut w.units, false);
        for (r, z) in [
            (owner, 0.),
            (near, near_z),
            (far, if near_z == 2. { 3.5 } else { 6. }),
        ] {
            f3::place_exactly_in(&mut w, r, [65., 0., z]);
            let combat = &mut w.sim.store.unit.get_mut(r).unwrap().combat;
            combat.health = combat.max_health;
        }
        let defs = &mut module::defs_in(&mut w.ordnance).ordnance;
        let index = defs.iter().position(|d| d.base.is("bolt")).unwrap();
        let def = DefId(index as u32);
        defs[index].base = Field::Str("sticky".into());
        // Cross the soldier and the wall in the same tick.
        defs[index].velocity = Field::Num(330.);
        let damage = f3::hit_policy_in(&w.units, def).damage;
        let health =
            |w: &crate::world::owner::World, r| w.sim.store.unit.get(r).unwrap().combat.health;
        let before = [owner, near, far].map(|r| health(&w, r));
        let cursor = w.infantry_contacts().unwrap().latest;
        f3::with_services_in(&mut w, |w, services| {
            let mut world = module::JsWorld::with_services(w, services);
            let mut cx = Cx::new(&mut world);
            cx.fire_round(
                def,
                [65., 0.95, 0.],
                [0., 0., 1.],
                OrdnanceOwner::Unit(owner),
                None,
                None,
                BeamSource::Null,
                0.,
                None,
                None,
            );
            cx.update(1. / 60.);
            let s = cx.s();
            if near_z > 4. {
                let g = s.grenade.get(s.ordnance.grenades[0]).unwrap();
                assert!(g.velocity[2] < 0., "the wall turned it back");
            } else {
                assert!(s.ordnance.grenades.is_empty(), "a soldier ended the throw");
            }
            cx.update(1. / 60.);
            world.finish();
        });
        let hits = w
            .infantry_contacts()
            .unwrap()
            .since(cursor)
            .filter(|h| h.target.slot == near.slot && h.after < h.before);
        assert_eq!(hits.count(), usize::from(should_hurt));
        assert_eq!(health(&w, owner), before[0]);
        assert_eq!(
            health(&w, near),
            before[1] - if should_hurt { damage } else { 0. }
        );
        assert_eq!(health(&w, far), before[2]);
    }
}

/// A throw passes the edge of a wall. At the first step's end the soldier's
/// flank and the wall are both in the bounce margin but outside the step.
/// The soldier can still run clear before the next step reaches the wall.
#[test]
fn a_moving_soldier_can_leave_the_path_before_the_spear_reaches_cover() {
    let mut w = combat_arena();
    w.sim.store.ordnance.bolts.clear();
    let owner = w
        .sim
        .store
        .unit
        .iter()
        .find(|(_, u)| u.alive && u.team == 1.)
        .unwrap()
        .0;
    let target = w
        .sim
        .store
        .unit
        .iter()
        .find(|(_, u)| u.alive && u.team == 2.)
        .unwrap()
        .0;
    let defs = &mut module::defs_in(&mut w.ordnance).ordnance;
    let index = defs.iter().position(|d| d.base.is("bolt")).unwrap();
    let def = DefId(index as u32);
    defs[index].base = Field::Str("sticky".into());
    defs[index].velocity = Field::Num(48.);
    f3::place_exactly_in(&mut w, owner, [64.01, 0., 3.02]);
    f3::place_exactly_in(&mut w, target, [63.67, 0., 3.92]);
    let before = w.sim.store.unit.get(target).unwrap().combat.health;
    let origin = [64.01, 0.95, 3.02];
    let direction = [0., 0., 1.];
    let shooter = OrdnanceOwner::Unit(owner);
    let hit = crate::units::f3_sensors::ordnance_raycast_in(
        &mut w, origin, direction, 0.98, shooter, None, None, None, true,
    )
    .unwrap();
    assert_eq!(hit.unit, target);
    assert!(hit.distance > 0.8 && hit.distance < 0.98);
    f3::with_services_in(&mut w, |w, services| {
        let mut world = module::JsWorld::with_services(w, services);
        Cx::new(&mut world).fire_round(
            def,
            origin,
            direction,
            shooter,
            None,
            None,
            BeamSource::Null,
            0.,
            None,
            None,
        );
        world.finish();
    });
    let key = w.sim.store.ordnance.grenades[0];
    module::ord_update_in(&mut w, 1. / 60.);
    assert!(w.sim.store.grenade.get(key).unwrap().velocity[2] > 0.);
    f3::place_exactly_in(&mut w, target, [63.58, 0., 3.92]);
    module::ord_update_in(&mut w, 1. / 60.);
    assert!(w.sim.store.grenade.get(key).unwrap().velocity[2] < 0.);
    assert_eq!(w.sim.store.unit.get(target).unwrap().combat.health, before);
}
