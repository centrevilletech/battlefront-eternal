//! The 2005 game's hero award in a battle with heroes on: when a team's hero unlocks, who is given it, and when
//! the team has a hero again after one falls.
//!
//! The settings are the game's Instant Action hero page: the hero unlocks by points (the best player of the team's
//! humans reaching the points, or on a team of bots the team's points together) or by time; it goes to the best
//! player, the worst, or anyone, a human before any bot by default. With Human players only, bots neither
//! unlock nor receive the hero. If everyone passes, the team can be asked again after the configured
//! respawn delay, unless it is Never. A fallen hero's team has one again after the respawn
//! seconds, or never. A bot chosen is taken from its body at once and comes back
//! as the hero; a human chosen is offered the hero, which they take by coming back as the hero (any other class
//! declines it), and an offer still open after thirty seconds passes to the next choice.
use crate::battle::rules::awards::Credit;
use crate::battle::spawning::{self, TEAM_COUNT};
use crate::gen::{Attacker, Character, Unit};
mod captures;
use crate::store::{Ref, StrId};
use crate::units::f3;
use crate::world::owner::World;

/// When a team's hero unlocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HeroUnlock {
    /// The team's best human's points reach this (a team of bots: its points together).
    Points(u32),
    /// The battle has run this many seconds.
    Seconds(u32),
}

/// Who is given an unlocked hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HeroAssign {
    Best,
    Worst,
    Random,
}

/// A battle's hero settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeroSettings {
    pub unlock: HeroUnlock,
    pub assign: HeroAssign,
    /// Only a player on this team may earn or take its hero.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub humans_only: bool,
    /// Seconds before a fallen hero returns. Human-only teams also wait this long to retry
    /// an offer everyone passed on. None disables retries and automatic returns after death.
    pub respawn: Option<u32>,
}

impl Default for HeroSettings {
    /// The game's Instant Action page as it opens: by points, 10, the best player, back after 90 seconds.
    fn default() -> Self {
        Self { unlock: HeroUnlock::Points(10), assign: HeroAssign::Best, humans_only: false, respawn: Some(90) }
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
/// How soon after an offer made between lives the human's new body is a spawn already under way (asked before the
/// offer could be seen, or the server's own spawn for him) rather than an answer to it, in ticks.
const SPAWN_UNDER_WAY: u32 = TICKS_PER_SECOND;
/// The respawn wait the game sets for a soldier taken off quietly, in seconds: the spawn manager's own step
/// still runs when it ends (a human chooses again on his screen).
const RESPAWN_WAIT: f64 = 0.0001;
const TICKS_PER_SECOND: u32 = 60;

/// One team's hero as tests and tools see it: whom an offer is open to, who holds the hero, and whether he is
/// on the field.
pub(crate) type TeamSide = (Option<Ref<Character>>, Option<Ref<Character>>, bool);

#[derive(Clone, Debug, Default)]
struct Team {
    unlocked: bool,
    /// Unlocked since the last choice: a hero is chosen without waiting.
    fresh: bool,
    holder: Option<Ref<Character>>,
    /// The holder has taken the field as the hero.
    fielded: bool,
    /// When a human took the hero (the Accept key), for how long the hero waits for him.
    taken_at: Option<u32>,
    /// The spawn-protection entry of the soldier he left to take the hero: the hero's body carries it (a take
    /// is not a spawn at a post, so it never gives a new window).
    protection: Option<u32>,
    /// An open offer: to whom, since when, and the body they had then (a new body ends the offer).
    offer: Option<(Ref<Character>, u32, Option<Ref<Unit>>)>,
    declined: Vec<Ref<Character>>,
    /// Tick of the last refusal or timeout, used only while the declined list is nonempty.
    last_decline_at: u32,
    fell_at: Option<u32>,
}

impl Team {
    fn decline(&mut self, who: Ref<Character>, tick: u32) {
        self.declined.push(who);
        self.last_decline_at = tick;
        self.fresh = true;
    }

    /// The holder is gone from the team. One who had taken the field counts as fallen.
    fn lose_holder(&mut self, tick: u32) {
        self.holder = None;
        self.taken_at = None;
        if std::mem::take(&mut self.fielded) {
            self.fell_at = Some(tick);
            self.declined.clear();
        } else {
            self.fresh = true;
        }
    }
}

/// The hero award's state through a battle.
#[derive(Clone, Debug)]
pub struct HeroAward {
    settings: HeroSettings,
    /// This roster publishes native ground awards to the server's personal scoreboard.
    specialist_scores: bool,
    /// Space Assault already awards soldier kills on the mission scoreboard.
    mission_scores_kills: bool,
    tick: u32,
    draw: u32,
    teams: [Team; TEAM_COUNT],
    /// Each member's points by the game's own table, while the award runs (heroes on).
    points: Vec<(Ref<Character>, i32)>,
    posts: captures::Captures,
}

impl HeroAward {
    pub fn new(settings: HeroSettings, seed: u32) -> Self {
        Self { settings, specialist_scores: false, mission_scores_kills: false, tick: 0, draw: seed, teams: Default::default(), points: Vec::new(), posts: Default::default() }
    }

    /// Opens the team's hero to `character` now, as the award does when it chooses him.
    #[cfg(test)]
    pub(crate) fn offer_for_test(&mut self, team: usize, character: Ref<Character>) {
        self.teams[team].offer = Some((character, self.tick, None));
    }

    pub(crate) fn add_points(&mut self, character: Ref<Character>, points: i32) {
        match self.points.iter_mut().find(|(c, _)| *c == character) {
            Some((_, total)) => *total = total.saturating_add(points),
            None => self.points.push((character, points)),
        }
    }

    /// Opens an offer to `character` on team `team` (tests).
    #[cfg(test)]
    pub(crate) fn offer_to(&mut self, team: usize, character: Ref<Character>) {
        self.teams[team].unlocked = true;
        self.teams[team].offer = Some((character, self.tick, None));
    }

    /// The spawn-protection entry a hero's body carries from the soldier its holder left to take it (none: no
    /// protection).
    pub(crate) fn carried_protection(&self, character: Ref<Character>) -> Option<u32> {
        self.teams.iter().find(|t| t.holder == Some(character)).and_then(|t| t.protection)
    }

    /// A change of unit at a post replaced `character`'s soldier with `unit`: an offer open to him stays open (the
    /// new soldier is no new life, and his answer is still his own), whatever class he took.
    pub(crate) fn soldier_replaced(&mut self, character: Ref<Character>, unit: Ref<Unit>) {
        for team in &mut self.teams {
            if let Some((c, _, then)) = &mut team.offer {
                if *c == character {
                    *then = Some(unit);
                }
            }
        }
    }

    /// For each team: whom an offer is open to, who holds the hero, and whether he is on the field (tests and
    /// tools).
    pub(crate) fn sides(&self) -> [TeamSide; 3] {
        std::array::from_fn(|t| self.teams.get(t).map_or((None, None, false), |team| (team.offer.map(|(c, _, _)| c), team.holder, team.fielded)))
    }

    #[cfg(test)]
    pub(crate) fn holder_of(&self, team: usize) -> Option<Ref<Character>> {
        self.teams.get(team)?.holder
    }

    fn points(&self, character: Ref<Character>) -> i32 {
        self.points.iter().find(|(c, _)| *c == character).map_or(0, |(_, p)| *p)
    }

    /// A roster place changes hands, or its player moves to a different team.
    /// A hero on the field is lost to the team as by a death. An open offer, or a hero taken and
    /// not yet fielded, passes on at once.
    pub(crate) fn roster_changed(&mut self, who: Ref<Character>, kept_team: Option<usize>) {
        if kept_team.is_none() {
            self.points.retain(|(c, _)| *c != who);
        }
        self.posts.remove(who);
        for (i, team) in self.teams.iter_mut().enumerate() {
            if kept_team == Some(i) { continue; }
            team.declined.retain(|&c| c != who);
            if team.holder == Some(who) {
                team.lose_holder(self.tick);
            }
            if team.offer.is_some_and(|(c, _, _)| c == who) {
                team.offer = None;
                team.fresh = true;
            }
        }
    }
}

/// The ordinary awards for a soldier kill.
pub(crate) fn kill_points(himself: bool, teammate: bool, victim_human: bool) -> i32 {
    match (himself, teammate, victim_human) {
        (true, _, _) => -1,
        (false, true, _) => -2,
        (false, false, true) => 2,
        (false, false, false) => 1,
    }
}

fn post_kill(post: &crate::gen::Post, relation_to_victim: f64, scorer: i32, at: &three::Vector3) -> bool {
    if !post.active || relation_to_victim > 0. {
        return false;
    }
    let [x, y, z] = post.position;
    at.distance_to_squared(&three::Vector3::new(x, y, z)) < 20. * 20.
        || (relation_to_victim < 0. && post.team == f64::from(scorer) && crate::battle::posts::contains(post, at))
}

/// The target's position at death determines whether the kill qualifies at a post.
pub(crate) fn credited_kill(w: &mut World, credit: Credit, victim: Ref<Character>, victim_human: bool, victim_team: i32) {
    let Some(killer) = credit.character else { return };
    if w.sim.store.battle.over || w.sim.store.character.get(killer).is_none_or(|c| c.hero == Some(true)) {
        return;
    }
    let Some(award) = w.battle.hero_award.as_mut().filter(|a| !a.mission_scores_kills) else { return };
    let store = &w.sim.store;
    let relation = spawning::relation(&store.spawning, f64::from(credit.team), f64::from(victim_team));
    let mut points = kill_points(killer == victim, credit.team == victim_team || relation > 0., victim_human);
    if points == 1 && relation < 0. {
        let at = store.character.get(victim).and_then(|c| store.unit.get(c.unit?)).map(Unit::position);
        if at.is_some_and(|at| store.command_posts.posts.iter().filter_map(|&r| store.post.get(r)).any(|post| {
            let owner_relation = spawning::relation(&store.spawning, f64::from(victim_team), post.team);
            post_kill(post, owner_relation, credit.team, &at)
        })) {
            points = 2;
        }
    }
    award.add_points(killer, points);
}

/// The respawn command ends this life without attributing a weapon kill.
pub(crate) fn voluntary_respawn(w: &mut World, unit: Ref<Unit>) {
    let Some(award) = w.battle.hero_award.as_mut().filter(|award| award.specialist_scores) else { return };
    if w.sim.store.battle.over { return; }
    let Some(who) = w.sim.store.unit.get(unit).filter(|body| body.alive && !body.combat.dead).and_then(|body| body.character) else { return };
    if w.sim.store.character.get(who).is_some_and(|c| c.human && c.hero != Some(true)) {
        award.add_points(who, -1);
    }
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
        let tracks_points = w.event_rules().and_then(|rules| rules.waves.as_ref()).is_some_and(|waves| waves.tracks_match_points);
        let fielded = w.sim.store.spawning.heroes && w.sim.store.spawning.teams.iter().any(|t| t.classes.iter().any(|c| c.hero));
        let Some((settings, seed, space_awards)) = w.mission_state().map(|(rules, _)| {
            let host = rules.host();
            (host.hero_settings.unwrap_or_default(), host.config.seed, host.match_flags.space_assault_enabled)
        }) else { return };
        if !fielded && !tracks_points {
            return;
        }
        let mut award = HeroAward::new(settings, seed);
        award.specialist_scores = tracks_points;
        award.mission_scores_kills = tracks_points && space_awards;
        w.battle.hero_award = Some(award);
    }
    let Some(mut award) = w.battle.hero_award.take() else { return };
    if !w.sim.store.battle.over {
        award.tick = award.tick.saturating_add(1);
        let mut captures = std::mem::take(&mut award.posts);
        captures.update(&w.sim.store, award.tick, |who, points| award.add_points(who, points));
        award.posts = captures;
        if award.specialist_scores {
            if let Some(rules) = crate::battle::f4_tail::event_rules_mut_in(&mut w.battle) {
                for (who, delta) in award.points.drain(..) {
                    if let Some(c) = w.sim.store.character.get(who) {
                        rules.credit_match_points(who, delta, c.hero == Some(true));
                        if c.human && super::awards::medals_count(&w.sim.store) {
                            rules.credit_life_points(who, delta);
                        }
                    }
                }
            }
        }
        if w.sim.store.spawning.heroes {
            for t in 1..TEAM_COUNT {
                step_team(w, &mut award, t);
            }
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
        let team_of = c.map(|c| c.team);
        match (body, as_hero, state.fielded) {
            _ if !exists => state.lose_holder(tick),
            // A human who took the hero and has not come back as it: gone from his team (another team, or his
            // place handed to a bot when he left), or not back within the offer's time. The hero is the team's
            // again and the next choice is made at once.
            (_, _, false) if team_of != Some(t as f64) || (!human && state.taken_at.is_some()) => {
                state.holder = None;
                state.taken_at = None;
                state.fresh = true;
            }
            (false, _, false) if human && state.taken_at.is_some_and(|at|
                tick.saturating_sub(at) >= OFFER_SECONDS * TICKS_PER_SECOND) => {
                state.holder = None;
                state.taken_at = None;
                state.decline(holder, tick);
            }
            (true, true, _) => state.fielded = true,
            (true, false, false) if human => {
                // He took the field as another class: the offer was not taken.
                state.holder = None;
                state.decline(holder, tick);
            }
            (false, _, true) | (_, false, true) => {
                state.holder = None;
                state.fielded = false;
                // Keep the initial unlock spent. Only a respawn delay or an explicit
                // mission unlock can make the next offer due after a death.
                state.fell_at = Some(tick);
                state.declined.clear();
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
            // A player who picked the hero while it was offered to him goes back to his earlier ordinary pick.
            let classes = &w.sim.store.spawning.teams[t].classes;
            let earlier = w.event_rules().and_then(|rules| rules.waves.as_ref()).and_then(|waves| waves.earlier(r))
                .and_then(|class| classes.iter().position(|k| k.name == class && !k.hero));
            set_class(w, r, earlier.map_or(0.0, |i| i as f64));
        }
    }

    // Use the same pool for the points threshold and every new offer. A parked
    // human slot has no player yet. A player choosing a deployment does.
    let candidates = |w: &World, declined: &[Ref<Character>]| -> Vec<Candidate<Ref<Character>>> {
        members
            .iter()
            .zip(&points)
            .filter(|(r, _)| !declined.contains(r))
            // A member is on this team (one moved by a path that skipped the roster's own bookkeeping is not).
            .filter_map(|(&r, &points)| w.sim.store.character.get(r)
                .filter(|c| c.team == t as f64)
                .filter(|c| if settings.humans_only {
                    c.network_dormant != Some(true) && spawning::mission::player_held(c)
                } else {
                    c.human || w.battle.ai_heroes
                })
                .map(|c| Candidate { who: r, human: c.human, points }))
            .collect()
    };

    // A scripted unlock opens the ordinary offer for this team. Keep the
    // admitted hero, existing holder, and eligibility rules authoritative.
    let scripted = w.event_rules_mut().and_then(|rules| rules.mission_mut())
        .is_some_and(|rules| std::mem::take(&mut rules.host_mut().campaign.unlock_hero[t]));
    if scripted {
        state.declined.clear();
    }
    if scripted || (!state.unlocked && unlocks(settings.unlock, tick, &candidates(w, &[]))) {
        state.unlocked = true;
        state.fresh = true;
    }

    // An open offer, as the game ends it: the human coming back as the hero takes it, coming back as any
    // other class declines it, and so does its time running out.
    if let Some((human, since, then)) = state.offer {
        let c = w.sim.store.character.get(human);
        let body = c.and_then(|c| c.unit).filter(|&u| w.sim.store.unit.get(u).is_some_and(|u| u.alive && !u.combat.dead));
        let as_hero = c.is_some_and(|c| c.hero == Some(true));
        if c.is_none_or(|c| !c.human || c.team != t as f64) {
            // No longer a human of this team (gone, his place handed to a bot, or moved to another team by a path
            // that skipped the roster's own withdrawal): the offer is withdrawn, as the holder's is, not declined.
            state.offer = None;
            state.fresh = true;
        } else if body.is_some() && then.is_none() && !as_hero && tick.saturating_sub(since) < SPAWN_UNDER_WAY {
            // Offered between lives, and his spawn as he had chosen came at once: it was under way before he could
            // see the offer, so it is no answer. The offer stays open, now to that body (a teammate it would have
            // passed to is not left without it by a spawn nobody chose).
            state.offer = Some((human, since, body));
        } else if body.is_some() && body != then {
            state.offer = None;
            if as_hero {
                state.holder = Some(human);
                state.taken_at = None;
                state.fielded = true;
            } else {
                state.decline(human, tick);
            }
        } else if tick.saturating_sub(since) >= OFFER_SECONDS * TICKS_PER_SECOND {
            state.offer = None;
            state.decline(human, tick);
        }
    }

    let due = state.fresh
        || settings.respawn.is_some_and(|s| state.fell_at.is_none_or(|at| tick.saturating_sub(at) >= s.saturating_mul(TICKS_PER_SECOND)));
    if !state.unlocked || state.holder.is_some() || state.offer.is_some() || !due {
        return;
    }
    // Try newcomers first. The menu and server map Never to None. If mission preferences
    // supply Some(0), still leave a second for the old prompt to close before retrying.
    let mut pool = candidates(w, &state.declined);
    if settings.humans_only
        && pool.is_empty()
        && !state.declined.is_empty()
        && settings.respawn.is_some_and(|seconds| {
            tick.saturating_sub(state.last_decline_at) >= seconds.max(1).saturating_mul(TICKS_PER_SECOND)
        })
    {
        state.declined.clear();
        pool = candidates(w, &[]);
    }
    let Some(chosen) = choose(settings.assign, &pool, &mut |n| award_draw(&mut award.draw, n)) else { return };
    let state = &mut award.teams[t];
    state.fresh = false;
    if let Some(c) = w.sim.store.character.get(chosen).filter(|c| c.human) {
        state.offer = Some((chosen, tick, c.unit));
        return;
    }
    state.holder = Some(chosen);
    state.taken_at = None;
    state.protection = None;
    state.fielded = false;
    // A bot chosen leaves its body at once, the quiet way the game takes a soldier off for the hero, and
    // comes back as the hero.
    if let Some(r) = live_body(w, chosen) {
        leave_quietly(w, r);
    }
    set_class(w, chosen, hero as f64);
}

/// A character's living soldier: the one the character names, the one its connection holds (a network player, or
/// a 2005 Instant Action player, who plays through the mission's own connection), or the Instant Action player's
/// local body.
pub(crate) fn live_body(w: &World, character: Ref<Character>) -> Option<Ref<Unit>> {
    let living = |u: &Ref<Unit>| w.sim.store.unit.get(*u).is_some_and(|u| u.alive && !u.combat.dead);
    let named = w.sim.store.character.get(character).and_then(|c| c.unit);
    let connection = crate::battle::f4_connections::body_of(&w.battle, character);
    let local = crate::battle::f4_tail::local_body(&w.battle).and_then(|(unit, plays)| {
        let own = plays == Some(character) || w.sim.store.unit.get(unit).is_some_and(|u| u.character == Some(character));
        own.then_some(unit)
    });
    let core = crate::battle::f4_core::local_unit(&w.battle)
        .filter(|&u| w.sim.store.unit.get(u).is_some_and(|u| u.character == Some(character)));
    [named, connection, local, core].into_iter().flatten().find(living).or_else(|| {
        // A 2004 Instant Action player's soldier names him without either of those keeping it.
        w.sim.store.unit.iter().find(|(r, u)| u.character == Some(character) && living(r)).map(|(r, _)| r)
    })
}

/// The game's quiet way off the field for a soldier taken off for the hero: out of any seat, then gone at
/// once with no death, no credit, no kill line, no reinforcement and no points, and the character's
/// respawn wait is over (the game sets it to a ten-thousandth of a second), so their next life can start
/// on the next tick.
pub(crate) fn leave_quietly(w: &mut World, unit: Ref<Unit>) {
    leave_quietly_with(w, unit, None);
}

/// `leave_quietly` with the battle tail's own services when it runs inside the tail's step.
pub(crate) fn leave_quietly_with(w: &mut World, unit: Ref<Unit>, step: Option<f3::WorldServices<'_>>) {
    let Some(character) = w.sim.store.unit.get(unit).filter(|u| u.alive && !u.combat.dead).map(|u| u.character) else { return };
    let leave = |w: &mut World, mut services: f3::WorldServices<'_>| {
        crate::vehicles::module::f2::live_seats::leave_voluntary_in(w, unit, services.reborrow());
        w.battle.quiet_exit = Some(unit);
        // Ordered by the battle: it lands under spawn protection too.
        crate::combat::live::ordered_damage_in(w, unit, f64::INFINITY, Attacker::Null, services);
        w.battle.quiet_exit = None;
    };
    match step {
        Some(services) => leave(w, services),
        None => f3::with_services_in(w, |w, services| leave(w, services.expect("admitted character services"))),
    }
    if let Some(u) = w.sim.store.unit.get_mut(unit) {
        u.dead_time = v8math::max(u.dead_time, crate::units::unit::DEATH_LINGER);
        u.combat.death_time = v8math::max(u.combat.death_time, spawning::RESPAWN_DELAY);
    }
    f3::changed_in(w, unit);
    if let Some(spawn) = character.and_then(|r| w.sim.store.character.get_mut(r)).and_then(|c| c.spawn.as_mut()) {
        spawn.timer = RESPAWN_WAIT;
    }
    // A human chooses his next life on his own screen: no automatic respawn takes him back first.
    if let Some(r) = character.filter(|&r| w.sim.store.character.get(r).is_some_and(|c| c.human)) {
        if !w.battle.held_choice.contains(&r) {
            w.battle.held_choice.push(r);
        }
    }
}

/// An open offer of the hero to a human, as the HUD shows it (the game's "Play as %s?" and its countdown), or
/// one the human has taken and not yet come back as (no question; their deployment screen lists the hero).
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
    /// Taken: the hero is theirs for their next life.
    pub taken: bool,
}

impl World {
    /// Every open hero offer, and every hero taken and not yet fielded by a human, for the HUD and the
    /// deployment screen; none in a battle without heroes.
    pub fn hero_offers(&self, out: &mut Vec<HeroOfferSight>) {
        out.clear();
        let Some(award) = self.battle.hero_award.as_ref() else { return };
        let s = &self.sim.store;
        for (t, team) in award.teams.iter().enumerate() {
            let taken = team.holder.filter(|&c| !team.fielded && s.character.get(c).is_some_and(|c| c.human));
            let (character, seconds) = match (team.offer, taken) {
                (Some((character, since, _)), _) => {
                    let elapsed = f64::from(award.tick.saturating_sub(since)) / f64::from(TICKS_PER_SECOND);
                    (character, Some((f64::from(OFFER_SECONDS) - elapsed).max(0.0)))
                }
                (None, Some(character)) => (character, None),
                (None, None) => continue,
            };
            let Some(place) = s.spawning.characters.iter().position(|&r| r == character) else { continue };
            let Some(class) = s.spawning.teams.get(t).and_then(|k| k.classes.iter().find(|c| c.hero)).map(|c| c.name) else {
                continue;
            };
            let name = super::super::f4_core::mission_hero_name(&self.battle, class).unwrap_or(class);
            out.push(HeroOfferSight {
                place,
                hero: String::from_utf16_lossy(self.sim.strings.units(name)),
                class: String::from_utf16_lossy(self.sim.strings.units(class)),
                seconds: seconds.unwrap_or(0.0),
                taken: seconds.is_none(),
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
        team.decline(character, award.tick);
        true
    }

    /// The player at `place` takes the hero offered to them (the Accept key). As the game takes it, the hero
    /// is theirs at once and a soldier they have leaves the field the quiet way (no death, no kill line, no
    /// reinforcement, no points), so their deployment screen opens at once with the hero to choose; coming
    /// back as another class gives the hero up. False when no offer is open to that player.
    pub fn accept_hero_offer(&mut self, place: usize) -> bool {
        // A battle decided takes no answer.
        if self.sim.store.battle.over || self.sim.store.battle.game_over {
            return false;
        }
        let Some(&character) = self.sim.store.spawning.characters.get(place) else { return false };
        let body = live_body(self, character);
        let protection = body.and_then(|b| f3::spawn_entry_in(&self.units, b.slot));
        let Some(award) = self.battle.hero_award.as_mut() else { return false };
        let tick = award.tick;
        let Some(team) = award.teams.iter_mut().find(|t| t.offer.is_some_and(|(c, _, _)| c == character)) else {
            return false;
        };
        team.offer = None;
        team.holder = Some(character);
        team.taken_at = Some(tick);
        team.fielded = false;
        team.protection = protection;
        if let Some(body) = body {
            leave_quietly(self, body);
        }
        true
    }
}

/// The character currently holding `team`'s hero award before taking the field
/// as the hero (having accepted an offer or been assigned the hero as a bot,
/// leaving its previous body quietly without spending a reinforcement).
pub(crate) fn pending_hero_holder(
    battle: &super::super::owner::BattleOwner,
    team: usize,
) -> Option<Ref<Character>> {
    battle
        .hero_award
        .as_ref()?
        .teams
        .get(team)
        .filter(|t| !t.fielded)
        .and_then(|t| t.holder)
}

/// The class a character may take besides their team's roster: the team's hero while the award offers it to
/// them (the game lists it last on their deployment screen, and spawning as it takes the offer), and once
/// they have taken it until they come back.
pub(crate) fn offered_class(w: &World, character: Ref<Character>) -> Option<(usize, StrId)> {
    let award = w.battle.hero_award.as_ref()?;
    let t = award.teams.iter().position(|team| {
        team.offer.is_some_and(|(c, _, _)| c == character) || (team.holder == Some(character) && !team.fielded)
    })?;
    let class = w.sim.store.spawning.teams.get(t)?.classes.iter().find(|c| c.hero)?.name;
    Some((t, class))
}

fn award_draw(draw: &mut u32, below: usize) -> usize {
    *draw = draw.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    ((*draw >> 8) as usize) % below.max(1)
}

/// The award changes a character's class and never its name: the hero's name shows while a life is
/// that hero, by its class.
fn set_class(w: &mut World, character: Ref<Character>, index: f64) {
    spawning::set_class_named(&mut w.sim.store, character, index, &w.sim.strings, |_| None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_enemy_kill_checks_the_victims_distance_and_the_defended_capture_region() {
        use crate::gen::{Built, Post, RegionType};
        use three::Vector3;
        let mut post = Post {
            active: true, team: 1., position: [0.; 3],
            capture: Some(Built { r#type: RegionType::Sphere, radius: 35., ..Default::default() }),
            ..Default::default()
        };
        let edge = Vector3::new(0., 20., 0.);
        assert!(post_kill(&post, -1., 1, &edge));
        assert!(!post_kill(&post, 0., 1, &edge));
        assert!(!post_kill(&post, -1., 2, &edge));
        let inside = Vector3::new(0., 19.9, 0.);
        assert!(post_kill(&post, 0., 2, &inside));
        assert!(!post_kill(&post, 1., 2, &inside));
        post.active = false;
        assert!(!post_kill(&post, -1., 1, &inside));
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
    fn an_unused_place_loses_its_hero_claim_and_its_score() {
        let mut award = HeroAward::new(Default::default(), 1);
        let (old, other) = (Ref::new(1, 1), Ref::new(2, 1));
        award.add_points(old, 8);
        award.add_points(other, 3);
        award.teams[1] = Team { unlocked: true, holder: Some(old), ..Default::default() };
        award.teams[2].declined = vec![old, other];
        award.teams[2].fell_at = Some(90);
        award.roster_changed(old, None);
        let team = &award.teams[1];
        assert!(team.unlocked && team.fresh && !team.fielded);
        assert_eq!((team.holder, team.fell_at), (None, None));
        assert_eq!((award.points(old), award.points(other)), (0, 3));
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
        assert_eq!(HeroSettings::default(), HeroSettings { unlock: HeroUnlock::Points(10), assign: HeroAssign::Best, humans_only: false, respawn: Some(90) });
        assert!(HeroSettings::default().valid());
        assert!(!HeroSettings { respawn: Some(3601), ..Default::default() }.valid());
        assert!(!HeroSettings { unlock: HeroUnlock::Points(1001), ..Default::default() }.valid());

        let old = r#"{"unlock":{"Points":10},"assign":"Best","respawn":90}"#;
        assert_eq!(serde_json::from_str::<HeroSettings>(old).unwrap(), HeroSettings::default());
        assert_eq!(serde_json::to_string(&HeroSettings::default()).unwrap(), old);
        let on = HeroSettings { humans_only: true, ..Default::default() };
        assert_eq!(serde_json::from_value::<HeroSettings>(serde_json::to_value(on).unwrap()).unwrap(), on);
    }

    fn hero_battle(settings: HeroSettings) -> Box<World> {
        use crate::gen::SpawnClass;
        let mut w = World::new();
        w.sim.store.spawning.heroes = true;
        w.sim.store.spawning.teams = spawning::make_teams(8.);
        let soldier = w.sim.strings.intern_str("scout");
        for (team, name) in [(1, "champion"), (2, "guardian")] {
            let name = w.sim.strings.intern_str(name);
            w.sim.store.spawning.teams[team].classes = vec![
                SpawnClass { name: soldier, ..Default::default() },
                SpawnClass { name, hero: true, ..Default::default() },
            ];
        }
        w.battle.hero_award = Some(HeroAward::new(settings, 1));
        w
    }

    fn join(w: &mut World, team: usize, human: bool, points: i32) -> Ref<Character> {
        let id = w.sim.store.spawning.characters.len() as f64;
        let who = spawning::insert(&mut w.sim.store, team as f64, human, id, Default::default(), &mut w.sim.strings).unwrap();
        w.battle.hero_award.as_mut().unwrap().add_points(who, points);
        who
    }

    fn assert_team_one_waits(w: &mut World, ticks: u32) {
        for _ in 0..ticks {
            advance(w);
            assert_eq!(w.probe_hero_teams()[1], (None, None, false));
        }
    }

    #[test]
    fn a_fallen_hero_is_not_offered_again_when_return_is_never() {
        for unlock in [HeroUnlock::Points(10), HeroUnlock::Seconds(1)] {
            for humans_only in [false, true] {
                let mut w = hero_battle(HeroSettings { unlock, humans_only, respawn: None, ..Default::default() });
                let first = join(&mut w, 1, true, 10);
                let second = join(&mut w, 2, humans_only, 10);
                w.battle.hero_award.as_mut().unwrap().tick = TICKS_PER_SECOND;
                advance(&mut w);
                assert!(w.accept_hero_offer(0));
                if humans_only {
                    assert!(w.accept_hero_offer(1));
                    set_class(&mut w, second, 1.);
                }
                set_class(&mut w, first, 1.);
                for who in [first, second] {
                    let body = w.sim.store.unit.insert(Unit { alive: true, ..Default::default() });
                    w.sim.store.character.get_mut(who).unwrap().unit = Some(body);
                }
                advance(&mut w);
                assert_eq!(&w.probe_hero_teams()[1..], &[(None, Some(0), true), (None, Some(1), true)]);

                w.sim.store.character.get_mut(first).unwrap().unit = None;
                advance(&mut w);
                let mut offers = Vec::new();
                w.hero_offers(&mut offers);
                assert!(offers.is_empty(), "no new offer on the death tick for {unlock:?}");
                assert_eq!(w.probe_hero_teams()[2], (None, Some(1), true));
                w.sim.store.character.get_mut(second).unwrap().unit = None;
                advance(&mut w);
                assert_eq!(w.probe_hero_teams(), [(None, None, false); 3]);
                join(&mut w, 2, true, 20);
                w.battle.hero_award.as_mut().unwrap().tick += 3601 * TICKS_PER_SECOND;
                advance(&mut w);
                assert_eq!(w.probe_hero_teams(), [(None, None, false); 3]);
            }
        }
    }

    #[test]
    fn a_fielded_hero_who_leaves_or_changes_team_counts_as_fallen() {
        for respawn in [None, Some(90)] {
            for kept_team in [None, Some(2)] {
                let mut w = hero_battle(HeroSettings { unlock: HeroUnlock::Seconds(0), respawn, ..Default::default() });
                let first = join(&mut w, 1, true, 10);
                join(&mut w, 1, true, 5);
                advance(&mut w);
                assert!(w.accept_hero_offer(0));
                set_class(&mut w, first, 1.);
                let body = w.sim.store.unit.insert(Unit { alive: true, ..Default::default() });
                w.sim.store.character.get_mut(first).unwrap().unit = Some(body);
                advance(&mut w);
                assert_eq!(w.probe_hero_teams()[1], (None, Some(0), true));

                w.battle.hero_award.as_mut().unwrap().roster_changed(first, kept_team);
                let c = w.sim.store.character.get_mut(first).unwrap();
                c.unit = None;
                c.team = 2.;
                assert_team_one_waits(&mut w, 90 * TICKS_PER_SECOND - 1);
                advance(&mut w);
                assert_eq!(w.probe_hero_teams()[1].0, respawn.map(|_| 1));
            }
        }
    }

    #[test]
    fn a_lone_human_is_asked_again_after_the_respawn_delay_from_each_decline_or_timeout() {
        for (respawn, seconds) in [(90, 90), (1, 1), (0, 1)] {
            let mut w = hero_battle(HeroSettings { humans_only: true, respawn: Some(respawn), ..Default::default() });
            join(&mut w, 1, false, 100);
            join(&mut w, 1, true, 10);
            advance(&mut w);
            assert!(w.decline_hero_offer(1));
            assert_team_one_waits(&mut w, seconds * TICKS_PER_SECOND - 1);
            advance(&mut w);
            assert_eq!(w.probe_hero_teams()[1], (Some(1), None, false));

            // Let that offer expire. The new delay starts when it closes.
            w.battle.hero_award.as_mut().unwrap().tick += OFFER_SECONDS * TICKS_PER_SECOND - 1;
            assert_team_one_waits(&mut w, seconds * TICKS_PER_SECOND);
            advance(&mut w);
            assert_eq!(w.probe_hero_teams()[1], (Some(1), None, false));
        }
    }

    #[test]
    fn a_lone_human_respawning_as_a_soldier_gets_the_same_retry_delay() {
        let mut w = hero_battle(HeroSettings { humans_only: true, respawn: Some(1), ..Default::default() });
        let player = join(&mut w, 1, true, 10);
        let soldier = w.sim.store.unit.insert(Unit { alive: true, ..Default::default() });
        w.sim.store.character.get_mut(player).unwrap().unit = Some(soldier);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (Some(0), None, false));
        w.sim.store.unit.get_mut(soldier).unwrap().alive = false;
        let next = w.sim.store.unit.insert(Unit { alive: true, ..Default::default() });
        w.sim.store.character.get_mut(player).unwrap().unit = Some(next);
        assert_team_one_waits(&mut w, TICKS_PER_SECOND);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (Some(0), None, false));
    }

    #[test]
    fn a_new_player_can_take_the_hero_during_the_delay_and_passing_restarts_it() {
        let mut w = hero_battle(HeroSettings {
            unlock: HeroUnlock::Seconds(0), humans_only: true, respawn: Some(2), ..Default::default()
        });
        join(&mut w, 1, true, 8);
        advance(&mut w);
        assert!(w.decline_hero_offer(0));
        assert_team_one_waits(&mut w, TICKS_PER_SECOND);
        join(&mut w, 1, true, 1);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (Some(1), None, false));
        assert!(w.decline_hero_offer(1));
        assert_team_one_waits(&mut w, 2 * TICKS_PER_SECOND - 1);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (Some(0), None, false), "Best Player applies again");
    }

    #[test]
    fn retries_require_both_human_only_and_respawn_enabled() {
        for (humans_only, respawn) in [(true, None), (false, Some(1))] {
            let mut w = hero_battle(HeroSettings { humans_only, respawn, ..Default::default() });
            join(&mut w, 1, true, 10);
            advance(&mut w);
            assert!(w.decline_hero_offer(0));
            assert_team_one_waits(&mut w, 91 * TICKS_PER_SECOND);
            join(&mut w, 1, true, 0);
            advance(&mut w);
            assert_eq!(w.probe_hero_teams()[1], (Some(1), None, false));
        }
    }

    #[test]
    fn human_only_points_and_assignment_ignore_bots_even_after_decline_and_timeout() {
        for assign in [HeroAssign::Best, HeroAssign::Worst, HeroAssign::Random] {
            let mut w = hero_battle(HeroSettings { assign, humans_only: true, respawn: None, ..Default::default() });
            join(&mut w, 1, false, 100);
            join(&mut w, 2, false, 100);
            advance(&mut w);
            assert!(!w.battle.hero_award.as_ref().unwrap().teams[1].unlocked);
            join(&mut w, 1, true, 3);
            let best = join(&mut w, 1, true, 9);
            advance(&mut w);
            assert_eq!(w.probe_hero_teams(), [(None, None, false); 3]);
            w.battle.hero_award.as_mut().unwrap().add_points(best, 1);
            advance(&mut w);
            let first = w.probe_hero_teams()[1].0.unwrap();
            match assign {
                HeroAssign::Best => assert_eq!(first, 3),
                HeroAssign::Worst => assert_eq!(first, 2),
                HeroAssign::Random => {
                    assert!([2, 3].contains(&first));
                    assert_ne!(w.battle.hero_award.as_ref().unwrap().draw, 1);
                }
            }
            assert!(w.decline_hero_offer(first));
            advance(&mut w);
            let other = if first == 2 { 3 } else { 2 };
            assert_eq!(w.probe_hero_teams()[1], (Some(other), None, false));
            w.battle.hero_award.as_mut().unwrap().tick += OFFER_SECONDS * TICKS_PER_SECOND - 1;
            advance(&mut w);
            assert_eq!(w.probe_hero_teams(), [(None, None, false); 3]);
            join(&mut w, 1, true, 0);
            advance(&mut w);
            assert_eq!(w.probe_hero_teams()[1], (Some(4), None, false));
        }
    }

    #[test]
    fn human_only_timer_waits_for_a_player_on_each_team_and_releases_a_departing_holder() {
        let mut w = hero_battle(HeroSettings {
            unlock: HeroUnlock::Seconds(1), humans_only: true, respawn: None, ..Default::default()
        });
        let bot = join(&mut w, 1, false, 0);
        // The shared roster can assign its last bot the hero class at activation.
        set_class(&mut w, bot, 1.);
        let place = join(&mut w, 1, true, 0);
        w.sim.store.character.get_mut(place).unwrap().spawn.as_mut().unwrap().timer = f64::INFINITY;
        join(&mut w, 2, true, 0);
        w.battle.hero_award.as_mut().unwrap().tick = TICKS_PER_SECOND - 1;
        advance(&mut w);
        assert_eq!(w.sim.store.character.get(bot).unwrap().hero, Some(false));
        assert_eq!(w.probe_hero_teams(), [(None, None, false); 3]);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (None, None, false));
        assert_eq!(w.probe_hero_teams()[2], (Some(2), None, false));
        let player = w.sim.store.character.get_mut(place).unwrap();
        player.spawn.as_mut().unwrap().timer = 0.;
        player.network_dormant = Some(true);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (None, None, false));
        w.sim.store.character.get_mut(place).unwrap().network_dormant = Some(false);
        advance(&mut w);
        assert!(w.accept_hero_offer(1));
        assert_eq!(w.probe_hero_teams()[1], (None, Some(1), false));
        w.battle.hero_award.as_mut().unwrap().roster_changed(place, None);
        w.sim.store.character.get_mut(place).unwrap().human = false;
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (None, None, false));
        assert_eq!(w.probe_hero_teams()[2], (Some(2), None, false));
        join(&mut w, 1, true, 0);
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (Some(3), None, false));
    }

    #[test]
    fn by_default_a_bot_can_still_take_a_hero_after_the_only_player_declines() {
        let mut w = hero_battle(HeroSettings { unlock: HeroUnlock::Seconds(0), ..Default::default() });
        join(&mut w, 1, false, 100);
        join(&mut w, 1, true, 0);
        advance(&mut w);
        assert!(w.decline_hero_offer(1));
        advance(&mut w);
        assert_eq!(w.probe_hero_teams()[1], (None, Some(0), false));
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
            HeroSettings { unlock: HeroUnlock::Seconds(0), respawn: None, ..Default::default() },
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

    /// An offer made to a human between lives whose spawn, asked before he could see it, comes a tick later stays
    /// open on that body; a spawn as another class past the second it takes to see the offer still declines it.
    #[test]
    fn a_spawn_already_under_way_is_no_answer_to_an_offer() {
        use crate::gen::{SpawnClass, SpawnTeam, Unit};
        let mut w = World::new();
        let soldier = w.sim.strings.intern_str("inf_rifle");
        let champion = w.sim.strings.intern_str("inf_champion");
        let h1 = w.sim.store.character.insert(Character { index: 0., team: 1., human: true, ..Default::default() });
        let h2 = w.sim.store.character.insert(Character { index: 1., team: 1., human: true, ..Default::default() });
        w.sim.store.spawning.heroes = true;
        w.sim.store.spawning.characters = vec![h1, h2];
        w.sim.store.spawning.teams = vec![
            SpawnTeam::default(),
            SpawnTeam {
                characters: vec![h1, h2],
                classes: vec![
                    SpawnClass { name: soldier, hero: false, ..Default::default() },
                    SpawnClass { name: champion, hero: true, ..Default::default() },
                ],
                ..Default::default()
            },
        ];
        let mut award = HeroAward::new(HeroSettings { unlock: HeroUnlock::Seconds(0), respawn: None, ..Default::default() }, 1);
        award.add_points(h1, 10);
        award.add_points(h2, 5);
        w.battle.hero_award = Some(award);
        let step = |w: &mut World| {
            let mut a = w.battle.hero_award.take().unwrap();
            a.tick = a.tick.saturating_add(1);
            step_team(w, &mut a, 1);
            w.battle.hero_award = Some(a);
        };
        let offer = |w: &World| w.battle.hero_award.as_ref().unwrap().teams[1].offer;
        let spawn = |w: &mut World, who| {
            let u = w.sim.store.unit.insert(Unit { alive: true, ..Default::default() });
            w.sim.store.character.get_mut(who).unwrap().unit = Some(u);
            u
        };

        step(&mut w);
        assert_eq!(offer(&w).map(|o| (o.0, o.2)), Some((h1, None)), "offered between lives");
        // His spawn, already asked, comes on the next tick: the offer stays his, on that body.
        let u1 = spawn(&mut w, h1);
        step(&mut w);
        assert_eq!(offer(&w).map(|o| (o.0, o.2)), Some((h1, Some(u1))));
        // Back as another class later (a new body): that answers it, and it passes on.
        spawn(&mut w, h1);
        step(&mut w);
        assert_eq!(offer(&w).map(|o| (o.0, o.2)), Some((h2, None)), "a later spawn as another class still declines it");
        // Offered between lives, and back as another class only after the second: that answers it too.
        for _ in 0..SPAWN_UNDER_WAY {
            step(&mut w);
        }
        assert_eq!(offer(&w).map(|o| o.0), Some(h2));
        spawn(&mut w, h2);
        step(&mut w);
        assert_eq!(offer(&w), None);
        assert!(w.battle.hero_award.as_ref().unwrap().teams[1].declined.contains(&h2));
    }

    /// An open offer whose player is no longer a human of that team (moved by a path that skipped the roster's own
    /// withdrawal, or his place handed to a bot) is withdrawn, not declined, and goes to the team's next human.
    #[test]
    fn an_offer_to_a_player_no_longer_a_human_of_the_team_is_withdrawn_not_declined() {
        use crate::gen::{SpawnClass, SpawnTeam};
        for moved in [true, false] {
            let mut w = World::new();
            let soldier = w.sim.strings.intern_str("inf_rifle");
            let champion = w.sim.strings.intern_str("inf_champion");
            let h1 = w.sim.store.character.insert(Character { index: 0., team: 1., human: true, ..Default::default() });
            let h2 = w.sim.store.character.insert(Character { index: 1., team: 1., human: true, ..Default::default() });
            w.sim.store.spawning.heroes = true;
            w.sim.store.spawning.characters = vec![h1, h2];
            w.sim.store.spawning.teams = vec![
                SpawnTeam::default(),
                SpawnTeam {
                    characters: vec![h1, h2],
                    classes: vec![
                        SpawnClass { name: soldier, hero: false, ..Default::default() },
                        SpawnClass { name: champion, hero: true, ..Default::default() },
                    ],
                    ..Default::default()
                },
            ];
            let mut award = HeroAward::new(HeroSettings { unlock: HeroUnlock::Seconds(0), respawn: None, ..Default::default() }, 1);
            award.add_points(h1, 10);
            award.add_points(h2, 5);
            w.battle.hero_award = Some(award);
            let step = |w: &mut World| {
                let mut a = w.battle.hero_award.take().unwrap();
                a.tick = a.tick.saturating_add(1);
                step_team(w, &mut a, 1);
                w.battle.hero_award = Some(a);
            };
            step(&mut w);
            assert_eq!(w.battle.hero_award.as_ref().unwrap().teams[1].offer.map(|o| o.0), Some(h1));
            let c = w.sim.store.character.get_mut(h1).unwrap();
            if moved { c.team = 2.; } else { c.human = false; }
            step(&mut w);
            let team = &w.battle.hero_award.as_ref().unwrap().teams[1];
            assert!(!team.declined.contains(&h1), "withdrawn, not declined (moved: {moved})");
            assert_eq!(team.offer.map(|o| o.0), Some(h2), "the team's next human (moved: {moved})");
        }
    }

    #[test]
    fn soldier_replaced_keeps_an_open_offer_pointing_at_the_new_unit() {
        let c1 = Ref::new(1, 1);
        let c2 = Ref::new(2, 1);
        let old_unit = Ref::new(10, 1);
        let new_unit = Ref::new(11, 1);
        let mut award = HeroAward::new(HeroSettings::default(), 1);
        award.teams[1].unlocked = true;
        award.teams[1].offer = Some((c1, 5, Some(old_unit)));
        award.soldier_replaced(c2, new_unit);
        assert_eq!(award.teams[1].offer, Some((c1, 5, Some(old_unit))), "unrelated character leaves offer intact");
        award.soldier_replaced(c1, new_unit);
        assert_eq!(award.teams[1].offer, Some((c1, 5, Some(new_unit))), "replaced soldier keeps offer open on new body");
    }

    #[test]
    fn pending_hero_holder_reports_unfielded_holder_only() {
        let mut battle = crate::battle::owner::BattleOwner::new();
        assert_eq!(pending_hero_holder(&battle, 1), None);
        let holder = Ref::new(3, 1);
        let mut award = HeroAward::new(HeroSettings::default(), 1);
        award.teams[1].holder = Some(holder);
        award.teams[1].fielded = false;
        battle.hero_award = Some(award);
        assert_eq!(pending_hero_holder(&battle, 1), Some(holder));
        assert_eq!(pending_hero_holder(&battle, 2), None);
        assert_eq!(pending_hero_holder(&battle, TEAM_COUNT), None);
        battle.hero_award.as_mut().unwrap().teams[1].fielded = true;
        assert_eq!(pending_hero_holder(&battle, 1), None);
    }
}
