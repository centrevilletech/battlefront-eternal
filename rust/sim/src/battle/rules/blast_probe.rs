//! A table rig for blasts and direct hits on soldiers, for tests and tools; nothing in a battle reads or calls it:
//! the soldiers on foot, one of them stood still where the rig wants him, a real grenade put down or a real round
//! fired from a weapon a soldier carries (the battle's own ticks then do the rest), and the floor and the blast's
//! line of sight as the battle measures them.
use crate::gen::{BeamSource, F3Action, F3Change, F3UnitKey, OrdnanceOwner, Posture, UnitBody};
use crate::world::owner::World;

/// A soldier on foot as the rig sees him.
#[derive(Clone, Debug, PartialEq)]
pub struct Victim {
    pub slot: u32,
    pub class: String,
    pub team: f64,
    pub human: bool,
    pub alive: bool,
    pub health: f64,
    pub max_health: f64,
    pub feet: [f64; 3],
    /// The classes of the weapons he carries.
    pub weapons: Vec<String>,
}

/// Living soldier truth for test harnesses without exporting the full unit table.
#[derive(Clone, Debug, PartialEq)]
pub struct SoldierTruth {
    pub life: u32,
    pub position: [f64; 3],
    pub rounds: Vec<i32>,
    pub pack: bool,
}

impl World {
    /// Every soldier on foot in the battle (not a droideka, not a rider), living or not.
    pub fn probe_victims(&mut self) -> Vec<Victim> {
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let (store, strings) = (&self.sim.store, &self.sim.strings);
        store.unit.iter().filter(|(_, u)| !u.removed && u.seat.is_none() && matches!(u.soldier, UnitBody::Soldier(_))).map(|(r, u)| {
            let p = u.position();
            Victim {
                slot: r.slot,
                class: String::from_utf16_lossy(strings.units(u.class_name)),
                team: u.team,
                human: u.human,
                alive: u.alive && !u.combat.dead,
                health: u.combat.health,
                max_health: u.combat.max_health,
                feet: [p.x, p.y, p.z],
                weapons: u.combat.weapons.iter().filter(|w| defs.weapons.has(w.def))
                    .filter_map(|w| defs.weapons.class(w.def).base().field("class").str().map(str::to_string)).collect(),
            }
        }).collect()
    }

    /// Stands the living soldier in `slot` still at `feet` facing `yaw` in `posture` (0 standing, 1 crouched,
    /// 2 prone), his health set to `health` when given. Whether he is a living soldier on foot.
    pub fn probe_stand(&mut self, slot: u32, feet: [f64; 3], yaw: f64, posture: u8, health: Option<f64>) -> bool {
        let Some(r) = self.sim.store.unit.reference(slot) else { return false };
        let Some(u) = self.sim.store.unit.get_mut(r) else { return false };
        if u.removed || !u.alive || u.combat.dead || u.seat.is_some() {
            return false;
        }
        let key = F3UnitKey::of(r, u);
        let UnitBody::Soldier(s) = &mut u.soldier else { return false };
        (s.position, s.previous, s.settled, s.velocity, s.aim_yaw, s.grounded, s.air) = (feet, feet, feet, [0.0; 3], yaw, true, None);
        s.posture = match posture { 1 => Posture::Crouch, 2 => Posture::Prone, _ => Posture::Stand };
        crate::units::f3::invalidate_bounds_in(&mut self.units, slot);
        if let Some(value) = health {
            F3Change { key, action: F3Action::Health, value, ..Default::default() }
                .put(crate::units::f3::command_row_in(&mut self.units), &mut Vec::new());
            crate::units::f3::f3_command_in(self);
        }
        true
    }

    /// Every animated prop that seizes: where its triggers feel for a body, and the soldier it holds.
    pub fn probe_creatures(&self) -> Vec<(Vec<[f64; 3]>, Option<u32>)> {
        use crate::battle::f4_live as live;
        (0..live::wire_animation_count_in(&self.battle)).filter_map(|i| {
            let state = live::wire_animation_in(&self.battle, i)?;
            Some((live::animation_hotspots_in(&self.battle, i)?, (state[5] >= 0.).then_some(state[3] as u32)))
        }).collect()
    }

    /// The health of the soldier in `slot` and whether he lives.
    pub fn probe_health(&self, slot: u32) -> Option<(f64, bool)> {
        let r = self.sim.store.unit.reference(slot)?;
        let u = self.sim.store.unit.get(r)?;
        Some((u.combat.health, u.alive && !u.combat.dead))
    }

    /// Living soldier truth in `slot` without exporting the full unit table.
    pub fn probe_soldier_truth(&self, slot: u32) -> Option<SoldierTruth> {
        let r = self.sim.store.unit.reference(slot)?;
        let unit = self.sim.store.unit.get(r)?;
        if !unit.alive { return None; }
        let UnitBody::Soldier(soldier) = &unit.soldier else { return None };
        let rounds = unit.combat.weapons.iter()
            .map(|w| if w.per_shot > 0. {
                let n = w.clip / w.per_shot;
                if n < 0. { (-jsrt::js_round(-n)) as i32 } else { jsrt::js_round(n) as i32 }
            } else { 0 })
            .collect();
        let pack = unit.combat.weapons.iter().any(|w| w.deployed);
        Some(SoldierTruth { life: unit.generation as u32, position: soldier.position, rounds, pack })
    }

    /// The ordnance of the weapon of class `weapon` the soldier in `owner` carries, as his: with `fuse`, a
    /// grenade of it put down still at `from` that goes off when the fuse has run; without, a round of it fired
    /// from `from` along `direction`. Whether he carries such a weapon.
    pub fn probe_ordnance(&mut self, owner: u32, weapon: &str, from: [f64; 3], direction: [f64; 3], fuse: Option<f64>) -> bool {
        let Some((r, def, level)) = self.probe_weapon(owner, weapon) else { return false };
        let service = crate::units::f3::weapon_service_in(&self.units, def, level);
        let Some(ordnance) = service.ordnance else { return false };
        let owner = OrdnanceOwner::Unit(r);
        let mut world = crate::ordnance::module::JsWorld::with_services(self, None);
        let mut cx = crate::ordnance::Cx::new(&mut world);
        match fuse {
            Some(fuse) => cx.probe_put_grenade(ordnance, from, owner, fuse),
            None => {
                cx.fire_round(ordnance, from, direction, owner, None, None, BeamSource::Null, service.channel, Some(-1.0), Some(-1.0));
            }
        }
        world.finish();
        true
    }

    /// The weapon of class `weapon` that the soldier in `owner` carries: its weapon definition and level.
    fn probe_weapon(&mut self, owner: u32, weapon: &str) -> Option<(crate::store::Ref<crate::gen::Unit>, crate::store::DefId, f64)> {
        let r = self.sim.store.unit.reference(owner)?;
        let defs = crate::combat::module::defs_in(&mut self.combat);
        let u = self.sim.store.unit.get(r)?;
        u.combat.weapons.iter()
            .find(|w| defs.weapons.has(w.def) && defs.weapons.class(w.def).base().field("class").str() == Some(weapon))
            .map(|w| (r, w.def, w.level))
    }

    /// What the round of the weapon of class `weapon` (carried by the soldier in `owner`) is admitted as: its base,
    /// its direct damage and its impact and expiry blasts as the battle's blasts read them.
    pub fn probe_weapon_blast(&mut self, owner: u32, weapon: &str) -> Option<String> {
        let (_, def, level) = self.probe_weapon(owner, weapon)?;
        let id = crate::units::f3::weapon_service_in(&self.units, def, level).ordnance?;
        let o = crate::ordnance::module::defs_in(&mut self.ordnance).ordnance(id).clone();
        let blast = |w: &mut World, f: &crate::ordnance::defs::Field| match f {
            crate::ordnance::defs::Field::Explosion(d) => Some(crate::units::f3::blast_packet_in(w, *d)),
            _ => None,
        };
        let (impact, expire) = (blast(self, &o.explosion_impact), blast(self, &o.explosion_expire));
        Some(format!("base={:?} damage={:?} velocity={:?} life={:?} impact={impact:?} expire={expire:?}", o.base, o.damage, o.velocity, o.life_span))
    }

    /// The item (a mine) of the dispenser of class `weapon` that the soldier in `owner` carries, put down at `at` as
    /// his, on his team. Whether it was put down.
    pub fn probe_put_item(&mut self, owner: u32, weapon: &str, at: [f64; 3]) -> bool {
        let Some((r, def, level)) = self.probe_weapon(owner, weapon) else { return false };
        let Some(item) = crate::units::f3::weapon_service_in(&self.units, def, level).item else { return false };
        let Some(team) = self.sim.store.unit.get(r).map(|u| u.team) else { return false };
        let mut world = crate::ordnance::module::JsWorld::with_services(self, None);
        let put = crate::ordnance::Cx::new(&mut world).spawn(item, at, [0.0; 3], 0.0, crate::gen::ItemOwner::Unit(r), team).is_some();
        world.finish();
        put
    }

    /// Every item out (mines, power-ups, turrets): its slot and life, where it is, whether it is gone.
    pub fn probe_items(&self) -> Vec<(u32, u32, [f64; 3], bool)> {
        let s = &self.sim.store;
        s.items.items.iter().filter_map(|&r| s.item.get(r).map(|i| (r.slot, r.gen, i.position, i.gone == Some(true)))).collect()
    }

    /// Every round in flight: its slot and life, where it is, its owner's slot (-1: no soldier's), whether it is spent.
    pub fn probe_rounds(&self) -> Vec<(u32, u32, [f64; 3], f64, bool)> {
        let s = &self.sim.store;
        s.ordnance.rounds.iter().filter_map(|&r| s.round.get(r).map(|o| {
            let owner = match o.owner {
                OrdnanceOwner::Unit(u) => f64::from(u.slot),
                _ => -1.0,
            };
            (r.slot, r.gen, o.position, owner, o.dead || o.gone == Some(true))
        })).collect()
    }

    /// The height of the floor under `at` (the terrain, a building, a prop) within 2 m above and below it.
    pub fn probe_floor(&mut self, at: [f64; 3]) -> Option<f64> {
        let world = crate::units::f3::collision_world_in(&self.units);
        let origin = [at[0], at[1] + 2.0, at[2]];
        crate::units::native::fixed_cast_in(self, world, origin, [0.0, -1.0, 0.0], 4.0, bfe_content::collision::mask::SOLDIER, false)
            .map(|distance| origin[1] - distance)
    }

    /// Whether the battle's blast test finds something fixed between `from` and `to` (what shields a soldier).
    pub fn probe_blast_blocked(&mut self, from: [f64; 3], to: [f64; 3]) -> bool {
        let world = crate::units::f3::collision_world_in(&self.units);
        crate::units::native::blast_sight_blocked_in(self, world, from, to, None)
    }

    /// Whether the terrain alone cuts the line from `from` to `to`, as the blast test reads it.
    pub fn probe_terrain_cuts(&mut self, from: [f64; 3], to: [f64; 3]) -> bool {
        let world = crate::units::f3::collision_world_in(&self.units);
        crate::collision::terrain_cuts_sight(&mut self.collision.state, world, from, to)
    }

    /// Every grenade out: its slot and generation, where it is, whether it rests, its owner's team (NaN: none).
    pub fn probe_grenades(&self) -> Vec<(u32, u32, [f64; 3], bool, f64)> {
        let s = &self.sim.store;
        s.ordnance.grenades.iter().filter_map(|&r| s.grenade.get(r).filter(|g| g.gone != Some(true)).map(|g| {
            let team = match g.owner {
                OrdnanceOwner::Unit(u) => s.unit.get(u).map_or(f64::NAN, |u| u.team),
                _ => f64::NAN,
            };
            (r.slot, r.gen, g.position, g.resting, team)
        })).collect()
    }

    /// Test probe: sets a living vehicle's health to `max_health * fraction`, returning
    /// `(target_id, max_health, sphere_center, sphere_radius, vehicles_index, slot_index)`
    /// using the same repair lock sphere as `f3_hulls::sphere_in(world, r, false)`.
    pub fn probe_damage_vehicle(&mut self, slot: u32, fraction: f64) -> Option<(u32, f64, [f64; 3], f64, usize, usize)> {
        let index = self.sim.store.vehicles.vehicles.iter().position(|r| r.slot == slot)?;
        let r = self.sim.store.vehicles.vehicles[index];
        let (target_id, max_health, slot_index) = {
            let v = self.sim.store.vehicle.get_mut(r)?;
            if !v.alive || !v.max_health.is_finite() || v.max_health <= 0.0 {
                return None;
            }
            v.health = (v.max_health * fraction).clamp(1.0, v.max_health);
            (v.target_id as u32, v.max_health, v.slot_index as usize)
        };
        let (center, radius) = crate::units::f3_hulls::sphere_in(self, r, false);
        Some((target_id, max_health, [center.x, center.y, center.z], radius, index, slot_index))
    }

    /// Test probe: sets a living repairable turret or supply droid's health to `health`.
    pub fn probe_damage_building(&mut self, turret: bool, team: f64, health: f64) -> Option<(usize, f64, [f64; 3], f64)> {
        crate::units::f3_props::probe_damage_building_in(self, turret, team, health)
    }
}
