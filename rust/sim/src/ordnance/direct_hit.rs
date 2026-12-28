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
