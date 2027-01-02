//! Ordered, generation-qualified contacts from a fixed battle step.
use bfe_wide::Wide;
use super::{blade::Root, Hero, Infantry, MeleeWeapon};
use crate::{
    combat::{
        self, powers,
        combo::{self, DeflectDirection, MeleeHitOutcome, MeleeTarget},
    },
    gen::{OrdnanceOwner, Unit, UnitBody},
    store::{Nullable, Ref},
    world::owner::World,
};
use crate::ordnance::world::GuardProjectile;
use crate::store::StrId;
use three::Vector3;

/// The effects a melee weapon's data names for its contacts, interned at admission:
/// its blade on a body (`HitEffect`), its guard meeting a blade or a round
/// (`DeflectEffect`), and its thrown blade on a body (the thrown ordnance's
/// `ImpactEffect`, falling back to `HitEffect` when the ordnance omits one).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContactEffects {
    pub hit: Option<StrId>,
    pub deflect: Option<StrId>,
    pub thrown_hit: Option<StrId>,
}

/// The effect a contact shows, as the 2005 game picks it: the attacking weapon's for a
/// blade or a thrown blade on a body, the guarding weapon's for anything a guard
/// stopped or turned aside. Powers and blasts show their own effects elsewhere.
pub fn contact_effect(
    contact: &Contact,
    attacker: Option<ContactEffects>,
    guard: Option<ContactEffects>,
) -> Option<StrId> {
    match (contact.cause, contact.outcome) {
        (Cause::Saber { .. }, Outcome::Hit) => attacker?.hit,
        (Cause::Throw { .. }, Outcome::Hit) => attacker?.thrown_hit,
        (
            Cause::Saber { .. } | Cause::Throw { .. } | Cause::Bolt { .. } | Cause::Shot { .. },
            Outcome::Blocked | Outcome::Deflected,
        ) => guard?.deflect,
        _ => None,
    }
}

/// Keep a melee contact and show its effect to everyone watching the battle: the
/// effect travels as the battle's own named-effect event, so a local battle and every
/// online client draw it from the same record. The guard's weapon is read here, at
/// the contact, so a guard who dies later in the same tick still shows his.
/// `wielded` is the class and effects of a weapon its wielder holds out of the class
/// table while it sweeps or throws (the attacker's, and any guard's of that class).
pub(super) fn keep_contact(
    infantry: &mut Infantry,
    events: &mut crate::store::calls::Events,
    contact: Contact,
    wielded: Option<(usize, ContactEffects)>,
) {
    let effects = |life: Option<LifeId>| {
        let class = infantry.heroes.get(life?.slot as usize)?.as_ref()?.class;
        match wielded {
            Some((held, effects)) if held == class => Some(effects),
            _ => Some(infantry.weapons.get(class)?.as_ref()?.effects),
        }
    };
    let attacker = effects(contact.source).or(wielded.map(|(_, effects)| effects));
    let guard = (contact.target.generation != 0).then_some(contact.target);
    let name = contact_effect(&contact, attacker, effects(guard));
    infantry.contacts.push(contact);
    if let Some(name) = name {
        crate::gen::F3PowerupEffect { name, position: contact.point }.emit(events);
    }
}

/// What a blade's strike on a vehicle, craft or building shows: a contact with no soldier for its
/// target, and the class and effects of the weapon that made it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BladeMark {
    pub contact: Contact,
    wielded: (usize, ContactEffects),
}

impl BladeMark {
    pub(super) fn new(tick: u32, source: LifeId, cause: Cause, wielded: (usize, ContactEffects)) -> Self {
        Self {
            contact: Contact {
                sequence: 0,
                tick,
                source: Some(source),
                target: LifeId::default(),
                cause,
                outcome: Outcome::Hit,
                point: [0.; 3],
                direction: DeflectDirection::Forward,
                reaction: None,
                before: 0.,
                after: 0.,
                energy_spent: 0.,
                critical: false,
            },
            wielded,
        }
    }

    pub(crate) fn show(self, w: &mut World) {
        if let Some(infantry) = w.units.infantry.as_deref_mut() {
            keep_contact(infantry, &mut w.sim.events, self.contact, Some(self.wielded));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// Physical unit slot, its slab lease and the gameplay life within that lease.
pub struct LifeId {
    pub slot: u32,
    pub slab: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    Saber {
        weapon: u32,
        entered_tick: u32,
        state: u16,
        attack: u32,
        edge: u8,
    },
    Bolt {
        slot: u32,
        generation: u32,
        definition: u32,
    },
    Shot {
        definition: u32,
    },
    Throw {
        weapon: u32,
        launched: u32,
        returning: bool,
    },
    Explosion {
        definition: u32,
    },
    Power {
        definition: u32,
    },
    Spawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Hit,
    Blocked,
    Deflected,
    Spawned,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contact {
    pub sequence: u32,
    pub tick: u32,
    pub source: Option<LifeId>,
    pub target: LifeId,
    pub cause: Cause,
    pub outcome: Outcome,
    pub point: [f64; 3],
    /// Incoming bearing in the target's aim frame.
    pub direction: DeflectDirection,
    /// Animation record in the equipped defender's deflection table.
    pub reaction: Option<u16>,
    pub before: f64,
    pub after: f64,
    pub energy_spent: f64,
    pub critical: bool,
}

// Publications can skip a tick. Keep a bounded, non-consuming cursor for each
// reader; a kill followed by replacement has two distinct life identities.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contacts {
    rows: [Option<Contact>; 32],
    /// The sequence of the newest contact. It saturates at `u32::MAX`, where the log stops taking contacts.
    pub latest: u32,
}

impl Contacts {
    pub fn since(&self, cursor: u32) -> impl Iterator<Item = Contact> + '_ {
        let first = cursor.max(self.latest.saturating_sub(self.rows.len() as u32));
        (first..self.latest).filter_map(|i| self.rows[i as usize % self.rows.len()])
    }

    pub(super) fn push(&mut self, mut event: Contact) {
        event.sequence = self.latest.saturating_add(1);
        self.rows[self.latest as usize % self.rows.len()] = Some(event);
        self.latest = event.sequence;
    }
}

pub(crate) fn identity(r: Ref<Unit>, u: &Unit) -> LifeId {
    let key = crate::gen::F3UnitKey::of(r, u);
    LifeId {
        slot: key.slot,
        slab: key.generation,
        generation: key.life as u32,
    }
}

pub(crate) fn source(world: &World, owner: OrdnanceOwner) -> Option<LifeId> {
    let store = &world.sim.store;
    let unit = match owner {
        OrdnanceOwner::Unit(r) => Some(r),
        OrdnanceOwner::Player => crate::units::f3::registered_viewpoint_in(&world.units),
        OrdnanceOwner::Vehicle(r) => store
            .vehicle
            .get(r)?
            .seats
            .iter()
            .find_map(|seat| store.seat_lease.get(seat.lease?)?.unit),
        _ => None,
    };
    if let Some(r) = unit {
        return store.unit.get(r).map(|u| identity(r, u));
    }
    let stored = combat::live::owner_reference_in(&world.sim.store, owner)?;
    let (life, _) = world
        .units
        .infantry
        .as_ref()?
        .observed
        .get(stored.id as usize)
        .copied()
        .flatten()?;
    (life.generation == stored.generation as u32).then_some(life)
}

impl World {
    pub fn infantry_contacts(&self) -> Option<&Contacts> {
        self.units.infantry.as_ref().map(|i| &i.contacts)
    }
}

pub(crate) fn observe_lives(w: &mut World) {
    let Some(infantry) = w.units.infantry.as_mut() else {
        return;
    };
    let tick = infantry.tick;
    for member in &w.sim.store.units.list {
        let crate::gen::Member::Unit(r) = *member else {
            continue;
        };
        let Some(u) = w
            .sim
            .store
            .unit
            .get(r)
            .filter(|u| u.alive && !u.dead && !u.removed)
        else {
            continue;
        };
        let previous = &mut infantry.observed[r.slot as usize];
        let life = identity(r, u);
        if previous.is_some_and(|(id, _)| id == life) {
            continue;
        }
        infantry.life_serial = infantry.life_serial.saturating_add(1);
        *previous = Some((life, infantry.life_serial));
        let p = u.position();
        infantry.contacts.push(Contact {
            sequence: 0,
            tick,
            source: Some(life),
            target: life,
            cause: Cause::Spawn,
            outcome: Outcome::Spawned,
            point: [p.x, p.y, p.z],
            direction: DeflectDirection::Forward,
            reaction: None,
            before: 0.,
            after: u.combat.health,
            energy_spent: 0.,
            critical: false,
        });
    }
}

pub(crate) fn finish_tick(w: &mut World, tick: u32) {
    let Some(infantry) = w.units.infantry.as_mut() else {
        return;
    };
    infantry.tick = tick;
    let count = infantry.heroes.len();
    // Lives that began earlier in this tick are targets of this tick's blades.
    observe_lives(w);
    drop_idle_guards(w);
    for slot in 0..count {
        let infantry = w.units.infantry.as_mut().unwrap();
        if infantry.heroes[slot].as_ref().is_none_or(|hero| {
            hero.frame.is_none()
                && !hero.throw_pressed
                && !hero.flight.is_active()
                && hero.launch_due.is_none()
        }) {
            continue;
        }
        let mut hero = infantry.heroes[slot].take().unwrap();
        let class = hero.class;
        let mut weapon = infantry.weapons[class].take().unwrap();
        hero.tick_throw(w, slot, &mut weapon, tick);
        if hero.flight.is_active() {
            hero.frame = None;
        }
        hero.sweep(w, &mut weapon, tick);
        let infantry = w.units.infantry.as_mut().unwrap();
        infantry.weapons[class] = Some(weapon);
        infantry.heroes[slot] = Some(hero);
    }
}

/// A soldier in a seat or in a creature's grip has no guard: the soldier step that owns
/// the guard does not run there.
pub(super) fn can_guard(u: &Unit) -> bool {
    u.seat.is_none() && !matches!(u.held, Nullable::Value(_))
}

/// Drop the guard (and its reaction) of every life whose soldier is seated or held now,
/// so a mount does not keep a block that was raised before it.
fn drop_idle_guards(w: &mut World) {
    let Some(infantry) = w.units.infantry.as_deref_mut() else {
        return;
    };
    let (lives, heroes, store) = (&mut infantry.lives, &mut infantry.heroes, &w.sim.store);
    for (slot, life) in lives.iter_mut().enumerate() {
        let Some(life) = life.as_mut().filter(|life| life.guard.is_some()) else {
            continue;
        };
        let idle = store.unit.at(slot as u32).is_some_and(|(r, u)| {
            r.gen == life.slab && u.generation == life.generation && !can_guard(u)
        });
        if idle {
            life.guard = None;
            if let Some(hero) = heroes[slot].as_mut() {
                hero.guard = None;
                hero.reaction = None;
            }
        }
    }
}

impl Hero {
    fn sweep(&mut self, w: &mut World, weapon: &mut MeleeWeapon, tick: u32) {
        let hero = self;
        let Some(frame) = hero.frame.take() else {
            return;
        };
        let Some(owner) = w.sim.store.unit.reference(frame.life.slot) else {
            return;
        };
        let Some(unit) = w
            .sim
            .store
            .unit
            .get(owner)
            .filter(|u| u.alive && !u.dead && !u.removed && identity(owner, u) == frame.life)
        else {
            return;
        };
        let (team, human) = (unit.team, unit.human);
        let p = unit.position();
        let after = Root {
            position: [p.x, p.y, p.z],
            yaw: frame.after.yaw,
        };
        for active in frame.attacks.as_slice() {
            let samples = weapon.pose.samples(
                &weapon.machine,
                &mut hero.history,
                active,
                &frame,
                after,
                tick,
            );
            let record =
                &weapon.machine.state(active.state_id).attacks[active.attack_index as usize];
            let packet = combat::impacts::HitPacket {
                damage: record.damage,
                scales: weapon.spec.damage_scales,
                shield: weapon.spec.shield_scale,
            };
            let cause = Cause::Saber {
                weapon: weapon.weapon,
                entered_tick: frame.entry_tick(active.state_id, tick),
                state: active.state_id.0,
                attack: active.attack_key,
                edge: active.edge,
            };
            let mut blow = super::solid::Blow {
                key: record.attack_key,
                shared: record.shared_id,
                packet,
                owner,
                history: &mut hero.state.hit_history,
                mark: BladeMark::new(tick, frame.life, cause, (hero.class, weapon.effects)),
            };
            let path = super::solid::Path::new(w, after.position, samples.as_slice(), record, &mut blow);
            for index in 0..w.sim.store.units.list.len() {
                let crate::gen::Member::Unit(target) = w.sim.store.units.list[index] else {
                    continue;
                };
                let Some(u) = w
                    .sim
                    .store
                    .unit
                    .get(target)
                    .filter(|u| target != owner && eligible(w, target, u, team, human))
                else {
                    continue;
                };
                let life = identity(target, u);
                let infantry = w.units.infantry.as_ref().unwrap();
                let Some((_, serial)) =
                    infantry.observed[target.slot as usize].filter(|(id, _)| *id == life)
                else {
                    continue;
                };
                let target_id = combo::TargetId::Life(serial);
                let before = u.combat.health;
                let scale = crate::units::f3::health_scale_in(&w.units, target.slot);
                let defender = infantry
                    .lives
                    .get(target.slot as usize)
                    .copied()
                    .flatten()
                    .filter(|v| v.slab == life.slab && v.generation == f64::from(life.generation));
                let guard = defender.and_then(|v| v.guard).filter(|_| can_guard(u));
                let mut paid = defender.and_then(|d| {
                    infantry
                        .classes
                        .get(d.class)
                        .map(|class| (d.movement, class.tuning))
                });
                let mut energy = paid
                    .as_mut()
                    .map(|(state, tuning)| combo::SoldierEnergy { state, tuning });
                if hero
                    .state
                    .hit_history
                    .has_hit(record.attack_key, record.shared_id, target_id)
                {
                    continue;
                }
                let shape_contact = crate::units::module::with_unit_in(w, target, |world, body| {
                    let p = body.position();
                    let yaw = match &body.soldier {
                        UnitBody::Soldier(s) => s.aim_yaw,
                        _ => 0.,
                    };
                    let shapes = body.hit_shapes(target.slot, world);
                    let hit = path.contact(record, shapes, |base, center| {
                        super::solid::visible(world.w, base, center)
                    })?;
                    Some(([p.x, p.y, p.z], yaw, hit))
                })
                .flatten();
                let Some((position, yaw, point)) = shape_contact else {
                    continue;
                };
                let t = MeleeTarget {
                    target_id,
                    position,
                    aim_yaw: yaw,
                    health_scale: scale,
                    deflect: guard,
                    shapes: &[],
                };
                let bearing = combo::classify_direction(combo::relative_horizontal_angle_deg(
                    yaw,
                    [
                        after.position[0] - position[0],
                        0.,
                        after.position[2] - position[2],
                    ],
                ));
                let contact = combo::sweep::apply_contact(
                    after.position,
                    record,
                    &weapon.spec,
                    point,
                    &mut hero.state.hit_history,
                    &t,
                    energy.as_mut().map(|e| e as &mut dyn combo::CombatEnergy),
                );
                if let Some((movement, _)) = paid {
                    if let Some(v) =
                        w.units.infantry.as_mut().unwrap().lives[target.slot as usize].as_mut()
                    {
                        v.movement = movement;
                    }
                }
                let (hit_point, direction, reaction, factor, impulse, energy_spent, outcome) =
                    match contact {
                        MeleeHitOutcome::Hit {
                            hit_point,
                            push_impulse,
                            ..
                        } => (hit_point, bearing, None, 1., push_impulse, 0., Outcome::Hit),
                        MeleeHitOutcome::Blocked {
                            hit_point,
                            direction,
                            reaction,
                            energy_drained,
                            ..
                        } => (
                            hit_point,
                            direction,
                            reaction,
                            combo::sweep::MELEE_BLOCK_DAMAGE_SCALE,
                            [0.; 3],
                            energy_drained,
                            Outcome::Blocked,
                        ),
                        MeleeHitOutcome::AlreadyHit | MeleeHitOutcome::Missed => continue,
                    };
                let mut hp = before;
                if factor > 0. {
                    let packet = combat::impacts::HitPacket {
                        damage: record.damage * factor,
                        scales: weapon.spec.damage_scales,
                        shield: weapon.spec.shield_scale,
                    };
                    hp = damage_in(
                        w,
                        owner,
                        target,
                        packet,
                        after.position,
                        hit_point,
                        BladePush { impulse, strength: record.push },
                        Strike {
                            target: life,
                            source: Some(frame.life),
                            cause,
                            weapon: Some(Weapon::MeleeBinding(weapon.weapon)),
                            credit: None,
                            reflected: false,
                            critical: false,
                        },
                    );
                }
                if outcome == Outcome::Blocked {
                    if let Some(id) = reaction {
                        let infantry = w.units.infantry.as_mut().unwrap();
                        if let Some(defender_hero) = infantry.heroes[target.slot as usize].as_mut() {
                            let pose = if defender_hero.class == hero.class {
                                Some(&weapon.pose)
                            } else {
                                infantry
                                    .weapons
                                    .get(defender_hero.class)
                                    .and_then(Option::as_ref)
                                    .map(|w| &w.pose)
                            };
                            if let Some(&(clip, duration)) = pose
                                .and_then(|pose| pose.reactions.get(id as usize))
                                .and_then(Option::as_ref)
                            {
                                defender_hero.reaction = Some((tick, clip, duration));
                            }
                        }
                    }
                }
                keep_contact(w.units.infantry.as_mut().unwrap(), &mut w.sim.events, Contact {
                    sequence: 0,
                    tick,
                    source: Some(frame.life),
                    target: life,
                    cause,
                    outcome,
                    point: hit_point,
                    direction,
                    reaction,
                    before,
                    after: hp,
                    energy_spent,
                    critical: false,
                }, Some((hero.class, weapon.effects)));
            }
        }
    }
}

pub(super) fn eligible(w: &World, target: Ref<Unit>, u: &Unit, team: f64, human: bool) -> bool {
    u.alive
        && !u.dead
        && !u.removed
        && !w.space().is_some_and(|space| {
            space.carrier_seat(&w.sim.store, target, u.generation)
                .is_some_and(|(craft, seat)| !space.profiles[craft.profile_index].pilot_exposed(seat))
        })
        && (u.seat.is_none()
            || crate::units::live_pose::exposed_in(&w.fleet, &w.sim.store, target.slot, u))
        && combat::impacts::team_damage(
            team,
            human,
            u.team,
            u.human,
            crate::units::f3::friendly_fire_in(&w.units),
        ) > 0.
}

/// Keep the authored strength for the strict airborne thresholds. Measuring
/// the horizontal vector again can round a diagonal push just over the limit.
#[derive(Default)]
pub(super) struct BladePush {
    pub impulse: [f64; 3],
    pub strength: f64,
}

impl BladePush {
    fn apply(self, w: &mut World, target: Ref<Unit>) {
        if self.strength == 0. || self.impulse == [0.; 3] {
            return;
        }
        let Some(u) = w.sim.store.unit.get(target) else { return };
        if !can_guard(u) || crate::units::f3::spawn_protected_in(&w.units, target.slot, u) {
            return;
        }
        let UnitBody::Soldier(body) = &u.soldier else { return };
        let strength = self.strength.abs();
        let mut velocity = crate::ordnance::math::add(body.velocity, self.impulse);
        velocity[1] += powers::geometry::PUSH_LIFT * strength;
        let key = powers::LifeKey::of(target, u);
        powers::world::apply_push_in(w, &mut super::hero_powers::Host, key, velocity, strength);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn damage_in(
    w: &mut World,
    owner: Ref<Unit>,
    target: Ref<Unit>,
    packet: combat::impacts::HitPacket,
    from: [f64; 3],
    point: [f64; 3],
    push: BladePush,
    strike: Strike,
) -> f64 {
    push.apply(w, target);
    let mut direction = Vector3::new(point[0] - from[0], point[1] - from[1], point[2] - from[2]);
    direction.normalize();
    let previous = std::mem::replace(&mut w.units.infantry.as_mut().unwrap().strike, Some(strike));
    crate::units::f3::with_services_in(w, |w, services| {
        combat::live::hit_packet_in(
            w,
            target,
            packet,
            point,
            OrdnanceOwner::Unit(owner),
            Nullable::Value(crate::gen::HitPart::Body),
            [direction.x, direction.y, direction.z],
            services,
        );
    });
    w.units.infantry.as_mut().unwrap().strike = previous;
    w.sim.store.unit.get(target).map_or(0., |u| u.combat.health)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weapon {
    MeleeBinding(u32),
    RangedClass(crate::store::DefId),
    Projectile(crate::store::DefId),
    SpaceBuilding(u32),
    SpaceFighter { profile: u32, weapon: u8 },
}

#[derive(Clone, Copy)]
pub(super) struct ProjectileCredit {
    generation: u32,
    source: Option<LifeId>,
    credit: Option<crate::battle::rules::awards::Credit>,
    weapon: Option<Weapon>,
    reflected: bool,
}

fn mission_credit(w: &World, owner: OrdnanceOwner) -> Option<crate::battle::rules::awards::Credit> {
    use crate::gen::Attacker;
    let attacker = match owner {
        OrdnanceOwner::Unit(r) => Attacker::Unit(r),
        OrdnanceOwner::Vehicle(r) => Attacker::Vehicle(r),
        OrdnanceOwner::OwnerSnapshot(r) => Attacker::OwnerSnapshot(r),
        OrdnanceOwner::Player => Attacker::Player,
        OrdnanceOwner::Null => return None,
    };
    crate::battle::rules::awards::Credit::capture(
        &w.sim.store,
        crate::units::f3::registered_viewpoint_in(&w.units),
        attacker,
    )
}

impl GuardProjectile {
    fn key(self) -> (usize, u32) {
        match self {
            Self::Bolt(r) => (r.slot as usize, r.gen),
            Self::Bullet(r) => (r.slot as usize, r.gen),
        }
    }

    fn flight(self, w: &World) -> Option<(OrdnanceOwner, f64, crate::store::DefId, [f64; 3])> {
        match self {
            Self::Bolt(r) => {
                let b = w.sim.store.bolt.get(r)?;
                Some((b.owner, b.network_fire_channel, b.def, b.direction))
            }
            Self::Bullet(r) => {
                let b = w.sim.store.round.get(r)?;
                Some((b.owner, b.network_fire_channel, b.def, b.velocity))
            }
        }
    }

    fn cause(self, definition: u32) -> Cause {
        match self {
            Self::Bolt(r) => Cause::Bolt { slot: r.slot, generation: r.gen, definition },
            Self::Bullet(_) => Cause::Shot { definition },
        }
    }

    fn credit(self, infantry: &Infantry) -> Option<ProjectileCredit> {
        let rows = match self { Self::Bolt(_) => &infantry.bolts, Self::Bullet(_) => &infantry.bullets };
        let (slot, generation) = self.key();
        rows.get(slot).copied().flatten().filter(|row| row.generation == generation)
    }

    fn record(self, infantry: &mut Infantry, row: ProjectileCredit) {
        let rows = match self { Self::Bolt(_) => &mut infantry.bolts, Self::Bullet(_) => &mut infantry.bullets };
        let (slot, _) = self.key();
        if slot >= rows.len() {
            rows.resize(slot + 1, None);
        }
        rows[slot] = Some(row);
    }
}

/// The weapon that fired `shot` and whom its hits credit, as kept at launch (a soldier's own gun).
pub(crate) fn firing(w: &World, shot: GuardProjectile) -> Option<(crate::store::DefId, crate::battle::rules::awards::Credit)> {
    let row = shot.credit(w.units.infantry.as_ref()?)?;
    match (row.weapon?, row.credit?) {
        (Weapon::RangedClass(def), credit) => Some((def, credit)),
        _ => None,
    }
}

/// Keep the shooter at launch. A pooled unit may change class or team before impact.
pub(crate) fn launch(w: &mut World, shot: GuardProjectile) {
    let Some((owner, channel, definition, _)) = shot.flight(w) else { return };
    let source = source(w, owner);
    let credit = mission_credit(w, owner);
    let weapon = if let OrdnanceOwner::Unit(r) = owner {
        w.sim.store.unit.get(r).and_then(|u| {
            // A seated driver or gunner fires a vehicle/turret weapon, never his infantry gun.
            if u.seat.is_some() {
                return None;
            }
            let c = &u.combat;
            let slot = c.selected.get(channel as usize)?;
            let defs = combat::module::defs_in(&mut w.combat);
            c.weapons
                .iter()
                .filter(|v| v.in_channel(&defs.weapons, channel))
                .nth(*slot as usize)
                .map(|v| Weapon::RangedClass(v.def))
        })
    } else {
        None
    }
    .or(Some(Weapon::Projectile(definition)));
    let (_, generation) = shot.key();
    shot.record(w.units.infantry.as_mut().unwrap(), ProjectileCredit {
        generation, source, credit, weapon, reflected: false,
    });
}

/// Fixed-tick facts attached to the native death while the hit is being applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strike {
    pub target: LifeId,
    pub source: Option<LifeId>,
    pub cause: Cause,
    pub weapon: Option<Weapon>,
    pub credit: Option<crate::battle::rules::awards::Credit>,
    pub reflected: bool,
    /// The hit struck a critical spot (a head shot).
    pub critical: bool,
}

/// One native death as it entered the mission's reliable rules queue.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DeathRecord {
    pub tick: u32,
    pub victim: LifeId,
    pub killer: Option<LifeId>,
    pub victim_team: i32,
    pub killer_team: Option<i32>,
    pub cause: Option<Cause>,
    pub weapon: Option<Weapon>,
    pub reflected: bool,
}

impl Infantry {
    pub(crate) fn guarding(&self) -> bool {
        self.lives.iter().flatten().any(|life| life.guard.is_some())
    }
}

pub(crate) fn redirect(
    world: &mut crate::ordnance::module::JsWorld<'_, '_>,
    shot: GuardProjectile,
    hit: crate::ordnance::world::UnitHit,
) -> bool {
    use crate::combat::combo::{
        DefenderPose, DeflectOutcome, DeflectableKind, IncomingProjectile, RedirectAim,
        SoldierEnergy,
    };
    use crate::ordnance::Cx;
    // The shot's owner, as the ordinary projectile damage reads it, decides whether this
    // soldier is a target at all: a shot that could not hurt him passes his guard as it
    // passes any ally.
    let Some((owner, ..)) = shot.flight(&world.w) else { return false };
    let w = &mut *world.w;
    let (team, human, _) = combat::live::owner_facts_in(&w.sim, &mut w.units, owner);
    let w = &world.w;
    let Some(infantry) = &w.units.infantry else {
        return false;
    };
    let Some(target) = w
        .sim
        .store
        .unit
        .get(hit.unit)
        .filter(|u| u.alive && !u.dead && !u.removed && can_guard(u))
        .filter(|u| {
            let friendly_fire = crate::units::f3::friendly_fire_in(&w.units);
            combat::impacts::team_damage(team, human, u.team, u.human, friendly_fire) > 0.
        })
    else {
        return false;
    };
    let slot = hit.unit.slot as usize;
    let Some(life) = infantry
        .lives
        .get(slot)
        .copied()
        .flatten()
        .filter(|life| life.slab == hit.unit.gen && life.generation == target.generation)
    else {
        return false;
    };
    let Some(guard) = life.guard else {
        return false;
    };
    let class = &infantry.classes[life.class];
    let UnitBody::Soldier(body) = &target.soldier else {
        return false;
    };
    let target_id = identity(hit.unit, target);
    let hp = target.combat.health;
    let yaw = body.aim_yaw;
    let (sy, cy) = v8math::sin_cos(yaw);
    let (sp, cp) = v8math::sin_cos(body.aim_pitch);
    let defender = DefenderPose {
        position: body.position,
        aim_yaw: yaw,
        aim_dir: [sy * cp, sp, cy * cp],
    };
    let Some((owner, _, definition, incoming_dir)) = shot.flight(w) else { return false };
    let previous_owner = shot.credit(infantry);
    let shooter = previous_owner.map_or_else(|| source(w, owner), |entry| entry.source);
    let (projectile_slot, generation) = shot.key();
    let incoming = IncomingProjectile {
        kind: match shot { GuardProjectile::Bolt(_) => DeflectableKind::Bolt, GuardProjectile::Bullet(_) => DeflectableKind::Bullet },
        impact_point: hit.point,
        incoming_dir: match shot {
            GuardProjectile::Bolt(_) => incoming_dir,
            GuardProjectile::Bullet(_) => crate::ordnance::math::normalize(incoming_dir),
        },
        shooter_pos: None,
        ordnance_def: definition,
    };
    let mut movement = life.movement;
    let tuning = class.tuning;
    let aim = RedirectAim {
        mode: combo::deflect::PROVISIONAL_DEFLECT_AIM_MODE,
        spread_degrees: 0.,
        projectile_seed: Wide::new(generation, projectile_slot as u32),
    };
    let (result, redirected) = combo::reflect_in_ordnance(
        &mut Cx::new(world),
        Some(shot.into()),
        OrdnanceOwner::Unit(hit.unit),
        None,
        Some(&guard),
        &defender,
        &mut SoldierEnergy {
            state: &mut movement,
            tuning: &tuning,
        },
        &incoming,
        aim,
    );
    let (
        DeflectOutcome::Deflected {
            direction,
            reaction,
            energy_spent,
            ..
        },
        Some(_),
    ) = (result, redirected)
    else {
        return false;
    };
    let credit = mission_credit(world.w, OrdnanceOwner::Unit(hit.unit));
    let infantry = world.w.units.infantry.as_mut().unwrap();
    shot.record(infantry, ProjectileCredit {
        generation,
        source: Some(target_id),
        credit,
        weapon: previous_owner
            .and_then(|entry| entry.weapon)
            .or(Some(Weapon::Projectile(definition))),
        reflected: true,
    });
    if let (Some(hero), Some(id)) = (&mut infantry.heroes[slot], reaction) {
        if let Some(&(clip, duration)) = infantry.weapons[hero.class]
            .as_ref()
            .and_then(|weapon| weapon.pose.reactions.get(id as usize))
            .and_then(Option::as_ref)
        {
            hero.reaction = Some((infantry.tick, clip, duration));
        }
    }
    infantry.lives[slot].as_mut().unwrap().movement = movement;
    if let Some(sample) = infantry
        .sample
        .as_mut()
        .filter(|s| s.id == hit.unit.slot && s.generation == life.generation)
    {
        sample.energy = movement.energy;
    }
    let tick = infantry.tick;
    keep_contact(infantry, &mut world.w.sim.events, Contact {
        sequence: 0,
        tick,
        source: shooter,
        target: target_id,
        cause: shot.cause(definition.0),
        outcome: Outcome::Deflected,
        point: hit.point,
        direction,
        reaction,
        before: hp,
        after: hp,
        energy_spent,
        critical: false,
    }, None);
    true
}

#[derive(Clone, Copy)]
pub(crate) struct Impact {
    target: LifeId,
    source: Option<LifeId>,
    cause: Cause,
    credit: Option<crate::battle::rules::awards::Credit>,
    weapon: Option<Weapon>,
    reflected: bool,
    before: f64,
    direction: DeflectDirection,
    point: [f64; 3],
    critical: bool,
}

impl Impact {
    pub(crate) fn projectile(
        w: &World,
        target: Ref<Unit>,
        owner: OrdnanceOwner,
        shot: GuardProjectile,
        point: [f64; 3],
        incoming: [f64; 3],
        critical: bool,
    ) -> Option<Self> {
        let (_, _, definition, _) = shot.flight(w)?;
        let mut impact = Self::begin(w, target, owner, shot.cause(definition.0), point, incoming.map(|v| -v))?;
        impact.critical = critical;
        if let Some(entry) = shot.credit(w.units.infantry.as_ref()?) {
            impact.source = entry.source;
            impact.weapon = entry.weapon;
            impact.credit = entry.credit;
            impact.reflected = entry.reflected;
        }
        Some(impact)
    }

    pub(crate) fn shot(
        w: &World,
        target: Ref<Unit>,
        owner: OrdnanceOwner,
        def: crate::ordnance::world::DefArg,
        point: [f64; 3],
        direction: [f64; 3],
        critical: bool,
    ) -> Option<Self> {
        w.units.infantry.as_ref()?;
        let definition = match def {
            crate::ordnance::world::DefArg::Ordnance(d) | crate::ordnance::world::DefArg::Scaled(d, _) => d,
            crate::ordnance::world::DefArg::Beam(r) => w.sim.store.beam.get(r)?.def,
        };
        let mut impact = Self::begin(
            w,
            target,
            owner,
            Cause::Shot {
                definition: definition.0,
            },
            point,
            direction.map(|v| -v),
        )?;
        impact.critical = critical;
        impact.weapon = Some(Weapon::Projectile(definition));
        Some(impact)
    }

    pub(crate) fn power(
        w: &World,
        target: Ref<Unit>,
        owner: Ref<Unit>,
        weapon: crate::store::DefId,
        from: [f64; 3],
    ) -> Option<Self> {
        let pos = w.sim.store.unit.get(target)?.position();
        let toward = [from[0] - pos.x, from[1] - pos.y, from[2] - pos.z];
        let mut impact = Self::begin(
            w,
            target,
            OrdnanceOwner::Unit(owner),
            Cause::Power {
                definition: weapon.0,
            },
            from,
            toward,
        )?;
        impact.weapon = Some(Weapon::RangedClass(weapon));
        Some(impact)
    }

    pub(crate) fn blast(
        w: &World,
        target: Ref<Unit>,
        owner: OrdnanceOwner,
        definition: u32,
        origin: [f64; 3],
    ) -> Option<Self> {
        let u = w.sim.store.unit.get(target)?;
        let p = u.position();
        let toward_origin = [origin[0] - p.x, origin[1] - p.y, origin[2] - p.z];
        Self::begin(
            w,
            target,
            owner,
            Cause::Explosion { definition },
            origin,
            toward_origin,
        )
    }

    fn begin(
        w: &World,
        target: Ref<Unit>,
        owner: OrdnanceOwner,
        cause: Cause,
        point: [f64; 3],
        toward: [f64; 3],
    ) -> Option<Self> {
        let u = w.sim.store.unit.get(target)?;
        let yaw = match &u.soldier {
            UnitBody::Soldier(body) => body.aim_yaw,
            _ => 0.,
        };
        Some(Self {
            target: identity(target, u),
            source: source(w, owner),
            credit: mission_credit(w, owner),
            weapon: None,
            reflected: false,
            cause,
            before: u.combat.health,
            point,
            direction: combo::classify_direction(combo::relative_horizontal_angle_deg(yaw, toward)),
            critical: false,
        })
    }

    pub(crate) fn enter(self, w: &mut World) -> Option<Strike> {
        let infantry = w.units.infantry.as_mut()?;
        infantry.strike.replace(Strike {
            target: self.target,
            source: self.source,
            cause: self.cause,
            weapon: self.weapon,
            credit: self.credit,
            reflected: self.reflected,
            critical: self.critical,
        })
    }

    pub(crate) fn finish(self, w: &mut World, previous: Option<Strike>) {
        w.units.infantry.as_mut().unwrap().strike = previous;
        let r = Ref::new(self.target.slot, self.target.slab);
        let Some(target) = w
            .sim
            .store
            .unit
            .get(r)
            .filter(|u| identity(r, u) == self.target)
        else {
            return;
        };
        let after = target.combat.health;
        if after == self.before {
            return;
        }
        if let Some(i) = &mut w.units.infantry {
            i.contacts.push(Contact {
                sequence: 0,
                tick: i.tick,
                source: self.source,
                target: self.target,
                cause: self.cause,
                outcome: Outcome::Hit,
                point: self.point,
                direction: self.direction,
                reaction: None,
                before: self.before,
                after,
                energy_spent: 0.,
                critical: self.critical,
            });
        }
    }
}

impl World {
    /// Read health and position at the completed simulation tick without retaining store rows.
    pub fn visit_infantry(&self, mut visit: impl FnMut(LifeId, bool, f64, [f64; 3], f64)) {
        if self.units.infantry.is_none() {
            return;
        }
        for member in &self.sim.store.units.list {
            let crate::gen::Member::Unit(r) = member else {
                continue;
            };
            let Some(u) = self.sim.store.unit.get(*r).filter(|u| !u.removed) else {
                continue;
            };
            if let UnitBody::Soldier(b) = &u.soldier {
                visit(
                    identity(*r, u),
                    u.human,
                    u.combat.health,
                    b.position,
                    b.aim_yaw,
                );
            }
        }
    }
}

impl World {
    /// Test support for the client's headless duel probe: every living hero's melee pose at wire tick `tick`.
    pub fn probe_melee(&self, tick: f64, mut visit: impl FnMut(u32, f64, crate::wire::melee::MeleePose)) {
        if let Some(infantry) = self.units.infantry.as_deref() {
            infantry.melee_poses(&self.sim.store, tick, &mut visit);
        }
    }
    /// Test support for the client's headless Jedi probe: every living hero's combo state name, whether
    /// it guards, his energy and the tick his deflect reaction began. Only with the `test-support` feature,
    /// which only tests turn on.
    #[cfg(feature = "test-support")]
    pub fn probe_guard(&self, mut visit: impl FnMut(u32, f64, &str, bool, f64, Option<u32>)) {
        if let Some(infantry) = self.units.infantry.as_deref() {
            infantry.guard_states(&self.sim.store, &mut visit);
        }
    }
    /// Test support: every living soldier's slot, team and feet (the `test-support` feature).
    #[cfg(feature = "test-support")]
    pub fn probe_soldier_teams(&self, mut visit: impl FnMut(u32, f64, [f64; 3])) {
        for (r, u) in self.sim.store.unit.iter() {
            if let (UnitBody::Soldier(b), true) = (&u.soldier, u.alive && !u.dead && !u.removed && !u.combat.dead) {
                visit(identity(r, u).slot, u.team, b.position);
            }
        }
    }
    /// Test support: where the living soldier or droideka in `slot` stands (the feet), if one does.
    pub fn probe_feet(&self, slot: u32) -> Option<[f64; 3]> {
        self.sim.store.unit.iter().find(|(r, u)| identity(*r, u).slot == slot && !u.removed && u.alive && !u.combat.dead)
            .map(|(_, u)| match &u.soldier {
                UnitBody::Soldier(b) => b.position,
                UnitBody::Droideka(d) => d.position,
            })
    }
    /// Test support for the client's headless duel probe: stand the soldier in `slot` at `at`, facing `yaw`, at rest.
    pub fn probe_place(&mut self, slot: u32, at: [f64; 3], yaw: f64) -> bool {
        let refs: Vec<_> = self.sim.store.unit.iter().filter(|(r, u)| identity(*r, u).slot == slot && !u.removed).map(|(r, _)| r).collect();
        for r in refs {
            if let Some(u) = self.sim.store.unit.get_mut(r) {
                if let UnitBody::Soldier(b) = &mut u.soldier {
                    b.position = at;
                    b.previous = at;
                    b.settled = at;
                    b.velocity = [0.; 3];
                    b.aim_yaw = yaw;
                    b.air = None;
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        battle::script::tests::{combat_arena, tick_world},
        gen::{Bolt, F3ImpactRules, HitPart},
        ordnance::{
            module::JsWorld,
            world::{DefArg, Point, UnitHit, World as _},
        },
        store::DefId,
    };

    fn unit_life(w: &World, unit: Ref<Unit>) -> LifeId {
        identity(unit, w.sim.store.unit.get(unit).unwrap())
    }

    fn launch(w: &mut World, owner: OrdnanceOwner, definition: DefId) -> Ref<Bolt> {
        let shot = w.sim.store.bolt.insert(Bolt {
            def: definition,
            owner,
            life: 1.,
            speed: 10.,
            direction: [0., 0., -1.],
            ..Default::default()
        });
        super::launch(w, GuardProjectile::Bolt(shot));
        shot
    }

    fn land(w: &mut World, shot: Ref<Bolt>, victim: Ref<Unit>) {
        let bolt = w.sim.store.bolt.get(shot).unwrap();
        let (def, owner, direction) = (bolt.def, bolt.owner, bolt.direction);
        crate::units::f3::with_services_in(w, |w, services| {
            let mut scene = JsWorld::with_services(w, services);
            scene.observe_projectile(Some(GuardProjectile::Bolt(shot)));
            scene.hit_unit(
                victim,
                DefArg::Ordnance(def),
                Point::Fresh([0., 1., 0.]),
                owner,
                Nullable::Value(HitPart::Body),
                direction,
            );
        });
    }

    #[test]
    fn a_guarded_bullet_returns_with_its_weapon_and_scores_for_the_defender() {
        use crate::ordnance::defs::Field;
        use crate::ordnance::world::Shot;
        use crate::ordnance::Cx;

        let mut w = combat_arena();
        let defender = w.sim.store.unit.iter().find_map(|(r, u)| {
            let life = w.units.infantry.as_ref()?.lives.get(r.slot as usize)?.as_ref()?;
            (u.team == 1. && u.alive && !u.dead && life.slab == r.gen && life.generation == u.generation).then_some(r)
        }).unwrap();
        let shooter = w.sim.store.unit.iter().find(|(_, u)| u.team == 2. && u.alive && !u.dead).unwrap().0;
        let shooter_life = unit_life(&w, shooter);
        let defender_life = unit_life(&w, defender);
        let weapon = w.sim.store.unit.get(shooter).unwrap().combat.weapons[0].def;
        let defs = &mut crate::ordnance::module::defs_in(&mut w.ordnance).ordnance;
        let index = defs.iter().position(|d| d.base.is("bolt")).unwrap();
        let def = DefId(index as u32);
        defs[index].base = Field::Str("bullet".into());
        // Shots the warm-up battle still has in flight must not reach the shooter.
        let bolts: Vec<_> = w.sim.store.ordnance.bolts.clone();
        for r in bolts {
            if let Some(bolt) = w.sim.store.bolt.get_mut(r) { bolt.life = 0.; }
        }
        let units: Vec<_> = w.sim.store.unit.iter().map(|(r, _)| r).collect();
        for r in units {
            let u = w.sim.store.unit.get_mut(r).unwrap();
            let pos = if r == defender { [0., 0., 0.] } else if r == shooter { [0., 0., 4.] }
                else { [12. + f64::from(r.slot), 0., 8.] };
            if let UnitBody::Soldier(body) = &mut u.soldier {
                body.position = pos;
                body.previous = pos;
                body.settled = pos;
                body.aim_yaw = 0.;
                body.aim_pitch = 0.;
            }
            u.tick_count += 1.;
        }
        w.sim.store.unit.get_mut(shooter).unwrap().combat.health = 1.;
        let original_health = w.sim.store.unit.get(defender).unwrap().combat.health;
        let state = w.units.infantry.as_mut().unwrap().lives[defender.slot as usize].as_mut().unwrap();
        state.guard = Some(combo::DeflectDef {
            min_angle_deg: -180., max_angle_deg: 180., energy_cost: 3.,
            deflect_anim_start: 0, deflect_anim_len: 0, reaction_ids: [u16::MAX; 6],
        });
        let energy = state.movement.energy;
        let mut pooled = false;
        crate::units::f3::with_services_in(&mut w, |w, services| {
            let mut scene = JsWorld::with_services(w, services);
            let shot = Cx::new(&mut scene).fire_round(def, [0., 0.95, 3.], [0., 0., -1.], OrdnanceOwner::Unit(shooter),
                None, None, crate::gen::BeamSource::Null, 0., None, None);
            assert!(matches!(shot, Some(Shot::Round(_))));
            for _ in 0..45 {
                Cx::new(&mut scene).update(1. / 60.);
                let w = &mut *scene.w;
                let infantry = w.units.infantry.as_ref().unwrap();
                let turned = infantry.contacts.since(0).any(|c| c.target == defender_life && c.outcome == Outcome::Deflected);
                if turned && !pooled {
                    pooled = true;
                    assert_eq!(w.sim.store.unit.get(defender).unwrap().combat.health, original_health);
                    assert_eq!(infantry.lives[defender.slot as usize].unwrap().movement.energy, energy - 3.);
                    // Before the bullet lands the defender's body returns to the pool and is
                    // handed to a soldier of the other side: the lifecycle can no longer
                    // find the defender through it, so the credit taken at the deflection
                    // is the only record of who earned the kill.
                    let shooter_character = w.sim.store.unit.get(shooter).unwrap().character;
                    let new_owner = w.sim.store.character.iter()
                        .find(|(r, c)| c.team == 2. && !c.human && Some(*r) != shooter_character).map(|(r, _)| r)
                        .expect("another soldier of the other side");
                    let u = w.sim.store.unit.get_mut(defender).unwrap();
                    u.character = Some(new_owner);
                    u.team = 2.;
                    u.generation += 1.;
                }
            }
        });
        assert!(pooled, "the guard turned the bullet");
        let infantry = w.units.infantry.as_ref().unwrap();
        let reflected = infantry.contacts.since(0).filter(|c| c.target == defender_life && c.outcome == Outcome::Deflected).count();
        assert_eq!(reflected, 1);
        tick_world(&mut w, 1. / 60.);
        let view = w.mission_view().unwrap();
        let deaths: Vec<_> = view.host.deaths.iter().filter(|d| d.victim == shooter_life).collect();
        assert_eq!(deaths.len(), 1);
        let death = deaths[0];
        assert_eq!((death.killer, death.killer_team, death.reflected), (Some(defender_life), Some(1), true));
        assert_eq!(death.cause, Some(Cause::Shot { definition: def.0 }));
        assert_eq!(death.weapon, Some(Weapon::RangedClass(weapon)));
    }

    #[test]
    fn native_kills_keep_their_cause_when_the_display_ring_wraps() {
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
        let mut heroes = members(1.);
        heroes.sort_by_key(|r| !w.sim.store.unit.get(*r).unwrap().human);
        let enemies = members(2.);
        let infantry = w.units.infantry.as_ref().unwrap();
        let ready = heroes.iter().position(|r| {
            let id = unit_life(&w, *r);
            infantry.lives[r.slot as usize]
                .is_some_and(|life| life.slab == id.slab && life.generation == f64::from(id.generation))
        }).expect("a defender has completed a soldier step");
        heroes.swap(0, ready);
        let defender = heroes[0];
        let killer = unit_life(&w, defender);
        let victims = [enemies[0], enemies[1], heroes[1]];
        let victims_lives = victims.map(|r| unit_life(&w, r));
        for &r in &victims {
            w.sim.store.unit.get_mut(r).unwrap().combat.health = 1.;
        }
        let definition = DefId(
            crate::ordnance::module::defs_in(&mut w.ordnance)
                .ordnance
                .iter()
                .position(|d| d.base.is("bolt"))
                .unwrap() as u32,
        );
        let weapon = w.sim.store.unit.get(defender).unwrap().combat.weapons[0].def;
        let rifle = launch(&mut w, OrdnanceOwner::Unit(defender), definition);
        land(&mut w, rifle, victims[0]);

        let guard = combo::DeflectDef {
            min_angle_deg: -180.,
            max_angle_deg: 180.,
            energy_cost: 7.,
            deflect_anim_start: 0,
            deflect_anim_len: 0,
            reaction_ids: [u16::MAX; 6],
        };
        let slot = defender.slot as usize;
        let lives = &mut w.units.infantry.as_mut().unwrap().lives;
        let state = lives[slot].as_mut().unwrap();
        state.guard = Some(guard);
        let energy = state.movement.energy;
        let incoming = launch(&mut w, OrdnanceOwner::Null, definition);
        let p = w.sim.store.unit.get(defender).unwrap().position();
        let hit = UnitHit {
            unit: defender,
            distance: 1.,
            point: [p.x, p.y + 1., p.z],
            normal: [0., 0., 1.],
            part: Nullable::Value(HitPart::Body),
        };
        assert!(redirect(
            &mut JsWorld::with_services(&mut w, None),
            GuardProjectile::Bolt(incoming),
            hit
        ));
        assert_eq!(
            w.sim.store.bolt.get(incoming).unwrap().owner,
            OrdnanceOwner::Unit(defender)
        );
        let infantry = w.units.infantry.as_ref().unwrap();
        assert_eq!(infantry.lives[slot].unwrap().movement.energy, energy - 7.);
        let report = infantry.contacts.since(0).last().unwrap();
        assert_eq!(
            (report.source, report.target, report.outcome),
            (None, killer, Outcome::Deflected)
        );
        land(&mut w, incoming, victims[1]);

        let cause = Cause::Saber {
            weapon: 71,
            entered_tick: 3,
            state: 2,
            attack: 6,
            edge: 0,
        };
        let packet = combat::impacts::HitPacket {
            damage: 20.,
            scales: [1.; 5],
            shield: 0.5,
        };
        let strike = Strike {
            target: victims_lives[2],
            source: Some(killer),
            cause,
            weapon: Some(Weapon::MeleeBinding(71)),
            credit: None,
            reflected: false,
            critical: false,
        };
        damage_in(
            &mut w,
            defender,
            victims[2],
            packet,
            [0.; 3],
            [0., 0., 2.],
            BladePush::default(),
            strike,
        );
        let journal = &mut w.units.infantry.as_mut().unwrap().contacts;
        let visible = journal.since(0).last().unwrap();
        for _ in 0..40 {
            journal.push(visible);
        }
        assert_eq!(journal.since(0).count(), 32);
        tick_world(&mut w, 1. / 60.);
        let deaths = &w.mission_view().unwrap().host.deaths;
        assert_eq!(deaths.len(), 3, "{deaths:?}");
        for (i, death) in deaths.iter().enumerate() {
            assert_eq!(
                (
                    death.victim,
                    death.killer,
                    death.victim_team,
                    death.killer_team
                ),
                (
                    victims_lives[i],
                    Some(killer),
                    if i == 2 { 1 } else { 2 },
                    Some(1)
                )
            );
        }
        assert_eq!(deaths[0].weapon, Some(Weapon::RangedClass(weapon)));
        assert!(
            !deaths[0].reflected
                && matches!(deaths[0].cause,Some(Cause::Bolt{slot,..}) if slot==rifle.slot)
        );
        assert!(
            deaths[1].reflected
                && matches!(deaths[1].cause,Some(Cause::Bolt{slot,..}) if slot==incoming.slot)
        );
        assert_eq!(deaths[1].weapon, Some(Weapon::Projectile(definition)));
        assert_eq!(
            (deaths[2].cause, deaths[2].weapon),
            (Some(cause), Some(Weapon::MeleeBinding(71)))
        );
        tick_world(&mut w, 1. / 60.);
        assert!(w.mission_view().unwrap().host.deaths.is_empty());
    }

    // The host's spawn protection on a hosted battle: a player's soldier just in takes
    // nothing for the seconds, then hits count again; with it off (the default) an opening
    // hit counts; a bot is never covered.
    #[test]
    fn spawn_protection_holds_off_hits_on_a_new_player_for_the_hosts_seconds() {
        for seconds in [0u8, 5] {
            let mut w = combat_arena();
            let alive: Vec<_> = w.sim.store.unit.iter().filter(|(_, u)| u.alive && !u.dead && !u.removed).map(|(r, _)| r).collect();
            let target = *alive.iter().find(|r| w.sim.store.unit.get(**r).unwrap().human).expect("a player in the arena");
            let team = w.sim.store.unit.get(target).unwrap().team;
            let bot = *alive.iter().find(|r| { let u = w.sim.store.unit.get(**r).unwrap(); !u.human && u.team != team })
                .expect("an enemy bot in the arena");
            w.sim.calls.result(F3ImpactRules::WORDS, |row, heap| F3ImpactRules { friendly_fire: true }.put(row, heap));
            crate::units::f3::f3_impact_rules_in(&mut w);
            crate::units::f3::set_spawn_protection_in(&mut w.units, seconds);
            let start = 6000u32;
            crate::units::f3::set_tick_in(&mut w.units, start);
            for r in [target, bot] {
                crate::units::f3::note_spawn_in(&mut w.units, r.slot);
            }
            let packet = combat::impacts::HitPacket { damage: 10., scales: [0.25; 5], shield: 0.7 };
            let strike = |w: &World, attacker: Ref<Unit>, victim: Ref<Unit>| Strike {
                target: unit_life(w, victim),
                source: Some(unit_life(w, attacker)),
                cause: Cause::Saber { weapon: 17, entered_tick: 1, state: 3, attack: 4, edge: 0 },
                weapon: Some(Weapon::MeleeBinding(17)),
                credit: None,
                reflected: false,
                critical: false,
            };
            let hit = |w: &mut World, attacker: Ref<Unit>, victim: Ref<Unit>, at: u32| {
                crate::units::f3::set_tick_in(&mut w.units, at);
                let before = w.sim.store.unit.get(victim).unwrap().combat.health;
                let s = strike(w, attacker, victim);
                before - damage_in(w, attacker, victim, packet, [0.; 3], [0., 0., 2.], BladePush::default(), s)
            };
            let covered = seconds > 0;
            assert_eq!(hit(&mut w, bot, target, start + 60) == 0., covered, "a hit one second in");
            assert_eq!(hit(&mut w, bot, target, start + 299) == 0., covered, "a hit on the last tick of the time");
            assert!(hit(&mut w, bot, target, start + 300) > 0., "a hit once the time is up");
            assert!(hit(&mut w, target, bot, start + 60) > 0., "a bot is never covered");
            if covered {
                // Nor does a blade's knock move it while covered.
                crate::units::f3::set_tick_in(&mut w.units, start + 60);
                crate::units::f3::note_spawn_in(&mut w.units, target.slot);
                let before = w.sim.store.unit.get(target).unwrap().velocity();
                let s = strike(&w, bot, target);
                damage_in(&mut w, bot, target, packet, [0.; 3], [0., 0., 2.], BladePush { impulse: [6., 0., 0.], strength: 6. }, s);
                assert_eq!(w.sim.store.unit.get(target).unwrap().velocity(), before, "no knock on a covered player");
            }
        }
    }

    #[test]
    fn only_a_strong_unblocked_saber_strike_starts_a_tumble() {
        use crate::gen::Air;
        use crate::movement::soldier::swbf2::TumblePhase;
        use crate::units::infantry::{blade::BladePose, AttackFrame};
        use serde_json::json;

        for (push, facing, blocked, thrown) in [
            (None, 0., false, false),
            (Some(3.), 0., false, false),
            (Some(5.), 0., false, false),
            (Some(6.), 0., false, true),
            (Some(10.), std::f64::consts::PI, true, false),
        ] {
            let mut w = combat_arena();
            let find = |team| w.sim.store.unit.iter().find(|(r, u)| {
                u.team == team && u.alive && !u.dead && !u.human
                    && w.units.infantry.as_ref().unwrap().lives[r.slot as usize].is_some()
            }).unwrap().0;
            let (owner, target) = (find(1.), find(2.));
            let root = Root { position: [0., 0., 0.], yaw: 0. };
            for (r, z) in [(owner, 0.), (target, 1.)] {
                let u = w.sim.store.unit.get_mut(r).unwrap();
                let UnitBody::Soldier(body) = &mut u.soldier else { unreachable!() };
                body.position = [0., 0., z];
                body.previous = body.position;
                body.settled = body.position;
                body.velocity = [0.; 3];
                body.normal = [0., 1., 0.];
                body.grounded = true;
                body.air = None;
                body.aim_yaw = facing;
                u.tick_count += 1.;
            }
            let life = unit_life(&w, owner);
            let before = w.sim.store.unit.get(target).unwrap().combat.health;
            let infantry = w.units.infantry.as_mut().unwrap();
            let defender = infantry.lives[target.slot as usize].as_mut().unwrap();
            defender.guard = Some(combo::DeflectDef {
                min_angle_deg: -90., max_angle_deg: 90., energy_cost: 3.,
                deflect_anim_start: 0, deflect_anim_len: 0, reaction_ids: [u16::MAX; 6],
            });
            let energy = defender.movement.energy;
            let attacker = infantry.lives[owner.slot as usize].as_mut().unwrap();
            let mut props = vec![crate::test_json(r#"{"key":"DamageTime","values":[0,0.2]}"#),
                crate::test_json(r#"{"key":"Damage","values":[8]}"#), crate::test_json(r#"{"key":"DamageLength","values":[1.5]}"#)];
            if let Some(value) = push {
                props.push(json!({"key":"Push","values":[value]}));
            }
            let doc = json!({"states":[{"name":"IDLE","children":[
                {"key":"Duration","values":[0.3]}, {"key":"Attack","children":props}]}]});
            let spec = combo::WeaponMeleeSpec::default();
            let machine = combo::ComboMachine::from_json_value(&doc, &spec, 30., |_| None).unwrap();
            let mut hero = Hero::new(attacker.class, &machine, 1);
            let dt = 1. / 60.;
            let out = combo::step(bfe_family::GameFamily::Swbf2, &machine, &mut hero.state, &Default::default(),
                &combo::BodyContext { posture: combo::ComboPosture::Stand, aim_yaw: 0., velocity_y: 0., grounded: true, moving: false },
                &mut attacker.movement, &infantry.classes[attacker.class].tuning, false, dt);
            hero.frame = Some(AttackFrame { life, before: root, after: root, entered_tick: 1, outgoing: out.previous_state,
                entries: out.entries, start: 0., dt, attacks: out.active_attacks });
            let mut weapon = MeleeWeapon { weapon: 1, spec, machine, pose: BladePose::level_edge(1.),
                effects: Default::default(), state_hashes: vec![0], offhand: None };
            observe_lives(&mut w);
            hero.sweep(&mut w, &mut weapon, 1);

            let u = w.sim.store.unit.get(target).unwrap();
            let UnitBody::Soldier(body) = &u.soldier else { unreachable!() };
            let l = w.units.infantry.as_ref().unwrap().lives[target.slot as usize].unwrap();
            assert_eq!(before - u.combat.health, if blocked { 0. } else { 8. });
            assert_eq!(energy - l.movement.energy, if blocked { 3. } else { 0. });
            let applied = if blocked { 0. } else { push.unwrap_or(0.) };
            assert_eq!(body.velocity, [0., applied * powers::geometry::PUSH_LIFT, applied]);
            assert_eq!(body.air, thrown.then_some(Air::Thrown));
            assert_eq!(body.grounded, !thrown);
            assert_eq!(l.movement.tumble.map(|t| t.phase), thrown.then_some(TumblePhase::Thrown));
            if thrown {
                assert!(l.guard.is_none() && !l.allow_fire);
                let velocity = body.velocity;
                BladePush { impulse: [10., 0., 0.], strength: 10. }.apply(&mut w, target);
                let UnitBody::Soldier(b) = &w.sim.store.unit.get(target).unwrap().soldier else { unreachable!() };
                assert_eq!(b.velocity, velocity, "a second strike cannot relaunch a tumbling soldier");
            }
        }
    }

    #[test]
    fn saber_push_uses_ground_normal_and_airborne_strength_thresholds() {
        use crate::gen::Air;
        use crate::movement::soldier::swbf2::TumblePhase;
        for (air, strength, phase) in [
            (None, 10., Some(TumblePhase::Tumble)),
            (Some(Air::Jump), 5., None),
            (Some(Air::Fall), 6., Some(TumblePhase::Thrown)),
            (Some(Air::Jet), 8., None),
            (Some(Air::Jet), 10., Some(TumblePhase::Thrown)),
        ] {
            let mut w = combat_arena();
            let target = w.sim.store.unit.iter().find(|(r, u)| {
                u.alive && !u.dead && !u.human && w.units.infantry.as_ref().unwrap().lives[r.slot as usize].is_some()
            }).unwrap().0;
            let unit = w.sim.store.unit.get_mut(target).unwrap();
            let UnitBody::Soldier(body) = &mut unit.soldier else { unreachable!() };
            body.velocity = [0.; 3];
            body.air = air;
            body.grounded = air.is_none();
            body.normal = [0., 0.8, -0.6];
            BladePush { impulse: [0., 0., strength], strength }.apply(&mut w, target);
            let life = w.units.infantry.as_ref().unwrap().lives[target.slot as usize].unwrap();
            assert_eq!(life.movement.tumble.map(|t| t.phase), phase, "{air:?}, push {strength}");
        }
    }

    #[test]
    fn saber_policy_respects_the_native_friendly_fire_and_seat_rules() {
        let mut w = combat_arena();
        let mut allies: Vec<_> = w
            .sim
            .store
            .unit
            .iter()
            .filter(|(_, u)| u.alive && !u.dead && !u.removed && u.team == 1.)
            .map(|(r, _)| r)
            .collect();
        allies.sort_by_key(|r| !w.sim.store.unit.get(*r).unwrap().human);
        let (attacker, target) = (allies[0], allies[1]);
        let life = unit_life(&w, target);
        let mut u = w.sim.store.unit.get(target).unwrap().clone();
        let human = w.sim.store.unit.get(attacker).unwrap().human;
        let hp = u.combat.health;
        let packet = combat::impacts::HitPacket {
            damage: 10.,
            scales: [0.25; 5],
            shield: 0.7,
        };
        let strike = Strike {
            target: life,
            source: Some(unit_life(&w, attacker)),
            cause: Cause::Saber {
                weapon: 17,
                entered_tick: 1,
                state: 3,
                attack: 4,
                edge: 0,
            },
            weapon: Some(Weapon::MeleeBinding(17)),
            credit: None,
            reflected: false,
            critical: false,
        };
        for friendly_fire in [false, true] {
            w.sim.calls.result(F3ImpactRules::WORDS, |row, heap| {
                F3ImpactRules { friendly_fire }.put(row, heap)
            });
            crate::units::f3::f3_impact_rules_in(&mut w);
            assert_eq!(eligible(&w, target, &u, 1., human), friendly_fire);
            let first = w.sim.events.words().len();
            let current = damage_in(
                &mut w,
                attacker,
                target,
                packet,
                [0.; 3],
                [0., 0., 2.],
                BladePush::default(),
                strike,
            );
            assert_eq!(current, if friendly_fire { hp - 2.5 } else { hp });
            let mut records = &w.sim.events.words()[first..];
            let mut notices = 0;
            while !records.is_empty() {
                let (event, rest) = records.split_at(2 + records[1] as usize);
                if event[0] as u32 == crate::gen::EVENT_F3_DAMAGE {
                    use crate::gen::F3DamageNotice;
                    let (row, heap) = event[2..].split_at(F3DamageNotice::WORDS);
                    let report = F3DamageNotice::take(row, heap);
                    assert_eq!(
                        (report.info.amount, report.info.typed, report.info.generic),
                        (Some(10.), Some(0.25), Some(0.7))
                    );
                    assert_eq!(report.info.source, [0., 0., 2.]);
                    assert_eq!(report.info.point, [0., 0., -28.]);
                    notices += 1;
                }
                records = rest;
            }
            assert_eq!(notices, usize::from(friendly_fire));
        }
        u.seat = Some(
            w.sim
                .store
                .seat_lease
                .insert(crate::gen::SeatLease::default()),
        );
        assert!(!eligible(&w, target, &u, 1., human));
    }

    #[test]
    fn space_turret_kill_records_weapon_and_resolves_screen_names() {
        use crate::space::{
            bounds::SpaceBounds,
            combat::{EmittingBody, SpaceDamageCategory, SpaceProjectile},
            flight::{SpaceFighter, SpaceFlightProfile, SpaceFlightState, SpaceVehiclePad, SpaceWeaponSpec},
            objects::{SpaceBuildingAttachment, SpaceTurretPilotType, SpaceTurretState, TurretTargetFilter},
            world_anim::SpaceWorldAnims,
            SpaceBattlefield, SPACE_FIXED_DT,
        };
        let mut w = combat_arena();
        let victim = w
            .sim
            .store
            .unit
            .iter()
            .find(|(_, u)| u.alive && !u.dead && !u.removed && u.team == 1.)
            .map(|(r, _)| r)
            .unwrap();
        let victim_life = unit_life(&w, victim);
        let key = w.space_unit_key(victim).unwrap();
        let profile = SpaceFlightProfile {
            class_name: "inv_craft_dart".into(),
            max_health: 200.0,
            contact_bounds_min: [-8.0, -2.0, -8.0],
            contact_bounds_max: [8.0, 2.0, 8.0],
            weapons: vec![SpaceWeaponSpec {
                name: "inv_weap_wing_bolt".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let pad = SpaceVehiclePad {
            name: "berth".into(),
            team: 1,
            profile_index: 0,
            control_zone: String::new(),
            position: [0.0; 3],
            yaw: 0.0,
            matrix: three::Matrix4::default().elements,
            spawn_count: 1,
            spawn_time: 6.0,
            expire_time_enemy: 8.0,
            expire_time_field: 11.0,
            decay_time: 3.0,
            respawn_timer: 0.0,
            floor_y: 0.0,
        };
        let mut fighter = SpaceFighter::spawned_on_pad(0, 1, 0, &pad, 0, &profile, 0.0, None, None);
        fighter.position = [0.0, 0.0, 0.0];
        let turret = SpaceTurretState {
            pilot_type: SpaceTurretPilotType::SelfPiloted,
            weapon: SpaceWeaponSpec {
                name: "inv_weap_deck_lance".into(),
                ..Default::default()
            },
            filter: TurretTargetFilter::default(),
            yaw: 0.0,
            pitch: 0.0,
            prev_yaw: 0.0,
            prev_pitch: 0.0,
            yaw_min: -3.0,
            yaw_max: 3.0,
            pitch_min: -1.0,
            pitch_max: 1.0,
            turn_rate: 1.0,
            pitch_rate: 1.0,
            clock: Default::default(),
            barrage_remaining: 0,
            barrage_timer: 0.0,
            trigger_was_held: false,
            warm_up: 0.0,
            heat: 0.0,
            overheated: false,
            shots_fired: 0,
            muzzle_offsets: Vec::new(),
            muzzle_pivot: [0.0; 3],
            remote_operator: None,
            pending_remote_aim: None,
            pending_remote_fire: false,
            pending_remote_spread_scale: None,
            kick: Default::default(),
        };
        let building = SpaceBuildingAttachment {
            building_index: 0,
            instance: 0,
            name: "deck_gun".into(),
            class: "inv_bldg_deck_gun".into(),
            base: "armedbuilding".into(),
            bodies: [None; 3],
            animated_index: None,
            matrix: three::Matrix4::default().elements,
            position: [0.0, 0.0, 30.0],
            center: [0.0, 0.0, 30.0],
            local_center_offset: [0.0; 3],
            radius: 2.0,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: Some(turret),
            terminal: None,
        };
        let coll_world = crate::units::f3::collision_world_in(&w.units);
        let body_count = w.collision.state.bodies.len();
        crate::space::tests::add_synthetic_building(
            &mut w,
            0,
            2.0,
            400.0,
            [0.0, 0.0, 30.0],
            [None; 3],
            false,
        );
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&bfe_content::Value::Null),
            SpaceWorldAnims::default(),
            vec![profile],
            vec![pad],
            vec![fighter],
            vec![building],
            Vec::new(),
            coll_world,
            body_count,
        )));
        if let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(victim).unwrap().soldier {
            body.position = [0.0, 0.0, 0.0];
        }
        assert!(w.space_board_seat(&key, 0, 0).is_some());
        let space = w.space_mut().unwrap();
        space.fighters[0].state = SpaceFlightState::Flying;
        space.ordnance.spawn(SpaceProjectile {
            active: true,
            owner_unit: None,
            owner_team: 2,
            owner_is_ai: true,
            emitter: Some(EmittingBody::Building { index: 0, life: 1.0 }),
            weapon_index: 0,
            position: [0.0, 0.0, 2.0],
            velocity: [0.0, 0.0, -300.0],
            life_span: 1.0,
            base_damage: 500.0,
            scales: [1.0; 5],
            ..Default::default()
        });
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        tick_world(&mut w, SPACE_FIXED_DT);
        let deaths = &w.mission_view().unwrap().host.deaths;
        let death = deaths
            .iter()
            .find(|d| d.victim == victim_life)
            .expect("destroyed pilot death record");
        assert_eq!(death.killer, None);
        assert_eq!(death.weapon, Some(Weapon::SpaceBuilding(0)));
        assert_eq!(
            w.screen_weapon(Weapon::SpaceBuilding(0)),
            Some("inv_weap_deck_lance")
        );
        assert_eq!(
            w.screen_weapon_entity(Weapon::SpaceBuilding(0)),
            Some("inv_bldg_deck_gun")
        );
        assert_eq!(
            w.screen_weapon(Weapon::SpaceFighter { profile: 0, weapon: 0 }),
            Some("inv_weap_wing_bolt")
        );
        assert_eq!(
            w.screen_weapon_entity(Weapon::SpaceFighter { profile: 0, weapon: 0 }),
            None
        );
    }

    fn spawn_contact(tick: u32) -> Contact {
        Contact {
            sequence: 0,
            tick,
            source: None,
            target: LifeId::default(),
            cause: Cause::Spawn,
            outcome: Outcome::Spawned,
            point: [0.; 3],
            direction: DeflectDirection::Forward,
            reaction: None,
            before: 0.,
            after: 0.,
            energy_spent: 0.,
            critical: false,
        }
    }

    #[test]
    fn the_contact_log_numbers_its_events_and_saturates_at_the_bound() {
        let mut log = Contacts::default();
        for tick in 0..40 {
            log.push(spawn_contact(tick));
        }
        assert_eq!(log.latest, 40);
        assert_eq!(log.since(0).count(), 32, "a reader that fell behind sees the whole ring");
        assert_eq!(log.since(38).map(|c| c.sequence).collect::<Vec<_>>(), [39, 40]);
        assert_eq!(log.since(41).count(), 0, "a cursor ahead of the log sees nothing");

        let mut log = Contacts { latest: u32::MAX - 2, ..Contacts::default() };
        for tick in 0..6 {
            log.push(spawn_contact(tick));
        }
        assert_eq!(log.latest, u32::MAX, "the sequence saturates");
        let seen: Vec<u32> = log.since(u32::MAX - 3).map(|c| c.sequence).collect();
        assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]) && seen.last() == Some(&u32::MAX), "{seen:?}");
        assert_eq!(log.since(u32::MAX).count(), 0, "a reader at the bound sees nothing new");
    }

    #[test]
    fn space_damage_restores_previous_infantry_strike_for_later_deaths() {
        use crate::space::{
            bounds::SpaceBounds,
            combat::{EmittingBody, SpaceDamageCategory, SpaceProjectile},
            flight::SpaceWeaponSpec,
            objects::{
                SpaceBuildingAttachment, SpaceTurretPilotType, SpaceTurretState, TurretTargetFilter,
            },
            world_anim::SpaceWorldAnims,
            SpaceBattlefield, SPACE_FIXED_DT,
        };
        let mut w = combat_arena();
        let victim = w
            .sim
            .store
            .unit
            .iter()
            .find(|(_, u)| u.alive && !u.dead && !u.removed && u.team == 1.)
            .map(|(r, _)| r)
            .unwrap();
        let victim_life = unit_life(&w, victim);
        let units: Vec<_> = w.sim.store.unit.iter().map(|(r, _)| r).collect();
        for r in units {
            let u = w.sim.store.unit.get_mut(r).unwrap();
            let pos = if r == victim {
                [0.0, 0.0, 0.0]
            } else {
                [40.0 + f64::from(r.slot), 0.0, 40.0]
            };
            if let UnitBody::Soldier(body) = &mut u.soldier {
                body.position = pos;
                body.previous = pos;
                body.settled = pos;
            }
            // Space rounds meet a soldier by the unit's bounds.
            u.bounds.center = [pos[0], pos[1] + 1.0, pos[2]];
            u.bounds.radius = 1.0;
            if r == victim {
                u.combat.health = 200.0;
                u.combat.max_health = 200.0;
            }
        }
        let turret = SpaceTurretState {
            pilot_type: SpaceTurretPilotType::SelfPiloted,
            weapon: SpaceWeaponSpec {
                name: "inv_weap_deck_lance".into(),
                ..Default::default()
            },
            filter: TurretTargetFilter::default(),
            yaw: 0.0,
            pitch: 0.0,
            prev_yaw: 0.0,
            prev_pitch: 0.0,
            yaw_min: -3.0,
            yaw_max: 3.0,
            pitch_min: -1.0,
            pitch_max: 1.0,
            turn_rate: 1.0,
            pitch_rate: 1.0,
            clock: Default::default(),
            barrage_remaining: 0,
            barrage_timer: 0.0,
            trigger_was_held: false,
            warm_up: 0.0,
            heat: 0.0,
            overheated: false,
            shots_fired: 0,
            muzzle_offsets: Vec::new(),
            muzzle_pivot: [0.0; 3],
            remote_operator: None,
            pending_remote_aim: None,
            pending_remote_fire: false,
            pending_remote_spread_scale: None,
            kick: Default::default(),
        };
        let building = SpaceBuildingAttachment {
            building_index: 0,
            instance: 0,
            name: "deck_gun".into(),
            class: "inv_bldg_deck_gun".into(),
            base: "armedbuilding".into(),
            bodies: [None; 3],
            animated_index: None,
            matrix: three::Matrix4::default().elements,
            position: [0.0, 0.0, 30.0],
            center: [0.0, 0.0, 30.0],
            local_center_offset: [0.0; 3],
            radius: 2.0,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: Some(turret),
            terminal: None,
        };
        let coll_world = crate::units::f3::collision_world_in(&w.units);
        let body_count = w.collision.state.bodies.len();
        crate::space::tests::add_synthetic_building(
            &mut w,
            0,
            2.0,
            400.0,
            [0.0, 0.0, 30.0],
            [None; 3],
            false,
        );
        w.space = Some(Box::new(SpaceBattlefield::from_parts(
            SpaceBounds::from_world_json(&bfe_content::Value::Null),
            SpaceWorldAnims::default(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![building],
            Vec::new(),
            coll_world,
            body_count,
        )));

        // Non-lethal space turret hit must restore a pre-existing strike afterward.
        let prior = Strike {
            target: victim_life,
            source: None,
            cause: Cause::Explosion { definition: 99 },
            weapon: Some(Weapon::MeleeBinding(77)),
            credit: None,
            reflected: false,
            critical: false,
        };
        w.units.infantry.as_mut().unwrap().strike = Some(prior);
        w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
            active: true,
            owner_unit: None,
            owner_team: 2,
            owner_is_ai: true,
            emitter: Some(EmittingBody::Building { index: 0, life: 1.0 }),
            weapon_index: 0,
            position: [0.0, 1.0, 2.0],
            velocity: [0.0, 0.0, -300.0],
            life_span: 1.0,
            base_damage: 40.0,
            scales: [1.0; 5],
            ..Default::default()
        });
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let hp_after_first = w.sim.store.unit.get(victim).unwrap().combat.health;
        assert!(
            hp_after_first < 200.0 && hp_after_first > 0.0,
            "expected non-lethal space hit, hp={hp_after_first}"
        );
        assert_eq!(w.units.infantry.as_ref().unwrap().strike, Some(prior));

        // With no prior strike, a non-lethal space turret hit leaves strike empty so a later
        // weaponless kill of the same soldier does not inherit the turret weapon.
        w.units.infantry.as_mut().unwrap().strike = None;
        w.space_mut().unwrap().ordnance.spawn(SpaceProjectile {
            active: true,
            owner_unit: None,
            owner_team: 2,
            owner_is_ai: true,
            emitter: Some(EmittingBody::Building { index: 0, life: 1.0 }),
            weapon_index: 0,
            position: [0.0, 1.0, 2.0],
            velocity: [0.0, 0.0, -300.0],
            life_span: 1.0,
            base_damage: 40.0,
            scales: [1.0; 5],
            ..Default::default()
        });
        assert!(w.space_step_tick(SPACE_FIXED_DT));
        let hp_after_second = w.sim.store.unit.get(victim).unwrap().combat.health;
        assert!(
            hp_after_second < hp_after_first && hp_after_second > 0.0,
            "expected second non-lethal space hit, hp={hp_after_second}"
        );
        assert_eq!(w.units.infantry.as_ref().unwrap().strike, None);

        crate::units::f3::with_services_in(&mut w, |w, services| {
            crate::combat::live::ordered_damage_in(
                w,
                victim,
                500.0,
                crate::gen::Attacker::Null,
                services.unwrap(),
            );
        });
        tick_world(&mut w, SPACE_FIXED_DT);
        let death = w
            .mission_view()
            .unwrap()
            .host
            .deaths
            .iter()
            .find(|d| d.victim == victim_life)
            .expect("later weaponless death record");
        assert_eq!(death.weapon, None);
    }

    #[test]
    fn blocked_saber_sweep_sets_defender_guard_reaction_for_mirror_and_cross_class() {
        use crate::units::infantry::{blade::BladePose, AttackFrame};

        for same_class in [false, true] {
            let mut w = combat_arena();
            let find = |team| {
                w.sim.store.unit.iter().find(|(r, u)| {
                    u.team == team
                        && u.alive
                        && !u.dead
                        && !u.human
                        && w.units.infantry.as_ref().unwrap().lives[r.slot as usize].is_some()
                }).unwrap().0
            };
            let (owner, target) = (find(1.), find(2.));
            let root = Root { position: [0., 0., 0.], yaw: 0. };
            for (r, z, yaw) in [(owner, 0., 0.), (target, 1., std::f64::consts::PI)] {
                let u = w.sim.store.unit.get_mut(r).unwrap();
                let UnitBody::Soldier(body) = &mut u.soldier else { unreachable!() };
                body.position = [0., 0., z];
                body.previous = body.position;
                body.settled = body.position;
                body.velocity = [0.; 3];
                body.normal = [0., 1., 0.];
                body.grounded = true;
                body.air = None;
                body.aim_yaw = yaw;
                u.tick_count += 1.;
            }
            let life = unit_life(&w, owner);
            let doc = crate::test_json(r#"{"states":[{"name":"IDLE","children":[
                {"key":"Duration","values":[0.3]},
                {"key":"Attack","children":[
                    {"key":"DamageTime","values":[0,0.2]},
                    {"key":"Damage","values":[8]},
                    {"key":"DamageLength","values":[1.5]}
                ]}
            ]}]}"#);
            let spec = combo::WeaponMeleeSpec::default();
            let machine = combo::ComboMachine::from_json_value(&doc, &spec, 30., |_| None).unwrap();
            let infantry = w.units.infantry.as_mut().unwrap();
            let attacker_class = infantry.lives[owner.slot as usize].unwrap().class;
            let defender_class = if same_class {
                attacker_class
            } else {
                let c = infantry.lives[target.slot as usize].unwrap().class;
                if c == attacker_class {
                    let next = infantry.weapons.len();
                    infantry.weapons.push(None);
                    next
                } else {
                    c
                }
            };
            let mut defender_pose = BladePose::level_edge(1.);
            defender_pose.reactions = vec![Some((19, 0.4))];
            let mut attacker_pose = BladePose::level_edge(1.);
            attacker_pose.reactions = vec![Some((23, 0.45))];
            if !same_class {
                if defender_class >= infantry.weapons.len() {
                    infantry.weapons.resize_with(defender_class + 1, || None);
                }
                infantry.weapons[defender_class] = Some(MeleeWeapon {
                    weapon: 2,
                    spec,
                    machine: machine.clone(),
                    pose: defender_pose,
                    effects: Default::default(),
                    state_hashes: vec![0],
                    offhand: None,
                });
            }
            let defender_life = infantry.lives[target.slot as usize].as_mut().unwrap();
            defender_life.guard = Some(combo::DeflectDef {
                min_angle_deg: -90.,
                max_angle_deg: 90.,
                energy_cost: 3.,
                deflect_anim_start: 0,
                deflect_anim_len: 1,
                reaction_ids: [0; 6],
            });
            infantry.heroes[target.slot as usize] = Some(Hero::new(defender_class, &machine, 1));
            let attacker_life = infantry.lives[owner.slot as usize].as_mut().unwrap();
            let mut hero = Hero::new(attacker_class, &machine, 1);
            let dt = 1. / 60.;
            let out = combo::step(
                bfe_family::GameFamily::Swbf2,
                &machine,
                &mut hero.state,
                &Default::default(),
                &combo::BodyContext {
                    posture: combo::ComboPosture::Stand,
                    aim_yaw: 0.,
                    velocity_y: 0.,
                    grounded: true,
                    moving: false,
                },
                &mut attacker_life.movement,
                &infantry.classes[attacker_class].tuning,
                false,
                dt,
            );
            hero.frame = Some(AttackFrame {
                life,
                before: root,
                after: root,
                entered_tick: 1,
                outgoing: out.previous_state,
                entries: out.entries,
                start: 0.,
                dt,
                attacks: out.active_attacks,
            });
            // In a real sweep, attacker's weapon slot is taken out during Hero::sweep.
            infantry.weapons[attacker_class] = None;
            let mut weapon = MeleeWeapon {
                weapon: 1,
                spec,
                machine,
                pose: attacker_pose,
                effects: Default::default(),
                state_hashes: vec![0],
                offhand: None,
            };
            observe_lives(&mut w);
            hero.sweep(&mut w, &mut weapon, 17);

            let got = w.units.infantry.as_ref().unwrap().heroes[target.slot as usize]
                .as_ref()
                .unwrap()
                .reaction;
            let expected = if same_class { Some((17, 23, 0.45)) } else { Some((17, 19, 0.4)) };
            assert_eq!(got, expected, "same_class={same_class}");
        }
    }

    #[test]
    fn seated_driver_and_gunner_shots_credit_projectile_not_infantry_weapon() {
        use crate::gen::{SeatLease, Vehicle, VehicleSeat};

        let mut w = combat_arena();
        let shooter = w
            .sim
            .store
            .unit
            .iter()
            .find(|(_, u)| u.team == 1. && u.alive && !u.dead && !u.combat.weapons.is_empty())
            .unwrap()
            .0;
        let victim = w
            .sim
            .store
            .unit
            .iter()
            .find(|(_, u)| u.team == 2. && u.alive && !u.dead)
            .unwrap()
            .0;
        let infantry_weapon = w.sim.store.unit.get(shooter).unwrap().combat.weapons[0].def;
        let round_def = DefId(0);

        // Baseline: on foot, firing on channel 0 credits the soldier's held infantry weapon.
        w.sim.store.unit.get_mut(shooter).unwrap().seat = None;
        let foot_shot = launch(&mut w, OrdnanceOwner::Unit(shooter), round_def);
        assert_eq!(
            firing(&w, GuardProjectile::Bolt(foot_shot)).map(|(d, _)| d),
            Some(infantry_weapon)
        );
        assert_eq!(
            GuardProjectile::Bolt(foot_shot)
                .credit(w.units.infantry.as_ref().unwrap())
                .unwrap()
                .weapon,
            Some(Weapon::RangedClass(infantry_weapon))
        );

        // Seated in driver (seat 0) and gunner (seat 1): both channels must credit the
        // projectile definition rather than the soldier's infantry rifle.
        let hull = w.sim.store.vehicle.insert(Vehicle {
            alive: true,
            seats: vec![VehicleSeat::default(), VehicleSeat::default()],
            ..Default::default()
        });
        for seat_index in [0usize, 1usize] {
            let lease = w.sim.store.seat_lease.insert(SeatLease {
                unit: Some(shooter),
                vehicle: Some(hull),
                index: seat_index as f64,
                ..Default::default()
            });
            w.sim.store.unit.get_mut(shooter).unwrap().seat = Some(lease);
            for channel in [0u32, 1u32] {
                let shot = w.sim.store.bolt.insert(Bolt {
                    def: round_def,
                    owner: OrdnanceOwner::Unit(shooter),
                    network_fire_channel: channel as f64,
                    life: 1.,
                    speed: 10.,
                    direction: [0., 0., -1.],
                    ..Default::default()
                });
                super::launch(&mut w, GuardProjectile::Bolt(shot));
                assert!(
                    firing(&w, GuardProjectile::Bolt(shot)).is_none(),
                    "seat {seat_index} ch {channel} must not resolve to infantry weapon"
                );
                let credit = GuardProjectile::Bolt(shot)
                    .credit(w.units.infantry.as_ref().unwrap())
                    .expect("credit recorded");
                assert_eq!(
                    credit.weapon,
                    Some(Weapon::Projectile(round_def)),
                    "seat {seat_index} ch {channel} must credit projectile, not rifle"
                );
                if seat_index == 1 && channel == 0 {
                    // Lethal gunner kill must record Weapon::Projectile, never RangedClass.
                    let victim_life = unit_life(&w, victim);
                    w.sim.store.unit.get_mut(victim).unwrap().combat.health = 1.;
                    land(&mut w, shot, victim);
                    tick_world(&mut w, 1. / 60.);
                    let death = w
                        .mission_view()
                        .unwrap()
                        .host
                        .deaths
                        .iter()
                        .find(|d| d.victim == victim_life)
                        .expect("death recorded");
                    assert_eq!(death.weapon, Some(Weapon::Projectile(round_def)));
                }
            }
        }
    }

    /// The named effects the battle has shown since its event stream was `start` words long.
    pub(in crate::units::infantry) fn named_effects(w: &World, start: usize) -> Vec<(String, [f64; 3])> {
        use crate::gen::{F3PowerupEffect, EVENT_F3_POWERUP_EFFECT};
        let words = w.sim.events.words();
        let mut at = start.max(1);
        let mut out = Vec::new();
        while at + 2 <= words.len() {
            let row = &words[at + 2..at + 2 + words[at + 1] as usize];
            if words[at] as u32 == EVENT_F3_POWERUP_EFFECT {
                let e = F3PowerupEffect::take(row, &[]);
                out.push((String::from_utf16_lossy(w.sim.strings.units(e.name)), e.position));
            }
            at += 2 + row.len();
        }
        out
    }

    #[test]
    fn saber_sweep_emits_hit_effect_and_contact_on_enemy_vehicle_and_prop_not_wall_friendly_or_dead() {
        use crate::movement::soldier::swbf2::{ControlSpeed, State as MoveState, Tuning};
        use crate::units::infantry::{
            blade::BladePose, bot_input::BotInputs, AttackFrame, Class, Infantry, Life,
        };

        let doc = crate::test_json(r#"{"states":[{"name":"IDLE","children":[
            {"key":"Duration","values":[0.3]},
            {"key":"Attack","children":[
                {"key":"DamageTime","values":[0,0.2]},
                {"key":"Damage","values":[16]},
                {"key":"DamageLength","values":[1.6]}
            ]}
        ]}]}"#);
        let spec = combo::WeaponMeleeSpec {
            damage_scales: [1., 1., 1., 0.5, 0.25],
            ..Default::default()
        };
        let machine = combo::ComboMachine::from_json_value(&doc, &spec, 30., |_| None).unwrap();

        let place_soldier = |w: &mut World, r: Ref<Unit>, pos: [f64; 3]| {
            let u = w.sim.store.unit.get_mut(r).unwrap();
            let UnitBody::Soldier(body) = &mut u.soldier else { unreachable!() };
            body.position = pos;
            body.previous = pos;
            body.settled = pos;
            body.velocity = [0.; 3];
            body.normal = [0., 1., 0.];
            body.grounded = true;
            body.air = None;
            body.aim_yaw = 0.;
            u.tick_count += 1.;
        };
        let run_sweep = |w: &mut World,
                         owner: Ref<Unit>,
                         attacker_class: usize,
                         hero: &mut Hero,
                         weapon: &mut MeleeWeapon,
                         pos: [f64; 3],
                         tick: u32| {
            place_soldier(w, owner, pos);
            let life = unit_life(w, owner);
            let root = Root { position: pos, yaw: 0. };
            let dt = 1. / 60.;
            let infantry = w.units.infantry.as_mut().unwrap();
            let attacker_life = infantry.lives[owner.slot as usize].as_mut().unwrap();
            let out = combo::step(
                bfe_family::GameFamily::Swbf2,
                &weapon.machine,
                &mut hero.state,
                &Default::default(),
                &combo::BodyContext {
                    posture: combo::ComboPosture::Stand,
                    aim_yaw: 0.,
                    velocity_y: 0.,
                    grounded: true,
                    moving: false,
                },
                &mut attacker_life.movement,
                &infantry.classes[attacker_class].tuning,
                false,
                dt,
            );
            hero.frame = Some(AttackFrame {
                life,
                before: root,
                after: root,
                entered_tick: tick,
                outgoing: out.previous_state,
                entries: out.entries,
                start: 0.,
                dt,
                attacks: out.active_attacks,
            });
            hero.sweep(w, weapon, tick);
        };

        // Part A: enemy, friendly, and dead vehicle hull strikes.
        {
            let (mut w, owner, _rider, vehicle) =
                crate::battle::script::tests::seated_combat_scene(false);
            let coll_world = crate::units::f3::collision_world_in(&w.units);
            let (hull_body, _) = crate::space::tests::add_synthetic_box(
                &mut w,
                coll_world,
                [-0.6, 0., 0.8],
                [0.6, 2.2, 1.4],
                true,
            );
            w.sim.store.vehicle.get_mut(vehicle).unwrap().body = hull_body;
            let member = *w.sim.store.units.list.last().unwrap();
            w.sim.calls.result(crate::gen::F3HullSetup::WORDS, |row, heap| {
                crate::gen::F3HullSetup {
                    hull: vehicle,
                    member: Some(member),
                    health: 3,
                    ..Default::default()
                }
                .put(row, heap);
            });
            crate::units::f3_hulls::f3_hull_in(&mut w);

            let speed = ControlSpeed { forward: 1., strafe: 1., turn: 1. };
            let tuning = Tuning {
                stand: speed,
                crouch: speed,
                jump: speed,
                jet: speed,
                jetpack: None,
                sprint: speed,
                roll: speed,
                tumble: speed,
                sprint_accelerate_time: 0.4,
                energy_capacity: 80.,
                energy_floor: 0.,
                energy_restore: 12.,
                energy_restore_idle: 18.,
                energy_drain_sprint: 8.,
                energy_min_sprint: 14.,
                energy_cost_jump: 10.,
                energy_cost_jump_sprint: None,
                energy_cost_roll: 16.,
                jump_height: 2.4,
                jump_forward_speed_factor: 1.1,
                jump_strafe_speed_factor: 0.9,
                roll_speed_factor: 1.2,
                roll_frames: 0,
                recover_from_tumble: false,
                getup_front_seconds: 1.1,
                getup_back_seconds: 1.3,
            };
            let capacity = (w.sim.store.unit.slots() as usize).max(owner.slot as usize + 1) + 1;
            let mut lives = vec![None; capacity];
            let owner_gen = w.sim.store.unit.get(owner).unwrap().generation;
            lives[owner.slot as usize] = Some(Life {
                slab: owner.gen,
                class: 0,
                generation: owner_gen,
                movement: MoveState::new(&tuning),
                allow_fire: true,
                allow_reload: true,
                offhand_pressed: false,
                bot_secondary_held: None,
                guard: None,
                lock_pressed: false,
                lock_held: false,
                power_input: Default::default(),
                energy_before: 80.,
                power_thrust: 1.,
                endurance: false,
                blast_pending: false,
                offhand_gun_salvo: false,
                offhand_gun_anim: None,
                pending_fire: [false; 2],
                cloak: crate::units::infantry::cloak::CloakState::new(),
            });
            w.units.infantry = Some(Box::new(Infantry {
                power_kits: vec![None],
                classes: vec![Class {
                    name: crate::store::StrId(1),
                    registry_id: None,
                    tuning,
                    acceleration: None,
                    offhand_guns: Vec::new(),
                    cloak: None,
                }],
                lives,
                bot_inputs: BotInputs::new(capacity),
                mailbox: 0,
                player: 0,
                weapons: vec![None],
                heroes: (0..capacity).map(|_| None).collect(),
                sample: None,
                contacts: Contacts::default(),
                strike: None,
                bolts: Vec::new(),
                bullets: Vec::new(),
                observed: vec![None; capacity],
                life_serial: 0,
                tick: 0,
                flag_carriers: Vec::new(),
            }));
            observe_lives(&mut w);

            let hit_fx = w.sim.strings.intern_str("com_sfx_sabrehit");
            let mut weapon = MeleeWeapon {
                weapon: 0x5ABE_0001,
                spec,
                machine: machine.clone(),
                pose: BladePose::level_edge(1.0),
                effects: ContactEffects {
                    hit: Some(hit_fx),
                    deflect: None,
                    thrown_hit: Some(hit_fx),
                },
                state_hashes: vec![0],
                offhand: None,
            };

            // 1. Enemy vehicle hull strike: unchanged scaled damage (8.0) + one spark + one body Contact.
            let mut hero = Hero::new(0, &machine, 1);
            let before_hp = w.sim.store.vehicle.get(vehicle).unwrap().health;
            let start_words = w.sim.events.words().len();
            let start_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, 0, &mut hero, &mut weapon, [0., 0., 0.], 17);
            assert_eq!(w.sim.store.vehicle.get(vehicle).unwrap().health, before_hp - 8.0);
            let effects = named_effects(&w, start_words);
            assert_eq!(effects.len(), 1, "enemy vehicle strike must emit HitEffect once: {effects:?}");
            assert_eq!(effects[0].0, "com_sfx_sabrehit");
            assert!((effects[0].1[2] - 0.8).abs() < 0.05, "spark at hull impact point: {:?}", effects[0].1);
            let contacts: Vec<_> = w.infantry_contacts().unwrap().since(start_seq).collect();
            assert_eq!(contacts.len(), 1, "enemy vehicle strike must record one Contact");
            assert_eq!(contacts[0].outcome, Outcome::Hit);
            assert_eq!(contacts[0].source, Some(unit_life(&w, owner)));
            assert_eq!(contacts[0].target, LifeId::default());
            assert_eq!((contacts[0].before, contacts[0].after), (0., 0.));

            // Repeat sweep in the same HitHistory does not re-emit sparks or contacts.
            let repeat_words = w.sim.events.words().len();
            let repeat_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, 0, &mut hero, &mut weapon, [0., 0., 0.], 18);
            assert!(named_effects(&w, repeat_words).is_empty());
            assert_eq!(w.infantry_contacts().unwrap().since(repeat_seq).count(), 0);

            // 2. Friendly vehicle hull (FF off): zero effects, zero contacts.
            crate::units::f3::set_friendly_fire_for_test_in(&mut w.units, false);
            w.sim.store.vehicle.get_mut(vehicle).unwrap().team = Some(1.0);
            let mut fresh_hero = Hero::new(0, &machine, 20);
            let ff_words = w.sim.events.words().len();
            let ff_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, 0, &mut fresh_hero, &mut weapon, [0., 0., 0.], 20);
            assert!(named_effects(&w, ff_words).is_empty());
            assert_eq!(w.infantry_contacts().unwrap().since(ff_seq).count(), 0);

            // 3. Dead vehicle hull: zero effects, zero contacts.
            {
                let v = w.sim.store.vehicle.get_mut(vehicle).unwrap();
                v.team = Some(2.0);
                v.alive = false;
                v.health = 0.0;
            }
            let mut dead_hero = Hero::new(0, &machine, 22);
            let dead_words = w.sim.events.words().len();
            let dead_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, 0, &mut dead_hero, &mut weapon, [0., 0., 0.], 22);
            assert!(named_effects(&w, dead_words).is_empty());
            assert_eq!(w.infantry_contacts().unwrap().since(dead_seq).count(), 0);
        }

        // Part B: static wall, destructible enemy prop, and indestructible prop.
        {
            let mut w = combat_arena();
            let owner = w
                .sim
                .store
                .unit
                .iter()
                .find(|(r, u)| {
                    u.team == 1.
                        && u.alive
                        && !u.dead
                        && !u.human
                        && w.units.infantry.as_ref().unwrap().lives[r.slot as usize].is_some()
                })
                .unwrap()
                .0;
            let others: Vec<Ref<Unit>> = w
                .sim
                .store
                .unit
                .iter()
                .filter(|(r, _)| *r != owner)
                .map(|(r, _)| r)
                .collect();
            for r in others {
                place_soldier(&mut w, r, [0., 0., -80.]);
            }
            let coll_world = crate::units::f3::collision_world_in(&w.units);
            let base_index = crate::units::f3_props::building_count_in(&w.units) as u32;
            let (prop_body, _) = crate::space::tests::add_synthetic_box(
                &mut w,
                coll_world,
                [19.4, 0., 0.8],
                [20.6, 2.2, 1.4],
                true,
            );
            crate::space::tests::add_synthetic_building(
                &mut w,
                base_index,
                2.0,
                100.0,
                [20., 0., 1.1],
                [Some(prop_body), None, None],
                false,
            );
            let (indestr_body, _) = crate::space::tests::add_synthetic_box(
                &mut w,
                coll_world,
                [29.4, 0., 0.8],
                [30.6, 2.2, 1.4],
                true,
            );
            crate::space::tests::add_synthetic_building(
                &mut w,
                base_index + 1,
                2.0,
                f64::INFINITY,
                [30., 0., 1.1],
                [Some(indestr_body), None, None],
                false,
            );

            let attacker_class = w.units.infantry.as_ref().unwrap().lives[owner.slot as usize]
                .unwrap()
                .class;
            w.units.infantry.as_mut().unwrap().weapons[attacker_class] = None;
            let hit_fx = w.sim.strings.intern_str("com_sfx_sabrehit");
            let mut weapon = MeleeWeapon {
                weapon: 0x5ABE_0001,
                spec,
                machine: machine.clone(),
                pose: BladePose::level_edge(1.0),
                effects: ContactEffects {
                    hit: Some(hit_fx),
                    deflect: None,
                    thrown_hit: Some(hit_fx),
                },
                state_hashes: vec![0],
                offhand: None,
            };
            observe_lives(&mut w);

            // 4. Static wall (combat_arena wall at x=65, z=4): zero effects, zero contacts.
            let mut wall_hero = Hero::new(attacker_class, &machine, 24);
            let wall_words = w.sim.events.words().len();
            let wall_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, attacker_class, &mut wall_hero, &mut weapon, [65., 0., 3.], 24);
            assert!(named_effects(&w, wall_words).is_empty());
            assert_eq!(w.infantry_contacts().unwrap().since(wall_seq).count(), 0);

            // 5. Destructible enemy prop: emits one spark + one body Contact.
            let mut prop_hero = Hero::new(attacker_class, &machine, 26);
            let prop_words = w.sim.events.words().len();
            let prop_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, attacker_class, &mut prop_hero, &mut weapon, [20., 0., 0.], 26);
            let prop_fx = named_effects(&w, prop_words);
            assert_eq!(prop_fx.len(), 1, "destructible prop strike must emit HitEffect once: {prop_fx:?}");
            assert_eq!(prop_fx[0].0, "com_sfx_sabrehit");
            assert_eq!(w.infantry_contacts().unwrap().since(prop_seq).count(), 1);

            // 6. Indestructible prop (infinite health): zero effects, zero contacts.
            let mut indestr_hero = Hero::new(attacker_class, &machine, 28);
            let indestr_words = w.sim.events.words().len();
            let indestr_seq = w.infantry_contacts().unwrap().latest;
            run_sweep(&mut w, owner, attacker_class, &mut indestr_hero, &mut weapon, [30., 0., 0.], 28);
            assert!(named_effects(&w, indestr_words).is_empty());
            assert_eq!(w.infantry_contacts().unwrap().since(indestr_seq).count(), 0);
        }
    }
}
