//! Team waves and personal readiness for a 2005 mission.
use super::*;

use crate::battle::rules::awards::PersonalScore;

pub(crate) fn opening_posts(s: &Store, into: &mut Scratch) {
    into.ids.clear();
    into.views.clear();
    for &r in &s.command_posts.posts {
        let post = SpawnPost::Post(r);
        into.ids.push(post);
        into.views.push(posts::standing_facts(s, post));
    }
}

/// ScriptPostLoad can give an army its first fixed spawn paths after its
/// bots have already queued at the only available posts (Hoth's AT-ATs).
/// Let those bots choose from the completed list when their wave deploys.
pub(crate) fn opening_handover(s: &mut Store, before: &Scratch) {
    let mut gained = [false; TEAM_COUNT];
    for (&post, old) in before.ids.iter().zip(&before.views) {
        let now = posts::standing_facts(s, post);
        for (t, gained) in gained.iter_mut().enumerate().skip(1) {
            *gained |= friendly_spawn(&s.spawning, &now, t as f64) && !friendly_spawn(&s.spawning, old, t as f64);
        }
        // Restoring a disabled post or adding a path can open a new spawn
        // without changing which reservations are friendly.
        if old.owner == now.owner { continue; }
        // A later release consults the new owner. Recount any reservations
        // still held after scripted deployments, preserving player ordinals.
        let Some(queue) = s.spawning.queues.get_mut(&post) else { continue };
        *queue = [0.; 4];
        for i in 0..s.spawning.characters.len() {
            let c = s.character.get(s.spawning.characters[i]).unwrap();
            if c.spawn.as_ref().is_some_and(|q| num(q.ordinal) >= 0. && spawn_post(q.post) == Some(post)) {
                reserve(&mut s.spawning, post, c.human, c.team == now.owner);
            }
        }
    }
    for (t, gained) in gained.into_iter().enumerate() {
        if !gained { continue; }
        for i in 0..s.spawning.teams[t].characters.len() {
            let r = s.spawning.teams[t].characters[i];
            let c = ch(s, r);
            if !c.human && c.unit.is_none()
                && c.spawn.as_ref().is_some_and(|q| q.ready && q.timer == 0. && q.wave == Some(1.) && num(q.ordinal) >= 0.)
            {
                change_post(s, r, None);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ClassLimit {
    minimum: usize,
    maximum: usize,
    points: i32,
}

/// The AI setting and the player's battle-size multiplier.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BotLimit {
    pub(crate) per_team: u32,
    pub(crate) unit_scale: f64,
}

impl BotLimit {
    fn fielded(self) -> usize {
        if self.per_team == 0 || self.unit_scale == 0.0 { return 0 }
        (jsrt::js_round(f64::from(self.per_team) * self.unit_scale) as usize).max(1)
    }
}

#[derive(Clone, Copy, Debug)]
struct TeamWave {
    number: f64,
    next: u32,
    period: u32,
    stagger: u32,
}

#[derive(Debug)]
pub(crate) struct Waves {
    tick: u32,
    next_wave: u32,
    period: u32,
    stagger: u32,
    next_slot: [u32; TEAM_COUNT],
    team_waves: [Option<TeamWave>; TEAM_COUNT],
    ai_spawn_disabled: [bool; TEAM_COUNT],
    network: bool,
    player_waves: bool,
    /// Conquest's limit on living AI in each primary army.
    pub(crate) live_bot_limit: Option<BotLimit>,
    class_limits: [Vec<ClassLimit>; TEAM_COUNT],
    pub(crate) tracks_match_points: bool,
    /// Each player's earlier ordinary pick, kept when he picks another class: what he deploys as when his
    /// last pick can no longer deploy at his wave, or when a hero he picked is no longer offered to him.
    earlier: Vec<(Ref<Character>, StrId)>,
}

/// Players whose earlier pick is kept before the list must grow.
const EARLIER_ROOM: usize = 64;

impl Waves {
    /// Keeps `class` as the player's earlier pick (one row a player).
    pub(crate) fn remember(&mut self, who: Ref<Character>, class: StrId) {
        match self.earlier.iter_mut().find(|(r, _)| *r == who) {
            Some(row) => row.1 = class,
            None => self.earlier.push((who, class)),
        }
    }

    /// The player's earlier ordinary pick, if one is kept.
    pub(crate) fn earlier(&self, who: Ref<Character>) -> Option<StrId> {
        self.earlier.iter().find(|(r, _)| *r == who).map(|(_, class)| *class)
    }

    pub(crate) fn forget(&mut self, who: Ref<Character>) {
        if let Some(i) = self.earlier.iter().position(|(r, _)| *r == who) {
            self.earlier.swap_remove(i);
        }
    }

    /// The game's own rule with nothing set by a host (tests build waves this way).
    #[cfg(test)]
    pub(crate) fn new(
        period: f64,
        stagger: f64,
        network: bool,
        teams: &std::collections::BTreeMap<i32, crate::battle::script::TeamSetup>,
    ) -> Self {
        Self::hosted(period, stagger, network, None, teams)
    }

    /// Waves with the host's spawn wave seconds (`None`: the game's own rule), see [`wave_rule`].
    pub(crate) fn hosted(
        period: f64,
        stagger: f64,
        network: bool,
        host: Option<u32>,
        teams: &std::collections::BTreeMap<i32, crate::battle::script::TeamSetup>,
    ) -> Self {
        let (period, player_waves) = wave_rule(period, network, host);
        let class_limits: [Vec<ClassLimit>; TEAM_COUNT] = std::array::from_fn(|i| {
            teams
                .get(&(i as i32))
                .map(|t| {
                    t.classes
                        .iter()
                        .map(|c| ClassLimit {
                            minimum: c.min_units.max(0) as usize,
                            maximum: c.max_units.map_or(usize::MAX, |n| n.max(0) as usize),
                            points: c.points_to_unlock,
                        })
                        .collect()
                })
                .unwrap_or_default()
        });
        Self {
            tick: 0,
            next_wave: 6,
            period: ticks(period),
            stagger: ticks(stagger),
            next_slot: [0; TEAM_COUNT],
            team_waves: [None; TEAM_COUNT],
            ai_spawn_disabled: [false; TEAM_COUNT],
            network,
            player_waves,
            live_bot_limit: None,
            tracks_match_points: class_limits.iter().flatten().any(|c| c.points > 0),
            class_limits,
            earlier: Vec::with_capacity(EARLIER_ROOM),
        }
    }

    /// Change the default clock on a stage transition. Keep the initial
    /// deployment, host-owned wave period and explicit team clocks intact.
    pub(crate) fn retime(&mut self, global_wave: f64, period: f64, stagger: f64) {
        let period = if self.player_waves { self.period } else { ticks(period) };
        if period != self.period {
            self.period = period;
            if global_wave > 0.0 {
                self.next_wave = self.tick.saturating_add(period);
            }
        }
        self.stagger = jsrt::js_round(stagger * 60.0) as u32;
        for (t, slot) in self.next_slot.iter_mut().enumerate() {
            if self.team_waves[t].is_none() {
                *slot = (*slot).min(self.tick.saturating_add(self.stagger));
            }
        }
    }

    pub(crate) fn configure_teams(
        &mut self, global_wave: f64, delays: &[Option<(f64, f64)>; TEAM_COUNT], disabled: [bool; TEAM_COUNT],
    ) {
        self.ai_spawn_disabled = disabled;
        for (t, &delay) in delays.iter().enumerate() {
            let Some((wave, slot)) = delay else { continue };
            // A network host that groups players in waves owns the period.
            let period = if self.player_waves { self.period } else { ticks(wave) };
            let stagger = jsrt::js_round(slot * 60.0) as u32;
            let previous = self.team_waves[t];
            if previous.is_some_and(|v| (v.period, v.stagger) == (period, stagger)) { continue; }
            let number = previous.map_or(global_wave, |v| v.number);
            let next = if number == 0.0 || self.player_waves { self.next_wave } else { self.tick.saturating_add(period) };
            self.team_waves[t] = Some(TeamWave { number, next, period, stagger });
            self.next_slot[t] = self.next_slot[t].min(self.tick.saturating_add(stagger));
        }
    }

    fn team_clock(&self, t: usize, global: f64) -> TeamWave {
        self.team_waves.get(t).copied().flatten().unwrap_or(TeamWave {
            number: global, next: self.next_wave, period: self.period, stagger: self.stagger,
        })
    }

    pub(crate) fn advance(&mut self, s: &mut Store) {
        // The clock stops at its bound (2.2 years of play): a tick that did not happen brings no wave.
        let before = self.tick;
        self.tick = self.tick.saturating_add(1);
        if self.tick == before {
            return;
        }
        let global_due = self.tick >= self.next_wave;
        if global_due {
            s.spawning.wave += 1.0;
            self.next_wave = self.tick.saturating_add(self.period);
        }
        for (t, team) in self.team_waves.iter_mut().enumerate() {
            if let Some(wave) = team {
                if self.tick >= wave.next {
                    wave.number += 1.0;
                    wave.next = self.tick.saturating_add(wave.period);
                    // Equal wave and slot delays must still admit a body on
                    // the boundary. A zero slot delay admits the whole wave.
                    if wave.number == 1.0 || wave.stagger < wave.period {
                        self.next_slot[t] = self.tick.saturating_add(wave.stagger);
                    }
                }
            } else if global_due {
                self.next_slot[t] = self.tick.saturating_add(self.stagger);
            }
        }
        s.spawning.wave_countdown = self.next_wave.saturating_sub(self.tick) as f64 / 60.0;
    }

    /// The ticks from now until a Character without a body may have one, if he
    /// is ready by then: his own wait after a death and, in a network battle,
    /// the spawn wave after it and his team's next slot in it. Zero once he
    /// may; none for a place that waits for nobody.
    pub(crate) fn opens_in(&self, s: &Store, c: &Character) -> Option<u32> {
        let spawn = c.spawn.as_ref().filter(|spawn| c.unit.is_none() && spawn.timer.is_finite())?;
        let own = jsrt::js_round(spawn.timer.max(0.0) * 60.0) as u32;
        if c.human && !self.player_waves {
            return Some(own);
        }
        let clock = self.team_clock(c.team as usize, s.spawning.wave);
        let next = clock.next.saturating_sub(self.tick);
        if !c.human && self.live_bot_limit.is_some() && matches!(c.team as usize, 1 | 2) && spawn.ready && own > 0 {
            // A reserve has already made its wave. If a new wave intervenes,
            // its opening stagger still applies when the reserve tries again.
            let slot = self.next_slot[c.team as usize].saturating_sub(self.tick);
            let opens = if own < next { slot } else { (own - (own - next) % clock.period).saturating_add(clock.stagger) };
            return Some(own.max(opens));
        }
        // The wait that ends on the tick of a wave has missed that wave.
        let waves = if own > 0 {
            if own < next { 0 } else { (own - next) / clock.period + 1 }
        } else if self.missed(s, c) {
            0
        } else {
            let ahead = num(spawn.wave) - clock.number;
            if ahead <= 0.0 {
                let slot = self.next_slot.get(c.team as usize).copied().unwrap_or(0);
                return Some(slot.saturating_sub(self.tick));
            }
            (ahead as u32).saturating_sub(1)
        };
        Some(next.saturating_add(waves.saturating_mul(clock.period)).saturating_add(clock.stagger))
    }

    /// Whether a player of a network battle was not ready when the wave he
    /// was prepared for came: as in the 2005 game, he comes with the next wave
    /// on his team's clock once he chooses, never between waves. A player who
    /// has not yet had a wave of his own (one who joins) is not held.
    pub(crate) fn missed(&self, s: &Store, c: &Character) -> bool {
        let wave = c.spawn.as_ref().filter(|spawn| !spawn.ready && spawn.timer <= 0.0).map(|spawn| num(spawn.wave));
        self.player_waves && c.human && c.unit.is_none() && wave.is_some_and(|wave| wave > 0.0 && wave <= s.spawning.wave)
    }

    pub(crate) fn update<W: SpawningWorld + ?Sized>(
        &mut self,
        s: &mut Store,
        strings: &dyn ContextText<W>,
        world: &mut W,
        random: &mut dyn ContextDraws<W>,
        scratch: &mut Scratch,
        scores: &[PersonalScore],
    ) {
        if s.battle.over {
            return;
        }
        // This pass can add bodies, but none leave it. Several network reserves
        // can try on the same tick after the team has reached its allowance.
        let mut full = [false; TEAM_COUNT];
        let mut living = [None; TEAM_COUNT];
        let army_limit = self.live_bot_limit.map(BotLimit::fielded);
        for i in 0..s.spawning.characters.len() {
            let r = s.spawning.characters[i];
            let c = ch(s, r);
            if c.unit.is_some() {
                continue;
            }
            let t = c.team as usize;
            let human = c.human;
            if t >= TEAM_COUNT { continue; }
            let clock = self.team_clock(t, s.spawning.wave);
            let limit = army_limit.filter(|_| matches!(t, 1 | 2));
            let time = sp(c).timer;
            // A parked place never counts down: it waits for a player to take it.
            if !time.is_finite() {
                continue;
            }
            if time > 0.0 {
                let remaining = jsrt::js_round(time * 60.0) as u32;
                let remaining = remaining.saturating_sub(1);
                sp_mut(ch_mut(s, r)).timer = remaining as f64 / 60.0;
                if remaining != 0 {
                    continue;
                }
                // A capacity retry keeps the class, post and wave it prepared for.
                // A new life prepares after its personal death wait.
                if human || limit.is_none() || !sp(ch(s, r)).ready {
                    prepare_with_scratch(s, r, strings, world, random, scratch);
                    if self.team_waves[t].is_some() {
                        sp_mut(ch_mut(s, r)).wave = Some(clock.number + 1.0);
                    }
                }
            }
            let c = ch(s, r);
            if !sp(c).ready || (!human && self.ai_spawn_disabled[t]) {
                continue;
            }
            if (!human || self.player_waves)
                && (num(sp(c).wave) > clock.number || self.next_slot[t] > self.tick)
            {
                continue;
            }
            let tickets = spawn_tickets(s, t as f64, world);
            if tickets <= 0.0 {
                continue;
            }
            // Only bots wait at the living count. A death uses one ticket and
            // one body, so a player held here could never rejoin the battle.
            // Count the roster once per team, including heroes, and keep a place
            // for the soldier changing into a hero between waves.
            if !human && tickets.is_finite() {
                let count = *living[t].get_or_insert_with(|| living_members(s, t));
                let reserved = hero_reservation(s, t, world.pending_hero_holder(t)).is_some_and(|holder| holder != r);
                if tickets <= (count + usize::from(reserved)) as f64 {
                    continue;
                }
            }
            let post = choose_post_with_scratch(s, r, world, random, scratch).or_else(|| {
                // The human picker ranks spawns by distance to an enemy post.
                // Some missions open with only friendly and neutral posts until
                // the player enters a region. Use the first eligible spawn then.
                if !human { return None; }
                scratch.views.iter().position(|view| friendly_spawn(&s.spawning, view, t as f64))
                    .map(|i| scratch.ids[i])
            });
            change_post(s, r, post);
            if post.is_none() {
                continue;
            }
            // A human keeps the class chosen on the spawn screen. A bot takes the
            // class the 2005 game's picker gives it, or waits when none has room.
            let chosen = ch(s, r)
                .class_name
                .and_then(|n| s.spawning.teams[t].classes.iter().position(|c| c.name == n));
            if human {
                if chosen.is_none_or(|i| i >= CLASS_CAPACITY || !self.can_deploy(s, t, i, r, scores)) {
                    // His pick lost its place before the wave: his earlier ordinary pick, if it may deploy now.
                    let earlier = self.earlier(r).and_then(|class| Self::class_index(s, t, class))
                        .filter(|&i| !s.spawning.teams[t].classes[i].hero && self.can_deploy(s, t, i, r, scores));
                    let Some(i) = earlier else {
                        sp_mut(ch_mut(s, r)).ready = false;
                        continue;
                    };
                    set_class(s, r, i as f64, strings, world);
                }
            } else if chosen.is_none_or(|i| !(s.spawning.teams[t].classes[i].hero && ch(s, r).hero == Some(true))) {
                // A bot the hero award chose keeps the hero's class (rules::hero_award); others take the
                // picker's.
                let population = (!full[t]).then(|| population(s, t));
                let Some(alive) = population.filter(|p| limit.is_none_or(|n| p.bots < n)) else {
                    full[t] = true;
                    sp_mut(ch_mut(s, r)).timer = 5.0;
                    if !self.network {
                        self.next_slot[t] = self.tick.saturating_add(clock.stagger);
                    }
                    continue;
                };
                let duty = world.ship_duty(r).and_then(|duty| self.duty_class(s, t, duty, &alive, random, world));
                let Some(i) = duty.or_else(|| self.bot_class(s, t, &alive, limit.is_some(), random, world)) else {
                    continue;
                };
                if chosen != Some(i) {
                    set_class(s, r, i as f64, strings, world);
                }
            }
            let mut post = post.unwrap();
            if !human {
                if let Some(home) = home_post(s, r, post, world, random, scratch) {
                    change_post(s, r, Some(home));
                    post = home;
                }
            }
            let team = t as f64;
            let allied = team != owner_of(posts::team_of(s, post).0);
            let class = ch(s, r).class_name;
            let point = spawn_point(s, post, allied, class, world, random, scratch);
            let unit = world.spawn_unit(
                s,
                r,
                class,
                post,
                [point[0], point[1], point[2]],
                Some(point[3]),
            );
            if unit.is_none() {
                continue;
            }
            finish_spawn(s, r, team, post, unit, world);
            if let Some(count) = &mut living[t] {
                *count += 1;
            }
            if human {
                self.forget(r);
            } else if limit.is_some() {
                sp_mut(ch_mut(s, r)).ready = false;
            }
            if !human || self.player_waves {
                self.next_slot[t] = self.tick.saturating_add(clock.stagger);
            }
        }
    }
}
#[derive(Default)]
struct Population {
    by_class: [usize; CLASS_CAPACITY],
    bots: usize,
    has_player: bool,
}

fn has_living_body(s: &Store, c: &Character) -> bool {
    c.unit.and_then(|u| s.unit.get(u)).is_some_and(|u| u.alive && !u.combat.dead)
}

/// A soldier taken off the field quietly keeps one place until the hero
/// deploys or the claim lapses. A living holder is already in the roster count.
pub(crate) fn hero_reservation(s: &Store, team: usize, holder: Option<Ref<Character>>) -> Option<Ref<Character>> {
    holder.filter(|&r| s.character.get(r).is_some_and(|c| c.team == team as f64 && !has_living_body(s, c)))
}

/// Both the wave and the mission's `GetNumTeamMembersAlive` count the
/// battle roster, including heroes and characters outside the spawn queues.
pub(crate) fn living_members(s: &Store, t: usize) -> usize {
    s.battle.characters.iter().filter_map(|&r| s.character.get(r))
        .filter(|c| c.team == t as f64 && has_living_body(s, c)).count()
}

/// Count class occupancy and AI bodies in the same visit, including seated soldiers.
fn population(s: &Store, t: usize) -> Population {
    let roster = &s.spawning.teams[t];
    let mut alive = Population::default();
    for other in &roster.characters {
        let member = ch(s, *other);
        alive.has_player |= player_held(member);
        if let Some(body) = member.unit.and_then(|r| s.unit.get(r)).filter(|u| u.alive) {
            alive.bots += usize::from(!member.human && !body.combat.dead);
            if let Some(index) = roster.classes.iter().position(|k| k.name == body.class_name).filter(|&i| i < CLASS_CAPACITY) {
                alive.by_class[index] += 1;
            }
        }
    }
    alive
}

/// A character a player holds: human, with a body or a running clock (a
/// parked place waits for a player and holds none).
pub(crate) fn player_held(c: &crate::gen::Character) -> bool {
    c.human && (c.unit.is_some() || c.spawn.as_ref().is_some_and(|s| s.timer.is_finite()))
}

impl Waves {
    pub(crate) fn can_spawn_scripted(
        &self, s: &Store, team: usize, pick: Option<crate::battle::rules::events::ScriptClass>,
    ) -> bool {
        use crate::battle::rules::events::ScriptClass;
        let roster = &s.spawning.teams[team];
        let alive = population(s, team);
        if matches!(team, 1 | 2) && self.live_bot_limit.is_some_and(|limit| alive.bots >= limit.fielded()) {
            return false;
        }
        match pick {
            // The existing campaign ambush uses its own AI spawn timing.
            None => true,
            Some(ScriptClass::Ordinary(i)) => {
                let Some(class) = roster.classes.get(i).filter(|_| i < CLASS_CAPACITY) else { return false };
                let max = self.class_limits[team].get(i).map_or(usize::MAX, |limit| limit.maximum);
                alive.by_class[i] < max && bot_may_take(class.hero, holds_places(self.tick, alive.has_player), alive.by_class[i], max)
            }
            // Never preempt a native hero award or duplicate a living scripted hero.
            Some(ScriptClass::Hero(_)) => matches!(team, 1 | 2) && roster.hero_class.is_none()
                && !roster.classes.iter().any(|k| k.hero)
                && !roster.characters.iter().any(|&r| ch(s, r).unit.and_then(|u| s.unit.get(u))
                    .is_some_and(|u| u.hero && u.alive && !u.combat.dead)),
        }
    }

    fn class_index(s: &Store, team: usize, class: StrId) -> Option<usize> {
        s.spawning.teams.get(team)?.classes.iter().take(CLASS_CAPACITY).position(|c| c.name == class)
    }

    pub(crate) fn can_choose(&self, s: &Store, team: usize, class: StrId, who: Ref<Character>, scores: &[PersonalScore]) -> bool {
        Self::class_index(s, team, class).is_some_and(|i| self.can_deploy(s, team, i, who, scores))
    }

    /// The stock human picker applies the mission maximum only to point-locked units.
    pub(crate) fn has_room(&self, s: &Store, team: usize, class: StrId) -> bool {
        Self::class_index(s, team, class).is_some_and(|i| self.room_at(s, team, i))
    }

    fn room_at(&self, s: &Store, team: usize, i: usize) -> bool {
        self.class_limits.get(team).and_then(|rows| rows.get(i)).is_none_or(|limit|
            limit.points == 0 || limit.maximum == usize::MAX || population(s, team).by_class[i] < limit.maximum)
    }

    pub(crate) fn can_deploy(&self, s: &Store, team: usize, i: usize, who: Ref<Character>, scores: &[PersonalScore]) -> bool {
        let cost = self.class_limits.get(team).and_then(|rows| rows.get(i)).map_or(0, |limit| limit.points);
        cost == 0 || (scores.iter().find(|row| row.character == who).map_or(0, |row| row.points) >= cost && self.room_at(s, team, i))
    }

    pub(crate) fn specialists(&self, s: &Store, team: usize) -> Specialists {
        let mut result = [None; CLASS_CAPACITY];
        let Some(limits) = self.class_limits.get(team).filter(|rows| rows.iter().any(|c| c.points > 0)) else {
            return result;
        };
        let counts = population(s, team).by_class;
        for (i, limit) in limits.iter().take(CLASS_CAPACITY).enumerate().filter(|(_, c)| c.points > 0) {
            result[i] = Some(Specialist {
                points: limit.points,
                alive: counts[i] as u32,
                maximum: if limit.maximum == usize::MAX { None } else { Some(limit.maximum as u32) },
            });
        }
        result
    }

    /// The class of an Enhanced Space Assault's bot: one of the pilots' for a flyer, else one of the marines',
    /// with room for him as in [`Self::bot_class`]. None when none has; the picker's then.
    fn duty_class<W: SpawningWorld + ?Sized>(
        &self, s: &Store, t: usize, duty: crate::ai::goals::ShipDuty, population: &Population, random: &mut dyn ContextDraws<W>, world: &mut W,
    ) -> Option<usize> {
        let flies = duty == crate::ai::goals::ShipDuty::Fly;
        let holds = holds_places(self.tick, population.has_player);
        let (mut fits, mut n) = ([0; CLASS_CAPACITY], 0);
        for (i, class) in s.spawning.teams[t].classes.iter().take(CLASS_CAPACITY).enumerate() {
            let max = self.class_limits[t].get(i).map_or(usize::MAX, |limit| limit.maximum);
            if population.by_class[i] < max && bot_may_take(class.hero, holds, population.by_class[i], max) && world.pilot_class(class.name) == flies {
                (fits[n], n) = (i, n + 1);
            }
        }
        if n == 0 { return None; }
        let pick = random.int_in(world, 0.0, n as f64 - 1.0) as usize;
        Some(fits[pick.min(n - 1)])
    }

    /// The class a bot of team `t` takes, as the 2005 game picks one: going
    /// through the team's classes in a shuffled order, one under its minimum,
    /// else one under its maximum, among the classes [`bot_may_take`] allows.
    /// None when no class has room.
    fn bot_class<W: ?Sized>(
        &self,
        s: &Store,
        t: usize,
        population: &Population,
        army: bool,
        random: &mut dyn ContextDraws<W>,
        world: &mut W,
    ) -> Option<usize> {
        let roster = &s.spawning.teams[t];
        let n = roster.classes.len().min(CLASS_CAPACITY);
        if n == 0 {
            return None;
        }
        let holds = holds_places(self.tick, population.has_player);
        let alive = &population.by_class;
        let mut order = [0usize; CLASS_CAPACITY];
        for (i, slot) in order.iter_mut().enumerate().take(n) {
            *slot = i;
        }
        for k in (1..n).rev() {
            let j = random.int_in(world, 0.0, k as f64) as usize;
            order.swap(k, j.min(k));
        }
        let max = |i: usize| self.class_limits[t].get(i).map_or(usize::MAX, |limit| limit.maximum);
        // Reserves have character places but do not raise the fielded class minimums.
        let minimum = |i: usize| if army {
            self.class_limits[t].get(i).map_or(0.0, |limit| limit.minimum as f64)
        } else { roster.classes[i].target };
        let open = |i: usize| bot_may_take(roster.classes[i].hero, holds, alive[i], max(i));
        let order = &order[..n];
        order
            .iter()
            .copied()
            .find(|&i| open(i) && (alive[i] as f64) < minimum(i))
            .or_else(|| order.iter().copied().find(|&i| open(i) && alive[i] < max(i)))
    }
}

/// How long from the battle's start every team's bots leave places free: the
/// 2005 game's picker holds them while its battle clock reads under a minute.
const OPENING_SECONDS: f64 = 60.0;

/// Whether a team's bots leave one place in each class for a player: on every
/// team through the battle's first minute (the mission's own tick, which
/// starts with the battle and stands still while the game is paused), and for
/// as long as a player is on the team.
fn holds_places(tick: u32, player_on_team: bool) -> bool {
    player_on_team || tick < ticks(OPENING_SECONDS)
}

/// Whether a bot may take a class before its minimum and maximum are counted:
/// never a hero class (left to the hero award), and one short of the class's
/// maximum while the team holds places.
fn bot_may_take(hero: bool, holds: bool, alive: usize, max: usize) -> bool {
    !hero && (!holds || alive < max.saturating_sub(1))
}

/// The 2005 game's network spawn wave: in a network battle every team spawns in waves 15 s apart
/// whatever the mission sets, players too. A host may set its own seconds (1 to 30). The host's 0
/// means no wave for players: they spawn once ready, as offline, while bots keep the mission's own
/// wave. Returns the period and whether players wait for it.
pub(crate) fn wave_rule(mission: f64, network: bool, host: Option<u32>) -> (f64, bool) {
    match (network, host) {
        (false, _) | (true, Some(0)) => (mission, false),
        (true, Some(seconds)) => (f64::from(seconds.min(30)), true),
        (true, None) => (15.0, true),
    }
}

fn ticks(seconds: f64) -> u32 {
    (jsrt::js_round(seconds * 60.0) as u32).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waves(tick: u32, next_wave: u32) -> Waves {
        let mut waves = Waves::new(20.0, 2.0, false, &std::collections::BTreeMap::new());
        waves.tick = tick;
        waves.next_wave = next_wave;
        waves
    }

    #[test]
    fn a_player_on_the_team_keeps_a_place_in_each_class() {
        assert!(holds_places(90_000, true));
        assert!(!holds_places(90_000, false));
        assert!(bot_may_take(false, false, 4, 5), "without a held place a bot fills to the maximum");
        assert!(!bot_may_take(false, true, 4, 5), "a held place stops a bot one short of the maximum");
        assert!(bot_may_take(false, true, 3, 5));
        assert!(!bot_may_take(false, true, 0, 1), "a class of one is the player's while places are held");
        assert!(!bot_may_take(true, false, 0, 9), "a hero class is left to the award");
    }

    #[test]
    fn every_team_keeps_a_place_in_each_class_through_the_first_minute() {
        let minute = ticks(60.0);
        assert!(holds_places(0, false), "a team without a player holds places when the battle starts");
        assert!(holds_places(minute - 1, false), "and on the last tick of that minute");
        assert!(!holds_places(minute, false), "and no longer once a minute has gone");
        assert!(holds_places(minute, true), "a player on the team keeps holding them");
        assert!(!bot_may_take(false, holds_places(minute / 2, false), 1, 2), "a class of two takes one bot in that minute");
        assert!(bot_may_take(false, holds_places(minute, false), 1, 2), "and its second after it");
    }

    #[test]
    fn changing_the_mission_delay_preserves_host_and_team_clocks() {
        let mut s = Store::default();
        let mut local = waves(0, 6);
        local.retime(0., 8., 0.2);
        let mut delays = [None; TEAM_COUNT];
        delays[1] = Some((2., 0.25));
        local.configure_teams(0., &delays, [false; TEAM_COUNT]);
        for _ in 0..10 { local.advance(&mut s); }
        assert_eq!((s.spawning.wave, local.next_wave), (1., 486));
        local.retime(s.spawning.wave, 3., 0.);
        assert_eq!((local.next_wave, local.stagger, local.next_slot[2]), (190, 0, 10));
        assert_eq!((local.team_clock(1, s.spawning.wave).next, local.next_slot[1]), (126, 21));
        local.advance(&mut s);
        local.retime(s.spawning.wave, 3., 0.);
        assert_eq!(local.next_wave, 190);
        let mut online = Waves::hosted(20., 2., true, Some(10), &Default::default());
        online.retime(0., 4., 0.5);
        assert_eq!((online.period, online.next_wave, online.stagger), (600, 6, 30));
    }

    #[test]
    fn team_delays_keep_independent_wave_numbers_and_respect_hosted_periods() {
        let mut delays = [None; TEAM_COUNT];
        delays[1] = Some((2.0, 0.25));
        delays[2] = Some((1.0, 0.0));
        let mut s = Store::default();
        let mut local = waves(0, 6);
        for _ in 0..66 {
            local.configure_teams(s.spawning.wave, &delays, [false; TEAM_COUNT]);
            local.advance(&mut s);
        }
        let first = local.team_clock(1, s.spawning.wave);
        let second = local.team_clock(2, s.spawning.wave);
        assert_eq!((first.number, first.next, local.next_slot[1]), (1., 126, 21));
        assert_eq!((second.number, second.next, local.next_slot[2]), (2., 126, 66));
        assert_eq!(local.team_clock(3, s.spawning.wave).next, 1206);
        let mut hosted = Waves::hosted(20., 2., true, Some(10), &Default::default());
        hosted.configure_teams(0., &delays, [false; TEAM_COUNT]);
        assert_eq!(hosted.team_clock(1, 0.).period, 600);
        assert_eq!(hosted.team_clock(2, 0.).period, 600);
    }

    #[test]
    fn a_wave_comes_every_period_below_the_bound() {
        let mut s = Store::default();
        let mut waves = waves(0, 6);
        let period = waves.period;
        for _ in 0..6 {
            waves.advance(&mut s);
        }
        assert_eq!(s.spawning.wave, 1.0);
        assert_eq!(waves.next_wave, 6 + period);
        assert_eq!(s.spawning.wave_countdown, f64::from(period) / 60.0);
    }

    #[test]
    fn the_wave_clock_saturates_and_stops_at_the_bound() {
        let mut s = Store::default();
        let mut waves = waves(u32::MAX - 3, u32::MAX - 1);
        for _ in 0..4 {
            waves.advance(&mut s);
        }
        assert_eq!(waves.tick, u32::MAX);
        assert!(waves.next_wave >= waves.tick - 1, "the next wave is not left behind by a wrapped sum");
        let at_bound = s.spawning.wave;
        assert!((1.0..=2.0).contains(&at_bound), "the waves due before the bound came once each");
        for _ in 0..1000 {
            waves.advance(&mut s);
        }
        assert_eq!(s.spawning.wave, at_bound, "a stopped clock brings no more waves");
        assert!(s.spawning.wave_countdown.is_finite() && s.spawning.wave_countdown >= 0.0);
    }

    use crate::battle::script::{state::UnitClassSetup, TeamSetup};
    use crate::store::Strings;

    fn waiting(s: &mut Store, timer: f64, wave: f64) -> Ref<Character> {
        s.character.insert(Character { team: 1.0, human: true, spawn: Some(Spawn { timer, wave: Some(wave), ..Default::default() }), ..Default::default() })
    }

    // The tick a waiting player is told stays the same until it comes: the
    // opening slot of the wave that follows his own wait.
    #[test]
    fn a_wait_ends_with_the_first_slot_of_the_wave_after_it() {
        for fell in [7u32, 400, 665, 666, 667, 906, 1100] {
            let (mut s, mut waves) = (Store::default(), Waves::new(10.0, 0.5, true, &Default::default()));
            while waves.tick < fell { waves.advance(&mut s); }
            let player = waiting(&mut s, 4.0, 0.0);
            let wave = (0..).map(|k| 6 + 900 * k).find(|wave| *wave > fell + 240).unwrap();
            let due = |waves: &Waves, s: &Store| waves.opens_in(s, ch(s, player)).map(|ticks| waves.tick + ticks);
            for left in (0..240).rev() {
                assert_eq!(due(&waves, &s), Some(wave + 30), "fell at {fell}, at {}", waves.tick);
                waves.advance(&mut s);
                sp_mut(ch_mut(&mut s, player)).timer = f64::from(left) / 60.0;
            }
            // His wait over, he is prepared for the next wave, whenever it comes, and chooses.
            let next = s.spawning.wave + 1.0;
            sp_mut(ch_mut(&mut s, player)).wave = Some(next);
            sp_mut(ch_mut(&mut s, player)).ready = true;
            // A teammate prepared for the same wave who has not chosen.
            let late = waiting(&mut s, 0.0, next);
            assert!(!waves.missed(&s, ch(&s, late)));
            while waves.tick < wave + 30 {
                assert_eq!(due(&waves, &s), Some(wave + 30), "fell at {fell}, at {}", waves.tick);
                waves.advance(&mut s);
            }
            assert_eq!(waves.opens_in(&s, ch(&s, player)), Some(0));
            // Not ready when the wave came, the teammate waits for the next one on the team's clock.
            assert!(waves.missed(&s, ch(&s, late)));
            assert_eq!(waves.opens_in(&s, ch(&s, late)).map(|ticks| waves.tick + ticks), Some(wave + 900 + 30));
            // A teammate who deploys takes a slot before him.
            waves.next_slot[1] = waves.tick + 30;
            assert_eq!(waves.opens_in(&s, ch(&s, player)), Some(30));
            // A place kept for nobody waits for nothing, and a local battle's
            // player for his own four seconds only.
            let parked = waiting(&mut s, f64::INFINITY, 0.0);
            assert_eq!(waves.opens_in(&s, ch(&s, parked)), None);
            let (fallen, local) = (waiting(&mut s, 4.0, 9.0), Waves::new(10.0, 0.5, false, &Default::default()));
            assert_eq!(local.opens_in(&s, ch(&s, fallen)), Some(240));
        }
    }

    // The host's spawn wave: a player who chooses at any moment of the waves waits for the next
    // one and his team's slot. The game's 15 s (also with nothing set) spreads that wait over 0.25
    // to 15.25 s, median about 7.6; 5 s over 0.25 to 5.25; 0 lets him in at once while bots keep
    // the mission's own wave.
    #[test]
    fn the_wait_after_choosing_follows_the_hosts_spawn_wave() {
        let wait = |host: Option<u32>| -> Vec<f64> {
            let (mut s, mut waves) = (Store::default(), Waves::hosted(10.0, 0.25, true, host, &Default::default()));
            let mut out = Vec::new();
            for chosen in (600..600 + 2 * 900).step_by(7) {
                while waves.tick < chosen { waves.advance(&mut s); }
                let next = s.spawning.wave + 1.0;
                let player = waiting(&mut s, 0.0, next);
                out.push(f64::from(waves.opens_in(&s, ch(&s, player)).unwrap()) / 60.0);
            }
            out.sort_by(f64::total_cmp);
            out
        };
        let stats = |w: &[f64]| (w[0], w[w.len() / 2], w[w.len() - 1]);
        let game = wait(None);
        assert_eq!(game, wait(Some(15)), "nothing set is the game's 15 s");
        let (low, median, high) = stats(&game);
        assert!(low >= 0.25 && high <= 15.25 && (7.0..8.2).contains(&median), "15 s: {low} {median} {high}");
        let (low, median, high) = stats(&wait(Some(5)));
        assert!(low >= 0.25 && high <= 5.25 && (2.2..3.0).contains(&median), "5 s: {low} {median} {high}");
        assert!(wait(Some(0)).iter().all(|w| *w == 0.0), "0: at once");
        // Bots keep the mission's own wave at 0; at 5 they share the host's.
        assert_eq!(wave_rule(10.0, true, Some(0)), (10.0, false));
        assert_eq!(wave_rule(10.0, true, Some(5)), (5.0, true));
        assert_eq!(wave_rule(10.0, true, None), (15.0, true));
        assert_eq!(wave_rule(10.0, false, Some(5)), (10.0, false), "offline is never the host's");
    }

    // A human may take every class his team lists, whatever the others hold;
    // a class the team does not list, or a team past the count, has none.
    #[test]
    fn a_human_has_room_in_every_listed_class() {
        let (mut s, mut strings) = (Store::default(), Strings::default());
        let [scout, guard, other] = ["scout", "guard", "other"].map(|name| strings.intern_str(name));
        s.spawning.teams = make_teams(8.0);
        s.spawning.teams[1].classes = [scout, guard].map(|name| SpawnClass { name, target: 1.0, hero: false }).to_vec();
        let mut setup = TeamSetup::new(1);
        setup.classes = [("scout", Some(1)), ("guard", None)].map(|(name, max_units)| UnitClassSetup { class_name: name.into(), min_units: 1, points_to_unlock: 0, max_units }).to_vec();
        let waves = Waves::new(10.0, 0.5, true, &[(1, setup)].into());
        let body = s.unit.insert(Unit { alive: true, class_name: scout, ..Default::default() });
        let member = s.character.insert(Character { team: 1.0, unit: Some(body), ..Default::default() });
        s.spawning.teams[1].characters.push(member);
        assert!(waves.has_room(&s, 1, scout) && waves.has_room(&s, 1, guard));
        assert!(!waves.has_room(&s, 1, other) && !waves.has_room(&s, 9, scout));
    }

    #[test]
    fn a_specialist_rechecks_points_and_space_as_each_human_deploys() {
        let (mut s, mut strings) = (Store::default(), Strings::default());
        let class = strings.intern_str("specialist");
        s.spawning.teams = make_teams(8.0);
        s.spawning.teams[1].classes.push(SpawnClass { name: class, target: 1., hero: false });
        let mut team = TeamSetup::new(1);
        team.classes.push(UnitClassSetup { class_name: "specialist".into(), min_units: 1, points_to_unlock: 12, max_units: Some(2) });
        let waves = Waves::new(10., 0.5, true, &[(1, team)].into());
        let first = waiting(&mut s, 0., 0.);
        let second = waiting(&mut s, 0., 0.);
        s.spawning.teams[1].characters.extend([first, second]);
        let bot_body = s.unit.insert(Unit { class_name: class, alive: true, ..Default::default() });
        let bot = s.character.insert(Character { unit: Some(bot_body), team: 1., ..Default::default() });
        s.spawning.teams[1].characters.push(bot);
        assert!(!waves.can_deploy(&s, 1, 0, first, &[]));
        for points in [-1, 0, 8, 11] {
            assert!(!waves.can_deploy(&s, 1, 0, first, &[PersonalScore { character: first, points }]));
        }
        let scores = [first, second].map(|character| PersonalScore { character, points: 12 });
        assert!(waves.can_deploy(&s, 1, 0, first, &scores));
        assert!(waves.can_deploy(&s, 1, 0, second, &scores));
        let first_body = s.unit.insert(Unit { class_name: class, alive: true, ..Default::default() });
        s.character.get_mut(first).unwrap().unit = Some(first_body);
        assert!(!waves.can_deploy(&s, 1, 0, second, &scores));
        s.unit.get_mut(bot_body).unwrap().alive = false;
        assert!(waves.can_deploy(&s, 1, 0, second, &scores));
    }

    use crate::gen::{Building, MobilePost, Post, PostAi, SpawnPath};

    #[derive(Default)]
    struct Yard {
        transports: Vec<(usize, Ref<Post>)>,
        spawned: Option<(SpawnPost, [f64; 3], Option<f64>)>,
        pending_hero: [Option<Ref<Character>>; TEAM_COUNT],
    }
    impl crate::battle::world::PostsWorld for Yard {
        fn space_posts(&self) -> &[(usize, Ref<Post>)] { &self.transports }
        fn capture_team(&mut self, team: f64) -> f64 { team }
        fn building_alive(&mut self, _: Ref<Building>) -> bool { true }
        fn pad(&mut self, _: &Store, _: f64) -> crate::battle::mobile::Pad { unreachable!("no hull") }
        fn vehicle_position(&mut self, _: &Store, _: Ref<Vehicle>) -> [f64; 3] { unreachable!("no hull") }
        fn class_spawn_world(&mut self, _: &Store, _: Ref<MobilePost>) -> Vec<[f64; 4]> { unreachable!("no hull") }
    }
    impl SpawningWorld for Yard {
        fn unlimited_reinforcements(&mut self) -> bool { true }
        fn pending_hero_holder(&mut self, team: usize) -> Option<Ref<Character>> {
            self.pending_hero.get(team).copied().flatten()
        }
        fn health(&mut self, _: &Store, _: Ref<Unit>) -> f64 { 100.0 }
        fn force_kill(&mut self, _: &mut Store, _: Ref<Character>, _: Ref<Unit>) { unreachable!("no forced kill") }
        fn request_objective(&mut self, _: &mut Store, _: Ref<Character>) {}
        fn republish(&mut self, _: &mut Store, _: Ref<Character>) {}
        fn hero_name(&mut self, _: StrId) -> Option<StrId> { None }
        fn spawn_unit(&mut self, s: &mut Store, r: Ref<Character>, class: Option<StrId>, post: SpawnPost, at: [f64; 3], yaw: Option<f64>) -> Option<Ref<Unit>> {
            self.spawned = Some((post, at, yaw));
            let team = ch(s, r).team;
            Some(s.unit.insert(Unit { alive: true, team, class_name: class.unwrap(), ..Default::default() }))
        }
    }
    #[test]
    fn capture_restrictions_apply_to_named_posts_and_bots_only() {
        use crate::battle::{posts::{self, Capturer}, regions};
        let shape = regions::region_desc(crate::gen::RegionType::Sphere, None, Some(&[0.; 3]), [3., 0., 0.]);
        let mut store = Store::default();
        let [first, other] = std::array::from_fn(|_| {
            let post = store.post.insert(Post {
                active: true, capture: Some(regions::build_region(&shape)),
                capture_time: 10., neutralize_time: 10., ..Default::default()
            });
            store.command_posts.posts.push(post);
            post
        });
        let bot = Capturer { team: 2., bot: true, position: three::Vector3::default() };
        let human = Capturer { bot: false, ..bot };
        let ally = Capturer { team: 3., ..bot };
        let mut yard = Yard::default();
        posts::update_filtered(&mut store, 0.1, &[human, bot, ally], &mut yard, &[("first".into(), Some(first), 1 << 2)]);
        let count = |r, team| store.post.get(r).unwrap().counts.get(&team).copied();
        assert_eq!(count(first, 2.), Some(1.));
        assert_eq!(count(first, 3.), Some(1.));
        assert_eq!(count(other, 2.), Some(2.));
        posts::update_filtered(&mut store, 0.1, &[bot], &mut yard, &[]);
        assert_eq!(store.post.get(first).unwrap().counts.get(&2.), Some(&1.));
    }

    struct Zero;
    impl Draws for Zero { fn next(&mut self) -> f64 { 0.0 } }

    #[test]
    fn space_transport_wave_uses_the_landed_point_or_falls_back_if_the_ship_left() {
        for network in [false, true] {
            for left in [false, true] {
                let (mut s, mut strings) = (Store::default(), Strings::default());
                let class = strings.intern_str("pilot");
                s.spawning.teams = make_teams(8.);
                s.spawning.teams[1].tickets = -1.;
                s.spawning.teams[1].classes.push(SpawnClass { name: class, target: 1., hero: false });
                let mut post = |name, point: [f64; 4]| s.post.insert(Post {
                    name: strings.intern_str(name), active: true, team: 1.,
                    ai: Some(PostAi { class_spawn_points: 1., class_spawn_world: vec![point], ..Default::default() }),
                    ..Default::default()
                });
                let hangar = post("hangar", [0.; 4]);
                let ship = post("space-transport-7", [11., 2., 900., 0.7]);
                s.command_posts.posts.push(hangar);
                let mut yard = Yard { transports: vec![(7, ship)], ..Default::default() };
                let human = s.character.insert(Character { team: 1., human: true,
                    spawn: Some(Spawn { timer: 0., ordinal: Some(-1.), wave: Some(1.), ..Default::default() }),
                    ..Default::default() });
                s.spawning.characters.push(human);
                s.spawning.teams[1].characters.push(human);
                prepare_runtime(&mut s, 2, 1);
                let mut waves = Waves::new(10., 0.5, network, &Default::default());
                on_human_ready_named(&mut s, human, HumanChoice { class_name: Some(class),
                    post: Some(Some(SpawnPost::Post(ship))), ..Default::default() }, &strings, |_| None);
                s.post.get_mut(ship).unwrap().active = !left;
                let mut scratch = Scratch::default();
                let due = waves.opens_in(&s, ch(&s, human)).unwrap().max(1);
                for tick in 1..=due {
                    waves.advance(&mut s);
                    waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                    assert_eq!(yard.spawned.is_some(), tick == due);
                }
                let expected = if left { (SpawnPost::Post(hangar), [0.; 3], Some(0.)) }
                    else { (SpawnPost::Post(ship), [11., 2., 900.], Some(0.7)) };
                assert_eq!(yard.spawned, Some(expected), "network {network}, left {left}");
            }
        }
    }

    #[test]
    fn scripted_bots_observe_the_live_limit_held_class_places_and_native_hero_awards() {
        use crate::battle::rules::events::ScriptClass;
        let (mut s, mut strings) = (Store::default(), Strings::default());
        let scout = strings.intern_str("scout");
        let champion = strings.intern_str("champion");
        s.spawning.teams = make_teams(8.);
        s.spawning.teams[1].classes.push(SpawnClass { name: scout, target: 2., hero: false });
        let bot = insert(&mut s, 1., false, -1., scout, &mut strings).unwrap();
        let mut waves = Waves::new(10., 0.25, true, &Default::default());
        waves.class_limits[1] = vec![ClassLimit { minimum: 0, maximum: 1, points: 0 }];
        let ordinary = Some(ScriptClass::Ordinary(0));
        let hero = Some(ScriptClass::Hero(champion));
        assert!(!waves.can_spawn_scripted(&s, 1, ordinary), "hold the last spot for a player");
        assert!(!waves.can_spawn_scripted(&s, 1, Some(ScriptClass::Ordinary(1))));
        waves.tick = ticks(OPENING_SECONDS);
        assert!(waves.can_spawn_scripted(&s, 1, ordinary));
        s.spawning.teams[1].classes[0].hero = true;
        assert!(!waves.can_spawn_scripted(&s, 1, ordinary));
        assert!(!waves.can_spawn_scripted(&s, 1, hero));
        s.spawning.teams[1].classes[0].hero = false;
        s.spawning.teams[1].hero_class = Some(champion);
        assert!(!waves.can_spawn_scripted(&s, 1, hero));
        s.spawning.teams[1].hero_class = None;
        assert!(waves.can_spawn_scripted(&s, 1, hero));
        let unit = s.unit.insert(crate::gen::Unit { class_name: scout, alive: true, ..Default::default() });
        s.character.get_mut(bot).unwrap().unit = Some(unit);
        assert!(!waves.can_spawn_scripted(&s, 1, ordinary), "the class is full");
        waves.class_limits[1][0].maximum = 2;
        assert!(waves.can_spawn_scripted(&s, 1, ordinary));
        waves.live_bot_limit = Some(BotLimit { per_team: 1, unit_scale: 1. });
        for pick in [ordinary, hero, None] {
            assert!(!waves.can_spawn_scripted(&s, 1, pick));
        }
        waves.live_bot_limit = None;
        s.unit.get_mut(unit).unwrap().hero = true;
        assert!(!waves.can_spawn_scripted(&s, 1, hero), "only one live hero per team");
    }

    #[test]
    fn battle_size_scales_the_ai_allowance_and_zero_disables_ordinary_bots() {
        for (per_team, unit_scale, bodies) in [(16, 1., 16), (16, 0.75, 12), (15, 0.5, 8), (1, 0.5, 1), (0, 1., 0), (16, 0., 0)] {
            assert_eq!(BotLimit { per_team, unit_scale }.fielded(), bodies);
        }
    }

    #[test]
    fn a_reserve_retries_after_five_seconds_without_missing_its_wave() {
        for network in [false, true] {
            let (mut s, mut strings) = (Store::default(), Strings::default());
            let scout = strings.intern_str("scout");
            s.spawning.teams = make_teams(8.);
            s.spawning.teams[1].tickets = 100.;
            s.spawning.teams[1].classes.push(SpawnClass { name: scout, target: 2., hero: false });
            let ai = Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[0.; 4]] }), ..Default::default() });
            let post = s.post.insert(Post { name: strings.intern_str("gate"), team: 1., active: true, ai, ..Default::default() });
            s.command_posts.posts.push(post);
            let [fielded, reserve] = ["first", "second"].map(|name| {
                let name = strings.intern_str(name);
                let r = insert(&mut s, 1., false, -1., name, &mut strings).unwrap();
                set_class(&mut s, r, 0., &strings, &mut Yard::default());
                r
            });
            prepare_runtime(&mut s, 1, 2);
            let mut waves = Waves::new(10., 0.25, network, &Default::default());
            waves.live_bot_limit = Some(BotLimit { per_team: 1, unit_scale: 1. });
            let mut scratch = Scratch::default();
            let mut retry = None;
            for tick in 1..=330 {
                waves.advance(&mut s);
                waves.update(&mut s, &strings, &mut Yard::default(), &mut Zero, &mut scratch, &[]);
                if retry.is_none() && sp(ch(&s, reserve)).timer == 5. {
                    assert!(ch(&s, fielded).unit.is_some());
                    assert_eq!(waves.opens_in(&s, ch(&s, reserve)), Some(300));
                    retry = Some(tick + 300);
                    on_death(&mut s, fielded, &mut Yard::default());
                }
                if let Some(due) = retry {
                    assert_eq!(ch(&s, reserve).unit.is_some(), tick >= due, "tick {tick}, network {network}");
                    if tick == due {
                        assert!(ch(&s, fielded).unit.is_none(), "the casualty still waits for its next wave");
                        break;
                    }
                }
            }
            assert!(retry.is_some_and(|due| due <= waves.tick));
        }
    }

    /// A network battle's one player falls at its start, chooses the scout as
    /// soon as he may and waits for his wave; `meanwhile` runs before each
    /// tick's deployments. The tick his body comes, its class and his post.
    fn deploys(mut meanwhile: impl FnMut(u32, &mut Store, &Strings, Ref<Character>)) -> (u32, StrId, PostRef) {
        let (mut s, mut strings) = (Store::default(), Strings::default());
        let scout = strings.intern_str("scout");
        s.spawning.teams = make_teams(8.0);
        s.spawning.teams[1].classes = ["scout", "guard"].map(|name| SpawnClass { name: strings.intern_str(name), target: 1.0, hero: false }).to_vec();
        s.spawning.teams[1].tickets = 100.0;
        for (name, x) in [("gate", 0.0), ("keep", 50.0)] {
            let ai = Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[x, 0.0, 0.0, 0.0]] }), ..Default::default() });
            let post = s.post.insert(Post { name: strings.intern_str(name), team: 1.0, active: true, position: [x, 0.0, 0.0], ai, ..Default::default() });
            s.command_posts.posts.push(post);
        }
        let human = s.character.insert(Character { team: 1.0, human: true, spawn: Some(Spawn { timer: 4.0, ordinal: Some(-1.0), ..Default::default() }), ..Default::default() });
        s.spawning.characters.push(human);
        s.spawning.teams[1].characters.push(human);
        prepare_runtime(&mut s, 2, 1);
        let mut waves = Waves::new(10.0, 0.5, true, &Default::default());
        let mut scratch = Scratch::default();
        for tick in 1..3000 {
            waves.advance(&mut s);
            if awaiting_human(ch(&s, human)) {
                let gate = s.command_posts.posts[0];
                on_human_ready_named(&mut s, human, HumanChoice { class_name: Some(scout), post: Some(Some(SpawnPost::Post(gate))), ..Default::default() }, &strings, |_| None);
            }
            meanwhile(tick, &mut s, &strings, human);
            waves.update(&mut s, &strings, &mut Yard::default(), &mut Zero, &mut scratch, &[]);
            if let Some(unit) = ch(&s, human).unit {
                return (tick, s.unit.get(unit).unwrap().class_name, sp(ch(&s, human)).post);
            }
        }
        panic!("he never deployed");
    }

    #[test]
    fn a_mission_can_deploy_the_player_before_the_enemy_has_a_post() {
        let gate = deploys(|_, _, _, _| {});
        let automatic = deploys(|tick, s, _, human| {
            if tick == 500 { change_post(s, human, None); }
        });
        assert_eq!(automatic, gate);
        let keep = deploys(|tick, s, _, human| {
            if tick == 500 {
                change_post(s, human, None);
                s.post.get_mut(s.command_posts.posts[0]).unwrap().team = 0.;
            }
        });
        assert_eq!((keep.0, keep.1), (gate.0, gate.1));
        assert_ne!(keep.2, gate.2);
    }

    // What he chooses while he waits changes what he deploys as, never when.
    #[test]
    fn a_choice_changed_during_the_wait_deploys_with_the_same_wave() {
        let (tick, class, post) = deploys(|_, _, _, _| {});
        assert!(tick > 900, "he waited for a wave: {tick}");
        // The same names in the same order: the same ids as in each battle.
        let mut strings = Strings::default();
        let (scout, guard) = (strings.intern_str("scout"), strings.intern_str("guard"));
        assert_eq!(class, scout);
        // Changed once or many times, he comes on the same tick as the last class he chose.
        let changed = deploys(|tick, s, strings, human| {
            if (300..700).contains(&tick) && chosen_human(ch(s, human)) {
                let class = if tick % 2 == 1 { guard } else { scout };
                on_human_ready_named(s, human, HumanChoice { class_name: Some(class), ..Default::default() }, strings, |_| None);
            }
        });
        assert_eq!(changed, (tick, guard, post));
        // His post lost while he waits: the same wave puts him at his team's other post.
        let lost = deploys(|tick, s, _, _| {
            if tick == 500 {
                let gate = s.command_posts.posts[0];
                s.post.get_mut(gate).unwrap().team = 2.0;
            }
        });
        assert_eq!((lost.0, lost.1), (tick, scout));
        assert_ne!(lost.2, post);
    }

    // A team whose tickets are down to its living count (a losing team, late in a battle) still takes its
    // player with his wave, as the game does; only its bots wait.
    #[test]
    fn a_player_deploys_when_his_teams_tickets_are_down_to_its_living_count() {
        let unhurried = deploys(|_, _, _, _| {});
        let last_tickets = deploys(|tick, s, _, _| {
            if tick == 1 {
                let scout = s.spawning.teams[1].classes[0].name;
                for _ in 0..2 {
                    let body = s.unit.insert(Unit { alive: true, team: 1.0, class_name: scout, ..Default::default() });
                    let bot = s.character.insert(Character { team: 1.0, unit: Some(body), ..Default::default() });
                    s.spawning.teams[1].characters.push(bot);
                }
            }
            s.spawning.teams[1].tickets = 2.0;
            s.spawning.teams[1].living = 2.0;
        });
        assert_eq!(last_tickets, unhurried);
    }

    /// A player waits as the guard (a point-locked class of one) when a bot takes its only place before his
    /// wave. The class and whether he is still ready after the wave.
    fn guard_filled_before_the_wave(earlier: Option<&str>) -> (Option<StrId>, bool) {
        let (mut s, mut strings) = (Store::default(), Strings::default());
        let [scout, guard, champion] = ["scout", "guard", "champion"].map(|name| strings.intern_str(name));
        s.spawning.teams = make_teams(8.0);
        s.spawning.teams[1].classes = vec![
            SpawnClass { name: scout, target: 1.0, hero: false },
            SpawnClass { name: guard, target: 1.0, hero: false },
            SpawnClass { name: champion, target: 0.0, hero: true },
        ];
        s.spawning.teams[1].tickets = 100.0;
        let mut setup = TeamSetup::new(1);
        setup.classes = vec![
            UnitClassSetup { class_name: "scout".into(), min_units: 1, points_to_unlock: 0, max_units: None },
            UnitClassSetup { class_name: "guard".into(), min_units: 1, points_to_unlock: 8, max_units: Some(1) },
        ];
        let mut waves = Waves::new(10.0, 0.5, true, &[(1, setup)].into());
        let ai = Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[0.0; 4]] }), ..Default::default() });
        let gate = s.post.insert(Post { name: strings.intern_str("gate"), team: 1.0, active: true, ai, ..Default::default() });
        s.command_posts.posts.push(gate);
        let body = s.unit.insert(Unit { alive: true, team: 1.0, class_name: guard, ..Default::default() });
        let bot = s.character.insert(Character { team: 1.0, unit: Some(body), ..Default::default() });
        let human = s.character.insert(Character {
            team: 1.0,
            human: true,
            class_name: Some(guard),
            class_index: Nullable::Value(1.0),
            spawn: Some(Spawn { timer: 0.0, ready: true, wave: Some(1.0), ordinal: Some(-1.0), post: post_ref(Some(SpawnPost::Post(gate))) }),
            ..Default::default()
        });
        s.spawning.characters.push(human);
        s.spawning.teams[1].characters.extend([bot, human]);
        prepare_runtime(&mut s, 1, 2);
        if let Some(class) = earlier {
            waves.remember(human, strings.intern_str(class));
        }
        let scores = [PersonalScore { character: human, points: 8 }];
        let mut scratch = Scratch::default();
        for _ in 0..90 {
            waves.advance(&mut s);
            waves.update(&mut s, &strings, &mut Yard::default(), &mut Zero, &mut scratch, &scores);
            if let Some(unit) = ch(&s, human).unit {
                assert_eq!(waves.earlier(human), None, "forgotten once he has a body");
                return (Some(s.unit.get(unit).unwrap().class_name), sp(ch(&s, human)).ready);
            }
        }
        (None, sp(ch(&s, human)).ready)
    }

    // His last pick lost its place: he comes as his earlier ordinary pick with the same wave; with none to
    // fall back on, or a hero, he is told by being made to choose again (the page shows the class closed).
    #[test]
    fn a_pick_that_lost_its_place_falls_back_to_his_earlier_pick() {
        let mut strings = Strings::default();
        let scout = strings.intern_str("scout");
        assert_eq!(guard_filled_before_the_wave(Some("scout")), (Some(scout), true));
        assert_eq!(guard_filled_before_the_wave(None), (None, false));
        assert_eq!(guard_filled_before_the_wave(Some("champion")), (None, false), "never a hero not given him");
        assert_eq!(guard_filled_before_the_wave(Some("guard")), (None, false), "the same full class");
    }

    #[test]
    fn alive_ignores_classes_past_class_capacity() {
        let (mut s, mut strings) = (Store::default(), Strings::default());
        s.spawning.teams = make_teams(8.0);
        for i in 0..=CLASS_CAPACITY {
            let name = strings.intern_str(&format!("class_{i}"));
            s.spawning.teams[1].classes.push(SpawnClass { name, target: 1.0, hero: false });
        }
        let overflow_class = s.spawning.teams[1].classes[CLASS_CAPACITY].name;
        let body = s.unit.insert(Unit { alive: true, class_name: overflow_class, ..Default::default() });
        let member = s.character.insert(Character { team: 1.0, unit: Some(body), ..Default::default() });
        s.spawning.teams[1].characters.push(member);
        let counts = population(&s, 1).by_class;
        assert_eq!(counts, [0; CLASS_CAPACITY]);
    }

    fn wave_arena(
        s: &mut Store,
        strings: &mut Strings,
    ) -> (StrId, StrId, Ref<Post>) {
        let scout = strings.intern_str("scout");
        let champion = strings.intern_str("champion");
        s.spawning.teams = make_teams(8.0);
        s.spawning.teams[1].classes = vec![
            SpawnClass { name: scout, target: 4.0, hero: false },
            SpawnClass { name: champion, target: 0.0, hero: true },
        ];
        let ai = Some(PostAi {
            spawn_path: Some(SpawnPath { present: true, points: vec![[0.0; 4]] }),
            ..Default::default()
        });
        let gate = s.post.insert(Post {
            name: strings.intern_str("gate"),
            team: 1.0,
            active: true,
            ai,
            ..Default::default()
        });
        s.command_posts.posts.push(gate);
        (scout, champion, gate)
    }

    #[test]
    fn soldiers_outside_the_spawn_queue_still_use_a_reinforcement() {
        let mut s = Store::default();
        let u = s.unit.insert(Unit { alive: true, team: 1., ..Default::default() });
        let soldier = s.character.insert(Character { team: 1., unit: Some(u), ..Default::default() });
        s.battle.characters.push(soldier);
        assert_eq!(living_members(&s, 1), 1);
        assert_eq!(living_members(&s, 2), 0);
        s.unit.get_mut(u).unwrap().combat.dead = true;
        assert_eq!(living_members(&s, 1), 0);
    }

    #[test]
    fn a_living_hero_counts_toward_a_teams_living_members_when_holding_bots() {
        for network in [false, true] {
            for human_hero in [false, true] {
                let (mut s, mut strings) = (Store::default(), Strings::default());
                let (scout, champion, gate) = wave_arena(&mut s, &mut strings);
                // Hero alive on the field; 2004-style `team.living` omits heroes and stays 0.
                let hero_unit = s.unit.insert(Unit {
                    alive: true,
                    hero: true,
                    team: 1.0,
                    class_name: champion,
                    ..Default::default()
                });
                let hero_char = s.character.insert(Character {
                    team: 1.0,
                    human: human_hero,
                    hero: Some(true),
                    class_name: Some(champion),
                    class_index: Nullable::Value(1.0),
                    unit: Some(hero_unit),
                    ..Default::default()
                });
                let waiting_bot = s.character.insert(Character {
                    team: 1.0,
                    class_name: Some(scout),
                    class_index: Nullable::Value(0.0),
                    spawn: Some(Spawn {
                        timer: 0.0,
                        ready: true,
                        wave: Some(1.0),
                        ordinal: Some(-1.0),
                        post: post_ref(Some(SpawnPost::Post(gate))),
                    }),
                    ..Default::default()
                });
                s.battle.characters.extend([hero_char, waiting_bot]);
                s.spawning.characters.extend([hero_char, waiting_bot]);
                s.spawning.teams[1].characters.extend([hero_char, waiting_bot]);
                s.spawning.teams[1].living = 0.0;
                s.battle.reinforcements.set(1.0, 1.0);
                prepare_runtime(&mut s, 1, 2);
                let mut waves = Waves::new(10.0, 0.25, network, &Default::default());
                let mut yard = Yard::default();
                let mut scratch = Scratch::default();
                // Legitimate last-soldier hero: 1 ticket, 1 living (the hero) -> bot must stay held.
                for _ in 0..90 {
                    waves.advance(&mut s);
                    waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                }
                assert!(
                    ch(&s, waiting_bot).unit.is_none(),
                    "bot must not spawn over a last-soldier hero (network {network}, human_hero {human_hero})"
                );

                // Raising tickets to 2 exceeds the 1 living hero -> the waiting bot may deploy.
                s.battle.reinforcements.set(1.0, 2.0);
                for _ in 0..90 {
                    waves.advance(&mut s);
                    waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                    if ch(&s, waiting_bot).unit.is_some() {
                        break;
                    }
                }
                assert!(
                    ch(&s, waiting_bot).unit.is_some(),
                    "bot deploys once tickets exceed living members including the hero"
                );
            }
        }
    }

    #[test]
    fn a_pending_hero_holder_reserves_its_slot_against_ordinary_bots() {
        for network in [false, true] {
            for holder_is_human in [false, true] {
                let (mut s, mut strings) = (Store::default(), Strings::default());
                let (scout, champion, gate) = wave_arena(&mut s, &mut strings);
                let ally_unit = s.unit.insert(Unit {
                    alive: true,
                    team: 1.0,
                    class_name: scout,
                    ..Default::default()
                });
                let ally = s.character.insert(Character {
                    team: 1.0,
                    unit: Some(ally_unit),
                    ..Default::default()
                });
                // Ordinary bot precedes the hero holder in roster order.
                let ordinary_bot = s.character.insert(Character {
                    team: 1.0,
                    class_name: Some(scout),
                    class_index: Nullable::Value(0.0),
                    spawn: Some(Spawn {
                        timer: 0.0,
                        ready: true,
                        wave: Some(1.0),
                        ordinal: Some(-1.0),
                        post: post_ref(Some(SpawnPost::Post(gate))),
                    }),
                    ..Default::default()
                });
                // Pending hero holder left its prior body quietly; no body yet, not ready until chosen.
                let hero_holder = s.character.insert(Character {
                    team: 1.0,
                    human: holder_is_human,
                    hero: Some(true),
                    class_name: Some(champion),
                    class_index: Nullable::Value(1.0),
                    spawn: Some(Spawn {
                        timer: 0.0,
                        ready: !holder_is_human,
                        wave: Some(1.0),
                        ordinal: Some(-1.0),
                        post: post_ref(Some(SpawnPost::Post(gate))),
                    }),
                    ..Default::default()
                });
                s.battle.characters.extend([ally, ordinary_bot, hero_holder]);
                s.spawning.characters.extend([ally, ordinary_bot, hero_holder]);
                s.spawning.teams[1].characters.extend([ally, ordinary_bot, hero_holder]);
                s.battle.reinforcements.set(1.0, 2.0);
                prepare_runtime(&mut s, 1, 3);
                let mut waves = Waves::new(10.0, 0.25, network, &Default::default());
                let mut yard = Yard::default();
                yard.pending_hero[1] = Some(hero_holder);
                let mut scratch = Scratch::default();

                for _ in 0..90 {
                    waves.advance(&mut s);
                    waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                }
                assert!(
                    ch(&s, ordinary_bot).unit.is_none(),
                    "ordinary bot must not steal the pending hero slot (network {network}, human {holder_is_human})"
                );
                if holder_is_human {
                    assert!(ch(&s, hero_holder).unit.is_none(), "human has not readied yet");
                    sp_mut(ch_mut(&mut s, hero_holder)).ready = true;
                    for _ in 0..90 {
                        waves.advance(&mut s);
                        waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                        if ch(&s, hero_holder).unit.is_some() {
                            break;
                        }
                    }
                }
                assert!(
                    ch(&s, hero_holder).unit.is_some(),
                    "pending hero holder deploys into its own reserved slot"
                );
                assert!(
                    ch(&s, ordinary_bot).unit.is_none(),
                    "total living stays at 2 for 2 tickets after hero deploys"
                );

                // Once the holder is alive, it is counted in living_members and not double-counted
                // even before hero_award clears pending_hero: a 3rd ticket lets the ordinary bot spawn.
                s.battle.reinforcements.set(1.0, 3.0);
                for _ in 0..90 {
                    waves.advance(&mut s);
                    waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                    if ch(&s, ordinary_bot).unit.is_some() {
                        break;
                    }
                }
                assert!(
                    ch(&s, ordinary_bot).unit.is_some(),
                    "live hero holder is not double-counted against a 3rd ticket"
                );
            }
        }
    }

    #[test]
    fn no_one_deploys_when_finite_tickets_reach_zero_or_after_the_battle_ends() {
        for network in [false, true] {
            let (mut s, mut strings) = (Store::default(), Strings::default());
            let (scout, _, gate) = wave_arena(&mut s, &mut strings);
            let human = s.character.insert(Character {
                team: 1.0,
                human: true,
                class_name: Some(scout),
                class_index: Nullable::Value(0.0),
                spawn: Some(Spawn {
                    timer: 0.0,
                    ready: true,
                    wave: Some(1.0),
                    ordinal: Some(-1.0),
                    post: post_ref(Some(SpawnPost::Post(gate))),
                }),
                ..Default::default()
            });
            let bot = s.character.insert(Character {
                team: 1.0,
                class_name: Some(scout),
                class_index: Nullable::Value(0.0),
                spawn: Some(Spawn {
                    timer: 0.0,
                    ready: true,
                    wave: Some(1.0),
                    ordinal: Some(-1.0),
                    post: post_ref(Some(SpawnPost::Post(gate))),
                }),
                ..Default::default()
            });
            s.battle.characters.extend([human, bot]);
            s.spawning.characters.extend([human, bot]);
            s.spawning.teams[1].characters.extend([human, bot]);
            prepare_runtime(&mut s, 1, 2);
            let mut waves = Waves::new(10.0, 0.25, network, &Default::default());
            let mut yard = Yard::default();
            let mut scratch = Scratch::default();

            // 1-tick gap after tickets hit 0 before OnTicketCountChange sets battle.over:
            // neither human nor bot may deploy.
            s.battle.reinforcements.set(1.0, 0.0);
            for _ in 0..90 {
                waves.advance(&mut s);
                waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
            }
            assert!(ch(&s, human).unit.is_none(), "human must not spawn at 0 tickets (network {network})");
            assert!(ch(&s, bot).unit.is_none(), "bot must not spawn at 0 tickets (network {network})");

            // Once battle.over is set, even positive tickets deploy nobody.
            s.battle.reinforcements.set(1.0, 10.0);
            s.battle.over = true;
            for _ in 0..90 {
                waves.advance(&mut s);
                waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
            }
            assert!(ch(&s, human).unit.is_none(), "human must not spawn after battle.over");
            assert!(ch(&s, bot).unit.is_none(), "bot must not spawn after battle.over");

            // Unlimited reinforcements (-1.0) in non-Conquest modes deploy both normally.
            s.battle.over = false;
            s.battle.reinforcements.set(1.0, -1.0);
            for _ in 0..90 {
                waves.advance(&mut s);
                waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
                if ch(&s, human).unit.is_some() && ch(&s, bot).unit.is_some() {
                    break;
                }
            }
            assert!(ch(&s, human).unit.is_some(), "human deploys with unlimited tickets");
            assert!(ch(&s, bot).unit.is_some(), "bot deploys with unlimited tickets");
        }
    }

    #[test]
    fn a_player_still_deploys_at_low_tickets_local_and_network_while_bots_wait() {
        for network in [false, true] {
            let (mut s, mut strings) = (Store::default(), Strings::default());
            let (scout, _, gate) = wave_arena(&mut s, &mut strings);
            let ally_unit = s.unit.insert(Unit {
                alive: true,
                team: 1.0,
                class_name: scout,
                ..Default::default()
            });
            let ally = s.character.insert(Character {
                team: 1.0,
                unit: Some(ally_unit),
                ..Default::default()
            });
            let dead_bot = s.character.insert(Character {
                team: 1.0,
                class_name: Some(scout),
                class_index: Nullable::Value(0.0),
                spawn: Some(Spawn {
                    timer: 0.0,
                    ready: true,
                    wave: Some(1.0),
                    ordinal: Some(-1.0),
                    post: post_ref(Some(SpawnPost::Post(gate))),
                }),
                ..Default::default()
            });
            let human = s.character.insert(Character {
                team: 1.0,
                human: true,
                class_name: Some(scout),
                class_index: Nullable::Value(0.0),
                spawn: Some(Spawn {
                    timer: 0.0,
                    ready: true,
                    wave: Some(1.0),
                    ordinal: Some(-1.0),
                    post: post_ref(Some(SpawnPost::Post(gate))),
                }),
                ..Default::default()
            });
            s.battle.characters.extend([ally, dead_bot, human]);
            s.spawning.characters.extend([ally, dead_bot, human]);
            s.spawning.teams[1].characters.extend([ally, dead_bot, human]);
            s.battle.reinforcements.set(1.0, 1.0);
            prepare_runtime(&mut s, 1, 3);
            let mut waves = Waves::new(10.0, 0.25, network, &Default::default());
            let mut yard = Yard::default();
            let mut scratch = Scratch::default();
            for _ in 0..90 {
                waves.advance(&mut s);
                waves.update(&mut s, &strings, &mut yard, &mut Zero, &mut scratch, &[]);
            }
            assert!(ch(&s, dead_bot).unit.is_none(), "bot waits at tickets == living (network {network})");
            assert!(ch(&s, human).unit.is_some(), "human still deploys at 1 ticket (network {network})");
        }
    }
}
