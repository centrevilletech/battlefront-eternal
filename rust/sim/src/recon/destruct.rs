//! Battlefront II recon droids can use a radial emitter for self-destruct.
//! Its weapon still has the orbital salvo fields. The ordnance determines
//! whether the strike takes place here or fires rounds from above.
use super::*;
use crate::combat::{
    defs::Js,
    impacts::{team_damage, HitPacket},
    live,
    powers::{geometry::Nearest, world::MAX_CANDIDATES, LifeKey},
};
use crate::gen::{Member, OrdnanceOwner, UnitBody};
use crate::store::{StrId, Strings};
use crate::units::{f3, native};

impl Authority {
    pub(super) fn secondary(&self, d: &mut ReconDroid) -> Option<WeaponLevel> {
        let arsenal = Arsenal { weapons: &mut d.weapons, selected: &mut d.selected };
        let i = arsenal.current(&self.defs.weapons, 1)?;
        let weapon = &d.weapons[i];
        Some(self.defs.levels[weapon.def.0 as usize][weapon.level as usize])
    }

    pub(super) fn radial_destruct(&self, store: &mut Store, r: Ref<ReconDroid>) -> Option<(u32, f64)> {
        let d = store.recon_droid.get_mut(r)?;
        if !self.defs.droids[d.class as usize].single {
            return None;
        }
        let level = self.secondary(d)?;
        let id = level.strike?;
        self.defs.strikes[id as usize].emitter?;
        Some((id, level.pressed_time))
    }

    pub(super) fn charge_destruct<W: World>(
        &mut self,
        store: &mut Store,
        world: &mut W,
        r: Ref<ReconDroid>,
        dt: f64,
        strike: u32,
        seconds: f64,
    ) {
        let d = store.recon_droid.get_mut(r).unwrap();
        // A simultaneous primary shot can already have killed this droid.
        if d.dead {
            return;
        }
        let at = v(d.position);
        if d.countdown < 0.0 {
            d.countdown = 0.0;
            if let Some(effect) = self.defs.droids[d.class as usize].destruct_charge {
                world.charge(r, &d.owner, effect, at, seconds);
            }
        }
        d.countdown += dt;
        // Repeated 1/60 steps can finish a few ulps short of MaxPressedTime.
        if d.countdown + 1e-9 >= seconds {
            let owner = d.launch_owner;
            // Commit death and release control before any recursive damage.
            self.kill(store, world, r);
            world.detonate(self, store, strike, at, owner);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Emitter {
    radius: f64,
    limit: usize,
    packet: HitPacket,
    max_damage: f64,
    drop: f64,
    threshold: f64,
    friends: bool,
    enemies: bool,
    owner_effect: Option<StrId>,
    target_effect: Option<StrId>,
}

impl Emitter {
    pub(super) fn read(ord: &Js) -> Option<Self> {
        let radius = ord.get("Radius").nn(0.0);
        if !ord.get("base").is_str("emitterordnance")
            || ord.get("ConeLength").nn(0.0) != 0.0
            || ord.get("NoChaining").nn(0.0) == 0.0
            || !radius.is_finite()
            || radius <= 0.0
        {
            return None;
        }
        Some(Self {
            radius,
            limit: ord.get("MaxTargets").nn(5.0) as usize,
            packet: HitPacket::read(ord),
            max_damage: ord.get("MaxDamage").nn(ord.get("Damage").nn(0.0)),
            drop: ord.get("DamageDropPerTarget").nn(0.0),
            threshold: ord.get("DamageThreshold").nn(0.0),
            friends: ord.get("AffectFriends").nn(1.0) != 0.0,
            enemies: ord.get("AffectEnemies").nn(1.0) != 0.0,
            owner_effect: None,
            target_effect: None,
        })
    }

    pub(super) fn bind_effects(&mut self, ord: &Js, strings: &mut Strings) {
        let mut effect = |field: &Js| field.str().filter(|s| !s.is_empty()).map(|s| strings.intern_str(s));
        self.owner_effect = effect(ord.get("PlayEffectOnOwner"));
        self.target_effect = effect(ord.get("ExplosionImpact").get("Effect"));
    }

    pub(super) fn fire(
        self,
        w: &mut crate::world::owner::World,
        mut services: f3::WorldServices<'_>,
        at: Vector3,
        owner: Ref<OwnerSnapshot>,
        definition: DefId,
    ) {
        if let Some(effect) = self.owner_effect {
            f3::push_swbf2_effect_id_in(w, effect, a(at), None, None, None, None);
        }
        let source = OrdnanceOwner::OwnerSnapshot(owner);
        let (team, human, _) = live::owner_facts_in(&w.sim, &mut w.units, source);
        let friendly_fire = f3::friendly_fire_in(&w.units);
        let collision = f3::collision_world_in(&w.units);
        let mut packet = self.packet;
        let mut near: Nearest<(LifeKey, Vector3), MAX_CANDIDATES> = Nearest::default();
        // Everyone in range shares the damage, as with other emitters, also those behind cover.
        let mut sharing = 0;
        for i in 0..w.sim.store.units.list.len() {
            let Member::Unit(r) = w.sim.store.units.list[i] else { continue };
            let Some(u) = w.sim.store.unit.get(r) else { continue };
            if !u.alive
                || u.dead
                || u.removed
                || u.combat.dead
                || f3::spawn_protected_in(&w.units, r.slot, u)
                || (u.seat.is_some() && !crate::units::live_pose::blastable_in(w, r.slot))
                || team_damage(team, human, u.team, u.human, friendly_fire) <= 0.0
                || packet.scales[f3::health_scale_in(&w.units, r.slot) as usize] <= 0.0
            {
                continue;
            }
            let relation = f3::relation_in(&w.units, team, u.team);
            if (relation > 0.0 && !self.friends) || (relation < 0.0 && !self.enemies) {
                continue;
            }
            let posture = match &u.soldier {
                UnitBody::Soldier(s) => s.posture,
                UnitBody::Droideka(_) => Posture::Stand,
            };
            let mut point = u.position();
            point.y += crate::combat::combat::blast_body(posture)[0];
            let distance = at.distance_to_squared(&point);
            let life = LifeKey::of(r, u);
            if distance <= self.radius * self.radius {
                sharing += 1;
                if !native::blast_sight_blocked_in(w, collision, a(at), a(point), None) {
                    near.insert(distance, (life, point));
                }
            }
        }
        // Damage comes from the emitter. Each affected life gets its own
        // impact effect at the point sampled before the first hit.
        packet.damage = crate::combat::defs::emitter_damage(packet.damage, self.max_damage, 1.0, sharing);
        for (_, (life, point)) in near.iter().take(self.limit) {
            if packet.damage < self.threshold || packet.damage <= 0.0 {
                break;
            }
            if !life.unit(&w.sim.store).is_some_and(|u| u.alive && !u.removed && !u.combat.dead) {
                continue;
            }
            let mut direction = point;
            direction.sub(&at).normalize();
            // Instant Action observes confirmed impacts for the HUD and death feed.
            let impact = crate::units::infantry::contact::Impact::shot(
                w, life.reference(), source, crate::ordnance::world::DefArg::Ordnance(definition), a(point), a(direction), false,
            );
            let previous = impact.and_then(|hit| hit.enter(w));
            live::hit_packet_in(w, life.reference(), packet, a(point), source, Nullable::Null, a(direction), Some(services.reborrow()));
            if let Some(hit) = impact {
                hit.finish(w, previous);
            }
            if let Some(effect) = self.target_effect {
                f3::push_swbf2_effect_id_in(w, effect, a(point), None, None, None, None);
            }
            packet.damage -= self.drop;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::defs::{JsObj, WeaponClass};
    use bfe_family::GameFamily;

    fn object(fields: Vec<(&str, Js)>) -> Js {
        Js::Obj(std::rc::Rc::new(JsObj { fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(), def: None }))
    }

    fn soldier(w: &mut crate::world::owner::World, team: f64, x: f64) -> LifeKey {
        let mut u = Unit { generation: 1.0, team, alive: true, ..Default::default() };
        u.combat.health = 100.0;
        u.combat.max_health = 100.0;
        if let UnitBody::Soldier(s) = &mut u.soldier {
            s.position = [x, 0.0, 0.0];
        }
        let key = LifeKey::from(&f3::with_owner_rows(w, |store, owner| owner.build(store, u)));
        let member = Member::Unit(key.reference());
        if !w.sim.store.units.list.contains(&member) {
            w.sim.store.units.list.push(member);
        }
        key
    }

    #[test]
    fn recon_detonation_records_the_pilots_hit_and_kill() {
        use crate::battle::script::tests::{combat_arena, tick_world};
        use crate::units::infantry::contact::{identity, Cause, Outcome, Weapon};

        let mut w = combat_arena();
        let (pilot, u) = w.sim.store.unit.iter().find(|(_, u)| u.human && u.alive && !u.dead && !u.removed).unwrap();
        let character = u.character.unwrap();
        let attacker = identity(pilot, u);
        let pilot_key = F3UnitKey::of(pilot, u);
        let (target, u) = w.sim.store.unit.iter().find(|(_, other)| other.team != u.team && other.alive && !other.dead && !other.removed).unwrap();
        let victim = identity(target, u);
        let owner = crate::combat::owners::capture(&mut w.sim.store, &pilot_key).unwrap();
        assert!(w.probe_stand(target.slot, [0.0; 3], 0.0, 0, Some(10.0)));
        let kills = w.sim.store.character.get(character).unwrap().enemy_kills();
        let cursor = w.infantry_contacts().unwrap().latest;
        let ord = object(vec![
            ("base", Js::Str("emitterordnance".into())),
            ("ConeLength", Js::Num(0.0)),
            ("NoChaining", Js::Num(1.0)),
            ("Radius", Js::Num(2.0)),
            ("MaxTargets", Js::Num(1.0)),
            ("Damage", Js::Num(20.0)),
        ]);
        let emitter = Emitter::read(&ord).unwrap();
        let definition = DefId(7);
        f3::with_services_in(&mut w, |w, services| {
            emitter.fire(w, services.unwrap(), Vector3::new(0.0, 1.0, 0.0), owner, definition);
        });
        assert_eq!(w.probe_health(target.slot), Some((0.0, false)));
        let contacts: Vec<_> = w.infantry_contacts().unwrap().since(cursor).filter(|c| c.outcome == Outcome::Hit).collect();
        tick_world(&mut w, 1.0 / 60.0);
        let view = w.mission_view().unwrap();
        let death = view.host.deaths.iter().find(|death| death.victim == victim).unwrap();
        assert_eq!(death.killer, Some(attacker));
        assert_eq!(w.sim.store.character.get(character).unwrap().enemy_kills(), kills + 1.0);
        assert_eq!(contacts.len(), 1, "the local HUD reads the confirmed hit");
        let hit = contacts[0];
        assert_eq!((hit.source, hit.target, hit.before, hit.after), (Some(attacker), victim, 10.0, 0.0));
        assert_eq!(hit.cause, Cause::Shot { definition: definition.0 });
        assert_eq!(death.cause, Some(hit.cause));
        assert_eq!(death.weapon, Some(Weapon::Projectile(definition)));
    }

    #[test]
    fn projectiles_and_directional_emitters_keep_their_salvo() {
        for (base, length, chaining) in [("bolt", 0.0, 1.0), ("emitterordnance", 5.0, 1.0), ("emitterordnance", 0.0, 0.0)] {
            let ord = object(vec![
                ("base", Js::Str(base.into())),
                ("Radius", Js::Num(5.0)),
                ("ConeLength", Js::Num(length)),
                ("NoChaining", Js::Num(chaining)),
            ]);
            assert!(Emitter::read(&ord).is_none());
        }
    }

    #[test]
    fn moving_recon_stops_on_press_and_detonates_once_at_the_locked_position() {
        check_charge(false);
    }

    #[test]
    fn killing_the_charging_recon_releases_control_without_a_delayed_detonation() {
        check_charge(true);
    }

    fn check_charge(interrupted: bool) {
        let mut w = crate::world::owner::World::new();
        w.movement.select_family(GameFamily::Swbf2).unwrap();
        let positions = w.collision.positions_new(0, 0);
        let tree = w.collision.tree_new(positions, 0, 0);
        let collision = w.collision.world_new(tree, -1, -1);
        f3::f3_init_in(&mut w, collision, f64::NAN, 0);
        f3::reserve_native_slots_in(&mut w, 8);
        let friend = soldier(&mut w, 1.0, 0.0);
        let pilot = soldier(&mut w, 1.0, -20.0);
        let over_limit = soldier(&mut w, 2.0, 4.5);
        let far = soldier(&mut w, 2.0, 4.0);
        let near = soldier(&mut w, 2.0, 1.0);
        let outside = soldier(&mut w, 2.0, 6.0);
        let ord = object(vec![
            ("base", Js::Str("emitterordnance".into())),
            ("ConeLength", Js::Num(0.0)),
            ("NoChaining", Js::Num(1.0)),
            ("Radius", Js::Num(5.0)),
            ("MaxTargets", Js::Num(2.0)),
            ("Damage", Js::Num(20.0)),
            ("DamageDropPerTarget", Js::Num(5.0)),
            ("PersonScale", Js::Num(0.5)),
            ("AffectFriends", Js::Num(0.0)),
            ("PlayEffectOnOwner", Js::Str("inv_pulse".into())),
            ("ExplosionImpact", object(vec![("Effect", Js::Str("inv_hit".into()))])),
        ]);
        let gun = object(vec![
            ("base", Js::Str("destruct".into())),
            ("channel", Js::Num(1.0)),
            ("MaxPressedTime", Js::Num(3.0)),
            ("SalvoCount", Js::Num(4.0)),
            ("strike", ord.clone()),
        ]);
        let mut strike = StrikeDef::read(&gun, 0);
        strike.emitter.as_mut().unwrap().bind_effects(&ord, &mut w.sim.strings);
        let charge = w.sim.strings.intern_str("inv_charge");
        let mut defs = Definitions::default();
        defs.weapons.set(DefId(0), WeaponClass::new_for_family(GameFamily::Swbf2, gun.obj().unwrap().clone()));
        defs.levels.push(vec![WeaponLevel::read(&gun, None, Some(0))]);
        defs.strikes.push(strike);
        defs.droids.push(DroidDef { single: true, loadout: vec![DefId(0)], destruct_charge: Some(charge), ..Default::default() });
        let at = Vector3::new(0.0, 1.0, 0.0);
        let mut auth = Authority::new(defs, 1, 1);
        let droid = f3::with_services_in(&mut w, |w, services| {
            module::with_native(w, None, &mut auth, services.unwrap().queries, None, |auth, store, world| {
                let ctx = auth.attach(store, 1, pilot.into(), 5).unwrap();
                let token = auth.reserve(store).unwrap();
                let r = auth.launch(store, world, ctx, token, 0, 1, at, Vector3::new(0.0, 0.0, 5.0), 0.0, 1.0, true).unwrap();
                for tick in 1..=200 {
                    let input = Input { secondary: tick == 1 || tick == 50, forward: 1.0, ..Default::default() };
                    auth.step(store, world, 1, f64::from(tick), 1.0 / 60.0, input).unwrap();
                    if interrupted && tick == 30 {
                        auth.hurt(store, world, r, 1000.0);
                    }
                    let d = store.recon_droid.get(r).unwrap();
                    assert_eq!(d.position, a(at));
                    assert_eq!(d.velocity, [0.0; 3]);
                    assert!(d.salvo.is_none());
                    let ended = tick >= if interrupted { 30 } else { 180 };
                    assert_eq!(d.dead, ended);
                    assert_eq!(store.recon_context.get(ctx).unwrap().piloted.is_some(), !ended);
                    assert_eq!(near.unit(store).unwrap().combat.health, if !interrupted && ended { 90.0 } else { 100.0 });
                }
                r
            })
        });
        assert_eq!(far.unit(&w.sim.store).unwrap().combat.health, if interrupted { 100.0 } else { 92.5 });
        for untouched in [pilot, friend, outside, over_limit] {
            assert_eq!(untouched.unit(&w.sim.store).unwrap().combat.health, 100.0);
        }
        let mut effects = Vec::new();
        f3::drain_swbf2_effects_into(&mut w, &mut effects);
        assert_eq!(effects.len(), if interrupted { 1 } else { 4 });
        assert_eq!(effects[0].name, charge);
        assert_eq!(effects[0].duration, Some(3.0));
        assert_ne!(pilot.slot, droid.slot);
        assert_eq!(effects[0].owner, Some((pilot.slot, pilot.life)));
        assert_eq!(effects[0].remote, Some(droid));
        assert!(effects[1..].iter().all(|e| e.owner.is_none() && e.remote.is_none()));
        if interrupted {
            return;
        }
        assert_eq!(effects[1].name, w.sim.strings.intern_str("inv_pulse"));
        assert_eq!(effects[1].position, a(at));
        assert_eq!(effects[2].name, w.sim.strings.intern_str("inv_hit"));
        assert_eq!(effects[2].position[0], 1.0);
        assert_eq!(effects[3].position[0], 4.0);
    }
}
