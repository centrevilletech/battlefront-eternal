//! Battlefield and battle rules enter once after items. Canonical Store rows
//! remain native through capture, deaths, queues, AI hooks and human choices.
use bfe_wide::Wide;
use crate::world::owner::World as Root;
use super::owner::BattleOwner;
use super::{
    battlefield::Battlefield, human::Command, human_posts::Choices, human_world,
    native_actions::Actions, native_lifecycle::Native, owned_world::Owner,
    rules::RuleSet,
};
use crate::{ gen::*, store::StrId, units::f3};

pub(super) struct State {
    owner: Owner,
    capacity: super::rules::events::BattleCapacity,
    human: super::native_human::Driver,
    shell: Option<Store>,
    commands: Vec<Command>,
    input: Vec<f64>,
    random: u32,
    gameplay: u32,
    effects: [StrId; 3],
}
fn state(battle: &mut BattleOwner) -> &mut State {
    {
        battle.tail
            .as_mut()
            .expect("native battle tail initialized")
    }
}
#[cfg(test)]
pub(crate) fn human_choices(battle: &BattleOwner) -> &Choices {
    &battle.tail.as_ref().expect("native battle tail initialized").human.human.choices
}
pub(crate) fn bind_space_posts(battle: &mut BattleOwner, posts: Vec<(usize, crate::store::Ref<Post>)>) {
    state(battle).owner.prepared.space_posts = posts;
}
pub(crate) fn space_posts(battle: &BattleOwner) -> &[(usize, crate::store::Ref<Post>)] {
    battle.tail.as_ref().map_or(&[], |tail| &tail.owner.prepared.space_posts)
}
pub(crate) fn reset(battle: &mut BattleOwner) {
    // This reset cannot reach the bots: the dropped rules' goal bots wait for
    // the next tail or rules installation to hand their bots back.
    if let Some(bots) = take_goal_bots(battle) {
        battle.parked_goal_bots.push(*bots);
    }
    battle.bot_phase = if battle.parked_goal_bots.is_empty() {
        crate::ai::owned::entry::native_phase_in::<false>
    } else { retire_before_phase };
    battle.soldier_phase = f3::released_step_in;
    battle.tail = None;
    battle.capture_classes = super::registry::Registry::new();
    battle.capture_teams.clear();
    battle.capture_limits.clear();
    battle.rule_events = None;
    battle.unit_ai_damage_thresholds.clear();
    battle.death_tickets = super::rules::DeathTickets::Conquest;
}

/// The goal bots of the installed rules, when they have a goal table.
pub(crate) fn goal_bots(battle: &mut BattleOwner) -> Option<&mut crate::ai::goals::GoalController> {
    match &mut battle.tail.as_mut()?.owner.tail.rules {
        RuleSet::Conquest => None,
        RuleSet::EventDriven(mode) => mode.goal_bots(),
    }
}

pub(crate) fn soldier_inputs(battle: &mut BattleOwner) -> Option<&mut crate::ai::goals::SoldierInputs> {
    let RuleSet::EventDriven(mode) = &mut battle.tail.as_mut()?.owner.tail.rules else { return None };
    mode.soldier_inputs()
}

/// Take the installed rules' goal bots out, keeping every goal handle their
/// table issued out of later installations.
fn take_goal_bots(battle: &mut BattleOwner) -> Option<Box<crate::ai::goals::GoalController>> {
    let tail = battle.tail.as_mut()?;
    let RuleSet::EventDriven(mode) = &mut tail.owner.tail.rules else { return None };
    mode.take_goal_bots()
}

/// Hand back the bots of goal bots whose rules are gone. False while the
/// bots cannot be reached; those goal bots then wait for the next try.
fn retire_parked_in(w: &mut Root) -> bool {
    while let Some(mut bots) = w.battle.parked_goal_bots.pop() {
        if !crate::ai::goals::api::retire_in(w, &mut bots) {
            w.battle.parked_goal_bots.push(bots);
            return false;
        }
    }
    true
}

/// A reset can happen inside a physical callback while the AI is on loan.
fn retire_before_phase(w: &mut Root) -> u32 {
    if !retire_parked_in(w) { return 0; }
    if let Some(ai) = w.ai.battle_mut() { ai.runtime.core.goal_publications(false); }
    w.battle.bot_phase = crate::ai::owned::entry::native_phase_in::<false>;
    (w.battle.bot_phase)(w)
}

/// Install `rules` as an admitted selection would.
#[cfg(test)]
pub(crate) fn install_rules_for_test(w: &mut Root, mut rules: RuleSet) -> Option<()> { try_install(w, &mut rules) }

pub(crate) fn event_rules_mut(w: &mut Root) -> Option<&mut super::rules::events::EventDriven> {
    event_rules_mut_in(&mut w.battle)
}

pub(crate) fn event_rules_mut_in(battle: &mut BattleOwner) -> Option<&mut super::rules::events::EventDriven> {
    match &mut battle.tail.as_mut()?.owner.tail.rules {
        RuleSet::EventDriven(mode) => Some(mode),
        RuleSet::Conquest => None,
    }
}

/// Whether the mission's script has yet to set the battle up: it gives posts to their sides on its first tick, and
/// those it destroys are gone after its second. Never in a battle without one.
pub(crate) fn mission_setting_up_in(battle: &BattleOwner) -> bool {
    event_rules_in(battle).and_then(|rules| rules.mission()).is_some_and(|(script, _)| script.host().tick < 2)
}

/// Whether `point` lies outside the map's boundary; never where the map has none.
pub(crate) fn outside_in(battle: &BattleOwner, point: &[f64; 3]) -> bool {
    battle.tail.as_ref().is_some_and(|tail| tail.owner.tail.battlefield.outside(point))
}

#[cfg(test)]
pub(crate) fn battlefield_mut_for_test(w: &mut Root) -> Option<&mut Battlefield> {
    Some(&mut w.battle.tail.as_mut()?.owner.tail.battlefield)
}

pub(crate) fn select_rules(w: &mut Root, family: bfe_family::GameFamily, mode: &str,
    parameters: super::rules::ModeParameters, objects: Vec<super::rules::objects::NamedObject>) -> super::rules::objects::RuleResult<()> {
    select_rules_with_ctf(w, family, mode, parameters, objects, None)
}

/// Select the rules with the flags and regions of a map that has flags.
pub(crate) fn select_rules_with_ctf(w: &mut Root, family: bfe_family::GameFamily, mode: &str,
    parameters: super::rules::ModeParameters, objects: Vec<super::rules::objects::NamedObject>,
    ctf: Option<Box<super::ctf::Ctf>>) -> super::rules::objects::RuleResult<()> {
    if w.battle.tail.is_none() { return Err(super::rules::objects::RuleError::NotAvailable); }
    let objects = super::rules::objects::MissionObjects::admitted(w, objects);
    use super::rules::objects::RuleError;
    if w.battle.prepared_mission.is_some() {
        if !w.battle.rule_request.as_ref().is_some_and(|r| r.family == family && r.mode == mode && r.parameters == parameters) {
            return Err(RuleError::InvalidValue);
        }
        let mut staged = w.battle.prepared_mission.take().unwrap();
        if let RuleSet::EventDriven(mode) = staged.as_mut() {
            mode.admit_objects(objects, parameters.score_limit);
            mode.admit_ctf(ctf);
        }
        if try_install(w, &mut staged).is_none() {
            w.battle.prepared_mission = Some(staged);
            return Err(RuleError::LimitReached);
        }
        w.battle.rule_request = None;
        return Ok(());
    }
    let mut rules = RuleSet::select(family, mode, parameters, w.battle.rule_factory.as_deref(), objects)?;
    if let RuleSet::EventDriven(mode) = &mut rules { mode.admit_ctf(ctf); }
    if matches!(&rules, RuleSet::EventDriven(r) if r.mission().is_some()) { return Err(RuleError::InvalidValue); }
    try_install(w, &mut rules).ok_or(RuleError::LimitReached)
}

impl Root {
    pub(crate) fn observe_local_mission_transitions(&mut self) {
        if let Some(tail) = &mut self.battle.tail {
            if let RuleSet::EventDriven(mode) = &mut tail.owner.tail.rules {
                mode.observe_transitions();
            }
        }
    }
}

/// Whether a battle's rules leave room for one more alive of a class of the
/// human roster: always in a battle without a mission.
pub(crate) fn wire_class_room_in(battle: &BattleOwner, store: &Store, team: usize, class: StrId) -> bool {
    event_rules_in(battle).is_none_or(|rules| rules.has_room(store, team, class))
}
/// Whether soldiers of a class take command posts (heroes of the 2004 game do not).
pub(crate) fn captures_posts_in(battle: &BattleOwner, class: crate::store::DefId) -> bool {
    battle.capture_classes.captures(class)
}
/// Whether a bot on foot counts toward `post`, as the next step of its meter decides it: by the mission's word on
/// his life, else by his class, unless the mission keeps his team's bots from the post.
pub(crate) fn bot_captures_in(battle: &BattleOwner, s: &Store, bot: crate::store::Ref<Unit>, post: Option<SpawnPost>) -> bool {
    let Some(body) = s.unit.get(bot) else { return false };
    let limits = &battle.capture_limits;
    let life = body.character.and_then(|character| limits.life(s, character.slot, bot));
    life.unwrap_or_else(|| captures_posts_in(battle, body.class_def))
        && !matches!(post, Some(SpawnPost::Post(post)) if limits.bars(post, body.team))
}
/// Copy the mission's limits for the bots, who ask while the rules are lent out.
fn copy_capture_limits(limits: &mut super::registry::CaptureLimits, rules: &RuleSet) {
    limits.clear();
    let RuleSet::EventDriven(mode) = rules else { return };
    let Some((script, _)) = mode.mission() else { return };
    let campaign = &script.host().campaign;
    limits.lives.extend(campaign.unit_capture.iter().map(|(slot, (key, allowed))| (*slot, key.clone(), *allowed)));
    limits.posts.extend(campaign.capture.iter().filter_map(|(_, post, teams)| Some(((*post)?, *teams))));
}
/// The team a soldier of `team` takes command posts for: 0 for a friend of both armies, who takes them for nobody.
pub(crate) fn capture_team_in(battle: &BattleOwner, team: f64) -> f64 {
    if team >= 0.0 && team.fract() == 0.0 {
        battle.capture_teams.get(team as usize).copied().flatten().unwrap_or(team)
    } else { team }
}
pub(crate) fn event_rules_in(battle: &BattleOwner) -> Option<&super::rules::events::EventDriven> {
    match &battle.tail.as_ref()?.owner.tail.rules {
        RuleSet::EventDriven(mode) => Some(mode),
        RuleSet::Conquest => None,
    }
}

/// One team's row of [`Root::team_census`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamCensus {
    pub roster: u32,
    pub alive: u32,
    pub kills: u32,
    pub deaths: u32,
    /// Command posts the team holds.
    pub posts: u32,
    /// Of the living, heroes.
    pub heroes: u32,
}

/// The human's soldier as [`Root::human_body`] reports it: where he stands, which way he looks, his team,
/// whether he lives and the seat he holds (the vehicle's place in the store and the seat's index).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HumanBody {
    pub position: [f64; 3],
    pub aim_yaw: f64,
    pub aim_pitch: f64,
    pub team: u32,
    pub alive: bool,
    pub health: f64,
    /// The vehicle's place in the store and the seat's index.
    pub seat: Option<(u32, u32)>,
}

/// One living soldier of [`Root::living_soldiers`]: his character's slot, his body's slot and generation
/// (a new life has a new body), his team, where he is and whether he is in a seat.
/// One character as [`Root::roster_sight`] shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RosterSight<'a> {
    pub name: &'a str,
    pub team: i32,
    pub human: bool,
    pub hero: bool,
    pub kills: i32,
    pub deaths: i32,
    pub tally: Option<super::rules::awards::PlayerTally>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LivingSoldier {
    pub character: u32,
    pub body: (u32, u32),
    pub team: u32,
    pub position: [f64; 3],
    pub seated: bool,
}

impl Root {
    pub fn event_rules(&self) -> Option<&super::rules::events::EventDriven> { event_rules_in(&self.battle) }
    pub fn event_rules_mut(&mut self) -> Option<&mut super::rules::events::EventDriven> { event_rules_mut_in(&mut self.battle) }

    /// Version-local checksum of the quiescent mission authority and its native inputs.
    /// Physics and combat publications have their own replay digest.
    pub fn mission_digest(&self) -> Option<Wide> {
        let rules = self.event_rules()?;
        let mut h = super::script::state::MissionDigest::new();
        h.field(&rules.mission()?.0.authoritative_digest());
        rules.digest_into(&mut h);
        self.battle.rule_events.as_ref()?.digest_into(&mut h);
        if !self.battle.unit_ai_damage_thresholds.is_empty() {
            h.field(&self.battle.unit_ai_damage_thresholds);
        }
        crate::units::f3_hulls::digest_mission(&self.units,&mut h);
        crate::units::f3_props::digest_mission(self, &mut h);
        let s = &self.sim.store;
        h.field(&(&s.spawning.wave,&s.spawning.wave_countdown,&s.battle.reinforcements,s.battle.over,s.battle.loser));
        h.field(&s.spawning.teams);
        for row in rules.named_objects().iter() {
            h.field(row);
            let life=super::native_actions::current(self,s,&row.object);
            h.field(&life);
            if let Ok(object)=life {
                h.field(&super::native_actions::object_state(self,s,&object));
                h.field(&super::native_actions::shields(self,s,&object));
            }
        }
        for r in &s.spawning.characters {
            if let Some(c)=s.character.get(*r) {
                h.field(&(r,c.unit,c.team,c.human,c.hero,c.kills,c.class_name,&c.spawn));
                if let Some(body) = c.unit.and_then(|unit| s.unit.get(unit)) {
                    h.field(&(body.character, body.class_name, body.alive, body.combat.dead,
                        body.combat.health, body.combat.max_health));
                }
            }
        }
        Some(h.finish())
    }

    /// The battle's flags as a HUD shows them (none without flags).
    pub fn flag_sights(&self, out: &mut Vec<super::ctf::FlagSight>) {
        out.clear();
        let Some(ctf) = self.event_rules().and_then(|rules| rules.ctf()) else { return };
        let s = &self.sim.store;
        out.extend(ctf.flags.iter().filter(|f| !f.removed).map(|f| super::ctf::FlagSight {
            team: f.team as u8,
            position: f.position,
            carrier: f.carrier.and_then(|r| {
                let slot = s.battle.characters.iter().position(|c| *c == r)?;
                Some((slot, s.character.get(r)?.team as u8))
            }),
            dropped: f.dropped,
            home_in: (f.dropped && f.dropped_left.is_finite()).then_some(f.dropped_left.max(0.0)),
            map_icon: f.map_icon.clone(),
            map_scale: f.map_scale,
            geometry: if f.carrier.is_some() { f.carried_geometry.clone() } else { f.geometry.clone() },
        }));
    }

    /// A flag's position or the centre of a marked region. In one-flag space
    /// battles a building can identify the region that contains it.
    pub fn marker_sights(&self, out: &mut Vec<super::script::state::MarkerSight>) {
        use super::rules::events::ObjectHandle;
        use super::script::state::{MarkerOn, MarkerSight};
        out.clear();
        let Some(view) = self.mission_view() else { return };
        let Some(ctf) = view.rules.ctf() else { return };
        let gate = |name: &str| {
            if !ctf.space || ctf.gameplay != super::ctf::Gameplay::OneFlag { return None }
            let ObjectHandle::Prop(h) = view.rules.named_objects().find(name).ok()? else { return None };
            if h.kind != F4ObjectKind::Building { return None }
            let live = super::f4::live_if(&self.battle)?;
            let m = &live.buildings.get(h)?.settings.matrix.elements;
            ctf.marked_gate([m[12], m[13], m[14]])
        };
        for m in &view.host.map_markers {
            let (position, region) = match &m.on {
                MarkerOn::Entity(name) => match ctf.flag(name.as_bytes()) {
                    Some(i) => (Some(ctf.flags[i as usize].position), false),
                    None => (gate(name), true),
                },
                MarkerOn::Region(r) => (ctf.regions.get(*r as usize).map(|r| r.centre), true),
            };
            if let Some(position) = position {
                out.push(MarkerSight { position, icon: m.icon.clone(), size: m.size, team: m.team, color: m.color.clone(), region });
            }
        }
    }

    pub fn mission_state(&self) -> Option<(&super::script::ScriptRules, &[super::rules::awards::PersonalScore])> {
        self.event_rules()?.mission()
    }

    pub fn mission_view(&self) -> Option<super::script::MissionView<'_>> {
        let rules = self.event_rules()?;
        Some(super::script::MissionView { host: rules.mission()?.0.host(), rules,
            battle: &self.sim.store.battle, human_spawn: &self.sim.store.human_spawn })
    }

    /// The battle's characters by team (index 0 to 3; a higher team counts as 3): how many the
    /// roster holds, how many have a living body, and their enemy kills and deaths. An observation for
    /// tests and tools; nothing in a battle reads it.
    pub fn team_census(&self) -> [TeamCensus; 4] {
        let s = &self.sim.store;
        let mut out = [TeamCensus::default(); 4];
        for r in &s.spawning.characters {
            let Some(c) = s.character.get(*r) else { continue };
            let row = &mut out[(c.team.max(0.) as usize).min(3)];
            row.roster += 1;
            if c.unit.and_then(|unit| s.unit.get(unit)).is_some_and(|body| body.alive && !body.combat.dead) {
                row.alive += 1;
                let class = c.unit.and_then(|u| s.unit.get(u)).map(|b| self.sim.strings.units(b.class_name));
                let hero_class = class.is_some_and(|n| String::from_utf16_lossy(n).contains("_hero_"));
                row.heroes += u32::from(c.hero == Some(true) || hero_class);
            }
            row.kills = row.kills.saturating_add(c.enemy_kills().max(0.) as u32);
            row.deaths = row.deaths.saturating_add(c.deaths.max(0.) as u32);
        }
        for r in &s.command_posts.posts {
            if let Some(post) = s.post.get(*r) {
                let row = &mut out[(post.team.max(0.) as usize).min(3)];
                row.posts += 1;
            }
        }
        out
    }

    /// Each character of the battle's list, in its order: its name, team, whether it is a person
    /// and plays a hero now, its displayed kills and deaths, and its 2005 tallies (flags captured, hero
    /// points, medals) if it has any. An observation for tests and tools.
    pub fn roster_sight(&self, mut visit: impl FnMut(RosterSight<'_>)) {
        let s = &self.sim.store;
        let tallies = self.event_rules().map(|rules| rules.player_tallies()).unwrap_or_default();
        for r in &s.battle.characters {
            let Some(c) = s.character.get(*r) else { continue };
            let name = c.name.map(|id| String::from_utf16_lossy(self.sim.strings.units(id))).unwrap_or_default();
            visit(RosterSight {
                name: &name, team: c.team as i32, human: c.human, hero: c.hero == Some(true),
                kills: c.net_kills() as i32, deaths: c.deaths as i32,
                tally: tallies.iter().find(|t| t.character == *r).copied(),
            });
        }
    }

    /// Each living soldier's character place and its arsenal: each weapon's class name, its
    /// medal fields (`MedalsTypeToUnlock`, `MedalsTypeToLock`, `ScoreForMedalsType`) and whether
    /// it is the one selected on its channel. An observation for tests and tools.
    pub fn soldier_arsenals(&self, mut visit: impl FnMut(usize, &str, &[(String, [f64; 3], bool)])) {
        let defs = crate::combat::module::defs_ref(&self.combat);
        let s = &self.sim.store;
        let mut row = Vec::new();
        for (place, r) in s.battle.characters.iter().enumerate() {
            let Some(c) = s.character.get(*r) else { continue };
            let Some(u) = c.unit.and_then(|u| s.unit.get(u)).filter(|u| u.alive && !u.combat.dead) else { continue };
            row.clear();
            for w in &u.combat.weapons {
                if !defs.weapons.has(w.def) { continue; }
                let level = defs.weapons.class(w.def).base();
                let name = level.field("class").str().or_else(|| level.field("weapon").str()).unwrap_or("").to_owned();
                let medal = |key: &str| { let v = level.field(key).num(); if v.is_nan() { -1.0 } else { v } };
                let channel = (0..2).find(|&c| w.in_channel(&defs.weapons, c as f64)).unwrap_or(0);
                let selected = u.combat.weapons.iter().filter(|o| o.in_channel(&defs.weapons, channel as f64))
                    .position(|o| std::ptr::eq(o, w)).is_some_and(|i| i as f64 == u.combat.selected[channel]);
                row.push((name, [medal("MedalsTypeToUnlock"), medal("MedalsTypeToLock"), medal("ScoreForMedalsType")], selected));
            }
            let class = String::from_utf16_lossy(self.sim.strings.units(u.class_name));
            visit(place, &class, &row);
        }
    }

    /// Every living soldier's unit slot, life, team and feet: an observation
    /// for tests and tools.
    pub fn soldier_spots(&self) -> Vec<(u32, f64, f64, [f64; 3])> {
        self.sim.store.unit.iter().filter(|(_, u)| u.alive && !u.removed && !u.combat.dead).filter_map(|(r, u)| match &u.soldier {
            crate::gen::UnitBody::Soldier(body) => Some((r.slot, u.generation, u.team, body.position)),
            _ => None,
        }).collect()
    }

    /// The damage a second a 2005 damage region a sphere (centre `c`, radius `r`) reaches into does to a kind of
    /// health (0 person, 1 animal, 2 droid, 3 vehicle, 4 building); 0 elsewhere. An observation for tests and
    /// tools; nothing in a battle reads it.
    pub fn region_damage_at(&self, c: [f64; 3], r: f64, kind: usize) -> f64 {
        self.fleet.map.as_ref().map_or(0.0, |m| m.region_damage(&three::Vector3::new(c[0], c[1], c[2]), r, kind))
    }

    /// The 2005 navigation's refused ground routes so far, counted by
    /// [`crate::ai::nav::swbf2::RouteRefusal`] in its order; None without it.
    pub fn route_refusals(&self) -> Option<[u32; 6]> {
        self.ai.battle()?.state.navigation.nav.swbf2.as_ref().map(|s| s.refusals.0)
    }

    /// Every vehicle of the battle, in store order: its class name, whether it lives, and how many of its
    /// seats are held. An observation for tests and tools; nothing in a battle reads it.
    pub fn vehicle_census(&self, mut visit: impl FnMut(&[u16], bool, usize)) {
        for (_, v) in self.sim.store.vehicle.iter() {
            visit(self.sim.strings.units(v.name), v.alive, v.seats.iter().filter(|seat| seat.lease.is_some()).count());
        }
    }

    /// Every vehicle of the battle, in store order: its place in the store, its class name, whether it
    /// lives, its position and its health. An observation for tests and tools; nothing in a battle reads it.
    pub fn vehicle_positions(&self, mut visit: impl FnMut(u32, &[u16], bool, [f64; 3], f64)) {
        for (r, v) in self.sim.store.vehicle.iter() {
            visit(r.slot, self.sim.strings.units(v.name), v.alive, v.position, v.health);
        }
    }

    /// The side that holds the vehicle at this place in the store. An observation for tests and tools.
    pub fn vehicle_team(&self, slot: u32) -> Option<f64> {
        self.sim.store.vehicle.iter().find(|(r, _)| r.slot == slot).and_then(|(_, v)| v.team)
    }

    /// Every mounted turret of the battle, in the order a turret record counts them: where it stands,
    /// whether it stands built, whose unit slot mans it, and its aim (yaw from its heading, pitch, up
    /// positive) and its gun's two angles. An observation for tests and tools.
    pub fn turret_aims(&self, mut visit: impl FnMut(usize, [f64; 3], bool, Option<u32>, [f64; 4])) {
        use crate::vehicles::module::f2::live_seats;
        if live_seats::wire_turret_count_in(&self.fleet) == 0 { return; }
        let seats = live_seats::seats_ref(&self.fleet);
        for (index, t) in seats.crews.turrets.iter().enumerate() {
            let p = t.desc.position;
            visit(index, [p.x, p.y, p.z], t.alive, t.lease.and(t.gunner), [t.yaw, t.pitch, t.gun_yaw, t.gun_pitch]);
        }
    }

    /// A 2005 ground hull's boost energy, whether it boosts and whether its bar is spent, by its place in
    /// the store; None for a hull without a boost. An observation for tests and tools.
    pub fn vehicle_boost(&self, hull: u32) -> Option<(f64, bool, bool)> {
        let (_, v) = self.sim.store.vehicle.iter().find(|(r, _)| r.slot == hull)?;
        if v.flying { return None; }
        Some((v.power?, v.boosting == Some(true), v.boost_exhausted == Some(true)))
    }

    /// Every living vehicle with a seat held: its place in the store, its class name, its speed, the
    /// stick inputs its pilot gave (forward, right) and whether it sleeps. An observation for tests and
    /// tools; nothing in a battle reads it.
    pub fn vehicle_drive(&self, mut visit: impl FnMut(u32, &[u16], f64, f64, f64, bool)) {
        for (r, v) in self.sim.store.vehicle.iter() {
            if !v.alive || !v.seats.iter().any(|seat| seat.lease.is_some()) { continue; }
            let speed = (v.velocity[0].powi(2) + v.velocity[1].powi(2) + v.velocity[2].powi(2)).sqrt();
            visit(r.slot, self.sim.strings.units(v.name), speed, v.forward_input, v.right_input, v.sleeping == Some(true));
        }
    }

    /// Each character that sits in a vehicle's seat: the vehicle's place in the store, the character's
    /// place, its enemy kills so far and the vehicle's class name. An observation for tests and tools; nothing
    /// in a battle reads it.
    pub fn crew_kills(&self, mut visit: impl FnMut(u32, u32, f64, &[u16])) {
        let s = &self.sim.store;
        for (hull, v) in s.vehicle.iter() {
            for seat in &v.seats {
                let Some(lease) = seat.lease.and_then(|l| s.seat_lease.get(l)) else { continue };
                let Some(character) = lease.unit.and_then(|u| s.unit.get(u)).and_then(|u| u.character) else { continue };
                let Some(c) = s.character.get(character) else { continue };
                visit(hull.slot, character.slot, c.enemy_kills(), self.sim.strings.units(v.name));
            }
        }
    }

    /// Every command post of the battle: its name, its team, where it stands and whether it is active. An
    /// observation for tests and tools; nothing in a battle reads it.
    pub fn post_census(&self, mut visit: impl FnMut(&[u16], f64, [f64; 3], bool)) {
        for (_, post) in self.sim.store.post.iter() {
            visit(self.sim.strings.units(post.name), post.team, post.position, post.active);
        }
    }

    /// The human's soldier: where he stands and looks, his team and the seat he holds. An observation for tests
    /// and tools; nothing in a battle reads it.
    pub fn human_body(&self) -> Option<HumanBody> {
        let s = &self.sim.store;
        for r in &s.spawning.characters {
            let Some(c) = s.character.get(*r) else { continue };
            if !c.human { continue; }
            let Some(body) = c.unit.and_then(|u| s.unit.get(u)) else { continue };
            let crate::gen::UnitBody::Soldier(soldier) = &body.soldier else { continue };
            let seat = body.seat.and_then(|l| s.seat_lease.get(l)).and_then(|l| Some((l.vehicle?.slot, l.index as u32)));
            return Some(HumanBody { position: soldier.position, aim_yaw: soldier.aim_yaw, aim_pitch: soldier.aim_pitch,
                team: c.team.max(0.) as u32, alive: body.alive && !body.combat.dead, health: body.combat.health, seat });
        }
        None
    }

    /// Each mounted weapon of a vehicle: its seat, its place in the seat, the rounds it has emitted, and the damage
    /// and velocity of the ordnance it fires. An observation for tests and tools; nothing in a battle reads it.
    pub fn vehicle_weapons(&self, slot: u32, mut visit: impl FnMut(usize, usize, u32, f64, f64)) {
        crate::vehicles::module::f2::firing::live::weapon_census_in(self, slot, |seat, weapon, fired, def| {
            let (damage, velocity) = def.and_then(|d| crate::ordnance::module::ordnance_damage_velocity_in(&self.ordnance, d)).unwrap_or((0.0, 0.0));
            visit(seat, weapon, fired, damage, velocity);
        });
    }

    /// Every vehicle's attitude: its place in the store, its class name, whether it lives, whether any seat is held,
    /// where it is, its tilt and roll (radians) and how far its up points up (1 upright, 0 on its side, -1 upside
    /// down). An observation for tests and tools; nothing in a battle reads it.
    pub fn vehicle_attitudes(&self, mut visit: impl FnMut(u32, &[u16], bool, bool, [f64; 3], f64, f64, f64)) {
        for (r, v) in self.sim.store.vehicle.iter() {
            let q = v.quaternion;
            let up = 1.0 - 2.0 * (q[0] * q[0] + q[2] * q[2]);
            let crewed = v.seats.iter().any(|seat| seat.lease.is_some());
            visit(r.slot, self.sim.strings.units(v.name), v.alive, crewed, v.position, v.tilt, v.roll, up);
        }
    }

    /// A vehicle's heading (radians), its speed, whether it flies and its height above the floor under it. An
    /// observation for tests and tools; nothing in a battle reads it.
    pub fn vehicle_heading(&self, slot: u32) -> Option<(f64, f64, bool)> {
        let (_, v) = self.sim.store.vehicle.iter().find(|(r, _)| r.slot == slot)?;
        Some((v.yaw, (v.velocity[0].powi(2) + v.velocity[1].powi(2) + v.velocity[2].powi(2)).sqrt(), v.flying))
    }

    /// A vehicle's seats: for each, whether it is held, its aim and its limits, whether its lease is the local
    /// human's and the trigger levels the lease holds. An observation for tests and tools; nothing in a battle
    /// reads it.
    pub fn vehicle_seats(&self, slot: u32, mut visit: impl FnMut(usize, bool, f64, f64, [f64; 2], Option<[f64; 2]>, Option<bool>, [bool; 2])) {
        let s = &self.sim.store;
        let Some((_, v)) = s.vehicle.iter().find(|(r, _)| r.slot == slot) else { return };
        for (i, seat) in v.seats.iter().enumerate() {
            let limits = v.seat_views.get(i).map(|view| (view.pitch_limits, view.yaw_limits));
            let (pitch, yaw) = limits.unwrap_or(([0.0; 2], None));
            let lease = seat.lease.and_then(|l| s.seat_lease.get(l));
            visit(i, seat.lease.is_some(), seat.aim_yaw, seat.pitch, pitch, yaw, v.seat_leases.get(i).and_then(|l| l.human),
                lease.map_or([false; 2], |l| [l.input.held.first().copied().unwrap_or(false), l.input.held.get(1).copied().unwrap_or(false)]));
        }
    }

    /// Every living soldier of the battle's characters, in roster order. An observation for tests and
    /// tools; nothing in a battle reads it.
    pub fn living_soldiers(&self, out: &mut Vec<LivingSoldier>) {
        out.clear();
        let s = &self.sim.store;
        for r in &s.spawning.characters {
            let Some(c) = s.character.get(*r) else { continue };
            let Some((unit, body)) = c.unit.and_then(|u| s.unit.get(u).map(|b| (u, b))) else { continue };
            if !body.alive || body.combat.dead { continue; }
            let crate::gen::UnitBody::Soldier(soldier) = &body.soldier else { continue };
            out.push(LivingSoldier { character: r.slot, body: (unit.slot, unit.gen), team: c.team.max(0.) as u32,
                position: soldier.position, seated: body.seat.is_some() });
        }
    }

}

#[cfg(test)]
fn set_rules(w: &mut Root, mut rules: RuleSet) -> Option<()> { try_install(w, &mut rules) }

fn try_install(w: &mut Root, rules: &mut RuleSet) -> Option<()> {
    let capacity = w.battle.tail.as_ref()?.capacity;
    // Everything that can fail comes first: a failed installation leaves the
    // installed rules and their goal bots as they are.
    let producer = match &mut *rules {
        RuleSet::Conquest => None,
        RuleSet::EventDriven(mode) => {
            if w.ai.battle_on_loan() || !mode.accepts_goal_handles(&w.goal_handles()) { return None; }
            let producer = mode.prepare(capacity)?;
            let epoch = w.battle.goal_installations.checked_add(1)?;
            if let Some(bots) = mode.goal_bots() {
                let (characters, regions) = crate::ai::goals::api::admission_in(w)?;
                bots.reserve_seekers(w.sim.store.command_posts.posts.len(), characters)?;
                bots.admit(characters, regions, epoch)?;
            } else {
                let characters = w.ai.battle().map_or(0, |ai| ai.character_capacity())
                    .max(w.sim.store.character.slots() as usize);
                mode.prepare_unassigned_inputs(characters, epoch)?;
            }
            let targets = w.ai.battle().map_or(0, |ai| ai.state.identity_capacity());
            mode.soldier_inputs()?.reserve_targets(targets)?;
            Some(producer)
        }
    };
    // The replaced rules' goal bots hand their bots back before the new rules
    // take over; while that cannot happen, the installation is refused.
    if !retire_parked_in(w) {
        return None;
    }
    if let Some(mut bots) = take_goal_bots(&mut w.battle) {
        if !crate::ai::goals::api::retire_in(w, &mut bots) {
            if let Some(RuleSet::EventDriven(mode)) = w.battle.tail.as_mut().map(|t| &mut t.owner.tail.rules) {
                mode.restore_goal_bots(bots);
            }
            return None;
        }
    }
    if matches!(&*rules, RuleSet::EventDriven(_)) {
        w.battle.goal_installations += 1;
        w.sim.store.battle.reinforcements.reserve(super::spawning::TEAM_COUNT);
    }
    if producer.as_ref().is_some_and(|p| p.mission_events()) { crate::units::f3_hulls::prepare_mission(&mut w.units); }
    let battle = &mut w.battle;
    let tail = battle.tail.as_mut()?;
    battle.rule_events = producer;
    battle.unit_ai_damage_thresholds.clear();
    battle.death_tickets = match rules {
        RuleSet::Conquest => super::rules::DeathTickets::Conquest,
        RuleSet::EventDriven(_) => super::rules::DeathTickets::Handler,
    };
    if let Some(ai) = w.ai.battle_mut() {
        ai.runtime.core.goal_publications(matches!(&*rules, RuleSet::EventDriven(mode) if mode.has_goal_bots()));
    }
    battle.soldier_phase = if battle.melee_driver.is_some() && matches!(&*rules, RuleSet::EventDriven(_)) {
        f3::goal_step_in
    } else { f3::released_step_in };
    battle.bot_phase = match &mut *rules {
        RuleSet::EventDriven(_) => crate::ai::owned::entry::native_phase_in::<true>,
        _ => crate::ai::owned::entry::native_phase_in::<false>,
    };
    tail.owner.tail.rules = std::mem::replace(rules, RuleSet::Conquest);
    Some(())
}

/// captureWorldSummaries reads the same prepared human roster without
/// running a spawn choice, advancing a queue or consuming a random draw.
pub(crate) fn wire_roster_in(battle: &BattleOwner, team: usize) -> &[StrId] {
    battle.tail.as_ref().expect("prepared battle tail").human.human.prepared.rosters.get(team).map_or(&[], Vec::as_slice)
}
/// The same roster, or none before the battle's tail is prepared.
pub(crate) fn human_roster_in(battle: &BattleOwner, team: usize) -> &[StrId] {
    if battle.tail.is_none() {
        return &[];
    }
    wire_roster_in(battle, team)
}
// The pre-AI boundary also replaces CommandPosts.all's former JS refresh.
// State is lent out inside a tail; its World refreshes before its own hooks.
pub(crate) fn refresh_mobile_views_in(w: &mut Root){
    let Some(state)=({w.battle.tail.as_mut()}) else{return};
    super::fleet_posts::refresh_posts(&mut w.sim.store,&mut state.owner.prepared.pads);
    super::f4_core::mark_mobile(&mut w.battle);
}
/// Cold native roster construction follows tail content preparation. Bind
/// its new human before any lifecycle or human-spawn phase can observe it.
pub(crate) fn initial_human_in(battle: &mut BattleOwner, character:Option<crate::store::Ref<Character>>) {
    let state=state(battle);state.owner.prepared.local_character=character;
    state.human.human.prepared.character=character;
}
use super::stats::WorldText as Text;
pub(crate) struct Random(pub u32);
impl<W: super::spawning::RandomWorld + ?Sized> super::spawning::ContextDraws<W> for Random {
    fn next_in(&mut self, world: &mut W) -> f64 { world.random_next(self.0) }
}
pub fn f4_tail_init_in(w: &mut Root) -> Option<&[f64]> {
    assert!(
        f3::active_in(&w.units) && super::f4_core::active_in(&mut w.battle),
        "canonical unit and battle owners required"
    );
    // A new tail replaces the installed rules: their goal bots, and any whose
    // rules a reset dropped, hand their bots back first.
    if let Some(bots) = take_goal_bots(&mut w.battle) {
        w.battle.parked_goal_bots.push(*bots);
    }
    w.battle.soldier_phase = f3::released_step_in;
    w.battle.bot_phase = if retire_parked_in(w) {
        if let Some(ai) = w.ai.battle_mut() { ai.runtime.core.goal_publications(false); }
        crate::ai::owned::entry::native_phase_in::<false>
    } else {
        retire_before_phase
    };
    let (row, heap) = w.sim.calls.args();
    let cfg = F4TailSetup::take(row, heap);
    let edges: Vec<_> = cfg.boundary.polygons.into_iter().map(|p| p.edges).collect();
    let mut owner = Owner::new(
        &mut w.sim.store,
        Battlefield {
            boundary: crate::ai::nav::boundary::Boundary::from_edges(&edges),
        },
        cfg.local,
        cfg.classic,
        cfg.registry_capacity as usize,
        cfg.victim_capacity as usize,
    );
    owner.prepared.enhanced = cfg.enhanced;
    owner.prepared.local_character = cfg.character;
    owner.tail.reserve_spawn_points(cfg.point_capacity as usize);
    let posts = w.sim.store.post.len() + w.sim.store.mobile_posts.posts.len();
    let choices = Choices::new(
        posts,
        cfg.victim_capacity as usize,
        cfg.point_capacity as usize,
    );
    let human = human_world::Human::new(
        human_world::Prepared {
            character: cfg.character,
            classic: cfg.classic,
            rosters: cfg.rosters.into_iter().map(|r| r.classes).collect(),
            classes: cfg.classes,
            offer: None,
        },
        choices,
        cfg.command_capacity as usize,
        posts,
        cfg.point_capacity as usize,
    );
    let effects = [
        w.sim.strings.intern_str("explosion"),
        w.sim.strings.intern_str("med_explosion"),
        w.sim.strings.intern_str("small_explosion"),
    ];
    // The historical initialization call includes the default Conquest selection.
    w.battle.capture_classes = super::registry::Registry::new();
    w.battle.capture_teams.clear();
    w.battle.capture_limits.clear();
    w.battle.rule_events = None;
    w.battle.unit_ai_damage_thresholds.clear();
    w.battle.death_tickets = super::rules::DeathTickets::Conquest;
    super::f4_core::configure_tail(&mut w.battle, cfg.classic, cfg.local);
    {
        w.battle.tail = Some(State {
            owner,
            capacity: super::rules::events::BattleCapacity {
                registry: cfg.registry_capacity as usize,
                victims: cfg.victim_capacity as usize,
                buildings: super::f4::live_ref(&w.battle).buildings.len() + super::f4::live_ref(&w.battle).traps.len(),
                posts,
            },
            human: super::native_human::Driver {
                human,
                classic: cfg.classic,
                random: cfg.random,
                gameplay: cfg.gameplay,
                effects,
                spawn_index: cfg.spawn_index,
                fallback_path: cfg.fallback_path,
            },
            shell: Some(Store::default()),
            commands: Vec::with_capacity(cfg.command_capacity as usize),
            input: vec![0.0; cfg.command_capacity as usize * HsCommand::WORDS],
            random: cfg.random,
            gameplay: cfg.gameplay,
            effects,
        });
    }
    super::f4_live::descriptor_words(w)
}
#[cfg(test)]
/// HumanSpawn's commands share the tail owner's retained bank. Native hosts
/// publish a count and no address; Chromium keeps its existing typed view.
pub fn f4_tail_write_commands_in(w: &mut Root, commands: &[HsCommand]) -> bool {
    let Some(tail) = w.battle.tail.as_mut() else { return false };
    if commands.len() > tail.commands.capacity() || commands.len() > tail.input.len() / HsCommand::WORDS { return false; }
    // Check both owners before changing the command bank or its header.
    if w.battle.io.is_none() { return false; }
    for (row, command) in tail.input.chunks_exact_mut(HsCommand::WORDS).zip(commands) {
        command.put(row, &mut Vec::new());
    }
    let address = 0;
    let input = super::f4_live::tail_input_bank_mut_in(w).expect("checked tail input");
    input[F4TailInput::HUMAN_COMMANDS] = address as f64;
    input[F4TailInput::HUMAN_COUNT] = commands.len() as f64;
    true
}
pub fn f4_tail_commands_in(w: &mut Root) -> Option<&mut [f64]> {
    w.battle.tail.as_mut().map(|tail| &mut tail.input[..])
}
pub fn f4_tail_unit_class_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let c = F4UnitClass::take(row, heap);
    w.battle.capture_classes.class(c.def, c.captures);
    let p = &mut state(&mut w.battle).owner.prepared;
    p.registry.class(c.def, c.captures);
    p.observations.class(F4StatsClass {
        def: c.def,
        label: c.label,
    });
}
pub fn f4_tail_weapon_class_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let weapon = F4WeaponClass::take(row, heap);
    state(&mut w.battle).owner.prepared.observations.weapon(F4StatsWeapon {
        def: weapon.def,
        primary: weapon.primary,
        key: weapon.key,
        labels: weapon.labels,
    });
}
pub fn f4_tail_hull_class_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let h = F4HullClass::take(row, heap);
    state(&mut w.battle).owner.prepared.observations.hull(F4StatsHull {
        hull: h.hull,
        label: h.label,
    });
    // A landed transport is offered as the post named after its pad,
    // transport-<pad>, the name the entity registry and the spawn screen use
    // (flight/spawn.js transportPosts), not after the hull's class.
    let slot = w.sim.store.vehicle.get(h.hull).expect("prepared human hull").slot_index;
    let name = w.sim.strings.intern_str(&format!("transport-{}", jsrt::numfmt::number_to_string(slot)));
    state(&mut w.battle).human.human.choices.hull(h.hull, name);
}
pub fn f4_tail_post_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let p = F4PostSetup::take(row, heap);
    state(&mut w.battle)
        .human
        .human
        .choices
        .raw_post(p.post, p.raw_path);
}
pub fn f4_tail_pad_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let p = F4PadSetup::take(row, heap);
    let prepared = &mut state(&mut w.battle).owner.prepared;
    prepared.pads.adopt(p.index as usize, p.pad);
    for &r in &w.sim.store.mobile_posts.posts {
        let post = w.sim.store.mobile_post.get_mut(r).unwrap();
        if post.index == p.index as f64 {
            prepared.pads.reserve_post(p.index as usize, post);
        }
    }
}
pub fn f4_tail_hero_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let h = F4HeroSetup::take(row, heap);
    let names = &mut state(&mut w.battle).owner.prepared.hero_names;
    names.resize(names.len().max(h.class_name.0 as usize + 1), None);
    names[h.class_name.0 as usize] = h.name;
    super::f4_core::prepare_hero(&mut w.battle, h.class_name,h.name);
}
pub fn f4_tail_capture_team_in(w: &mut Root) {
    let (row, heap) = w.sim.calls.args();
    let c = F4CaptureTeam::take(row, heap);
    let table = &mut state(&mut w.battle).owner.prepared.captures;
    table.resize(table.len().max(c.team as usize + 1), None);
    table[c.team as usize] = Some(c.value);
    let table = &mut w.battle.capture_teams;
    table.resize(table.len().max(c.team as usize + 1), None);
    table[c.team as usize] = Some(c.value);
}
pub fn f4_tail_ready_in(w: &mut Root) -> Option<&[f64]> {
    super::f4_core::prepare_tail_publications(w);
    super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
    f3::publish_changed_in(w);
    super::f4_live::descriptor_words(w)
}
pub fn f4_tail_in(w: &mut Root) {
    let input = super::f4_live::tail_input(&mut w.battle);
    if w.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) {
        super::rules::hero_health::advance(w,input.dt);
        super::rules::hero_award::advance(w);
        super::rules::awards::medal_buffs(w);
        super::rules::awards::medal_arsenals(w);
        super::rules::awards::medal_endurance(w);
    }
    super::rules::post_change::advance(w);
    let mut state = {
        w.battle.tail
            .take()
            .expect("battle tail cannot reenter")
    };
    state.decode_commands(&input, &w.sim.strings);
    let outer = f3::external_in(w);
    f3::with_services_in(w, |w, services| {
        let mut services = services.expect("native battle body services");
        let mut shell = state.shell.take().unwrap();
        std::mem::swap(&mut shell, &mut w.sim.store);
        let mut lifecycle = Native {
            local: state.owner.local,
            // A server can reuse the dormant local Character's roster slot
            // for a network player. That player belongs to his connection's
            // body, even when the retained Character reference is identical.
            character: if input.server { None } else { state.owner.prepared.local_character },
            exact: None,
        };
        let mut actions = Actions { w,
            services:services.reborrow(),
            lifecycle: &mut lifecycle,
            human: &mut state.human,
            local: state.owner.local,
            effects: state.effects,
        };
        state.owner.step(
            &input,
            &mut shell,
            &Text,
            &state.commands,
            &mut actions,
            &mut Random(state.random),
            &mut Random(state.gameplay),
        );
        super::f4_core::mark_tail_in(&mut w.battle, &shell);
        std::mem::swap(&mut shell, &mut w.sim.store);
        state.shell = Some(shell);
    });
    copy_capture_limits(&mut w.battle.capture_limits, &state.owner.tail.rules);
    {
        w.battle.tail = Some(state);
    }
    // Let damage handlers see a depleted shield before its next recharge step.
    if w.space.is_some() || w.battle.rule_events.as_ref().is_some_and(|q| q.mission_events()) {
        crate::units::f3_props::advance_mission_shields(&mut w.units, input.dt);
    }
    outer.finish(w, true);
    super::f4_live::count_tail(w, input.human_count as usize);
}

/// Roster commands run outside the phase and borrow its prepared post/class
/// readers. Mutating services still install the canonical Store at AI hooks.
pub(crate) fn spawning<T>(w: &mut Root,
    s: &mut Store,
    mut services: crate::units::f3::WorldServices<'_>,
    run: impl FnOnce(
        &mut Store,
        &mut (dyn SpawnContext + '_),
        &mut dyn for<'w> super::spawning::ContextDraws<dyn SpawnContext + 'w>,
    ) -> T,
) -> T {
    let mut state = w.battle.tail.take().expect("idle battle tail");
    let local = state.owner.local;
    let mut lifecycle = Native {
        local,
        character: state.owner.prepared.local_character,
        exact: None,
    };
    let mut actions = Actions { w,
        services:services.reborrow(),
        lifecycle: &mut lifecycle,
        human: &mut state.human,
        local,
        effects: state.effects,
    };
    let mut world = super::owned_world::World {
        prepared: &mut state.owner.prepared,
        services: &mut actions,
        local,
        classic: state.owner.classic,
    };
    let result = run(s, &mut world, &mut Random(state.random));
    w.battle.tail = Some(state);
    result
}

/// Game.onRespawn is a stateful combat callback, before the live/tail slots.
/// It cannot be delayed with visual body notices to the end of a phase.
pub(crate) fn owns_player_in(w: &mut Root, unit:crate::store::Ref<Unit>)->bool {
    super::f4_core::owns_lifecycle_in(&mut w.battle) && state(&mut w.battle).owner.local==Some(unit)
}
pub(crate) fn auto_respawn_in(w: &mut Root, services:f3::WorldServices<'_>) {
    // A player taken off for a choice of his own (the hero, a change of unit) chooses on his screen.
    if w.battle.tail.as_ref().and_then(|s| s.owner.prepared.local_character).is_some_and(|c| w.battle.held_choice.contains(&c)) { return; }
    let mut state = w.battle.tail.take().expect("idle battle tail");
    let mut lifecycle=Native{local:state.owner.local,character:state.owner.prepared.local_character,exact:None};
    let mut shell = state.shell.take().expect("retained tail shell");
    std::mem::swap(&mut shell, &mut w.sim.store);
    state.human.auto_respawn(w,&mut shell,&mut state.owner.prepared,services,&mut lifecycle,state.owner.local);
    std::mem::swap(&mut shell, &mut w.sim.store);
    state.shell = Some(shell);
    w.battle.tail = Some(state);
    super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);
}

/// MultiplayerWorld.spawn uses the same prepared post facts as local human
/// choices. Network spawn points use the connection ordinal's fixed uniform;
/// choosing a fallback post uses one half, never a gameplay RNG draw.
/// `placed`: a change of unit at a post, made where the old soldier stood.
#[allow(clippy::too_many_arguments)]
pub(crate) fn connection_spawn(w: &mut Root, character:crate::store::Ref<Character>, previous:Option<crate::store::Ref<Unit>>,
    class:StrId, post:Option<StrId>,ordinal:f64,placed:Option<[f64;4]>,mut services:f3::WorldServices<'_>)->Option<(crate::store::Ref<Unit>,StrId)> {
    let team=w.sim.store.character.get(character)?.team;
    let mut state=w.battle.tail.take().expect("idle battle tail");
    let result=(|| {
    // The team's roster, or the hero while the battle offers it to this character.
    if !state.human.human.prepared.rosters.get(team as usize).is_some_and(|r|r.contains(&class))
        && super::rules::hero_award::offered_class(w,character).is_none_or(|(_,hero)|hero!=class) {return None;}
    let awaiting_post_load = state.owner.tail.rules.awaiting_post_load();
    // A 2004 droideka passes over a spawn path point a living hull covers, as a bot's does.
    let clear_hulls=!w.battle.has_rule_events() && f3::class_body_in(w,class).is_some_and(|b|matches!(b,f3::ClassBody::Droideka{..}));
    let mut lifecycle=Native{local:None,character:None,exact:None};let mut human=super::native_human::NoHuman;
    let mut actions=Actions{w,services:services.reborrow(),lifecycle:&mut lifecycle,human:&mut human,local:None,effects:state.effects};
    let mut world=super::owned_world::World{prepared:&mut state.owner.prepared,services:&mut actions,local:None,classic:state.owner.classic};
    let choices=&mut state.human.human.choices;
    let mut shell=state.shell.take().expect("retained tail shell");
    std::mem::swap(&mut shell,&mut world.services.w.sim.store);
    let choice=(|| {
    // A change of unit at a post: the new soldier is made where the old one stood (no spawn point of its own).
    if let (Some(point), Some(name)) = (placed, post) { return Some((point, name)); }
    // Landed transports use the original ground-normal admission test.
    choices.begin_with(&mut shell,&mut world,|world,at,body| {
        let w = &mut *world.services.w;
        let world_id = f3::collision_world_in(&w.units);
        crate::units::native::ordnance_cast_in(w, world_id,[at.x,at.y,at.z],[0.,-1.,0.],12.,Some(body),true,false)
            .map(|hit|(three::Vector3::new(hit.point[0],hit.point[1],hit.point[2]),three::Vector3::new(hit.normal[0],hit.normal[1],hit.normal[2])))
    });
    let index=pick_connection_post(choices,&world.services.w.units,awaiting_post_load,team,post,previous)?;
    let point=choices.point_with(&shell,index,team,&mut world,|world,a,b|f3::relation_in(&world.services.w.units,a,b),||(ordinal*0.381966)%1.0)?;
    let point=if clear_hulls {choices.clear_of_hulls(&shell,index,team,point)} else {point};
    let name=choices.name(index);
    Some((point, name))
    })();
    std::mem::swap(&mut shell,&mut world.services.w.sim.store);
    state.shell=Some(shell);
    let (point,name)=choice?;
    let w=&mut *world.services.w;
    let position=if w.battle.has_rule_events() {
        super::native_actions::settle_spawn_in(w,[point[0],point[1],point[2]])
    } else {
        super::native_actions::unbury_spawn_in(w,[point[0],point[1],point[2]])
    };
    let was_alive=previous.and_then(|r|w.sim.store.unit.get(r)).is_some_and(|u|u.alive);
    let unit=super::f4_factory::player(w,&F4PlayerRequest{character:Some(character),body:previous,class_name:class,
        post:Some(name),position,yaw:point[3],local:false},world.services.services.reborrow())?;
    if placed.is_some() { f3::place_exactly_in(w, unit, [point[0], point[1], point[2]]); }
    let c=w.sim.store.character.get_mut(character).unwrap();c.unit=Some(unit);c.class_name=Some(class);
    if let Some(spawn)=&mut c.spawn {spawn.ready=false;spawn.timer=f64::INFINITY;}
    if !was_alive {if let Some(team)=w.sim.store.spawning.teams.iter_mut().find(|row|row.index==team) {team.living+=1.0;}}
    super::f4_core::mark_character_in(&mut w.battle, character);
    let u=w.sim.store.unit.get_mut(unit).unwrap();u.combat.player=true;
    let p=u.position();
    F4SpawnNotice{key:F3UnitKey::of(unit,u),unit,character:Some(character),class_name:class,
        post:Some(name),team:u.team,position:[p.x,p.y,p.z],local:false}.emit(&mut w.sim.events);
    Some((unit,name))
    })();
    w.battle.tail=Some(state);
    result
}

fn pick_connection_post(
    choices: &super::human_posts::Choices,
    units: &crate::units::owner::Units,
    awaiting_post_load: bool,
    team: f64,
    post: Option<StrId>,
    previous: Option<crate::store::Ref<Unit>>,
) -> Option<usize> {
    choices.choose(team, post, |a, b| f3::relation_in(units, a, b), || 0.5).or_else(|| {
        (previous.is_none() && awaiting_post_load)
            .then(|| choices.pre_start_fallback(team))
            .flatten()
    })
}

/// StubAI's body request is an explicit command outside the owned AI span.
/// Its native lifecycle shares waves' credit, body and spawn-notice ordering.
pub fn f4_unit_spawn_in(w: &mut Root)->i32 {
    use super::native_actions::Lifecycle;
    let (row,heap)=w.sim.calls.args();let input=F4UnitSpawn::take(row,heap);
    let Some(character)=super::f4_core::resolve(&mut w.battle, &w.sim.store,&input.target) else{return -1};
    if input.post.life!=1. {return -1;}
    let post=match input.post.kind {
        F4ObjectKind::Post=>{let r=crate::store::Ref::new(input.post.slot,input.post.generation);if !w.sim.store.post.contains(r){return -1};SpawnPost::Post(r)},
        F4ObjectKind::MobilePost=>{let r=crate::store::Ref::new(input.post.slot,input.post.generation);if !w.sim.store.mobile_post.contains(r){return -1};SpawnPost::MobilePost(r)},
        _=>return -1,
    };
    super::f4_live::count_external(&mut w.battle, F4UnitSpawn::WORDS);
    let outer=f3::external_in(w);
    let state=state(&mut w.battle);let mut lifecycle=Native{local:state.owner.local,character:state.owner.prepared.local_character,exact:None};
    let unit=f3::with_services_in(w, |w, services|lifecycle.spawn(w,character,Some(input.class_name),post,input.position,Some(input.yaw),services.expect("native spawn body services")));
    super::f4_core::mark_tail_in(&mut w.battle, &w.sim.store);outer.finish(w, true);
    unit.map_or(-1,|r|r.slot as i32)
}

impl State {
    fn decode_commands(&mut self, input: &F4TailInput, strings: &crate::store::Strings) {
        // Clamp at the owner as well as the JS writer. A stale or oversized
        // count must never index the adjacent phase input or grow the command list.
        let count = (input.human_count as usize).min(self.commands.capacity()).min(self.input.len() / HsCommand::WORDS);
        self.commands.clear();
        for i in 0..count {
            let c = HsCommand::take(&self.input[i * HsCommand::WORDS..], &[]);
            let command = match c.kind {
                HsCommandKind::Team => Command::team(c.team),
                HsCommandKind::Spawn => c
                    .class_name
                    .and_then(|class| Command::spawn(class, c.post, strings)),
                HsCommandKind::Suicide => Some(Command::Suicide),
                HsCommandKind::Cancel => Some(Command::Cancel),
                // A change of unit is the players step's (post_change), never the battle tail's.
                HsCommandKind::Change => None,
            };
            if let Some(command) = command {
                self.commands.push(command);
            }
        }
    }
}


pub(crate) trait SpawnContext: super::world::SpawningWorld + super::stats::TextWorld + super::spawning::RandomWorld {}
impl<T:super::world::SpawningWorld + super::stats::TextWorld + super::spawning::RandomWorld> SpawnContext for T {}

#[cfg(test)]
mod native_commands {
    use super::*;
    #[test]
    fn tail_commands_are_owned_bounded_and_addressless() {
        let mut w = Root::new();
        assert!(!f4_tail_write_commands_in(&mut w, &[]));
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        w.sim.calls.result(F4BattleSetup::WORDS, |row, heap| F4BattleSetup::default().put(row, heap));
        super::super::f4_core::f4_battle_init_in(&mut w);
        w.sim.calls.result(F4LiveSetup::WORDS, |row, heap| F4LiveSetup::default().put(row, heap));
        super::super::f4_live::f4_live_init_in(&mut w);
        w.sim.calls.result(F4TailSetup::WORDS, |row, heap| F4TailSetup { command_capacity: 2, ..Default::default() }.put(row, heap));
        f4_tail_init_in(&mut w);
        let commands = [HsCommand { kind: HsCommandKind::Suicide, ..Default::default() }, HsCommand { kind: HsCommandKind::Cancel, ..Default::default() }];
        assert!(f4_tail_write_commands_in(&mut w, &commands));
        let input = super::super::f4_live::tail_input(&mut w.battle);
        assert_eq!((input.human_count, input.human_commands), (2, 0));
        let saved = f4_tail_commands_in(&mut w).unwrap().to_vec();
        assert!(!f4_tail_write_commands_in(&mut w, &[commands[0].clone(), commands[1].clone(), commands[0].clone()]));
        assert_eq!(f4_tail_commands_in(&mut w).unwrap(), saved);
        state(&mut w.battle).decode_commands(&input, &w.sim.strings);
        assert_eq!(state(&mut w.battle).commands.len(), 2);
        assert!(f4_tail_write_commands_in(&mut w, &[]));
        assert_eq!(super::super::f4_live::tail_input(&mut w.battle).human_count, 0);
    }

    #[test]
    fn a_2004_joiner_with_no_post_is_refused_and_2005_pre_start_never_picks_an_enemy_post() {
        use super::super::human_posts::Choices;
        use super::super::mobile::Pad;
        use super::super::world::PostsWorld;

        struct StubPosts;
        impl PostsWorld for StubPosts {
            fn capture_team(&mut self, t: f64) -> f64 { t }
            fn building_alive(&mut self, _: crate::store::Ref<Building>) -> bool { true }
            fn pad(&mut self, _: &Store, _: f64) -> Pad { unreachable!() }
            fn vehicle_position(&mut self, _: &Store, _: crate::store::Ref<Vehicle>) -> [f64; 3] { unreachable!() }
            fn class_spawn_world(&mut self, _: &Store, _: crate::store::Ref<MobilePost>) -> Vec<[f64; 4]> { unreachable!() }
        }

        let mut w = Root::new();
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        let mut s = Store::default();
        let enemy = s.post.insert(Post {
            name: StrId(1), active: true, team: 2.0, position: [10.0, 0.0, 0.0],
            ai: Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[10.0, 0.0, 0.0, 0.0]] }), ..PostAi::default() }),
            ..Post::default()
        });
        s.command_posts.posts.push(enemy);
        let mut choices = Choices::new(2, 0, 0);
        choices.raw_post(enemy, Some(vec![[10.0, 0.0, 0.0, 0.0]]));
        choices.begin(&mut s, &mut StubPosts, |_, _| None);

        // 2004 battle (RuleSet::Conquest): awaiting_post_load is false, so a joiner with no post is refused.
        assert!(!RuleSet::Conquest.awaiting_post_load());
        assert_eq!(pick_connection_post(&choices, &w.units, false, 1.0, None, None), None);

        // 2005 pre-start (awaiting_post_load == true) with only an enemy post: still refused.
        assert_eq!(pick_connection_post(&choices, &w.units, true, 1.0, None, None), None);

        // 2005 pre-start (Hoth pattern): team 1 owns an invisible control zone without a spawn path,
        // while team 2 owns the path posts. Pre-start picks team 1's own post even when tick_in == 1.0
        // (first tick's tail before ScriptPostLoad runs).
        let own_zone = s.post.insert(Post {
            name: StrId(2), active: true, team: 1.0, position: [251.0, -44.0, 83.0],
            ..Post::default()
        });
        s.command_posts.posts.push(own_zone);
        choices.raw_post(own_zone, None);
        choices.begin(&mut s, &mut StubPosts, |_, _| None);
        f3::set_tick_in(&mut w.units, 1);
        assert_eq!(pick_connection_post(&choices, &w.units, true, 1.0, None, None), Some(1));

        // After ScriptPostLoad (awaiting_post_load == false): pre-start fallback is off, so a joiner
        // with no friendly spawn-path post is refused.
        assert_eq!(pick_connection_post(&choices, &w.units, false, 1.0, None, None), None);

        // Real ScriptRules lifecycle: Cold -> Loaded (awaiting_post_load == true) -> Active (false).
        let chain = super::super::script::ScriptChain::new(
            "01_arena_match",
            vec![
                super::super::script::ScriptChunk {
                    name: "01_arena_match".to_string(),
                    bytes: include_bytes!("../../tests/lua/01_arena_match.luac").as_slice().into(),
                },
                super::super::script::ScriptChunk {
                    name: "01_arena_roster".to_string(),
                    bytes: include_bytes!("../../tests/lua/01_arena_roster.luac").as_slice().into(),
                },
            ],
        );
        let script = super::super::script::ScriptRules::new(
            chain,
            super::super::script::ScriptRulesConfig::default(),
        ).unwrap();
        let mut rules = RuleSet::EventDriven(super::super::rules::events::EventDriven::new(script, 64, 8));
        assert!(rules.awaiting_post_load(), "Cold script awaits post-load");
        let RuleSet::EventDriven(mode) = &mut rules else { unreachable!() };
        mode.mission_mut().unwrap().run_load().unwrap();
        assert!(rules.awaiting_post_load(), "Loaded script still awaits post-load");
        let RuleSet::EventDriven(mode) = &mut rules else { unreachable!() };
        mode.mission_mut().unwrap().run_post_load_in_scope().unwrap();
        assert!(!rules.awaiting_post_load(), "Active script has finished post-load");
    }

    #[test]
    fn neutral_raw_post_is_never_picked_by_pre_start_fallback() {
        use super::super::human_posts::Choices;
        use super::super::mobile::Pad;
        use super::super::world::PostsWorld;

        struct StubPosts;
        impl PostsWorld for StubPosts {
            fn capture_team(&mut self, t: f64) -> f64 { t }
            fn building_alive(&mut self, _: crate::store::Ref<Building>) -> bool { true }
            fn pad(&mut self, _: &Store, _: f64) -> Pad { unreachable!() }
            fn vehicle_position(&mut self, _: &Store, _: crate::store::Ref<Vehicle>) -> [f64; 3] { unreachable!() }
            fn class_spawn_world(&mut self, _: &Store, _: crate::store::Ref<MobilePost>) -> Vec<[f64; 4]> { unreachable!() }
        }

        let mut s = Store::default();
        let neutral = s.post.insert(Post {
            name: StrId(1), active: true, team: 0.0, position: [5.0, 0.0, 0.0],
            ai: Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[5.0, 0.0, 0.0, 0.0]] }), ..PostAi::default() }),
            ..Post::default()
        });
        let allied = s.post.insert(Post {
            name: StrId(4), active: true, team: 3.0, position: [7.0, 0.0, 0.0],
            ai: Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[7.0, 0.0, 0.0, 0.0]] }), ..PostAi::default() }),
            ..Post::default()
        });
        let enemy = s.post.insert(Post {
            name: StrId(2), active: true, team: 2.0, position: [10.0, 0.0, 0.0],
            ai: Some(PostAi { spawn_path: Some(SpawnPath { present: true, points: vec![[10.0, 0.0, 0.0, 0.0]] }), ..PostAi::default() }),
            ..Post::default()
        });
        s.command_posts.posts.extend([neutral, allied, enemy]);
        let mut choices = Choices::new(4, 0, 0);
        choices.raw_post(neutral, Some(vec![[5.0, 0.0, 0.0, 0.0]]));
        choices.raw_post(allied, Some(vec![[7.0, 0.0, 0.0, 0.0]]));
        choices.raw_post(enemy, Some(vec![[10.0, 0.0, 0.0, 0.0]]));
        choices.begin(&mut s, &mut StubPosts, |_, _| None);

        // With only neutral, allied, and enemy raw posts, team 1 must NOT be placed at any of them.
        assert_eq!(choices.pre_start_fallback(1.0), None, "neutral/allied/enemy raw posts must never be picked");

        // When team 1 owns an invisible control zone (no spawn path), it wins over the neutral raw post.
        let own_zone = s.post.insert(Post {
            name: StrId(3), active: true, team: 1.0, position: [251.0, -44.0, 83.0],
            ..Post::default()
        });
        s.command_posts.posts.push(own_zone);
        choices.raw_post(own_zone, None);
        choices.begin(&mut s, &mut StubPosts, |_, _| None);
        assert_eq!(choices.pre_start_fallback(1.0), Some(3), "own placed post must win over neutral raw post");
    }
}

#[cfg(test)]
pub(super) mod rule_tests;

/// The Instant Action player's body as the battle tail keeps it, and the character it plays.
pub(crate) fn local_body(battle: &BattleOwner) -> Option<(crate::store::Ref<Unit>, Option<crate::store::Ref<Character>>)> {
    let state = battle.tail.as_ref()?;
    Some((state.owner.local?, state.owner.prepared.local_character))
}

/// Whether `class` is in `team`'s roster as the battle tail keeps it (a 2004 battle's rosters).
/// Whether the battle plays Enhanced (else Classic).
pub(crate) fn enhanced(battle: &BattleOwner) -> bool {
    battle.tail.as_ref().is_some_and(|state| state.owner.prepared.enhanced)
}

/// Tests and tools: plays the battle Enhanced (`on`) or Classic from now. A battle without its tail stays as it is.
pub(crate) fn set_enhanced(battle: &mut BattleOwner, on: bool) {
    if let Some(state) = battle.tail.as_mut() {
        state.owner.prepared.enhanced = on;
    }
}

pub(crate) fn roster_has(battle: &BattleOwner, team: f64, class: StrId) -> bool {
    battle.tail.as_ref().and_then(|state| state.human.human.prepared.rosters.get(team as usize)).is_some_and(|r| r.contains(&class))
}

/// The class of `team`'s roster in the battle tail that `same` picks (a 2004 battle's rosters).
pub(crate) fn roster_named(battle: &BattleOwner, team: f64, same: impl Fn(&StrId) -> bool) -> Option<StrId> {
    battle.tail.as_ref().and_then(|state| state.human.human.prepared.rosters.get(team as usize))?.iter().copied().find(|c| same(c))
}

/// `team`'s roster as the battle tail keeps it (a 2004 battle's), for tests and tools.
pub(crate) fn roster_of(battle: &BattleOwner, team: f64) -> Option<&[StrId]> {
    battle.tail.as_ref().and_then(|state| state.human.human.prepared.rosters.get(team as usize)).map(Vec::as_slice)
}
