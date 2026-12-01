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
use crate::gen::{Character, F3Action, F3Change, F3UnitKey, Unit, UnitBody};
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

/// The game's facing test: the way from `at` to `centre`, made unit length, against the unit-length `look`.
pub fn facing(at: &Vector3, look: &Vector3, centre: &Vector3) -> bool {
    let (dx, dy, dz) = (centre.x - at.x, centre.y - at.y, centre.z - at.z);
    let length = v8math::hypot3(dx, dy, dz);
    length > 1e-4 && (look.x * dx + look.y * dy + look.z * dz) / length > FACING
}

/// The living soldier a human may change, and the post he may change at: none for a bot, a hero, a soldier in
/// a seat or out of every post that allows it.
pub fn post_for(w: &World, character: Ref<Character>) -> Result<(Ref<Unit>, StrId), &'static str> {
    let s = &w.sim.store;
    let c = s.character.get(character).ok_or("no character")?;
    if !c.human || c.hero == Some(true) {
        return Err("not a human trooper");
    }
    let unit = super::hero_award::live_body(w, character).ok_or("no living soldier")?;
    let u = s.unit.get(unit).ok_or("no soldier")?;
    if !u.alive || u.combat.dead || u.seat.is_some() || u.hero {
        return Err("not a living trooper on foot");
    }
    let (at, look) = (u.position(), u.forward_on_foot());
    let posts = || s.command_posts.posts.iter().filter_map(|&r| s.post.get(r));
    if let Some(post) = posts().find(|post| may_change_at(post, u.team, &at, &look)) {
        return Ok((unit, post.name));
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
        if super::hero_award::live_body(self, character).is_none() {
            // What the battle holds for him, for the log.
            let s = &self.sim.store;
            let show = |u: Option<Ref<Unit>>| u.and_then(|u| s.unit.get(u).map(|b| (u.slot, b.alive, b.combat.dead, b.character.map(|c| c.slot))));
            eprintln!("post change: character {} unit {:?} connection {:?} tail {:?} core {:?}", character.slot,
                show(s.character.get(character).and_then(|c| c.unit)),
                show(crate::battle::f4_connections::body_of(&self.battle, character)),
                show(crate::battle::f4_tail::local_body(&self.battle).map(|(u, _)| u)),
                show(crate::battle::f4_core::local_unit(&self.battle)));
        }
        let post = self.change_unit_at_post(character, class)?;
        Ok(String::from_utf16_lossy(self.sim.strings.units(post)))
    }

    /// `character` changes unit at the post they stand in, to `class` of their team's roster: their soldier
    /// leaves the field without a death and the post where the new class is to spawn is returned; that soldier
    /// then takes the old one's place, facing and share of health. When the rule does not allow it now, why, and
    /// nothing changes.
    pub fn change_unit_at_post(&mut self, character: Ref<Character>, class: &str) -> Result<StrId, &'static str> {
        let (unit, post) = post_for(self, character)?;
        let s = &self.sim.store;
        let team = s.character.get(character).ok_or("no character")?.team;
        let class = self.sim.strings.intern_str(class);
        let roster = s.spawning.teams.iter().find(|t| t.index == team).ok_or("no roster")?;
        if !roster.classes.iter().any(|c| c.name == class && !c.hero) {
            return Err("not a class of his team's roster");
        }
        let u = s.unit.get(unit).ok_or("no soldier")?;
        let p = u.position();
        let health = if u.combat.max_health > 0.0 { v8math::min(v8math::max(u.combat.health / u.combat.max_health, 0.0), 1.0) } else { 1.0 };
        let carry = Carry { character, at: [p.x, p.y, p.z], yaw: u.aim_yaw(), health, waited: 0 };
        super::hero_award::leave_quietly(self, unit);
        // His choice is made: the wait ends now and his last choice is cleared, as the spawn manager does when a
        // wait ends, so the class he picked is taken on this tick.
        if let Some(spawn) = self.sim.store.character.get_mut(character).and_then(|c| c.spawn.as_mut()) {
            spawn.timer = 0.0;
            spawn.ready = false;
        }
        if let Some(c) = self.sim.store.character.get_mut(character) {
            c.class_name = Some(class);
        }
        self.battle.post_changes.retain(|c| c.character != character);
        self.battle.post_changes.push(carry);
        Ok(post)
    }
}

/// One tick: a changed soldier's new body takes the old one's place, facing and share of health.
pub(crate) fn advance(w: &mut World) {
    // A player held for his own choice is free again once he stands.
    if !w.battle.held_choice.is_empty() {
        let held = std::mem::take(&mut w.battle.held_choice);
        w.battle.held_choice = held.into_iter().filter(|&c| super::hero_award::live_body(w, c).is_none()).collect();
    }
    if w.battle.post_changes.is_empty() {
        return;
    }
    let mut changes = std::mem::take(&mut w.battle.post_changes);
    changes.retain_mut(|carry| {
        let body = super::hero_award::live_body(w, carry.character);
        let Some(unit) = body else {
            carry.waited += 1;
            return carry.waited < WAIT_TICKS;
        };
        let Some(u) = w.sim.store.unit.get(unit).filter(|u| u.alive && !u.combat.dead) else { return false };
        let key = F3UnitKey::of(unit, u);
        let health = if u.hero { u.combat.max_health } else { u.combat.max_health * carry.health };
        command(w, F3Change { key, action: F3Action::BodySpawn, vector: carry.at, value: carry.yaw, ..Default::default() });
        if let Some(u) = w.sim.store.unit.get(unit) {
            let key = F3UnitKey::of(unit, u);
            command(w, F3Change { key, action: F3Action::Health, value: v8math::min(v8math::max(health, 1.0), u.combat.max_health), ..Default::default() });
        }
        false
    });
    w.battle.post_changes = changes;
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
}
