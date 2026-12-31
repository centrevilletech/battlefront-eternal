//! Events and world operations for an authority-side rules handler.

use super::RulesWorld;
use super::awards::{tally_of, Credit, Destroyed, MedalCareer, PersonalScore, PlayerTally, SystemTransition};
pub use super::objects::{MissionObjects, NamedObject, ObjectProperty, ObjectState, RuleError, RuleResult};
use crate::battle::spawning::TEAM_COUNT;
use crate::gen::{Character, F3UnitKey, F4Handle, MobilePost, Post, SpawnPost, Store, Vehicle};
use crate::store::{Ref, StrId};

/// A class a script has requested for one deployment. The hero is a
/// prepared soldier outside the ordinary wave and award rosters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptClass {
    Ordinary(usize),
    Hero(StrId),
}

#[derive(Clone, Copy, Debug)]
struct ScriptPick {
    who: Ref<Character>,
    team: usize,
    class: Option<ScriptClass>,
}

/// A mission can name an admitted flyer's spawner, or pass the exact
/// vehicle life supplied to a boarding or landing callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlyerTarget<'a> {
    Pad(&'a str),
    Life { slot: u32, generation: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FlyerCommand {
    /// The pad's interval in seconds, independent of any particular craft life.
    SpawnTime(f64),
    InitAsLanded,
    TakeOff,
    Land,
}

/// A placed live object or one life of a vehicle occupying a fleet slot.
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectHandle {
    Prop(F4Handle),
    /// Indestructible door, addressed by placement within the current battle.
    Door(u32),
    /// A Capture the Flag flag, addressed by its index within the current battle.
    Flag(u32),
    Post(SpawnPost),
    Vehicle { vehicle: Ref<Vehicle>, life: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A dynamically spawned flyer has a fleet life rather than a named placement.
    MissionFlyerKilled { slot: usize, generation: u32, team: i32, kind: Destroyed, credit: Credit },
    MissionSoldierKilled { victim: Ref<Character>, victim_team: i32, human: bool, hero: bool, credit: Option<Credit>, death: crate::units::infantry::contact::DeathRecord },
    MissionObject { object: ObjectHandle, transition: SystemTransition, team: i32, kind: Destroyed, credit: Option<Credit>, absorbed: f64 },
    UnitKilled {
        unit: F3UnitKey,
        victim: Option<Ref<Character>>,
        victim_team: f64,
        killer: Option<Ref<Character>>,
        killer_team: Option<f64>,
        relation: f64,
    },
    ObjectKilled { object: ObjectHandle, killer: Option<Ref<Character>> },
    TicketsChanged { team: f64, count: u32 },
    TeamPointsChanged { team: f64, points: u32 },
    PostCaptured { post: Ref<Post>, team: f64 },
    PostNeutralized { post: Ref<Post>, from: f64 },
    PostLost { post: Ref<Post>, from: f64 },
    PostRespawned { post: Ref<Post> },
    MobilePostOwner { post: Ref<MobilePost>, from: f64, to: f64 },
    MobilePostLost { post: Ref<MobilePost>, from: f64 },
    TimerElapsed { timer: StrId },
    /// A character walked into a region a script watches (the battle's region index).
    RegionEntered { region: u32, character: Ref<Character> },
    RegionLeft { region: u32, character: Ref<Character> },
    /// A flag of the battle (its index) was taken, dropped or sent home.
    FlagChanged { flag: u32, change: FlagChange },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FlagChange {
    PickedUp(Ref<Character>),
    Dropped(Ref<Character>),
    Reset,
}

/// Events in producer order. The producer and consumer each keep a buffer
/// reserved at admission, so events raised during a callback go to the next
/// batch even when the callback causes a synchronous death.
pub struct EventQueue {
    events: Vec<Event>,
    // Sorted placement keys point into this batch. Kill and respawn close a damage interval.
    damage: Vec<((u8, u32, u32), usize)>,
    limit: usize,
    dropped: u32,
    expired_without_delivery: Vec<StrId>,
    mission: bool,
    #[cfg(test)]
    tolerate_overflow: bool,
}

impl EventQueue {
    pub fn new(limit: usize) -> Self {
        Self { events: Vec::with_capacity(limit), damage: Vec::new(), limit, dropped: 0, expired_without_delivery: Vec::new(), mission: false, #[cfg(test)] tolerate_overflow: false }
    }

    /// Overflow keeps the prefix in order and is visible to the consumer.
    pub fn push(&mut self, event: Event) -> bool {
        if let Event::MissionObject { object, transition, absorbed, .. } = &event {
            let key = super::objects::key(object);
            let pos = self.damage.binary_search_by_key(&key, |&(key, _)| key);
            match (transition, pos) {
                (SystemTransition::Damage, Ok(i)) => {
                    let index = self.damage[i].1;
                    if let Event::MissionObject { object: previous, absorbed: total, .. } = &mut self.events[index] {
                        if previous == object {
                            *total += absorbed;
                            return true;
                        }
                    }
                    if self.events.len() < self.limit { self.damage[i].1 = self.events.len(); }
                }
                (SystemTransition::Damage, Err(i)) if self.events.len() < self.limit => {
                    self.damage.insert(i, (key, self.events.len()));
                }
                (_, Ok(i)) => { self.damage.remove(i); }
                _ => {}
            }
        }
        if self.events.len() < self.limit {
            self.events.push(event);
            true
        } else {
            self.dropped = self.dropped.saturating_add(1);
            #[cfg(any(debug_assertions, test))]
            {
                #[cfg(test)]
                let defect = !self.tolerate_overflow;
                #[cfg(not(test))]
                let defect = true;
                assert!(self.mission || !defect, "admitted battle rules event capacity exceeded");
            }
            false
        }
    }

    pub(crate) fn digest_into(&self,h:&mut super::super::script::state::MissionDigest) {
        h.field(&(self.limit,self.overflowed(),self.mission,&self.events));
        if self.overflowed() { h.field(&(self.dropped, &self.expired_without_delivery)); }
    }

    pub fn mission_events(&self) -> bool { self.mission }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn overflowed(&self) -> bool {
        self.dropped != 0
    }

    pub(crate) fn dropped(&self) -> u32 { self.dropped }

    pub(crate) fn expired_without_delivery(&self) -> &[StrId] { &self.expired_without_delivery }

    fn clear(&mut self) {
        self.events.clear();
        self.damage.clear();
        self.dropped = 0;
        self.expired_without_delivery.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reinforcements {
    Finite(u32),
    Unlimited,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Winner(f64),
    Loser(f64),
    Draw,
}

/// The operations a mode may perform during its rules slot.
pub trait RuleActions {
    /// Applied commands and refusals at the command limit in this rules tick.
    fn command_usage(&self) -> (usize, u32) { (0, 0) }
    fn award(&mut self, _credit: Credit, _delta: i32) -> RuleResult<u32> { Err(RuleError::NotAvailable) }
    fn score(&self, team: f64) -> Option<u32>;
    fn committed_outcome(&self) -> Option<Outcome> { None }
    fn target_winner(&self) -> Option<f64> { None }
    fn rearm_score_target(&mut self) {}
    fn set_score(&mut self, team: f64, score: u32) -> bool { self.set_team_points(team, score).is_ok() }
    fn team_points(&self, team: f64) -> RuleResult<u32> { self.score(team).ok_or(RuleError::InvalidValue) }
    fn set_team_points(&mut self, _team: f64, _points: u32) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn add_team_points(&mut self, _team: f64, _delta: i32) -> RuleResult<u32> { Err(RuleError::NotAvailable) }
    /// Apply one scripted team change and credit its recipient in the same transaction.
    fn add_scored_team_points(&mut self, team: f64, delta: i32, _scorer: Ref<Character>) -> RuleResult<u32> {
        self.add_team_points(team, delta)
    }
    fn score_limit(&self) -> Option<u32> { None }
    fn battle_time(&self) -> RuleResult<f64> { Err(RuleError::NotAvailable) }
    fn reinforcements(&self, _team: f64) -> RuleResult<Reinforcements> { Err(RuleError::NotAvailable) }
    fn set_reinforcements(&mut self, _team: f64, _count: Reinforcements) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn add_reinforcements(&mut self, _team: f64, _delta: i32) -> RuleResult<Reinforcements> { Err(RuleError::NotAvailable) }
    fn end_battle(&mut self, winner: f64) -> bool { self.finish(Outcome::Winner(winner)).is_ok() }
    fn finish(&mut self, _outcome: Outcome) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn character_team(&self, _character: Ref<Character>) -> RuleResult<f64> { Err(RuleError::NotAvailable) }
    /// The team's characters with a living body, heroes among them.
    fn team_alive(&self, _team: f64) -> RuleResult<u32> { Err(RuleError::NotAvailable) }
    /// A claim with no living body still occupies a reinforcement slot.
    fn hero_reserved(&mut self, _team: usize) -> bool { false }
    /// Total characters registered on `team` (alive or awaiting spawn).
    fn team_size(&self, _team: f64) -> RuleResult<u32> { Err(RuleError::NotAvailable) }
    /// Zero-based `index`-th character on `team`.
    fn team_member(&self, _team: f64, _index: u32) -> RuleResult<Ref<Character>> { Err(RuleError::NotAvailable) }
    fn character_class(&self, _character: Ref<Character>) -> RuleResult<StrId> { Err(RuleError::NotAvailable) }
    fn character_is_human(&self, _character: Ref<Character>) -> RuleResult<bool> { Err(RuleError::NotAvailable) }
    /// The vehicle `character` currently occupies, or `Ok(None)` when on foot.
    fn character_vehicle(&self, _character: Ref<Character>) -> RuleResult<Option<ObjectHandle>> { Err(RuleError::NotAvailable) }
    fn character_unit(&self, _who: Ref<Character>) -> Option<F3UnitKey> { None }
    fn set_unit_ai_damage_threshold(&mut self, _key: F3UnitKey, _fraction: f64) -> RuleResult<()> {
        Err(RuleError::NotAvailable)
    }
    fn set_unit_health(&mut self, _key: F3UnitKey, _property: ObjectProperty) -> RuleResult<()> {
        Err(RuleError::NotAvailable)
    }
    fn select_character_class(&mut self, _who: Ref<Character>, _class: Option<ScriptClass>) -> RuleResult<bool> {
        Err(RuleError::NotAvailable)
    }
    fn spawn_scripted(&mut self, _who: Ref<Character>, _point: [f64; 4]) -> RuleResult<bool> { Err(RuleError::NotAvailable) }
    fn pilot_craft(&mut self, _who: Ref<Character>) -> Option<(u32, u32, bool)> { None }
    fn craft_class(&mut self, _slot: u32, _generation: u32) -> Option<&str> { None }
    fn command_flyer(&mut self, _target: FlyerTarget<'_>, _command: FlyerCommand) -> RuleResult<()> {
        Err(RuleError::NotAvailable)
    }
    /// The class name string id of a vehicle hull.
    fn vehicle_class_name(&self, _vehicle: Ref<Vehicle>) -> RuleResult<StrId> { Err(RuleError::NotAvailable) }
    fn text(&mut self, _id: StrId) -> RuleResult<&[u16]> { Err(RuleError::NotAvailable) }
    fn find_object(&mut self, _name: &str) -> RuleResult<ObjectHandle> { Err(RuleError::NotAvailable) }
    fn command_post(&mut self, _object: &ObjectHandle) -> Option<Ref<Post>> { None }
    fn object_name(&self, _object: &ObjectHandle) -> RuleResult<&str> { Err(RuleError::NotAvailable) }
    fn object_class(&self, _object: &ObjectHandle) -> RuleResult<&str> { Err(RuleError::NotAvailable) }
    fn object_state(&mut self, _object: &ObjectHandle) -> RuleResult<ObjectState> { Err(RuleError::NotAvailable) }
    fn object_team(&mut self, object: &ObjectHandle) -> RuleResult<f64> {
        self.object_state(object)?.team.ok_or(RuleError::NotAvailable)
    }
    fn object_health(&mut self, object: &ObjectHandle) -> RuleResult<(f64, f64)> {
        self.object_state(object)?.health.ok_or(RuleError::NotAvailable)
    }
    fn object_alive(&mut self, object: &ObjectHandle) -> RuleResult<bool> { Ok(self.object_state(object)?.alive) }
    fn object_shields(&mut self, _object: &ObjectHandle) -> RuleResult<(f64, f64, f64)> { Err(RuleError::NotAvailable) }
    fn add_landing_region(&mut self, _name: &str) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    /// A post's current capture area, selected by the mission from the map's regions.
    fn set_capture_region(&mut self, _object: &ObjectHandle, _name: &str) -> RuleResult<()> {
        Err(RuleError::NotAvailable)
    }
    fn set_spawn_path(&mut self, _object: &ObjectHandle, _points: &[[f64; 4]]) -> RuleResult<()> {
        Err(RuleError::NotAvailable)
    }
    /// AddDeathRegion (`add`) or RemoveRegion: a 2005 mission script's deadly regions.
    fn script_death_region(&mut self, _name: &str, _add: bool) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn set_passage_barrier(&mut self, _name: &str, _enabled: bool) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn set_planning_arcs(&mut self, _name: &str, _blocked: bool) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn set_flyer_path(&mut self, _name: &str, _enabled: bool) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    /// A mission's call on a world animation group by name.
    fn animation(&mut self, _name: &str, _call: crate::battle::ground_anims::AnimationCall) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn lock_named_doors(&mut self, name: &str, locked: bool) -> RuleResult<()> {
        let object = self.find_object(name)?;
        self.set_property(&object, ObjectProperty::Locked(locked))
    }
    fn set_property(&mut self, _object: &ObjectHandle, _property: ObjectProperty) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn set_health(&mut self, object: &ObjectHandle, value: f64) -> RuleResult<()> {
        self.set_property(object, ObjectProperty::Health(value))
    }
    fn kill_object(&mut self, object: &ObjectHandle) -> RuleResult<()> { self.set_health(object, 0.0) }
    fn respawn_object(&mut self, _object: &ObjectHandle) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    fn set_building_health(&mut self, object: &F4Handle, health: f64) -> bool {
        self.set_health(&ObjectHandle::Prop(object.clone()), health).is_ok()
    }
    fn start_timer(&mut self, timer: StrId, seconds: f64) -> bool;
    fn stop_timer(&mut self, _timer: StrId) -> bool { false }
    /// The battle's flags and watchable regions (Capture the Flag).
    fn ctf(&self) -> Option<&crate::battle::ctf::Ctf> { None }
    fn ctf_mut(&mut self) -> Option<&mut crate::battle::ctf::Ctf> { None }
    /// Send a flag home now, raising its reset for the next delivery.
    fn reset_flag(&mut self, _flag: u32) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    /// Credit one character's own score without touching his team's.
    fn award_personal(&mut self, _character: Ref<Character>, _points: i32) -> RuleResult<()> { Err(RuleError::NotAvailable) }
    /// Count a flag one character captured (the boards' flags column).
    fn count_flag_capture(&mut self, _character: Ref<Character>) -> RuleResult<()> { Err(RuleError::NotAvailable) }
}

/// The game's personal awards for a flag taken and a flag captured, as its
/// own points table gives them.
pub const FLAG_PICKUP_POINTS: i32 = 1;
pub const FLAG_CAPTURE_POINTS: i32 = 10;

/// A mode receives one batch per active tick, even when it is empty.
pub trait EventRules {
    fn script(&self) -> Option<&crate::battle::script::ScriptRules> { None }
    fn script_mut(&mut self) -> Option<&mut crate::battle::script::ScriptRules> { None }
    fn reserve_delivery(&mut self, _batch: usize, _commands: usize) -> Option<()> { Some(()) }
    fn tick(&mut self, dt: f64, events: &EventQueue, actions: &mut dyn RuleActions);
    /// The mission's goal table for the bots. Rules that return one when they
    /// are installed get the goal bots for their whole installation; the bots
    /// read it after each tick, and a later `None` reads as an empty table.
    fn ai_goals(&self) -> Option<&dyn crate::ai::goals::GoalTable> { None }

}

#[derive(Debug)]
struct Timer {
    name: StrId,
    remaining_ticks: f64,
}

/// Maximum native events between delivery slots. Commands run after a swap,
/// so the next batch also has room for their mutations and due timers.
#[derive(Clone, Copy, Default)]
pub struct BattleCapacity {
    pub registry: usize,
    pub victims: usize,
    pub buildings: usize,
    pub posts: usize,
}

impl BattleCapacity {
    fn event_limit(self, commands: usize, timers: usize) -> Option<usize> {
        // Reserve a death per body/hull, another life per spawn/repairer,
        // a building death and regeneration, and one change per post.
        self.victims.max(self.registry).checked_add(self.registry)?
            .checked_add(self.buildings.checked_mul(2)?)?.checked_add(self.posts)?
            .checked_add(commands)?.checked_add(timers)
    }
}

/// Last-applied medal arsenal state for one tally slot so `medal_arsenals` recomputes only on change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MedalApplied {
    pub body: Ref<crate::gen::Unit>,
    pub generation: f64,
    pub class: crate::store::DefId,
    pub bonus: u16,
}

/// Retained, simulation-only mode state.
pub struct EventDriven {
    handler: Box<dyn EventRules>,
    batch: EventQueue,
    observed: Option<Vec<Event>>,
    pub(super) prepared: bool,
    scores: [u32; TEAM_COUNT],
    target_winner: Option<f64>,
    personal: Vec<PersonalScore>,
    /// What the boards count beside the points. Kept apart from the mission's digest: nothing
    /// in the battle reads it back.
    pub(crate) tallies: Vec<PlayerTally>,
    /// Pre-sized scratch and last-applied arsenal state per tally row so the per-tick medal hooks
    /// never allocate and only recompute arsenals when a tally's bonus or soldier life/class changes.
    pub(crate) medal_want: Vec<crate::store::DefId>,
    pub(crate) medal_rearmed: Vec<Ref<crate::gen::Unit>>,
    pub(crate) medal_kept: Vec<Option<crate::gen::Weapon>>,
    pub(crate) medal_applied: Vec<Option<MedalApplied>>,
    /// How medals give their bonus in this battle, and the rules ticks run (medal times).
    career: MedalCareer,
    pub(crate) disable_award_weapons: bool,
    ticks: u32,
    pub(crate) waves: Option<crate::battle::spawning::mission::Waves>,
    // Scratch valid only during one rules tick. No selection can survive
    // a disconnect, a team reassignment or the next wave.
    script_picks: Vec<ScriptPick>,
    timers: Vec<Timer>,
    timer_limit: usize,
    command_limit: usize,
    score_limit: Option<u32>,
    objects: MissionObjects,
    /// The goal bots of these rules, installed with them.
    bots: Option<Box<crate::ai::goals::GoalController>>,
    unassigned_inputs: Option<Box<crate::ai::goals::SoldierInputs>>,
    /// The battle's flags and watchable regions, when its map has flags.
    ctf: Option<Box<crate::battle::ctf::Ctf>>,
}

fn record_personal(rows: &mut Vec<PersonalScore>, index: Option<usize>, who: Ref<Character>, delta: i32) {
    if let Some(i) = index {
        let row = &mut rows[i];
        if row.character != who { *row = PersonalScore { character: who, points: 0 }; }
        row.points = row.points.saturating_add(delta);
    } else {
        rows.push(PersonalScore { character: who, points: delta });
    }
}

impl EventDriven {
    pub fn new(handler: impl EventRules + 'static, command_limit: usize, timer_limit: usize) -> Self {
        Self::from_handler(Box::new(handler), command_limit, timer_limit)
    }

    pub(crate) fn from_handler(handler: Box<dyn EventRules>, command_limit: usize, timer_limit: usize) -> Self {
        Self {
            handler,
            batch: EventQueue::new(0),
            observed: None,
            prepared: false,
            scores: Default::default(),
            target_winner: None,
            personal: Vec::new(),
            tallies: Vec::new(),
            medal_want: Vec::new(),
            medal_rearmed: Vec::new(),
            medal_kept: Vec::new(),
            medal_applied: Vec::new(),
            career: MedalCareer::Network,
            disable_award_weapons: false,
            ticks: 0,
            waves: None,
            script_picks: Vec::new(),
            timers: Vec::new(),
            timer_limit,
            command_limit,
            score_limit: None,
            objects: MissionObjects::default(),
            bots: None,
            ctf: None,
            unassigned_inputs: None,
        }
    }

    pub(crate) fn digest_into(&self, h: &mut super::super::script::state::MissionDigest) {
        h.field(&(self.prepared,self.command_limit,self.timer_limit,self.score_limit));
        h.field(&(&self.scores,self.target_winner,&self.personal,&self.timers,&self.waves));
        if let Some(ctf) = &self.ctf { ctf.digest_into(h); }
        self.batch.digest_into(h);
    }

    pub fn ai_goals(&self) -> Option<&dyn crate::ai::goals::GoalTable> { self.handler.ai_goals() }

    pub(crate) fn observe_transitions(&mut self) {
        if self.observed.is_none() {
            self.observed = Some(Vec::with_capacity(self.batch.limit));
        }
    }

    /// Mission transitions delivered in the last rules tick, in authority order.
    pub fn observed_transitions(&self) -> &[Event] {
        self.observed.as_deref().unwrap_or_default()
    }

    pub fn team_points(&self) -> &[u32; TEAM_COUNT] { &self.scores }
    pub fn score_limit(&self) -> Option<u32> { self.score_limit }
    pub fn personal_points(&self) -> &[PersonalScore] { &self.personal }
    /// Sets `who`'s points (for tests: a class locked by points).
    pub(crate) fn set_personal_points(&mut self, who: Ref<Character>, points: i32) {
        match self.personal.iter_mut().find(|row| row.character == who) {
            Some(row) => row.points = points,
            None => self.personal.push(PersonalScore { character: who, points }),
        }
    }
    /// Each player's flags captured, hero points and medals (none until he has one).
    pub fn player_tallies(&self) -> &[PlayerTally] { &self.tallies }
    pub(crate) fn reset_personal_points(&mut self, who: Ref<Character>) {
        self.personal.retain(|row| row.character != who);
    }

    pub(crate) fn deployments(&mut self) -> Option<(&mut super::super::spawning::mission::Waves, &[PersonalScore])> {
        Some((self.waves.as_mut()?, &self.personal))
    }

    pub(crate) fn credit_match_points(&mut self, who: Ref<Character>, delta: i32, hero: bool) {
        let index = self.personal.iter().position(|p| p.character.slot == who.slot);
        if index.is_some() || self.personal.len() < self.personal.capacity() {
            record_personal(&mut self.personal, index, who, delta);
            if hero {
                let tally = tally_of(&mut self.tallies, who);
                tally.hero_points = tally.hero_points.saturating_add(delta);
            }
        }
    }

    /// Points a person scored outside the rules' own awards count toward his medals for points.
    pub fn credit_life_points(&mut self, who: Ref<Character>, delta: i32) {
        let (ticks, career) = (self.ticks, self.career);
        tally_of(&mut self.tallies, who).score(delta, ticks, &career);
    }

    /// How this battle's medals give their bonus (a network battle, or the Instant Action
    /// player's career).
    pub fn medal_career(&self) -> MedalCareer { self.career }
    pub fn set_medal_career(&mut self, career: MedalCareer) { self.career = career; }
    /// Configure whether medal award weapons are suppressed in this battle.
    pub fn set_award_weapons_disabled(&mut self, disable_weapons: bool) {
        self.disable_award_weapons = disable_weapons;
    }
    pub fn award_weapons_disabled(&self) -> bool { self.disable_award_weapons }

    /// Recompute every tally row's held-bonus bitmask from its current progress and career.
    pub fn refresh_medal_bonuses(&mut self) {
        let career = self.career;
        for tally in &mut self.tallies {
            tally.bonus = tally.bonuses(&career);
        }
    }

    /// A person's kill counts toward `medal` (the killing weapon's): `soldier` a soldier's
    /// death (else a vehicle's), `critical` by a critical hit, `kind` the victim's kind (0 to 2
    /// soldiers, 3 vehicles). A vehicle taken from its driver passes `taken`.
    pub(crate) fn credit_medal(&mut self, who: Ref<Character>, medal: usize, soldier: bool, critical: bool, kind: u8, taken: bool) {
        let Some(rule) = super::awards::MEDAL_RULES.get(medal) else { return };
        let counts = !rule.points && rule.taken == taken && (!rule.soldiers || soldier) && (!rule.critical || critical)
            && kind < 8 && rule.kinds & 1 << kind != 0;
        if counts {
            let (ticks, career) = (self.ticks, self.career);
            tally_of(&mut self.tallies, who).count(medal, 1, ticks, &career);
        }
    }
    /// Armed native deadlines in insertion order, with remaining time in 60 Hz ticks.
    pub fn running_timers(&self) -> impl Iterator<Item=(StrId,f64)> + '_ {
        self.timers.iter().map(|timer| (timer.name,timer.remaining_ticks))
    }
    pub fn named_objects(&self) -> &MissionObjects { &self.objects }

    pub(crate) fn bind_section(&mut self, name: &str, pair: [F4Handle; 2]) -> bool {
        self.objects.bind_section(name, pair)
    }


    pub fn with_mission(mut self, objects: MissionObjects, score_limit: Option<u32>) -> Self {
        self.admit_objects(objects, score_limit);
        self
    }

    /// The flags and regions admitted with the mission's map.
    pub(crate) fn admit_ctf(&mut self, ctf: Option<Box<crate::battle::ctf::Ctf>>) {
        self.ctf = ctf;
    }
    pub fn ctf(&self) -> Option<&crate::battle::ctf::Ctf> { self.ctf.as_deref() }
    pub(crate) fn ctf_mut(&mut self) -> Option<&mut crate::battle::ctf::Ctf> { self.ctf.as_deref_mut() }

    pub(crate) fn admit_objects(&mut self, objects: MissionObjects, score_limit: Option<u32>) {
        self.objects = objects;
        self.score_limit = score_limit;
    }

    /// The ticks until the mission may give a Character who waits for one a
    /// body, zero once it may; none for one who waits for nothing.
    pub fn deploys_in(&self, s: &Store, c: &Character) -> Option<u32> {
        self.waves.as_ref()?.opens_in(s, c)
    }

    /// Whether a team may have one more alive of a class of its roster.
    pub fn specialists(&self, s: &Store, team: usize) -> crate::battle::spawning::Specialists {
        self.waves.as_ref().map_or_else(Default::default, |waves| waves.specialists(s, team))
    }

    pub fn has_room(&self, s: &Store, team: usize, class: StrId) -> bool {
        self.waves.as_ref().is_none_or(|waves| waves.has_room(s, team, class))
    }

    pub fn mission(&self) -> Option<(&crate::battle::script::ScriptRules, &[PersonalScore])> {
        Some((self.handler.script()?, &self.personal))
    }

    pub(crate) fn mission_mut(&mut self) -> Option<&mut crate::battle::script::ScriptRules> {
        self.handler.script_mut()
    }

    /// Reserve both buffers at admission and give the producer to the world.
    pub fn prepare(&mut self, capacity: BattleCapacity) -> Option<EventQueue> {
        let mission = self.handler.script().is_some();
        let mut limit = capacity.event_limit(self.command_limit, self.timer_limit)?;
        if mission {
            // A damage interval in addition to each admitted object's death/repair events.
            limit = limit.checked_add(capacity.registry.max(capacity.victims))?
                .checked_add(capacity.buildings)?.checked_add(capacity.posts)?;
        }
        if let Some(rules) = self.handler.script() {
            let host = rules.host();
            self.waves = Some(crate::battle::spawning::mission::Waves::hosted(host.setup.spawn_wave_delay.unwrap_or(10.0),
                host.setup.spawn_slot_delay.unwrap_or(0.25), host.config.network, host.config.network_wave_seconds, &host.setup.teams));
        }
        let roster = capacity.victims.max(capacity.registry).max(256);
        if mission {
            self.handler.reserve_delivery(limit, self.command_limit)?;
            self.personal.try_reserve_exact(roster).ok()?;
            // A post-load callback can also look up SelectCharacterClass dynamically.
            self.script_picks.try_reserve_exact(roster).ok()?;
        }
        self.tallies.try_reserve_exact(roster).ok()?;
        self.medal_rearmed.try_reserve_exact(roster).ok()?;
        self.medal_applied.try_reserve_exact(roster).ok()?;
        self.medal_want.try_reserve_exact(16).ok()?;
        self.medal_kept.try_reserve_exact(16).ok()?;
        let reserve = || {
            let mut queue = EventQueue::new(0);
            queue.events.try_reserve_exact(limit).ok()?;
            if mission {
                queue.damage.try_reserve_exact(limit).ok()?;
                queue.expired_without_delivery.try_reserve_exact(self.timer_limit).ok()?;
            }
            queue.limit = limit;
            queue.mission = mission;
            Some(queue)
        };
        self.timers.try_reserve_exact(self.timer_limit).ok()?;
        let producer = reserve()?;
        self.batch = reserve()?;
        self.prepared = true;
        if self.handler.ai_goals().is_some() {
            self.bots = Some(Box::default());
        }
        Some(producer)
    }

    pub(crate) fn prepare_unassigned_inputs(&mut self, characters: usize, epoch: u32) -> Option<()> {
        let mut inputs = Box::<crate::ai::goals::SoldierInputs>::default();
        inputs.reserve(characters)?;
        inputs.epoch = epoch;
        self.unassigned_inputs = Some(inputs);
        Some(())
    }

    pub(crate) fn soldier_inputs(&mut self) -> Option<&mut crate::ai::goals::SoldierInputs> {
        match &mut self.bots {
            Some(bots) => Some(&mut bots.soldiers),
            None => self.unassigned_inputs.as_deref_mut(),
        }
    }


    pub(crate) fn has_goal_bots(&self) -> bool { self.bots.is_some() }

    /// The goal bots, when these rules have a goal table.
    pub(crate) fn goal_bots(&mut self) -> Option<&mut crate::ai::goals::GoalController> { self.bots.as_deref_mut() }
    /// The goal bots to look at, for tools.
    pub(crate) fn goal_bots_view(&self) -> Option<&crate::ai::goals::GoalController> { self.bots.as_deref() }
    pub(crate) fn take_goal_bots(&mut self) -> Option<Box<crate::ai::goals::GoalController>> { self.bots.take() }
    pub(crate) fn restore_goal_bots(&mut self, bots: Box<crate::ai::goals::GoalController>) { self.bots = Some(bots); }
    pub(crate) fn accepts_goal_handles(&self, handles: &crate::ai::goals::GoalHandles) -> bool {
        self.handler.ai_goals().is_none_or(|table| table.handles().is_some_and(|h| h.same_world(handles)))
    }

    #[cfg(test)]
    pub(crate) fn force_overflow(&mut self, producer: &mut EventQueue, limit: usize) {
        for queue in [&mut self.batch, producer] {
            queue.limit = limit;
            queue.tolerate_overflow = true;
        }
    }

    pub(super) fn tick<W: RulesWorld + ?Sized>(&mut self, s: &mut Store, dt: f64, active: bool, world: &mut W) {
        let Some(pending) = world.rule_events() else { return };
        if active {
            self.timers.retain_mut(|timer| {
                timer.remaining_ticks -= dt * 60.0;
                if timer.remaining_ticks <= 0.0 {
                    let delivered = pending.push(Event::TimerElapsed { timer: timer.name });
                    if !delivered && pending.mission {
                        // The native timer still expires. Keep its identity for the script timer mirror.
                        pending.expired_without_delivery.push(timer.name);
                    }
                    !delivered && !pending.mission
                } else {
                    true
                }
            });
        }
        std::mem::swap(&mut self.batch, pending);
        if active {
            self.ticks = self.ticks.saturating_add(1);
            self.script_picks.clear();
            let mut actions = Actions {
                script_picks: &mut self.script_picks,
                waves: self.waves.as_mut(),
                s,
                world,
                scores: &mut self.scores,
                target_winner: &mut self.target_winner,
                personal: &mut self.personal,
                tallies: &mut self.tallies,
                career: self.career,
                ticks: self.ticks,
                score_limit: self.score_limit,
                command_limit: self.command_limit,
                commands_used: 0,
                commands_refused: 0,
                objects: &self.objects,
                timers: &mut self.timers,
                timer_limit: self.timer_limit,
                ctf: self.ctf.as_deref_mut(),
            };
            for event in self.batch.events() {
                match event {
                    Event::FlagChanged { change: FlagChange::PickedUp(character), .. } => {
                        let _ = actions.award_personal(*character, FLAG_PICKUP_POINTS);
                    }
                    // A life's progress toward medals ends with it, and a held bonus past its grace.
                    Event::MissionSoldierKilled { victim, human: true, .. } => {
                        if let Some(tally) = actions.tallies.iter_mut().find(|t| t.character == *victim) {
                            tally.death(self.ticks, &self.career);
                        }
                    }
                    _ => {}
                }
            }
            #[cfg(test)]
            crate::ai::owned::tests::rules_handler(||self.handler.tick(dt,&self.batch,&mut actions));
            #[cfg(not(test))]
            self.handler.tick(dt,&self.batch,&mut actions);
            // A bonus is a person's: a bot's row (a flag, a hero's points) holds none, whatever
            // the career.
            for tally in self.tallies.iter_mut() {
                let human = s.character.get(tally.character).is_some_and(|c| c.human);
                tally.bonus = if human { tally.bonuses(&self.career) } else { 0 };
            }
            if let Some(script) = self.handler.script_mut() {
                let host = script.host_mut();
                if let Some(ctf) = self.ctf.as_deref_mut() {
                    ctf.report_leaves = !host.listener_bucket(crate::battle::script::ListenerFamily::LeaveRegion).is_empty();
                }
                if let Some(waves) = self.waves.as_mut() {
                    if let Some((period, stagger)) = host.campaign.pending_delay.take() {
                        waves.retime(s.spawning.wave, period, stagger);
                    }
                    waves.configure_teams(s.spawning.wave, &host.campaign.team_delay, host.campaign.ai_spawn_disabled);
                }
                host.bind_capture_rules(&self.objects);
                if let Some(limit) = script.host().wave_bot_limit() {
                    if let Some(active) = self.waves.as_mut().and_then(|w| w.live_bot_limit.as_mut()) {
                        active.per_team = limit;
                    }
                }
                let rates = script.host().post_rules.rates;
                for i in 0..s.battle.team_ids.len() {
                    let team = s.battle.team_ids[i];
                    let slot = team as usize;
                    if team >= 1.0 && team.fract() == 0.0 && slot < rates.len() {
                        s.battle.bleed.set(team, f64::from(rates[slot]));
                    }
                }
            }
            if let Some(bots) = self.bots.as_deref_mut() {
                bots.see_flags(self.ctf.as_deref());
                let table = self.handler.ai_goals().unwrap_or(&crate::ai::goals::NO_GOALS);
                if bots.resolve_due(table) {
                    if let Some(objects) = world.rule_objects() {
                        bots.resolve(table, &self.objects, objects, s);
                        if let Some(script) = self.handler.script() { bots.see_systems(&script.host().critical_systems, objects, s); }
                    }
                }
                world.ai_goal_pass(s, bots, table, dt);
            } else if let Some(inputs) = &mut self.unassigned_inputs {
                world.ai_soldier_inputs(s, inputs, dt);
            }
        }
        if let Some(observed) = &mut self.observed {
            observed.clear();
            observed.extend(self.batch.events().iter().filter(|event| matches!(event,
                Event::MissionObject { transition: SystemTransition::Kill | SystemTransition::Respawn, .. }
                    | Event::MissionSoldierKilled { .. } | Event::MissionFlyerKilled { .. }
                    | Event::TeamPointsChanged { .. }
            )).cloned());
        }
        self.batch.clear();
    }
}

struct Actions<'a, W: ?Sized> {
    script_picks: &'a mut Vec<ScriptPick>,
    waves: Option<&'a mut crate::battle::spawning::mission::Waves>,
    s: &'a mut Store,
    world: &'a mut W,
    scores: &'a mut [u32],
    target_winner: &'a mut Option<f64>,
    personal: &'a mut Vec<PersonalScore>,
    tallies: &'a mut Vec<PlayerTally>,
    career: MedalCareer,
    ticks: u32,
    objects: &'a MissionObjects,
    score_limit: Option<u32>,
    command_limit: usize,
    commands_used: usize,
    commands_refused: u32,
    timers: &'a mut Vec<Timer>,
    timer_limit: usize,
    ctf: Option<&'a mut crate::battle::ctf::Ctf>,
}

// Multiplayer may keep vacant seats for future connections. A player
// waiting for deployment is still a member, an empty seat is not.
fn script_member(c: &Character, team: f64) -> bool {
    c.team == team && c.network_dormant != Some(true)
        && (c.human || c.unit.is_some() || c.spawn.as_ref().is_some_and(|spawn| spawn.timer.is_finite()))
}

pub(crate) fn queued_bot(s: &Store, who: Ref<Character>) -> RuleResult<usize> {
    let c = s.character.get(who).ok_or(RuleError::StaleHandle)?;
    let team = score_slot(c.team).ok_or(RuleError::InvalidValue)?;
    if !script_member(c, c.team) || c.human || c.hero == Some(true) || c.unit.is_some()
        || !s.spawning.teams.get(team).is_some_and(|t| t.characters.contains(&who))
    {
        return Err(RuleError::StaleHandle);
    }
    Ok(team)
}

/// Whom a script may put into the world at a point of its own: a bot of the
/// queue, or a player who has chosen his class and waits to come in.
pub(crate) fn queued_for_script(s: &Store, who: Ref<Character>) -> RuleResult<usize> {
    let c = s.character.get(who).ok_or(RuleError::StaleHandle)?;
    if !crate::battle::spawning::chosen_human(c) { return queued_bot(s, who); }
    let team = score_slot(c.team).ok_or(RuleError::InvalidValue)?;
    if c.network_dormant == Some(true) || !s.spawning.teams.get(team).is_some_and(|t| t.characters.contains(&who)) {
        return Err(RuleError::StaleHandle);
    }
    Ok(team)
}

fn score_slot(team: f64) -> Option<usize> {
    ((1.0..TEAM_COUNT as f64).contains(&team) && team.fract() == 0.0).then_some(team as usize)
}

impl<W: RulesWorld + ?Sized> Actions<'_, W> {
    fn check_command(&mut self) -> RuleResult<()> {
        if self.commands_used == self.command_limit {
            self.commands_refused = self.commands_refused.saturating_add(1);
            return Err(RuleError::LimitReached);
        }
        Ok(())
    }

    fn command(&mut self) -> RuleResult<()> {
        self.check_command()?;
        self.commands_used += 1;
        Ok(())
    }

    fn apply_award(&mut self, team: f64, scorer: Option<Ref<Character>>, delta: i32, team_delta: i32) -> RuleResult<u32> {
        let current = self.team_points(team)?;
        let live = scorer.filter(|r| self.s.character.get(*r).is_some());
        let index = live.and_then(|r| self.personal.iter().position(|p| p.character.slot == r.slot));
        if live.is_some() && index.is_none() && self.personal.len() == self.personal.capacity() {
            return Err(RuleError::LimitReached);
        }
        let total = if team_delta == 0 { current } else { self.add_team_points(team, team_delta)? };
        if let Some(r) = live {
            record_personal(self.personal, index, r, delta);
            // The 2005 game keeps what a player scores as a hero apart (Personal Stats' Hero Points),
            // and counts a person's points in one life toward his medals for points.
            let (hero, human) = self.s.character.get(r).map_or((false, false), |c| (c.hero == Some(true), c.human));
            if hero || human {
                let tally = tally_of(self.tallies, r);
                if hero {
                    tally.hero_points = tally.hero_points.saturating_add(delta);
                }
                if human && super::awards::medals_count(self.s) {
                    tally.score(delta, self.ticks, &self.career);
                }
            }
        }
        Ok(total)
    }
}

impl<W: RulesWorld + ?Sized> RuleActions for Actions<'_, W> {
    fn command_usage(&self) -> (usize, u32) { (self.commands_used, self.commands_refused) }

    fn award(&mut self, credit: Credit, delta: i32) -> RuleResult<u32> {
        let team_delta = if delta > 0 || credit.human { delta } else { 0 };
        self.apply_award(f64::from(credit.team), credit.character, delta, team_delta)
    }

    fn add_scored_team_points(&mut self, team: f64, delta: i32, scorer: Ref<Character>) -> RuleResult<u32> {
        self.apply_award(team, Some(scorer), delta, delta)
    }

    fn committed_outcome(&self) -> Option<Outcome> {
        let battle = &self.s.battle;
        battle.over.then(|| match battle.loser {
            Some(loser) if loser == battle.own => Outcome::Winner(battle.foe),
            Some(loser) if loser == battle.foe => Outcome::Winner(battle.own),
            _ => Outcome::Draw,
        })
    }

    fn target_winner(&self) -> Option<f64> { *self.target_winner }

    fn rearm_score_target(&mut self) { *self.target_winner = None; }

    fn score(&self, team: f64) -> Option<u32> {
        self.scores.get(score_slot(team)?).copied()
    }

    fn set_team_points(&mut self, team: f64, points: u32) -> RuleResult<()> {
        let i = score_slot(team).ok_or(RuleError::InvalidValue)?;
        if self.scores[i] != points {
            self.command()?;
            self.scores[i] = points;
            if self.target_winner.is_none() && self.score_limit.is_some_and(|limit| points >= limit)
                && (team == self.s.battle.own || team == self.s.battle.foe) {
                *self.target_winner = Some(team);
            }
            self.world.rule_events().ok_or(RuleError::NotAvailable)?.push(Event::TeamPointsChanged { team, points });
        }
        Ok(())
    }

    fn add_team_points(&mut self, team: f64, delta: i32) -> RuleResult<u32> {
        let points = self.score(team).ok_or(RuleError::InvalidValue)?.saturating_add_signed(delta);
        self.set_team_points(team, points)?;
        Ok(points)
    }

    fn score_limit(&self) -> Option<u32> { self.score_limit }
    fn battle_time(&self) -> RuleResult<f64> { Ok(self.s.battle.stats.time) }

    fn reinforcements(&self, team: f64) -> RuleResult<Reinforcements> {
        score_slot(team).ok_or(RuleError::InvalidValue)?;
        let count = self.s.battle.reinforcements.at(team).ok_or(RuleError::NotAvailable)?;
        if count == -1.0 { return Ok(Reinforcements::Unlimited); }
        if count != f64::from(count as u32) { return Err(RuleError::NotAvailable); }
        Ok(Reinforcements::Finite(count as u32))
    }

    fn set_reinforcements(&mut self, team: f64, count: Reinforcements) -> RuleResult<()> {
        score_slot(team).ok_or(RuleError::InvalidValue)?;
        let value = match count { Reinforcements::Finite(n) => f64::from(n), Reinforcements::Unlimited => -1.0 };
        if self.s.battle.reinforcements.at(team) != Some(value) {
            self.command()?;
            self.s.battle.reinforcements.set(team, value);
            if let Reinforcements::Finite(count) = count {
                self.world.rule_events().ok_or(RuleError::NotAvailable)?.push(Event::TicketsChanged { team, count });
            }
        }
        Ok(())
    }

    fn add_reinforcements(&mut self, team: f64, delta: i32) -> RuleResult<Reinforcements> {
        let Reinforcements::Finite(n) = self.reinforcements(team)? else { return Ok(Reinforcements::Unlimited) };
        let next = Reinforcements::Finite(n.saturating_add_signed(delta));
        self.set_reinforcements(team, next)?;
        Ok(next)
    }

    fn finish(&mut self, outcome: Outcome) -> RuleResult<()> {
        let b = &self.s.battle;
        if b.over || (outcome != Outcome::Draw && b.own == b.foe) { return Err(RuleError::InvalidValue); }
        let loser = match outcome {
            Outcome::Winner(t) if t == b.own => b.foe,
            Outcome::Winner(t) if t == b.foe => b.own,
            Outcome::Loser(t) if t == b.own || t == b.foe => t,
            Outcome::Draw => 0.0,
            _ => return Err(RuleError::InvalidValue),
        };
        if outcome != Outcome::Draw && score_slot(loser).is_none() { return Err(RuleError::InvalidValue); }
        let b = &mut self.s.battle;
        b.over = true;
        b.loser = (outcome != Outcome::Draw).then_some(loser);
        b.losing = b.loser == Some(b.own);
        b.victory_clock = b.loser.map_or(crate::store::Nullable::Null, |_| crate::store::Nullable::Value(0.0));
        b.countdown = crate::store::Nullable::Null;
        self.world.battle_over(self.s, loser);
        Ok(())
    }

    fn character_team(&self, character: Ref<Character>) -> RuleResult<f64> {
        Ok(self.s.character.get(character).ok_or(RuleError::StaleHandle)?.team)
    }
    fn team_alive(&self, team: f64) -> RuleResult<u32> {
        let slot = score_slot(team).ok_or(RuleError::InvalidValue)?;
        Ok(crate::battle::spawning::mission::living_members(self.s, slot) as u32)
    }
    fn hero_reserved(&mut self, team: usize) -> bool {
        crate::battle::spawning::mission::hero_reservation(self.s, team, self.world.hero_claim(team)).is_some()
    }
    fn team_size(&self, team: f64) -> RuleResult<u32> {
        score_slot(team).ok_or(RuleError::InvalidValue)?;
        let s = &*self.s;
        Ok(s.battle.characters.iter().filter_map(|r| s.character.get(*r))
            .filter(|c| script_member(c, team))
            .count() as u32)
    }
    fn team_member(&self, team: f64, index: u32) -> RuleResult<Ref<Character>> {
        score_slot(team).ok_or(RuleError::InvalidValue)?;
        let s = &*self.s;
        s.battle.characters.iter().copied()
            .filter(|r| s.character.get(*r).is_some_and(|c| script_member(c, team)))
            .nth(index as usize)
            .ok_or(RuleError::UnknownName)
    }
    fn character_class(&self, character: Ref<Character>) -> RuleResult<StrId> {
        let c = self.s.character.get(character).ok_or(RuleError::StaleHandle)?;
        if let Some(pick) = self.script_picks.iter().find(|p| p.who == character && p.team as f64 == c.team) {
            match pick.class {
                Some(ScriptClass::Hero(name)) => return Ok(name),
                Some(ScriptClass::Ordinary(i)) => return self.s.spawning.teams[pick.team].classes.get(i)
                    .map(|k| k.name).ok_or(RuleError::InvalidValue),
                None => {}
            }
        }
        c.class_name.or_else(|| self.s.unit.get(c.unit?).map(|u| u.class_name)).ok_or(RuleError::NotAvailable)
    }
    fn character_is_human(&self, character: Ref<Character>) -> RuleResult<bool> {
        Ok(self.s.character.get(character).ok_or(RuleError::StaleHandle)?.human)
    }
    fn character_vehicle(&self, character: Ref<Character>) -> RuleResult<Option<ObjectHandle>> {
        let c = self.s.character.get(character).ok_or(RuleError::StaleHandle)?;
        let Some(unit_ref) = c.unit else { return Ok(None) };
        let Some(vehicle) = self.s.unit.get(unit_ref)
            .filter(|u| u.alive && !u.combat.dead)
            .and_then(|u| u.seat)
            .and_then(|r| self.s.seat_lease.get(r))
            .filter(|l| !l.released)
            .and_then(|l| l.vehicle) else { return Ok(None) };
        let Some(v) = self.s.vehicle.get(vehicle) else { return Ok(None) };
        Ok(Some(ObjectHandle::Vehicle { vehicle, life: v.target_generation }))
    }
    fn character_unit(&self, who: Ref<Character>) -> Option<F3UnitKey> {
        let r = self.s.character.get(who)?.unit?;
        let u = self.s.unit.get(r).filter(|u| u.alive && !u.removed && !u.combat.dead)?;
        Some(F3UnitKey::of(r, u))
    }
    fn set_unit_ai_damage_threshold(&mut self, key: F3UnitKey, fraction: f64) -> RuleResult<()> {
        self.check_command()?;
        if !fraction.is_finite() { return Err(RuleError::InvalidValue); }
        let unit = key.validate(self.s).map_err(|_| RuleError::StaleHandle)?;
        if !unit.alive || unit.removed || unit.combat.dead { return Err(RuleError::StaleHandle); }
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?
            .set_unit_ai_damage_threshold(key, fraction.clamp(0., 1.))?;
        self.commands_used += 1;
        Ok(())
    }
    fn set_unit_health(&mut self, key: F3UnitKey, property: ObjectProperty) -> RuleResult<()> {
        self.check_command()?;
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.set_unit_health(self.s, key, property)?;
        self.commands_used += 1;
        Ok(())
    }
    fn select_character_class(&mut self, who: Ref<Character>, class: Option<ScriptClass>) -> RuleResult<bool> {
        self.command()?;
        let team = queued_bot(self.s, who)?;
        let pick = ScriptPick { who, team, class };
        if let Some(previous) = self.script_picks.iter_mut().find(|p| p.who == who) {
            *previous = pick;
        } else {
            if self.script_picks.len() == self.script_picks.capacity() { return Err(RuleError::LimitReached); }
            self.script_picks.push(pick);
        }
        Ok(class.is_some())
    }
    fn spawn_scripted(&mut self, who: Ref<Character>, point: [f64; 4]) -> RuleResult<bool> {
        self.command()?;
        if !point.iter().all(|x| x.is_finite()) { return Err(RuleError::InvalidValue); }
        let team = queued_for_script(self.s, who)?;
        let pick = if let Some(i) = self.script_picks.iter().position(|p| p.who == who) {
            let pick = self.script_picks.swap_remove(i);
            if pick.team != team { return Err(RuleError::StaleHandle); }
            // Some scripts issue SpawnCharacter without inspecting the
            // return from SelectCharacterClass. Never give the ordinary
            // soldier a disabled hero's health or abilities.
            let Some(class) = pick.class else { return Ok(false) };
            Some(class)
        } else {
            None
        };
        // A script supplies the place and time. Recheck a player's tickets and
        // class just as at a post, since either may have run out while he waited.
        let c = self.s.character.get(who).ok_or(RuleError::StaleHandle)?;
        let human = c.human;
        if human {
            let Some(class) = c.class_name else { return Ok(false) };
            if self.s.battle.over || self.s.battle.reinforcements.at(c.team) == Some(0.)
                || self.waves.as_ref().is_some_and(|waves| !waves.can_choose(self.s, team, class, who, self.personal)) {
                return Ok(false);
            }
        } else if self.waves.as_ref().is_some_and(|waves| !waves.can_spawn_scripted(self.s, team, pick)) {
            return Ok(false);
        }
        let spawned = self.world.rule_objects().ok_or(RuleError::NotAvailable)?.spawn_scripted(self.s, who, point, pick)?;
        if human && spawned {
            if let Some(waves) = &mut self.waves { waves.forget(who); }
        }
        Ok(spawned)
    }
    fn pilot_craft(&mut self, who: Ref<Character>) -> Option<(u32, u32, bool)> {
        self.world.rule_objects()?.pilot_craft(self.s, who)
    }
    fn craft_class(&mut self, slot: u32, generation: u32) -> Option<&str> {
        self.world.rule_objects()?.craft_class(slot, generation)
    }
    fn command_flyer(&mut self, target: FlyerTarget<'_>, command: FlyerCommand) -> RuleResult<()> {
        self.check_command()?;
        if let FlyerTarget::Pad(name) = target {
            // Never redirect a prop, post, flag or door to a same-named pad.
            if !matches!(self.objects.find(name), Err(RuleError::UnknownName)) {
                return Err(RuleError::AmbiguousName);
            }
        }
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.command_flyer(target, command)?;
        self.commands_used += 1;
        Ok(())
    }
    fn vehicle_class_name(&self, vehicle: Ref<Vehicle>) -> RuleResult<StrId> {
        Ok(self.s.vehicle.get(vehicle).ok_or(RuleError::StaleHandle)?.name)
    }
    fn text(&mut self, id: StrId) -> RuleResult<&[u16]> {
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.text(id)
    }
    fn find_object(&mut self, name: &str) -> RuleResult<ObjectHandle> {
        let object = self.objects.find(name)?;
        if let ObjectHandle::Flag(_) = object { return Ok(object.clone()); }
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.current(self.s, object)
    }
    fn command_post(&mut self, object: &ObjectHandle) -> Option<Ref<Post>> {
        self.world.rule_objects()?.command_post(self.s, object)
    }
    fn object_name(&self, object: &ObjectHandle) -> RuleResult<&str> {
        self.objects.row(object)?.name.as_deref().ok_or(RuleError::NotAvailable)
    }
    fn object_class(&self, object: &ObjectHandle) -> RuleResult<&str> {
        self.objects.row(object)?.class.as_deref().ok_or(RuleError::NotAvailable)
    }
    fn object_state(&mut self, object: &ObjectHandle) -> RuleResult<ObjectState> {
        if let ObjectHandle::Flag(i) = object {
            let flag = self.ctf.as_deref().and_then(|c| c.flags.get(*i as usize)).ok_or(RuleError::StaleHandle)?;
            return Ok(ObjectState { alive: !flag.removed, team: Some(flag.team), health: None });
        }
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.state(self.s, object)
    }
    fn object_shields(&mut self, object: &ObjectHandle) -> RuleResult<(f64, f64, f64)> {
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.shields(self.s, object)
    }
    fn add_landing_region(&mut self, name: &str) -> RuleResult<()> {
        self.check_command()?;
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.add_landing_region(name)?;
        self.commands_used += 1;
        Ok(())
    }
    fn set_capture_region(&mut self, object: &ObjectHandle, name: &str) -> RuleResult<()> {
        self.check_command()?;
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.set_capture_region(self.s, object, name)?;
        self.commands_used += 1;
        Ok(())
    }
    fn set_spawn_path(&mut self, object: &ObjectHandle, points: &[[f64; 4]]) -> RuleResult<()> {
        self.check_command()?;
        let world = self.world.rule_objects().ok_or(RuleError::NotAvailable)?;
        if world.current(self.s, object)? != *object { return Err(RuleError::StaleHandle); }
        let reference = world.command_post(self.s, object).ok_or(RuleError::NotAvailable)?;
        let post = self.s.post.get_mut(reference).ok_or(RuleError::StaleHandle)?;
        let ai = post.ai.as_mut().ok_or(RuleError::NotAvailable)?;
        let path = ai.spawn_path.get_or_insert_with(Default::default);
        path.present = true;
        points.clone_into(&mut path.points);
        self.commands_used += 1;
        Ok(())
    }
    fn script_death_region(&mut self, name: &str, add: bool) -> RuleResult<()> {
        self.check_command()?;
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.script_death_region(name, add)?;
        self.commands_used += 1;
        Ok(())
    }
    fn set_passage_barrier(&mut self, name: &str, enabled: bool) -> RuleResult<()> {
        self.check_command()?;
        if !self.world.rule_objects().is_some_and(|port| port.passage_barrier(name, enabled)) {
            return Err(RuleError::NotAvailable);
        }
        self.commands_used += 1;
        Ok(())
    }
    fn set_planning_arcs(&mut self, name: &str, blocked: bool) -> RuleResult<()> {
        self.check_command()?;
        if !self.world.rule_objects().is_some_and(|port| port.planning_arcs(name, blocked)) {
            return Err(RuleError::NotAvailable);
        }
        self.commands_used += 1;
        Ok(())
    }
    fn set_flyer_path(&mut self, name: &str, enabled: bool) -> RuleResult<()> {
        self.check_command()?;
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.flyer_path(name, enabled)?;
        self.commands_used += 1;
        Ok(())
    }
    fn animation(&mut self, name: &str, call: crate::battle::ground_anims::AnimationCall) -> RuleResult<()> {
        self.check_command()?;
        if !self.world.rule_objects().is_some_and(|port| port.animation(name, call)) {
            return Err(RuleError::NotAvailable);
        }
        self.commands_used += 1;
        Ok(())
    }
    fn lock_named_doors(&mut self, name: &str, locked: bool) -> RuleResult<()> {
        match self.find_object(name) {
            Ok(object) => return self.set_property(&object, ObjectProperty::Locked(locked)),
            Err(RuleError::AmbiguousName) => {}
            Err(e) => return Err(e),
        }
        let group = self.objects.door_group(name)?;
        // Check the entire group and reserve the command budget before the
        // first write, so a rejected operation never leaves half a door open.
        if group.len() > self.command_limit.saturating_sub(self.commands_used) {
            self.commands_refused = self.commands_refused.saturating_add(1);
            return Err(RuleError::LimitReached);
        }
        let port = self.world.rule_objects().ok_or(RuleError::NotAvailable)?;
        for door in group.clone() {
            if port.current(self.s, door)? != *door { return Err(RuleError::StaleHandle); }
        }
        for door in group {
            port.change(self.s, door, ObjectProperty::Locked(locked))?;
            self.commands_used += 1;
        }
        Ok(())
    }
    fn set_property(&mut self, object: &ObjectHandle, property: ObjectProperty) -> RuleResult<()> {
        self.check_command()?;
        if let ObjectHandle::Flag(i) = object {
            let flag = self.ctf.as_deref_mut().and_then(|c| c.flags.get_mut(*i as usize)).ok_or(RuleError::StaleHandle)?;
            if let ObjectProperty::Team(team) = property { flag.team = team; }
            self.commands_used += 1;
            return Ok(());
        }
        self.world.rule_objects().ok_or(RuleError::NotAvailable)?.change(self.s, object, property)?;
        self.commands_used += 1;
        Ok(())
    }
    fn kill_object(&mut self, object: &ObjectHandle) -> RuleResult<()> {
        match object {
            // A killed flag goes back to its home region. One without such a
            // region leaves play for good, whatever the mode.
            ObjectHandle::Flag(i) if self.ctf().and_then(|c| c.flags.get(*i as usize)).is_some_and(|f| f.home_region.is_none()) => {
                self.command()?;
                let flag = self.ctf_mut().and_then(|c| c.flags.get_mut(*i as usize)).ok_or(RuleError::StaleHandle)?;
                flag.removed = true;
                flag.carrier = None;
                flag.dropped = false;
                Ok(())
            }
            ObjectHandle::Flag(i) => self.reset_flag(*i),
            ObjectHandle::Post(SpawnPost::Post(post)) => {
                self.command()?;
                let p = self.s.post.get_mut(*post).ok_or(RuleError::StaleHandle)?;
                if p.active {
                    crate::battle::posts::destroy(p);
                    if let Some(queue) = self.world.rule_events() {
                        queue.push(Event::PostLost { post: *post, from: p.team });
                    }
                }
                Ok(())
            }
            _ => self.set_health(object, 0.0),
        }
    }
    fn respawn_object(&mut self, object: &ObjectHandle) -> RuleResult<()> {
        self.check_command()?;
        let (post, prop) = match object {
            ObjectHandle::Post(SpawnPost::Post(post)) => {
                // A kill callback receives the post itself. Rebuild its current
                // building before making the post available to the next wave.
                let building = self.s.post.get(*post).ok_or(RuleError::StaleHandle)?.building;
                let prop = building.map(|b| self.world.rule_objects().ok_or(RuleError::NotAvailable)?
                    .post_building(self.s, b)).transpose()?;
                (Some(*post), prop)
            }
            ObjectHandle::Prop(_) => (self.command_post(object), Some(object.clone())),
            _ => return Err(RuleError::NotAvailable),
        };
        if let Some(prop) = prop {
            let port = self.world.rule_objects().ok_or(RuleError::NotAvailable)?;
            port.restore_prop(self.s, &prop)?;
            if post.is_some() {
                let life = port.current(self.s, &prop)?;
                if !port.state(self.s, &life)?.alive { return Err(RuleError::NotAvailable); }
            }
        }
        self.commands_used += 1;
        let Some(post) = post else { return Ok(()) };
        let p = self.s.post.get_mut(post).ok_or(RuleError::StaleHandle)?;
        if !p.active {
            p.active = true;
            if let Some(queue) = self.world.rule_events() {
                queue.push(Event::PostRespawned { post });
            }
        }
        Ok(())
    }
    fn ctf(&self) -> Option<&crate::battle::ctf::Ctf> { self.ctf.as_deref() }
    fn ctf_mut(&mut self) -> Option<&mut crate::battle::ctf::Ctf> { self.ctf.as_deref_mut() }
    fn award_personal(&mut self, character: Ref<Character>, points: i32) -> RuleResult<()> {
        let team = self.character_team(character)?;
        self.apply_award(team, Some(character), points, 0).map(|_| ())
    }
    fn count_flag_capture(&mut self, character: Ref<Character>) -> RuleResult<()> {
        self.character_team(character)?;
        if super::awards::medals_count(self.s) {
            let tally = tally_of(self.tallies, character);
            tally.flags = tally.flags.saturating_add(1);
        }
        Ok(())
    }
    fn reset_flag(&mut self, flag: u32) -> RuleResult<()> {
        self.command()?;
        let ctf = self.ctf.as_deref_mut().ok_or(RuleError::NotAvailable)?;
        let mut raised = Vec::new();
        if !ctf.reset(flag, &mut raised) { return Err(RuleError::StaleHandle); }
        if let Some(queue) = self.world.rule_events() {
            for event in raised { queue.push(event); }
        }
        Ok(())
    }

    fn start_timer(&mut self, timer: StrId, seconds: f64) -> bool {
        if !seconds.is_finite() || seconds < 0.0 {
            return false;
        }
        if let Some(entry) = self.timers.iter_mut().find(|entry| entry.name == timer) {
            entry.remaining_ticks = seconds * 60.0;
        } else if self.timers.len() < self.timer_limit {
            self.timers.push(Timer { name: timer, remaining_ticks: seconds * 60.0 });
        } else {
            return false;
        }
        true
    }

    fn stop_timer(&mut self, timer: StrId) -> bool {
        self.timers.retain(|entry| entry.name != timer);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_bot_rechecks_ownership_and_liveness_when_a_script_reuses_a_handle() {
        use crate::battle::spawning;
        let mut s = Store::default();
        s.spawning.teams = spawning::make_teams(8.);
        let mut strings = crate::store::Strings::default();
        let bot = spawning::insert(&mut s, 1., false, -1., StrId(0), &mut strings).unwrap();
        assert_eq!(queued_bot(&s, bot), Ok(1));
        s.character.get_mut(bot).unwrap().network_dormant = Some(true);
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        let c = s.character.get_mut(bot).unwrap();
        c.network_dormant = Some(false);
        c.human = true;
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        let c = s.character.get_mut(bot).unwrap();
        c.spawn.as_mut().unwrap().timer = f64::INFINITY;
        assert!(script_member(c, 1.));
        c.human = false;
        assert!(!script_member(c, 1.));
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        let c = s.character.get_mut(bot).unwrap();
        c.spawn.as_mut().unwrap().timer = 0.;
        c.hero = Some(true);
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        let c = s.character.get_mut(bot).unwrap();
        c.hero = Some(false);
        c.unit = Some(s.unit.insert(Default::default()));
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        let c = s.character.get_mut(bot).unwrap();
        c.unit = None;
        c.team = 2.;
        assert_eq!(queued_bot(&s, bot), Err(RuleError::StaleHandle));
        s.spawning.teams[1].characters.clear();
        s.spawning.teams[2].characters.push(bot);
        assert_eq!(queued_bot(&s, bot), Ok(2));
    }

    #[test]
    #[should_panic(expected = "admitted battle rules event capacity exceeded")]
    fn undersized_queue_reports_an_admission_defect() {
        EventQueue::new(0).push(Event::TimerElapsed { timer: StrId(0) });
    }

    #[test]
    fn queue_keeps_the_ordered_prefix_and_reuses_its_allocation() {
        let mut queue = EventQueue::new(2);
        queue.tolerate_overflow = true;
        let allocation = queue.events.as_ptr();
        let event = |name| Event::TimerElapsed { timer: StrId(name) };
        for name in 1..=3 {
            queue.push(event(name));
        }
        assert_eq!(queue.events(), [event(1), event(2)]);
        assert!(queue.overflowed());

        queue.clear();
        queue.push(event(4));
        assert_eq!(queue.events(), [event(4)]);
        assert!(!queue.overflowed());
        assert_eq!(queue.events.as_ptr(), allocation);
    }
}
