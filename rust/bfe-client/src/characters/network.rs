//! Read the existing published motion and action journal without retaining packet memory.
use crate::online::publications::Field;
use crate::online::receiver::seat_lease;
use bfe_content_native::animation2::{
    state::{Action, Air, Direction, State, HIT_OVERLAY_SECONDS},
    Class,
};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::wire::melee::{CastPose, Display, MeleePose, TumblePose};
use bfe_sim::{gen::Soldier, movement::soldier::swbf2::RollDirection};
use serde::Deserialize;
use three::Matrix4;

const HARD_LANDING_SECONDS: f64 = 1.5;
const HARD_LANDING_MIN_SECONDS: f64 = 0.5;
const LANDING_CANCEL_SPEED_SQ: f64 = 0.01;
const AIR_RESTART_VY_STEP: f64 = 4.0;
/// A soldier stays alert for 2.5 s after it last fired or took up a weapon.
const ALERT_TICKS: u32 = 150;
/// A thrown weapon's round leaves the hand at most this long after its press
/// (2005 detonators, mines and dispensers: InitialSalvoDelay 0.25 to 0.51 s).
const THROW_RELEASE_TICKS: u32 = 60;

/// How far health may fall between two rows `ticks` apart without a hit: a hero given to a player loses health
/// every tick for its lifetime, which the battle takes off directly, not as damage, so it starts no flinch; one
/// point more covers the wire's rounding of health to whole points.
fn lifetime_fall(ticks: u32) -> f64 {
    bfe_sim::battle::rules::hero_health::LIFETIME_DEBIT_PER_SECOND * f64::from(ticks) / 60. + 1.
}

/// The player's own soldier while this client predicts him, and after it. His
/// poses are of the prediction's ticks, ahead of all the server has said of
/// him, so nothing he does waits for it, and he stands where the prediction
/// shows him this frame. When the prediction stops (he falls, or takes a seat)
/// the server's ticks go on from the last of those.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ahead {
    pub epoch: f64,
    pub id: (u32, u32),
    /// From the tick of his newest correction to his newest pose.
    lead: f64,
    /// From the clock every other soldier is shown at to his.
    clock: f64,
    /// Where he is shown; none once he is not predicted.
    pub root: Option<Matrix4>,
}
/// One frame of the prediction: the tick it stands at, the one it is displayed
/// at, and where it is displayed.
pub(super) struct Predicted {
    pub tick: f64,
    pub displayed: f64,
    pub root: Matrix4,
}
impl Ahead {
    /// The own soldier `id` in `epoch` on a frame whose newest correction is of
    /// `own` and whose display clock shows `clock`.
    pub fn frame(last: Option<Self>, epoch: f64, id: (u32, u32), own: f64, clock: f64, predicted: Option<Predicted>) -> Option<Self> {
        let last = last.filter(|last| last.epoch == epoch && last.id == id);
        let Some(now) = predicted else {
            return last.map(|last| Self { lead: last.lead + f64::from(u8::from(last.root.is_some())), root: None, ..last });
        };
        Some(Self { epoch, id, lead: now.tick - own, clock: now.displayed - clock, root: Some(now.root) })
    }
    /// The tick of his newest pose, and the one he is shown at.
    pub fn newest(&self, own: f64) -> u32 { (own + self.lead).max(0.) as u32 }
    pub fn shown(&self, clock: f64) -> f64 { clock + self.clock }
    /// His record as his prediction has him: the server's of him is of an
    /// older tick. What it cannot foresee (his health) stays the server's.
    pub fn record(&self, row: &[f64; r::STRIDE], body: Option<&Soldier>) -> [f64; r::STRIDE] {
        let mut row = *row;
        // Keep the world's counter. Predicted rounds arrive separately with
        // their weapon and channel. An aggregate count cannot distinguish an
        // offhand round from the gun in hand.
        if let Some(body) = body.filter(|_| !dead(&row)) {
            row[r::POSITION..r::POSITION + 3].copy_from_slice(&body.position);
            row[r::VELOCITY..r::VELOCITY + 3].copy_from_slice(&body.velocity);
            (row[r::YAW], row[r::PITCH]) = (body.aim_yaw, body.aim_pitch);
            row[r::POSTURE] = f64::from(body.posture as u8);
            row[r::STATE] = body.air.map_or(0., |air| f64::from(air as u8 + 1));
            row[r::DISC] = 0.;
        }
        row
    }
}
/// A 2005 soldier's sprint and roll: the roll `seconds` after its first step,
/// of a window `window` seconds long.
pub(super) fn movement(state: &mut State, sprint: bool, roll: Option<(RollDirection, f64, f64)>) {
    state.sprint = sprint;
    state.roll = roll.map(|(direction, ..)| match direction {
        RollDirection::Forward => Direction::Forward,
        RollDirection::Left => Direction::Left,
        RollDirection::Right => Direction::Right,
    });
    if let Some((_, seconds, window)) = roll {
        (state.phase_time, state.roll_seconds) = (Some(seconds), Some(window));
    }
}

/// The attack happened between two authoritative observations. The first
/// damaged (or dead) pose owns the facing, even if feedback arrives later.
struct HitBearing {
    since: u32,
    observed: u32,
    yaw: f64,
    event: Option<u32>,
    direction: Option<Direction>,
    contact: bool,
}

impl HitBearing {
    fn new(last: Option<u32>, observed: u32, yaw: f64, previous: Option<&Self>) -> Self {
        // A world step publishes its events at the opening tick. A dropped
        // snapshot can leave more than one interval to cover. The boundary
        // tick is eligible only if it wasn't used by a previous flinch.
        let mut since = last.unwrap_or(observed.saturating_sub(3)).max(observed.saturating_sub(12));
        if let Some(used) = previous.and_then(|b| b.event) {
            since = since.max(used.saturating_add(1));
        }
        Self {
            since, observed, yaw, event: None, direction: None, contact: false,
        }
    }

    fn resolve(
        &mut self,
        now: u32,
        damage: Option<(u32, Option<[f64; 3]>)>,
        contact: Option<(u32, Direction)>,
    ) -> Option<Direction> {
        // Allow one server interval for a late bearing of this very hit.
        // A body-space melee contact wins over a source point at the same tick.
        if !self.contact && now.saturating_sub(self.observed) <= 3 {
            let matches = |at| (self.since..=self.observed).contains(&at)
                && self.event.is_none_or(|event| event == at);
            let damage = damage.filter(|&(at, _)| matches(at));
            let contact = contact.filter(|&(at, _)| matches(at));
            if let Some((at, dir)) = contact.filter(|&(at, _)| damage.is_none_or(|(t, _)| at >= t)) {
                self.event = Some(at);
                self.direction = Some(dir);
                self.contact = true;
            } else if let Some((at, bearing)) = damage {
                self.event = Some(at);
                self.direction = self.direction.or_else(|| bearing.map(|d| Direction::from_velocity(d, self.yaw)));
            }
        }
        self.direction
    }
}

#[derive(Default)]
pub(super) struct Clocks {
    pub last: Option<u32>,
    pub awarded_hero: bool,
    position: Option<[f64; 3]>,
    seat: Option<(u32, u32, usize)>,
    pub rider_heading: Option<(u32, f64)>,
    health: f64,
    fire: f64,
    /// A detailed shot notice owns this snapshot's counter edge.
    shot_notified: bool,
    death: Option<u32>,
    hit: Option<u32>,
    hit_melee: bool,
    last_world: Option<u32>,
    bearing: Option<HitBearing>,
    action: Option<(Action, u32)>,
    phase: (u8, u32),
    air_start: Option<u32>,
    landed: Option<u32>,
    hard_landing: bool,
    vertical_speed: f64,
    jump_count: Option<u32>,
    impact: Option<(u32, Option<[f64; 3]>)>,
    /// Directional hit from the local ring or the published melee journal.
    contact_impact: Option<(u32, Direction)>,
    /// Latest melee hit contact `(world_tick, sequence, direction)` for starting a full flinch.
    melee_contact: Option<(u32, u32, Direction)>,
    /// Last consumed melee hit contact `(world_tick, sequence)` so ring replay does not retrigger.
    seen_melee_contact: Option<(u32, u32)>,
    /// Monotonic local sequence counter for online melee contact events.
    melee_seq: u32,
    /// Tick of the last weapon selection or respawn that keeps the soldier alert.
    alert_from: Option<u32>,
    /// Tick of the last shot, which holds alert through the weapon's shot delay plus 2.5 s.
    shot_from: Option<u32>,
    weapon: Option<usize>,
    /// A new weapon's event can arrive before the row reporting the switch.
    shown_reload: Option<u32>,
    /// Elapsed reload ticks for holstered primaries. The unit presentation
    /// payload admits up to twelve weapons per soldier.
    paused_reload: [Option<u32>; 12],
    /// Tick of the last press of a thrown weapon, whose throw clip plays from it.
    throw_from: Option<u32>,
    /// Last predicted own thrown-weapon `(def_idx, throw_time)` so throw
    /// animation starts once per press without waiting for RTT.
    predicted_throw: Option<(usize, f64)>,
    choked: Option<(u32, u32)>,
    /// The battle's last melee pose for this life (swing, guard, guard reaction).
    pub melee: Option<MeleePose>,
    /// The pose of a power this life casts or holds, as the battle last published it.
    pub cast: Option<CastPose>,
    /// The clip of the choke that holds this life, as the battle last published it.
    pub choke: Option<u32>,
    /// The tumble/recovery phase of this life, as the battle last published it.
    pub tumble: Option<TumblePose>,
    /// How the newest published swing is caught up with (`Swing`).
    pub swing: Swing,
}
pub(super) struct Event {
    pub owner: (u32, u32),
    pub tick: u32,
    pub action: Action,
    pub weapon_id: usize,
    pub channel: u8,
    pub shot: bool,
    /// The press of a thrown weapon (a grenade, a mine, a dispenser): its throw
    /// starts here, and the round it lets go of later is the same throw.
    pub prepare: bool,
}

/// The local player's replay supplies only weapons whose shots are drawn
/// ahead of the battle. The other weapons still fire from their world events.
#[derive(Clone, Copy, Default)]
pub(super) struct ShotReplay<'a> {
    pub rounds: &'a [crate::online::replay::Shot],
    pub ids: &'a [usize],
    pub ahead: &'a [bool],
}
impl ShotReplay<'_> {
    pub fn predicts(self, id: usize) -> bool {
        self.ahead.get(id) == Some(&true)
    }

    pub fn apply(
        self,
        clocks: &mut Clocks,
        class: &Class,
        weapon_index: impl Fn(usize) -> Option<usize>,
        row: &[f64; r::STRIDE],
        now: u32,
        predicted_body: bool,
    ) {
        for shot in self.rounds {
            if shot.recon.is_some() { continue; }
            let Some(&id) = self.ids.get(shot.weapon) else { continue };
            if self.predicts(id) {
                // Online the player is on the replay's clock. In a local
                // battle put the round on the tick the body has reached.
                let at = if predicted_body { (shot.tick as u32).min(now) } else { now };
                clocks.round(class, weapon_index(id), shot.button as u8, at);
            }
        }
        if self.predicts(row[r::WEAPON] as usize) {
            clocks.fire = row[r::FIRE_COUNTER];
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message<'a> {
    kind: &'a str,
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    action: Option<&'a str>,
    #[serde(default)]
    bank: &'a str,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    channel: u8,
    #[serde(default)]
    weapon_id: usize,
    #[serde(default)]
    melee: bool,
    #[serde(default)]
    prepare: bool,
}
/// A hero's published throw: who it belongs to and what it says.
pub(super) fn throw(field: &Field) -> Option<((u32, u32), bfe_sim::wire::thrown::Throw)> {
    use bfe_sim::wire::thrown::{ID_BASE, SCHEMA};
    if field.row[r::KIND] != k::SUMMARY as f64 || field.row[r::SCHEMA] != SCHEMA {
        return None;
    }
    let throw = bfe_sim::wire::thrown::Throw::decode(&field.bytes[..field.length])?;
    let id = field.row[r::ID] - ID_BASE;
    (id >= 0. && id < f64::from(u32::MAX)).then_some(((id as u32, field.row[r::GENERATION] as u32), throw))
}
pub(super) fn action_event(field: &Field) -> Option<Event> {
    if field.row[r::KIND] != k::COMBAT as f64 || field.row[r::SCHEMA] != 8. {
        return None;
    }
    let msg: Message = serde_json::from_slice(&field.bytes[..field.length]).ok()?;
    let action = match (msg.kind, msg.action) {
        ("weaponAction", Some("reload")) => Action::Reload,
        // A thrown weapon's press starts its throw on the held gun's stance:
        // "shoot" selects the lower underhand clip (FireSecondary) while
        // "shoot2".."shoot5" select the high overhand clip (FireSecondary2).
        ("weaponAction", Some(name @ ("shoot" | "shoot2" | "shoot3" | "shoot4" | "shoot5"))) => {
            if msg.bank.is_empty() || msg.prepare {
                if name == "shoot" {
                    Action::FireSecondary
                } else {
                    Action::FireSecondary2
                }
            } else {
                Action::Fire
            }
        }
        // Melee has a separate swing or combo. A repair tick, on the other
        // hand, is the only notice that plays the tool's shoot clip.
        ("shot", _) if msg.mount_id == 0 && msg.melee => Action::None,
        ("shot", _) if msg.mount_id == 0 => Action::Fire,
        ("endWeaponAction", _) => Action::None,
        _ => return None,
    };
    Some(Event {
        owner: (msg.owner_id, msg.owner_generation),
        tick: field.row[r::TICK] as u32,
        action,
        weapon_id: msg.weapon_id,
        channel: msg.channel,
        shot: msg.kind == "shot",
        prepare: msg.prepare,
    })
}
pub(super) fn dead(row: &[f64; r::STRIDE]) -> bool {
    // Soldier states 7 and 8 come from the server's death flag. In older
    // recordings a live soldier below half a point also has zero display HP.
    row[r::DEAD] != 0. || matches!(row[r::STATE] as u8, 7 | 8)
}
impl Clocks {
    pub fn sync_combat(&mut self, current: Option<Display>) {
        let display = current.unwrap_or_default();
        self.melee = display.melee;
        self.cast = display.cast;
        self.choke = display.choked;
        self.tumble = display.tumble;
    }

    pub fn note_jump_count(&mut self, count: u32, tick: u32, phase: u8) {
        if self.jump_count.is_some_and(|prev| prev != count) && phase == 1 {
            self.air_start = Some(tick);
        }
        self.jump_count = Some(count);
    }
    pub fn incoming(&mut self, tick: u32, bearing: Option<[f64; 3]>) {
        if self.impact.is_none_or(|(old, _)| old <= tick) {
            self.impact = Some((tick, bearing));
        }
    }
    pub fn contact_impact(&mut self, tick: u32, direction: Direction) {
        if self.contact_impact.is_none_or(|(old, _)| old <= tick) {
            self.contact_impact = Some((tick, direction));
        }
        if self
            .melee_contact
            .is_none_or(|(old, _, old_dir)| old < tick || (old == tick && old_dir != direction))
        {
            self.melee_seq = self.melee_seq.wrapping_add(1);
            self.melee_contact = Some((tick, self.melee_seq, direction));
        }
    }
    fn begin_hit(&mut self, world_tick: u32, yaw: f64) {
        self.bearing = Some(HitBearing::new(self.last_world, world_tick, yaw, self.bearing.as_ref()));
    }
    pub fn local_contacts(
        &mut self,
        contacts: impl Iterator<Item = bfe_sim::units::infantry::contact::Contact>,
        row: &[f64; r::STRIDE],
        tick: u32,
    ) {
        use bfe_sim::combat::combo::DeflectDirection as D;
        use bfe_sim::units::infantry::contact::{Cause, Outcome};
        let dying = dead(row);
        let mut last_contact = None;
        let mut last_melee = None;
        for e in contacts {
            if e.target.generation == 0
                || e.target.slot != row[r::ID] as u32
                || e.target.generation != row[r::GENERATION] as u32
                || e.tick > tick
                || e.outcome != Outcome::Hit
            {
                continue;
            }
            let dir = match e.direction {
                D::Left | D::FrontLeft => Direction::Left,
                D::Right | D::FrontRight => Direction::Right,
                D::Back => Direction::Backward,
                D::Forward => Direction::Forward,
            };
            if !dying || (e.before > 0. && e.after <= 0.) {
                last_contact = Some((e.tick, dir));
            }
            if !dying && matches!(e.cause, Cause::Saber { .. } | Cause::Throw { .. }) {
                last_melee = Some((e.tick, e.sequence, dir));
            }
        }
        self.contact_impact = last_contact;
        if let Some(melee) = last_melee {
            self.melee_contact = Some(melee);
        }
    }
    /// A shot, a new weapon, a charge or a zoomed sight raises the weapon again from `tick`.
    pub(super) fn refresh_alert(&mut self, tick: u32) {
        if self.alert_from.is_none_or(|from| from < tick) {
            self.alert_from = Some(tick);
        }
    }
    fn refresh_shot_alert(&mut self, tick: u32) {
        if self.shot_from.is_none_or(|from| from < tick) {
            self.shot_from = Some(tick);
        }
    }
    /// The same trigger can arrive as a shot, a counter change and (for
    /// locally replayed guns) a predicted round. Only one starts the clip.
    pub fn published(&mut self, e: Event, class: &Class, weapon: Option<usize>, predicted: bool) {
        if e.prepare {
            if !predicted {
                self.throw_pressed(e.action, e.tick);
            }
        } else if e.shot {
            self.shot_notified = true;
            if e.action == Action::None {
                self.refresh_shot_alert(e.tick);
            } else if !predicted {
                self.round(class, weapon, e.channel, e.tick);
            }
        } else {
            self.event(e.action, e.tick);
        }
    }
    /// Predict an online 2005 soldier's thrown-weapon start from his replayed
    /// arsenal so third-person throw animations begin at press instead of waiting
    /// for the server's `weaponAction` prepare event.
    pub fn predict_throw(
        &mut self,
        throwing: Option<(usize, f64, bool, f64, Option<usize>)>,
        class: &Class,
        tick: u32,
    ) {
        let Some((def_idx, throw_time, is_grenade, charge, weapon)) = throwing else {
            self.predicted_throw = None;
            return;
        };
        let started = match self.predicted_throw {
            Some((prev_idx, prev_time)) if prev_idx == def_idx => prev_time - throw_time > 0.05,
            _ => true,
        };
        self.predicted_throw = Some((def_idx, throw_time));
        if started {
            let high = if is_grenade {
                charge > 0.4
            } else {
                weapon.is_some_and(|w| class.tables.fire_anim(w) != 0)
            };
            let action = if high {
                Action::FireSecondary2
            } else {
                Action::FireSecondary
            };
            self.throw_pressed(action, tick);
        }
    }
    /// The trigger identifies the firing weapon. Its offhand clip is played
    /// on the stance of the primary still in the soldier's hands.
    pub fn round(&mut self, class: &Class, weapon: Option<usize>, channel: u8, tick: u32) {
        let tables = &class.tables;
        let offhand = weapon.map_or(channel == 1, |w| tables.offhand_weapon(w));
        let action = if offhand {
            if self.throwing(tick) || (weapon.is_some_and(|w| tables.instant_anim(w)) && self.cast.is_some()) {
                return;
            }
            if weapon.is_some_and(|w| tables.fire_anim(w) == 1) {
                Action::FireSecondary2
            } else {
                Action::FireSecondary
            }
        } else {
            Action::Fire
        };
        self.event(action, tick);
    }
    /// A thrown weapon pressed at `tick`: its throw plays from there.
    pub fn throw_pressed(&mut self, action: Action, tick: u32) {
        if self.throw_from.is_none_or(|from| from < tick) {
            self.throw_from = Some(tick);
        }
        self.event(action, tick);
    }
    /// Whether the throw last pressed is still letting go of its round at `tick`.
    pub fn throwing(&self, tick: u32) -> bool {
        self.throw_from
            .is_some_and(|from| from <= tick && tick - from <= THROW_RELEASE_TICKS)
    }
    pub fn event(&mut self, action: Action, tick: u32) {
        if matches!(
            action,
            Action::Fire | Action::FireSecondary | Action::FireSecondary2
        ) {
            self.refresh_shot_alert(tick);
        }
        if self.action.is_none_or(|(_, t)| t <= tick) {
            self.action = Some((action, tick));
        }
    }
    fn switch_primary(&mut self, old: usize, new: usize, tick: u32) {
        // SWBF2 deselect_for_family pauses a reload. Reselecting the weapon
        // resumes it without publishing a second reload start. A fresh event
        // in this same update belongs to the new selection.
        if let (Some(from), Some(slot)) = (self.shown_reload, self.paused_reload.get_mut(old)) {
            *slot = Some(tick.saturating_sub(from));
        }
        let resume = self.paused_reload.get_mut(new).and_then(Option::take);
        if self.action.is_some_and(|(action, from)| {
            self.last.is_none_or(|last| from > last)
                || matches!(action, Action::FireSecondary | Action::FireSecondary2)
        }) {
            return;
        }
        self.action = resume.map(|age| (Action::Reload, tick.saturating_sub(age)));
    }
    pub fn choke_elapsed(&mut self, anim: Option<u32>, tick: u32) -> Option<(u32, f64)> {
        let Some(crc) = anim else {
            self.choked = None;
            return None;
        };
        let start = match self.choked {
            Some((prev, start)) if prev == crc => start,
            _ => {
                self.choked = Some((crc, tick));
                tick
            }
        };
        Some((crc, f64::from(tick.saturating_sub(start)) / 60.))
    }
    /// A complete snapshot confirms that any omitted row still has its last value.
    pub fn sample_tick(
        &self,
        row: &[f64; r::STRIDE],
        record_tick: u32,
        snapshot_tick: u32,
    ) -> Option<u32> {
        let tick = snapshot_tick.max(record_tick);
        self.last
            .is_none_or(|last| {
                tick > last
                    || (tick == last
                        && (self.fresh_cut(row)
                            || self.seat != seat_lease(row)
                            || (self.death.is_some() && !dead(row))))
            })
            .then_some(tick)
    }
    fn fresh_cut(&self, row: &[f64; r::STRIDE]) -> bool {
        row[r::DISC] != 0.
            && self
                .position
                .is_some_and(|old| old != row[r::POSITION..r::POSITION + 3])
    }
    #[cfg(test)]
    pub fn state(&mut self, row: &[f64; r::STRIDE], tick: u32, weapon: usize, class: &Class) -> State {
        self.state_at(row, tick, tick, weapon, class)
    }
    pub fn state_at(
        &mut self,
        row: &[f64; r::STRIDE],
        tick: u32,
        world_tick: u32,
        weapon: usize,
        class: &Class,
    ) -> State {
        let discontinuity = self.fresh_cut(row);
        let position = std::array::from_fn(|i| row[r::POSITION + i]);
        self.position = Some(position);
        let velocity = std::array::from_fn(|i| row[r::VELOCITY + i]);
        let phase = row[r::STATE] as u8;
        let age = |from| f64::from(tick.saturating_sub(from)) / 60.;
        if self.last.is_none() || self.phase.0 != phase {
            let previous = self.phase.0;
            self.landed = (phase == 0 && matches!(previous, 1..=4)).then_some(tick);
            if self.landed.is_some() {
                self.hard_landing = matches!(previous, 1 | 2)
                    && self
                        .air_start
                        .is_some_and(|start| age(start) > HARD_LANDING_SECONDS);
                self.air_start = None;
            } else if matches!(phase, 1 | 2) {
                if self.air_start.is_none() || previous == 4 {
                    self.air_start = Some(tick);
                }
            } else {
                self.air_start = None;
            }
            self.phase = (phase, tick);
        } else if phase == 1 && velocity[1] - self.vertical_speed > AIR_RESTART_VY_STEP {
            self.air_start = Some(tick);
        }
        let hit_limit = |melee: bool, dir: Option<Direction>| {
            if melee {
                class.tables.hit_duration(&class.animation, weapon, row[r::POSTURE] == 1., dir)
            } else {
                HIT_OVERLAY_SECONDS
            }
        };
        if self.hit.is_some_and(|t| {
            age(t) >= hit_limit(self.hit_melee, self.bearing.as_ref().and_then(|b| b.direction))
        }) {
            self.hit = None;
            self.hit_melee = false;
        }
        if dead(row) {
            self.hit = None;
            self.hit_melee = false;
            if self.death.is_none() {
                self.death = Some(tick);
                self.begin_hit(world_tick, row[r::YAW]);
            }
        } else if let Some(last) = self.last {
            if self.death.take().is_some() {
                self.action = None;
                self.paused_reload.fill(None);
                self.impact = None;
                self.contact_impact = None;
                self.melee_contact = None;
                self.seen_melee_contact = None;
                self.hit_melee = false;
                self.bearing = None;
                self.shot_from = None;
                self.refresh_alert(tick);
            } else {
                let damaged = row[r::HEALTH] < self.health - lifetime_fall(tick.saturating_sub(last));
                let fresh_melee = self.melee_contact.filter(|&(at, seq, _)| {
                    at <= world_tick
                        && world_tick.saturating_sub(at) <= 12
                        && self.seen_melee_contact != Some((at, seq))
                });
                if let Some((at, seq, dir)) = fresh_melee {
                    self.seen_melee_contact = Some((at, seq));
                    let lag = world_tick.saturating_sub(at);
                    self.hit = Some(tick.saturating_sub(lag));
                    self.hit_melee = true;
                    let mut bearing = HitBearing::new(
                        self.last_world,
                        world_tick,
                        row[r::YAW],
                        self.bearing.as_ref(),
                    );
                    bearing.event = Some(at);
                    bearing.direction = Some(dir);
                    bearing.contact = true;
                    self.bearing = Some(bearing);
                } else if damaged && (!self.hit_melee || self.hit.is_none()) {
                    self.hit = Some(tick);
                    self.hit_melee = false;
                    self.begin_hit(world_tick, row[r::YAW]);
                }
                if row[r::FIRE_COUNTER] != self.fire && !self.shot_notified && !self.throwing(tick) {
                    // The round a throw lets go of is counted too: it is the
                    // throw already playing, not a shot of the gun in hand.
                    self.event(Action::Fire, tick);
                }
            }
        }
        if let Some(previous) = self.weapon.filter(|&previous| previous != weapon) {
            self.switch_primary(previous, weapon, tick);
            if self.shot_from.is_some_and(|from| from < tick) {
                self.shot_from = None;
            }
            self.refresh_alert(tick);
        }
        if !dead(row) && row[r::CHARGE] > 0. {
            self.refresh_alert(tick);
        }
        self.weapon = Some(weapon);
        self.last = Some(tick);
        self.last_world = Some(world_tick);
        self.health = row[r::HEALTH];
        self.fire = row[r::FIRE_COUNTER];
        self.shot_notified = false;
        self.vertical_speed = velocity[1];
        let yaw = row[r::YAW];
        if self.hit.is_some_and(|t| {
            age(t) >= hit_limit(self.hit_melee, self.bearing.as_ref().and_then(|b| b.direction))
        }) {
            self.hit = None;
            self.hit_melee = false;
        }
        // End the previous gun pose at takeoff, including a late shot notice
        // from the last grounded tick. Offhand throws and reloads keep playing.
        if matches!(phase, 1 | 2) && matches!(self.action, Some((Action::Fire, _))) {
            self.event(Action::None, tick);
        }
        let (action, from) = self
            .death
            .map(|t| (Action::Death, t))
            .or(self.action)
            .unwrap_or((Action::None, tick));
        let seat = seat_lease(row);
        if seat != self.seat || discontinuity {
            self.rider_heading = None;
        }
        self.seat = seat;
        let shot_alert_ticks = ALERT_TICKS.saturating_add(
            (class.tables.shot_delay(weapon).max(0.) * 60.).round() as u32,
        );
        let mut s = State {
            tick,
            awarded_hero: self.awarded_hero,
            discontinuity,
            position,
            yaw,
            pitch: row[r::PITCH],
            hit_elapsed: self.hit.map(age),
            melee_hit: self.hit_melee && self.hit.is_some(),
            impact: self.bearing.as_mut()
                .filter(|_| self.hit.is_some() || self.death.is_some())
                .and_then(|bearing| bearing.resolve(world_tick, self.impact, self.contact_impact)),
            hard_landing: self.hard_landing,
            seat: self.seat,
            velocity,
            crouch: row[r::POSTURE] == 1.,
            weapon,
            action,
            elapsed: age(from),
            phase_time: Some(age(self.phase.1)),
            air: match phase {
                1 => Air::Jump,
                2 => Air::Fall,
                3 => Air::Thrown,
                4 => Air::Jet,
                0 if self.landed.is_some() => Air::Land,
                _ => Air::Ground,
            },
            roll: matches!(phase, 5 | 6).then(|| Direction::from_velocity(velocity, yaw)),
            alert: self
                .alert_from
                .is_some_and(|from| tick < from.saturating_add(ALERT_TICKS))
                || self
                    .shot_from
                    .is_some_and(|from| tick < from.saturating_add(shot_alert_ticks)),
            ..Default::default()
        };
        if let Some(landed) = self.landed {
            let row = class.tables.sample(&class.animation, &s, 0.).motion;
            let duration = [row.base, row.lower, row.upper]
                .into_iter()
                .flatten()
                .map(|i| class.animation.clips[i].duration())
                .fold(0., f64::max);
            let land_age = age(landed);
            let moving =
                velocity[0] * velocity[0] + velocity[2] * velocity[2] >= LANDING_CANCEL_SPEED_SQ;
            let cancelled = moving
                && ((!self.hard_landing && land_age > 0.)
                    || (self.hard_landing && land_age > HARD_LANDING_MIN_SECONDS));
            if land_age >= duration || cancelled {
                self.landed = None;
                s.air = Air::Ground;
            }
        }
        if action != Action::Death && action != Action::None {
            let duration = class.tables.action_duration(&class.animation, weapon, s.crouch, action);
            if s.elapsed >= duration {
                s.action = Action::None;
            }
        }
        self.shown_reload = (s.action == Action::Reload).then_some(from);
        s
    }
}

/// The action a published cast pose plays: the power weapon's fire, second fire or throw clip.
pub(super) fn cast_action(cast: &CastPose) -> Action {
    match cast.fire_anim {
        2 => Action::Throw,
        1 => Action::FireSecondary2,
        _ => Action::FireSecondary,
    }
}

/// Every soldier but the local player shows the melee pose the battle published for its
/// life, at the state's tick: the same table rows, clip clock, blade mask, guard
/// reaction and swing turn as the player's own sample. Weapon actions, hits and death keep their own clocks.
pub(super) fn published_combo(s: &mut State, pose: &MeleePose) {
    let tick = f64::from(s.tick);
    s.combo = Some(usize::from(pose.state));
    s.anim_time = pose.anim_time(tick);
    s.blades_off = pose.blades_off;
    s.swing_turn = pose.swing_turn;
    if let Some((clip, time)) = pose.reaction_at(tick) {
        s.contact_clip = Some(clip);
        s.anim_time = time;
    }
}

/// How fast a swing first drawn part way in plays until it is back on the battle's clock.
pub(super) const SWING_CATCH_UP: f64 = 2.;
/// A swing drawn more than this far in when first seen (a late joiner, a long held guard) is shown where it is.
const SWING_CATCH_LIMIT: f64 = 0.5;

/// A swing first drawn part way in starts from its first frame and plays at `SWING_CATCH_UP` times its speed until
/// it is where the battle has it. The player's own hero is drawn ahead of the server, so his swings come back
/// already begun (a tenth of a second on a LAN, a fifth at 80 ms), and any hero's arrives up to a publication late.
/// The drawn clip never runs ahead of the battle's and is on it after as long as it was behind; a looping state
/// (an idle) has no start to show and is left as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Swing {
    key: Option<(u16, f64)>,
    first: f64,
    behind: f64,
}
impl Swing {
    /// The clip time to draw `pose` at `tick`, where the battle has it at `battle` seconds.
    pub fn time(&mut self, pose: &MeleePose, tick: u32, battle: f64) -> f64 {
        let tick = f64::from(tick);
        if self.key != Some((pose.state, pose.origin)) {
            self.key = Some((pose.state, pose.origin));
            self.first = tick;
            let once = pose.loop_mode != bfe_sim::combat::combo::LoopMode::Wrap;
            self.behind = if once && battle <= SWING_CATCH_LIMIT { battle.max(0.) } else { 0. };
        }
        let caught = (tick - self.first).max(0.) / 60. * (SWING_CATCH_UP - 1.);
        (battle - (self.behind - caught).max(0.)).max(0.)
    }
}

/// A published 2005 melee hit contact's target life, tick, and incoming bearing.
pub(super) fn contact_impact(field: &Field) -> Option<((u32, u32), u32, Direction)> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ContactMessage<'a> {
        kind: &'a str,
        #[serde(default)]
        action: &'a str,
        #[serde(default)]
        target_id: u32,
        #[serde(default)]
        target_generation: u32,
        #[serde(default)]
        name: &'a str,
    }
    if field.row[r::KIND] != f64::from(k::COMBAT) || field.row[r::SCHEMA] != 8. {
        return None;
    }
    let msg: ContactMessage = serde_json::from_slice(field.bytes.get(..field.length)?).ok()?;
    if msg.kind != "contact" || !matches!(msg.action, "hit" | "throwHit") || msg.target_id == 0 {
        return None;
    }
    let direction = match msg.name {
        "left" => Direction::Left,
        "right" => Direction::Right,
        "back" => Direction::Backward,
        "forward" => Direction::Forward,
        _ => return None,
    };
    Some((
        (msg.target_id, msg.target_generation),
        field.row[r::TICK] as u32,
        direction,
    ))
}

/// The damage/death payload contains the target point and, optionally, the
/// source point. If the sender omits the point, use the same-life attacker.
type Bearing = ((u32, u32), Option<[f64; 3]>);

pub(super) fn impact(
    field: &Field,
    receiver: &crate::online::receiver::Receiver,
) -> Option<Bearing> {
    if field.row[r::KIND] != f64::from(k::COMBAT) || !matches!(field.row[r::SCHEMA] as u32, 3 | 4) {
        return None;
    }
    let b = field.bytes.get(..field.length)?;
    let id = |at| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let position = |at| -> Option<[f64; 3]> {
        let mut p = [0.; 3];
        for (i, to) in p.iter_mut().enumerate() {
            let start = at + i * 8;
            *to = f64::from_le_bytes(b.get(start..start + 8)?.try_into().ok()?);
        }
        p.iter().all(|v| v.is_finite()).then_some(p)
    };
    let victim = (id(4)?, id(8)?);
    let target = position(20)?;
    let has_source = u16::from_le_bytes(b.get(52..54)?.try_into().ok()?);
    let source = if has_source != 0 {
        position(54)
    } else {
        let (attacker, generation) = (id(12)?, id(16)?);
        [k::SOLDIER, k::DROIDEKA, k::VEHICLE, k::TURRET]
            .into_iter()
            .find_map(|kind| receiver.record(kind, attacker.into(), generation.into()))
            .map(|row| std::array::from_fn(|i| row[r::POSITION + i]))
    };
    let bearing = source
        .map(|p| std::array::from_fn(|i| p[i] - target[i]))
        .filter(|v| v[0].hypot(v[2]) > 1e-6);
    Some((victim, bearing))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Two frames a tick, a correction every three ticks and fifteen behind: the
    // own soldier's poses are of the prediction's ticks and his clock is the
    // frame's. When he falls the server's ticks go on from there: no pose is of
    // a tick he was already shown at, and his clock neither stops nor jumps.
    #[test]
    fn the_own_soldier_stays_ahead_of_the_server_and_never_steps_back() {
        let id = (7, 1);
        let mut ahead = None;
        let (mut own, mut clock, mut shown, mut newest) = (100., 95.5, f64::NAN, 0);
        for frame in 0..240 {
            let tick = 115. + f64::from(frame / 2);
            if frame % 6 == 0 { own = 100. + f64::from(frame / 2); }
            clock += 0.5;
            let displayed = tick - 1. + f64::from(frame % 2) / 2.;
            let predicted = Predicted { tick, displayed, root: Matrix4::default() };
            ahead = Ahead::frame(ahead, 1., id, own, clock, Some(predicted));
            let now = ahead.unwrap();
            assert_eq!((now.newest(own), now.shown(clock)), (tick as u32, displayed));
            (newest, shown) = (tick as u32, displayed);
        }
        for frame in 240..300 {
            if frame % 6 == 0 { own += 3.; }
            clock += 0.5;
            ahead = Ahead::frame(ahead, 1., id, own, clock, None);
            let now = ahead.unwrap();
            assert!(now.root.is_none() && now.newest(own) > newest, "frame {frame}");
            assert_eq!(now.shown(clock), shown + 0.5);
            assert!(now.shown(clock) <= f64::from(now.newest(own)) + 3.);
            shown = now.shown(clock);
            if frame == 240 { newest = now.newest(own) - 1; }
        }
        assert_eq!(Ahead::frame(ahead, 1., (7, 2), own, clock, None), None, "the next life starts over");
        assert_eq!(Ahead::frame(ahead, 2., id, own, clock, None), None, "a new epoch starts over even at the same id and life");
        let fresh = Ahead::frame(ahead, 2., id, 10., 8., Some(Predicted { tick: 15., displayed: 14.5, root: Matrix4::default() })).unwrap();
        assert_eq!((fresh.epoch, fresh.id, fresh.newest(10.)), (2., id, 15));
    }

    #[test]
    fn the_own_record_is_his_prediction_s_but_for_what_it_cannot_foresee() {
        let mut row = [0.; r::STRIDE];
        (row[r::HEALTH], row[r::FIRE_COUNTER], row[r::DISC], row[r::STATE], row[r::YAW]) = (180., 9., 1., 1., 2.);
        let body = Soldier { position: [4., 5., 6.], velocity: [1., 0., -1.], aim_yaw: 0.5, aim_pitch: -0.1, posture: bfe_sim::gen::Posture::Crouch, ..Default::default() };
        let now = Predicted { tick: 40., displayed: 39.5, root: Matrix4::default() };
        let ahead = Ahead::frame(None, 1., (7, 1), 30., 25., Some(now)).unwrap();
        let shown = ahead.record(&row, Some(&body));
        assert_eq!((shown[r::POSITION], shown[r::POSITION + 2], shown[r::VELOCITY], shown[r::YAW], shown[r::PITCH]), (4., 6., 1., 0.5, -0.1));
        assert_eq!((shown[r::POSTURE], shown[r::STATE], shown[r::DISC], shown[r::HEALTH], shown[r::FIRE_COUNTER]), (1., 0., 0., 180., 9.));
        // A world-only shot (for example an emitter) still has a counter edge.
        row[r::FIRE_COUNTER] += 1.;
        let after = Ahead::frame(Some(ahead), 1., (7, 1), 31., 25.5, None).unwrap().record(&row, None);
        assert_eq!((after[r::FIRE_COUNTER], after[r::YAW], after[r::DISC]), (10., 2., 1.));
        for death in [7., 8.] {
            row[r::STATE] = death;
            assert_eq!(ahead.record(&row, Some(&body)), row, "prediction must not replace a confirmed death");
        }
    }

    fn generated_class() -> Class {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character};
        let mesh = json::parse(r#"{"bones":[{"name":"pivot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#).unwrap();
        let bone = zero_hash::crc_hex("pivot");
        let mut samples = Vec::new();
        let mut clips = Vec::new();
        for (suffix, heights) in [
            ("stand_idle", [1., 2., 1.]),
            ("stand_shoot_full", [1., 7., 1.]),
            ("stand_shoot_secondary", [1., 4., 1.]),
            ("stand_shoot_secondary2", [1., 5., 1.]),
            ("stand_reload", [1., 3., 1.]),
            ("stand_hitfront", [2., 1., 2.]),
            ("stand_death_right", [1., -2., -3.]),
            ("die", [1., -1., -2.]),
        ] {
            clips.push(serde_json::json!({"crc":zero_hash::crc_hex(&format!("umber_test_{suffix}")),"flags":0,"offset":samples.len(),"frames":3,"tracks":[bone]}));
            for y in heights {
                samples.extend([0f32, 0., 0., 1., 0., y, 0.]);
            }
        }
        let meta = json::parse(
            &serde_json::json!({"fps":2,"banks":{"umber":{"clips":clips}}}).to_string(),
        )
        .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"weapons":[
            {"AnimationBank":"test"},
            {"AnimationBank":"test","OffhandWeapon":1,"FireAnim":1,"InstantPlayFireAnim":1},
            {"OffhandWeapon":1},
            {"AnimationBank":"test"}
        ]}"#).unwrap();
        let animation = Character::bind(
            "figure",
            &def,
            &["umber".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(
            &animation,
            &def,
            &bfe_content::Value::Null,
            &bfe_content::Value::Null,
        )
        .unwrap();
        Class {
            name: String::new(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        }
    }
    #[test]
    fn hero_defeat_tracks_the_unit_life_and_ignores_other_summary_fields() {
        let mut field = Field::default();
        field.row[r::KIND] = f64::from(k::SUMMARY);
        field.row[r::SCHEMA] = 6.;
        field.row[r::ID] = 100_004.;
        field.row[r::GENERATION] = 3.;
        field.bytes[..4].copy_from_slice(&4u32.to_le_bytes());
        field.length = 21;
        field.bytes[4] = 6;
        assert_eq!(field.awarded_hero(), Some(((4, 3), false)));
        field.bytes[4] |= 1;
        assert_eq!(field.awarded_hero(), Some(((4, 3), true)));
        let mut clocks = Clocks {
            awarded_hero: field.awarded_hero().unwrap().1,
            ..Default::default()
        };
        assert!(clocks.state(&[0.; r::STRIDE], 1, 0, &generated_class()).awarded_hero);
        field.row[r::ID] += 1.;
        assert_eq!(field.awarded_hero(), None);
        field.row[r::ID] -= 1.;
        field.length = 4;
        assert_eq!(field.awarded_hero(), None);
    }

    #[test]
    fn a_published_melee_pose_drives_a_bot_through_the_players_combo_fields() {
        use bfe_sim::combat::combo::LoopMode;
        let swing = MeleePose { state: 5, origin: 82., loop_mode: LoopMode::None, clip_len: 0.75, blades_off: 0b100, reaction: None, swing_turn: -0.5 };
        let cast = CastPose { weapon: 0x0c0f_fee0, fire_anim: 1, origin: 70., holding: true };
        let display = Display { melee: Some(swing), cast: Some(cast), choked: None, tumble: None };
        let mut bytes = Vec::new();
        display.encode_into(&mut bytes);
        let mut clocks = Clocks::default();
        clocks.sync_combat(Display::decode(&bytes));
        assert_eq!((clocks.melee, clocks.cast), (Some(swing), Some(cast)));
        assert_eq!(cast_action(&cast), Action::FireSecondary2);
        assert!((cast.elapsed(100.) - 0.5).abs() < 1e-12);
        clocks.sync_combat(None);
        assert_eq!((clocks.melee, clocks.cast), (None, None));
        // Eighteen ticks into the state: 0.3 s of its clip.
        let mut s = State { tick: 100, action: Action::Fire, elapsed: 2., ..Default::default() };
        published_combo(&mut s, &swing);
        assert_eq!((s.combo, s.elapsed, s.blades_off, s.contact_clip, s.swing_turn), (Some(5), 2., 0b100, None, -0.5));
        assert!((s.anim_time - 0.3).abs() < 1e-12);
        let guard = MeleePose { reaction: Some((11, 97.5, 0.5)), ..swing };
        published_combo(&mut s, &guard);
        assert_eq!((s.combo, s.contact_clip), (Some(5), Some(11)));
        assert!((s.anim_time - 2.5 / 60.).abs() < 1e-12);
    }

    #[test]
    fn a_swing_first_seen_part_way_in_starts_at_its_first_frame_and_catches_up() {
        use bfe_sim::combat::combo::LoopMode;
        // An invented swing of 0.9 s that began at tick 40, first seen at tick 52 (0.2 s in).
        let pose = MeleePose { state: 3, origin: 40., loop_mode: LoopMode::None, clip_len: 0.9, blades_off: 0, reaction: None, swing_turn: 0. };
        let mut swing = Swing::default();
        let mut last = -1.;
        for tick in 52..80u32 {
            let battle = pose.anim_time(f64::from(tick));
            let drawn = swing.time(&pose, tick, battle);
            if tick == 52 { assert_eq!(drawn, 0., "drawn from its first frame"); }
            assert!(drawn <= battle + 1e-12 && drawn >= last, "never ahead of the battle, never backwards: {tick} {drawn} {battle}");
            // Twice as fast until caught up, 0.2 s after it was first seen (tick 64), then on the battle's clock.
            if tick <= 64 { assert!((drawn - 2. * f64::from(tick - 52) / 60.).abs() < 1e-9, "{tick} {drawn}"); }
            if tick >= 64 { assert!((drawn - battle).abs() < 1e-9, "{tick} {drawn} {battle}"); }
            last = drawn;
        }
        // The next state starts its own catch-up; a looping idle, or a state seen long after it began, is left as it is.
        let next = MeleePose { state: 4, origin: 78., ..pose };
        assert_eq!(swing.time(&next, 81, next.anim_time(81.)), 0.);
        let idle = MeleePose { state: 0, origin: 10., loop_mode: LoopMode::Wrap, clip_len: 2., ..pose };
        assert_eq!(swing.time(&idle, 82, idle.anim_time(82.)), idle.anim_time(82.));
        let held = MeleePose { state: 6, origin: 0., ..pose };
        assert_eq!(swing.time(&held, 90, 0.85), 0.85);
        // A swing seen at its first tick is drawn exactly as published.
        let fresh = MeleePose { state: 7, origin: 100., ..pose };
        for tick in 100..110u32 { assert_eq!(swing.time(&fresh, tick, fresh.anim_time(f64::from(tick))), fresh.anim_time(f64::from(tick))); }
    }

    #[test]
    fn a_combo_state_leaves_the_hit_flinch_on_its_own_clock() {
        use bfe_sim::combat::combo::LoopMode;
        // A bot idles in its combo machine for ten seconds, then a shot lands.
        let mut s = State { tick: 1000, hit_elapsed: Some(1. / 60.), ..Default::default() };
        let idle = MeleePose { state: 1, origin: 400., loop_mode: LoopMode::Wrap, clip_len: 2., blades_off: 0, reaction: None, swing_turn: 0. };
        published_combo(&mut s, &idle);
        assert_eq!(s.hit_elapsed, Some(1. / 60.));
    }

    #[test]
    fn a_dying_saber_soldier_plays_its_death_clip_from_the_start() {
        use bfe_sim::combat::combo::LoopMode;
        // Idle in its combo machine for ten seconds, dead for a tenth of a second.
        let idle = MeleePose { state: 1, origin: 400., loop_mode: LoopMode::Wrap, clip_len: 2., blades_off: 0, reaction: None, swing_turn: 0. };
        let mut s = State { tick: 1000, action: Action::Death, elapsed: 0.1, ..Default::default() };
        published_combo(&mut s, &idle);
        assert_eq!(s.elapsed, 0.1, "the death clip's clock is the time since death, never the combo state's age");
    }

    #[test]
    fn unchanged_soldier_advances_on_empty_snapshots() {
        use bfe_content_native::animation2::player::{Arena, Player};
        let class = generated_class();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        let mut clocks = Clocks::default();
        let mut arena = Arena::new(1, 1).unwrap();
        let mut pose = arena.slot(0, 1);
        let mut player = Player::default();
        let mut clock = crate::online::clock::Clock::online();
        let mut previous = None;
        let (mut moving, mut resting) = (0, 0);
        for frame in 1..=144 * 13 {
            let now = f64::from(frame) / 144.;
            let tick = (frame * 60 / 144) as u32;
            if tick.is_multiple_of(3) {
                if tick == 600 && row[r::HEALTH] > 0. {
                    row[r::HEALTH] = 0.;
                    row[r::STATE] = 7.;
                    row[r::TICK] = 600.;
                }
                if let Some(t) = clocks.sample_tick(&row, row[r::TICK] as u32, tick) {
                    let s = clocks.state(&row, t, 0, &class);
                    player.publish(&class, s, &mut pose);
                    clock.arrive(t.into(), now, 3.).unwrap();
                }
            }
            let shown = clock.advance(1. / 144.).unwrap();
            player.place_at(&class, shown, false, &mut pose);
            let y = pose.world[0].elements[13];
            if shown > 10. && shown < 590. {
                assert!(previous.is_none_or(|p: f64| (p - y).abs() > 1e-10));
                moving += 1;
            }
            if shown > 665. {
                assert!((y + 2.).abs() < 1e-10);
                resting += 1;
            }
            previous = Some(y);
        }
        assert!(moving > 1300 && resting > 200);
        println!(
            "{moving} moving idle frames, death completed, {resting} frames at the final pose"
        );
    }

    #[test]
    fn same_tick_seat_life_and_discontinuity_publications_are_applied_once() {
        let mut clocks = Clocks {
            last: Some(36),
            position: Some([0.; 3]),
            ..Clocks::default()
        };
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        row[r::TICK] = 36.;
        assert_eq!(clocks.sample_tick(&row, 36, 33), None);
        row[r::POSITION] = 2.;
        row[r::DISC] = 1.;
        assert_eq!(clocks.sample_tick(&row, 36, 33), Some(36));
        clocks.position = Some([2., 0., 0.]);
        assert_eq!(clocks.sample_tick(&row, 36, 33), None);
        row[r::SEAT_PRESENT] = 1.;
        row[r::SEAT_VEHICLE_ID] = 8.;
        assert_eq!(clocks.sample_tick(&row, 36, 36), Some(36));
        clocks.seat = seat_lease(&row);
        assert_eq!(clocks.sample_tick(&row, 36, 36), None);
        clocks.death = Some(33);
        assert_eq!(clocks.sample_tick(&row, 36, 36), Some(36));
    }

    #[test]
    fn a_retained_position_mark_cuts_once_after_a_teleport_or_a_seat_exit() {
        use bfe_content_native::animation2::player::{Arena, Player};
        use bfe_presentation::network_layout::net_header as h;
        use bfe_sim::{
            gen::{WireOwn, WireRecord, WireRecordKind, WireRecordState},
            wire::{codec, records},
        };
        let class = generated_class();
        for mounted in [false, true] {
            let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
            receiver.welcomed = true;
            receiver.registry = true;
            let mut slots = records::SnapshotSlotTable::default();
            let mut previous: Option<bfe_sim::gen::WireSnapshot> = None;
            let mut clocks = Clocks::default();
            let mut player = Player::default();
            let mut arena = Arena::new(1, 1).unwrap();
            let mut pose = arena.slot(0, 1);
            let mut cuts = Vec::new();
            let mut retained = 0;
            for tick in 1..=120u32 {
                let position = [
                    if tick < 30 {
                        0.
                    } else if mounted {
                        1.
                    } else {
                        40.
                    },
                    0.,
                    0.,
                ];
                let mut rows = vec![WireRecord {
                    id: 7.,
                    generation: 2.,
                    kind: WireRecordKind::Soldier,
                    position: Some(position),
                    health: Some(1.),
                    yaw: Some(f64::from(tick) / 60.),
                    pitch: Some(0.),
                    state: WireRecordState::F64(0.),
                    ..Default::default()
                }];
                if mounted {
                    rows.push(WireRecord {
                        id: 9.,
                        generation: 3.,
                        kind: WireRecordKind::Vehicle,
                        state: WireRecordState::F64(0.),
                        quaternion: Some([0., 0., 0., 1.]),
                        health: Some(1.),
                        position: Some([0.; 3]),
                        ..Default::default()
                    });
                    if tick < 30 {
                        rows.push(WireRecord {
                            id: 7.,
                            kind: WireRecordKind::Seat,
                            vehicle_id: Some(9.),
                            seat_index: Some(0.),
                            ..Default::default()
                        });
                    }
                }
                let t = f64::from(tick);
                let snapshot = records::snapshot_from_records(
                    t,
                    1.,
                    &rows,
                    vec![],
                    &mut slots,
                    &bfe_sim::wire::PositionBounds::LEGACY,
                    previous.as_ref(),
                    &bfe_sim::store::Strings::new(),
                )
                .unwrap();
                for packet in codec::encode_entities(&snapshot, previous.as_ref(), 1., bfe_sim::wire::PositionBounds::LEGACY.width()).unwrap() {
                    receiver.message(false, &packet, t * 1000. / 60.);
                }
                let own = codec::own_datagram(&WireOwn {
                    tick: t,
                    epoch: snapshot.epoch,
                    interval: 1.,
                    baseline_tick: previous.as_ref().map_or(0., |s| s.tick),
                    own_parts: 1.,
                    ..Default::default()
                })
                .unwrap();
                receiver.message(false, &own, t * 1000. / 60.);
                assert_eq!(receiver.network.borrow().header[h::ACK_TICK], t);
                let row = receiver.record(k::SOLDIER, 7., 2.).unwrap();
                assert_eq!(seat_lease(row).is_some(), mounted && tick < 30);
                retained += usize::from(tick > 30 && row[r::DISC] != 0.);
                let at = clocks.sample_tick(row, row[r::TICK] as u32, tick).unwrap();
                let state = clocks.state(row, at, 0, &class);
                assert_eq!(state.discontinuity, tick == 30);
                if player.publish(&class, state, &mut pose) {
                    cuts.push(tick);
                    assert_eq!(player.state_at(t - 0.5).position, state.position);
                }
                previous = Some(snapshot);
            }
            assert!(retained > 80);
            assert_eq!(cuts, [30]);
            println!("mounted={mounted} cuts={cuts:?}, later flagged rows={retained}");
        }
    }

    #[test]
    fn damage_uses_the_published_source_point() {
        let receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        let mut field = Field::default();
        field.row[r::KIND] = f64::from(k::COMBAT);
        field.row[r::SCHEMA] = 3.;
        field.bytes[4..8].copy_from_slice(&17u32.to_le_bytes());
        field.bytes[8..12].copy_from_slice(&2u32.to_le_bytes());
        field.bytes[52..54].copy_from_slice(&1u16.to_le_bytes());
        for (at, p) in [(20, [1f64, 2., 3.]), (54, [1., 2., -7.])] {
            for (i, v) in p.into_iter().enumerate() {
                field.bytes[at + i * 8..at + i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        field.length = 78;
        assert_eq!(
            impact(&field, &receiver),
            Some(((17, 2), Some([0., 0., -10.])))
        );
        field.bytes[52..54].fill(0);
        field.length = 54;
        assert_eq!(impact(&field, &receiver), Some(((17, 2), None)));
    }

    #[test]
    fn a_soldier_stays_alert_for_two_and_a_half_seconds_after_its_last_shot_or_weapon_change() {
        let class = generated_class();
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        // First sight of a soldier at rest: not alert.
        assert!(!clocks.state(&row, 10, 0, &class).alert);
        // A shot makes it alert for 150 ticks, counted from the shot.
        clocks.event(Action::Fire, 20);
        assert!(clocks.state(&row, 20, 0, &class).alert);
        assert!(clocks.state(&row, 169, 0, &class).alert);
        assert!(!clocks.state(&row, 170, 0, &class).alert);
        // A later shot extends it; an older event does not shorten it.
        clocks.event(Action::Fire, 200);
        clocks.event(Action::Fire, 150);
        assert!(clocks.state(&row, 349, 0, &class).alert);
        assert!(!clocks.state(&row, 350, 0, &class).alert);
        // Taking up another weapon starts it again.
        assert!(clocks.state(&row, 360, 1, &class).alert);
        assert!(!clocks.state(&row, 510, 1, &class).alert);
        // Holding a weapon charge keeps the soldier in the alert stance while alive.
        row[r::CHARGE] = 16.;
        assert!(clocks.state(&row, 520, 1, &class).alert);
        row[r::CHARGE] = 0.;
        assert!(clocks.state(&row, 669, 1, &class).alert);
        assert!(!clocks.state(&row, 670, 1, &class).alert);
    }

    #[test]
    fn a_heros_lifetime_starts_no_flinch_but_a_hit_does() {
        let class = generated_class();
        // Two seconds of the lifetime, exact (Instant Action) and rounded to whole points (the wire), every tick
        // and every third tick: never a hit.
        for (every, rounded) in [(1, false), (1, true), (3, false), (3, true)] {
            let mut clocks = Clocks::default();
            let mut row = [0.; r::STRIDE];
            for tick in (10..=130).step_by(every) {
                let health = 1200. - f64::from(tick - 10) * 10. / 60.;
                row[r::HEALTH] = if rounded { health.round() } else { health };
                clocks.state(&row, tick, 0, &class);
                assert_eq!(clocks.hit, None, "every {every} rounded {rounded} at {tick}");
            }
            // A blow on top of the lifetime is a hit.
            row[r::HEALTH] -= 30.;
            let tick = 130 + every as u32;
            clocks.state(&row, tick, 0, &class);
            assert_eq!(clocks.hit, Some(tick));
        }
    }

    #[test]
    fn takeoff_ends_a_gun_pose_but_keeps_a_throw_or_reload_and_jet_fire() {
        let class = generated_class();
        for phase in [1., 2.] {
            for action in [Action::Fire, Action::FireSecondary, Action::Reload] {
                let mut row = [0.; r::STRIDE];
                row[r::HEALTH] = 100.;
                let mut clocks = Clocks::default();
                clocks.event(action, 10);
                assert_eq!(clocks.state(&row, 10, 0, &class).action, action);
                row[r::STATE] = phase;
                let expected = if action == Action::Fire { Action::None } else { action };
                assert_eq!(clocks.state(&row, 11, 0, &class).action, expected);
                row[r::STATE] = 0.;
                assert_eq!(clocks.state(&row, 12, 0, &class).action, expected);
                row[r::STATE] = 4.;
                clocks.event(Action::Fire, 13);
                assert_eq!(clocks.state(&row, 13, 0, &class).action, Action::Fire);
            }
        }
    }

    #[test]
    fn holstered_reload_pauses_and_resumes_only_on_its_own_primary() {
        let class = generated_class();
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;
        clocks.event(Action::Reload, 10);
        assert_eq!(clocks.state(&row, 10, 0, &class).action, Action::Reload);
        // Both guns have the same reload animation. They do not share its clock.
        assert_eq!(clocks.state(&row, 16, 3, &class).action, Action::None);
        clocks.event(Action::Reload, 20);
        assert_eq!(clocks.state(&row, 20, 3, &class).action, Action::Reload);
        let a = clocks.state(&row, 32, 0, &class);
        assert_eq!((a.action, a.elapsed), (Action::Reload, 6. / 60.));
        let b = clocks.state(&row, 104, 3, &class);
        assert_eq!((b.action, b.elapsed), (Action::Reload, 12. / 60.));
        clocks.event(Action::None, 105);
        assert_eq!(clocks.state(&row, 105, 3, &class).action, Action::None);
        assert_eq!(clocks.state(&row, 106, 0, &class).action, Action::None);
        clocks.throw_pressed(Action::FireSecondary, 110);
        clocks.state(&row, 110, 0, &class);
        assert_eq!(clocks.state(&row, 111, 3, &class).action, Action::FireSecondary);
        clocks.event(Action::Fire, 112);
        assert_eq!(clocks.state(&row, 112, 0, &class).action, Action::Fire);
        clocks.event(Action::Reload, 115);
        clocks.state(&row, 115, 0, &class);
        clocks.event(Action::Fire, 119);
        assert_eq!(clocks.state(&row, 119, 3, &class).action, Action::Fire);
        let back = clocks.state(&row, 170, 0, &class);
        assert_eq!((back.action, back.elapsed), (Action::Reload, 4. / 60.));
    }

    #[test]
    fn taking_damage_keeps_the_weapon_clock_and_an_independent_hit_bearing() {
        let class = generated_class();
        for action in [Action::Fire, Action::FireSecondary, Action::Reload] {
            for interval in [1, 3] {
                let mut clocks = Clocks::default();
                let mut row = [0.; r::STRIDE];
                row[r::HEALTH] = 100.;
                clocks.event(action, 10);
                clocks.state(&row, 16, 0, &class);
                clocks.incoming(17, Some([0., 0., 1.]));
                row[r::HEALTH] -= 20.;
                let hit = 16 + interval;
                for step in 0..=9 / interval {
                    let tick = hit + step * interval;
                    let s = clocks.state(&row, tick, 0, &class);
                    assert_eq!((s.action, s.elapsed), (action, f64::from(tick - 10) / 60.));
                    let sample = class.tables.sample(&class.animation, &s, 0.);
                    if tick - hit < 8 {
                        assert_eq!(s.impact, Some(Direction::Forward));
                        assert_eq!(sample.overlay.unwrap().1, f64::from(tick - hit) / 60.);
                    } else {
                        assert!(sample.overlay.is_none());
                    }
                }
                // A new counter edge in the same update as a second hit also survives.
                row[r::FIRE_COUNTER] += 1.;
                row[r::HEALTH] -= 20.;
                let s = clocks.state(&row, 30, 0, &class);
                assert_eq!((s.action, s.elapsed, s.hit_elapsed), (Action::Fire, 0., Some(0.)));
                row[r::HEALTH] = 0.;
                row[r::STATE] = 7.;
                let dead = clocks.state(&row, 31, 0, &class);
                assert_eq!((dead.action, dead.hit_elapsed), (Action::Death, None));
                row[r::HEALTH] = 100.;
                row[r::STATE] = 0.;
                let alive = clocks.state(&row, 32, 0, &class);
                assert_eq!((alive.action, alive.hit_elapsed), (Action::None, None));
            }
        }
    }

    #[test]
    fn shot_delay_extends_alert_after_the_last_round_and_weapon_change_resets_it() {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{state::Tables, Archive, Character};
        let mesh = json::parse(
            r#"{"bones":[{"name":"pivot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
        )
        .unwrap();
        let bone = zero_hash::crc_hex("pivot");
        let clip = serde_json::json!({
            "crc": zero_hash::crc_hex("umber_rifle_stand_idle"),
            "flags": 0,
            "offset": 0,
            "frames": 2,
            "tracks": [bone]
        });
        let samples: Vec<f32> = vec![0., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 0., 1., 0.];
        let meta =
            json::parse(&serde_json::json!({"fps": 10, "banks": {"umber": {"clips": [clip]}}}).to_string())
                .unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            r#"{"weapons":[{"AnimationBank":"pistol","ShotDelay":0.5},{"AnimationBank":"rifle","ShotDelay":0.2}]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "figure",
            &def,
            &["umber".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(
            &animation,
            &def,
            &bfe_content::Value::Null,
            &bfe_content::Value::Null,
        )
        .unwrap();
        let class = Class {
            name: String::new(),
            side: String::new(),
            model: String::new(),
            animation,
            tables,
        };
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        assert!(!clocks.state(&row, 10, 0, &class).alert);
        // Pistol (ShotDelay 0.5 s = 30 ticks): two-round burst at ticks 20 and 26 stays alert
        // through 26 + 150 + 30 - 1 = 205, then relaxes at 206.
        clocks.event(Action::Fire, 20);
        assert!(clocks.state(&row, 20, 0, &class).alert);
        clocks.event(Action::Fire, 26);
        assert!(clocks.state(&row, 205, 0, &class).alert);
        assert!(!clocks.state(&row, 206, 0, &class).alert);
        // Switching to rifle clears the pistol's shot delay and gives 150 ticks from the switch.
        clocks.event(Action::Fire, 250);
        assert!(clocks.state(&row, 260, 1, &class).alert);
        assert!(clocks.state(&row, 409, 1, &class).alert);
        assert!(!clocks.state(&row, 410, 1, &class).alert);
        // Rifle (ShotDelay 0.2 s = 12 ticks): shot at 500 stays alert through 661, relaxes at 662.
        clocks.event(Action::Fire, 500);
        assert!(clocks.state(&row, 661, 1, &class).alert);
        assert!(!clocks.state(&row, 662, 1, &class).alert);
    }

    fn primary_shot() -> (Class, [f64; r::STRIDE], crate::online::replay::Shot) {
        use crate::online::replay::Shot;
        let class = generated_class();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;
        row[r::WEAPON] = 2.;
        let shot = Shot {
            suppressed: Default::default(),
            weapon: 0, button: 0, tick: 14., level: 0, spread: [0.; 2], position: [0.; 3],
            origin: Default::default(), direction: Default::default(),
            aim: [0.; 2], fire: [0.; 2], posture: 0, air: false, walker: false, gun: 0., vehicle: None, recon: None,
        };
        (class, row, shot)
    }

    #[test]
    fn launchers_play_one_primary_action_on_predicted_or_authoritative_release() {
        use crate::online::lightning::{predicts_ahead, thrown_weapon_kind};
        let (class, initial, mut shot) = primary_shot();
        shot.tick = 30.;
        // The mortar's sticky round is predicted. The guided rocket's flyer
        // is admitted as a droid, so the world supplies its shot at release.
        for (base, ordnance, start, notice) in [("grenade", Some("sticky"), 30, 33), ("remote", None, 12, 30)] {
            let mut clocks = Clocks::default();
            let mut row = initial;
            let ahead = [false, false, predicts_ahead(ordnance)];
            let kind = thrown_weapon_kind(Some(base), Some(0.));
            for tick in start..=36 {
                let rounds = if tick == 30 { std::slice::from_ref(&shot) } else { &[] };
                let replay = ShotReplay { ids: &[2], ahead: &ahead, rounds };
                if tick == notice {
                    let event = Event { owner: (4, 1), tick, action: Action::Fire, weapon_id: 2, channel: 0, shot: true, prepare: false };
                    clocks.published(event, &class, Some(0), replay.predicts(2));
                    row[r::FIRE_COUNTER] += 1.;
                }
                let time = f64::from(tick - start) / 60.;
                clocks.predict_throw(kind.map(|grenade| (0, time, grenade, 1., Some(0))), &class, tick);
                replay.apply(&mut clocks, &class, |_| Some(0), &row, tick, true);
                let state = clocks.state(&row, tick, 0, &class);
                assert!(!clocks.throwing(tick));
                if tick < 30 {
                    assert_eq!(state.action, Action::None);
                } else {
                    assert_eq!(state.action, Action::Fire);
                    assert_eq!(state.elapsed, f64::from(tick - 30) / 60.);
                }
            }
        }
    }

    #[test]
    fn local_and_online_rounds_survive_duplicate_body_ticks_and_do_not_replay_the_echo() {
        use bfe_content_native::animation2::player::{Arena, Player};
        let (class, mut row, mut shot) = primary_shot();
        let index = |id| [2, 1].iter().position(|&weapon| weapon == id);
        let policy = ShotReplay { ids: &[2, 1, 3], ahead: &[false, true, true, false], rounds: &[] };
        for online in [false, true] {
            let mut clocks = Clocks::default();
            let mut arena = Arena::new(1, 1).unwrap();
            let mut pose = arena.slot(0, 1);
            let mut player = Player::default();
            player.publish(&class, clocks.state(&row, 10, 0, &class), &mut pose);
            for at in [10, 16, 22, 28] {
                shot.weapon = 0;
                shot.button = 0;
                shot.tick = f64::from(if online { at } else { at + 4 });
                let replay = ShotReplay { rounds: std::slice::from_ref(&shot), ..policy };
                replay.apply(&mut clocks, &class, index, &row, at, online);
                assert_eq!(clocks.sample_tick(&row, at, at), None);
                for tick in at + 1..=at + 6 {
                    if tick == at + 3 {
                        row[r::FIRE_COUNTER] += 1.;
                        let echo = Event { owner: (4, 1), tick, action: Action::Fire, weapon_id: 2, channel: 0, shot: true, prepare: false };
                        clocks.published(echo, &class, Some(0), policy.predicts(2));
                    }
                    policy.apply(&mut clocks, &class, index, &row, tick, online);
                    let state = clocks.state(&row, tick, 0, &class);
                    assert_eq!(state.action, Action::Fire);
                    assert_eq!(state.elapsed, f64::from(tick - at) / 60.);
                    player.publish(&class, state, &mut pose);
                    player.place_at(&class, f64::from(tick), false, &mut pose);
                }
                assert_eq!(player.clip_at(&class, f64::from(at + 6)).unwrap().name, "stand_shoot");
                assert!(pose.world[0].elements[13] > 2., "the shot moves the joint beyond idle");
            }
            // A second trigger on the held gun still uses its primary clip.
            // Switching to an offhand gun on that trigger uses its FireAnim.
            shot.button = 1;
            for (weapon, tick, action) in [(0, 40, Action::Fire), (1, 55, Action::FireSecondary2)] {
                shot.weapon = weapon;
                shot.tick = f64::from(tick);
                let replay = ShotReplay { rounds: std::slice::from_ref(&shot), ..policy };
                replay.apply(&mut clocks, &class, index, &row, tick, online);
                assert_eq!(clocks.state(&row, tick, 0, &class).action, action);
            }
            clocks.cast = Some(CastPose { weapon: 0x1234, fire_anim: 1, origin: 55., holding: false });
            shot.tick = 61.;
            let replay = ShotReplay { rounds: std::slice::from_ref(&shot), ..policy };
            replay.apply(&mut clocks, &class, index, &row, 61, online);
            assert_eq!(clocks.state(&row, 61, 0, &class).elapsed, 6. / 60., "a salvo continues its windup");
        }
    }

    #[test]
    fn world_only_release_and_offhand_events_keep_their_clip_and_clock_over_a_counter_edge() {
        let class = generated_class();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;
        row[r::WEAPON] = 3.;
        let mut clocks = Clocks::default();
        clocks.state(&row, 10, 0, &class);
        let policy = ShotReplay { rounds: &[], ids: &[3], ahead: &[false, true, true, false] };
        let mut fire = |tick: u32, id, channel, weapon, predicted, flags: &str| {
            let mut field = Field::default();
            field.row[r::KIND] = f64::from(k::COMBAT);
            field.row[r::SCHEMA] = 8.;
            field.row[r::TICK] = f64::from(tick);
            let msg = format!(r#"{{"kind":"shot","ownerId":4,"weaponId":{id},"channel":{channel}{flags}}}"#);
            field.bytes[..msg.len()].copy_from_slice(msg.as_bytes());
            field.length = msg.len();
            clocks.published(action_event(&field).unwrap(), &class, weapon, predicted);
            row[r::FIRE_COUNTER] += 1.;
            policy.apply(&mut clocks, &class, |_| None, &row, tick + 1, false);
            clocks.state(&row, tick + 1, 0, &class)
        };
        let emitter = fire(30, 3, 0, Some(0), policy.predicts(3), "");
        assert_eq!((emitter.action, emitter.elapsed), (Action::Fire, 1. / 60.));
        let wrist = fire(100, 1, 1, Some(1), false, "");
        assert_eq!((wrist.action, wrist.elapsed), (Action::FireSecondary2, 1. / 60.));
        let throw = fire(170, 5, 1, Some(2), false, "");
        assert_eq!((throw.action, throw.elapsed), (Action::FireSecondary, 1. / 60.));
        let tool = fire(250, 3, 0, Some(0), false, r#","repair":true"#);
        assert_eq!((tool.action, tool.elapsed), (Action::Fire, 1. / 60.));
        let melee = fire(330, 3, 0, Some(0), false, r#","melee":true"#);
        assert_eq!(melee.action, Action::None);
        assert!(melee.alert);
    }

    #[test]
    fn offhand_action_and_shot_events_preserve_weapon_and_channel() {
        let make = |body: &str, tick: f64| {
            let mut field = Field::default();
            field.row[r::KIND] = f64::from(k::COMBAT);
            field.row[r::SCHEMA] = 8.;
            field.row[r::TICK] = tick;
            let bytes = body.as_bytes();
            field.bytes[..bytes.len()].copy_from_slice(bytes);
            field.length = bytes.len();
            field
        };
        let offhand = action_event(&make(
            r#"{"kind":"weaponAction","ownerId":4,"ownerGeneration":1,"action":"shoot","bank":"","channel":1,"weaponId":2}"#,
            12.,
        ))
        .unwrap();
        assert_eq!(offhand.owner, (4, 1));
        assert_eq!(offhand.tick, 12);
        assert_eq!(offhand.action, Action::FireSecondary);
        assert_eq!(offhand.channel, 1);
        assert_eq!(offhand.weapon_id, 2);

        let primary = action_event(&make(
            r#"{"kind":"weaponAction","ownerId":4,"ownerGeneration":1,"action":"shoot","bank":"rifle"}"#,
            13.,
        ))
        .unwrap();
        assert_eq!(primary.action, Action::Fire);

        let shot = action_event(&make(
            r#"{"kind":"shot","ownerId":5,"ownerGeneration":2,"weaponId":3,"channel":1,"mountId":0}"#,
            14.,
        ))
        .unwrap();
        assert_eq!(shot.owner, (5, 2));
        assert_eq!(shot.action, Action::Fire);
        assert_eq!(shot.weapon_id, 3);
        assert_eq!(shot.channel, 1);
    }

    #[test]
    fn a_thrown_weapon_plays_its_throw_from_the_press_through_the_round_it_lets_go() {
        let make = |body: &str, tick: f64| {
            let mut field = Field::default();
            field.row[r::KIND] = f64::from(k::COMBAT);
            field.row[r::SCHEMA] = 8.;
            field.row[r::TICK] = tick;
            let bytes = body.as_bytes();
            field.bytes[..bytes.len()].copy_from_slice(bytes);
            field.length = bytes.len();
            field
        };
        // A 2005 detpack, mine or supply drop ("shoot") selects the lower underhand
        // slot (FireSecondary), while a standard grenade ("shoot3" / "shoot2")
        // selects the high overhand slot (FireSecondary2), whatever bank it names.
        for (action_name, expected) in [
            ("shoot", Action::FireSecondary),
            ("shoot2", Action::FireSecondary2),
            ("shoot3", Action::FireSecondary2),
        ] {
            let press = action_event(&make(
                &format!(r#"{{"kind":"weaponAction","ownerId":4,"ownerGeneration":1,"action":"{action_name}","bank":"rifle","posture":"stand","prepare":true}}"#),
                30.,
            ))
            .unwrap();
            assert_eq!((press.action, press.prepare), (expected, true), "{action_name}");

            let class = generated_class();
            let mut clocks = Clocks::default();
            let mut row = [0.; r::STRIDE];
            row[r::HEALTH] = 1.;
            let _ = clocks.state(&row, 29, 0, &class);
            clocks.published(press, &class, None, false);
            // The round leaves the hand 31 ticks later as both a "shot" notice and
            // a counter edge: the throw goes on from its press without switching slots.
            let release = action_event(&make(
                r#"{"kind":"shot","ownerId":4,"ownerGeneration":1,"weaponId":2,"channel":1}"#,
                61.,
            ))
            .unwrap();
            clocks.published(release, &class, Some(2), false);
            row[r::FIRE_COUNTER] = 1.;
            let state = clocks.state(&row, 61, 0, &class);
            assert!(clocks.throwing(61));
            assert_eq!(clocks.action, Some((expected, 30)));
            assert_eq!(state.action, expected);
            // A round of the gun in hand well after the throw is a shot again.
            row[r::FIRE_COUNTER] = 2.;
            let _ = clocks.state(&row, 120, 0, &class);
            assert!(!clocks.throwing(120));
            assert_eq!(clocks.action, Some((Action::Fire, 120)));
        }
        let gun = action_event(&make(
            r#"{"kind":"weaponAction","ownerId":4,"ownerGeneration":1,"action":"shoot","bank":"rifle","posture":"stand","prepare":false}"#,
            31.,
        ))
        .unwrap();
        assert_eq!((gun.action, gun.prepare), (Action::Fire, false));
    }

    #[test]
    fn predicted_own_throw_starts_on_press_and_ignores_delayed_server_prepare() {
        let make = |json: &str, tick: f64| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::COMBAT as f64;
            row[r::SCHEMA] = 8.;
            row[r::TICK] = tick;
            let mut bytes = [0; bfe_presentation::network_layout::net_limits::FIELD_PAYLOAD];
            bytes[..json.len()].copy_from_slice(json.as_bytes());
            Field { row, bytes, length: json.len() }
        };
        let class = generated_class();
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        let _ = clocks.state(&row, 29, 0, &class);
        // Predicted throw starts immediately at tick 30 (high overhand grenade).
        clocks.predict_throw(Some((4, 0.0, true, 1.0, Some(2))), &class, 30);
        assert_eq!(clocks.action, Some((Action::FireSecondary2, 30)));
        assert!(clocks.throwing(30));
        // Subsequent frames of the same throw do not restart the clip.
        clocks.predict_throw(Some((4, 0.05, true, 1.0, Some(2))), &class, 33);
        assert_eq!(clocks.action, Some((Action::FireSecondary2, 30)));
        // Delayed server prepare arrives 8 ticks later: suppressed because predicted=true.
        let delayed_prepare = action_event(&make(
            r#"{"kind":"weaponAction","ownerId":4,"ownerGeneration":1,"action":"shoot3","bank":"rifle","posture":"stand","prepare":true}"#,
            38.,
        ))
        .unwrap();
        clocks.published(delayed_prepare, &class, None, true);
        assert_eq!(clocks.action, Some((Action::FireSecondary2, 30)));
        // Finishing the throw re-arms for the next throw.
        clocks.predict_throw(None, &class, 95);
        clocks.predict_throw(Some((4, 0.0, true, 0.2, Some(2))), &class, 100);
        assert_eq!(clocks.action, Some((Action::FireSecondary, 100)));
    }

    #[test]
    fn landing_uses_airtime_threshold_and_cancels_on_movement() {
        let class = generated_class();
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        // Short 1.2s jump landing fast (-12 m/s): must stay soft and cancel once moving.
        row[r::STATE] = 1.;
        row[r::VELOCITY + 1] = 11.;
        let _ = clocks.state(&row, 10, 0, &class);
        row[r::VELOCITY + 1] = -12.;
        let _ = clocks.state(&row, 82, 0, &class);
        row[r::STATE] = 0.;
        row[r::VELOCITY] = 4.;
        row[r::VELOCITY + 1] = 0.;
        let land0 = clocks.state(&row, 83, 0, &class);
        assert_eq!(land0.air, Air::Land);
        assert!(!land0.hard_landing);
        let land1 = clocks.state(&row, 84, 0, &class);
        assert_eq!(land1.air, Air::Ground);

        // Long 1.7s fall triggers hard landing, holds through 0.5s even while moving, then cancels.
        row[r::STATE] = 2.;
        row[r::VELOCITY] = 0.;
        let _ = clocks.state(&row, 100, 0, &class);
        row[r::STATE] = 0.;
        row[r::VELOCITY] = 4.;
        let hard0 = clocks.state(&row, 202, 0, &class);
        assert_eq!(hard0.air, Air::Land);
        assert!(hard0.hard_landing);
        let hard_mid = clocks.state(&row, 220, 0, &class);
        assert_eq!(hard_mid.air, Air::Land);
        let hard_end = clocks.state(&row, 233, 0, &class);
        assert_eq!(hard_end.air, Air::Ground);

        // Long 2.5s jet flight selects Air::Jet and never hard-lands on touchdown.
        row[r::STATE] = 4.;
        let jet = clocks.state(&row, 300, 0, &class);
        assert_eq!(jet.air, Air::Jet);
        row[r::STATE] = 0.;
        row[r::VELOCITY] = 0.;
        let jet_land = clocks.state(&row, 450, 0, &class);
        assert_eq!(jet_land.air, Air::Land);
        assert!(!jet_land.hard_landing);
    }

    #[test]
    fn wire_phase_three_maps_to_air_thrown() {
        let class = generated_class();
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 1.;
        row[r::STATE] = 3.;
        row[r::VELOCITY + 2] = -8.;
        let s = clocks.state(&row, 10, 0, &class);
        assert_eq!(s.air, Air::Thrown);
    }

    #[test]
    fn rounded_zero_health_cannot_start_a_remote_soldiers_death_clip() {
        let class = generated_class();
        for death in [7., 8.] {
            let mut clocks = Clocks::default();
            let mut row = [0.; r::STRIDE];
            row[r::HEALTH] = 100.;
            clocks.state(&row, 1, 0, &class);
            row[r::HEALTH] = 0.;
            for tick in [2, 3, 12, 300, 660] {
                row[r::YAW] += 0.25;
                assert_ne!(clocks.state(&row, tick, 0, &class).action, Action::Death);
            }
            row[r::STATE] = death;
            let killed = clocks.state(&row, 661, 0, &class);
            assert_eq!((killed.action, killed.elapsed), (Action::Death, 0.));
            let later = clocks.state(&row, 721, 0, &class);
            assert_eq!((later.action, later.elapsed), (Action::Death, 1.));
        }
    }

    #[test]
    fn a_living_soldier_loses_his_landed_pose_when_the_battle_withdraws_it() {
        use bfe_sim::{
            gen::{WireField, WireOwn, WireSnapshot},
            wire::{buffered::Encoder, codec::own_datagram, melee, PositionBounds},
        };
        let mut receiver = crate::online::receiver::Receiver::new(serde_json::Value::Null);
        receiver.welcomed = true;
        receiver.registry = true;
        receiver.control_family = bfe_family::GameFamily::Swbf2;
        let mut payload = Vec::new();
        let landed = TumblePose {
            phase: 3, flags: 0, origin: 1., angle_origin: 0., spin_rate: 0., heading: 0.,
        };
        Display { tumble: Some(landed), ..Default::default() }.encode_into(&mut payload);
        let field = WireField { id: melee::ID_BASE + 7., schema: melee::SCHEMA, generation: 3., payload };
        let mut encoder = Encoder::new(8);
        let mut baseline = None;
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 37.;
        let class = generated_class();
        for tick in [3u32, 6, 9, 12] {
            let world = if tick < 9 { vec![field.clone()] } else { vec![] };
            let snapshot = WireSnapshot { tick: f64::from(tick), epoch: 1., slots: vec![], world };
            for packet in encoder.encode(&snapshot, baseline.as_ref(), 3., PositionBounds::LEGACY.width()).unwrap() {
                receiver.message(false, packet, f64::from(tick) * 1000. / 60.);
            }
            let own = own_datagram(&WireOwn {
                tick: snapshot.tick, epoch: 1., interval: 3., own_parts: 1.,
                baseline_tick: baseline.as_ref().map_or(0., |b| b.tick),
                ..Default::default()
            }).unwrap();
            receiver.message(false, &own, f64::from(tick) * 1000. / 60.);
            assert_eq!(receiver.fault, None);
            assert!(receiver.swbf2_combat_display(7, 4).is_none());
            clocks.sync_combat(receiver.swbf2_combat_display(7, 3));
            assert_eq!(clocks.tumble, (tick < 9).then_some(landed), "tick {tick}");
            if tick == 12 {
                row[r::HEALTH] = 0.;
                row[r::STATE] = 7.;
            }
            assert_eq!(clocks.state(&row, tick, 0, &class).action == Action::Death, tick == 12);
            baseline = Some(snapshot);
        }
    }

    #[test]
    fn online_tumble_phases_and_contact_impacts_work_without_local_side_channels() {
        let mut bytes = Vec::new();
        for (phase, flags, spin, heading, sample_tick) in [
            (1u8, 0b0101u8, 6.0f32, 0.0f32, 130.0f64),
            (2, 0b0001, 0.0, 0.5, 160.0),
            (3, 0b0010, 0.0, -0.4, 190.0),
            (4, 0b0001, 0.0, 0.2, 220.0),
            (5, 0b1001, 0.0, 0.0, 250.0),
            (6, 0b0000, 0.0, 1.1, 280.0),
        ] {
            let display = Display {
                tumble: Some(TumblePose {
                    phase,
                    flags,
                    origin: 100.0,
                    angle_origin: 0.0,
                    spin_rate: spin,
                    heading,
                }),
                ..Display::default()
            };
            display.encode_into(&mut bytes);
            let mut clocks = Clocks::default();
            clocks.sync_combat(Display::decode(&bytes));
            let pose = clocks.tumble.expect("tumble part preserved");
            assert_eq!(pose.phase, phase);
            let (elapsed, angle, h) = pose.at(sample_tick);
            assert!((elapsed - (sample_tick - 100.0) / 60.0).abs() < 1e-12);
            assert!((h - f64::from(heading)).abs() < 1e-6);
            if phase == 1 {
                assert!((angle - 3.0).abs() < 1e-5, "airborne spin angle");
            } else {
                assert_eq!(angle, 0.0, "non-thrown phases keep zero spin angle");
            }
        }

        let make_contact = |body: &str, tick: f64| {
            let mut field = Field::default();
            field.row[r::KIND] = f64::from(k::COMBAT);
            field.row[r::SCHEMA] = 8.;
            field.row[r::TICK] = tick;
            let raw = body.as_bytes();
            field.bytes[..raw.len()].copy_from_slice(raw);
            field.length = raw.len();
            field
        };
        assert_eq!(
            contact_impact(&make_contact(
                r#"{"kind":"contact","action":"hit","weaponId":11,"ownerId":4,"ownerGeneration":1,"targetId":7,"targetGeneration":3,"position":[1,2,3],"name":"left"}"#,
                50.,
            )),
            Some(((7, 3), 50, Direction::Left))
        );
        assert_eq!(
            contact_impact(&make_contact(
                r#"{"kind":"contact","action":"throwHit","weaponId":11,"ownerId":4,"ownerGeneration":1,"targetId":7,"targetGeneration":3,"position":[1,2,3],"name":"back"}"#,
                52.,
            )),
            Some(((7, 3), 52, Direction::Backward))
        );
        // Deflections and blocks do not set a hit-flinch bearing.
        assert_eq!(
            contact_impact(&make_contact(
                r#"{"kind":"contact","action":"deflected","weaponId":11,"targetId":7,"targetGeneration":3,"position":[1,2,3]}"#,
                53.,
            )),
            None
        );

        let class = generated_class();
        let mut clocks = Clocks::default();
        clocks.contact_impact(51, Direction::Right);
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;
        clocks.state(&row, 49, 0, &class);
        row[r::HEALTH] = 70.;
        assert_eq!(clocks.state(&row, 51, 0, &class).impact, Some(Direction::Right));
        // A later death must not borrow the old flinch, even within 12 ticks.
        row[r::HEALTH] = 0.;
        row[r::STATE] = 7.;
        assert_eq!(clocks.state(&row, 52, 0, &class).impact, None);
    }

    #[test]
    fn lethal_melee_direction_survives_a_missed_snapshot_and_the_whole_death_clip() {
        use bfe_content_native::animation2::player::{Arena, Player};
        let class = generated_class();
        for feedback in [false, true] {
            let mut arena = Arena::new(1, 1).unwrap();
            let mut pose = arena.slot(0, 1);
            let mut player = Player::default();
            let mut clocks = Clocks::default();
            let mut row = [0.; r::STRIDE];
            row[r::HEALTH] = 100.;
            clocks.state_at(&row, 29, 19, 0, &class);
            if feedback {
                clocks.incoming(20, Some([0., 0., 1.]));
            }
            clocks.contact_impact(20, Direction::Left);
            row[r::HEALTH] = 0.;
            row[r::STATE] = 7.;
            for age in [0, 1, 12, 13, 180] {
                if age == 1 {
                    row[r::YAW] = 2.;
                    clocks.incoming(26, Some([1., 0., 0.]));
                    clocks.contact_impact(26, Direction::Right);
                }
                let s = clocks.state_at(&row, 35 + age, 25 + age, 0, &class);
                assert_eq!(s.impact, Some(Direction::Left));
                // Also exercise a direct publication that no longer repeats
                // the contact once it has left the combat journal.
                let impact = if age > 12 { None } else { s.impact };
                player.publish(&class, State { impact, ..s }, &mut pose);
                assert_eq!(player.clip_at(&class, s.tick.into()).unwrap().name, "stand_death_right");
            }
            player.place_at(&class, 215., false, &mut pose);
            assert_eq!(pose.world[0].elements[13], -3.);
            row[r::HEALTH] = 100.;
            row[r::STATE] = 0.;
            assert_eq!(clocks.state(&row, 216, 0, &class).impact, None);
            row[r::HEALTH] = 0.;
            row[r::STATE] = 7.;
            assert_eq!(clocks.state(&row, 217, 0, &class).impact, None);
        }
    }

    #[test]
    fn late_contact_only_corrects_the_same_lethal_event_for_one_interval() {
        let class = generated_class();
        for (at, arrival, expected) in [
            (20, 24, Direction::Backward),
            (19, 24, Direction::Forward),
            (22, 24, Direction::Forward),
            (20, 25, Direction::Forward),
        ] {
            let mut clocks = Clocks::default();
            clocks.incoming(20, Some([0., 0., 1.]));
            let mut row = [0.; r::STRIDE];
            row[r::STATE] = 7.;
            assert_eq!(clocks.state(&row, 21, 0, &class).impact, Some(Direction::Forward));
            clocks.contact_impact(at, Direction::Backward);
            row[r::YAW] = std::f64::consts::PI;
            assert_eq!(clocks.state(&row, arrival, 0, &class).impact, Some(expected));
            assert_eq!(clocks.state(&row, 200, 0, &class).impact, Some(expected));
        }
    }

    #[test]
    fn local_contact_requires_the_right_life_and_lethal_health_then_survives_eviction() {
        use bfe_sim::units::infantry::contact::{Cause, Contact, LifeId, Outcome};
        use bfe_sim::combat::combo::DeflectDirection;
        let class = generated_class();
        let mut row = [0.; r::STRIDE];
        row[r::ID] = 7.;
        row[r::GENERATION] = 2.;
        row[r::STATE] = 7.;
        let hit = Contact {
            sequence: 1, tick: 20, source: None, target: LifeId { slot: 7, generation: 2, slab: 1 },
            cause: Cause::Throw { weapon: 1, launched: 15, returning: false },
            outcome: Outcome::Hit, point: [0.; 3], direction: DeflectDirection::Back,
            reaction: None, before: 10., after: 0., energy_spent: 0., critical: false,
        };
        let other = Contact { target: LifeId { generation: 1, ..hit.target }, ..hit };
        let mut clocks = Clocks::default();
        clocks.local_contacts([other, Contact { after: 5., ..hit }].into_iter(), &row, 21);
        assert_eq!(clocks.state(&row, 21, 0, &class).impact, None);
        clocks.local_contacts([hit].into_iter(), &row, 22);
        assert_eq!(clocks.state(&row, 22, 0, &class).impact, Some(Direction::Backward));
        clocks.local_contacts([other; 32].into_iter(), &row, 23);
        assert_eq!(clocks.state(&row, 23, 0, &class).impact, Some(Direction::Backward));
        assert_eq!(clocks.state(&row, 201, 0, &class).impact, Some(Direction::Backward));
    }

    #[test]
    fn reload_clocks_follow_authored_reload_time_and_ahead_clock_alignment() {
        use bfe_content::{actor::build_actor, json, zero_hash};
        use bfe_content_native::animation2::{
            player::{Arena, Player},
            state::Tables,
            Archive, Character,
        };
        let id = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
        let mesh = json::parse(
            &serde_json::json!({
                "bones": [
                    {"name": "DummyRoot", "parent": -1, "local": id},
                    {"name": "bone_l_thigh", "parent": 0, "local": id},
                    {"name": "bone_r_thigh", "parent": 0, "local": id},
                    {"name": "bone_a_spine", "parent": 0, "local": id}
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let root = zero_hash::crc_hex("DummyRoot");
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let spine = zero_hash::crc_hex("bone_a_spine");
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let mut samples = Vec::<f32>::new();
        let mut clips = Vec::new();
        // 11 frames at 10 fps = 1.0 s reload clip; lateral walkleft moves +0.4 along +X.
        clips.push(serde_json::json!({"crc": zero_hash::crc_hex("umber_rifle_stand_idle"), "flags": 0, "offset": 0, "frames": 2, "tracks": [&spine]}));
        samples.extend([0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0., 0., 0.]);
        clips.push(serde_json::json!({"crc": zero_hash::crc_hex("umber_rifle_stand_reload"), "flags": 0, "offset": samples.len(), "frames": 11, "tracks": [&spine]}));
        for _ in 0..11 {
            samples.extend([0., 0., 0., 1., 0., 0., 0.]);
        }
        clips.push(serde_json::json!({"crc": zero_hash::crc_hex("umber_rifle_stand_walkleft_full"), "flags": 1, "offset": samples.len(), "frames": 2, "tracks": [&root, &thigh]}));
        samples.extend([0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0.4, 0., 0.]);
        samples.extend([0., 0., 0., 1., 0., 0., 0., q, 0., 0., q, 0., 0., 0.]);

        let meta = json::parse(&serde_json::json!({"fps": 10, "banks": {"umber": {"clips": clips}}}).to_string()).unwrap();
        let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(
            r#"{"MaxSpeed":6.5,"weapons":[{"AnimationBank":"rifle","ReloadTime":2.0},{"AnimationBank":"rifle","ReloadTime":0.5}]}"#,
        )
        .unwrap();
        let animation = Character::bind(
            "trooper",
            &def,
            &["umber".into()],
            &build_actor(&mesh, &[]).unwrap(),
            &archive,
            &archive,
        )
        .unwrap();
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null).unwrap();
        let class = Class { name: String::new(), side: String::new(), model: String::new(), animation, tables };

        // Reload stays active for full ReloadTime (2.0 s = 120 ticks > 1.0 s clip) and ends at 120 ticks.
        let mut clocks = Clocks::default();
        let mut row = [0.; r::STRIDE];
        row[r::HEALTH] = 100.;
        clocks.event(Action::Reload, 10);
        assert_eq!(clocks.state(&row, 129, 0, &class).action, Action::Reload);
        assert_eq!(clocks.state(&row, 130, 0, &class).action, Action::None);

        // Faster weapon (ReloadTime 0.5 s = 30 ticks < 1.0 s clip) ends at 30 ticks.
        let mut fast = Clocks::default();
        fast.event(Action::Reload, 10);
        assert_eq!(fast.state(&row, 39, 1, &class).action, Action::Reload);
        assert_eq!(fast.state(&row, 40, 1, &class).action, Action::None);

        // Online predicted soldier: server weaponAction reload at server tick 100 mapped through Ahead
        // (lead = 10 -> ahead tick 110) must not be dropped behind a predicted shot at tick 110.
        let ahead = Ahead::frame(
            None,
            1.,
            (4, 1),
            100.,
            95.,
            Some(Predicted { tick: 110., displayed: 109.5, root: Matrix4::default() }),
        )
        .unwrap();
        let mut own = Clocks::default();
        own.event(Action::Fire, 110);
        let mapped_tick = ahead.newest(100.);
        assert_eq!(mapped_tick, 110);
        own.event(Action::Reload, mapped_tick);
        let s = own.state(&row, 110, 0, &class);
        assert_eq!((s.action, s.elapsed), (Action::Reload, 0.));

        // Remote soldier strafing left at arbitrary yaw=1.3 selects stand_walkleft with zero pelvis turn.
        let yaw = 1.3_f64;
        let (sy, cy) = yaw.sin_cos();
        row[r::YAW] = yaw;
        row[r::VELOCITY] = 4.5 * cy;
        row[r::VELOCITY + 2] = -4.5 * sy;
        let mut remote = Clocks::default();
        let mut arena = Arena::new(1, class.animation.rig.joints.len()).unwrap();
        let mut pose = arena.slot(0, class.animation.rig.joints.len());
        let mut player = Player::default();
        for tick in 1..=20 {
            let st = remote.state(&row, tick, 0, &class);
            player.publish(&class, st, &mut pose);
        }
        player.place_at(&class, 20., false, &mut pose);
        assert_eq!(player.clip_at(&class, 20.).unwrap().name, "stand_walkleft");
        let e = &pose.world[0].elements;
        let root_err = (e[8].atan2(e[10]) - yaw).sin().atan2((e[8].atan2(e[10]) - yaw).cos());
        assert!(root_err.abs() < 1e-6, "remote lateral strafe turned root by {root_err}");
    }

    #[test]
    fn melee_contacts_trigger_full_duration_flinch_locally_and_online_even_without_health_drop() {
        use bfe_sim::combat::combo::DeflectDirection;
        use bfe_sim::units::infantry::contact::{Cause, Contact, LifeId, Outcome};
        let class = generated_class();
        let mut row = [0.; r::STRIDE];
        row[r::ID] = 7.;
        row[r::GENERATION] = 2.;
        row[r::HEALTH] = 100.;

        // 1. Local saber hit with zero health drop (shielded) still starts full-duration melee flinch
        //    and does not retrigger while the same contact stays in the ring.
        let mut local = Clocks::default();
        local.state(&row, 10, 0, &class);
        let saber_hit = Contact {
            sequence: 5,
            tick: 20,
            source: None,
            target: LifeId { slot: 7, generation: 2, slab: 1 },
            cause: Cause::Saber { weapon: 1, entered_tick: 1, state: 1, attack: 0, edge: 0 },
            outcome: Outcome::Hit,
            point: [0.; 3],
            direction: DeflectDirection::Left,
            reaction: None,
            before: 100.,
            after: 100.,
            energy_spent: 0.,
            critical: false,
        };
        local.local_contacts([saber_hit].into_iter(), &row, 20);
        let s0 = local.state(&row, 20, 0, &class);
        assert!(s0.melee_hit);
        assert_eq!(s0.impact, Some(Direction::Left));
        assert_eq!(s0.hit_elapsed, Some(0.));

        // Still active well past ranged HIT_OVERLAY_SECONDS (0.125s = 7.5 ticks); stand_hitfront is 1.0s.
        local.local_contacts([saber_hit].into_iter(), &row, 40);
        let s20 = local.state(&row, 40, 0, &class);
        assert!(s20.melee_hit);
        assert_eq!(s20.impact, Some(Direction::Left));
        assert!((s20.hit_elapsed.unwrap() - 20. / 60.).abs() < 1e-9, "must not retrigger on ring replay");

        // A stray ranged health drop during active melee flinch does not truncate it to 0.125s.
        row[r::HEALTH] = 80.;
        let s25 = local.state(&row, 45, 0, &class);
        assert!(s25.melee_hit);
        assert!((s25.hit_elapsed.unwrap() - 25. / 60.).abs() < 1e-9);

        // Once the 1.0s melee flinch expires at tick 80, subsequent ranged damage starts a ranged flinch.
        let expired = local.state(&row, 80, 0, &class);
        assert!(!expired.melee_hit && expired.hit_elapsed.is_none());
        row[r::HEALTH] = 60.;
        let ranged = local.state(&row, 81, 0, &class);
        assert!(!ranged.melee_hit && ranged.hit_elapsed == Some(0.));

        // 2. Online contact_impact triggers melee flinch with zero health drop, deduplicates same
        //    (tick, dir) redelivery, and retriggers on a later hit.
        let mut online = Clocks::default();
        row[r::HEALTH] = 100.;
        online.state(&row, 10, 0, &class);
        online.contact_impact(20, Direction::Right);
        let o0 = online.state(&row, 20, 0, &class);
        assert!(o0.melee_hit && o0.impact == Some(Direction::Right) && o0.hit_elapsed == Some(0.));
        online.contact_impact(20, Direction::Right);
        let o5 = online.state(&row, 25, 0, &class);
        assert!((o5.hit_elapsed.unwrap() - 5. / 60.).abs() < 1e-9);
        online.contact_impact(30, Direction::Backward);
        let o10 = online.state(&row, 30, 0, &class);
        assert!(o10.melee_hit && o10.impact == Some(Direction::Backward) && o10.hit_elapsed == Some(0.));

        // 3. Non-soldier body contacts (vehicle/turret/prop: LifeId::default() locally, or
        //    schema-8 contact without targetId/name online) must not trigger soldier flinch.
        let mut body_only = Clocks::default();
        let mut row0 = [0.; r::STRIDE];
        row0[r::ID] = 0.;
        row0[r::GENERATION] = 0.;
        row0[r::HEALTH] = 100.;
        body_only.state(&row0, 10, 0, &class);
        let body_hit = Contact { target: LifeId::default(), ..saber_hit };
        body_only.local_contacts([body_hit].into_iter(), &row0, 20);
        let b0 = body_only.state(&row0, 20, 0, &class);
        assert!(!b0.melee_hit && b0.hit_elapsed.is_none());

        let mut field = Field::default();
        field.row[r::KIND] = f64::from(k::COMBAT);
        field.row[r::SCHEMA] = 8.;
        field.row[r::TICK] = 20.;
        let json = br#"{"kind":"contact","action":"hit","weaponId":1,"ownerId":10,"ownerGeneration":1,"position":[2,1,0]}"#;
        field.bytes[..json.len()].copy_from_slice(json);
        field.length = json.len();
        assert_eq!(contact_impact(&field), None);
    }
}
