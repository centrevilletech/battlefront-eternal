//! A scripted 2005 battle's mission as a network client knows it: the state
//! its authority replicates (`bfe_sim::wire::mission`), and the observation
//! the battle's screens read, the same one Instant Action's world gives them.
//!
//! The records are checked before they reach here (`revisions::Checks` for the
//! world fields, the receiver for the reliable ones); what is stored is the
//! newest of each, and a new epoch starts with nothing but the roster.
use bfe_battle_ui::battle2::HitMarker;
use super::{hud::{Hud, HudOwnSummary}, receiver::Receiver, replay::Replay};
use crate::local::mission_view::{hud_timer, label, Admission, Body, Label, NamePoint, Notice, NoticeAt, Objective, Observation, Participant, Pose, Slot, System, TeamInfo};
use bfe_presentation::network_layout::{net_kind as k, net_limits as l, net_record as r};
use bfe_sim::battle::script::{state::MarkerSight, MissionScore};
use bfe_sim::units::infantry::contact::LifeId;
use bfe_sim::wire::mission as wire;
use std::collections::VecDeque;
use std::sync::Arc;

/// The most notices kept for the screens and the sound.
const NOTICES: usize = 32;
/// The most roster slots a battle's personal points cover.
const SLOTS: usize = wire::PERSONAL_FIELDS * wire::PERSONAL_SLOTS;

#[derive(Clone, Copy)]
struct Goal {
    active: bool,
    completed: bool,
    team: u8,
    key: Label,
}

/// The mission HUD timer: either counting down to an authority tick (`Running`)
/// or paused with a fixed number of ticks left (`Paused`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MissionTimer {
    Running { name: Label, due: u32 },
    Paused { name: Label, left: u32 },
}

/// What a 2005 weapon is called and drawn as on the battle screens, by its
/// definition's place in the battle's weapon list.
#[derive(Clone, Copy)]
pub struct Loadout {
    pub(crate) name: Label,
    pub(crate) base: Label,
    pub(crate) icon: Label,
    pub(crate) icon_fallback: Label,
    pub(crate) reticle: Label,
    pub(crate) power: bool,
    pub(crate) rounds: f64,
    pub(crate) max_pressed: f64,
    pub(crate) display_refire: bool,
    /// The numbers its heat and refire gauges read, as Instant Action reads them.
    pub(crate) gauges: bfe_sim::units::infantry::screen::GaugeNumbers,
}

/// What the screens' observation takes from the battle's HUD: the player's
/// spawn summary, a class's health by registry id, and a weapon's loadout and
/// the trigger it answers to by definition.
pub trait Panel {
    fn summary(&self) -> &HudOwnSummary;
    fn hit_relation(&self, attacker: i32, target: i32) -> f64 {
        if attacker == 0 || target == 0 { 0. } else if attacker == target { 1. } else { -1. }
    }
    fn health(&self, class: usize) -> f64;
    /// Mission scripts can change a soldier's maximum for one life only.
    fn unit_max_health(&self, receiver: &Receiver, life: (u32, u32), class: usize) -> f64 {
        receiver.swbf2_max_health(life.0, life.1).unwrap_or_else(|| self.health(class))
    }
    fn shield(&self, _class: usize) -> f64 { 0. }
    fn loadout(&self, definition: u32) -> Option<(Loadout, usize)>;
    /// The roster slot of a unit life's character, as the unit summaries say it.
    fn unit_slot(&self, _id: u32, _generation: u32) -> Option<usize> { None }
    /// A class's CollisionRootScale (how tall its soldiers stand).
    fn class_scale(&self, _class: usize) -> f64 { 1. }
}

impl Panel for Hud {
    fn hit_relation(&self, attacker: i32, target: i32) -> f64 { self.damage_relation(attacker, target) }
    fn summary(&self) -> &HudOwnSummary { &self.own_summary }
    fn health(&self, class: usize) -> f64 { self.class_health(class) }
    fn shield(&self, class: usize) -> f64 { self.class_shield(class) }
    fn loadout(&self, definition: u32) -> Option<(Loadout, usize)> { self.weapon_loadout(definition) }
    fn unit_slot(&self, id: u32, generation: u32) -> Option<usize> { self.feed_unit_slot(id, generation) }
    fn class_scale(&self, class: usize) -> f64 { Hud::class_scale(self, class) }
}

impl Loadout {
    pub(super) fn of(record: &bfe_content::Value) -> Self {
        let text = |key: &str| label(record.get(key).and_then(bfe_content::Value::as_str).unwrap_or("").trim());
        let number = |key: &str| bfe_content::odf::num(record.get(key), 0.);
        let base = text("base");
        let icon = ["HUDTag", "HUDModel", "class"]
            .into_iter()
            .find_map(|key| record.get(key).and_then(bfe_content::Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
            .map_or_else(Label::new, label);
        let geometry = text("GeometryName");
        let icon_fallback = if geometry.is_empty() { text("IconTexture") } else { geometry };
        let display_refire = record.get("DisplayRefire").map_or(true, |v| bfe_content::odf::num(Some(v), 1.) != 0.);
        // The gauges' numbers convert as the local screens' definitions do (ToNumber; none is not a number).
        let gauge = |key: &str| bfe_content::js::to_number(record.get(key));
        let gauges = bfe_sim::units::infantry::screen::GaugeNumbers {
            heat_per_shot: gauge("HeatPerShot"), heat_threshold: gauge("HeatThreshold"), reload_time: gauge("ReloadTime"), shot_delay: gauge("ShotDelay"),
        };
        Self { name: text("displayName"), base, icon, icon_fallback, reticle: text("ReticuleTexture"),
            power: number("EnergyDrain") > 0. || base.as_str() == "areaeffectweapon", rounds: number("RoundsPerClip"), max_pressed: number("MaxPressedTime").max(0.), display_refire, gauges }
    }
}

/// The mission of the battle a client plays.
pub struct Mission {
    admission: Arc<Admission>,
    /// The default class of each army in script order, by registry id.
    pub(super) uniforms: [Option<u16>; 2],
    state: Option<wire::Match>,
    timer: Option<MissionTimer>,
    end_timer: Option<bfe_sim::battle::script::EndTimer>,
    personal: Box<[Option<i32>; SLOTS]>,
    /// Flags captured, hero points and medals by roster slot (a server that sends them).
    tallies: Box<[Option<wire::Tally>; SLOTS]>,
    /// The local player's place and tally as last seen, and the medal messages made of them
    /// (numbered apart from the authority's notices).
    medal_seen: Option<(usize, wire::Tally)>,
    medal_notices: VecDeque<NoticeAt>,
    medal_sequence: u32,
    goals: Box<[Option<Goal>; wire::OBJECTIVE_FIELDS * wire::OBJECTIVE_ROWS]>,
    systems: Box<[Option<System>; wire::SYSTEMS]>,
    ships: crate::local::mission_view::ShipArt,
    /// Capture the Flag: each flag's place and its look, as their fields last said.
    flags: [(Option<FlagPlace>, Option<FlagLook>); wire::FLAG_FIELDS],
    /// Where each team of a one-flag battle scores, as its field last said (a server that sends them).
    markers: [Option<MarkerSight>; wire::MARKER_FIELDS],
    /// Each open hero offer as its field said: the offered human's roster
    /// slot, the tick it ends, the hero's name.
    hero_offers: Vec<(u16, u32, String, String)>,
    deployments: Box<[Option<wire::Deployment>; SLOTS]>,
    classes: Box<[Option<u16>; SLOTS]>,
    /// The authority tick each roster slot's leaving countdown runs out, while he is outside the battlefield.
    leaving: Box<[Option<u32>; SLOTS]>,
    class_room: Option<wire::ClassRoom>,
    specialists: [bfe_sim::battle::spawning::Specialists; 2],
    notices: VecDeque<NoticeAt>,
    sequence: u32,
    local_slot: Option<usize>,
    // The last observed place of each soldier, and the weapon each hand held.
    poses: Vec<Option<(LifeId, u32, Pose)>>,
    held: [Option<(u32, u32)>; 2],
    /// The player's soldier is outside the battlefield: the seconds left on
    /// his leaving countdown, as the authority says it (see [`Mission::set_own_leaving`]).
    own_leaving: Option<f32>,
    /// The player's newest hit (its tick, whether critical) and the life that made it.
    hit: Option<HitMarker>,
    /// Incoming hits are distinct from the outgoing reticle mark.
    hurt_at: Option<u32>,
    hit_life: Option<(u32, u32)>,
    /// The power lock target's pose on the tick before, for its bracket's motion.
    previous_lock: Option<(LifeId, u32, crate::local::mission_view::LockedPose)>,
    /// A field of this epoch has come: until then, the notices that came with
    /// the welcome are this epoch's.
    begun: bool,
    /// Latest post-change refusal reason delivered on a personal text notice.
    change_refused: Option<String>,
}

const INVALID: &str = "invalid Battlefront II mission record";

/// A flag's place as its field said: where it is, its carrier's roster slot
/// and team, whether it lies dropped, and the seconds before it goes home.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FlagPlace {
    position: [f64; 3],
    carrier: Option<(u16, u8)>,
    dropped: bool,
    home_in: Option<f64>,
}

/// A flag's team and looks as its field said.
#[derive(Clone, Debug, PartialEq)]
struct FlagLook {
    team: u8,
    map_scale: Option<f64>,
    map_icon: Option<Arc<str>>,
    geometry: Option<Arc<str>>,
}

impl Mission {
    /// The mission of a battle whose registry named its teams; `class` gives
    /// the class name of a registry id.
    pub fn new(roster: &wire::Roster, class: impl Fn(u16) -> Option<String>) -> Self {
        let teams = std::array::from_fn(|i| {
            let team = &roster.teams[i];
            TeamInfo {
                name: team.name.clone(),
                icon: team.icons.first().cloned().unwrap_or_default(),
                classes: team.classes.iter().filter_map(|id| class(*id)).map(Arc::from).collect(),
            }
        });
        Self {
            admission: Arc::new(Admission { teams }),
            uniforms: std::array::from_fn(|i| roster.teams[i].classes.first().copied()),
            state: None,
            timer: None,
            end_timer: None,
            personal: Box::new([None; SLOTS]),
            tallies: Box::new([None; SLOTS]),
            medal_seen: None,
            medal_notices: VecDeque::with_capacity(8),
            medal_sequence: 0,
            goals: Box::new([None; wire::OBJECTIVE_FIELDS * wire::OBJECTIVE_ROWS]),
            systems: Box::new([None; wire::SYSTEMS]),
            ships: Default::default(),
            flags: Default::default(),
            markers: Default::default(),
            hero_offers: Vec::with_capacity(2),
            deployments: Box::new([None; SLOTS]),
            classes: Box::new([None; SLOTS]),
            leaving: Box::new([None; SLOTS]),
            class_room: None,
            specialists: Default::default(),
            notices: VecDeque::with_capacity(NOTICES),
            sequence: 0,
            local_slot: None,
            poses: vec![None; l::SLOTS],
            held: [None; 2],
            own_leaving: None,
            hit: None,
            hurt_at: None,
            hit_life: None,
            previous_lock: None,
            begun: false,
            change_refused: None,
        }
    }

    /// Takes and clears the latest post-change refusal reason sent by the authority.
    pub fn take_change_refused(&mut self) -> Option<String> {
        self.change_refused.take()
    }

    /// What the authority says of the player's own soldier leaving the
    /// battlefield: the seconds left on his countdown while it runs, None while
    /// he is inside. `observe` sets it from the leaving state of his roster
    /// slot (`own_soldier_leaving`).
    /// The medal bonuses the player in roster place `slot` holds, as last published (a bit each).
    pub fn bonus_of(&self, slot: usize) -> u16 {
        self.tallies.get(slot).copied().flatten().map_or(0, |tally| tally.bonus)
    }

    pub fn set_own_leaving(&mut self, seconds_left: Option<f32>) {
        self.own_leaving = seconds_left.filter(|s| s.is_finite() && *s >= 0.);
    }

    /// The seconds left of the leaving countdown of the player in roster slot
    /// `slot` at authority tick `shown`, while he is outside the battlefield.
    pub fn leaving_left(&self, slot: usize, shown: f64) -> Option<f32> {
        let due = (*self.leaving.get(slot)?)?;
        Some((((f64::from(due) - shown) / 60.).max(0.)) as f32)
    }

    /// A new epoch is another battle: nothing the last one said holds.
    /// The notices that came before any field of the epoch stay: a battle's
    /// epoch starts with its state, which arrives after its welcome's notices
    /// (the opening hint among them).
    pub fn reset(&mut self) {
        if self.begun {
            self.notices.clear();
            self.sequence = 0;
        }
        self.begun = false;
        self.local_slot = None;
        (self.state, self.timer, self.end_timer, self.held) = (None, None, None, [None; 2]);
        self.personal.fill(None);
        self.tallies.fill(None);
        self.medal_seen = None;
        self.medal_notices.clear();
        self.goals.fill(None);
        self.systems.fill(None);
        self.ships = Default::default();
        self.flags = Default::default();
        self.markers = Default::default();
        self.hero_offers.clear();
        self.deployments.fill(None);
        self.classes.fill(None);
        self.leaving.fill(None);
        self.class_room = None;
        self.specialists = Default::default();
        self.poses.fill(None);
        self.own_leaving = None;
        self.change_refused = None;
        self.hurt_at = None;
        (self.hit, self.hit_life, self.previous_lock) = (None, None, None);
    }

    /// Whether `schema` is one of the mission's world fields.
    pub fn carries(schema: u16) -> bool {
        schema == wire::STATE_SCHEMA || schema == wire::SYSTEM_SCHEMA || schema == wire::FLAG_SCHEMA || schema == wire::HERO_OFFER_SCHEMA || schema == wire::SPECIALIST_SCHEMA
            || schema == wire::TALLY_SCHEMA || schema == wire::MARKER_SCHEMA || schema == wire::END_TIMER_SCHEMA
    }

    /// Installs one world field, checked whole again: its revision and body,
    /// and that it lies at the id its body names.
    pub fn install(&mut self, schema: u16, id: u32, payload: &[u8]) -> Result<(), &'static str> {
        let (revision, body) = bfe_sim::wire::revisions::split_revision(payload)?;
        if revision != wire::REVISION { return Err(INVALID); }
        self.begun = true;
        if schema == wire::FLAG_SCHEMA {
            let flag = wire::read_flag(body)?;
            if flag.id() != id { return Err(INVALID); }
            match flag {
                wire::Flag::Place { index, position, carrier, dropped, home_in } => {
                    self.flags[usize::from(index)].0 = Some(FlagPlace { position: position.map(f64::from), carrier, dropped, home_in: home_in.map(f64::from) });
                }
                wire::Flag::Look { index, team, map_scale, map_icon, geometry } => {
                    let text = |value: &str| (!value.is_empty()).then(|| Arc::<str>::from(value));
                    self.flags[usize::from(index)].1 = Some(FlagLook { team, map_scale: map_scale.map(f64::from), map_icon: text(map_icon), geometry: text(geometry) });
                }
            }
            return Ok(());
        }
        if schema == wire::END_TIMER_SCHEMA {
            if id != 0 { return Err(INVALID); }
            self.end_timer = Some(wire::read_end_timer(body)?);
            return Ok(());
        }
        if schema == wire::MARKER_SCHEMA {
            let marker = wire::read_marker(body)?;
            if u32::from(marker.team) != id { return Err(INVALID); }
            self.markers[usize::from(marker.team) - 1] = Some(MarkerSight {
                position: marker.position.map(f64::from), icon: marker.icon.into(), size: marker.size.into(),
                team: marker.team.into(), color: marker.color.into(), region: true,
            });
            return Ok(());
        }
        if schema == wire::TALLY_SCHEMA {
            let tallies = wire::read_tallies(body)?;
            if u32::from(tallies.field) != id { return Err(INVALID); }
            let at = usize::from(tallies.field) * wire::PERSONAL_SLOTS;
            self.tallies[at..at + wire::PERSONAL_SLOTS].copy_from_slice(&tallies.rows);
            return Ok(());
        }
        if schema == wire::SPECIALIST_SCHEMA {
            let team = self.specialists.get_mut(id as usize).ok_or(INVALID)?;
            let rows = wire::read_specialists(body)?;
            if rows.iter().skip(self.admission.teams[id as usize].classes.len()).any(Option::is_some) { return Err(INVALID); }
            *team = rows;
            return Ok(());
        }
        if schema == wire::HERO_OFFER_SCHEMA {
            let offer = wire::read_hero_offer(body)?;
            if u32::from(offer.slot) != id { return Err(INVALID); }
            self.hero_offers.retain(|(slot, _, _, _)| *slot != offer.slot);
            self.hero_offers.push((offer.slot, offer.due, offer.hero.to_owned(), offer.class.to_owned()));
            return Ok(());
        }
        if schema == wire::SYSTEM_SCHEMA {
            let system = wire::read_system(body)?;
            if u32::from(system.index) != id { return Err(INVALID); }
            self.systems[usize::from(system.index)] = Some(System { name: label(system.name), state: system.unnamed() });
            return Ok(());
        }
        let state = wire::read_state(body)?;
        if state.id() != id { return Err(INVALID); }
        match state {
            wire::State::Match(state) => self.state = Some(state),
            wire::State::Timer(timer) => self.timer = if !timer.shown {
                None
            } else if let Some(due) = timer.due {
                Some(MissionTimer::Running { name: label(timer.name), due })
            } else {
                Some(MissionTimer::Paused { name: label(timer.name), left: timer.left })
            },
            wire::State::Personal(personal) => {
                let at = usize::from(personal.field) * wire::PERSONAL_SLOTS;
                self.personal[at..at + wire::PERSONAL_SLOTS].copy_from_slice(&personal.rows);
            }
            wire::State::Deployments(deployments) => {
                let at = usize::from(deployments.field) * wire::PERSONAL_SLOTS;
                self.deployments[at..at + wire::PERSONAL_SLOTS].copy_from_slice(&deployments.rows);
            }
            wire::State::Classes(classes) => {
                let at = usize::from(classes.field) * wire::PERSONAL_SLOTS;
                self.classes[at..at + wire::PERSONAL_SLOTS].copy_from_slice(&classes.rows);
            }
            wire::State::ClassRoom(room) => self.class_room = Some(room),
            wire::State::Ships(ships) => self.ships = crate::local::mission_view::ship_art(Some(ships)),
            wire::State::Leaving(leaving) => {
                let at = usize::from(leaving.field) * wire::PERSONAL_SLOTS;
                self.leaving[at..at + wire::PERSONAL_SLOTS].copy_from_slice(&leaving.rows);
            }
            wire::State::Objectives(objectives) => {
                let at = usize::from(objectives.field) * wire::OBJECTIVE_ROWS;
                for (goal, row) in self.goals[at..].iter_mut().zip(&objectives.rows) {
                    *goal = row.map(|row| Goal { active: row.active, completed: row.completed, team: row.team, key: label(row.key) });
                }
            }
        }
        Ok(())
    }

    /// The battle's flags as their fields said, each once both its place and
    /// its look have come, as Instant Action shows them from the authority
    /// (`World::flag_sights`).
    pub fn flag_sights(&self, out: &mut Vec<bfe_sim::battle::ctf::FlagSight>) {
        out.clear();
        out.extend(self.flags.iter().filter_map(|(place, look)| {
            let (place, look) = (place.as_ref()?, look.as_ref()?);
            Some(bfe_sim::battle::ctf::FlagSight {
                team: look.team, position: place.position, carrier: place.carrier.map(|(slot, team)| (usize::from(slot), team)),
                dropped: place.dropped, home_in: place.home_in, map_icon: look.map_icon.clone(), map_scale: look.map_scale,
                geometry: look.geometry.clone(),
            })
        }));
    }

    /// The flags, and the player's own scoring zone while he carries the neutral one. Everyone's
    /// zones reach every client, but nobody else is shown a mark for them.
    fn flags_and_destination(&self, out: &mut Observation) {
        self.flag_sights(&mut out.flags);
        out.markers.clear();
        out.markers.extend(self.markers.iter().flatten().cloned());
        match out.local_character.and_then(|(slot, team)| out.scoring_zone(slot, team)) {
            Some(own) => {
                out.markers.swap(0, own);
                out.markers.truncate(1);
            }
            None => out.markers.clear(),
        }
    }

    /// The open hero offers as the HUD shows them at authority tick `tick`: at
    /// the offered human's roster slot (the place the screens look him up by
    /// online), with the seconds left until the tick it ends.
    pub fn hero_offer_sights(&self, tick: u32, out: &mut Vec<bfe_sim::battle::rules::hero_award::HeroOfferSight>) {
        out.clear();
        out.extend(self.hero_offers.iter().map(|(slot, due, hero, class)| bfe_sim::battle::rules::hero_award::HeroOfferSight {
            place: usize::from(*slot), hero: hero.clone(), class: class.clone(), seconds: f64::from(due.saturating_sub(tick)) / 60.0, taken: *due == 0,
        }));
    }

    /// Clears what the removed field at `id` held: an empty chunk has no
    /// field of its own to say so, and a system the mission stops naming
    /// leaves the screens with its field.
    pub fn remove(&mut self, schema: u16, id: u32) -> Result<(), &'static str> {
        if schema == wire::FLAG_SCHEMA {
            let (look, at) = (id & 0x100 != 0, usize::try_from(id & !0x100).map_err(|_| INVALID)?);
            if id >> 9 != 0 || at >= wire::FLAG_FIELDS { return Err(INVALID); }
            if look { self.flags[at].1 = None } else { self.flags[at].0 = None }
            return Ok(());
        }
        if schema == wire::MARKER_SCHEMA {
            let at = usize::try_from(id).ok().and_then(|team| team.checked_sub(1)).ok_or(INVALID)?;
            *self.markers.get_mut(at).ok_or(INVALID)? = None;
            return Ok(());
        }
        if schema == wire::END_TIMER_SCHEMA {
            if id != 0 { return Err(INVALID); }
            self.end_timer = None;
            return Ok(());
        }
        if schema == wire::SPECIALIST_SCHEMA {
            *self.specialists.get_mut(id as usize).ok_or(INVALID)? = Default::default();
            return Ok(());
        }
        if schema == wire::TALLY_SCHEMA {
            let field = usize::try_from(id).ok().filter(|field| *field < wire::PERSONAL_FIELDS).ok_or(INVALID)?;
            let at = field * wire::PERSONAL_SLOTS;
            self.tallies[at..at + wire::PERSONAL_SLOTS].fill(None);
            return Ok(());
        }
        if schema == wire::HERO_OFFER_SCHEMA {
            let slot = u16::try_from(id).map_err(|_| INVALID)?;
            self.hero_offers.retain(|(at, _, _, _)| *at != slot);
            return Ok(());
        }
        if schema == wire::SYSTEM_SCHEMA {
            let at = usize::try_from(id).map_err(|_| INVALID)?;
            if at >= wire::SYSTEMS { return Err(INVALID); }
            self.systems[at] = None;
            return Ok(());
        }
        if schema != wire::STATE_SCHEMA { return Err(INVALID); }
        match wire::cleared(id).ok_or(INVALID)? {
            wire::Cleared::Match => self.state = None,
            wire::Cleared::Timer => self.timer = None,
            wire::Cleared::Personal(field) => {
                let at = usize::from(field) * wire::PERSONAL_SLOTS;
                self.personal[at..at + wire::PERSONAL_SLOTS].fill(None);
            }
            wire::Cleared::Deployments(field) => {
                let at = usize::from(field) * wire::PERSONAL_SLOTS;
                self.deployments[at..at + wire::PERSONAL_SLOTS].fill(None);
            }
            wire::Cleared::Classes(field) => {
                let at = usize::from(field) * wire::PERSONAL_SLOTS;
                self.classes[at..at + wire::PERSONAL_SLOTS].fill(None);
            }
            wire::Cleared::ClassRoom => self.class_room = None,
            wire::Cleared::Ships => self.ships = Default::default(),
            wire::Cleared::Leaving(field) => {
                let at = usize::from(field) * wire::PERSONAL_SLOTS;
                self.leaving[at..at + wire::PERSONAL_SLOTS].fill(None);
            }
            wire::Cleared::Objectives(field) => {
                let at = usize::from(field) * wire::OBJECTIVE_ROWS;
                self.goals[at..at + wire::OBJECTIVE_ROWS].fill(None);
            }
        }
        Ok(())
    }

    /// Takes one notice record's body: each comes once, in order. Messages,
    /// hints and voice-overs become the notices a local world's view makes of
    /// the script's own words (`script_notice`).
    pub fn notice(&mut self, body: &serde_json::Value, weapon: impl Fn(u16) -> Option<String>) -> Result<(), &'static str> {
        let notice = wire::Notice::read(body)?;
        if notice.sequence <= self.sequence { return Err(INVALID); }
        self.sequence = notice.sequence;
        if let wire::Cue::Text(key) = &notice.cue {
            if let Some(reason) = key.strip_prefix(bfe_sim::battle::rules::post_change::REFUSED) {
                if !reason.is_empty() {
                    self.change_refused = Some(reason.to_owned());
                }
                return Ok(());
            }
        }
        let participant = |actor: wire::Actor| Participant { slot: actor.slot.into(), human: actor.human, class: Some(actor.class).filter(|id| *id != 0) };
        let value = match &notice.cue {
            // The authority sent it to whom it is for.
            wire::Cue::Text(key) => Notice::message(None, key),
            wire::Cue::Hint(key) => Notice::message(None, key),
            wire::Cue::Voice(sound) => Notice::voice(None, sound),
            // A kill names its weapon as a local view names it: one with a
            // killer names none (the feed names the killer).
            wire::Cue::Kill { killer, victim, weapon: id, gun } => Notice::Kill { killer: killer.map(participant), victim: participant(*victim),
                weapon: match gun {
                    // A ship's gun no one operates, as a local view names it.
                    Some(entity) => crate::local::mission_view::unmanned_gun_label(Some(entity.as_str()).filter(|e| !e.is_empty())),
                    None if killer.is_some() => Label::new(),
                    None => label(weapon(*id).as_deref().unwrap_or("")),
                } },
        };
        self.queue(NoticeAt { sequence: notice.sequence, until: notice.until.into(), value });
        Ok(())
    }

    fn queue(&mut self, notice: NoticeAt) {
        if self.notices.len() == NOTICES {
            let drop_at = crate::local::mission_view::evict_notice(&self.notices, self.local_slot);
            self.notices.remove(drop_at);
        }
        self.notices.push_back(notice);
    }

    /// The match, once the authority has said it.
    pub fn score(&self, tick: u32) -> Option<MissionScore> {
        self.state.map(|state| MissionScore { script_tick: tick, teams: state.points, target: state.target, outcome: state.outcome,
            over: state.over, game_over: state.game_over, finished: state.finished, faulted: state.faulted })
    }

    pub(crate) fn points_shown(&self) -> [bool; 2] {
        self.state.map_or([false; 2], |state| state.points_shown)
    }

    /// Replicated critical system placed on `building_index`, if any (`0x0212`).
    pub(crate) fn system_for_building(&self, building_index: usize) -> Option<&System> {
        let target = u16::try_from(building_index).ok()?;
        self.systems
            .iter()
            .flatten()
            .find(|s| s.state.placed == wire::Placed::Building(target))
    }

    /// The HUD timer deadline at authority `tick`, as a local world's view
    /// makes it from the same timer (`hud_timer`).
    fn observed_timer(&self, over: bool) -> Option<(Label, u32)> {
        let (name, due) = match self.timer? {
            MissionTimer::Running { name, due } => (name, Some(due)),
            MissionTimer::Paused { name, .. } => (name, None),
        };
        hud_timer(name, due, over)
    }

    /// Fills `out` with per-team, per-class availability in admitted roster order
    /// (the same field `local::mission_view::History` populates locally).
    fn write_class_room(&self, out: &mut [Vec<bool>; 2]) {
        for (team, room) in out.iter_mut().enumerate() {
            room.clear();
            let classes = self.admission.teams[team].classes.len();
            match self.class_room {
                Some(cr) => {
                    let count = usize::from(cr.count[team]);
                    let bits = cr.available[team];
                    room.extend((0..classes).map(|i| i >= count || (bits & (1u16 << i)) != 0));
                }
                None => room.resize(classes, true),
            }
        }
    }

    /// What the battle's screens read of this moment, from the mission's
    /// replicated state and the battle's own records. None until the match
    /// state has arrived.
    pub fn observe(&mut self, receiver: &Receiver, hud: &impl Panel, replay: &Replay, dest: &mut Option<Box<Observation>>) {
        let tick = receiver.latest.max(0.) as u32;
        let (Some(state), Some(score)) = (self.state, self.score(tick)) else {
            *dest = None;
            return;
        };
        self.notices.retain(|notice| crate::local::mission_view::listed(notice.until, tick));
        let out = dest.get_or_insert_with(|| Box::new(Observation::new(self.admission.clone(), score, 64)));
        out.admission.clone_from(&self.admission);
        (out.tick, out.score) = (tick, score);
        (out.show_points, out.map_hidden, out.posts_hidden) = (state.points_shown, state.minimap_hidden, state.posts_hidden);
        out.reinforcements = state.reinforcements.map(|tickets| tickets.map(|n| i32::try_from(n).unwrap_or(i32::MAX)));
        out.timer = self.observed_timer(state.over);
        out.end_timer = self.end_timer.filter(|_| !state.over);

        // Deploying: he may choose while the released spawn summary has him
        // neither alive nor dying, and deploys when his place's row is due.
        let own = hud.summary();
        let waits = receiver.roster.local.and_then(|slot| *self.deployments.get(slot)?);
        out.choose_team = receiver.team_select;
        out.deploy_ready = own.valid && !own.ended && !state.over && matches!(own.phase, 0 | 3);
        out.deploying = out.deploy_ready && waits.is_some_and(|row| row.chosen);
        out.wave = waits.map(|row| row.due).filter(|due| *due > tick && !state.over);
        self.write_class_room(&mut out.class_room);
        out.specialists = self.specialists;

        out.roster.clear();
        for (slot, row) in receiver.roster.rows() {
            out.roster.resize(slot + 1, None);
            out.roster[slot] = Some(Participant { slot, human: row.human, class: self.classes.get(slot).copied().flatten() });
        }
        let team = if receiver.own.team != 0 { receiver.own.team } else { own.team };
        self.local_slot = receiver.roster.local;
        out.local_character = receiver.roster.local.filter(|_| matches!(team, 1 | 2)).map(|slot| (slot, team));
        out.personal.clear();
        out.personal.extend(self.personal.iter().enumerate().filter_map(|(slot, points)| Some((slot, (*points)?))));
        out.tallies.clear();
        out.tallies.extend(self.tallies.iter().enumerate().filter_map(|(slot, tally)| Some((slot, (*tally)?))));
        out.objectives.clear();
        out.objectives.extend(self.goals.iter().enumerate().filter_map(|(id, goal)| Some((id, (*goal)?))).filter(|(_, goal)| goal.active)
            .map(|(id, goal)| Objective { id: id as u32, team: goal.team.into(), key: goal.key, complete: goal.completed }));
        out.systems.clear();
        out.systems.extend(self.systems.iter().flatten());
        out.ships = self.ships;
        self.flags_and_destination(out);
        self.hero_offer_sights(tick, &mut out.hero_offers);
        self.deploy_refused_notices(receiver, tick);
        out.notices.clear();
        out.notices.extend(self.notices.iter());
        // A network battle's medals: the bonus each starts, on the message list (the game names
        // the medal itself only in Instant Action).
        let local = receiver.roster.local.map(|slot| (slot, self.tallies.get(slot).copied().flatten().unwrap_or_default()));
        let (notices, sequence) = (&mut self.medal_notices, &mut self.medal_sequence);
        notices.retain(|notice| crate::local::mission_view::listed(notice.until, tick));
        crate::local::mission_view::medal_notices(&mut self.medal_seen, local, false, |value| {
            if notices.len() == 8 { notices.pop_front(); }
            *sequence = sequence.wrapping_add(1);
            notices.push_back(NoticeAt { sequence: 0x8000_0000 | *sequence, until: tick.saturating_add(wire::NOTICE_TICKS), value });
        });
        out.notices.extend(self.medal_notices.iter());

        self.bodies(receiver, hud, replay, tick, out);
        self.name_points(receiver, hud, out);
        self.slots(receiver, hud, replay, tick, out);
        self.mark_hits(receiver, tick, |a, b| hud.hit_relation(a, b));
        out.hit_marker = self.hit;
        out.hurt_at = self.hurt_at;
        self.lock(receiver, tick, out);
        self.set_own_leaving(self.own_soldier_leaving(receiver, tick));
        out.leaving = leaving(receiver.own.alive, self.own_leaving, receiver.space_online.as_deref().and_then(|space| space.own_body.as_ref()));
        out.enterable_mount = None;
    }

    // The pose a life was last seen at, remembered by its id alone. The id
    // is read from the network, so storage is sized by the most bodies a
    // battle holds, never by the id: one past that is shown untracked.
    fn track_pose(&mut self, life: LifeId, tick: u32, now: Pose) -> Pose {
        let Some(last) = self.poses.get_mut(life.slot as usize) else { return now };
        let before = last.filter(|(known, at, _)| *known == life && *at < tick).map_or(now, |(_, _, pose)| pose);
        *last = Some((life, tick, now));
        before
    }

    // Every on-foot body the snapshots show, and the player's own from his own
    // correction. A soldier in a seat, a vehicle's or a Space craft's (the
    // craft's field lists its crew), has no body on the screens.
    fn bodies(&mut self, receiver: &Receiver, hud: &impl Panel, replay: &Replay, tick: u32, out: &mut Observation) {
        out.bodies.clear();
        for row in receiver.active().filter(|row| matches!(row[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) && row[r::SEAT_PRESENT] == 0.
            && !receiver.is_space_seated(row[r::ID] as u32)) {
            let (slot, generation) = (row[r::ID] as u32, row[r::GENERATION] as u32);
            let own = row[r::ID] == receiver.own.id && row[r::GENERATION] == receiver.own.generation;
            // His own life is no body in the world while he chooses where to
            // deploy: before his first life (phase 0, unspawned) and once his
            // body is gone and he waits to deploy again (phase 3, awaiting).
            // Dying (2), his body lies where he fell.
            if own && !receiver.own.alive && hud.summary().valid && matches!(hud.summary().phase, 0 | 3) { continue; }
            let class = row[r::CLASS_ID] as usize;
            let max_health = hud.unit_max_health(receiver, (slot, generation), class) as f32;
            let display = receiver.swbf2_display(slot, generation);
            let walker = row[r::KIND] == f64::from(k::DROIDEKA);
            let shown = if walker {
                replay.walker.map(|body| body.position)
            } else {
                replay.displayed.as_ref().map(|body| body.position)
            };
            let position = shown.filter(|_| own).unwrap_or_else(|| std::array::from_fn(|i| row[r::POSITION + i]));
            let now = Pose {
                position: [position[0] as f32, position[2] as f32],
                yaw: if own && receiver.own.remote.is_none() { replay.view[0] as f32 } else { row[r::YAW] as f32 },
                health: if own { receiver.own.health as f32 } else { row[r::HEALTH] as f32 },
                // His own as he predicts it; another's display says his share.
                energy: if own && walker {
                    receiver.own.shield.unwrap_or(0.) as f32
                } else {
                    replay.swbf2_energy(class).filter(|_| own)
                        .map_or_else(|| display.map_or(0., |d| d.energy as f32), |energy| energy as f32)
                },
            };
            let life = LifeId { slot, slab: 0, generation };
            let before = self.track_pose(life, tick, now);
            // His own overdraw latch as he predicts it, else as his display record has it.
            let exhausted = own && !walker && replay.swbf2_state().filter(|_| replay.body.is_some()).map(|s| s.exhausted)
                .or_else(|| display.map(|d| d.exhausted)).unwrap_or(false);
            out.bodies.push(Body { life, team: row[r::TEAM] as u8, human: own, alive: if own { receiver.own.alive } else { snapshot_body_alive(row) },
                awarded: false, before, now, max_health, max_energy: if walker { hud.shield(class) as f32 } else { 1. }, exhausted, guarding: false });
        }
    }

    // Where the game sets every other player's name: over his soldier on foot or his droideka,
    // 1.2 times the unit's own height in its posture above its feet (the program's name
    // drawing; a soldier's height from his class's shapes, see `hud_target::unit_height`).
    fn name_points(&self, receiver: &Receiver, hud: &impl Panel, out: &mut Observation) {
        out.name_points.clear();
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        for row in receiver.active().filter(|row| {
            let kind = row[r::KIND] as u32;
            (kind == k::SOLDIER && row[r::SEAT_PRESENT] == 0. && !receiver.is_space_seated(row[r::ID] as u32)) || kind == k::DROIDEKA
        }) {
            let (slot, generation) = (row[r::ID] as u32, row[r::GENERATION] as u32);
            if (slot, generation) == own || !snapshot_body_alive(row) {
                continue;
            }
            let Some(character) = hud.unit_slot(slot, generation) else { continue };
            out.name_points.push(name_point(row, hud, character));
        }
    }

    /// His own soldier's leaving countdown at `tick`: the authority's leaving
    /// state for his roster slot.
    fn own_soldier_leaving(&self, receiver: &Receiver, tick: u32) -> Option<f32> {
        self.leaving_left(receiver.roster.local?, f64::from(tick))
    }

    // The player's own hits, as the authority feeds them back to him: a
    // damage record (`hud_feed::decode_for`, the released HUD's hit mark with
    // the 2005 critical bit) naming his life the attacker of another. A local
    // view marks the same hits from the world's contacts. A new life starts
    // unmarked, and a mark goes after half a second, a critical one's after a
    // second and a half.
    fn mark_hits(&mut self, receiver: &Receiver, tick: u32, relation: impl Fn(i32, i32) -> f64) {
        let life = (receiver.own.id as u32, receiver.own.generation as u32);
        if self.hit_life != Some(life) {
            (self.hit_life, self.hit, self.hurt_at) = (Some(life), None, None);
        }
        for field in receiver.publications.iter().filter(|f| f.row[r::KIND] == f64::from(k::COMBAT) && f.row[r::SCHEMA] == 3.) {
            let at = field.row[r::TICK];
            let Some((event, critical)) = super::hud_feed::decode_for(&field.bytes[..field.length], at, receiver.control_family) else { continue };
            // A combat record carries its capture's clock, the tick before the
            // step that made the hit; the marker starts on the step's own, as
            // a local view's does from the world's contact.
            let step = (at.max(0.) as u32).saturating_add(1);
            if receiver.own.alive && event.target == life {
                // Delayed records must not rewind a newer hit or restart its fade.
                self.hurt_at = self.hurt_at.max(Some(step));
            } else if receiver.own.alive && event.attacker == life {
                crate::local::mission_view::record_hit(&mut self.hit, step, critical, relation(event.attacker_team, event.team));
            }
        }
        if self.hit.is_some_and(|hit| tick.saturating_sub(hit.tick) > if hit.critical { 90 } else { 30 }) {
            self.hit = None;
        }
    }

    // A refused 2005 auto turret throw at the turret pool cap: the authority
    // publishes a schema-8 "deployRefused" record naming the thrower's life,
    // shown as a HUD notice to that thrower alone.
    fn deploy_refused_notices(&mut self, receiver: &Receiver, tick: u32) {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct DeployRefused<'a> {
            kind: &'a str,
            #[serde(default)]
            owner_id: u32,
            #[serde(default)]
            owner_generation: u32,
            #[serde(default)]
            label: &'a str,
        }
        if !receiver.own.alive {
            return;
        }
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        for field in receiver
            .publications
            .iter()
            .filter(|f| f.row[r::KIND] == f64::from(k::COMBAT) && f.row[r::SCHEMA] == 8.)
        {
            let Ok(ev) = serde_json::from_slice::<DeployRefused>(&field.bytes[..field.length]) else {
                continue;
            };
            if ev.kind == "deployRefused" && ev.label == "turret" && (ev.owner_id, ev.owner_generation) == own {
                self.queue(NoticeAt {
                    sequence: self.sequence,
                    until: tick.saturating_add(wire::NOTICE_TICKS),
                    value: Notice::message(None, crate::local::mission_view::TURRET_LIMIT_NOTICE),
                });
            }
        }
    }

    // A hero's power lock, as his own correction names its target, drawn on
    // that soldier's replicated row with his posture's blast sphere.
    fn lock(&mut self, receiver: &Receiver, tick: u32, out: &mut Observation) {
        use crate::local::mission_view::{next_lock_before, Locked, LockedPose};
        out.locked = receiver.own.power_lock.filter(|_| receiver.own.alive).and_then(|(slot, life)| {
            let row = receiver.active().find(|row| row[r::KIND] == f64::from(k::SOLDIER)
                && row[r::ID] == f64::from(slot) && row[r::GENERATION] == f64::from(life))?;
            let posture = bfe_sim::gen::Posture::from_u8(row[r::POSTURE] as u8).unwrap_or(bfe_sim::gen::Posture::Stand);
            let [middle, radius, _] = bfe_sim::combat::combat::blast_body(posture);
            let now = LockedPose {
                center: [row[r::POSITION], row[r::POSITION + 1] + middle, row[r::POSITION + 2]],
                radius,
            };
            let life = LifeId { slot: u32::from(slot), slab: 0, generation: life };
            let before = next_lock_before(&mut self.previous_lock, life, tick, now);
            Some(Locked { life, before, now })
        });
        if out.locked.is_none() {
            self.previous_lock = None;
        }
    }

    // The weapons in the player's hands, from his predicted arsenal.
    fn slots(&mut self, receiver: &Receiver, hud: &impl Panel, replay: &Replay, tick: u32, out: &mut Observation) {
        let old = out.slots;
        out.slots = [None; 2];
        if !receiver.own.alive { self.held = [None; 2]; return; }
        let selected = replay.selected();
        let mut counts = [0usize; 2];
        for weapon in replay.weapons() {
            let Some((loadout, channel)) = hud.loadout(weapon.def.0) else { continue };
            let chosen = counts[channel] as f64 == selected[channel];
            counts[channel] += 1;
            if !chosen { continue; }
            let changed = match self.held[channel] {
                Some((id, since)) if id == weapon.def.0 => since,
                _ => tick,
            };
            self.held[channel] = Some((weapon.def.0, changed));
            let (rounds, reserve, clip) =
                bfe_sim::units::infantry::screen::ammunition(&weapon, loadout.rounds, loadout.base.as_str());
            let ready_in = if weapon.reload_left > weapon.wait { weapon.reload_left } else { weapon.wait };
            // The clip's share is the predicted arsenal's, under a local view's
            // rule; the heat and refire gauges are the local screens' rule
            // (`screen::gauges`) on the predicted weapon, whose heat the
            // server's corrections carry.
            let (heat, overheated, refire) =
                bfe_sim::units::infantry::screen::gauges(loadout.gauges, weapon.heat, weapon.overheated, weapon.reload_left, weapon.wait);
            let charge = bfe_sim::units::infantry::screen::charge_fraction(
                weapon.charging,
                weapon.held,
                weapon.limit,
                loadout.max_pressed,
            );
            out.slots[channel] = Some(Slot { id: weapon.def.0, name: loadout.name, base: loadout.base, power: loadout.power, icon: loadout.icon,
                icon_fallback: loadout.icon_fallback,
                reticle: loadout.reticle, rounds, reserve,
                charge: charge.map(|now| (old[channel].filter(|slot| slot.id == weapon.def.0).and_then(|slot| slot.charge).map_or(0., |(_, last)| last), now)), changed,
                ready: (ready_in.is_finite() && ready_in > 0.).then(|| tick.saturating_add((ready_in * 60.).ceil() as u32)),
                clip: clip.map(|now| {
                    // The gauge moves from the share it showed last for the same weapon.
                    (old[channel].filter(|slot| slot.id == weapon.def.0).and_then(|slot| slot.clip).map_or(now, |(_, last)| last), now)
                }),
                heat: heat.map(|now| (old[channel].filter(|slot| slot.id == weapon.def.0).and_then(|slot| slot.heat).map_or(now, |(_, last)| last), now)),
                overheated,
                refire: refire.map(|now| (old[channel].filter(|slot| slot.id == weapon.def.0).and_then(|slot| slot.refire).map_or(now, |(_, last)| last), now)) });
        }
    }
}

/// Shared by both games, including battles without a mission publication.
pub(crate) fn name_point(row: &[f64; r::STRIDE], hud: &impl Panel, character: usize) -> NamePoint {
    let life = LifeId { slot: row[r::ID] as u32, slab: 0, generation: row[r::GENERATION] as u32 };
    let scale = hud.class_scale(row[r::CLASS_ID] as usize);
    let height = super::hud_target::unit_height(row[r::KIND] as u32, row[r::STATE] as u32, row[r::POSTURE], scale);
    let head = [row[r::POSITION] as f32, (row[r::POSITION + 1] + 1.2 * height) as f32, row[r::POSITION + 2] as f32];
    NamePoint { life, team: row[r::TEAM] as u8, character, head }
}

/// Shared health rounds to whole points, so a living hero can have zero on the wire.
/// The unit state records death (7) and a thrown corpse (8). A droideka also has a body flag.
pub(crate) fn snapshot_body_alive(row: &[f64; r::STRIDE]) -> bool {
    row[r::DEAD] == 0. && !matches!(row[r::STATE] as u32, 7 | 8)
}

/// Whether the player is shown leaving the battlefield: alive, and his soldier
/// is (`soldier`, his countdown as the authority says it), or the craft he sits
/// in (any seat) is outside: its out-of-bounds timer runs, as his own Space
/// body carries it.
fn leaving(alive: bool, soldier: Option<f32>, own_body: Option<&bfe_sim::wire::space::OwnSpaceBody>) -> bool {
    use bfe_sim::wire::space::OwnSpaceBody;
    alive && (soldier.is_some() || own_body.is_some_and(|body| matches!(body, OwnSpaceBody::Pilot(own) if own.oob_timer >= 0.)))
}

#[cfg(test)]
mod tests;
