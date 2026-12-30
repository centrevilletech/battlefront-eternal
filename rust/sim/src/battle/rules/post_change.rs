//! Changing unit at a command post after spawning.
//!
//! The 2005 game's rule: a soldier on foot (not a hero) who stands in the capture region of a spawn post his own
//! team holds, facing it (the cosine between where he looks and the post's centre above 0.15), and presses the
//! Enter/Use key gets his deployment screen while he lives. The class picked there replaces his soldier,
//! facing as he faced, with the same share of health, shield, energy, jet fuel, weapon heat and active power
//! effects (a hero class comes full); the old soldier is gone without a death, a reinforcement or points.
//! Closing the screen keeps the soldier as he was. In Classic the new soldier comes as the stock game's does
//! (filmed twice): at the post's spawn point (of its points the one nearest him), with the new class's full
//! load of ammunition. In Enhanced he stays where he stands and carries his share of ammunition too.
//!
//! The change is one atomic step of the world's: `plan` reads and checks everything without mutating the world
//! (standing still and free on the ground, a friendly spawnable post faced, a different class of his team he may
//! pick now, factory stock ready, and standing room for the target body); only when every check passes does
//! `apply` take the old body off, realize the new body at the exact old feet (no downward raycast), and carry
//! over all measured shares and active effects. When any check fails, nothing in the world changes.
//!
//! The 2004 game has no such rule. Battlefront Eternal brings the same rule to 2004 battles as an Enhanced
//! addition, on by default; a battle where nobody uses it runs exactly as before.
use crate::combat::powers::effects::Received;
use crate::combat::powers::key::LifeKey;
use crate::gen::{Character, F3Action, F3Change, F3UnitKey, F4Handle, Posture, Unit, UnitBody, WaterContact};
use crate::movement::soldier::{standing_parts, STAND_CLEAR, STAND_SLACK, STEEP_NORMAL};
use crate::store::{Nullable, Ref, StrId};
use crate::units::f3::{self, ClassBody};
use crate::world::owner::World;
use three::Vector3;

/// The least cosine between the soldier's look and the way to the post's centre.
pub const FACING: f64 = 0.15;
/// Why `change_local_unit_at_post` does nothing: the Instant Action player is not a 2005 mission player (a 2004
/// player changes through his players-step command instead).
pub const NOT_A_MISSION_PLAYER: &str = "not a 2005 mission player";
/// Prefix on a personal `Cue::Text` notice carrying why a 2005 server refused a change of unit.
pub const REFUSED: &str = "post_change.refused:";
/// The least time between two changes of one player, in ticks. The game has no wait, and nobody opens the
/// screen and picks a class faster; it bounds what a client asking over and over costs the server.
const COOLDOWN_TICKS: u32 = 60;
const DOWN: Vector3 = Vector3 { x: 0.0, y: -1.0, z: 0.0 };
const UP: Vector3 = Vector3 { x: 0.0, y: 1.0, z: 0.0 };

/// Carried resource shares kept across a chain of unit changes so a round trip through a class lacking a
/// resource (bottomless gun, no shield, no jetpack) never refills it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Kept {
    /// Each weapon channel: (total magazine share in [0, 1], loaded magazine part in [0, 1]).
    pub ammo: [Option<(f64, f64)>; 2],
    /// Each weapon channel: (highest weapon heat in [0, 1], whether any weapon was overheated).
    pub heat: [Option<(f64, bool)>; 2],
    /// Droideka shield share in [0, 1].
    pub shield: Option<f64>,
    /// 2005 energy bar share in [0, 1] and exhausted flag.
    pub energy: Option<(f64, bool)>,
    /// Jetpack fuel in [0, 1].
    pub fuel: Option<f64>,
}

/// One live body created by a change of unit, and the shares carried into it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Chain {
    pub character: Ref<Character>,
    pub unit: Ref<Unit>,
    pub life: f64,
    pub kept: Kept,
}

/// What the new body takes over from the old one, measured from the old one in `plan`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Carry {
    character: Ref<Character>,
    at: [f64; 3],
    yaw: f64,
    /// The new soldier's feet are `at` itself (Enhanced, and every 2004 change); else (a Classic 2005 change)
    /// `at` is the post's spawn point he is set down at, as a spawn there is.
    exact: bool,
    /// The old soldier's share of health.
    health: f64,
    kept: Kept,
}

/// A validated, ready-to-apply change produced by the read-only `plan` phase.
struct Plan {
    character: Ref<Character>,
    old_unit: Ref<Unit>,
    old_class: StrId,
    old_life: LifeKey,
    post: StrId,
    class: StrId,
    team: f64,
    tick: u32,
    carry: Carry,
    water_contact: Option<WaterContact>,
}

/// The player's connection, which asks for the new class's spawn.
#[derive(Clone, Debug)]
pub struct Via {
    pub target: F4Handle,
    pub ordinal: f64,
    pub auto_respawn: bool,
}

/// Whether a soldier on `team` standing at `at` and looking along `look` may change unit at `post`: its capture
/// region holds him, his team holds it, it is in the battle, it is a post his team spawns at, and he faces its
/// centre.
pub fn may_change_at(post: &crate::gen::Post, team: f64, at: &Vector3, look: &Vector3) -> bool {
    if !post.active || post.team != team || !spawns_at(post) || !super::super::posts::contains(post, at) {
        return false;
    }
    let [x, y, z] = post.position;
    facing(at, look, &Vector3::new(x, y, z))
}

/// The game's second pass: his team's post object within its class's SwitchClassRadius of him, which he faces.
pub fn near_enough(post: &crate::gen::Post, team: f64, at: &Vector3, look: &Vector3) -> bool {
    let [x, y, z] = post.position;
    let centre = Vector3::new(x, y, z);
    post.active && post.team == team && spawns_at(post) && post.switch_class_radius > 0.0
        && v8math::hypot3(centre.x - at.x, centre.y - at.y, centre.z - at.z) < post.switch_class_radius
        && facing(at, look, &centre)
}

/// A post its holders spawn at (a spawn path or class spawn points). A post with no spawn table (a 2004 one)
/// spawns at the battle's own choice of points.
fn spawns_at(post: &crate::gen::Post) -> bool {
    post.ai.as_ref().is_none_or(|ai| ai.spawn_path.as_ref().is_some_and(|p| p.present) || ai.class_spawn_points > 0.0)
}

/// The game's facing test: the way from `at` to `centre`, made unit length, against the unit-length `look`.
pub fn facing(at: &Vector3, look: &Vector3, centre: &Vector3) -> bool {
    let (dx, dy, dz) = (centre.x - at.x, centre.y - at.y, centre.z - at.z);
    let length = v8math::hypot3(dx, dy, dz);
    length > 1e-4 && (look.x * dx + look.y * dy + look.z * dz) / length > FACING
}

fn same_place(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.is_finite() && y.is_finite() && (x - y).abs() <= 1e-4)
}

/// Read-only check that `character`'s living body `unit` is standing still, grounded, deployed and free of every
/// incapacitation (seat, recon droid, carried flag, creature grab, Force choke, melee lock, roll, dive, tumble,
/// landing recovery or unsupported fall grace). Exhaustive over every `UnitBody` variant.
pub(crate) fn steady(w: &World, character: Ref<Character>, unit: Ref<Unit>) -> Result<(), &'static str> {
    let s = &w.sim.store;
    let c = s.character.get(character).ok_or("no character")?;
    if !c.human || c.hero == Some(true) {
        return Err("not a human trooper");
    }
    let u = s.unit.get(unit).ok_or("no soldier")?;
    if !u.alive || u.combat.dead || u.hero || u.character != Some(character) || u.team != c.team {
        return Err("not a living trooper");
    }
    if u.seat.is_some() {
        return Err("in a seat");
    }
    if u.remotes_active == Some(true) {
        return Err("piloting a recon droid");
    }
    if matches!(u.held, Nullable::Value(_)) {
        return Err("held by a creature");
    }
    if w.combat.power_effects.held(LifeKey::of(unit, u)).is_some() {
        return Err("held by a force power");
    }
    // A flag carrier keeps his soldier (and the flag) until he drops it or scores.
    if w.event_rules().and_then(|rules| rules.ctf()).is_some_and(|ctf| ctf.carried_by(character).is_some()) {
        return Err("carrying a flag");
    }
    if w.units.infantry.as_ref().is_some_and(|inf| inf.input_locked(unit, u.generation, u.class_name)) {
        return Err("locked in an attack");
    }
    match &u.soldier {
        UnitBody::Soldier(body) => {
            if !body.grounded || body.air.is_some() {
                return Err("not on the ground");
            }
            if !body.lock.is_finite() || body.lock > 0.0 {
                return Err("cannot move yet");
            }
            if body.dive != 0.0 && !body.dive.is_nan() {
                return Err("mid-dive");
            }
            if !same_place(body.position, body.settled) {
                return Err("not settled on the ground");
            }
            // Authoritative 2005 state lives in `units.infantry`, falling back to `movement.swbf2`.
            let state = w.units.infantry.as_ref()
                .and_then(|inf| inf.life_state(unit, u.generation, u.class_name))
                .or_else(|| w.movement.swbf2.state(unit.slot, u.generation, u.class_name))
                .map(|(_, st)| st);
            if let Some(st) = state {
                if st.tumble.is_some() {
                    return Err("knocked down");
                }
                if st.roll.is_some() {
                    return Err("mid-roll");
                }
                if st.land_cooldown > 0.0 {
                    return Err("recovering from a landing");
                }
                if st.unsupported_time.is_some() {
                    return Err("losing footing");
                }
            }
        }
        UnitBody::Droideka(body) => {
            if !crate::units::droideka::deployed(body.mode) {
                return Err("must unfold before changing unit");
            }
            if !body.grounded {
                return Err("not on the ground");
            }
            if !same_place(body.position, body.settled) {
                return Err("not settled on the ground");
            }
        }
    }
    Ok(())
}

/// The living soldier a human may change, and the post he may change at: none for a bot, a hero, a soldier in
/// a seat, an unsteady body or out of every post that allows it.
pub fn post_for(w: &World, character: Ref<Character>) -> Result<(Ref<Unit>, StrId), &'static str> {
    let unit = super::hero_award::live_body(w, character).ok_or("no living soldier")?;
    Ok((unit, post_of(w, character, unit)?))
}

/// The post `character`'s living body `unit` may change unit at.
pub(crate) fn post_of(w: &World, character: Ref<Character>, unit: Ref<Unit>) -> Result<StrId, &'static str> {
    steady(w, character, unit)?;
    let s = &w.sim.store;
    let u = s.unit.get(unit).ok_or("no soldier")?;
    let (at, look) = (u.position(), u.forward_on_foot());
    // A 2005 post its team spawns at has its spawn table; a 2004 one (no table) spawns at the battle's own points.
    let mission = s.spawning.teams.iter().any(|t| !t.classes.is_empty());
    let posts = || s.command_posts.posts.iter().filter_map(|&r| s.post.get(r)).filter(move |p| !mission || p.ai.is_some());
    if let Some(post) = posts().find(|post| may_change_at(post, u.team, &at, &look)) {
        return Ok(post.name);
    }
    // The game's second pass: a post object of his team within its own SwitchClassRadius (5 m for the
    // control zones, so a base with no capture region too), facing it.
    if let Some(post) = posts().find(|post| near_enough(post, u.team, &at, &look)) {
        return Ok(post.name);
    }
    Err(if !posts().any(|post| post.active && post.team == u.team && super::super::posts::contains(post, &at)) {
        "in no capture region of a post his team holds"
    } else {
        "not facing the post"
    })
}

/// The class named `name` on `character`'s team's roster, found without adding the name to the world's
/// strings (a hostile name costs nothing). Heroes are not on it for a change.
fn roster_class(w: &World, character: Ref<Character>, name: &str) -> Option<StrId> {
    let team = w.sim.store.character.get(character)?.team;
    let same = |id: &StrId| w.sim.strings.units(*id).iter().copied().eq(name.encode_utf16());
    match w.sim.store.spawning.teams.iter().find(|t| t.index == team && !t.classes.is_empty()) {
        Some(roster) => roster.classes.iter().find(|c| !c.hero && same(&c.name)).map(|c| c.name),
        None => crate::battle::f4_tail::roster_named(&w.battle, team, same),
    }
}

impl World {
    /// The Instant Action player changes unit at the post they stand in (`change_unit_at_post`): the post's name,
    /// or why the rule refuses.
    pub fn change_local_unit_at_post(&mut self, class: &str) -> Result<String, &'static str> {
        // A 2005 player changes from here (his mission connection holds him); a 2004 one in the players step.
        let character = crate::battle::f4_connections::local_mission(&self.battle).ok_or(NOT_A_MISSION_PLAYER)?;
        let post = self.change_unit_at_post(character, class, None)?;
        Ok(String::from_utf16_lossy(self.sim.strings.units(post)))
    }

    /// Read-only check of whether `player` (e.g. a 2004 Instant Action human before queueing `HsCommandKind::Change`)
    /// may change unit to `class` right now; returns the refusal reason without touching the world.
    pub fn check_player_change_unit(&mut self, player: u32, class: &str) -> Result<(), &'static str> {
        let Some(p) = self.input.players.pool.get(player as usize) else {
            return Err("no player");
        };
        let Some(target) = p.character.clone() else {
            return Err("no character");
        };
        let via = Via { target: target.clone(), ordinal: p.ordinal, auto_respawn: p.auto_respawn };
        let Some(character) = crate::battle::f4_core::resolve_character_ref(&self.battle, &self.sim.store, &target) else {
            return Err("no character");
        };
        let (unit, _) = post_for(self, character)?;
        let class = roster_class(self, character, class).ok_or("not a class of his team's roster")?;
        plan(self, character, unit, class, Some(via)).map(|_| ())
    }

    /// `character` changes unit at the post they stand in, to `class` of their team's roster (see the module):
    /// the post, or why the rule refuses, and then nothing changes. `via` is their connection (looked up when
    /// none is given). Everything is checked before anything is mutated.
    pub fn change_unit_at_post(&mut self, character: Ref<Character>, class: &str, via: Option<Via>) -> Result<StrId, &'static str> {
        let (unit, _) = post_for(self, character)?;
        let class = roster_class(self, character, class).ok_or("not a class of his team's roster")?;
        change_body(self, character, unit, class, via)
    }
}

/// The connection that plays `character`.
fn connection_of(w: &World, character: Ref<Character>) -> Option<Via> {
    w.input.players.pool.values().find_map(|p| {
        let target = p.character.as_ref()?;
        (crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, target) == Some(character))
            .then(|| Via { target: target.clone(), ordinal: p.ordinal, auto_respawn: p.auto_respawn })
    })
}

/// The atomic change for `character` whose living body is `unit`, to the roster class `class`.
/// Runs `plan` (read-only) first; only when every check passes does `apply` mutate the world.
pub(crate) fn change_body(w: &mut World, character: Ref<Character>, unit: Ref<Unit>, class: StrId, via: Option<Via>)
    -> Result<StrId, &'static str> {
    let planned = plan(w, character, unit, class, via)?;
    apply(w, planned)
}

/// Read-only validation and measurement for a change of unit. Mutates no world state on refusal.
fn plan(w: &mut World, character: Ref<Character>, unit: Ref<Unit>, class: StrId, via: Option<Via>)
    -> Result<Plan, &'static str> {
    let post = post_of(w, character, unit)?;
    let s = &w.sim.store;
    if s.battle.over || s.battle.game_over {
        return Err("the battle is decided");
    }
    let tick = f3::tick_in(&w.units) as u32;
    if w.battle.post_change_at.iter().any(|&(c, at)| c == character && tick.wrapping_sub(at) < COOLDOWN_TICKS) {
        return Err("changed a moment ago");
    }
    let team = s.character.get(character).ok_or("no character")?.team;
    let mission = s.spawning.teams.iter().find(|t| t.index == team && !t.classes.is_empty());
    let allowed = match mission {
        Some(roster) => roster.classes.iter().any(|c| c.name == class && !c.hero),
        // A 2004 battle keeps its rosters in the battle tail (and has no heroes).
        None => crate::battle::f4_tail::roster_has(&w.battle, team, class),
    };
    if !allowed {
        return Err("not a class of his team's roster");
    }
    if mission.is_some() {
        // The class must be one he may pick now (a specialist's points and limit). A change spends no reinforcement
        // (one soldier for another), so the team's count does not matter.
        let picks = w.event_rules().and_then(|rules| rules.waves.as_ref().map(|waves| (waves, rules.personal_points())));
        if picks.is_some_and(|(waves, points)| !waves.can_choose(s, team as usize, class, character, points)) {
            return Err("a class he may not pick now");
        }
    }
    let u = s.unit.get(unit).ok_or("no soldier")?;
    if u.class_name == class {
        return Err("already that class");
    }
    // He plays through a connection (every human does): the new soldier is made through it.
    via.or_else(|| connection_of(w, character)).ok_or("no connection")?;
    if !f3::can_make_in(w, character, Some(unit), class, false) {
        return Err("class unavailable right now");
    }
    let target_body = f3::class_body_in(w, class).ok_or("class unavailable right now")?;
    let old_class = u.class_name;
    let p = u.position();
    let at = [p.x, p.y, p.z];
    let yaw = u.aim_yaw();
    let standing_soldier = matches!(&u.soldier, UnitBody::Soldier(body) if body.posture == Posture::Stand);
    let old_life = LifeKey::of(unit, u);
    let water_contact = u.water_contact.clone();
    // Classic 2005 (the stock game, filmed): the new soldier comes at the post's spawn point, facing the way he
    // faced, with the new class's full load. Enhanced (and every 2004 change) keeps him where he stands with his
    // shares, so there must be room for the new body at his feet.
    let at_post = classic_at_post(w, post, at);
    if at_post.is_none() {
        match target_body {
            ClassBody::Droideka { ball_radius } => {
                if !room_for_a_droideka(w, at, yaw, ball_radius) {
                    return Err("not enough room to unfold here");
                }
            }
            ClassBody::Soldier => {
                if !room_for_a_soldier(w, at, yaw, standing_soldier) {
                    return Err("not enough room to stand here");
                }
            }
        }
    }
    let mut carry = measure(w, character, unit, at, yaw)?;
    if let Some(spot) = at_post {
        carry.at = spot;
        carry.exact = false;
        carry.kept.ammo = [None; 2];
    }
    Ok(Plan { character, old_unit: unit, old_class, old_life, post, class, team, tick, carry, water_contact })
}

/// The spawn point of `post` a Classic 2005 change sets the new soldier down at (the one nearest `near`, where
/// the old one stands); none in Enhanced and in a 2004 battle (there he stays where he stood).
fn classic_at_post(w: &mut World, post: StrId, near: [f64; 3]) -> Option<[f64; 3]> {
    // The 2005 game's rule, online and in Instant Action alike.
    if crate::battle::f4_tail::enhanced(&w.battle) || w.movement.family() != bfe_family::GameFamily::Swbf2 {
        return None;
    }
    let s = &w.sim.store;
    let post = s.command_posts.posts.iter().copied().find(|&r| s.post.get(r).is_some_and(|p| p.name == post))?;
    let mut held = crate::battle::spawning::change_points(s, post).to_vec();
    held.retain(|p| crate::battle::native_actions::spawn_lands_wedged(w, [p[0], p[1], p[2]]));
    Some(crate::battle::spawning::change_point(&w.sim.store, post, near, &held))
}

/// Applies an already-validated `Plan`: replaces the old body at its exact feet and carries every measured share
/// and active power effect onto the new body. If realizing the requested class fails after the old body left
/// quietly, restores the player's own class where he stood so his soldier is never lost quietly.
fn apply(w: &mut World, plan: Plan) -> Result<StrId, &'static str> {
    apply_with(w, plan, realize)
}

fn apply_with(
    w: &mut World,
    plan: Plan,
    mut make: impl FnMut(&mut World, &Carry, StrId, StrId) -> Option<Ref<Unit>>,
) -> Result<StrId, &'static str> {
    let living = w.sim.store.spawning.teams.iter().find(|t| t.index == plan.team).map(|t| t.living);
    let effects = w.combat.power_effects.take(plan.old_life);
    // His spawn protection runs on from where it was (or he has none): a change is not a spawn.
    let protection = f3::spawn_entry_in(&w.units, plan.old_unit.slot);
    super::hero_award::leave_quietly(w, plan.old_unit);
    let (new, restored) = match make(w, &plan.carry, plan.class, plan.post) {
        Some(unit) => (unit, false),
        None => {
            // The requested class could not be made after all: make his own class again where he stood.
            let Some(unit) = make(w, &plan.carry, plan.old_class, plan.post) else {
                if let Some(c) = w.sim.store.character.get_mut(plan.character) {
                    c.class_name = Some(plan.old_class);
                }
                return Err("no soldier could be made");
            };
            (unit, true)
        }
    };
    w.battle.held_choice.retain(|&c| c != plan.character);
    if let Some(c) = w.sim.store.character.get_mut(plan.character) {
        c.class_name = Some(if restored { plan.old_class } else { plan.class });
        c.hero = Some(false);
        if let Some(spawn) = c.spawn.as_mut() {
            spawn.ready = false;
        }
    }
    // One soldier for another: his team's living count stands as it was.
    if let (Some(count), Some(row)) = (living, w.sim.store.spawning.teams.iter_mut().find(|t| t.index == plan.team)) {
        row.living = count;
    }
    place(w, &plan.carry, new, effects, plan.water_contact);
    f3::carry_spawn_in(&mut w.units, new.slot, protection);
    if let Some(award) = w.battle.hero_award.as_mut() {
        award.soldier_replaced(plan.character, new);
    }
    w.battle.post_change_at.retain(|&(c, at)| c != plan.character && plan.tick.wrapping_sub(at) < COOLDOWN_TICKS);
    if restored {
        return Err("the class could not be made; he keeps his own");
    }
    w.battle.post_change_at.push((plan.character, plan.tick));
    Ok(plan.post)
}

/// Whether a deployed droideka standing at `at` facing `yaw` passes its own unfold clearance (`room_to_stand`),
/// clears buildings and enabled bodies on both of its collision spheres with `STAND_SLACK` margin, is not buried
/// under terrain, and has ground support (`normal.y > GROUND`) directly beneath its feet.
fn room_for_a_droideka(w: &mut World, at: [f64; 3], yaw: f64, ball: f64) -> bool {
    let world = f3::collision_world_in(&w.units);
    let mask = bfe_content::collision::mask::SOLDIER;
    if !crate::units::droideka::room_to_stand_at(at, |origin, dir, far| {
        crate::units::native::cast_in(w, world, origin, dir, far)
    }) {
        return false;
    }
    let spheres = crate::units::droideka::standing_spheres(at, yaw, ball, STAND_SLACK);
    if spheres.iter().any(|&(centre, r)| {
        crate::collision::spheres::overlaps_built_masked(&w.collision.state, world, centre, r, w.movement.flags(), mask)
    }) {
        return false;
    }
    let terrain = crate::collision::spheres::ground(&mut w.collision.state, world, at[0], at[2], at[1] + 2.0 * ball);
    if terrain.is_some_and(|(height, _)| height > at[1] + STAND_SLACK) {
        return false;
    }
    let foot_origin = Vector3::new(at[0], at[1] + ball, at[2]);
    crate::units::native::cast_in(w, world, &foot_origin, &DOWN, ball + 2.0 * STAND_SLACK)
        .is_some_and(|hit| hit.normal.y > crate::units::droideka::GROUND)
}

/// Whether a standing soldier at `at` facing `yaw` has room to stand. A soldier already settled in standing
/// posture keeps the exact same collision parts; any crouched/prone soldier or droideka changing into a standing
/// soldier must clear the soldier's headroom ray (`STAND_CLEAR`), both standing collision spheres (with
/// `STAND_SLACK` margin), and have ground support (`normal.y > STEEP_NORMAL`) beneath the lower sphere.
fn room_for_a_soldier(w: &mut World, at: [f64; 3], yaw: f64, already_standing: bool) -> bool {
    if already_standing {
        return true;
    }
    let world = f3::collision_world_in(&w.units);
    let mask = bfe_content::collision::mask::SOLDIER;
    let [from, length] = STAND_CLEAR;
    if crate::units::native::cast_in(w, world, &Vector3::new(at[0], at[1] + from, at[2]), &UP, length).is_some() {
        return false;
    }
    let parts = standing_parts(at, yaw);
    for (centre, r) in parts {
        if crate::collision::spheres::overlaps_sphere_masked(
            &mut w.collision.state, world, centre, r - STAND_SLACK, None, w.movement.flags(), mask,
        ) {
            return false;
        }
    }
    let ([lx, _, lz], lr) = parts[0];
    let origin = Vector3::new(lx, at[1] + lr, lz);
    crate::units::native::cast_in(w, world, &origin, &DOWN, lr + 2.0 * STAND_SLACK)
        .is_some_and(|hit| hit.normal.y > STEEP_NORMAL)
}

/// The new body of `class` for the change `carry`, made now at the exact old feet and facing with no downward
/// ground raycast: a 2005 connection player's by the battle's own spawn, a 2004 one's by his connection's spawn.
fn realize(w: &mut World, carry: &Carry, class: StrId, post: StrId) -> Option<Ref<Unit>> {
    let character = carry.character;
    if let Some(c) = w.sim.store.character.get_mut(character) {
        c.class_name = Some(class);
        if let Some(spawn) = c.spawn.as_mut() {
            spawn.timer = 0.0;
            spawn.ready = false;
        }
    }
    w.units.exact_spawn = carry.exact;
    let made = if crate::battle::f4_connections::plays_mission(&w.battle, character) {
        let s = &w.sim.store;
        let post = s.command_posts.posts.iter().copied().find(|&r| s.post.get(r).is_some_and(|p| p.name == post));
        post.and_then(|post| crate::battle::f4_connections::realize_now(w, character, class, post, carry.at, carry.yaw, carry.exact))
    } else {
        crate::battle::f4_connections::spawn_at(w, character, class, post, [carry.at[0], carry.at[1], carry.at[2], carry.yaw])
    };
    w.units.exact_spawn = false;
    made
}

/// Every exit of a player (his place handed to a bot or to another player, another team): nothing of his
/// changes of unit is kept for whoever plays that place next.
pub(crate) fn forget(w: &mut World, character: Ref<Character>) {
    w.battle.post_change_at.retain(|&(c, _)| c != character);
    w.battle.post_change_chain.retain(|entry| entry.character != character);
    w.battle.held_choice.retain(|&c| c != character);
}

/// A weapon's share of its ammunition as the 2005 game measures it: the spare magazines and the loaded one's
/// part, over the magazines it holds full (`most`).
pub fn ammo_share(reserve: f64, clip: f64, most: f64) -> f64 {
    if !(most > 0.0) || !reserve.is_finite() {
        return 1.0;
    }
    v8math::min(v8math::max((reserve + v8math::max(clip, 0.0)) / most, 0.0), 1.0)
}

/// The spare magazines and the loaded one's part for `total` magazines, keeping the partial loaded magazine
/// `loaded` (never granting a free reload on class swap, and never exceeding `total`).
pub fn refill(total: f64, loaded: f64) -> (f64, f64) {
    let total = v8math::max(total, 0.0);
    let clip = v8math::min(v8math::max(loaded, 0.0), v8math::min(total, 1.0));
    (total - clip, clip)
}

/// Measures every resource share carried off the old body, merging in any shares remembered from earlier hops in
/// `post_change_chain` so passing through a class without a resource never refills it.
fn measure(w: &mut World, character: Ref<Character>, unit: Ref<Unit>, at: [f64; 3], yaw: f64)
    -> Result<Carry, &'static str> {
    let defs = crate::combat::module::defs_in(&mut w.combat);
    let u = w.sim.store.unit.get(unit).ok_or("no soldier")?;
    let life = u.generation;
    let health = if u.combat.max_health > 0.0 {
        v8math::min(v8math::max(u.combat.health / u.combat.max_health, 0.0), 1.0)
    } else {
        1.0
    };
    let mut ammo_sums = [(0.0, 0.0, 0u32); 2];
    let mut heat_max: [Option<(f64, bool)>; 2] = [None, None];
    for weapon in &u.combat.weapons {
        let channel = weapon.channel(&defs.weapons);
        if !(channel == 0.0 || channel == 1.0) {
            continue;
        }
        let slot = channel as usize;
        let level = weapon.level(defs.weapons.class(weapon.def));
        let most = level.get(crate::combat::defs::K::Ammo).num();
        if !weapon.bottomless && most > 0.0 && weapon.reserve.is_finite() {
            ammo_sums[slot].0 += ammo_share(weapon.reserve, weapon.clip, most);
            ammo_sums[slot].1 += v8math::min(v8math::max(weapon.clip, 0.0), 1.0);
            ammo_sums[slot].2 += 1;
        }
        if level.get(crate::combat::defs::K::HeatPerShot).or(0.0) > 0.0 {
            let h = v8math::min(v8math::max(weapon.heat, 0.0), 1.0);
            heat_max[slot] = Some(match heat_max[slot] {
                Some((prev_h, prev_o)) => (v8math::max(prev_h, h), prev_o || weapon.overheated),
                None => (h, weapon.overheated),
            });
        }
    }
    let ammo = ammo_sums.map(|(sum, clip, n)| (n > 0).then(|| (sum / f64::from(n), clip / f64::from(n))));
    let (shield, energy, fuel) = match &u.soldier {
        UnitBody::Soldier(body) => {
            let energy = w.units.infantry.as_ref()
                .and_then(|inf| inf.life_state(unit, life, u.class_name))
                .or_else(|| w.movement.swbf2.state(unit.slot, life, u.class_name))
                .filter(|(t, _)| t.energy_capacity > 0.0)
                .map(|(t, st)| (v8math::min(v8math::max(st.energy / t.energy_capacity, 0.0), 1.0), st.exhausted));
            let has_jet = body.jet.recharge > 0.0
                || w.units.infantry.as_ref().is_some_and(|inf| inf.class_has_jetpack(u.class_name));
            let fuel = has_jet.then(|| v8math::min(v8math::max(body.fuel, 0.0), 1.0));
            (None, energy, fuel)
        }
        UnitBody::Droideka(body) => {
            let shield = body.shield.as_ref()
                .filter(|sh| sh.max > 0.0)
                .map(|sh| v8math::min(v8math::max(sh.value / sh.max, 0.0), 1.0));
            let energy = crate::units::module::droideka_energy_in(&w.units, unit.slot)
                .filter(|&(_, cap)| cap > 0.0)
                .map(|(cur, cap)| (v8math::min(v8math::max(cur / cap, 0.0), 1.0), false));
            (shield, energy, None)
        }
    };
    let mut kept = Kept { ammo, heat: heat_max, shield, energy, fuel };
    if let Some(prev) = w.battle.post_change_chain.iter().find(|e| e.character == character && e.unit == unit && e.life == life) {
        for slot in 0..2 {
            if kept.ammo[slot].is_none() {
                kept.ammo[slot] = prev.kept.ammo[slot];
            }
            if kept.heat[slot].is_none() {
                kept.heat[slot] = prev.kept.heat[slot];
            }
        }
        if kept.shield.is_none() {
            kept.shield = prev.kept.shield;
        }
        if kept.energy.is_none() {
            kept.energy = prev.kept.energy;
        }
        if kept.fuel.is_none() {
            kept.fuel = prev.kept.fuel;
        }
    }
    Ok(Carry { character, at, yaw, exact: true, health, kept })
}

/// One tick: a player held for his own choice (the hero taken) is free again once he stands, or once he is
/// gone from the battle.
pub(crate) fn advance(w: &mut World) {
    // In place: no allocation on the tick.
    let mut i = 0;
    while i < w.battle.held_choice.len() {
        let c = w.battle.held_choice[i];
        if w.sim.store.character.get(c).is_some_and(|c| c.human) && super::hero_award::live_body(w, c).is_none() {
            i += 1;
        } else {
            w.battle.held_choice.swap_remove(i);
        }
    }
}

fn place(w: &mut World, carry: &Carry, unit: Ref<Unit>, effects: Option<Received>, water_contact: Option<WaterContact>) {
    // Record what this change carried into `unit` for any subsequent hop in the same life chain.
    let life = w.sim.store.unit.get(unit).map_or(-1.0, |u| u.generation);
    w.battle.post_change_chain.retain(|e| e.character != carry.character);
    w.battle.post_change_chain.push(Chain { character: carry.character, unit, life, kept: carry.kept });
    let Some(u) = w.sim.store.unit.get(unit) else { return };
    let (hero, max_health, class_name) = (u.hero, u.combat.max_health, u.class_name);
    if hero {
        return;
    }
    let health = if carry.health <= 0.0 {
        f64::MIN_POSITIVE
    } else {
        v8math::min(v8math::max(max_health * carry.health, f64::MIN_POSITIVE), max_health)
    };
    if let Some(u) = w.sim.store.unit.get(unit) {
        let key = F3UnitKey::of(unit, u);
        command(w, F3Change { key, action: F3Action::Health, value: health, ..Default::default() });
    }
    let defs = crate::combat::module::defs_in(&mut w.combat);
    // A soldier's weapons fit a small fixed table (no allocation in the change's step).
    let mut loads = [(0u32, 0.0f64, 0.0f64); 16];
    let mut load_count = 0;
    let mut heats = [(0u32, 0.0f64, false); 16];
    let mut heat_count = 0;
    if let Some(u) = w.sim.store.unit.get(unit) {
        for (i, weapon) in u.combat.weapons.iter().enumerate().take(loads.len()) {
            let channel = weapon.channel(&defs.weapons);
            if !(channel == 0.0 || channel == 1.0) {
                continue;
            }
            let slot = channel as usize;
            let level = weapon.level(defs.weapons.class(weapon.def));
            let most = level.get(crate::combat::defs::K::Ammo).num();
            if !weapon.bottomless && most > 0.0 {
                if let Some((share, loaded)) = carry.kept.ammo[slot] {
                    let (reserve, clip) = refill(share * most, loaded);
                    loads[load_count] = (i as u32, reserve, clip);
                    load_count += 1;
                }
            }
            if level.get(crate::combat::defs::K::HeatPerShot).or(0.0) > 0.0 {
                if let Some((heat, overheated)) = carry.kept.heat[slot] {
                    heats[heat_count] = (i as u32, heat, overheated);
                    heat_count += 1;
                }
            }
        }
    }
    for &(index, reserve, clip) in &loads[..load_count] {
        for (field, value) in [(crate::gen::F3WeaponField::Reserve, reserve), (crate::gen::F3WeaponField::Clip, clip)] {
            if let Some(u) = w.sim.store.unit.get(unit) {
                let key = F3UnitKey::of(unit, u);
                command(w, F3Change { key, action: F3Action::WeaponField, field: field as u32, index, value, ..Default::default() });
            }
        }
    }
    let mut is_droideka = false;
    if let Some(u) = w.sim.store.unit.get_mut(unit) {
        for &(index, heat, overheated) in &heats[..heat_count] {
            if let Some(weapon) = u.combat.weapons.get_mut(index as usize) {
                weapon.heat = heat;
                weapon.overheated = overheated;
            }
        }
        match &mut u.soldier {
            UnitBody::Soldier(body) => {
                if let Some(wc) = water_contact {
                    u.water_contact = Some(wc);
                }
                if let Some(inf) = w.units.infantry.as_mut() {
                    let (energy_share, exhausted) = match carry.kept.energy {
                        Some((share, ex)) => (Some(share), ex),
                        None => (None, false),
                    };
                    inf.seed_life(&mut w.movement, unit, life, class_name, body, energy_share, exhausted, carry.kept.fuel);
                } else if body.jet.recharge > 0.0 {
                    let carried = v8math::min(v8math::max(carry.kept.fuel.unwrap_or(0.0), 0.0), 1.0);
                    body.fuel = carried;
                    if body.mover >= 0.0 {
                        w.movement.mover(body.mover as u32).fuel = carried;
                    }
                }
            }
            UnitBody::Droideka(body) => {
                is_droideka = true;
                if let Some(shield) = body.shield.as_mut() {
                    let share = v8math::min(v8math::max(carry.kept.shield.unwrap_or(0.0), 0.0), 1.0);
                    shield.value = v8math::min(v8math::max(shield.max * share, 0.0), shield.max);
                    shield.on = false;
                }
            }
        }
    }
    if is_droideka {
        let share = carry.kept.energy.map_or(0.0, |(e, _)| e);
        let _ = crate::units::module::set_droideka_energy_in(&mut w.units, unit.slot, share);
    }
    if let (Some(mut rx), Some(u)) = (effects, w.sim.store.unit.get(unit)) {
        rx.life = LifeKey::of(unit, u);
        rx.held = None;
        w.combat.power_effects.put(rx);
    }
    f3::changed_in(w, unit);
}

fn command(w: &mut World, change: F3Change) {
    change.put(f3::command_row_in(&mut w.units), &mut Vec::new());
    f3::f3_command_in(w);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_soldier_must_face_the_post_centre_within_the_games_cosine() {
        let at = Vector3::new(0.0, 0.0, 0.0);
        let centre = Vector3::new(0.0, 0.0, 10.0);
        assert!(facing(&at, &Vector3::new(0.0, 0.0, 1.0), &centre));
        // 80 degrees off: cosine 0.17, still facing; 82 degrees: 0.139, not.
        let look = |deg: f64| Vector3::new(v8math::sin(deg * std::f64::consts::PI / 180.0), 0.0, v8math::cos(deg * std::f64::consts::PI / 180.0));
        assert!(facing(&at, &look(80.0), &centre));
        assert!(!facing(&at, &look(82.0), &centre));
        assert!(!facing(&at, &Vector3::new(0.0, 0.0, -1.0), &centre));
        assert!(!facing(&centre, &Vector3::new(0.0, 0.0, 1.0), &centre), "standing on the centre itself");
    }

    #[test]
    fn non_mission_world_reports_not_a_mission_player() {
        let mut w = World::new();
        assert_eq!(w.change_local_unit_at_post("rep_inf_rifleman"), Err(NOT_A_MISSION_PLAYER));
    }
}

#[cfg(test)]
mod second_pass_tests {
    use super::*;

    #[test]
    fn a_post_object_of_his_team_within_its_switch_radius_and_faced_allows_the_change() {
        let post = crate::gen::Post { active: true, team: 1.0, position: [0.0, 0.0, 4.0], switch_class_radius: 5.0, ..Default::default() };
        let (at, ahead) = (Vector3::new(0.0, 0.0, 0.0), Vector3::new(0.0, 0.0, 1.0));
        assert!(near_enough(&post, 1.0, &at, &ahead));
        assert!(!near_enough(&post, 2.0, &at, &ahead), "the other team's post");
        assert!(!near_enough(&post, 1.0, &at, &Vector3::new(0.0, 0.0, -1.0)), "facing away");
        assert!(!near_enough(&post, 1.0, &Vector3::new(0.0, 0.0, -1.5), &ahead), "5.5 m away");
        assert!(!near_enough(&crate::gen::Post { switch_class_radius: 0.0, ..post.clone() }, 1.0, &at, &ahead), "no radius (2004)");
        assert!(!near_enough(&crate::gen::Post { active: false, ..post }, 1.0, &at, &ahead), "out of the battle");
    }
}

#[cfg(test)]
mod ammunition_tests {
    use super::*;

    #[test]
    fn the_share_counts_spare_magazines_and_the_loaded_ones_part() {
        // A fresh weapon: its ammunition less the loaded magazine spare, the magazine full.
        assert_eq!(ammo_share(4.0, 1.0, 5.0), 1.0);
        // One round of sixty left in the magazine and four spare: not a whole share (the round is not a magazine).
        assert!((ammo_share(4.0, 1.0 / 60.0, 5.0) - (4.0 + 1.0 / 60.0) / 5.0).abs() < 1e-12);
        assert_eq!(ammo_share(0.0, 0.0, 5.0), 0.0, "empty");
        assert_eq!(ammo_share(9.0, 1.0, 5.0), 1.0, "never above a whole share");
    }

    #[test]
    fn a_change_never_reloads_the_magazine() {
        assert_eq!(refill(0.0, 0.0), (0.0, 0.0), "an empty weapon stays empty");
        assert_eq!(refill(0.4, 0.4), (0.0, 0.4), "part of a magazine stays loaded");
        assert_eq!(refill(0.4, 1.0), (0.0, 0.4), "never loads more than total");
        let (reserve, clip) = refill(3.25, 0.25);
        assert!((reserve - 3.0).abs() < 1e-12 && (clip - 0.25).abs() < 1e-12, "partial clip is not refilled");
        let (reserve, clip) = refill(3.4, 1.0);
        assert!((reserve - 2.4).abs() < 1e-12 && clip == 1.0);
    }

    #[test]
    fn changing_a_to_b_to_a_never_adds_rounds() {
        // Weapons of five and of three magazines; both full and partial clips pass through B and back.
        for (start, loaded) in [(0.0, 0.0), (0.02, 0.02), (0.5, 0.5), (1.0, 0.25), (2.3, 0.3), (4.9, 0.9), (5.0, 1.0)] {
            let (reserve, clip) = refill(start, loaded);
            let share = ammo_share(reserve, clip, 5.0);
            let (b_reserve, b_clip) = refill(share * 3.0, clip);
            let back = ammo_share(b_reserve, b_clip, 3.0);
            let (a_reserve, a_clip) = refill(back * 5.0, b_clip);
            assert!(a_reserve + a_clip <= start + 1e-9, "{start} came back as {}", a_reserve + a_clip);
            assert!(a_clip <= loaded + 1e-9, "loaded clip never grew: {loaded} -> {a_clip}");
            assert!((a_reserve + a_clip - start).abs() < 1e-9, "{start}: nothing lost either");
        }
    }
}

#[cfg(test)]
mod spawn_post_tests {
    use super::*;

    #[test]
    fn only_a_post_its_team_spawns_at_allows_a_change() {
        let at = Vector3::new(0.0, 0.0, 0.0);
        let ahead = Vector3::new(0.0, 0.0, 1.0);
        let post = |ai: Option<crate::gen::PostAi>| crate::gen::Post {
            active: true, team: 1.0, position: [0.0, 0.0, 4.0], switch_class_radius: 5.0, ai, ..Default::default()
        };
        let table = |path: bool, points: f64| Some(crate::gen::PostAi {
            spawn_path: path.then(|| crate::gen::SpawnPath { present: true, points: Vec::new() }),
            class_spawn_points: points,
            ..Default::default()
        });
        assert!(near_enough(&post(table(true, 0.0)), 1.0, &at, &ahead), "a spawn path");
        assert!(near_enough(&post(table(false, 2.0)), 1.0, &at, &ahead), "class spawn points");
        assert!(!near_enough(&post(table(false, 0.0)), 1.0, &at, &ahead), "a post nobody spawns at");
        assert!(near_enough(&post(None), 1.0, &at, &ahead), "no table (a 2004 post: the battle's own points)");
    }

    #[test]
    fn post_of_rejects_a_mission_post_without_a_spawn_table() {
        let mut w = World::new();
        let rifle = w.sim.strings.intern_str("rep_inf_rifleman");
        let cp_no_ai = w.sim.strings.intern_str("cp_no_ai");
        let cp_spawn = w.sim.strings.intern_str("cp_spawn");
        let character = w.sim.store.character.insert(Character { team: 1.0, human: true, ..Default::default() });
        let unit = w.sim.store.unit.insert(Unit {
            alive: true,
            team: 1.0,
            class_name: rifle,
            character: Some(character),
            soldier: UnitBody::Soldier(crate::gen::Soldier {
                position: [0.0, 0.0, 0.0],
                previous: [0.0, 0.0, 0.0],
                settled: [0.0, 0.0, 0.0],
                grounded: true,
                aim_yaw: 0.0,
                ..Default::default()
            }),
            ..Default::default()
        });
        w.sim.store.spawning.teams.push(crate::gen::SpawnTeam {
            index: 1.0,
            classes: vec![crate::gen::SpawnClass { name: rifle, target: 1.0, hero: false }],
            ..Default::default()
        });
        let p_no_ai = w.sim.store.post.insert(crate::gen::Post {
            name: cp_no_ai, active: true, team: 1.0, position: [0.0, 0.0, 3.0], switch_class_radius: 5.0, ai: None, ..Default::default()
        });
        w.sim.store.command_posts.posts.push(p_no_ai);
        assert!(post_of(&w, character, unit).is_err(), "a 2005 mission post without ai spawn table is refused");
        let p_spawn = w.sim.store.post.insert(crate::gen::Post {
            name: cp_spawn, active: true, team: 1.0, position: [0.0, 0.0, 3.0], switch_class_radius: 5.0,
            ai: Some(crate::gen::PostAi {
                spawn_path: Some(crate::gen::SpawnPath { present: true, points: Vec::new() }),
                ..Default::default()
            }),
            ..Default::default()
        });
        w.sim.store.command_posts.posts.push(p_spawn);
        assert_eq!(post_of(&w, character, unit), Ok(cp_spawn));
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;
    use crate::battle::rules::hero_award::{HeroAward, HeroSettings};
    use crate::gen::{Combat, F3UnitItems, F4BattleSetup, Soldier, Spawn, SpawnClass, SpawnTeam};

    fn setup_plan() -> (Box<World>, Plan, StrId, StrId, StrId) {
        let mut w = World::new();
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        let old_class = w.sim.strings.intern_str("rep_inf_rifleman");
        let new_class = w.sim.strings.intern_str("rep_inf_rocketeer");
        let post = w.sim.strings.intern_str("cp1");
        let at = [12.5, 3.25, -7.75];
        let yaw = 1.25;
        let character = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            class_name: Some(old_class),
            spawn: Some(Spawn { timer: 0.0, ready: false, ..Default::default() }),
            ..Default::default()
        });
        let water_contact = WaterContact {
            gun_under: Some(false),
            under: Some(1.5),
            wake_clock: Some(0.25),
            splash_clock: Some(0.5),
        };
        let old_unit = w.sim.store.unit.insert(Unit {
            alive: true,
            generation: 4.0,
            team: 1.0,
            class_name: old_class,
            character: Some(character),
            water_contact: Some(water_contact.clone()),
            combat: Combat { health: 120.0, max_health: 300.0, team: 1.0, ..Default::default() },
            soldier: UnitBody::Soldier(Soldier {
                position: at,
                previous: at,
                settled: at,
                grounded: true,
                aim_yaw: yaw,
                ..Default::default()
            }),
            ..Default::default()
        });
        w.sim.store.character.get_mut(character).unwrap().unit = Some(old_unit);
        w.sim.store.battle.characters.push(character);
        w.sim.calls.result(F4BattleSetup::WORDS, |row, heap| {
            F4BattleSetup::default().put(row, heap);
        });
        crate::battle::f4_core::f4_battle_init_in(&mut w);
        crate::battle::f4_core::configure_tail(&mut w.battle, false, None);
        f3::items_in(&mut w.units).unit_items(&w.sim.strings, F3UnitItems::default());
        f3::adopt_for_test_in(&mut w, old_unit);
        w.sim.store.spawning.teams.push(SpawnTeam {
            index: 1.0,
            living: 5.0,
            classes: vec![
                SpawnClass { name: old_class, target: 1.0, hero: false },
                SpawnClass { name: new_class, target: 1.0, hero: false },
            ],
            ..Default::default()
        });
        let old_life = LifeKey::of(old_unit, w.sim.store.unit.get(old_unit).unwrap());
        let attacker = LifeKey { slot: 99, generation: 1, life: 1.0 };
        w.combat.power_effects.reserve(old_unit.slot as usize + 1);
        w.combat.power_effects.ignite(old_life, attacker, 25.0, 4.0, None);
        let mut award = HeroAward::new(HeroSettings::default(), 1);
        award.offer_to(1, character);
        award.soldier_replaced(character, old_unit);
        w.battle.hero_award = Some(award);
        let carry = measure(&mut w, character, old_unit, at, yaw).expect("carry measured");
        let plan = Plan {
            character,
            old_unit,
            old_class,
            old_life,
            post,
            class: new_class,
            team: 1.0,
            tick: 120,
            carry,
            water_contact: Some(water_contact),
        };
        (w, plan, old_class, new_class, post)
    }

    #[test]
    fn failed_realize_after_plan_restores_old_class_in_place_with_carried_state() {
        let (mut w, plan, old_class, new_class, post) = setup_plan();
        let character = plan.character;
        let old_unit = plan.old_unit;
        let at = plan.carry.at;
        let yaw = plan.carry.yaw;

        let mut attempts = Vec::new();
        let mut restored_ref = None;
        let outcome = apply_with(&mut w, plan, |w, carry, class, at_post| {
            attempts.push((class, carry.at, carry.yaw, at_post));
            if let Some(c) = w.sim.store.character.get_mut(carry.character) {
                c.class_name = Some(class);
            }
            if class == new_class {
                return None;
            }
            // Simulate realizing his own class at the exact old place.
            let unit = w.sim.store.unit.insert(Unit {
                alive: true,
                generation: 5.0,
                team: 1.0,
                class_name: class,
                character: Some(carry.character),
                combat: Combat { health: 300.0, max_health: 300.0, team: 1.0, ..Default::default() },
                soldier: UnitBody::Soldier(Soldier {
                    position: carry.at,
                    previous: carry.at,
                    settled: carry.at,
                    grounded: true,
                    aim_yaw: carry.yaw,
                    ..Default::default()
                }),
                ..Default::default()
            });
            w.sim.store.character.get_mut(carry.character).unwrap().unit = Some(unit);
            f3::adopt_for_test_in(w, unit);
            w.sim.store.spawning.teams[0].living += 1.0;
            restored_ref = Some(unit);
            Some(unit)
        });

        assert_eq!(outcome, Err("the class could not be made; he keeps his own"));
        assert_eq!(attempts, vec![(new_class, at, yaw, post), (old_class, at, yaw, post)]);

        let restored = restored_ref.expect("fallback realized the old class");
        assert_ne!(restored, old_unit);
        let old = w.sim.store.unit.get(old_unit).unwrap();
        assert!(!old.alive && old.combat.dead, "old body left quietly");

        let body = w.sim.store.unit.get(restored).unwrap();
        assert!(body.alive && !body.combat.dead, "restored soldier is alive");
        assert_eq!(body.class_name, old_class);
        match &body.soldier {
            UnitBody::Soldier(s) => {
                assert_eq!(s.position, at);
                assert_eq!(s.previous, at);
                assert_eq!(s.settled, at);
                assert_eq!(s.aim_yaw, yaw);
            }
            _ => panic!("expected restored soldier body"),
        }
        assert!((body.combat.health - 120.0).abs() < 1e-9, "carried health share kept: {}", body.combat.health);
        let wc = body.water_contact.as_ref().expect("water contact carried onto restored soldier");
        assert_eq!((wc.gun_under, wc.under, wc.wake_clock, wc.splash_clock), (Some(false), Some(1.5), Some(0.25), Some(0.5)));

        let restored_life = LifeKey::of(restored, body);
        let burn = w.combat.power_effects.burning(restored_life).expect("burn effect carried onto restored soldier");
        assert!((burn.dps - 25.0).abs() < 1e-9 && (burn.seconds - 4.0).abs() < 1e-9);
        assert!(w.combat.power_effects.held(restored_life).is_none());

        let c = w.sim.store.character.get(character).unwrap();
        assert_eq!(c.class_name, Some(old_class));
        assert_eq!(c.unit, Some(restored));
        assert!(!w.battle.held_choice.contains(&character), "player is not left held on the spawn screen");
        assert_eq!(w.sim.store.spawning.teams[0].living, 5.0, "team living count unchanged");
        assert!(w.battle.post_change_at.is_empty(), "failed change charges no cooldown");
        assert_eq!(
            w.battle.post_change_chain.last().map(|e| (e.character, e.unit)),
            Some((character, restored)),
            "carry chain tracks the restored soldier"
        );
        assert_eq!(
            w.battle.hero_award.as_ref().unwrap().sides()[1].0,
            Some(character),
            "open hero offer stays attached to the player"
        );
    }

    // With the host's spawn protection at 10 s, a player who changes unit at his post every second for 30 s
    // is covered only for 10 s from his spawn: a change carries his protection exactly (the tick his soldier
    // entered), it never starts a new window, so hits land once that one window has ended. The stand-in maker
    // makes each body as a real spawn does, arming protection from the current tick.
    #[test]
    fn changing_unit_every_second_never_starts_a_new_spawn_protection_window() {
        let (mut w, plan, old_class, new_class, post) = setup_plan();
        let character = plan.character;
        f3::set_spawn_protection_in(&mut w.units, 10);
        let start = 6000u32;
        f3::set_tick_in(&mut w.units, start);
        w.sim.store.unit.get_mut(plan.old_unit).unwrap().human = true;
        f3::note_spawn_in(&mut w.units, plan.old_unit.slot);
        let make = |w: &mut World, carry: &Carry, class: StrId, _post: StrId| {
            w.sim.store.character.get_mut(carry.character).unwrap().class_name = Some(class);
            let unit = w.sim.store.unit.insert(Unit {
                alive: true,
                human: true,
                generation: 1.0,
                team: 1.0,
                class_name: class,
                character: Some(carry.character),
                combat: Combat { health: 300.0, max_health: 300.0, team: 1.0, ..Default::default() },
                soldier: UnitBody::Soldier(Soldier { position: carry.at, previous: carry.at, settled: carry.at, grounded: true, ..Default::default() }),
                ..Default::default()
            });
            w.sim.store.character.get_mut(carry.character).unwrap().unit = Some(unit);
            f3::adopt_for_test_in(w, unit);
            // A new body enters as a spawn does: protection armed from this tick.
            f3::note_spawn_in(&mut w.units, unit.slot);
            Some(unit)
        };
        let protected = |w: &World| {
            let body = w.sim.store.character.get(character).unwrap().unit.unwrap();
            f3::spawn_protected_in(&w.units, body.slot, w.sim.store.unit.get(body).unwrap())
        };
        assert!(protected(&w), "his spawn is covered");
        let mut plan = Some(plan);
        for second in 1..=30u32 {
            let tick = start + second * 60;
            f3::set_tick_in(&mut w.units, tick);
            let mut p = plan.take().unwrap_or_else(|| {
                let old_unit = w.sim.store.character.get(character).unwrap().unit.unwrap();
                let u = w.sim.store.unit.get(old_unit).unwrap();
                let (at, yaw) = { let p = u.position(); ([p.x, p.y, p.z], u.aim_yaw()) };
                let carry = measure(&mut w, character, old_unit, at, yaw).expect("carry measured");
                let old_life = LifeKey::of(old_unit, w.sim.store.unit.get(old_unit).unwrap());
                let old = w.sim.store.unit.get(old_unit).unwrap().class_name;
                Plan { character, old_unit, old_class: old, old_life, post, class: old_class, team: 1.0, tick, carry, water_contact: None }
            });
            p.class = if second % 2 == 1 { new_class } else { old_class };
            p.tick = tick;
            w.battle.post_change_at.clear();
            apply_with(&mut w, p, make).expect("the change is made");
            assert_eq!(protected(&w), second < 10, "second {second}: covered only inside his spawn's 10 s");
        }
    }

    #[test]
    fn double_realize_failure_restores_character_class_name_and_returns_error() {
        let (mut w, plan, old_class, new_class, post) = setup_plan();
        let character = plan.character;
        let at = plan.carry.at;
        let yaw = plan.carry.yaw;

        let mut attempts = Vec::new();
        let outcome = apply_with(&mut w, plan, |w, carry, class, at_post| {
            attempts.push((class, carry.at, carry.yaw, at_post));
            if let Some(c) = w.sim.store.character.get_mut(carry.character) {
                c.class_name = Some(class);
            }
            None
        });

        assert_eq!(outcome, Err("no soldier could be made"));
        assert_eq!(attempts, vec![(new_class, at, yaw, post), (old_class, at, yaw, post)]);
        assert_eq!(w.sim.store.character.get(character).unwrap().class_name, Some(old_class));
        assert!(w.battle.held_choice.contains(&character));
    }
}
