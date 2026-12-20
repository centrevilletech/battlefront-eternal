//! Impact-time facts for 2005 mission callbacks and scoreboard awards.
use crate::gen::{Attacker, Character, Store, Unit};
use crate::store::Ref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credit {
    pub character: Option<Ref<Character>>,
    pub team: i32,
    pub human: bool,
}

impl Credit {
    pub(crate) fn capture(s: &Store, local: Option<Ref<Unit>>, attacker: Attacker) -> Option<Self> {
        if let Attacker::OwnerSnapshot(r) = attacker {
            let owner = s.owner_snapshot.get(r)?;
            return Some(Self {
                character: owner.character,
                team: owner.team as i32,
                human: owner.human,
            });
        }
        let r = if let Attacker::Vehicle(r) = attacker {
            s.vehicle.get(r)?.seats.iter().find_map(|seat| {
                s.seat_lease
                    .get(seat.lease?)?
                    .unit
                    .and_then(|u| s.unit.get(u)?.character)
            })?
        } else {
            super::super::native_actions::character(s, local, attacker)?
        };
        let c = s.character.get(r)?;
        Some(Self {
            character: Some(r),
            team: c.team as i32,
            human: c.human,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destroyed {
    Soldier { human: bool, hero: bool },
    OccupiedVehicle { victim_kind: u8, killer_kind: u8 },
    EligibleEmptyVehicle,
    SelfPilotedTurret,
    Other,
}

impl Destroyed {
    pub fn points(self) -> i32 {
        match self {
            Self::Soldier { hero: true, .. } => 5,
            Self::Soldier { human: true, .. } => 2,
            Self::Soldier { .. } | Self::SelfPilotedTurret | Self::EligibleEmptyVehicle => 1,
            Self::OccupiedVehicle { victim_kind: 8, .. } => 10,
            Self::OccupiedVehicle {
                victim_kind,
                killer_kind: k @ 1..=3,
            } => {
                if victim_kind < k {
                    1
                } else {
                    2
                }
            }
            Self::OccupiedVehicle { .. } => 3,
            Self::Other => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemTransition {
    Damage,
    Repair,
    Kill,
    Respawn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersonalScore {
    pub character: Ref<Character>,
    pub points: i32,
}

/// The 2005 game's medals, in its own order (the Personal Stats medal list and the award table).
pub const MEDALS: usize = 9;

/// A player's tallies the 2005 boards show beside his points: the flags he captured (the
/// game's flags column counts its flag capture award), the points he scored while he was a
/// hero (Personal Stats' Hero Points; the rest are his Player Points), and each medal he
/// earned this battle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerTally {
    pub character: Ref<Character>,
    pub flags: u16,
    pub hero_points: i32,
    pub medals: [u8; MEDALS],
    /// Each medal's progress in the present life, held at its threshold once earned.
    pub progress: [u16; MEDALS],
    /// The rules tick each medal was last earned at, plus one (0: not held).
    pub earned: [u32; MEDALS],
    /// The medals whose bonus the player holds (bit per medal).
    pub bonus: u16,
}

/// What a medal counts, as the game's own medal table gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MedalRule {
    /// Kills or points in one life.
    pub threshold: u16,
    /// Only kills of soldiers count (not vehicles).
    pub soldiers: bool,
    /// Only a kill by a critical hit counts (a head shot, or a vehicle's weak point).
    pub critical: bool,
    /// Which kinds of victim count, a bit each (0 to 2 soldiers, 3 vehicles).
    pub kinds: u8,
    /// A vehicle taken from its driver counts instead of a kill.
    pub taken: bool,
    /// Points scored count instead of kills.
    pub points: bool,
}

const fn rule(threshold: u16, soldiers: bool, critical: bool, kinds: u8, taken: bool, points: bool) -> MedalRule {
    MedalRule { threshold, soldiers, critical, kinds, taken, points }
}

/// The nine medals: Gunslinger, Frenzy, Demolition, Technician, Marksman, Regulator,
/// Endurance, Guardian, War Hero.
pub const MEDAL_RULES: [MedalRule; MEDALS] = [
    rule(6, true, false, 0xff, false, false),
    rule(12, true, false, 0xff, false, false),
    rule(4, false, true, 0x08, false, false),
    rule(1, false, false, 0x08, true, false),
    rule(6, false, true, 0x07, false, false),
    rule(8, true, false, 0xff, false, false),
    rule(12, false, false, 0xff, false, true),
    rule(24, false, false, 0xff, false, true),
    rule(36, false, false, 0xff, false, true),
];

/// A held bonus survives a death for this many ticks after its medal (30 s).
pub const BONUS_GRACE_TICKS: u32 = 30 * 60;

/// How medals give their bonus. In a network battle every medal gives it at once. In Instant
/// Action the player's career decides: a kind's bonus comes with its medal once the profile
/// holds 4 of that medal (Veteran), at 32 the medal takes three quarters of its count, and at 64
/// (Legendary) the bonus is never lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MedalCareer {
    Network,
    Career([u16; MEDALS]),
}

impl MedalCareer {
    /// The career level of a medal kind with `earned` more this battle: 0 to 3.
    pub fn level(&self, medal: usize, earned: u8) -> u8 {
        let MedalCareer::Career(counts) = self else { return 1 };
        match u32::from(counts[medal]) + u32::from(earned) {
            64.. => 3,
            32.. => 2,
            4.. => 1,
            _ => 0,
        }
    }

    /// The count a medal takes at career level `level` (never under one).
    pub fn threshold(medal: usize, level: u8) -> u16 {
        let base = MEDAL_RULES[medal].threshold;
        if level >= 2 { (base * 3 / 4).max(1) } else { base }
    }
}

impl PlayerTally {
    pub fn new(character: Ref<Character>) -> Self {
        Self { character, flags: 0, hero_points: 0, medals: [0; MEDALS], progress: [0; MEDALS], earned: [0; MEDALS], bonus: 0 }
    }

    /// `amount` (above nought) toward `medal` in this life at rules tick `tick`. Returns whether
    /// it earned the medal.
    pub fn count(&mut self, medal: usize, amount: u16, tick: u32, career: &MedalCareer) -> bool {
        if amount == 0 || medal >= MEDALS {
            return false;
        }
        let threshold = MedalCareer::threshold(medal, career.level(medal, self.medals[medal]));
        let before = self.progress[medal];
        let earned = before < threshold && threshold <= before.saturating_add(amount);
        if earned {
            self.medals[medal] = self.medals[medal].saturating_add(1);
            self.earned[medal] = tick.saturating_add(1);
        }
        self.progress[medal] = before.saturating_add(amount).min(threshold);
        earned
    }

    /// A person scored `points`: each medal for points counts them.
    pub fn score(&mut self, points: i32, tick: u32, career: &MedalCareer) {
        let points = u16::try_from(points.max(0)).unwrap_or(u16::MAX);
        for (medal, rule) in MEDAL_RULES.iter().enumerate() {
            if rule.points {
                self.count(medal, points, tick, career);
            }
        }
    }

    /// Whether the bonus of `medal` is held: its medal earned this life (or kept through the
    /// grace) at Veteran or above, or always at Legendary.
    pub fn holds(&self, medal: usize, career: &MedalCareer) -> bool {
        let level = career.level(medal, self.medals[medal]);
        level >= 3 || (level > 0 && self.progress[medal] >= MedalCareer::threshold(medal, level))
    }

    /// The bonuses held now, a bit per medal.
    pub fn bonuses(&self, career: &MedalCareer) -> u16 {
        (0..MEDALS).filter(|&m| self.holds(m, career)).fold(0, |bits, m| bits | 1 << m)
    }

    /// The person died at rules tick `tick`: progress toward medals whose bonus he does not hold
    /// is lost, and a held bonus too once its grace has passed.
    pub fn death(&mut self, tick: u32, career: &MedalCareer) {
        for medal in 0..MEDALS {
            let grace = self.earned[medal] != 0 && tick.saturating_sub(self.earned[medal] - 1) <= BONUS_GRACE_TICKS;
            if !self.holds(medal, career) || !grace {
                self.progress[medal] = 0;
                self.earned[medal] = 0;
            }
        }
        self.bonus = self.bonuses(career);
    }
}

/// Whether medals still count: until the boards freeze (`game_over`, when scoring stops), for
/// kills, points, flags and a hero's points alike.
pub(crate) fn medals_count(s: &Store) -> bool {
    !s.battle.game_over
}

/// A person killed an enemy soldier: the killing weapon's medal (`ScoreForMedalsType`) counts
/// the kill, a head shot as a critical hit. Bots earn no medals, as in the game.
pub(crate) fn credit_soldier_medal(
    w: &mut World,
    credit: Credit,
    victim_team: i32,
    hit: Option<(Option<crate::units::infantry::contact::Weapon>, bool)>,
) {
    use crate::units::infantry::contact::Weapon;
    let Some((Some(Weapon::RangedClass(def)), critical)) = hit else { return };
    credit_kill(w, credit, victim_team, def, true, critical);
}

/// A person destroyed an enemy vehicle with a round of `weapon`: its medal counts the kill, a
/// round on one of the hull's weak spots as a critical hit (Demolition takes 4 such kills with a
/// rocket launcher). The game credits this kill from its damage function, with the vehicle's kind.
pub(crate) fn credit_vehicle_medal(w: &mut World, credit: Credit, victim_team: i32, weapon: crate::store::DefId, critical: bool) {
    credit_kill(w, credit, victim_team, weapon, false, critical);
}

/// The vehicles' kind in the medal rules (the soldiers' are 0 to 2).
const VEHICLE_KIND: u8 = 3;

fn credit_kill(w: &mut World, credit: Credit, victim_team: i32, def: crate::store::DefId, soldier: bool, critical: bool) {
    let Some(killer) = credit.character else { return };
    let store = &w.sim.store;
    if !medals_count(store) || !store.character.get(killer).is_some_and(|c| c.human) {
        return;
    }
    let relation = usize::try_from(credit.team).ok().zip(usize::try_from(victim_team).ok())
        .and_then(|(a, b)| store.spawning.teams.get(a)?.relations.get(b).copied());
    if relation.is_none_or(|r| r >= 0) {
        return;
    }
    let defs = crate::combat::module::defs_ref(&w.combat);
    if !defs.weapons.has(def) {
        return;
    }
    let Some(medal) = defs.weapons.class(def).base().field("ScoreForMedalsType").medal_index(MEDALS) else {
        return;
    };
    let kind = if soldier { 0 } else { VEHICLE_KIND };
    if let Some(rules) = crate::battle::f4_tail::event_rules_mut_in(&mut w.battle) {
        rules.credit_medal(killer, medal, soldier, critical, kind, false);
    }
}

/// The War Hero medal's bonus (Damage Increase): the game's damage buff, held while the bonus is.
pub const WAR_HERO_OFFENSE: f64 = 1.5;
/// The Guardian medal's bonus (Damage Reduction): the game's defense buff, damage taken halved.
pub const GUARDIAN_DEFENSE: f64 = 0.5;
/// The buff time the game sets each frame while one of those bonuses is held (340 s).
const MEDAL_BUFF_SECONDS: f64 = 340.0;

/// Each tick: a living person holding War Hero's or Guardian's bonus has the game's damage or
/// defense buff, set anew as the game sets it every frame. The buff shares its slot with the
/// powers': the game writes the slot every frame while the bonus is held, so a power's buff on
/// that soldier gives way to it (a power's lasts seconds, the medal's 340 s). Never a bot's.
pub fn medal_buffs(w: &mut World) {
    use crate::combat::powers::{Buff, LifeKey};
    let Some(rules) = crate::battle::f4_tail::event_rules_in(&w.battle) else { return };
    let store = &w.sim.store;
    let effects = &mut w.combat.power_effects;
    for tally in rules.player_tallies() {
        let offense = tally.bonus & 1 << 8 != 0;
        let defense = tally.bonus & 1 << 7 != 0;
        if !(offense || defense) {
            continue;
        }
        let Some(body) = store.character.get(tally.character).filter(|c| c.human).and_then(|c| c.unit) else { continue };
        let Some(life) = store.unit.get(body).filter(|u| u.alive && !u.combat.dead).map(|u| LifeKey::of(body, u)) else { continue };
        effects.reserve(body.slot as usize + 1);
        effects.give(
            life,
            offense.then_some(Buff { seconds: MEDAL_BUFF_SECONDS, value: WAR_HERO_OFFENSE }),
            defense.then_some(Buff { seconds: MEDAL_BUFF_SECONDS, value: GUARDIAN_DEFENSE }),
            None,
        );
    }
}

/// Each tick: a living person's soldier steps with Endurance's bonus (energy back 1.5 times as
/// fast) exactly while he holds it; the client's prediction of his own soldier does the same from
/// his published bonus. Never a bot's.
pub fn medal_endurance(w: &mut World) {
    use crate::combat::powers::LifeKey;
    let Some(rules) = crate::battle::f4_tail::event_rules_in(&w.battle) else { return };
    let Some(infantry) = w.units.infantry.as_mut() else { return };
    let store = &w.sim.store;
    for tally in rules.player_tallies() {
        let held = tally.bonus & 1 << 6 != 0;
        let Some(body) = store.character.get(tally.character).filter(|c| c.human).and_then(|c| c.unit) else { continue };
        let Some(life) = store.unit.get(body).filter(|u| u.alive && !u.combat.dead).map(|u| LifeKey::of(body, u)) else { continue };
        infantry.set_endurance(life.slot, life.generation, life.life, held);
    }
}

/// Each tick: a living person carries the weapons his held bonuses allow (the award weapon in
/// place of the ordinary one its medal locks), re-armed when they change; a person holding no
/// bonus and carrying no award weapon is left as his class armed him.
pub fn medal_arsenals(w: &mut World) {
    let rearmed_count = {
        let Some(rules) = crate::battle::f4_tail::event_rules_mut_in(&mut w.battle) else { return };
        if rules.disable_award_weapons {
            return;
        }
        let defs = crate::combat::module::defs_ref(&w.combat);
        let store = &mut w.sim.store;
        if rules.medal_applied.len() < rules.tallies.len() {
            rules.medal_applied.resize(rules.tallies.len(), None);
        }
        rules.medal_rearmed.clear();
        for (i, tally) in rules.tallies.iter().enumerate() {
            let Some(body) = store.character.get(tally.character).filter(|c| c.human).and_then(|c| c.unit) else { continue };
            let Some(unit) = store.unit.get_mut(body).filter(|u| u.alive && !u.combat.dead) else { continue };
            let class = unit.class_def;
            let state = super::events::MedalApplied { body, generation: unit.generation, class, bonus: tally.bonus };
            if rules.medal_applied[i] == Some(state) {
                continue;
            }
            let awards = defs.awards(class);
            if awards.is_empty() || (tally.bonus == 0 && !unit.combat.weapons.iter().any(|w| awards.contains(&w.def))) {
                rules.medal_applied[i] = Some(state);
                continue;
            }
            defs.arsenal(class, tally.bonus, &mut rules.medal_want);
            if crate::combat::combat::rearm_with_scratch(&mut unit.combat, &rules.medal_want, &defs.weapons, &mut rules.medal_kept) {
                rules.medal_rearmed.push(body);
            }
            rules.medal_applied[i] = Some(state);
        }
        rules.medal_rearmed.len()
    };
    for idx in 0..rearmed_count {
        let body = crate::battle::f4_tail::event_rules_in(&w.battle).unwrap().medal_rearmed[idx];
        crate::units::f3::sync_rearmed_in(w, body);
        crate::units::f3::changed_in(w, body);
    }
    if rearmed_count > 0 {
        if let Some(rules) = crate::battle::f4_tail::event_rules_mut_in(&mut w.battle) {
            rules.medal_rearmed.clear();
        }
    }
}

/// The tally of `who` in `rows`, a fresh one if his place had another character's.
pub(crate) fn tally_of(rows: &mut Vec<PlayerTally>, who: Ref<Character>) -> &mut PlayerTally {
    let index = match rows.iter().position(|row| row.character.slot == who.slot) {
        Some(index) => {
            if rows[index].character != who {
                rows[index] = PlayerTally::new(who);
            }
            index
        }
        None => {
            rows.push(PlayerTally::new(who));
            rows.len() - 1
        }
    };
    &mut rows[index]
}

use super::events::{Event, ObjectHandle, ObjectProperty, ObjectState, RuleError, RuleResult};
use crate::world::owner::World;

impl World {
    fn require_mission(&self) -> RuleResult<()> {
        self.battle
            .rule_events
            .as_ref()
            .filter(|q| q.mission_events())
            .map(|_| ())
            .ok_or(RuleError::NotAvailable)
    }
    /// The current life of a placed, named mission object.
    pub fn mission_system(&self, name: &str) -> RuleResult<ObjectHandle> {
        self.require_mission()?;
        let h = self
            .event_rules()
            .ok_or(RuleError::NotAvailable)?
            .named_objects()
            .find(name)?;
        super::super::native_actions::current(self, &self.sim.store, h)
    }
    /// Resolve a retained goal subject to its present life at the same placement.
    pub fn current_mission_object(&self, subject: &ObjectHandle) -> RuleResult<ObjectHandle> {
        self.require_mission()?;
        super::super::native_actions::current(self, &self.sim.store, subject)
    }
    pub fn mission_system_state(&self, h: &ObjectHandle) -> RuleResult<ObjectState> {
        self.require_mission()?;
        super::super::native_actions::object_state(self, &self.sim.store, h)
    }
    pub fn mission_system_shields(&self, h: &ObjectHandle) -> RuleResult<(f64, f64, f64)> {
        self.require_mission()?;
        super::super::native_actions::shields(self, &self.sim.store, h)
    }
    /// Change a native building's ownership or shielding on its current life.
    pub fn change_mission_system(
        &mut self,
        h: &ObjectHandle,
        property: ObjectProperty,
    ) -> RuleResult<()> {
        self.mission_system_state(h)?;
        let ObjectHandle::Prop(handle) = h else {
            return Err(RuleError::NotAvailable);
        };
        match property {
            ObjectProperty::Team(n) if !(0.0..8.0).contains(&n) || n.fract() != 0.0 => {
                return Err(RuleError::InvalidValue)
            }
            ObjectProperty::Team(_)
            | ObjectProperty::CurrentShield(_)
            | ObjectProperty::MaxShield(_)
            | ObjectProperty::AddShield(_) => (),
            _ => return Err(RuleError::NotAvailable),
        }
        let index = crate::units::f3_props::building_of_in(&self.units, handle)
            .ok_or(RuleError::NotAvailable)?;
        crate::units::f3_props::rule_property(self, index, property)
    }
    /// Capture the attacker while the impact and its owner are still current.
    pub fn mission_credit(&self, attacker: Attacker) -> Option<Credit> {
        Credit::capture(
            &self.sim.store,
            super::super::f4_core::local_unit(&self.battle),
            attacker,
        )
    }
    /// Submit a transition from an additional native object owner before recycling its life.
    pub fn mission_object_event(
        &mut self,
        object: ObjectHandle,
        transition: SystemTransition,
        team: i32,
        kind: Destroyed,
        credit: Option<Credit>,
    ) -> RuleResult<()> {
        self.require_mission()?;
        if !(0..8).contains(&team) {
            return Err(RuleError::InvalidValue);
        }
        if super::super::native_actions::current(self, &self.sim.store, &object)? != object {
            return Err(RuleError::StaleHandle);
        }
        self.battle
            .rule_events
            .as_mut()
            .unwrap()
            .push(Event::MissionObject {
                object,
                transition,
                team,
                kind,
                credit,
                absorbed: 0.0,
            })
            .then_some(())
            .ok_or(RuleError::LimitReached)
    }
    /// Read a living unit's armed weapon definitions (for deterministic tests).
    pub fn armed_weapon_defs(&self, unit: Ref<Unit>) -> Vec<crate::store::DefId> {
        self.sim.store.unit.get(unit)
            .map(|u| u.combat.weapons.iter().map(|w| w.def).collect())
            .unwrap_or_default()
    }
}

/// Build a minimal prepared 2005 world with one living human soldier and event rules
/// (for counting-allocator verification of `medal_buffs`, `medal_arsenals`, and `medal_endurance`).
pub fn medal_alloc_world(
    defs: crate::combat::combat::CombatDefs,
    starting: &[crate::store::DefId],
) -> (Box<World>, Ref<Character>, Ref<Unit>) {
    use crate::battle::{f4_core, f4_tail, rules::ModeParameters};
    use crate::gen::{F3Adoption, F3UnitKey, F4BattleSetup, F4RosterClasses, F4TailSetup, Member, UnitBody};
    use crate::store::{DefId, StrId};
    use crate::units::f3;
    struct NoopRules;
    impl super::events::EventRules for NoopRules {
        fn tick(&mut self, _: f64, _: &super::events::EventQueue, _: &mut dyn super::events::RuleActions) {}
    }
    let mut w = World::new();
    let positions = w.collision.positions_new(0, 0);
    let tree = w.collision.tree_new(positions, 0, 0);
    let collision = w.collision.world_new(tree, -1, -1);
    f3::f3_init_in(&mut w, collision, f64::NAN, 0);

    let mut combat = crate::gen::Combat { player: true, team: 1.0, health: 100.0, max_health: 100.0, ..Default::default() };
    crate::combat::weapons::arm_into(starting, &defs.weapons, true, &mut combat.weapons);
    combat.seen.resize_with(combat.weapons.len(), Default::default);
    crate::combat::module::set_defs_in(&mut w, defs);

    let character = w.sim.store.character.insert(Character {
        index: 0.0, team: 1.0, human: true, ..Default::default()
    });
    let unit = w.sim.store.unit.insert(Unit {
        alive: true, team: 1.0, human: true, class_def: DefId(0), generation: 1.0,
        character: Some(character),
        soldier: UnitBody::Soldier(crate::units::class::soldier_body(
            &bfe_content::Value::Null, 100.0, 0.0, 0.0,
        )),
        combat,
        ..Default::default()
    });
    w.sim.store.character.get_mut(character).unwrap().unit = Some(unit);
    w.sim.store.units.list.push(Member::Unit(unit));
    w.sim.store.battle.characters.push(character);
    w.combat.power_effects.reserve(64);

    let key = F3UnitKey::of(unit, w.sim.store.unit.get(unit).unwrap());
    assert_eq!(f3::f3_adopt_row(&mut w, &F3Adoption { key, ..Default::default() }), 1);

    w.sim.calls.result(crate::gen::F4LiveSetup::WORDS, |r, h| crate::gen::F4LiveSetup::default().put(r, h));
    crate::battle::f4_live::f4_live_init_in(&mut w);
    let battle_setup = F4BattleSetup { capacity: 64 };
    w.sim.calls.result(F4BattleSetup::WORDS, |r, h| battle_setup.put(r, h));
    f4_core::f4_battle_init_in(&mut w);

    let class_name = StrId(0);
    let tail_setup = F4TailSetup {
        registry_capacity: 64, victim_capacity: 64, command_capacity: 16, point_capacity: 4,
        rosters: vec![Default::default(), F4RosterClasses { classes: vec![class_name] }],
        classes: vec![class_name],
        ..Default::default()
    };
    w.sim.calls.result(F4TailSetup::WORDS, |r, h| tail_setup.put(r, h));
    f4_tail::f4_tail_init_in(&mut w);
    w.register_rule_factory(|_, _, _| Ok(Box::new(NoopRules)));
    let params = ModeParameters { command_limit: 16, timer_limit: 8, ..Default::default() };
    f4_tail::select_rules(&mut w, bfe_family::GameFamily::Swbf2, "alloc", params, Vec::new()).unwrap();
    (w, character, unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_medals_for_points_come_once_a_life_at_twelve_twenty_four_and_thirty_six() {
        let net = MedalCareer::Network;
        let mut tally = PlayerTally::new(Ref::new(4, 1));
        for tick in 0..11 {
            tally.score(1, tick, &net);
        }
        assert_eq!(tally.medals[6..], [0, 0, 0]);
        tally.score(1, 20, &net);
        assert_eq!(tally.medals[6..], [1, 0, 0]);
        // A loss counts for nothing; a big award crosses two at once.
        tally.score(-5, 30, &net);
        tally.score(24, 40, &net);
        assert_eq!(tally.medals[6..], [1, 1, 1]);
        tally.score(50, 50, &net);
        assert_eq!(tally.medals[6..], [1, 1, 1]);
        assert_eq!(tally.medals[..6], [0; 6]);
        // In a network battle every medal gives its bonus at once.
        assert_eq!(tally.bonuses(&net), 0b1_1100_0000);
    }

    #[test]
    fn a_held_bonus_survives_a_death_within_thirty_seconds_and_is_lost_after() {
        let net = MedalCareer::Network;
        let mut tally = PlayerTally::new(Ref::new(4, 1));
        for _ in 0..12 {
            assert!(!tally.medals.iter().any(|n| *n > 1));
            tally.count(1, 1, 100, &net);
        }
        assert_eq!((tally.medals[1], tally.bonuses(&net)), (1, 0b10));
        // Progress toward a medal not held is lost at death.
        tally.count(0, 1, 100, &net);
        tally.death(100 + BONUS_GRACE_TICKS, &net);
        assert_eq!((tally.progress[0], tally.bonus), (0, 0b10));
        tally.death(101 + BONUS_GRACE_TICKS, &net);
        assert_eq!((tally.progress[1], tally.bonus), (0, 0));
    }

    #[test]
    fn instant_action_gives_a_bonus_from_the_fourth_medal_of_a_kind_and_legendary_keeps_it() {
        let fresh = MedalCareer::Career([0; MEDALS]);
        let mut tally = PlayerTally::new(Ref::new(2, 1));
        let life = |tally: &mut PlayerTally, tick: u32| {
            for _ in 0..6 {
                tally.count(4, 1, tick, &fresh);
            }
            let held = tally.bonuses(&fresh) & 1 << 4 != 0;
            tally.death(tick + BONUS_GRACE_TICKS + 1, &fresh);
            held
        };
        let held: Vec<bool> = (0..5).map(|i| life(&mut tally, i * 10_000)).collect();
        assert_eq!((held, tally.medals[4]), (vec![false, false, false, true, true], 5));
        // At 32 a Marksman takes four head shots (three quarters of six, rounded down); at 64 the
        // bonus is never lost.
        assert_eq!(MedalCareer::threshold(4, MedalCareer::Career([32; MEDALS]).level(4, 0)), 4);
        let legend = MedalCareer::Career([64; MEDALS]);
        assert_eq!(PlayerTally::new(Ref::new(1, 1)).bonuses(&legend), 0b1_1111_1111);
    }

    #[test]
    fn a_place_taken_by_another_character_starts_a_fresh_tally() {
        let mut rows = Vec::new();
        tally_of(&mut rows, Ref::new(2, 1)).flags = 3;
        assert_eq!(tally_of(&mut rows, Ref::new(2, 1)).flags, 3);
        assert_eq!(tally_of(&mut rows, Ref::new(2, 2)).flags, 0);
        assert_eq!(rows.len(), 1);
    }

    // The next character in a place inherits no medal state.
    #[test]
    fn a_reused_place_inherits_no_progress_medal_or_bonus() {
        let net = MedalCareer::Network;
        let mut rows = Vec::new();
        let first = tally_of(&mut rows, Ref::new(5, 1));
        first.score(36, 10, &net);
        first.count(0, 3, 10, &net);
        first.bonus = first.bonuses(&net);
        assert_eq!((first.medals[8], first.bonus & 1 << 8 != 0), (1, true));
        let next = *tally_of(&mut rows, Ref::new(5, 2));
        assert_eq!(next, PlayerTally::new(Ref::new(5, 2)));
        assert_eq!((next.progress, next.earned, next.medals, next.bonus), ([0; MEDALS], [0; MEDALS], [0; MEDALS], 0));
    }
}
