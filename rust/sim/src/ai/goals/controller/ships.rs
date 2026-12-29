//! Enhanced Space Assault only: what soldiers on foot do aboard the capital ships.
//!
//! The missions give every soldier the Deathmatch goal, so soldiers aboard the enemy ship had nothing to
//! do there. Here a soldier aboard the enemy ship makes for its critical systems he can walk to, takes out the
//! ship's own guns that see him, and shoots at soldiers on the move only. Aboard his own ship he goes for enemies who came aboard; else he walks between
//! the ship's own systems, and a boarder waits by the hangar for a ride. Half of each team flies; the other
//! half are marines, one half of them guards and the other boarders (`ship_duty`). Classic never runs this.

use super::{horizontal, life_draw, nearest_soldier_hub, object_subject, spread, BotView, Changes, EntRef, GoalCore, Mounted, Plan, Running, Services,
    Subject, Vec3, World, ATTACK_RANGE};
use crate::ai::control::world::AiWorld;
use crate::ai::nav::swbf2::Swbf2Graph;
use crate::ai::owned::entities::Entity;
use crate::battle::rules::events::ObjectHandle;
use crate::battle::rules::objects::ObjectServices;
use crate::battle::script::state::{CriticalSystemRecord, MAX_CRITICAL_SYSTEMS};
use crate::gen::Store;
use crate::space::objects::SpaceTurretPilotType;

/// A system or station counts as walkable when the nearest navigation hub is this near it across the deck, and the
/// soldier's deck this near its height.
const HUB_REACH: f64 = 25.0;
const DECK_REACH: f64 = 15.0;
/// Seconds a soldier in reach of a system keeps at it without its health falling, and the most he spends on
/// one from choosing it, before he goes elsewhere for `REST` and then takes another.
const PATIENCE: f64 = 12.0;
const LONGEST: f64 = 60.0;
const REST: f64 = 12.0;
/// How far off he takes on a gun of the ship's: those see farther than `ATTACK_RANGE`.
const GUN_RANGE: f64 = 60.0;
/// Seconds between his looks for a gun of the ship's.
const LOOK: f64 = 0.5;
/// A guard's walk to a system ends about this far from it.
const POST_RING: f64 = 4.0;

/// What a soldier of an Enhanced Space Assault is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShipDuty { Fly, Guard, Board }

/// The duty of a roster slot: of every eight, four fly, two guard their own ship and two board the enemy's.
/// Slots go in pairs, so both teams have every duty whichever way the roster lists the teams.
pub(crate) fn ship_duty(slot: u32) -> ShipDuty {
    match slot / 2 % 4 {
        1 => ShipDuty::Guard,
        3 => ShipDuty::Board,
        _ => ShipDuty::Fly,
    }
}

struct System {
    object: ObjectHandle,
    team: i32,
    alive: bool,
    health: f64,
    building: Option<(u32, u32, Option<usize>)>,
    subject: Option<Subject>,
    /// The navigation hub nearest it, when one is within `HUB_REACH`.
    hub: Option<usize>,
}

#[derive(Default)]
pub(super) struct Ships {
    systems: Vec<System>,
}

/// One soldier's attack on the enemy ship's systems.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Raid {
    system: Option<usize>,
    /// Seconds he has gone for it, and has been in reach without its health falling; a fight on the way does
    /// not count.
    spent: f64,
    idle: f64,
    /// When he was last asked.
    at: f64,
    health: f64,
    rest_until: f64,
    /// Systems he has chosen this life.
    tries: u32,
    /// The ship's own gun he is taking out, and when he looks for one next.
    gun: Option<usize>,
    next_look: f64,
}

impl Ships {
    pub(super) fn is_empty(&self) -> bool { self.systems.is_empty() }

    pub(super) fn reserve(&mut self) -> Option<()> {
        self.systems.try_reserve_exact(MAX_CRITICAL_SYSTEMS.saturating_sub(self.systems.len())).ok()
    }

    /// The mission's critical systems as the rules know them now.
    pub(super) fn resolve(&mut self, records: &[CriticalSystemRecord], services: &dyn ObjectServices, store: &Store) {
        self.systems.truncate(records.len());
        for (index, record) in records.iter().take(MAX_CRITICAL_SYSTEMS).enumerate() {
            let object = services.current(store, &record.object).unwrap_or_else(|_| record.object.clone());
            let state = services.state(store, &object).ok();
            let team = state.and_then(|s| s.team).map_or(0, |team| team as i32);
            let (health, alive) = (state.and_then(|s| s.health).map_or(0.0, |(health, _)| health), state.is_some_and(|s| s.alive));
            match self.systems.get_mut(index).filter(|system| system.object == object) {
                Some(system) => (system.team, system.health, system.alive) = (team, health, alive),
                None => {
                    let system = System { object, team, alive, health, building: None, subject: None, hub: None };
                    if index < self.systems.len() { self.systems[index] = system } else { self.systems.push(system) }
                }
            }
        }
    }

    /// Where the systems are, and the hub each is walked to by.
    pub(super) fn refresh<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(&mut self, world: &mut World<'_, '_, C, M, S>) {
        for system in &mut self.systems {
            system.subject = object_subject(world, &system.object, system.alive, &mut system.building);
            if let Some((subject, entity)) = system.subject.as_mut().and_then(|s| s.entity.map(|entity| (s, entity))) {
                // Where its body is: some are placed by a point 50 m from the room they stand in.
                let center = crate::ai::owned::live::sphere(world.rows, entity.unit).center;
                subject.position = Vec3::new(center.x, center.y, center.z);
            }
        }
        let graph = world.rows.state.navigation.nav.swbf2.as_ref().and_then(|s| s.graph.as_ref());
        for system in &mut self.systems {
            system.hub = system.subject.zip(graph).and_then(|(subject, graph)| deck_hub(graph, subject.position));
        }
    }

    /// The systems of the team `owner` that stand and that a soldier at `position` can walk to.
    fn within<'a, C, M, S>(
        &'a self, world: &'a World<'_, '_, C, M, S>, position: Vec3, owner: i32,
    ) -> impl Iterator<Item = usize> + Clone + 'a
    where
        C: Changes + ?Sized + 'a,
        M: Mounted + 'a,
        S: Services<C, M> + 'a,
    {
        let graph = world.rows.state.navigation.nav.swbf2.as_ref().and_then(|s| s.graph.as_ref());
        let start = graph.and_then(|g| nearest_soldier_hub(g, position));
        self.systems.iter().enumerate().filter_map(move |(index, system)| {
            let subject = system.subject.filter(|_| system.alive && system.team == owner)?;
            let ok = (subject.position.y - position.y).abs() <= DECK_REACH
                && graph?.hub_route_distance(start?, system.hub?, super::super::reach::SOLDIER_MASK, false).reachable;
            ok.then_some(index)
        })
    }
}

fn deck_hub(graph: &Swbf2Graph, at: Vec3) -> Option<usize> {
    nearest_soldier_hub(graph, at)
        .filter(|&hub| horizontal(graph.hubs[hub].pos(), at) <= HUB_REACH + graph.hubs[hub].radius)
}

/// Require a nearby deck and use the walker's own hub and corridor attachments.
/// The nearest hub centre can belong to an isolated disc outside the walk.
pub(in crate::ai) fn station_reachable(graph: &Swbf2Graph, from: Vec3, to: Vec3) -> bool {
    if (from.y - to.y).abs() > DECK_REACH { return false; }
    let mask = super::super::reach::SOLDIER_MASK;
    graph.hubs.iter().any(|hub| hub.valid && hub.mask & mask != 0 && horizontal(hub.pos(), to) <= HUB_REACH + hub.radius)
        && graph.best_hub_route_2d(from, to, mask, false).is_some()
}

/// Only a pilot still roaming on foot may leave that walk for a station.
/// Keep existing seat claims and attacks aboard the enemy ship.
pub(super) fn free_pilot<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
    world: &World<'_, '_, C, M, S>, view: BotView, team: u8,
) -> bool {
    let Some(Entity::Unit(body)) = world.rows.state.entities.get(view.unit) else { return false };
    let w = &*world.rows.w;
    let Some(unit) = w.sim.store.unit.get(body) else { return false };
    w.space().is_some_and(|space| space.repair_classes.contains(&unit.class_name))
        && !w.in_space_craft(body)
        && w.space_pilot_view(body).is_none_or(|p| p.phase == crate::space::pilots::PilotPhase::Free)
        && ship_at(world, world.unit_scalars(view.unit).position).is_none_or(|(ship, _)| ship == i32::from(team))
}

/// The team whose ship a place is aboard: the owner of the hangar opening nearest it.
fn ship_at<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(world: &World<'_, '_, C, M, S>, at: Vec3) -> Option<(i32, Vec3)> {
    let exits = &world.rows.w.space()?.pilots.routes.exits;
    let square = |p: [f64; 3]| (p[0] - at.x) * (p[0] - at.x) + (p[1] - at.y) * (p[1] - at.y) + (p[2] - at.z) * (p[2] - at.z);
    let exit = exits.iter().min_by(|a, b| square(a.center).total_cmp(&square(b.center)))?;
    Some((exit.team, Vec3::new(exit.inside[0], exit.inside[1], exit.inside[2])))
}

/// The enemy ship's own gun (a building that shoots at people by itself) a soldier takes out next: the one he is
/// at while it stands and is in sight, else the nearest in sight within the attack's reach.
fn ship_gun<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
    world: &mut World<'_, '_, C, M, S>, view: BotView, position: Vec3, enemy: i32, kept: Option<usize>,
) -> Option<usize> {
    let from = crate::ai::owned::live::origin(world.rows, view.unit);
    let mut best: Option<(f64, usize)> = None;
    for index in 0..world.rows.w.space()?.buildings.len() {
        let gun = &world.rows.w.space()?.buildings[index];
        let shoots = gun.turret.as_ref().is_some_and(|t| t.pilot_type == SpaceTurretPilotType::SelfPiloted && t.filter.target_person);
        if !shoots || (gun.center[1] - position.y).abs() > DECK_REACH { continue; }
        let (at, building) = (Vec3::new(gun.center[0], gun.center[1], gun.center[2]), gun.building_index);
        let d = if kept == Some(building) { 0.0 } else { horizontal(position, at) };
        if d >= GUN_RANGE || best.is_some_and(|(near, _)| near <= d) { continue; }
        let Some(subject) = gun_subject(world, building, enemy) else { continue };
        let Some(entity) = subject.entity else { continue };
        let to = crate::ai::owned::live::sphere(world.rows, entity.unit).center;
        if crate::ai::owned::live::los(world.rows, &from, &to, Some(view.unit), Some(entity.unit)) { best = Some((d, building)); }
    }
    best.map(|(_, gun)| gun)
}

/// A standing gun of the ship of team `enemy`, as something to attack.
fn gun_subject<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(world: &mut World<'_, '_, C, M, S>, gun: usize, enemy: i32) -> Option<Subject> {
    crate::space::building_core(world.rows.w, gun).filter(|facts| facts.alive && facts.team == enemy)?;
    let id = crate::units::f3_props::building_target_id_in(&world.rows.w.units, gun)?;
    let member = world.rows.w.sim.store.units.by_id(id)?;
    let unit = world.rows.state.queries.object(&world.rows.state.entities, member)?;
    let entity = EntRef { unit, generation: world.unit_scalars(unit).generation };
    let center = crate::ai::owned::live::sphere(world.rows, unit).center;
    Some(Subject { position: Vec3::new(center.x, center.y, center.z), velocity: Vec3::default(), alive: true, entity: Some(entity) })
}

fn nth_of(mut items: impl Iterator<Item = usize> + Clone, draw: u32) -> Option<usize> {
    let count = items.clone().count();
    items.nth(draw as usize % count.max(1))
}

impl super::GoalController {
    /// Note the mission's critical systems (Space Assault), with the goals' other arguments.
    pub fn see_systems(&mut self, records: &[CriticalSystemRecord], services: &dyn ObjectServices, store: &Store) {
        self.ships.resolve(records, services, store);
    }

    /// A soldier aboard the enemy ship goes for one of its systems. False when he has nothing to bring down
    /// for now (he then roams and fights), or is not aboard it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn raid<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
        &mut self, core: &mut GoalCore<'_>, world: &mut World<'_, '_, C, M, S>, character: usize, view: BotView, team: u8, position: Vec3, now: f64,
    ) -> bool {
        let enemy = i32::from(3 - team.clamp(1, 2));
        let mut raid = self.bots[character].raid;
        let aboard = ship_at(world, position).is_some_and(|(ship, _)| ship == enemy);
        if !aboard || now < raid.rest_until { return false; }
        let passed = v8math::min(now - raid.at, 1.0);
        self.bots[character].raid.at = now;
        raid.at = now;
        if core.running(view.ci) == Running::Other { return true; }
        let ships = &self.ships;
        let attackable = |index: usize| ships.systems.get(index)
            .is_some_and(|system| system.alive && system.team == enemy && system.subject.is_some_and(|s| s.entity.is_some()));
        // Which he can walk to is asked when he picks one.
        let system = raid.system.filter(|&kept| attackable(kept)).or_else(|| nth_of(
            ships.within(world, position, enemy).filter(|&index| attackable(index)), life_draw(character, view.generation, 0x5a00 + raid.tries)));
        let Some((index, subject, health)) = system.and_then(|i| Some((i, self.ships.systems[i].subject?, self.ships.systems[i].health))) else {
            raid.system = None;
            raid.rest_until = now + REST;
            raid.tries = raid.tries.wrapping_add(1);
            self.end_raid(core, world, character, view, raid);
            return false;
        };
        if raid.system != Some(index) {
            (raid.system, raid.spent, raid.idle, raid.health) = (Some(index), 0.0, 0.0, health);
        }
        // The ship's own guns cut down whoever walks past them: he takes out those in sight first.
        if now >= raid.next_look {
            raid.gun = ship_gun(world, view, position, enemy, raid.gun);
            raid.next_look = now + LOOK;
        }
        if let Some(gun) = raid.gun.and_then(|gun| gun_subject(world, gun, enemy)) {
            self.bots[character].raid = raid;
            self.destroy(core, world, character, view, gun, position, GUN_RANGE, now);
            return true;
        }
        (raid.spent, raid.idle) = (raid.spent + passed, raid.idle + passed);
        if health < raid.health || horizontal(position, subject.position) >= ATTACK_RANGE {
            (raid.health, raid.idle) = (health, 0.0);
        }
        if raid.idle > PATIENCE || raid.spent > LONGEST {
            raid.system = None;
            raid.rest_until = now + REST;
            raid.tries = raid.tries.wrapping_add(1);
            self.end_raid(core, world, character, view, raid);
            return false;
        }
        self.bots[character].raid = raid;
        self.destroy(core, world, character, view, subject, position, ATTACK_RANGE, now);
        true
    }

    fn end_raid<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
        &mut self, core: &mut GoalCore<'_>, world: &mut World<'_, '_, C, M, S>, character: usize, view: BotView, raid: Raid,
    ) {
        self.bots[character].raid = raid;
        self.bots[character].plan = Plan::Idle;
        self.bots[character].next_pick = f64::NEG_INFINITY;
        if self.bots[character].attacking.take().is_some() {
            let mut draws = world.random.share();
            core.cancel_attack(world, &mut draws, view.ci);
        }
    }

    /// Where a soldier aboard his own ship walks next: the nearest enemy who came aboard, else (every other
    /// walk) one of the ship's systems, or the hangar for a soldier who boards the enemy's.
    pub(super) fn ship_walk<C: Changes + ?Sized, M: Mounted, S: Services<C, M>>(
        &mut self, core: &GoalCore<'_>, world: &World<'_, '_, C, M, S>, character: usize, view: BotView, team: u8, position: Vec3,
    ) -> Option<Vec3> {
        let (ship, hangar) = ship_at(world, position)?;
        if ship != i32::from(team) { return None; }
        let graph = world.rows.state.navigation.nav.swbf2.as_ref().and_then(|s| s.graph.as_ref())?;
        let start = nearest_soldier_hub(graph, position)?;
        let mut boarder: Option<(f64, Vec3)> = None;
        for target in 0..core.characters().min(self.capacity) {
            let Some((unit, _, at)) = super::enemy(core, world, team, target) else { continue };
            let d = horizontal(position, at);
            if boarder.is_some_and(|(best, _)| best <= d) || (at.y - position.y).abs() > DECK_REACH { continue; }
            let flies = matches!(world.rows.state.entities.get(unit), Some(Entity::Unit(r)) if world.rows.w.in_space_craft(r));
            if flies || ship_at(world, at).is_none_or(|(at, _)| at != ship) { continue; }
            let near = nearest_soldier_hub(graph, at).is_some_and(|hub| graph.hub_route_distance(start, hub, super::super::reach::SOLDIER_MASK, false).reachable);
            if near { boarder = Some((d, at)); }
        }
        if let Some((_, at)) = boarder { return Some(at); }
        let bot = &mut self.bots[character];
        bot.picks = bot.picks.wrapping_add(1);
        let picks = bot.picks;
        if picks.is_multiple_of(2) { return None; }
        if ship_duty(character as u32) == ShipDuty::Board { return Some(hangar); }
        let own = nth_of(self.ships.within(world, position, ship), life_draw(character, view.generation, 0x6b00 + picks))?;
        let at = self.ships.systems[own].subject?.position;
        let turn = spread(life_draw(character, view.generation, 0x6c00 + picks)) * std::f64::consts::PI;
        Some(Vec3::new(at.x + POST_RING * v8math::cos(turn), at.y, at.z + POST_RING * v8math::sin(turn)))
    }
}
