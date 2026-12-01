//! Changing unit at a command post after spawning.
//!
//! The 2005 game's rule: a soldier on foot (not a hero) who stands in the capture region of a post his own team
//! holds, facing it (the cosine between where he looks and the post's centre above 0.15), and presses the
//! Enter/Use key gets his deployment screen while he lives. The class picked there replaces his soldier where
//! he stands, facing as he faced, with the same share of health and of each weapon channel's ammunition (a
//! hero class comes full); the old soldier is gone without a death, a reinforcement or points. Closing the
//! screen keeps the soldier as he was.
//!
//! The 2004 game has no such rule. Battlefront Eternal brings the same rule to 2004 battles as an Enhanced
//! addition, on by default; a battle where nobody uses it runs exactly as before.
use crate::gen::{Character, F3Action, F3Change, F3UnitKey, Unit};
use crate::store::{Ref, StrId};
use crate::units::f3;
use crate::world::owner::World;
use three::Vector3;

/// The least cosine between the soldier's look and the way to the post's centre.
pub const FACING: f64 = 0.15;
/// How long a change waits for the new soldier, in ticks; after that it is dropped.
const WAIT_TICKS: u32 = 600;

/// What the new soldier takes over from the old one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Carry {
    character: Ref<Character>,
    at: [f64; 3],
    yaw: f64,
    /// The old soldier's share of health.
    health: f64,
    /// Each weapon channel's share of ammunition.
    ammo: [Option<f64>; 2],
    /// Made inside the battle tail's step (a 2004 Instant Action soldier): placed there too.
    in_step: bool,
    /// Ticks waited for the new soldier.
    waited: u32,
}

/// Whether a soldier on `team` standing at `at` and looking along `look` may change unit at `post`: its capture
/// region holds him, his team holds it, it is in the battle, and he faces its centre.
pub fn may_change_at(post: &crate::gen::Post, team: f64, at: &Vector3, look: &Vector3) -> bool {
    if !post.active || post.team != team || !super::super::posts::contains(post, at) {
        return false;
    }
    let [x, y, z] = post.position;
    facing(at, look, &Vector3::new(x, y, z))
}

/// The game's second pass: his team's post object within its class's SwitchClassRadius of him, which he faces.
pub fn near_enough(post: &crate::gen::Post, team: f64, at: &Vector3, look: &Vector3) -> bool {
    let [x, y, z] = post.position;
    let centre = Vector3::new(x, y, z);
    post.active && post.team == team && post.switch_class_radius > 0.0
        && v8math::hypot3(centre.x - at.x, centre.y - at.y, centre.z - at.z) < post.switch_class_radius
        && facing(at, look, &centre)
}

/// The game's facing test: the way from `at` to `centre`, made unit length, against the unit-length `look`.
pub fn facing(at: &Vector3, look: &Vector3, centre: &Vector3) -> bool {
    let (dx, dy, dz) = (centre.x - at.x, centre.y - at.y, centre.z - at.z);
    let length = v8math::hypot3(dx, dy, dz);
    length > 1e-4 && (look.x * dx + look.y * dy + look.z * dz) / length > FACING
}

/// The living soldier a human may change, and the post he may change at: none for a bot, a hero, a soldier in
/// a seat or out of every post that allows it.
pub fn post_for(w: &World, character: Ref<Character>) -> Result<(Ref<Unit>, StrId), &'static str> {
    let unit = super::hero_award::live_body(w, character).ok_or("no living soldier")?;
    Ok((unit, post_of(w, character, unit)?))
}

/// The post `character`'s living soldier `unit` may change unit at.
pub(crate) fn post_of(w: &World, character: Ref<Character>, unit: Ref<Unit>) -> Result<StrId, &'static str> {
    let s = &w.sim.store;
    let c = s.character.get(character).ok_or("no character")?;
    if !c.human || c.hero == Some(true) {
        return Err("not a human trooper");
    }
    let u = s.unit.get(unit).ok_or("no soldier")?;
    if !u.alive || u.combat.dead || u.seat.is_some() || u.hero {
        return Err("not a living trooper on foot");
    }
    let (at, look) = (u.position(), u.forward_on_foot());
    let posts = || s.command_posts.posts.iter().filter_map(|&r| s.post.get(r));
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

impl World {
    /// The Instant Action player changes unit at the post they stand in (`change_unit_at_post`): the post's name,
    /// or why the rule refuses.
    pub fn change_local_unit_at_post(&mut self, class: &str) -> Result<String, &'static str> {
        let core = crate::battle::f4_core::local_unit(&self.battle).and_then(|u| self.sim.store.unit.get(u)?.character);
        let tail = crate::battle::f4_tail::local_body(&self.battle)
            .and_then(|(unit, plays)| plays.or_else(|| self.sim.store.unit.get(unit)?.character));
        let mission = crate::battle::f4_connections::local_mission(&self.battle);
        let character = mission.or(tail).or(core).ok_or("no local character")?;
        let post = self.change_unit_at_post(character, class)?;
        Ok(String::from_utf16_lossy(self.sim.strings.units(post)))
    }

    /// `character` changes unit at the post they stand in, to `class` of their team's roster: their soldier
    /// leaves the field without a death and the post where the new class is to spawn is returned; that soldier
    /// then takes the old one's place, facing and share of health and ammunition. When the rule does not allow
    /// it now, why, and nothing changes.
    pub fn change_unit_at_post(&mut self, character: Ref<Character>, class: &str) -> Result<StrId, &'static str> {
        let unit = super::hero_award::live_body(self, character).ok_or("no living soldier")?;
        let class = self.sim.strings.intern_str(class);
        change_body(self, character, unit, class, None)
    }
}

/// The change itself, for `character` whose living soldier is `unit`. `step` is the battle tail's own services
/// when the change runs inside its step (a 2004 Instant Action soldier lives in the tail's store); the new
/// soldier is then placed inside the step too.
pub(crate) fn change_body(w: &mut World, character: Ref<Character>, unit: Ref<Unit>, class: StrId,
    step: Option<f3::WorldServices<'_>>) -> Result<StrId, &'static str> {
    let post = post_of(w, character, unit)?;
    let s = &w.sim.store;
    let team = s.character.get(character).ok_or("no character")?.team;
    let allowed = match s.spawning.teams.iter().find(|t| t.index == team && !t.classes.is_empty()) {
        Some(roster) => roster.classes.iter().any(|c| c.name == class && !c.hero),
        // A 2004 battle keeps its rosters in the battle tail (and has no heroes).
        None => crate::battle::f4_tail::roster_has(&w.battle, team, class),
    };
    if !allowed {
        return Err("not a class of his team's roster");
    }
    let u = s.unit.get(unit).ok_or("no soldier")?;
    let p = u.position();
    let health = if u.combat.max_health > 0.0 { v8math::min(v8math::max(u.combat.health / u.combat.max_health, 0.0), 1.0) } else { 1.0 };
    let ammo = ammo_shares(w, unit);
    let carry = Carry { character, at: [p.x, p.y, p.z], yaw: w.sim.store.unit.get(unit).map_or(0.0, Unit::aim_yaw), health, ammo,
        in_step: step.is_some(), waited: 0 };
    super::hero_award::leave_quietly_with(w, unit, step);
    // His choice is made: the wait ends now and his last choice is cleared, as the spawn manager does when a
    // wait ends, so the class he picked is taken on this tick.
    if let Some(spawn) = w.sim.store.character.get_mut(character).and_then(|c| c.spawn.as_mut()) {
        spawn.timer = 0.0;
        spawn.ready = false;
    }
    if let Some(c) = w.sim.store.character.get_mut(character) {
        c.class_name = Some(class);
    }
    w.battle.post_changes.retain(|c| c.character != character);
    w.battle.post_changes.push(carry);
    Ok(post)
}

/// Each weapon channel's share of ammunition, as the game carries it to the new class: the mean, over the
/// channel's weapons that run out, of rounds in reserve over the most they hold.
fn ammo_shares(w: &mut World, unit: Ref<Unit>) -> [Option<f64>; 2] {
    let defs = crate::combat::module::defs_in(&mut w.combat);
    let Some(u) = w.sim.store.unit.get(unit) else { return [None, None] };
    let mut sums = [(0.0, 0u32); 2];
    for weapon in &u.combat.weapons {
        let most = weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::Ammo).num();
        let channel = weapon.channel(&defs.weapons);
        if weapon.bottomless || most.is_nan() || most <= 0.0 || !weapon.reserve.is_finite() || !(channel == 0.0 || channel == 1.0) {
            continue;
        }
        let at = channel as usize;
        // His rounds with the loaded one (a fresh weapon's reserve is its ammunition less the loaded round), so a
        // full weapon is a whole share.
        let loaded = if weapon.clip >= weapon.per_shot - 1e-6 { 1.0 } else { 0.0 };
        sums[at].0 += v8math::min(v8math::max((weapon.reserve + loaded) / most, 0.0), 1.0);
        sums[at].1 += 1;
    }
    sums.map(|(sum, n)| (n > 0).then(|| sum / f64::from(n)))
}

/// One tick, outside the battle tail's step: a changed soldier's new body takes the old one's place, facing and
/// share of health and ammunition.
pub(crate) fn advance(w: &mut World) {
    // A player held for his own choice is free again once he stands.
    if !w.battle.held_choice.is_empty() {
        let held = std::mem::take(&mut w.battle.held_choice);
        w.battle.held_choice = held.into_iter().filter(|&c| super::hero_award::live_body(w, c).is_none()).collect();
    }
    place(w, false, None);
}

/// The same inside the battle tail's step, with its services, for changes made there.
pub(crate) fn advance_in_step(w: &mut World, services: f3::WorldServices<'_>) {
    place(w, true, Some(services));
}

fn place(w: &mut World, in_step: bool, mut services: Option<f3::WorldServices<'_>>) {
    if !w.battle.post_changes.iter().any(|c| c.in_step == in_step) {
        return;
    }
    let mut changes = std::mem::take(&mut w.battle.post_changes);
    changes.retain_mut(|carry| {
        if carry.in_step != in_step {
            return true;
        }
        let Some(unit) = super::hero_award::live_body(w, carry.character) else {
            carry.waited += 1;
            return carry.waited < WAIT_TICKS;
        };
        let Some(u) = w.sim.store.unit.get(unit) else { return false };
        let (hero, max_health) = (u.hero, u.combat.max_health);
        let key = F3UnitKey::of(unit, u);
        command(w, F3Change { key, action: F3Action::BodySpawn, vector: carry.at, value: carry.yaw, ..Default::default() }, &mut services);
        if hero {
            return false;
        }
        let health = v8math::min(v8math::max(max_health * carry.health, 1.0), max_health);
        if let Some(u) = w.sim.store.unit.get(unit) {
            let key = F3UnitKey::of(unit, u);
            command(w, F3Change { key, action: F3Action::Health, value: health, ..Default::default() }, &mut services);
        }
        let defs = crate::combat::module::defs_in(&mut w.combat);
        let reserves: Vec<(u32, f64)> = w.sim.store.unit.get(unit).map_or_else(Vec::new, |u| {
            u.combat.weapons.iter().enumerate().filter_map(|(i, weapon)| {
                let most = weapon.level(defs.weapons.class(weapon.def)).get(crate::combat::defs::K::Ammo).num();
                let channel = weapon.channel(&defs.weapons);
                let share = carry.ammo.get(channel as usize).copied().flatten()?;
                if weapon.bottomless || most.is_nan() || most <= 0.0 || !(channel == 0.0 || channel == 1.0) {
                    return None;
                }
                let loaded = if weapon.clip >= weapon.per_shot - 1e-6 { 1.0 } else { 0.0 };
                Some((i as u32, v8math::max(0.0, (share * (most - loaded)).floor())))
            }).collect()
        });
        for (index, reserve) in reserves {
            if let Some(u) = w.sim.store.unit.get(unit) {
                let key = F3UnitKey::of(unit, u);
                command(w, F3Change { key, action: F3Action::WeaponField, field: crate::gen::F3WeaponField::Reserve as u32, index,
                    value: reserve, ..Default::default() }, &mut services);
            }
        }
        false
    });
    w.battle.post_changes = changes;
}

fn command(w: &mut World, change: F3Change, services: &mut Option<f3::WorldServices<'_>>) {
    change.put(f3::command_row_in(&mut w.units), &mut Vec::new());
    match services {
        Some(services) => { f3::f3_command_with_in(w, services.reborrow()); }
        None => { f3::f3_command_in(w); }
    }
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
