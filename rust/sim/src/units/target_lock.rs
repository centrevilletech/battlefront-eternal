//! Battlefront II's (2005) target lock: the one enemy a player marks with the
//! lock control, on foot (a soldier or a deployed droideka) or in the seat of a ground vehicle,
//! walker, turret or craft of a ground battle. (A space battle's seats: `space::targeting`.) A press marks the enemy best placed along the aim
//! and each further press the next one; holding the control lets go. Missile
//! launchers guide on the marked target (`f3_sensors::lock_pick_in`) and a
//! choke prefers it. A 2004 battle never reaches this module: its launchers
//! find their own targets (`combat::targeting`).
use super::{f3, f3_sensors::Sensors, registry};
use crate::combat::targeting::{Facts, Targets};
use crate::gen::{Member, Unit, UnitBody};
use crate::space::flight::SpaceFighter;
use crate::store::Ref;
use crate::world::owner::World;
use three::Vector3;

/// The furthest target a press marks, and the furthest one that stays marked,
/// for a weapon whose data has no `TargetLockMaxDistance` and
/// `TargetLockMaxDistanceLose` of its own (`WeaponService::mark`). In the
/// original's data only weapons of ships and turrets have.
pub(crate) const MARK_RANGE: [f64; 2] = [100.0, 110.0];
/// Cosines between the aim and the target: what a press can mark, what keeps
/// the mark, and what a launcher needs to work on its lock.
const TAKE_COS: f64 = 0.8;
const KEEP_COS: f64 = 0.1;
pub(super) const LAUNCHER_COS: f64 = 0.9;
/// A mark lapses after two seconds out of sight, out of range or behind.
const LOST_TICKS: u32 = 120;
/// A pilot's lapses after ten.
const PILOT_LOST_TICKS: u32 = 600;
/// Below every cosine: any direction will do.
const ANY_COS: f64 = -2.0;
/// Once a target has been marked for longer than half a second, a press
/// starts over instead of passing the targets it showed before.
const CYCLE_TICKS: u32 = 30;
/// The control down for longer than 0.3 seconds is a hold.
const HOLD_TICKS: u32 = 18;
/// A press with a target already marked looks for another this many ticks.
const SEARCH_TICKS: u8 = 4;
/// The most targets one run of presses remembers.
const VISITED: usize = 64;
/// The kind of target a vehicle is.
const VEHICLE: u32 = 3;

/// The target ids from here up are the craft of a Space battle, by their
/// place in it: they are no members of the registry, whose own ids stay below.
pub const CRAFT_ID: u32 = 0x4000;

/// What a player on foot may mark: a member of the registry, or one of the
/// craft of a Space battle, parked or flying.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Target {
    Member(Member),
    Craft(usize),
}

impl Target {
    pub(crate) fn id(self) -> u32 {
        match self {
            Target::Member(member) => registry::target_id(member),
            Target::Craft(craft) => CRAFT_ID + craft as u32,
        }
    }
}

/// The living craft of target id `id`, in the life `life`.
pub(crate) fn craft_in(w: &World, id: f64, life: f64) -> Option<&SpaceFighter> {
    let slot = (id as u32).checked_sub(CRAFT_ID).filter(|_| id >= 0.0)?;
    w.space()?.fighters.get(slot as usize).filter(|f| f.alive && f64::from(f.generation) == life)
}

/// Its middle: its model's sphere where it is.
pub(crate) fn craft_center_in(w: &World, craft: &SpaceFighter) -> [f64; 3] {
    w.space().and_then(|s| s.profiles.get(craft.profile_index)).map_or(craft.position, |p| craft.sphere(p).0)
}

/// One marked target: who, and the gameplay life it had.
type Mark<K> = (K, f64);

/// What the rule asks of the battle. `Sensors` answers for a live one.
pub(crate) trait Field {
    type Key: Copy + PartialEq;
    fn count(&self) -> usize;
    fn key(&self, index: usize) -> Self::Key;
    /// Whether the registry still holds this target.
    fn known(&self, key: Self::Key) -> bool;
    fn life(&mut self, key: Self::Key) -> f64;
    fn facts(&mut self, key: Self::Key) -> Facts;
    fn point(&mut self, key: Self::Key) -> Vector3;
    fn relation(&self, team: f64, other: f64) -> f64;
    fn sight(&mut self, from: &Vector3, to: &Vector3, key: Self::Key) -> bool;
    /// The vehicle or turret a seated soldier is in.
    fn mount(&mut self, key: Self::Key) -> Option<Self::Key>;
    /// Whether `key` is concealed by a 2005 stealth field.
    fn stealthed(&self, _key: Self::Key) -> bool {
        false
    }
}

/// How a place in the battle marks targets: the cosine a press needs, the one
/// that keeps the mark, and how long a lost one stays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reach {
    take_cos: f64,
    keep_cos: f64,
    lost_ticks: u32,
}
const ON_FOOT: Reach = Reach { take_cos: TAKE_COS, keep_cos: KEEP_COS, lost_ticks: LOST_TICKS };
/// A driver or gunner keeps a mark at any angle, since hull and gun turn apart.
const SEATED: Reach = Reach { keep_cos: ANY_COS, ..ON_FOOT };
/// A pilot marks targets all around him.
const PILOT: Reach = Reach { take_cos: ANY_COS, keep_cos: ANY_COS, lost_ticks: PILOT_LOST_TICKS };

/// The player on this tick.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Viewer<K> {
    pub key: K,
    pub team: f64,
    pub eye: Vector3,
    pub aim: Vector3,
    /// The kinds of target the weapon in hand may lock on.
    pub categories: u32,
    /// How far a press marks a target and how far it stays marked.
    pub range: [f64; 2],
    pub pressed: bool,
    pub held: bool,
    pub reach: Reach,
}

/// One player's marked target.
#[derive(Clone, Debug)]
pub(crate) struct TargetLock<K = Target> {
    /// The player's own life the mark belongs to.
    owner: Option<(u32, f64)>,
    target: Option<Mark<K>>,
    marked: u32,
    lost: u32,
    down: u32,
    search: u8,
    visited: Vec<Mark<K>>,
    /// The lock control of a seated player: the life it was sent for, pressed
    /// since the last tick, and down. A soldier on foot has it with his other controls.
    seat_control: Option<(f64, bool, bool)>,
}

impl<K> Default for TargetLock<K> {
    fn default() -> Self {
        Self { owner: None, target: None, marked: 0, lost: 0, down: 0, search: 0, visited: Vec::new(), seat_control: None }
    }
}

impl<K: Copy + PartialEq> TargetLock<K> {
    #[cfg(test)]
    fn target(&self) -> Option<Mark<K>> {
        self.target
    }

    /// The marked target, for the life `life` of the player it belongs to.
    pub(crate) fn target_of(&self, life: f64) -> Option<Mark<K>> {
        self.target.filter(|_| self.owner.is_some_and(|(_, own)| own == life))
    }

    fn clear(&mut self) {
        self.target = None;
        self.marked = 0;
        self.lost = 0;
        self.search = 0;
        self.visited.clear();
    }

    fn mark(&mut self, target: Mark<K>) {
        self.target = Some(target);
        self.marked = 0;
        self.lost = 0;
    }

    /// One fixed tick.
    pub(crate) fn step<F: Field<Key = K>>(&mut self, field: &mut F, viewer: &Viewer<K>) {
        self.down = if viewer.pressed || !viewer.held { 0 } else { self.down.saturating_add(1) };
        if viewer.pressed {
            self.search = SEARCH_TICKS;
        } else if self.down > HOLD_TICKS {
            self.clear();
        }
        self.keep(field, viewer);
        if self.target.is_none() || self.search != 0 {
            self.marked = 0;
        } else {
            self.marked = self.marked.saturating_add(1);
        }
        if self.target.is_none() || self.marked > CYCLE_TICKS {
            self.visited.clear();
        }
        if self.search == 0 {
            return;
        }
        self.search -= 1;
        if let Some(target) = self.target.filter(|t| !self.visited.contains(t)) {
            self.visit(target);
        }
        if let Some(next) = self.best(field, viewer) {
            self.mark(next);
            self.visit(next);
            self.search = 0;
        } else if self.visited.is_empty() {
            self.search = 0;
        } else {
            // Every target has had its turn: start over with the next tick.
            self.visited.clear();
        }
    }

    fn visit(&mut self, target: Mark<K>) {
        if self.visited.len() >= VISITED {
            self.visited.clear();
        }
        self.visited.push(target);
    }

    /// Drop a target that died, changed sides, is no target for the weapon in
    /// hand or has been lost for too long. One that boarded a vehicle hands
    /// the mark to the vehicle.
    fn keep<F: Field<Key = K>>(&mut self, field: &mut F, viewer: &Viewer<K>) {
        let Some((key, life)) = self.target else { return };
        if !field.known(key) || field.life(key) != life {
            return self.clear_target();
        }
        let mut current = key;
        if field.facts(key).seated {
            let Some(mount) = field.mount(key) else { return self.clear_target() };
            current = mount;
            self.target = Some((mount, field.life(mount)));
        }
        if !eligible(field, viewer, current) {
            return self.clear_target();
        }
        let (cos, distance, point) = place(field, viewer, current);
        if cos < viewer.reach.keep_cos || distance > viewer.range[1] || !field.sight(&viewer.eye, &point, current) {
            self.lost += 1;
        } else {
            self.lost = 0;
        }
        if self.lost >= viewer.reach.lost_ticks {
            self.clear_target();
        }
    }

    fn clear_target(&mut self) {
        self.target = None;
        self.lost = 0;
    }

    /// The target a press takes: near ones first, one close to the aim's own
    /// line before any other.
    fn best<F: Field<Key = K>>(&self, field: &mut F, viewer: &Viewer<K>) -> Option<Mark<K>> {
        let mut best = None;
        let mut best_score = f64::INFINITY;
        for index in 0..field.count() {
            let key = field.key(index);
            if key == viewer.key || !eligible(field, viewer, key) {
                continue;
            }
            let mark = (key, field.life(key));
            if self.visited.contains(&mark) {
                continue;
            }
            let (cos, distance, point) = place(field, viewer, key);
            if cos < viewer.reach.take_cos || distance > viewer.range[0] || distance > viewer.range[1] {
                continue;
            }
            let mut score = distance * distance;
            if cos > 0.98 { score *= 1e-6; }
            if cos > 0.998 { score *= 1e-8; }
            let cos = v8math::max(cos, 0.1);
            score /= cos * cos;
            if score < best_score && field.sight(&viewer.eye, &point, key) {
                best = Some(mark);
                best_score = score;
            }
        }
        best
    }
}

/// Only living enemies of a kind the weapon in hand may lock on; never a
/// neutral or a friend. A seated soldier is his vehicle's.
fn eligible<F: Field>(field: &mut F, viewer: &Viewer<F::Key>, key: F::Key) -> bool {
    let facts = field.facts(key);
    // Kind 10 is a removed body.
    facts.alive && !facts.seated && facts.health > 0.0 && facts.kind != 10.0
        && !field.stealthed(key)
        && facts.category < 32 && viewer.categories & (1 << facts.category) != 0
        && field.relation(viewer.team, facts.team) < 0.0
}

/// The cosine between the aim and a target, its distance and its point.
fn place<F: Field>(field: &mut F, viewer: &Viewer<F::Key>, key: F::Key) -> (f64, f64, Vector3) {
    let point = field.point(key);
    let mut toward = point;
    toward.sub(&viewer.eye);
    let distance = toward.length();
    let cos = if distance > 1e-6 { toward.dot(&viewer.aim) / distance } else { 1.0 };
    (cos, distance, point)
}

/// A battle without a map has nothing in the way of a look.
fn has_map(w: &World) -> bool {
    f3::collision_world_in(&w.units) < w.collision.state.worlds.len()
}

impl Field for Sensors<'_> {
    type Key = Target;
    fn count(&self) -> usize { Targets::count(self) + self.w.space().map_or(0, |s| s.fighters.len()) }
    fn key(&self, index: usize) -> Target {
        let members = Targets::count(self);
        if index < members { Target::Member(Targets::key(self, index)) } else { Target::Craft(index - members) }
    }
    fn known(&self, key: Target) -> bool {
        match key {
            Target::Member(member) => self.w.sim.store.units.by_id(key.id()) == Some(member),
            Target::Craft(craft) => self.w.space().is_some_and(|s| craft < s.fighters.len()),
        }
    }
    fn life(&mut self, key: Target) -> f64 {
        match key {
            Target::Member(member) => super::f3_sensors::life_in(self.w, member),
            Target::Craft(craft) => self.w.space().map_or(0.0, |s| f64::from(s.fighters[craft].generation)),
        }
    }
    fn facts(&mut self, key: Target) -> Facts {
        match key {
            Target::Member(member) => {
                let mut facts = Targets::facts(self, member);
                // A craft's crew hold no seat of the registry's.
                if let Member::Unit(r) = member {
                    facts.seated |= self.w.sim.store.unit.get(r).is_some_and(|u| crate::space::carried(self.w, r.slot, u.generation));
                }
                facts
            }
            Target::Craft(craft) => {
                let f = &self.w.space().expect("a Space battle's craft").fighters[craft];
                let [x, y, z] = f.position;
                Facts { alive: f.alive, seated: false, exposed: false, health: f.health, team: f64::from(f.team), category: VEHICLE, kind: 0.0,
                    position: Vector3::new(x, y, z) }
            }
        }
    }
    /// A soldier's middle, any other target's bounds.
    fn point(&mut self, key: Target) -> Vector3 {
        match key {
            Target::Member(Member::Unit(r)) => {
                let unit = self.w.sim.store.unit.get(r).expect("registry Unit");
                let posture = match &unit.soldier {
                    UnitBody::Soldier(s) => s.posture,
                    UnitBody::Droideka(_) => crate::gen::Posture::Stand,
                };
                let mut point = unit.position();
                point.y += crate::combat::combat::blast_body(posture)[0];
                point
            }
            Target::Member(member) => Targets::volume(self, member).center,
            Target::Craft(craft) => {
                let f = &self.w.space().expect("a Space battle's craft").fighters[craft];
                super::shapes::v3(craft_center_in(self.w, f))
            }
        }
    }
    fn relation(&self, team: f64, other: f64) -> f64 { Targets::relation(self, team, other) }
    fn stealthed(&self, key: Target) -> bool {
        match key {
            Target::Member(member) => Targets::stealthed(self, member),
            Target::Craft(_) => false,
        }
    }
    fn sight(&mut self, from: &Vector3, to: &Vector3, key: Target) -> bool {
        let world = f3::collision_world_in(&self.w.units);
        if !has_map(self.w) {
            return true;
        }
        let craft = match key {
            Target::Member(member) => return Targets::sight(self, from, to, member),
            Target::Craft(craft) => craft,
        };
        let mut way = *to;
        way.sub(from);
        let span = way.length();
        if span < 1e-6 {
            return true;
        }
        way.divide_scalar(span);
        let hit = super::native::ordnance_cast_in(self.w, world, [from.x, from.y, from.z], [way.x, way.y, way.z], span, None, false, false);
        hit.is_none_or(|hit| {
            let kernel = hit.body.and_then(|body| self.w.fleet.collision.as_ref()?.kernel_of(body));
            let owner = kernel.and_then(|kernel| Some(self.w.space()?.body_owner(kernel as i32)));
            owner == Some(crate::space::SpaceBodyOwner::Fighter(craft))
        })
    }
    fn mount(&mut self, key: Target) -> Option<Target> {
        let Target::Member(Member::Unit(r)) = key else { return None };
        let life = self.w.sim.store.unit.get(r)?.generation;
        if let Some((craft, _)) = self.w.space().and_then(|s| s.carrier_seat(&self.w.sim.store, r, life)) {
            return Some(Target::Craft(craft.id));
        }
        let (body, _) = super::live_pose::mount_in(self.w, r.slot)?;
        let body = body?;
        for index in 0..Targets::count(self) {
            let member = Targets::key(self, index);
            if !matches!(member, Member::Unit(_)) && f3::target_in(self.w, registry::target_id(member)).is_some_and(|f| f.body == Some(body)) {
                return Some(Target::Member(member));
            }
        }
        None
    }
}

/// The marked target of the unit in `slot`, for this life of his.
pub(crate) fn marked_in(w: &World, slot: u32, life: f64) -> Option<Mark<Target>> {
    w.units.target_locks.get(slot as usize)?.target_of(life)
}

/// The soldier the unit in `slot` marks, while the target is one.
pub(crate) fn marked_soldier_in(w: &World, slot: u32, life: f64) -> Option<crate::combat::powers::LifeKey> {
    let (Target::Member(Member::Unit(r)), life) = marked_in(w, slot, life)? else { return None };
    w.sim.store.unit.get(r).filter(|u| u.generation == life).map(|u| crate::combat::powers::LifeKey::of(r, u))
}

/// Room for every unit slot, so no battle tick grows it.
pub(crate) fn reserve_in(w: &mut World, slots: usize) {
    let locks = &mut w.units.target_locks;
    if locks.len() < slots {
        locks.resize_with(slots, || TargetLock { visited: Vec::with_capacity(VISITED), ..TargetLock::default() });
    }
}

/// The lock control of the seated player in `slot`, in his life `life`: pressed on this tick, and down.
pub(crate) fn seat_control_in(w: &mut World, slot: u32, life: f64, pressed: bool, held: bool) {
    if let Some(lock) = w.units.target_locks.get_mut(slot as usize) {
        let waiting = lock.seat_control.is_some_and(|(of, pressed, _)| of == life && pressed);
        lock.seat_control = Some((life, waiting || pressed, held));
    }
}

/// Where a seated player looks from and along, what his seat's first weapon may
/// lock on, the body he sits in, and how his seat marks targets.
struct SeatView {
    eye: Vector3,
    aim: Vector3,
    categories: u32,
    body: Option<Ref<crate::gen::Body>>,
    reach: Reach,
}

fn seat_view_in(w: &mut World, r: Ref<Unit>) -> Option<SeatView> {
    let u = w.sim.store.unit.get(r)?;
    let lease = w.sim.store.seat_lease.get(u.seat?).filter(|l| !l.released && l.unit == Some(r) && l.generation == u.generation)?;
    let (vehicle, turret, seat) = (lease.vehicle, lease.turret, lease.index as usize);
    Some(if let Some(hull) = vehicle {
        let v = w.sim.store.vehicle.get(hull).filter(|v| v.alive && seat < v.seats.len())?;
        let (body, reach) = (v.body, if v.flying && seat == 0 { PILOT } else { SEATED });
        let (eye, aim, categories) = crate::vehicles::module::f2::firing::seat_line_in(w, hull, seat)?;
        SeatView { eye, aim, categories, body: Some(body), reach }
    } else {
        let (eye, aim, categories, body) = crate::vehicles::module::f2::live_seats::turret_line_in(&mut w.fleet, turret?)?;
        SeatView { eye, aim, categories, body, reach: SEATED }
    })
}

/// Every player, once a tick, after the soldiers moved and fired.
pub(crate) fn pass(w: &mut World) {
    for index in 0..w.sim.store.units.list.len() {
        let Member::Unit(r) = w.sim.store.units.list[index] else { continue };
        let Some(u) = w.sim.store.unit.get(r).filter(|u| u.human) else { continue };
        if u.seat.is_some() {
            // A press from before he took the seat is not one for when he leaves it.
            let life = u.generation;
            if let Some(infantry) = w.units.infantry.as_mut() { infantry.take_lock_control(r.slot, life); }
            step_seated(w, r);
            continue;
        }
        // Nor does what he held in a seat outlast it.
        if let Some(lock) = w.units.target_locks.get_mut(r.slot as usize) { lock.seat_control = None; }
        let (pressed, held) = match &u.soldier {
            UnitBody::Soldier(_) => {
                let life = u.generation;
                w.units.infantry.as_mut().map_or((false, false), |i| i.take_lock_control(r.slot, life))
            }
            UnitBody::Droideka(_) => super::module::take_droideka_lock_control_in(&mut w.units, r.slot),
        };
        let hand = in_hand(w, r);
        step_in(w, r, hand, pressed, held);
    }
}

/// A seated player's tick: the same mark, from his seat's own line.
fn step_seated(w: &mut World, r: Ref<Unit>) {
    let Some(lock) = w.units.target_locks.get_mut(r.slot as usize) else { return };
    let marked = lock.target.is_some();
    let Some(u) = w.sim.store.unit.get(r) else { return };
    let (mut pressed, mut held) = lock.seat_control.filter(|c| c.0 == u.generation).map_or((false, false), |(_, pressed, held)| (pressed, held));
    lock.seat_control = Some((u.generation, false, held));
    // The player of this machine sends his controls with his command.
    let own_life = super::infantry::contact::LifeId { slot: r.slot, slab: r.gen, generation: u.generation as u32 };
    if let Some(mailbox) = w.units.infantry.as_ref().and_then(|i| w.input.mailboxes.get_mut(i.mailbox as usize)) {
        let (tap, down) = mailbox.lock_control(own_life);
        pressed |= tap;
        held |= down;
    }
    // Most seats have neither a mark nor a press.
    if !pressed && !marked {
        return;
    }
    let (owner, life, team) = (Some((r.gen, u.generation)), u.generation, u.team);
    let living = u.alive && !u.dead && !u.combat.dead && !u.removed;
    // A space battle's seats have their own rule.
    let view = if living && !crate::space::carried(w, r.slot, life) { seat_view_in(w, r) } else { None };
    let mut lock = std::mem::take(&mut w.units.target_locks[r.slot as usize]);
    if lock.owner != owner || view.is_none() {
        lock.clear();
        lock.owner = owner;
    }
    if let Some(SeatView { eye, aim, categories, body, reach }) = view {
        let viewer = Viewer { key: Target::Member(Member::Unit(r)), team, eye, aim, categories, range: MARK_RANGE, pressed, held, reach };
        lock.step(&mut Seat { sensors: Sensors { w }, body }, &viewer);
    }
    w.units.target_locks[r.slot as usize] = lock;
}

/// The battle as seen past the seat's own hull or turret.
struct Seat<'w> {
    sensors: Sensors<'w>,
    body: Option<Ref<crate::gen::Body>>,
}
impl Field for Seat<'_> {
    type Key = Target;
    fn count(&self) -> usize { Field::count(&self.sensors) }
    fn key(&self, index: usize) -> Target { Field::key(&self.sensors, index) }
    fn known(&self, key: Target) -> bool { self.sensors.known(key) }
    fn life(&mut self, key: Target) -> f64 { Field::life(&mut self.sensors, key) }
    fn facts(&mut self, key: Target) -> Facts { Field::facts(&mut self.sensors, key) }
    fn point(&mut self, key: Target) -> Vector3 { Field::point(&mut self.sensors, key) }
    fn relation(&self, team: f64, other: f64) -> f64 { Field::relation(&self.sensors, team, other) }
    fn sight(&mut self, from: &Vector3, to: &Vector3, key: Target) -> bool {
        match key {
            Target::Member(member) => !has_map(self.sensors.w) || self.sensors.sight_past(from, to, member, self.body),
            Target::Craft(_) => Field::sight(&mut self.sensors, from, to, key),
        }
    }
    fn mount(&mut self, key: Target) -> Option<Target> { Field::mount(&mut self.sensors, key) }
}

#[cfg(test)]
pub(crate) fn step_for_test(w: &mut World, r: Ref<Unit>, categories: u32, pressed: bool, held: bool) {
    step_in(w, r, (categories, MARK_RANGE), pressed, held);
}

/// One player's tick with his lock control and the weapon in his hand.
fn step_in(w: &mut World, r: Ref<Unit>, (categories, range): (u32, [f64; 2]), pressed: bool, held: bool) {
    let Some(u) = w.sim.store.unit.get(r) else { return };
    let owner = Some((r.gen, u.generation));
    let (life, team) = (u.generation, u.team);
    // A droideka marks nothing while it folds up or rolls.
    let able = match &u.soldier {
        UnitBody::Soldier(_) => true,
        UnitBody::Droideka(d) => d.mode != super::droideka::FOLD && d.mode != super::droideka::BALL,
    };
    if !able || !u.alive || u.dead || u.combat.dead || u.removed || u.seat.is_some() || crate::space::carried(w, r.slot, life) {
        if let Some(lock) = w.units.target_locks.get_mut(r.slot as usize) {
            lock.clear();
        }
        return;
    }
    let aim = crate::combat::powers::geometry::AimFrame::from_angles(u.aim_yaw(), u.aim_pitch()).forward;
    let eye = crate::combat::live::origin(u, &u.combat);
    let Some(slot) = w.units.target_locks.get_mut(r.slot as usize) else { return };
    let mut lock = std::mem::take(slot);
    if lock.owner != owner {
        lock.clear();
        lock.owner = owner;
    }
    // Most ticks have neither a mark nor a press.
    if pressed || lock.target.is_some() {
        let viewer = Viewer { key: Target::Member(Member::Unit(r)), team, eye: super::shapes::v3(eye), aim: super::shapes::v3(aim), categories, range, pressed, held, reach: ON_FOOT };
        lock.step(&mut Sensors { w }, &viewer);
    }
    w.units.target_locks[r.slot as usize] = lock;
}

/// What the weapon in hand may lock on and how far; nothing without one.
fn in_hand(w: &World, r: Ref<Unit>) -> (u32, [f64; 2]) {
    let Some(combat) = w.sim.store.unit.get(r).map(|u| &u.combat).filter(|c| !c.weapons.is_empty()) else { return (0, MARK_RANGE) };
    let defs = crate::combat::module::defs_ref(&w.combat);
    (0..2).find_map(|channel| crate::combat::combat::in_hand(combat, defs, channel)).map_or((0, MARK_RANGE), |i| {
        let weapon = &combat.weapons[i];
        let service = f3::weapon_service_in(&w.units, weapon.def, weapon.level);
        (service.lock.category_mask, service.mark)
    })
}

/// The marked target a launcher may work on: still a target of its class,
/// near enough to the line it fires along, and in sight.
pub(crate) fn launcher_target_in(w: &mut World, viewer: Ref<Unit>, life: f64, team: f64, rule: &crate::combat::targeting::Lock, origin: &Vector3, direction: &Vector3) -> Option<Target> {
    let (key, target_life) = marked_in(w, viewer.slot, life)?;
    let mut field = Sensors { w };
    if !field.known(key) || Field::life(&mut field, key) != target_life {
        return None;
    }
    let viewer = Viewer { key: Target::Member(Member::Unit(viewer)), team, eye: *origin, aim: *direction, categories: rule.category_mask, range: MARK_RANGE, pressed: false, held: false, reach: ON_FOOT };
    if !eligible(&mut field, &viewer, key) {
        return None;
    }
    let (cos, _, point) = place(&mut field, &viewer, key);
    (cos >= LAUNCHER_COS && Field::sight(&mut field, origin, &point, key)).then_some(key)
}

#[cfg(test)]
mod live;
#[cfg(test)]
mod seat_live;

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Stand { at: [f64; 3], team: f64, category: u32, health: f64, life: f64, hidden: bool, seated: Option<usize> }

    fn target(at: [f64; 3]) -> Stand {
        Stand { at, team: 2.0, category: VEHICLE, health: 100.0, life: 1.0, hidden: false, seated: None }
    }

    struct Range(Vec<Stand>);
    impl Field for Range {
        type Key = usize;
        fn count(&self) -> usize { self.0.len() }
        fn key(&self, index: usize) -> usize { index }
        fn known(&self, key: usize) -> bool { key < self.0.len() }
        fn life(&mut self, key: usize) -> f64 { self.0[key].life }
        fn facts(&mut self, key: usize) -> Facts {
            let t = self.0[key];
            Facts { alive: t.health > 0.0, seated: t.seated.is_some(), exposed: false, health: t.health, team: t.team, category: t.category, kind: 0.0, position: self.point(key) }
        }
        fn point(&mut self, key: usize) -> Vector3 { let [x, y, z] = self.0[key].at; Vector3::new(x, y, z) }
        fn relation(&self, team: f64, other: f64) -> f64 { if other == 0.0 { 0.0 } else if team == other { 1.0 } else { -1.0 } }
        fn sight(&mut self, _: &Vector3, _: &Vector3, key: usize) -> bool { !self.0[key].hidden }
        fn mount(&mut self, key: usize) -> Option<usize> { self.0[key].seated }
    }

    struct Player { lock: TargetLock<usize>, field: Range, categories: u32, range: [f64; 2], reach: Reach }
    impl Player {
        fn new(targets: Vec<Stand>) -> Self { Self { lock: TargetLock::default(), field: Range(targets), categories: 1 << VEHICLE, range: MARK_RANGE, reach: ON_FOOT } }
        fn tick(&mut self, pressed: bool, held: bool) -> Option<usize> {
            let viewer = Viewer { key: usize::MAX, team: 1.0, eye: Vector3::new(0.0, 0.0, 0.0), aim: Vector3::new(0.0, 0.0, 1.0), categories: self.categories, range: self.range, pressed, held, reach: self.reach };
            self.lock.step(&mut self.field, &viewer);
            self.lock.target().map(|(key, _)| key)
        }
        fn press(&mut self) -> Option<usize> {
            self.tick(true, true);
            for _ in 0..4 { self.tick(false, false); }
            self.lock.target().map(|(key, _)| key)
        }
        fn wait(&mut self, ticks: u32) -> Option<usize> {
            for _ in 0..ticks { self.tick(false, false); }
            self.lock.target().map(|(key, _)| key)
        }
    }

    #[test]
    fn nothing_is_marked_until_the_control_is_pressed() {
        let mut p = Player::new(vec![target([0.0, 0.0, 30.0])]);
        assert_eq!(p.wait(300), None);
        assert_eq!(p.press(), Some(0));
        assert_eq!(p.wait(600), Some(0), "a target in view stays marked");
    }

    #[test]
    fn a_press_takes_the_target_on_the_aim_and_then_the_nearest() {
        let mut p = Player::new(vec![target([10.0, 0.0, 20.0]), target([10.0, 0.0, 60.0]), target([0.0, 0.0, 95.0])]);
        assert_eq!(p.press(), Some(2), "on the line of the aim, however far");
        assert_eq!(p.press(), Some(1), "beside the line");
        assert_eq!(p.press(), Some(0));
        assert_eq!(p.press(), Some(2), "every target had its turn");
        // After half a second a press compares every other target again.
        p.wait(40);
        assert_eq!(p.press(), Some(1));
        p.wait(40);
        assert_eq!(p.press(), Some(2));
        // The only target there is stays marked.
        p.field.0.truncate(1);
        p.lock.clear();
        assert_eq!((p.press(), p.press()), (Some(0), Some(0)));
    }

    #[test]
    fn only_living_enemies_the_weapon_may_lock_in_sight_ahead_are_marked() {
        let ahead = target([0.0, 0.0, 30.0]);
        for (refused, why) in [
            (Stand { team: 1.0, ..ahead }, "a friend"), (Stand { team: 0.0, ..ahead }, "a neutral"),
            (Stand { health: 0.0, ..ahead }, "a wreck"), (Stand { hidden: true, ..ahead }, "behind a wall"),
            (Stand { category: 0, ..ahead }, "a soldier, for a rocket launcher"),
            (target([0.0, 0.0, 101.0]), "too far"), (target([0.0, 0.0, -30.0]), "behind"), (target([24.0, 0.0, 30.0]), "off to the side"),
        ] {
            assert_eq!(Player::new(vec![refused]).press(), None, "{why}");
        }
        assert_eq!(Player::new(vec![target([21.0, 0.0, 30.0])]).press(), Some(0), "35 degrees off the aim");
        assert_eq!(Player::new(vec![target([0.0, 0.0, 99.0])]).press(), Some(0));
    }

    #[test]
    fn holding_the_control_lets_the_target_go() {
        let mut p = Player::new(vec![target([0.0, 0.0, 30.0])]);
        assert_eq!(p.tick(true, true), Some(0));
        for _ in 0..HOLD_TICKS { assert_eq!(p.tick(false, true), Some(0)); }
        assert_eq!(p.tick(false, true), None);
        assert_eq!(p.wait(60), None);
        assert_eq!(p.press(), Some(0));
    }

    #[test]
    fn a_target_out_of_sight_is_kept_two_seconds() {
        let mut p = Player::new(vec![target([0.0, 0.0, 30.0])]);
        p.press();
        for lose in [|t: &mut Stand| t.hidden = true, |t: &mut Stand| t.at = [0.0, 0.0, -30.0], |t: &mut Stand| t.at = [0.0, 0.0, 111.0]] {
            lose(&mut p.field.0[0]);
            assert_eq!(p.wait(LOST_TICKS - 1), Some(0));
            // Seen again, the two seconds start over.
            p.field.0[0] = target([0.0, 0.0, 30.0]);
            assert_eq!(p.wait(1), Some(0));
        }
        p.field.0[0].at = [0.0, 0.0, 109.0];
        assert_eq!(p.wait(600), Some(0), "past the range of a press, still marked");
        p.field.0[0].hidden = true;
        assert_eq!(p.wait(LOST_TICKS), None);
    }

    #[test]
    fn a_seat_keeps_its_mark_at_any_angle_and_a_pilot_marks_all_around() {
        let behind = target([0.0, 0.0, -30.0]);
        // A gunner takes only what is ahead of his gun, and keeps it as the gun turns away.
        let mut gunner = Player { reach: SEATED, ..Player::new(vec![target([0.0, 0.0, 30.0])]) };
        assert_eq!(gunner.press(), Some(0));
        gunner.field.0[0] = behind;
        assert_eq!(gunner.wait(600), Some(0));
        gunner.field.0[0].hidden = true;
        assert_eq!(gunner.wait(LOST_TICKS - 1), Some(0));
        assert_eq!(gunner.wait(1), None);
        gunner.field.0[0].hidden = false;
        assert_eq!(gunner.press(), None);
        let mut pilot = Player { reach: PILOT, ..Player::new(vec![behind, target([40.0, 0.0, 40.0])]) };
        assert_eq!((pilot.press(), pilot.press()), (Some(1), Some(0)), "ahead first, then behind");
        pilot.field.0[0].hidden = true;
        assert_eq!(pilot.wait(PILOT_LOST_TICKS - 1), Some(0));
        assert_eq!(pilot.wait(1), None);
    }

    #[test]
    fn a_weapons_own_distances_take_and_keep_the_mark() {
        let mut p = Player::new(vec![target([0.0, 0.0, 150.0])]);
        assert_eq!(p.press(), None);
        p.range = [160.0, 200.0];
        assert_eq!(p.press(), Some(0));
        p.field.0[0].at = [0.0, 0.0, 190.0];
        assert_eq!(p.wait(600), Some(0));
        // Another weapon in hand brings its own.
        p.range = MARK_RANGE;
        assert_eq!(p.wait(LOST_TICKS), None);
        // What would not stay marked is not taken either.
        p.range = [400.0, 100.0];
        assert_eq!(p.press(), None);
    }

    #[test]
    fn a_mark_ends_with_its_targets_life_side_or_kind() {
        let changes: [fn(&mut Player); 4] = [|p| p.field.0[0].health = 0.0, |p| p.field.0[0].life = 2.0, |p| p.field.0[0].team = 1.0,
            |p| p.categories = 1];
        for change in changes {
            let mut p = Player::new(vec![target([0.0, 0.0, 30.0])]);
            assert_eq!(p.press(), Some(0));
            change(&mut p);
            assert_eq!(p.wait(1), None);
        }
    }

    #[test]
    fn a_soldier_who_boards_hands_the_mark_to_his_vehicle() {
        let soldier = Stand { category: 0, ..target([0.0, 0.0, 30.0]) };
        let mut p = Player::new(vec![soldier, target([3.0, 0.0, 30.0])]);
        p.categories = 1 | 1 << VEHICLE;
        assert_eq!(p.press(), Some(0));
        p.field.0[0].seated = Some(1);
        assert_eq!(p.wait(1), Some(1));
        // A weapon that may not lock on vehicles loses it.
        p.categories = 1;
        assert_eq!(p.wait(1), None);
    }

    // In a live battle: a launcher works on the marked target only, near
    // enough to the line it fires along.
    #[test]
    fn a_launcher_takes_the_marked_target_within_its_own_cone() {
        let mut w = World::new();
        w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        f3::reserve_native_slots_in(&mut w, 8);
        reserve_in(&mut w, 8);
        let mut add = |team: f64, human: bool, at: [f64; 3]| {
            let mut unit = Unit { generation: 1.0, team, human, alive: true, ..Default::default() };
            unit.combat.health = 100.0;
            if let UnitBody::Soldier(s) = &mut unit.soldier { s.position = at; }
            let r = crate::combat::powers::LifeKey::from(&f3::with_owner_rows(&mut w, |store, owner| owner.build(store, unit))).reference();
            if !w.sim.store.units.list.contains(&Member::Unit(r)) { w.sim.store.units.list.push(Member::Unit(r)); }
            r
        };
        let player = add(1.0, true, [0.0; 3]);
        let near = add(2.0, false, [0.0, 0.0, 20.0]);
        let _other = add(2.0, false, [12.0, 0.0, 20.0]);
        let rule = |category_mask| crate::combat::targeting::Lock { range: 0.0, on_angle: 0.0, off_angle: 0.0, relation_mask: 1, category_mask };
        let origin = Vector3::new(0.0, 1.0, 0.0);
        let take = |w: &mut World, mask, x: f64| {
            let mut line = Vector3::new(x, 0.0, 1.0);
            line.normalize();
            launcher_target_in(w, player, 1.0, 1.0, &rule(mask), &origin, &line)
        };
        assert_eq!(take(&mut w, 1, 0.0), None, "nothing is marked");
        step_for_test(&mut w, player, 1, true, true);
        assert_eq!(take(&mut w, 1, 0.0), Some(Target::Member(Member::Unit(near))));
        assert_eq!(take(&mut w, 1, 0.48), Some(Target::Member(Member::Unit(near))), "a cosine of 0.9");
        assert_eq!(take(&mut w, 1, 0.5), None, "the other soldier is nearer that line, and not marked");
        assert_eq!(take(&mut w, 1 << VEHICLE, 0.0), None, "no target for a launcher against vehicles");
    }

    #[test]
    fn a_seats_lock_key_ends_with_the_seat_and_the_life() {
        let mut w = World::new();
        w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        f3::reserve_native_slots_in(&mut w, 8);
        reserve_in(&mut w, 8);
        let unit = Unit { generation: 1.0, team: 1.0, human: true, alive: true, ..Default::default() };
        let r = crate::combat::powers::LifeKey::from(&f3::with_owner_rows(&mut w, |store, owner| owner.build(store, unit))).reference();
        if !w.sim.store.units.list.contains(&Member::Unit(r)) { w.sim.store.units.list.push(Member::Unit(r)); }
        let control = |w: &World| w.units.target_locks[r.slot as usize].seat_control;
        // Read by the seat of the life that sent it: the press once, the level as long as it lasts.
        seat_control_in(&mut w, r.slot, 1.0, true, true);
        step_seated(&mut w, r);
        assert_eq!(control(&w), Some((1.0, false, true)));
        assert_eq!(w.units.target_locks[r.slot as usize].owner, Some((r.gen, 1.0)), "the press was taken");
        // On foot nothing of it is left.
        seat_control_in(&mut w, r.slot, 1.0, true, true);
        pass(&mut w);
        assert_eq!(control(&w), None);
        // Nor in the next life, straight from seat to seat.
        seat_control_in(&mut w, r.slot, 1.0, true, true);
        w.sim.store.unit.get_mut(r).unwrap().generation = 2.0;
        step_seated(&mut w, r);
        assert_eq!(control(&w), Some((2.0, false, false)));
        assert_eq!(w.units.target_locks[r.slot as usize].owner, Some((r.gen, 1.0)), "no press");
        seat_control_in(&mut w, r.slot, 1.0, true, true);
        seat_control_in(&mut w, r.slot, 2.0, false, false);
        assert_eq!(control(&w), Some((2.0, false, false)));
    }

    #[test]
    fn a_droideka_marks_while_it_stands_and_lets_go_as_it_folds() {
        let mut w = World::new();
        w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
        f3::f3_init_in(&mut w, 0, f64::NAN, 0);
        f3::reserve_native_slots_in(&mut w, 8);
        reserve_in(&mut w, 8);
        let mut add = |team: f64, human: bool, soldier: UnitBody| {
            let mut unit = Unit { generation: 1.0, team, human, alive: true, soldier, ..Default::default() };
            unit.combat.health = 100.0;
            let r = crate::combat::powers::LifeKey::from(&f3::with_owner_rows(&mut w, |store, owner| owner.build(store, unit))).reference();
            if !w.sim.store.units.list.contains(&Member::Unit(r)) { w.sim.store.units.list.push(Member::Unit(r)); }
            r
        };
        let player = add(1.0, true, UnitBody::Droideka(Default::default()));
        let soldier = crate::gen::Soldier { position: [0.0, 0.0, 20.0], ..Default::default() };
        let enemy = add(2.0, false, UnitBody::Soldier(soldier));
        let step = |w: &mut World, mode: f64, pressed: bool| {
            let UnitBody::Droideka(d) = &mut w.sim.store.unit.get_mut(player).unwrap().soldier else { panic!() };
            d.mode = mode;
            step_for_test(w, player, 1, pressed, pressed);
            marked_in(w, player.slot, 1.0).map(|(key, _)| key)
        };
        let marked = Some(Target::Member(Member::Unit(enemy)));
        assert_eq!(step(&mut w, 0.0, false), None);
        assert_eq!(step(&mut w, 0.0, true), marked);
        assert_eq!(step(&mut w, 5.0, false), marked, "walking");
        assert_eq!(step(&mut w, super::super::droideka::FOLD, false), None);
        assert_eq!(step(&mut w, super::super::droideka::BALL, true), None);
        assert_eq!(step(&mut w, 13.0, true), marked, "unfolding, as in the original");
    }

    #[test]
    fn stealthed_enemy_cannot_be_marked_and_drops_existing_mark() {
        struct StealthField {
            stealthed: bool,
        }
        impl Field for StealthField {
            type Key = u32;
            fn count(&self) -> usize { 2 }
            fn key(&self, index: usize) -> u32 { index as u32 }
            fn known(&self, key: u32) -> bool { key < 2 }
            fn life(&mut self, _: u32) -> f64 { 1.0 }
            fn facts(&mut self, key: u32) -> Facts {
                Facts {
                    alive: true,
                    seated: false,
                    exposed: false,
                    health: 100.0,
                    team: if key == 0 { 1.0 } else { 2.0 },
                    category: 0,
                    kind: 0.0,
                    position: Vector3::new(0.0, 0.0, if key == 0 { 0.0 } else { 15.0 }),
                }
            }
            fn point(&mut self, key: u32) -> Vector3 {
                Vector3::new(0.0, 1.0, if key == 0 { 0.0 } else { 15.0 })
            }
            fn relation(&self, team: f64, other: f64) -> f64 {
                if team == other { 1.0 } else { -1.0 }
            }
            fn sight(&mut self, _: &Vector3, _: &Vector3, _: u32) -> bool { true }
            fn mount(&mut self, _: u32) -> Option<u32> { None }
            fn stealthed(&self, key: u32) -> bool { key == 1 && self.stealthed }
        }
        let mut lock = TargetLock::default();
        let mut field = StealthField { stealthed: false };
        let mut viewer = Viewer {
            key: 0,
            team: 1.0,
            eye: Vector3::new(0.0, 1.6, 0.0),
            aim: Vector3::new(0.0, 0.0, 1.0),
            categories: 1,
            range: MARK_RANGE,
            pressed: true,
            held: true,
            reach: ON_FOOT,
        };
        lock.step(&mut field, &viewer);
        assert_eq!(lock.target(), Some((1, 1.0)), "uncloaked enemy can be marked");
        // Spy cloaks: existing mark drops immediately on the next tick.
        field.stealthed = true;
        viewer.pressed = false;
        viewer.held = false;
        lock.step(&mut field, &viewer);
        assert_eq!(lock.target(), None, "mark drops when enemy becomes stealthed");
        // Pressing lock while enemy is stealthed cannot acquire it.
        viewer.pressed = true;
        viewer.held = true;
        lock.step(&mut field, &viewer);
        assert_eq!(lock.target(), None, "stealthed enemy cannot be marked");
    }
}
