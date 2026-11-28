//! The 2005 game's hero award in a battle with heroes on: when a team's hero unlocks, who is given it, and when
//! the team has a hero again after one falls.
//!
//! The settings are the game's Instant Action hero page: the hero unlocks by points (the best player of the team's
//! humans reaching the points, or on a team of bots the team's points together) or by time; it goes to the best
//! player, the worst, or anyone, a human before any bot; a fallen hero's team has one again after the respawn
//! seconds, or never (then the hero must unlock anew). A bot chosen is taken from its body at once and comes back
//! as the hero; a human chosen is offered the hero, which they take by coming back as the hero (any other class
//! declines it), and an offer still open after thirty seconds passes to the next choice.
use crate::battle::rules::awards::Credit;
use crate::battle::spawning::{self, TEAM_COUNT};
use crate::gen::{Attacker, Character, Post, Unit};
use crate::store::{Ref, StrId};
use crate::units::f3;
use crate::world::owner::World;

/// When a team's hero unlocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeroUnlock {
    /// The team's best human's points reach this (a team of bots: its points together).
    Points(u32),
    /// The battle has run this many seconds.
    Seconds(u32),
}

/// Who is given an unlocked hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeroAssign {
    Best,
    Worst,
    Random,
}

/// A battle's hero settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeroSettings {
    pub unlock: HeroUnlock,
    pub assign: HeroAssign,
    /// Seconds before a fallen hero's team has a hero again; none for never (the hero unlocks anew).
    pub respawn: Option<u32>,
}

impl Default for HeroSettings {
    /// The game's Instant Action page as it opens: by points, 10, the best player, back after 90 seconds.
    fn default() -> Self {
        Self { unlock: HeroUnlock::Points(10), assign: HeroAssign::Best, respawn: Some(90) }
    }
}

impl HeroSettings {
    /// Within the hero page's own ranges, with room: at most 1,000 points, a day, an hour to come back.
    pub fn valid(&self) -> bool {
        let unlock = match self.unlock {
            HeroUnlock::Points(points) => points <= 1000,
            HeroUnlock::Seconds(seconds) => seconds <= 86_400,
        };
        unlock && self.respawn.is_none_or(|s| s <= 3600)
    }
}

/// How long an offer to a human stays open, in seconds.
const OFFER_SECONDS: u32 = 30;
const TICKS_PER_SECOND: u32 = 60;

#[derive(Clone, Debug, Default)]
struct Team {
    unlocked: bool,
    /// Unlocked since the last choice: a hero is chosen without waiting.
    fresh: bool,
    holder: Option<Ref<Character>>,
    /// The holder has taken the field as the hero.
    fielded: bool,
    /// An open offer: to whom, since when, and the body they had then (a new body ends the offer).
    offer: Option<(Ref<Character>, u32, Option<Ref<Unit>>)>,
    declined: Vec<Ref<Character>>,
    fell_at: Option<u32>,
}

/// The hero award's state through a battle.
#[derive(Clone, Debug)]
pub struct HeroAward {
    settings: HeroSettings,
    tick: u32,
    draw: u32,
    teams: [Team; TEAM_COUNT],
    /// Each member's points by the game's own table, while the award runs (heroes on).
    points: Vec<(Ref<Character>, i32)>,
    /// Each command post's team when last seen, and the soldier who was alone in its region when it went neutral.
    posts: Vec<(Ref<Post>, f64, Option<Ref<Character>>)>,
}

impl HeroAward {
    pub fn new(settings: HeroSettings, seed: u32) -> Self {
        Self { settings, tick: 0, draw: seed, teams: Default::default(), points: Vec::new(), posts: Vec::new() }
    }

    fn add_points(&mut self, character: Ref<Character>, points: i32) {
        match self.points.iter_mut().find(|(c, _)| *c == character) {
            Some((_, total)) => *total = total.saturating_add(points),
            None => self.points.push((character, points)),
        }
    }

    fn points(&self, character: Ref<Character>) -> i32 {
        self.points.iter().find(|(c, _)| *c == character).map_or(0, |(_, p)| *p)
    }

    /// A roster place changes hands, or its player moves to a different team.
    /// Withdrawing an offer or a fielded bot this way does not start a death clock.
    pub(crate) fn roster_changed(&mut self, who: Ref<Character>, kept_team: Option<usize>) {
        if kept_team.is_none() {
            self.points.retain(|(c, _)| *c != who);
            for (_, _, capturer) in &mut self.posts {
                if *capturer == Some(who) { *capturer = None; }
            }
        }
        for (i, team) in self.teams.iter_mut().enumerate() {
            if kept_team == Some(i) { continue; }
            team.declined.retain(|&c| c != who);
            if team.holder == Some(who) {
                team.holder = None;
                team.fielded = false;
                team.fresh = true;
            }
            if team.offer.is_some_and(|(c, _, _)| c == who) {
                team.offer = None;
                team.fresh = true;
            }
        }
    }
}

/// The points the game's own table gives a kill a soldier credited with: an enemy bot 1, an enemy human 2, a
/// teammate -2, himself -1 (a hero's points do not grow; the kill's special cases, such as near a post, are not
/// kept here).
pub(crate) fn kill_points(himself: bool, teammate: bool, victim_human: bool) -> i32 {
    match (himself, teammate, victim_human) {
        (true, _, _) => -1,
        (false, true, _) => -2,
        (false, false, true) => 2,
        (false, false, false) => 1,
    }
}

/// The points for taking a post alone, as the stock game's own scoreboard shows them: one soldier who
/// neutralizes an enemy post and then captures it, nobody else in its region at either moment, earns 5. Other
/// takes (a post that was neutral, several soldiers, help from a teammate) earn nothing here yet.
pub(crate) const POST_TAKEN_ALONE: i32 = 5;

/// One post's change as the award sees it: `was` and `now` its team (0 neutral), `alone` the one soldier in its
/// region and their team, `neutralizer` the soldier remembered from its neutralizing. The soldier to credit with
/// taking it alone, if any.
pub(crate) fn post_taken<T: Copy + PartialEq>(was: f64, now: f64, alone: Option<(T, f64)>, neutralizer: &mut Option<T>) -> Option<T> {
    if was == now {
        return None;
    }
    if now == 0.0 {
        *neutralizer = alone.filter(|&(_, team)| team != was).map(|(who, _)| who);
        return None;
    }
    let credit = match (was == 0.0, alone, *neutralizer) {
        (true, Some((who, team)), Some(n)) if who == n && team == now => Some(who),
        _ => None,
    };
    *neutralizer = None;
    credit
}

/// The one living soldier on foot inside a post's region and their team; none when nobody or several are.
fn alone_in(w: &World, post: &Post) -> Option<(Ref<Character>, f64)> {
    let s = &w.sim.store;
    let mut found = None;
    for &r in &s.spawning.characters {
        let Some(c) = s.character.get(r) else { continue };
        let Some(body) = c.unit.and_then(|u| s.unit.get(u)) else { continue };
        if !body.alive || body.combat.dead || body.seat.is_some() {
            continue;
        }
        let crate::gen::UnitBody::Soldier(soldier) = &body.soldier else { continue };
        let at = three::Vector3::new(soldier.position[0], soldier.position[1], soldier.position[2]);
        if !crate::battle::posts::contains(post, &at) {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some((r, c.team));
    }
    found
}

/// The posts' changes since the last tick, credited to a soldier who took one alone (not a hero: a hero's points
/// do not grow).
fn post_points(w: &World, award: &mut HeroAward) {
    let s = &w.sim.store;
    for &r in &s.command_posts.posts {
        let Some(post) = s.post.get(r) else { continue };
        let team = if post.team.is_nan() { 0.0 } else { post.team };
        let Some(i) = award.posts.iter().position(|(p, _, _)| *p == r) else {
            award.posts.push((r, team, None));
            continue;
        };
        if award.posts[i].1 == team {
            continue;
        }
        let alone = alone_in(w, post);
        let (_, was, neutralizer) = &mut award.posts[i];
        let credit = post_taken(*was, team, alone, neutralizer);
        *was = team;
        if let Some(who) = credit.filter(|&who| s.character.get(who).is_some_and(|c| c.hero != Some(true))) {
            award.add_points(who, POST_TAKEN_ALONE);
        }
    }
}

/// A kill a character is credited with, counted while the award runs.
pub(crate) fn credited_kill(w: &mut World, credit: Credit, victim: Ref<Character>, victim_human: bool, victim_team: i32) {
    let Some(killer) = credit.character else { return };
    if w.sim.store.battle.over || w.sim.store.character.get(killer).is_none_or(|c| c.hero == Some(true)) {
        return;
    }
    let Some(award) = w.battle.hero_award.as_mut() else { return };
    award.add_points(killer, kill_points(killer == victim, credit.team == victim_team, victim_human));
}

/// A member of a team as the award weighs them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Candidate<T> {
    pub who: T,
    pub human: bool,
    pub points: i32,
}

/// Whether a team's hero unlocks now: by points, the best of its humans', or on a team without humans, its
/// members' points together; by time, once the battle has run the seconds.
pub(crate) fn unlocks<T>(unlock: HeroUnlock, tick: u32, members: &[Candidate<T>]) -> bool {
    match unlock {
        HeroUnlock::Points(points) => {
            let points = i64::from(points);
            let best_human = members.iter().filter(|m| m.human).map(|m| i64::from(m.points)).max();
            best_human.unwrap_or_else(|| members.iter().map(|m| i64::from(m.points)).sum()) >= points
        }
        HeroUnlock::Seconds(seconds) => tick > seconds.saturating_mul(TICKS_PER_SECOND),
    }
}

/// The member given the hero: the humans if any, else the bots; among them the highest by the assign rule, a
/// tie drawn by `draw(n)` (an index below `n`).
pub(crate) fn choose<T: Copy>(assign: HeroAssign, members: &[Candidate<T>], draw: &mut dyn FnMut(usize) -> usize) -> Option<T> {
    let human = members.iter().any(|m| m.human);
    let score = |m: &Candidate<T>| match assign {
        HeroAssign::Best => i64::from(m.points),
        HeroAssign::Worst => -i64::from(m.points),
        HeroAssign::Random => 0,
    };
    let pool: Vec<&Candidate<T>> = members.iter().filter(|m| m.human == human).collect();
    let top = pool.iter().map(|m| score(m)).max()?;
    let tied: Vec<T> = pool.iter().filter(|m| score(m) == top).map(|m| m.who).collect();
    let pick = if tied.len() == 1 { 0 } else { draw(tied.len()).min(tied.len() - 1) };
    Some(tied[pick])
}

/// One battle tick of the award. It starts with the battle's heroes on and a hero class on a team (the shared
/// hero rule's), with the settings the mission was admitted with.
pub(crate) fn advance(w: &mut World) {
    if w.battle.hero_award.is_none() {
        let fielded = w.sim.store.spawning.heroes && w.sim.store.spawning.teams.iter().any(|t| t.classes.iter().any(|c| c.hero));
        let Some((settings, seed)) = w.mission_state().map(|(rules, _)| {
            let host = rules.host();
            (host.hero_settings.unwrap_or_default(), host.config.seed)
        }) else { return };
        if !fielded {
            return;
        }
        w.battle.hero_award = Some(HeroAward::new(settings, seed));
    }
    let Some(mut award) = w.battle.hero_award.take() else { return };
    if !w.sim.store.battle.over {
        award.tick = award.tick.saturating_add(1);
        post_points(w, &mut award);
        for t in 1..TEAM_COUNT {
            step_team(w, &mut award, t);
        }
    }
    w.battle.hero_award = Some(award);
}

/// A member's points: the award's count by the game's table and what the mission's script awarded them.
fn points_of(w: &World, award: &HeroAward, character: Ref<Character>) -> i32 {
    let scripted = w.event_rules()
        .and_then(|rules| rules.personal_points().iter().find(|p| p.character == character))
        .map_or(0, |p| p.points);
    award.points(character).saturating_add(scripted)
}

fn step_team(w: &mut World, award: &mut HeroAward, t: usize) {
    let Some(team) = w.sim.store.spawning.teams.get(t) else { return };
    let Some(hero) = team.classes.iter().position(|c| c.hero) else { return };
    let members = team.characters.clone();
    let tick = award.tick;
    let settings = award.settings;
    let points: Vec<i32> = members.iter().map(|&r| points_of(w, award, r)).collect();
    let state = &mut award.teams[t];

    // The holder: fielded as the hero, fallen, or (a human) spawned as another class.
    if let Some(holder) = state.holder {
        let c = w.sim.store.character.get(holder);
        let (exists, human, as_hero) = (c.is_some(), c.is_some_and(|c| c.human), c.is_some_and(|c| c.hero == Some(true)));
        let body = c.and_then(|c| c.unit).and_then(|u| w.sim.store.unit.get(u)).is_some_and(|u| u.alive && !u.combat.dead);
        match (body, as_hero, state.fielded) {
            _ if !exists => state.holder = None,
            (true, true, _) => state.fielded = true,
            (true, false, false) if human => {
                // He took the field as another class: the offer was not taken.
                state.holder = None;
                state.declined.push(holder);
                state.fresh = true;
            }
            (false, _, true) | (_, false, true) => {
                state.holder = None;
                state.fielded = false;
                state.fell_at = Some(tick);
                state.declined.clear();
                if settings.respawn.is_none() {
                    state.unlocked = false;
                }
                if !human {
                    set_class(w, holder, 0.0);
                }
            }
            _ => {}
        }
    }

    // Only the award gives the hero in a 2005 battle: a member between lives holding the hero's class without
    // being given it (the shared roster's activation hands the class to a team's last bot) takes class 0, the
    // head of the list.
    let hero_name = w.sim.store.spawning.teams[t].classes[hero].name;
    for &r in &members {
        if Some(r) == state.holder || state.offer.is_some_and(|(o, _, _)| o == r) {
            continue;
        }
        let holds = w.sim.store.character.get(r).is_some_and(|c| c.class_name == Some(hero_name) && c.unit.is_none());
        if holds {
            set_class(w, r, 0.0);
        }
    }

    let candidates = |w: &World, declined: &[Ref<Character>]| -> Vec<Candidate<Ref<Character>>> {
        members
            .iter()
            .zip(&points)
            .filter(|(r, _)| !declined.contains(r))
            .filter_map(|(&r, &points)| w.sim.store.character.get(r).map(|c| Candidate { who: r, human: c.human, points }))
            .collect()
    };

    if !state.unlocked && unlocks(settings.unlock, tick, &candidates(w, &[])) {
        state.unlocked = true;
        state.fresh = true;
    }

    // An open offer, as the game ends it: the human coming back as the hero takes it, coming back as any
    // other class declines it, and so does its time running out.
    if let Some((human, since, then)) = state.offer {
        let c = w.sim.store.character.get(human);
        let body = c.and_then(|c| c.unit).filter(|&u| w.sim.store.unit.get(u).is_some_and(|u| u.alive && !u.combat.dead));
        let as_hero = c.is_some_and(|c| c.hero == Some(true));
        if body.is_some() && body != then {
            state.offer = None;
            if as_hero {
                state.holder = Some(human);
                state.fielded = true;
            } else {
                state.declined.push(human);
                state.fresh = true;
            }
        } else if c.is_none() || tick.saturating_sub(since) >= OFFER_SECONDS * TICKS_PER_SECOND {
            state.offer = None;
            state.declined.push(human);
            state.fresh = true;
        }
    }

    let due = state.fresh
        || settings.respawn.is_some_and(|s| state.fell_at.is_none_or(|at| tick.saturating_sub(at) >= s.saturating_mul(TICKS_PER_SECOND)));
    if !state.unlocked || state.holder.is_some() || state.offer.is_some() || !due {
        return;
    }
    let pool = candidates(w, &state.declined);
    let Some(chosen) = choose(settings.assign, &pool, &mut |n| award_draw(&mut award.draw, n)) else { return };
    let state = &mut award.teams[t];
    state.fresh = false;
    if let Some(c) = w.sim.store.character.get(chosen).filter(|c| c.human) {
        state.offer = Some((chosen, tick, c.unit));
        return;
    }
    state.holder = Some(chosen);
    state.fielded = false;
    // A bot chosen leaves its body at once and comes back as the hero.
    let body = w.sim.store.character.get(chosen).and_then(|c| c.unit).filter(|&u| w.sim.store.unit.get(u).is_some_and(|u| u.alive && !u.combat.dead));
    if let Some(r) = body {
        f3::with_services_in(w, |w, services| {
            crate::combat::live::damage_in(w, r, f64::INFINITY, Attacker::Null, services.expect("admitted character services"))
        });
    }
    set_class(w, chosen, hero as f64);
}

/// An open offer of the hero to a human, as the HUD shows it (the game's "Play as %s?" and its countdown).
#[derive(Clone, Debug, PartialEq)]
pub struct HeroOfferSight {
    /// The offered character's place in the battle's character list.
    pub place: usize,
    /// The hero's name as the battle shows it (its display name, else its class).
    pub hero: String,
    /// The hero's class, the one a spawn names to take the offer.
    pub class: String,
    /// Seconds left to take it.
    pub seconds: f64,
}

impl World {
    /// Every open hero offer, for the HUD; none in a battle without heroes.
    pub fn hero_offers(&self, out: &mut Vec<HeroOfferSight>) {
        out.clear();
        let Some(award) = self.battle.hero_award.as_ref() else { return };
        let s = &self.sim.store;
        for (t, team) in award.teams.iter().enumerate() {
            let Some((character, since, _)) = team.offer else { continue };
            let Some(place) = s.spawning.characters.iter().position(|&r| r == character) else { continue };
            let Some(class) = s.spawning.teams.get(t).and_then(|k| k.classes.iter().find(|c| c.hero)).map(|c| c.name) else {
                continue;
            };
            let name = super::super::f4_core::mission_hero_name(&self.battle, class).unwrap_or(class);
            let elapsed = f64::from(award.tick.saturating_sub(since)) / f64::from(TICKS_PER_SECOND);
            out.push(HeroOfferSight {
                place,
                hero: String::from_utf16_lossy(self.sim.strings.units(name)),
                class: String::from_utf16_lossy(self.sim.strings.units(class)),
                seconds: (f64::from(OFFER_SECONDS) - elapsed).max(0.0),
            });
        }
    }

    /// The player at `place` in the battle's character list declines the hero offered to them (the Decline
    /// key): the offer ends now and, as the game passes it on, the next choice is made on the next tick, the
    /// player left out of it. False when no offer is open to that player.
    pub fn decline_hero_offer(&mut self, place: usize) -> bool {
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let Some(award) = self.battle.hero_award.as_mut() else { return false };
        let Some(team) = award.teams.iter_mut().find(|t| t.offer.is_some_and(|(c, _, _)| c == character)) else {
            return false;
        };
        team.offer = None;
        team.declined.push(character);
        team.fresh = true;
        true
    }
}

/// The class a character may take besides their team's roster: the team's hero while the award offers it to
/// them (the game lists it last on their deployment screen, and spawning as it takes the offer).
pub(crate) fn offered_class(w: &World, character: Ref<Character>) -> Option<(usize, StrId)> {
    let award = w.battle.hero_award.as_ref()?;
    let t = award.teams.iter().position(|team| team.offer.is_some_and(|(c, _, _)| c == character))?;
    let class = w.sim.store.spawning.teams.get(t)?.classes.iter().find(|c| c.hero)?.name;
    Some((t, class))
}

fn award_draw(draw: &mut u32, below: usize) -> usize {
    *draw = draw.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*draw >> 8) as usize) % below.max(1)
}

fn set_class(w: &mut World, character: Ref<Character>, index: f64) {
    let battle = &w.battle;
    spawning::set_class_named(&mut w.sim.store, character, index, &w.sim.strings, |class| {
        super::super::f4_core::mission_hero_name(battle, class)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_soldier_who_takes_an_enemy_post_alone_earns_five_and_nobody_else_does() {
        let mut neutralizer = None;
        // Team 2's post: soldier 7 of team 1 alone neutralizes it, then alone captures it.
        assert_eq!(post_taken(2.0, 0.0, Some((7, 1.0)), &mut neutralizer), None);
        assert_eq!(post_taken(0.0, 1.0, Some((7, 1.0)), &mut neutralizer), Some(7));
        assert_eq!(POST_TAKEN_ALONE, 5);
        // Captured with a teammate beside them (nobody alone), or by another soldier: nothing.
        let mut n = None;
        post_taken(2.0, 0.0, Some((7, 1.0)), &mut n);
        assert_eq!(post_taken(0.0, 1.0, None, &mut n), None);
        let mut n = None;
        post_taken(2.0, 0.0, Some((7, 1.0)), &mut n);
        assert_eq!(post_taken(0.0, 1.0, Some((8, 1.0)), &mut n), None);
        // A post that was neutral from the start, or its own team taking it back: nothing.
        let mut n = None;
        assert_eq!(post_taken(0.0, 1.0, Some((7, 1.0)), &mut n), None);
        let mut n = None;
        post_taken(1.0, 0.0, Some((9, 2.0)), &mut n);
        assert_eq!(post_taken(0.0, 1.0, Some((10, 1.0)), &mut n), None);
        // Several soldiers at the neutralizing: nothing remembered.
        let mut n = None;
        post_taken(2.0, 0.0, None, &mut n);
        assert_eq!(n, None::<u32>);
    }


    fn member(who: u8, human: bool, points: i32) -> Candidate<u8> {
        Candidate { who, human, points }
    }

    #[test]
    fn a_team_with_humans_unlocks_by_its_best_human_and_a_team_of_bots_by_its_points_together() {
        let humans = [member(1, true, 4), member(2, true, 9), member(3, false, 40)];
        assert!(!unlocks(HeroUnlock::Points(10), 0, &humans));
        assert!(unlocks(HeroUnlock::Points(9), 0, &humans));
        let bots = [member(1, false, 4), member(2, false, 6)];
        assert!(unlocks(HeroUnlock::Points(10), 0, &bots));
        assert!(!unlocks(HeroUnlock::Points(11), 0, &bots));
        assert!(!unlocks(HeroUnlock::Seconds(2), 120, &bots));
        assert!(unlocks(HeroUnlock::Seconds(2), 121, &bots));
    }

    #[test]
    fn the_hero_goes_to_a_human_before_any_bot_and_by_the_assign_rule_among_them() {
        let mut first = |_: usize| 0;
        let team = [member(1, false, 50), member(2, true, 3), member(3, true, 7)];
        assert_eq!(choose(HeroAssign::Best, &team, &mut first), Some(3));
        assert_eq!(choose(HeroAssign::Worst, &team, &mut first), Some(2));
        let bots = [member(4, false, 5), member(5, false, 8), member(6, false, 8)];
        assert_eq!(choose(HeroAssign::Best, &bots, &mut first), Some(5));
        assert_eq!(choose(HeroAssign::Best, &bots, &mut |n| n - 1), Some(6));
        assert_eq!(choose(HeroAssign::Random, &bots, &mut |_| 1), Some(5));
        assert_eq!(choose::<u8>(HeroAssign::Best, &[], &mut first), None);
    }

    #[test]
    fn a_kill_scores_by_the_games_table() {
        assert_eq!(kill_points(false, false, false), 1, "an enemy bot");
        assert_eq!(kill_points(false, false, true), 2, "an enemy human");
        assert_eq!(kill_points(false, true, true), -2, "a teammate");
        assert_eq!(kill_points(true, true, true), -1, "himself");
    }

    #[test]
    fn a_member_s_points_add_up_across_kills() {
        let mut award = HeroAward::new(HeroSettings::default(), 1);
        let (a, b) = (Ref::new(1, 1), Ref::new(2, 1));
        award.add_points(a, 2);
        award.add_points(b, 1);
        award.add_points(a, -1);
        assert_eq!((award.points(a), award.points(b), award.points(Ref::new(3, 1))), (1, 1, 0));
    }

    #[test]
    fn an_unused_place_loses_its_hero_claim_without_a_death_or_an_inherited_score() {
        let mut award = HeroAward::new(Default::default(), 1);
        let (old, other) = (Ref::new(1, 1), Ref::new(2, 1));
        award.add_points(old, 8);
        award.add_points(other, 3);
        award.posts.push((Ref::new(7, 1), 0., Some(old)));
        award.teams[1] = Team { unlocked: true, holder: Some(old), fielded: true, ..Default::default() };
        award.teams[2].declined = vec![old, other];
        award.teams[2].fell_at = Some(90);
        award.roster_changed(old, None);
        let team = &award.teams[1];
        assert!(team.unlocked && team.fresh && !team.fielded);
        assert_eq!((team.holder, team.fell_at), (None, None));
        assert_eq!((award.points(old), award.points(other), award.posts[0].2), (0, 3, None));
        assert_eq!(award.teams[2].declined, [other]);
        assert_eq!(award.teams[2].fell_at, Some(90));
    }

    #[test]
    fn changing_team_with_an_open_offer_keeps_the_players_points_and_releases_the_offer() {
        let mut award = HeroAward::new(Default::default(), 1);
        let who = Ref::new(2, 1);
        award.add_points(who, 4);
        award.teams[1].offer = Some((who, 37, None));
        award.roster_changed(who, Some(1));
        assert!(award.teams[1].offer.is_some());
        award.roster_changed(who, Some(2));
        let team = &award.teams[1];
        assert!(team.fresh && team.offer.is_none() && team.fell_at.is_none());
        assert_eq!(award.points(who), 4);
    }

    #[test]
    fn the_settings_open_as_the_games_instant_action_page() {
        assert_eq!(HeroSettings::default(), HeroSettings { unlock: HeroUnlock::Points(10), assign: HeroAssign::Best, respawn: Some(90) });
        assert!(HeroSettings::default().valid());
        assert!(!HeroSettings { respawn: Some(3601), ..Default::default() }.valid());
        assert!(!HeroSettings { unlock: HeroUnlock::Points(1001), ..Default::default() }.valid());
    }

    #[test]
    fn a_declined_or_timed_out_offer_passes_on_even_when_respawn_is_never() {
        use crate::gen::{SpawnClass, SpawnTeam};
        let mut w = World::new();
        let soldier = w.sim.strings.intern_str("inf_rifle");
        let champion = w.sim.strings.intern_str("inf_champion");
        let h1 = w.sim.store.character.insert(Character { index: 0., team: 1., human: true, ..Default::default() });
        let h2 = w.sim.store.character.insert(Character { index: 1., team: 1., human: true, ..Default::default() });
        let h3 = w.sim.store.character.insert(Character { index: 2., team: 1., human: true, ..Default::default() });
        w.sim.store.spawning.heroes = true;
        w.sim.store.spawning.characters = vec![h1, h2, h3];
        w.sim.store.spawning.teams = vec![
            SpawnTeam::default(),
            SpawnTeam {
                characters: vec![h1, h2, h3],
                classes: vec![
                    SpawnClass { name: soldier, hero: false, ..Default::default() },
                    SpawnClass { name: champion, hero: true, ..Default::default() },
                ],
                ..Default::default()
            },
        ];
        // Unlock by time 0 s, respawn never: only `fresh` causes the next choice to be made.
        let mut award = HeroAward::new(
            HeroSettings { unlock: HeroUnlock::Seconds(0), assign: HeroAssign::Best, respawn: None },
            1,
        );
        award.add_points(h1, 10);
        award.add_points(h2, 5);
        award.add_points(h3, 1);
        w.battle.hero_award = Some(award);

        let step = |w: &mut World| {
            let mut a = w.battle.hero_award.take().unwrap();
            a.tick = a.tick.saturating_add(1);
            step_team(w, &mut a, 1);
            w.battle.hero_award = Some(a);
        };
        let offer_place = |w: &World| {
            let mut out = Vec::new();
            w.hero_offers(&mut out);
            out.first().map(|o| o.place)
        };

        step(&mut w);
        assert_eq!(offer_place(&w), Some(0), "best human receives the offer first");
        assert!(w.decline_hero_offer(0));
        assert!(!w.decline_hero_offer(0));
        assert_eq!(offer_place(&w), None);
        step(&mut w);
        assert_eq!(offer_place(&w), Some(1), "decline passes to the next human on the next tick");

        // Letting the 30 s countdown expire with respawn = None also passes the offer on.
        let expired = OFFER_SECONDS * TICKS_PER_SECOND;
        for _ in 0..expired {
            step(&mut w);
        }
        assert_eq!(offer_place(&w), Some(2), "expired offer passes on even with respawn = None");
    }
}
