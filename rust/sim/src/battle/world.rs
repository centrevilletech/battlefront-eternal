//! What the battle's rules ask of the rest of the world: the units
//! registry's team questions, the units and their combat (whether one
//! lives, what a Character controls, a kill), the hulls on the command
//! vehicles' pads, the spawn manager's counts, the live objects' buildings,
//! and the announcements the client shows. Each method is a call the
//! JavaScript makes; the replays serve them from captures
//! (rust/sim/tests/replay_battle.rs).

use super::mobile::{MobileEvent, Pad};
use super::stats::Seen;
use crate::gen::{Building, Character, MobilePost, PostEvent, SpawnPost, Store, Unit, Vehicle};
use crate::store::{Ref, StrId};

/// What the battlefield reads of a Character's body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Body {
    pub removed: bool,
    pub alive: bool,
    /// unit.combat.dead.
    pub combat_dead: bool,
    /// The hull or turret he sits in, else his body: where it is.
    pub place: [f64; 3],
    /// The hull he sits in (a turret is not one).
    pub vehicle: Option<Ref<Vehicle>>,
    /// The recon droid he flies, if it lives: where it is.
    pub droid: Option<[f64; 3]>,
}

/// Services the command posts read. Kept separate so the live post phase
/// can use its own store without taking ownership of the battle's rules,
/// Characters or spawn manager during a nested query.
pub trait PostsWorld {
    /// The 2005 space fleet's fighter slots and their spawn-only posts.
    fn space_posts(&self) -> &[(usize, Ref<crate::gen::Post>)] { &[] }
    fn capture_team(&mut self, team: f64) -> f64;
    fn building_alive(&mut self, building: Ref<Building>) -> bool;
    fn pad(&mut self, s: &Store, slot: f64) -> Pad;
    /// The native hull owner lends its prepared pad facts. Legacy capture
    /// hosts retain their recorded pad observation through this default.
    fn with_pad(&mut self, s: &mut Store, slot: f64, visit: &mut dyn FnMut(&mut Store, &Pad)) {
        let pad = self.pad(s, slot); visit(s, &pad);
    }
    fn vehicle_position(&mut self, s: &Store, vehicle: Ref<Vehicle>) -> [f64; 3];
    fn class_spawn_world(&mut self, s: &Store, post: Ref<MobilePost>) -> Vec<[f64; 4]>;
    /// Native hull services fill a retained buffer; capture hosts retain their
    /// recorded whole-list observation through the default implementation.
    fn class_spawn_world_into(&mut self, s: &Store, post: Ref<MobilePost>, into: &mut Vec<[f64; 4]>) {
        into.clear(); into.extend(self.class_spawn_world(s, post));
    }
}

impl<T: BattleWorld + ?Sized> PostsWorld for T {
    fn capture_team(&mut self, team: f64) -> f64 { BattleWorld::capture_team(self, team) }
    fn building_alive(&mut self, building: Ref<Building>) -> bool { BattleWorld::building_alive(self, building) }
    fn pad(&mut self, _s: &Store, slot: f64) -> Pad { BattleWorld::pad(self, slot) }
    fn vehicle_position(&mut self, _s: &Store, vehicle: Ref<Vehicle>) -> [f64; 3] { BattleWorld::vehicle_position(self, vehicle) }
    fn class_spawn_world(&mut self, _: &Store, post: Ref<MobilePost>) -> Vec<[f64; 4]> { BattleWorld::class_spawn_world(self, post) }
}

/// The spawn manager's foreign actions; its teams, Characters, queues
/// and class choices remain in the caller's store.
pub trait SpawningWorld: PostsWorld {
    fn unlimited_reinforcements(&mut self) -> bool { false }
    /// A character holding `team`'s 2005 hero award who has not yet fielded as the hero,
    /// so ordinary bots do not steal the reinforcement slot freed by its quiet exit.
    fn pending_hero_holder(&mut self, _team: usize) -> Option<Ref<Character>> { None }
    /// Whether a soldier is set down clear of the hulls standing on the map: a spawn point a living hull covers
    /// is passed over for the next point of its path. The 2005 game's missions keep clear; a 2004 battle does not.
    fn avoids_hulls(&mut self) -> bool { false }
    /// Whether a class's body is a droideka's. A 2004 droideka, too, is set down clear of the hulls: its body put
    /// inside a parked vehicle fell through the world (a soldier there walks out).
    fn droideka_class(&mut self, _class: Option<StrId>) -> bool { false }
    /// What a bot is there for in an Enhanced Space Assault; none in any other battle.
    fn ship_duty(&mut self, _r: Ref<Character>) -> Option<crate::ai::goals::ShipDuty> { None }
    /// Whether a class flies the Space battlefield's craft.
    fn pilot_class(&mut self, _class: StrId) -> bool { false }
    /// Settles a 2005 spawn point onto the floor before hull-clearance checks; 2004 worlds leave it unchanged.
    fn settle_spawn(&mut self, at: [f64; 3]) -> [f64; 3] { at }
    /// Whether a soldier placed at this point intersects static scenery, or in a 2005 battle
    /// would be trapped on a ledge with no way to the planning graph.
    fn shut_in(&mut self, _at: [f64; 3]) -> bool { false }
    /// Clock reads only active/team/ally count. Native owners avoid building
    /// complete spawn paths merely to count locals; capture hosts can retain
    /// their full source observation sequence through the default reader.
    fn clock_post(&mut self, s: &Store, post: SpawnPost) -> (bool, f64, f64) {
        let view = super::posts::spawn_facts(s, post, self);
        (view.active, view.owner, view.ally_count)
    }
    /// Enhanced spawning's objective, when its nearest-post rule applies.
    fn spawn_goal(&mut self, _: &Store, _: Ref<Character>) -> Option<[f64; 3]> { None }
    /// Metres on foot between two points, where the battle measures walks ([`crate::ai::nav::Nav::walk_distance`]).
    fn walk(&mut self, _from: [f64; 3], _to: [f64; 3]) -> Option<f64> { None }
    fn health(&mut self, s: &Store, unit: Ref<Unit>) -> f64;
    fn force_kill(&mut self, s: &mut Store, character: Ref<Character>, unit: Ref<Unit>);
    fn request_objective(&mut self, s: &mut Store, character: Ref<Character>);
    fn republish(&mut self, s: &mut Store, character: Ref<Character>);
    fn hero_name(&mut self, class_name: StrId) -> Option<StrId>;
    fn spawn_unit(&mut self, s: &mut Store, character: Ref<Character>, class_name: Option<StrId>, post: SpawnPost, at: [f64; 3], yaw: Option<f64>) -> Option<Ref<Unit>>;
}

impl<T: BattleWorld + ?Sized> SpawningWorld for T {
    fn spawn_goal(&mut self, _: &Store, character: Ref<Character>) -> Option<[f64; 3]> { BattleWorld::spawn_goal(self, character) }
    fn health(&mut self, _s: &Store, unit: Ref<Unit>) -> f64 { BattleWorld::health(self, unit) }
    fn force_kill(&mut self, s: &mut Store, character: Ref<Character>, unit: Ref<Unit>) { BattleWorld::force_kill(self, s, character, unit); }
    fn request_objective(&mut self, s: &mut Store, character: Ref<Character>) { BattleWorld::request_objective(self, s, character); }
    fn republish(&mut self, s: &mut Store, character: Ref<Character>) { BattleWorld::republish(self, s, character); }
    fn hero_name(&mut self, class_name: StrId) -> Option<StrId> { BattleWorld::hero_name(self, class_name) }
    fn spawn_unit(&mut self, s: &mut Store, character: Ref<Character>, class_name: Option<StrId>, post: SpawnPost, at: [f64; 3], yaw: Option<f64>) -> Option<Ref<Unit>> {
        BattleWorld::spawn_unit(self, s, character, class_name, post, at, yaw)
    }
}

pub trait BattleWorld {
    fn spawn_goal(&mut self, _: Ref<Character>) -> Option<[f64; 3]> { None }
    // ---- The registry.

    /// units.relation(a, b).
    fn relation(&mut self, a: f64, b: f64) -> f64;
    /// The team a soldier of `team` captures for: units.captureTeam(team)
    /// when the posts have the registry's table, else his own.
    fn capture_team(&mut self, team: f64) -> f64;

    // ---- Units and their combat.

    /// unit.alive.
    fn unit_alive(&mut self, unit: Ref<Unit>) -> bool;
    /// observe(character): what his tallies see of
    /// him this tick; None without a body (or a removed one).
    fn observe(&mut self, character: Ref<Character>, unit: Option<Ref<Unit>>) -> Option<Seen>;
    /// What the battlefield reads of his body.
    fn body(&mut self, unit: Ref<Unit>) -> Body;
    /// unit.combat.dead, now.
    fn combat_dead(&mut self, unit: Ref<Unit>) -> bool;
    /// unit.combat.damage(Infinity): the death path follows (the battle's
    /// credit, the spawn manager's onDeath), applied to the store.
    fn kill(&mut self, s: &mut Store, unit: Ref<Unit>);
    /// unit.combat.remotes.kill(droid): the droid he flies.
    fn kill_droid(&mut self, s: &mut Store, unit: Ref<Unit>);
    /// vehicle.lastAttacker = null; vehicle.damage(Infinity).
    fn wreck(&mut self, s: &mut Store, vehicle: Ref<Vehicle>);

    // ---- The hulls.

    /// The hulls on a vehicle pad (a command vehicle's post's: its index).
    fn pad(&mut self, slot: f64) -> Pad;
    /// vehicle.position.
    fn vehicle_position(&mut self, vehicle: Ref<Vehicle>) -> [f64; 3];
    /// A command vehicle's post's class spawn points where its hull is now
    /// (commandSpawnPoint: through the hull's frame, then
    /// back toward its centre to the first static surface).
    fn class_spawn_world(&mut self, post: Ref<MobilePost>) -> Vec<[f64; 4]>;

    // ---- Spawning (the world's spawnUnit, the AI's objectives).

    /// world.spawnUnit(character, className, post, at, yaw): a body for
    /// him, or None; the world sets his unit and class on him as it makes
    /// one (spawnUnit).
    #[allow(clippy::too_many_arguments)]
    fn spawn_unit(&mut self, s: &mut Store, character: Ref<Character>, class_name: Option<StrId>, post: SpawnPost, at: [f64; 3], yaw: Option<f64>) -> Option<Ref<Unit>>;
    /// forceKill(character): character.unit.combat.damage(Infinity).
    fn force_kill(&mut self, s: &mut Store, character: Ref<Character>, unit: Ref<Unit>);
    /// unit.combat.health (0 without one).
    fn health(&mut self, unit: Ref<Unit>) -> f64;
    /// objectives.request(character): a bot draws a fresh objective
    /// (ClassicObjectives), which it may set on him.
    fn request_objective(&mut self, s: &mut Store, character: Ref<Character>);
    /// objectives.republish(character).
    fn republish(&mut self, s: &mut Store, character: Ref<Character>);
    /// heroName(className): a hero class's display name.
    fn hero_name(&mut self, class_name: StrId) -> Option<StrId>;

    // ---- The spawn manager (ai.spawning) and the live objects.

    /// ai.spawning.teams[team].living, if there is a spawn manager.
    fn living(&mut self, team: f64) -> Option<f64>;
    /// A destructible post's building: whether it stands.
    fn building_alive(&mut self, building: Ref<Building>) -> bool;

    // ---- The battle phase's glue (updateBattle).

    /// units.all(): the registry's members in its order, as updateBattle
    /// reads them.
    fn members(&mut self) -> Vec<Member>;
    /// The Character that last hurt a destructible post's building
    /// (building.lastAttacker, "player" read as the local player).
    fn building_attacker(&mut self, building: Ref<Building>) -> Option<Ref<Character>>;
    /// The Character that last hurt a hull (vehicle.lastAttacker).
    fn vehicle_attacker(&mut self, vehicle: Ref<Vehicle>) -> Option<Ref<Character>>;
    /// A kill region's victims as it goes: the living soldiers (not
    /// removed), then the living hulls.
    fn kill_region_victims(&mut self) -> Vec<Victim>;
    /// victim.kill(): combat.damage(Infinity), or a hull's setHealth(0). The
    /// death path that follows credits the battle and tells the spawn
    /// manager (onDeath).
    fn kill_victim(&mut self, s: &mut Store, victim: Victim);
    /// presentEffect(name, point): what the client shows.
    fn effect(&mut self, name: &str, at: [f64; 3]);
    /// A post captured, neutralized or lost: the audio's, the AI's
    /// (ai.postEvent, which may send Characters to new objectives) and the
    /// HUD's.
    fn post_event(&mut self, s: &mut Store, event: &PostEvent);
    /// A command vehicle's post lost or changed hands: announced, and the
    /// AI's.
    fn mobile_event(&mut self, s: &mut Store, event: &MobileEvent);

    // ---- The multiplayer roster.
    /// classic.detach(character): the AI lets him go.
    fn ai_detach(&mut self, s: &mut Store, character: Ref<Character>);
    /// classic.attach(character): the AI takes him (a bot).
    fn ai_attach(&mut self, s: &mut Store, character: Ref<Character>);
    /// His body out of the battle (the roster's retire): out of any seat
    /// (unplaced), no longer a player's, removed.
    fn retire_unit(&mut self, s: &mut Store, character: Ref<Character>, unit: Ref<Unit>);
    // ---- What the client shows.

    /// battle.onOver(loser): Victory or Defeat.
    fn battle_over(&mut self, loser: f64);
}

/// A registry member as updateBattle reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Member {
    /// A soldier or droideka (unit.soldier).
    pub soldier: bool,
    pub alive: bool,
    pub removed: bool,
    pub seated: bool,
    pub held: bool,
    /// Its class captures posts (classDef.CapturePosts ?? 1, not 0).
    pub captures: bool,
    /// The local player while he drives or mans a gun.
    pub player_mounted: bool,
    pub team: f64,
    pub position: [f64; 3],
    /// Its Character (unit.character).
    pub character: Option<Ref<Character>>,
}

/// One a kill region may kill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Victim {
    Unit { id: Ref<Unit>, position: [f64; 3] },
    Hull { id: Ref<Vehicle>, position: [f64; 3] },
}

impl Victim {
    /// The victim array retains membership while its position remains live.
    /// A retired slab object has no new position; retain its sampled value.
    pub fn position_in(self, s: &Store) -> [f64; 3] {
        match self {
            Self::Unit { id, position } => s.unit.get(id).map_or(position, |u| { let p = u.position(); [p.x, p.y, p.z] }),
            Self::Hull { id, position } => s.vehicle.get(id).map_or(position, |v| v.position),
        }
    }
}
