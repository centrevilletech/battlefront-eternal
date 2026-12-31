//! A scripted battle's connections choose a class and a post. The script's
//! population and spawn rules decide where and when their Characters receive
//! a body: the local player's, and every player's of a server's battle.
use super::{wire_character_in, Entry};
use crate::{
    battle::spawning,
    gen::*,
    store::{Ref, StrId},
    world::owner::World,
};

/// Hands `player`'s deployments to the mission. He must be admitted and not
/// deployed; the body he was admitted with stays his connection's identity
/// until the mission gives him one. He takes the spawn wave of the place he
/// was given, which a bot may already be waiting in.
pub(crate) fn bind(w: &mut World, player: u32) -> Result<Ref<Character>, &'static str> {
    let handle = w
        .input
        .players
        .pool
        .get(player as usize)
        .and_then(|p| p.character.as_ref())
        .ok_or("missing mission player")?;
    let character = wire_character_in(&w.battle, &w.sim.store, handle)
        .ok_or("missing mission connection")?;
    let retained = super::wire_view_in(&w.battle, &w.sim.store, handle)
        .and_then(|view| view.unit)
        .ok_or("missing mission connection body")?;
    if w.sim.store.unit.get(retained).is_none_or(|u| u.alive) {
        return Err("mission spawn selection requires an undeployed player");
    }
    if !w.sim.store.spawning.characters.contains(&character) {
        return Err("the mission has no place for the player");
    }
    let c = w
        .sim
        .store
        .character
        .get_mut(character)
        .ok_or("missing mission character")?;
    let spawn = c.spawn.as_mut().ok_or("missing mission spawn rule")?;
    // Admission keeps a dead body in the connection for input identity.
    // The population counts a Character with a body as deployed.
    if c.unit == Some(retained) {
        c.unit = None;
    }
    spawn.ready = false;
    // The connection roster parks a reserved slot until a player chooses it.
    // The mission owns the personal countdown after an actual death.
    if spawn.timer == f64::INFINITY {
        spawn.timer = 0.;
        // A place taken by a joining player: the wave its last holder was prepared for is not his.
        spawn.wave = Some(0.0);
    }
    let connections = w.battle.connections.as_mut().unwrap();
    connections.rows[character.slot as usize].as_mut().ok_or("missing mission connection")?.mission = Some(player);
    Ok(character)
}

impl World {
    /// Hands the local player's deployments to the mission.
    pub fn bind_mission_deployment(&mut self, player: u32) -> Result<(), &'static str> {
        let character = bind(self, player)?;
        self.battle.connections.as_mut().unwrap().local_mission = Some(character);
        Ok(())
    }

    /// The personal spawn clock of the character that owns local mission
    /// input: whether it has a body and the seconds it still waits.
    pub fn local_mission_spawn_clock(&self) -> Option<(bool, f64)> {
        let character = self.battle.connections.as_ref()?.local_mission?;
        let c = self.sim.store.character.get(character)?;
        Some((c.unit.is_some(), c.spawn.as_ref()?.timer))
    }

    /// Human places that wait for a player to take them: no body, and a clock
    /// that never runs.
    pub fn parked_mission_places(&self) -> usize {
        self.sim
            .store
            .battle
            .characters
            .iter()
            .filter_map(|r| self.sim.store.character.get(*r))
            .filter(|c| c.human && c.unit.is_none() && c.spawn.as_ref().is_some_and(|s| s.timer == f64::INFINITY))
            .count()
    }

    /// Whether a human could take the named class of team 1 or 2 right now:
    /// the team lists it and the members alive in it are under its limit.
    /// None when the mission has no spawn waves or the team has no such class.
    pub fn mission_class_has_room(&self, team: usize, class: &str) -> Option<bool> {
        let rules = self.event_rules()?;
        rules.waves.as_ref()?;
        let store = &self.sim.store;
        let name = store
            .spawning
            .teams
            .get(team)?
            .classes
            .iter()
            .map(|k| k.name)
            .find(|k| self.sim.strings.units(*k).iter().copied().eq(class.encode_utf16()))?;
        Some(rules.has_room(store, team, name))
    }

    /// Point requirements, unit counts and mission maxima in the admitted team's roster order.
    pub fn mission_specialists(&self, team: usize) -> spawning::Specialists {
        self.event_rules().map_or_else(Default::default, |rules| rules.specialists(&self.sim.store, team))
    }

    /// Spawn state of the human who owns local mission input.
    pub fn local_mission_connection(&self) -> Option<&F4ConnectionView> {
        let connections = self.battle.connections.as_ref()?;
        connections.view(connections.local_mission?)
    }

    pub fn mission_deployment_choice(&self) -> Option<HsCommand> {
        let character = self.battle.connections.as_ref()?.local_mission?;
        let c = self.sim.store.character.get(character)?;
        let view = self.local_mission_connection()?;
        if self.sim.store.battle.over
            || self.sim.store.battle.reinforcements.at(c.team) == Some(0.0)
            || view.ended
            || !spawning::awaiting_human(c)
        {
            return None;
        }
        Some(HsCommand {
            kind: HsCommandKind::Spawn,
            team: c.team,
            class_name: view.class_name,
            post: None,
        })
    }
}

/// A player who changes teams chooses again there.
pub(super) fn withdraw(w: &mut World, character: Ref<Character>) {
    let spawn = w.sim.store.character.get_mut(character).filter(|c| c.unit.is_none()).and_then(|c| c.spawn.as_mut());
    if let Some(spawn) = spawn { spawn.ready = false; }
}

/// The player takes his choice back while he waits for his wave, as both games
/// do when he brings the spawn page back: no wave takes him until he chooses
/// again. Nothing for a player who has not chosen or has a body.
pub(crate) fn cancel(w: &mut World, character: Ref<Character>) -> bool {
    let bound = w.battle.connections.as_ref()
        .and_then(|rows| rows.rows.get(character.slot as usize)?.as_ref())
        .is_some_and(|entry| entry.mission.is_some());
    let Some(c) = w.sim.store.character.get_mut(character).filter(|c| bound && spawning::chosen_human(c)) else {
        return false;
    };
    if let Some(spawn) = c.spawn.as_mut() { spawn.ready = false; }
    true
}

/// A player's choice, refused while he cannot make one and where the mission
/// has no room for another of the class. Until the mission has given him a
/// body he may choose again. Naming no class chooses the one he last was.
///
/// A choice that replaces one he has made keeps the wave he waits for; it is
/// refused, and his earlier choice stands, unless he could deploy as it at
/// the wave: a hero only while the hero is offered to him, a post only while
/// his team may come out of it. A player who was not ready when his wave came
/// (he took his choice back, or chose too late) is held for the next wave on
/// his team's clock, as the 2005 game holds him, never let in between waves.
pub(super) fn request(
    w: &mut World,
    entry: &mut Entry,
    character: Ref<Character>,
    class: Option<StrId>,
    post: Option<StrId>,
) -> bool {
    let offered = crate::battle::rules::hero_award::offered_class(w, character).map(|(_, hero)| hero);
    let Some(c) = w.sim.store.character.get(character) else {
        return false;
    };
    let roster = w.sim.store.spawning.teams.iter().find(|t| t.index == c.team);
    // The hero is his only while the battle offers it to him.
    let locked_hero = |class: StrId| offered != Some(class)
        && roster.is_some_and(|t| t.classes.iter().any(|r| r.name == class && r.hero));
    // Naming no class repeats his last one; a hero no longer his gives way to the class the battle gave him since.
    let Some(class) = class.or(entry.view.class_name.filter(|&k| !locked_hero(k)).or(c.class_name)) else {
        return false;
    };
    let earlier = c.class_name.filter(|&k| k != class && !roster.is_some_and(|t| t.classes.iter().any(|r| r.name == k && r.hero)));
    let listed = roster.is_some_and(|t| t.classes.iter().any(|r| r.name == class));
    let hero_refused = locked_hero(class);
    let team = c.team as usize;
    let full = w.event_rules().is_some_and(|rules| {
        rules.waves.as_ref().is_some_and(|waves| !waves.can_choose(&w.sim.store, team, class, character, rules.personal_points()))
    });
    // Not ready when his wave came, he comes with the next one on his team's clock.
    let missed = w.event_rules().and_then(|rules| rules.waves.as_ref())
        .is_some_and(|waves| waves.missed(&w.sim.store, w.sim.store.character.get(character).expect("the player's character")));
    let store = &mut w.sim.store;
    let c = store.character.get(character).expect("the player's character");
    let again = spawning::chosen_human(c);
    if full
        || store.battle.over
        || store.battle.reinforcements.at(c.team) == Some(0.0)
        || !(again || spawning::awaiting_human(c))
        || !listed
        || hero_refused
    {
        return false;
    }
    let team = c.team;
    let post = match post {
        None => None,
        Some(name) => {
            let found = store
                .post
                .iter()
                .find(|(_, p)| p.name == name)
                .map(|(r, _)| SpawnPost::Post(r))
                .or_else(|| {
                    store
                        .mobile_post
                        .iter()
                        .find(|(_, p)| p.name == name)
                        .map(|(r, _)| SpawnPost::MobilePost(r))
                });
            let Some(found) = found else { return false };
            // A first choice can name a scripted placed post before its
            // handover. A walker or dropship must already be available.
            let transport = matches!(found, SpawnPost::MobilePost(_))
                || crate::battle::f4_tail::space_posts(&w.battle).iter().any(|&(_, r)| found == SpawnPost::Post(r));
            if (again || transport) && !spawning::may_spawn_at(store, found, team) {
                return false;
            }
            Some(Some(found))
        }
    };
    spawning::on_human_ready_named(
        store,
        character,
        spawning::HumanChoice {
            class_name: Some(class),
            post,
            ..Default::default()
        },
        &w.sim.strings,
        // A 2005 player keeps his name as the hero: the screens show the hero's by his class.
        |_| None,
    );
    if missed {
        let next = store.spawning.wave + 1.0;
        if let Some(spawn) = store.character.get_mut(character).and_then(|c| c.spawn.as_mut()) { spawn.wave = Some(next); }
    }
    entry.view.class_name = Some(class);
    // The ordinary class he had before stays his to fall back on (spawning::mission::Waves::earlier).
    if let Some(earlier) = earlier {
        if let Some(waves) = crate::battle::f4_tail::event_rules_mut(w).and_then(|rules| rules.waves.as_mut()) {
            waves.remember(character, earlier);
        }
    }
    true
}

pub(crate) fn spawned(
    w: &mut World,
    character: Ref<Character>,
    unit: Ref<Unit>,
    class: StrId,
    post: Option<StrId>,
) {
    let connections = w.battle.connections.as_mut();
    let Some(entry) = connections.and_then(|s| s.rows.get_mut(character.slot as usize)?.as_mut()) else {
        return;
    };
    let Some(player) = entry.mission else {
        return;
    };
    entry.view.unit = Some(unit);
    entry.view.class_name = Some(class);
    if post.is_some() { entry.view.post = post; }
    entry.view.phase = HumanPhase::Alive;
    entry.view.dead_time = 0.;
    entry.view.spawned_once = true;
    if let Some(player) = w.input.players.pool.get_mut(player as usize) {
        player.changed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        f4_tail,
        rules::{
            events::EventDriven,
            RuleSet,
        },
        script::{ScriptChain, ScriptRules, ScriptRulesConfig, TeamSetup, UnitClassSetup},
        spawning::make_teams,
    };
    use crate::world::owner::World as Root;

    #[test]
    fn requests_check_the_personal_score_and_the_mission_maximum() {
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);

        let scout = w.sim.strings.intern_str("scout");
        let guard = w.sim.strings.intern_str("guard");
        w.sim.store.spawning.teams = make_teams(8.0);
        w.sim.store.spawning.teams[1].classes = [scout, guard]
            .map(|name| SpawnClass { name, target: 1.0, hero: false })
            .to_vec();
        let mut setup = TeamSetup::new(1);
        setup.classes = [("scout", Some(1)), ("guard", Some(1))]
            .map(|(name, max_units)| UnitClassSetup { class_name: name.into(), min_units: 1, points_to_unlock: 0, max_units })
            .to_vec();
        setup.classes[1].points_to_unlock = 8;
        let mut script = ScriptRules::with_goal_handles(ScriptChain::new("selection", Vec::new()), ScriptRulesConfig::strict(1), w.goal_handles()).unwrap();
        script.host_mut().setup.teams.insert(1, setup);
        f4_tail::install_rules_for_test(&mut w, RuleSet::EventDriven(EventDriven::new(script, 8, 8))).unwrap();

        let body_scout = w.sim.store.unit.insert(Unit { alive: true, class_name: scout, ..Default::default() });
        let bot_scout = w.sim.store.character.insert(Character { team: 1.0, unit: Some(body_scout), ..Default::default() });
        let body_guard = w.sim.store.unit.insert(Unit { alive: true, class_name: guard, ..Default::default() });
        let bot_guard = w.sim.store.character.insert(Character { team: 1.0, unit: Some(body_guard), ..Default::default() });
        let human = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 0.0, ready: false, ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.spawning.teams[1].characters.extend([bot_scout, bot_guard, human]);

        let mut entry = Entry {
            handle: F4Handle::default(),
            ordinal: 1.0,
            view: F4ConnectionView { class_name: Some(scout), ..Default::default() },
            mission: Some(1),
        };
        // A free class remains available even at its bot quota. Naming no class repeats the last choice.
        assert_eq!(w.mission_class_has_room(1, "scout"), Some(true));
        assert_eq!(w.mission_class_has_room(1, "guard"), Some(false));
        assert_eq!(w.mission_class_has_room(1, "unknown"), None);
        assert!(request(&mut w, &mut entry, human, None, None), "his last class, at its bots' maximum");
        assert_eq!(entry.view.class_name, Some(scout));
        assert!(w.sim.store.character.get(human).unwrap().spawn.as_ref().unwrap().ready);
        withdraw(&mut w, human);
        // An ordinary spawn command, including from an older client, must pass the server's rule.
        assert!(!request(&mut w, &mut entry, human, Some(guard), None));
        assert_eq!(entry.view.class_name, Some(scout));
        // A class his team does not list is refused.
        let other = w.sim.strings.intern_str("other");
        assert!(!request(&mut w, &mut entry, human, Some(other), None));
        assert_eq!(entry.view.class_name, Some(scout));

        let credit = |w: &mut Root, delta| f4_tail::event_rules_mut(w).unwrap().credit_match_points(human, delta, false);
        credit(&mut w, 8);
        assert!(!request(&mut w, &mut entry, human, Some(guard), None), "the bot holds the only place");
        w.sim.store.unit.get_mut(body_guard).unwrap().alive = false;
        credit(&mut w, -1);
        assert!(!request(&mut w, &mut entry, human, Some(guard), None), "seven points, place free");
        credit(&mut w, 1);
        assert!(request(&mut w, &mut entry, human, Some(guard), None), "eight points, place free");
        assert_eq!(entry.view.class_name, Some(guard));

        // local_spawn_due reads the bound local_mission connection, not an earlier parked human.
        crate::battle::f4_connections::f4_connections_init_in(&mut w, 8);
        let parked = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 999.0, ready: false, ..Default::default() }),
            ..Default::default()
        });
        let local_human = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 2.0, ready: false, ..Default::default() }),
            ..Default::default()
        });
        assert!(parked.slot < local_human.slot);
        w.battle.connections.as_mut().unwrap().local_mission = Some(local_human);
        assert_eq!(w.local_spawn_due(100), Some(220));
        w.sim.store.character.get_mut(local_human).unwrap().spawn.as_mut().unwrap().timer = 0.0;
        assert_eq!(w.local_spawn_due(100), None);
    }

    #[test]
    fn command_walker_requests_require_a_live_friendly_post_with_points() {
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);
        let soldier = w.sim.strings.intern_str("soldier");
        let name = w.sim.strings.intern_str("transport-3");
        let r = w.sim.store.mobile_post.insert(MobilePost { name, team: 1., active: true, ..Default::default() });
        w.sim.store.spawning.teams = make_teams(8.);
        w.sim.store.spawning.teams[1].classes.push(SpawnClass { name: soldier, target: 1., hero: false });
        let human = w.sim.store.character.insert(Character {
            team: 1., human: true, spawn: Some(Spawn { timer: 0., ordinal: Some(-1.), ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.spawning.teams[1].characters.push(human);
        let mut player = Entry { handle: F4Handle::default(), ordinal: 1., view: Default::default(), mission: Some(1) };
        let mut choose = |w: &mut Root| request(w, &mut player, human, Some(soldier), Some(name));
        assert!(!choose(&mut w), "no authored points");
        let post = w.sim.store.mobile_post.get_mut(r).unwrap();
        post.ai.points.push([4., 0., -3., 5.]);
        post.ai.class_spawn_points = 1.;
        post.active = false;
        assert!(!choose(&mut w), "destroyed");
        let post = w.sim.store.mobile_post.get_mut(r).unwrap();
        post.active = true;
        post.team = 2.;
        assert!(!choose(&mut w), "other team");
        w.sim.store.mobile_post.get_mut(r).unwrap().team = 1.;
        assert!(choose(&mut w));
        assert_eq!(w.sim.store.character.get(human).unwrap().spawn.as_ref().unwrap().post, PostRef::MobilePost(r));
        w.sim.store.mobile_post.get_mut(r).unwrap().active = false;
        assert!(!choose(&mut w), "lost before the next pick");
    }

    #[test]
    fn space_transport_requests_require_a_landing_for_the_players_team_even_on_the_first_pick() {
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);
        let pilot = w.sim.strings.intern_str("pilot");
        let name = w.sim.strings.intern_str("space-transport-7");
        let r = w.sim.store.post.insert(Post {
            name, team: 1., active: false,
            ai: Some(PostAi { class_spawn_points: 1., class_spawn_world: vec![[1., 0., 3., 0.]], ..Default::default() }),
            ..Default::default()
        });
        f4_tail::bind_space_posts(&mut w.battle, vec![(7, r)]);
        w.sim.store.spawning.teams = make_teams(8.);
        w.sim.store.spawning.teams[1].classes.push(SpawnClass { name: pilot, target: 1., hero: false });
        let human = w.sim.store.character.insert(Character {
            team: 1., human: true, spawn: Some(Spawn { timer: 0., ordinal: Some(-1.), ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.spawning.teams[1].characters.push(human);
        let mut player = Entry { handle: F4Handle::default(), ordinal: 1., view: Default::default(), mission: Some(1) };
        let mut choose = |w: &mut Root| request(w, &mut player, human, Some(pilot), Some(name));
        assert!(!choose(&mut w));
        let post = w.sim.store.post.get_mut(r).unwrap();
        post.active = true;
        post.team = 2.;
        assert!(!choose(&mut w));
        w.sim.store.post.get_mut(r).unwrap().team = 1.;
        assert!(choose(&mut w));
        w.sim.store.post.get_mut(r).unwrap().active = false;
        assert!(!choose(&mut w));
        let spawn = w.sim.store.character.get(human).unwrap().spawn.as_ref().unwrap();
        assert_eq!(spawn.post, crate::battle::posts::post_ref(Some(SpawnPost::Post(r))));
    }

    /// A player who has chosen and waits for his wave may choose again, as
    /// often as he likes: the last choice he could deploy as is the one the
    /// wave takes, and the wave he waits for stays the same. A choice he could
    /// not deploy as leaves his earlier one standing.
    #[test]
    fn a_waiting_player_replaces_his_choice_until_the_wave_takes_him() {
        use crate::battle::{posts::post_ref, spawning::{self, queue_of}};
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);
        crate::battle::f4_connections::f4_connections_init_in(&mut w, 8);
        let [scout, guard, champion] = ["scout", "guard", "champion"].map(|name| w.sim.strings.intern_str(name));
        w.sim.store.spawning.teams = make_teams(8.0);
        w.sim.store.spawning.teams[1].classes = vec![
            SpawnClass { name: scout, target: 1.0, hero: false },
            SpawnClass { name: guard, target: 1.0, hero: false },
            SpawnClass { name: champion, target: 0.0, hero: true },
        ];
        let mut setup = TeamSetup::new(1);
        setup.classes = [("scout", None), ("guard", Some(1))]
            .map(|(name, max_units)| UnitClassSetup { class_name: name.into(), min_units: 1, points_to_unlock: 0, max_units })
            .to_vec();
        setup.classes[1].points_to_unlock = 8;
        let mut script = ScriptRules::with_goal_handles(ScriptChain::new("selection", Vec::new()), ScriptRulesConfig::strict(1), w.goal_handles()).unwrap();
        script.host_mut().setup.teams.insert(1, setup);
        f4_tail::install_rules_for_test(&mut w, RuleSet::EventDriven(EventDriven::new(script, 8, 8))).unwrap();
        // Two posts of his team, a fallen one of his team and the enemy's.
        let post = |w: &mut Root, name: &str, team: f64, active: bool| {
            let name = w.sim.strings.intern_str(name);
            let ai = Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[0.0; 4]] }), ..Default::default() });
            (name, SpawnPost::Post(w.sim.store.post.insert(Post { name, team, active, ai, ..Default::default() })))
        };
        let (gate, gate_post) = post(&mut w, "gate", 1.0, true);
        let (keep, keep_post) = post(&mut w, "keep", 1.0, true);
        let (fallen, _) = post(&mut w, "fallen", 1.0, false);
        let (far, far_post) = post(&mut w, "far", 2.0, true);

        let body_guard = w.sim.store.unit.insert(Unit { alive: true, class_name: guard, ..Default::default() });
        let bot_guard = w.sim.store.character.insert(Character { team: 1.0, unit: Some(body_guard), ..Default::default() });
        let human = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 0.0, ready: false, wave: Some(3.0), ordinal: Some(0.0), post: post_ref(Some(gate_post)) }),
            ..Default::default()
        });
        w.sim.store.spawning.teams[1].characters.extend([bot_guard, human]);
        queue_of(&mut w.sim.store.spawning, gate_post)[3] = 1.0;
        let entry = || Entry { handle: F4Handle::default(), ordinal: 1.0, view: F4ConnectionView { class_name: Some(scout), ..Default::default() }, mission: Some(1) };
        w.battle.connections.as_mut().unwrap().rows[human.slot as usize] = Some(entry());
        let mut entry = entry();

        let spawn = |w: &Root| { let c = w.sim.store.character.get(human).unwrap(); let s = c.spawn.as_ref().unwrap(); (c.class_name, s.ready, s.wave, s.post) };
        let at = |post: SpawnPost| post_ref(Some(post));
        assert!(request(&mut w, &mut entry, human, Some(scout), Some(gate)));
        assert_eq!(spawn(&w), (Some(scout), true, Some(3.0), at(gate_post)));

        // A class locked by points, then one at its maximum, is refused: the scout stands.
        assert!(!request(&mut w, &mut entry, human, Some(guard), None), "locked");
        let credit = |w: &mut Root, delta| f4_tail::event_rules_mut(w).unwrap().credit_match_points(human, delta, false);
        credit(&mut w, 8);
        assert!(!request(&mut w, &mut entry, human, Some(guard), None), "the bot holds the only guard");
        assert_eq!((spawn(&w), entry.view.class_name), ((Some(scout), true, Some(3.0), at(gate_post)), Some(scout)));
        // The place free, he changes to it; the wave he waits for stays.
        w.sim.store.unit.get_mut(body_guard).unwrap().alive = false;
        assert!(request(&mut w, &mut entry, human, Some(guard), None));
        assert_eq!((spawn(&w), entry.view.class_name), ((Some(guard), true, Some(3.0), at(gate_post)), Some(guard)));
        // His waiting choice holds no place: the class's count is of bodies, counted when one comes.
        assert_eq!(w.mission_class_has_room(1, "guard"), Some(true));

        // The hero, only while it is offered to him.
        w.battle.hero_award = Some(crate::battle::rules::hero_award::HeroAward::new(Default::default(), 1));
        assert!(!request(&mut w, &mut entry, human, Some(champion), None), "no offer");
        assert_eq!(spawn(&w).0, Some(guard));
        w.battle.hero_award.as_mut().unwrap().offer_for_test(1, human);
        assert!(request(&mut w, &mut entry, human, Some(champion), None), "the offer is his");
        assert_eq!(spawn(&w).0, Some(champion));
        assert_eq!(w.sim.store.character.get(human).unwrap().hero, Some(true));

        // A post the enemy holds, or one fallen, is refused with the class he named.
        assert!(!request(&mut w, &mut entry, human, Some(scout), Some(far)));
        assert!(!request(&mut w, &mut entry, human, Some(scout), Some(fallen)));
        assert_eq!(spawn(&w), (Some(champion), true, Some(3.0), at(gate_post)));
        // Another of his posts: his place in its queue moves with him, once.
        assert!(request(&mut w, &mut entry, human, Some(scout), Some(keep)));
        assert_eq!(spawn(&w), (Some(scout), true, Some(3.0), at(keep_post)));
        assert_eq!((queue_of(&mut w.sim.store.spawning, gate_post)[3], queue_of(&mut w.sim.store.spawning, keep_post)[3]), (0.0, 1.0));

        // Many changes: the last stands, one place is held, the wave is the same.
        for i in 0..200 {
            let (class, post) = if i % 2 == 0 { (guard, gate) } else { (scout, keep) };
            assert!(request(&mut w, &mut entry, human, Some(class), Some(post)));
        }
        assert_eq!(spawn(&w), (Some(scout), true, Some(3.0), at(keep_post)));
        assert_eq!((queue_of(&mut w.sim.store.spawning, gate_post)[3], queue_of(&mut w.sim.store.spawning, keep_post)[3]), (0.0, 1.0));
        assert_eq!(queue_of(&mut w.sim.store.spawning, far_post)[3], 0.0);

        // Back on the page he takes his choice back; choosing again readies him for the same wave.
        assert!(cancel(&mut w, human));
        assert!(!cancel(&mut w, human), "nothing more to take back");
        assert_eq!(spawn(&w), (Some(scout), false, Some(3.0), at(keep_post)));
        assert!(request(&mut w, &mut entry, human, Some(guard), Some(gate)));
        assert_eq!(spawn(&w), (Some(guard), true, Some(3.0), at(gate_post)));

        // A bot never chooses this way, nor a player with a body.
        assert!(!request(&mut w, &mut entry, bot_guard, Some(scout), None));
        assert!(!cancel(&mut w, bot_guard));
        let body = w.sim.store.unit.insert(Unit { alive: true, class_name: guard, ..Default::default() });
        w.sim.store.character.get_mut(human).unwrap().unit = Some(body);
        assert!(!request(&mut w, &mut entry, human, Some(scout), None));
        assert!(!cancel(&mut w, human));
        assert!(!spawning::chosen_human(w.sim.store.character.get(human).unwrap()));
    }

    /// The hero is a player's only while the battle offers it to him, whatever way he picks it (a first pick,
    /// a pick after taking his back, naming no class); when the offer ends after he picked it, he goes back
    /// to his earlier ordinary pick, never to the head of the list.
    #[test]
    fn the_hero_is_his_only_while_offered_and_an_ended_offer_returns_his_earlier_pick() {
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);
        crate::battle::f4_connections::f4_connections_init_in(&mut w, 8);
        let [scout, guard, champion] = ["scout", "guard", "champion"].map(|name| w.sim.strings.intern_str(name));
        w.sim.store.spawning.teams = make_teams(8.0);
        w.sim.store.spawning.teams[1].classes = vec![
            SpawnClass { name: scout, target: 1.0, hero: false },
            SpawnClass { name: guard, target: 1.0, hero: false },
            SpawnClass { name: champion, target: 0.0, hero: true },
        ];
        let mut setup = TeamSetup::new(1);
        setup.classes = ["scout", "guard"]
            .map(|name| UnitClassSetup { class_name: name.into(), min_units: 1, points_to_unlock: 0, max_units: None })
            .to_vec();
        let mut script = ScriptRules::with_goal_handles(ScriptChain::new("selection", Vec::new()), ScriptRulesConfig::strict(1), w.goal_handles()).unwrap();
        script.host_mut().setup.teams.insert(1, setup);
        f4_tail::install_rules_for_test(&mut w, RuleSet::EventDriven(EventDriven::new(script, 8, 8))).unwrap();
        w.sim.store.spawning.heroes = true;
        let human = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 0.0, ready: false, wave: Some(3.0), ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.spawning.characters.push(human);
        w.sim.store.spawning.teams[1].characters.push(human);
        let entry = || Entry { handle: F4Handle::default(), ordinal: 1.0, view: F4ConnectionView { class_name: Some(scout), ..Default::default() }, mission: Some(1) };
        w.battle.connections.as_mut().unwrap().rows[human.slot as usize] = Some(entry());
        let mut entry = entry();
        w.battle.hero_award = Some(crate::battle::rules::hero_award::HeroAward::new(Default::default(), 1));
        let pick = |w: &Root| { let c = w.sim.store.character.get(human).unwrap(); (c.class_name, c.spawn.as_ref().unwrap().ready) };

        // Not offered: a first pick of the hero is refused and changes nothing.
        assert!(!request(&mut w, &mut entry, human, Some(champion), None));
        assert_eq!(pick(&w), (None, false));
        assert!(request(&mut w, &mut entry, human, Some(scout), None));
        // Taken back, then the hero: refused too; the scout stays his, not ready.
        assert!(cancel(&mut w, human));
        assert!(!request(&mut w, &mut entry, human, Some(champion), None));
        assert_eq!(pick(&w), (Some(scout), false));
        // Naming no class when his last named one is a hero no longer his: the class he has.
        entry.view.class_name = Some(champion);
        assert!(request(&mut w, &mut entry, human, None, None));
        assert_eq!((pick(&w), entry.view.class_name), ((Some(scout), true), Some(scout)));

        // Offered: he picks the hero; the offer ends (declined here, or run out) before his wave.
        w.battle.hero_award.as_mut().unwrap().offer_for_test(1, human);
        assert!(request(&mut w, &mut entry, human, Some(champion), None));
        assert_eq!(pick(&w), (Some(champion), true));
        assert!(w.decline_hero_offer(0));
        crate::battle::rules::hero_award::advance(&mut w);
        assert_eq!(pick(&w), (Some(scout), true), "his earlier pick, still ready for his wave");
        assert_eq!(w.sim.store.character.get(human).unwrap().hero, Some(false));
    }

    #[test]
    fn mission_requests_and_choices_stop_at_zero_finite_tickets_but_allow_positive_and_unlimited() {
        let mut w = crate::battle::script::tests::synthetic_world();
        crate::battle::script::tests::prepare_mission_tail(&mut w);
        crate::battle::f4_connections::f4_connections_init_in(&mut w, 8);
        let scout = w.sim.strings.intern_str("scout");
        w.sim.store.spawning.teams = make_teams(8.0);
        w.sim.store.spawning.teams[1].classes.push(SpawnClass { name: scout, target: 1.0, hero: false });
        let body = w.sim.store.unit.insert(Unit { alive: true, team: 1.0, class_name: scout, ..Default::default() });
        let ally = w.sim.store.character.insert(Character { team: 1.0, unit: Some(body), ..Default::default() });
        let human = w.sim.store.character.insert(Character {
            team: 1.0,
            human: true,
            spawn: Some(Spawn { timer: 0.0, ready: false, ..Default::default() }),
            ..Default::default()
        });
        w.sim.store.spawning.teams[1].characters.extend([ally, human]);
        let entry = || Entry {
            handle: F4Handle::default(),
            ordinal: 1.0,
            view: F4ConnectionView { class_name: Some(scout), ..Default::default() },
            mission: Some(1),
        };
        w.battle.connections.as_mut().unwrap().rows[human.slot as usize] = Some(entry());
        w.battle.connections.as_mut().unwrap().local_mission = Some(human);
        let mut entry = entry();

        // Finite zero tickets (including the tick before OnTicketCountChange sets battle.over):
        // both deployment prompt and spawn request are refused.
        w.sim.store.battle.reinforcements.set(1.0, 0.0);
        assert!(w.mission_deployment_choice().is_none());
        assert!(!request(&mut w, &mut entry, human, Some(scout), None));
        assert!(!w.sim.store.character.get(human).unwrap().spawn.as_ref().unwrap().ready);

        // One remaining ticket with a living ally still accepts human requests (preserving #77).
        w.sim.store.battle.reinforcements.set(1.0, 1.0);
        assert!(w.mission_deployment_choice().is_some());
        assert!(request(&mut w, &mut entry, human, Some(scout), None));
        withdraw(&mut w, human);

        // Unlimited reinforcements (-1.0) remain unrestricted.
        w.sim.store.battle.reinforcements.set(1.0, -1.0);
        assert!(w.mission_deployment_choice().is_some());
        assert!(request(&mut w, &mut entry, human, Some(scout), None));
    }
}
