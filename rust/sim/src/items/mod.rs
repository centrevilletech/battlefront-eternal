//! Mines, power-ups and portable turrets,
//! thrown by dispensers, dropped by the dead, placed by the world. Each
//! function transliterates the JavaScript method it names and reaches the
//! rest of the battle through the ordnance's [`World`] (its items' part,
//! ItemsWorld), as rust/sim/src/ordnance does.
//!
//! An item taken or set off is marked gone and stays in the list until the
//! next update's filter, as the JavaScript's does (a dispenser's count and
//! a blast's loop see it until then); the filter retires it.

// The items owner's world entry points.
pub mod module;

use crate::gen::*;
use crate::ordnance::defs::{Field, ItemDef};
use crate::ordnance::math::*;
use crate::ordnance::world::*;
use crate::ordnance::{blast_distance, Cx};
use crate::store::{DefId, Ref, Vec3};

const GRAVITY: f64 = 9.8;
const HARD: f64 = 1.0; // m/s into a surface that bounces rather than settles
const PICKUP_DELAY: f64 = 0.5; // s a flying item can't be taken
const FLOOR: f64 = -500.0;
pub const MINE_SINK: f64 = 0.2; // m/s

/// The name of the list a dispenser's items are counted in (MaxItems): the
/// character playing the unit and the dispenser's class, whichever body and
/// life he throws from, as the original game keeps one list per character
/// slot in the dispenser's class; a body nobody plays keeps a list of its
/// own life. The admission and the host bind with this one text.
pub fn owned_key_text(class: &str, character: Option<Ref<Character>>, slot: u32, generation: u32, life: f64) -> String {
    match character {
        Some(c) => format!("{class}:character:{}:{}", c.slot, c.gen),
        None => format!("{class}:body:{slot}:{generation}:{}", jsrt::numfmt::number_to_string(life)),
    }
}

/// The one list a player's 2005 auto turrets are counted in, whichever
/// side's dispenser threw them: a player holds MaxItems of them, not MaxItems
/// for each side he has played.
pub const TURRET_LIST: &str = "portableturret";

/// The most 2005 auto turrets a battle holds at once; a throw past it is
/// refused. The capture's item rows are sized with this same number.
pub const TURRET_POOL: f64 = 64.0;

/// Without a mesh, put the fallback sphere high enough to clear a walkable
/// slope when the foot rests on it. Stock heads sit higher than this.
fn turret_clearance(center: Option<Vec3>, radius: f64) -> f64 {
    js_max(center.map_or(0., |c| c[1]), radius / crate::movement::soldier::GROUND_NORMAL)
}

/// The list name a dispenser's items are kept under: its own class, or the
/// one turret list when its item is a 2005 auto turret.
pub fn owned_list_name(class: &str, turret: bool) -> &str {
    if turret { TURRET_LIST } else { class }
}
/// The upright cylinder a power-up touches a hull by, about its origin:
/// radius, height and the middle's height (World::taker_body).
pub(crate) const HULL_TAKER: [f64; 3] = [0.35, 1.55, 0.775];

/// The middle of an item's sphere: its model's, turned with it.
fn middle_of(i: &Item) -> Vec3 {
    let mut c = i.center.unwrap_or([0.0, 0.0, 0.0]);
    if let Some(q) = i.turn {
        c = apply_quaternion(c, q);
    }
    add(c, i.position)
}

/// Whether a sphere (centre `c`, radius `r`) touches an upright cylinder
/// standing at `feet` (`body`: its radius, height and middle's height).
fn touches(c: Vec3, r: f64, feet: Vec3, [radius, height, middle]: [f64; 3]) -> bool {
    let across = js_hypot(&[c[0] - feet[0], c[2] - feet[2]]);
    let bottom = feet[1] + middle - height * 0.5;
    let top = feet[1] + middle + height * 0.5;
    let out = js_max(across - radius, 0.0);
    let gap = js_max(js_max(bottom - c[1], c[1] - top), 0.0);
    out * out + gap * gap <= r * r
}

/// A deployed 2005 auto turret's head and gun, kept by the world beside its
/// item (World::turrets): the item's own yaw is the head's heading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurretState {
    pub item: Ref<Item>,
    /// The thrower, frozen as the turret is placed (its rounds' kills are his).
    pub owner: OrdnanceOwner,
    /// The gun's pitch, up positive.
    pub pitch: f64,
    /// Until the next salvo may start.
    pub cooldown: f64,
    /// Rounds left in the salvo under way, and until the next of them.
    pub salvo: f64,
    pub salvo_wait: f64,
    /// Rounds fired, which picks each one's stray.
    pub shots: u32,
    /// Whether it had a target last tick, and until its next look while it has none.
    pub engaged: bool,
    pub look: f64,
}

/// Within this of its target (yaw and pitch) a turret starts a salvo.
const TURRET_AIMED: f64 = 0.05; // rad
/// How often a turret with nobody in its sights looks for someone.
const TURRET_LOOK: f64 = 0.1; // s
/// The most sight lines one look tests (nearest first).
const TURRET_SIGHTS: usize = 3;

/// A number in [-1, 1) from a turret and its shot count: each round's stray,
/// the same on every run, drawn from no battle random stream.
fn turret_stray(r: Ref<Item>, shots: u32, axis: u32) -> f64 {
    let mut h = r.slot.wrapping_mul(0x9e37_79b1) ^ r.gen.wrapping_mul(0x85eb_ca6b) ^ shots.wrapping_mul(0xc2b2_ae35) ^ axis.wrapping_mul(0x27d4_eb2f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    f64::from(h) / 2147483648.0 - 1.0
}

/// How far along `direction` a ray from `start` enters a standing 2005 auto
/// turret (its model's sphere about its middle); none for a gone one, one the
/// ray misses or one it starts inside (its own rounds leave from inside).
pub(crate) fn turret_entry(i: &Item, start: Vec3, direction: Vec3) -> Option<f64> {
    if i.gone == Some(true) {
        return None;
    }
    let middle = add_scaled(i.position, i.up, i.center.map_or(i.radius, |c| c[1]));
    let from = sub(start, middle);
    let b = dot(from, direction);
    let c = dot(from, from) - i.radius * i.radius;
    if c <= 0.0 {
        return None;
    }
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let at = -b - disc.sqrt();
    (at >= 0.0).then_some(at)
}

/// The nearest standing turret among `states` a ray meets within `far`
/// (Cx::turret_struck for a caller holding the store and the list apart).
pub(crate) fn turret_struck_among(store: &Store, states: &[TurretState], start: Vec3, direction: Vec3, far: f64) -> Option<(Ref<Item>, f64)> {
    let mut best: Option<(Ref<Item>, f64)> = None;
    for state in states {
        let Some(at) = store.item.get(state.item).and_then(|i| turret_entry(i, start, direction)) else { continue };
        if at > far || best.is_some_and(|(_, near)| near <= at) {
            continue;
        }
        best = Some((state.item, at));
    }
    best
}

fn wrap_angle(a: f64) -> f64 {
    v8math::atan2(sin(a), cos(a))
}

/// A death's drop list (Items.dropFor): each entry's class (None: one the
/// side does not have) and its probability (as the list gives it).
pub struct Drop {
    pub def: Option<DefId>,
    pub probability: Field,
}

impl<'a, W: World + ?Sized> Cx<'a, W> {
    #[inline]
    fn item(&mut self, r: Ref<Item>) -> &mut Item {
        self.s().item.get_mut(r).expect("an item the battle holds")
    }

    #[inline]
    fn item_def(&self, id: DefId) -> &ItemDef {
        self.defs().item(id)
    }

    /// spawn: a new item, unless the world has no room for its
    /// kind (counted over the list, the gone not yet filtered included).
    pub fn spawn(&mut self, def: DefId, position: Vec3, velocity: Vec3, yaw: f64, owner: ItemOwner, team: f64) -> Option<Ref<Item>> {
        if !self.w.item_publishable(def) {
            return None;
        }
        // 2005 auto turrets count only those standing (turret_room).
        if self.defs().turret(def).is_some() && self.w.turrets().is_some() && !self.turret_room(def, None) {
            return None;
        }
        let prepared = self.w.prepared_item(def);
        let turret = self.defs().turret(def).is_some() && self.w.turrets().is_some();
        let (model,mine,life,health) = if let Some(info) = prepared {
            let mut live = 0;
            let mut index = 0;
            while !turret && index < self.s().items.items.len() {
                let other = {
                    let store = self.s();
                    store.item.get(store.items.items[index]).map(|item| item.def)
                };
                index += 1;
                if let Some(other) = other {
                    if self.w.prepared_item(other).expect("prepared item class").base == info.base { live += 1; }
                }
            }
            // Gone items count until Items.update filters the live list.
            if live as f64 >= info.pool { return None; }
            (info.model,info.mine,info.life,info.health)
        } else {
            let base = self.item_def(def).base.clone();
            let live = if turret { 0 } else {
                // Counting borrows rows and definitions together, read-only;
                // no sibling pointer or mutable store loan crosses the scan.
                let defs = self.defs();
                let store = self.w.store();
                store.items.items.iter().filter(|&&r| store.item.get(r).is_some_and(|i| defs.item(i.def).base == base)).count()
            };
            if live as f64 >= self.defs().pool(&base) { return None; }
            let model = self.w.item_model(def);
            let d = self.item_def(def);
            (model,d.base.is("mine"),d.life_span.or_nullish(f64::INFINITY),d.max_health.or_nullish(f64::INFINITY))
        };
        let item = Item {
            def,
            mine,
            position,
            previous: position,
            velocity,
            yaw,
            up: UP,
            landed: false,
            sinking: false,
            radius: model.radius,
            center: model.center,
            turn: if model.mesh { Some(QUAT_IDENTITY) } else { None },
            owner,
            team,
            age: 0.0,
            life,
            health,
            gone: None,
            carrier: None,
            carrier_life: 0.0,
            carried: [0.0; 3],
            carried_up: UP,
            carried_forward: [0.0, 0.0, 1.0],
        };
        let r = self.s().item.insert(item);
        self.place(r);
        self.s().items.items.push(r);
        self.w.item_changed(r,true);
        if self.defs().turret(def).is_some() {
            // The thrower is frozen as the turret leaves his hand: a team
            // change or a departure while it flies or stands changes no
            // side or credit of its rounds or its blast.
            let owner = self.w.turret_owner(owner);
            if let Some(states) = self.w.turrets() {
                states.push(TurretState { item: r, owner, pitch: 0.0, cooldown: 0.0, salvo: 0.0, salvo_wait: 0.0, shots: 0, engaged: false, look: 0.0 });
            }
        }
        Some(r)
    }

    /// Whether a throw of `def` finds room in its pool. Any other item always
    /// does here (its pool is judged in spawn, as before). A 2005 auto turret
    /// counts only the turrets standing (a gone one awaiting the list's filter
    /// is no longer one), less the one this throw replaces, so the room is
    /// decided before anything is removed: a throw that would be refused
    /// removes nothing of the thrower's.
    fn turret_room(&mut self, def: DefId, replacing: Option<Ref<Item>>) -> bool {
        if self.defs().turret(def).is_none() {
            return true;
        }
        let Some(standing) = self.w.turrets().map(|states| states.len()) else { return true };
        let freed = replacing.is_some_and(|r| {
            let (store, defs) = (self.w.store(), self.w.definitions());
            store.item.get(r).is_some_and(|i| i.gone != Some(true) && defs.turret(i.def).is_some())
        });
        let pool = match self.w.prepared_item(def) {
            Some(info) => info.pool,
            None => {
                let base = self.item_def(def).base.clone();
                self.defs().pool(&base)
            }
        };
        (standing.saturating_sub(usize::from(freed)) as f64) < pool
    }

    /// The state of a 2005 auto turret, taken out of the world's list.
    fn take_turret(&mut self, r: Ref<Item>) -> Option<TurretState> {
        let states = self.w.turrets()?;
        let at = states.iter().position(|s| s.item == r)?;
        Some(states.remove(at))
    }

    /// A player leaving the battle or changing sides takes his 2005 auto
    /// turrets with him: gone at once, without their blasts, so nothing of
    /// his old side stays to fight for him. The count withdrawn.
    pub fn withdraw_turrets(&mut self, character: Ref<Character>) -> usize {
        let mut count = 0;
        let mut at = 0;
        while let Some(state) = self.w.turrets().and_then(|states| states.get(at).copied()) {
            let his = match state.owner {
                OrdnanceOwner::OwnerSnapshot(o) => self.w.store().owner_snapshot.get(o).and_then(|o| o.character) == Some(character),
                _ => false,
            };
            if his {
                // remove_item takes the state out of the list.
                self.remove_item(state.item);
                count += 1;
            } else {
                at += 1;
            }
        }
        count
    }

    /// Check a turret before replacing the player's previous one. The model
    /// hangs above its origin. Under a low ceiling lower the origin just enough
    /// to clear the head, and never put the dispenser through a wall or floor.
    fn release_position(&mut self, def: DefId, position: Vec3, owner: ItemOwner) -> Option<Vec3> {
        if self.defs().turret(def).is_none() {
            return Some(position);
        }
        let ItemOwner::Unit(unit) = owner else { return Some(position) };
        let p = self.w.store().unit.get(unit)?.position();
        let shoulder = [p.x, position[1], p.z];
        let model = self.w.item_model(def);
        let height = turret_clearance(model.center, model.radius);
        let top = height + model.radius + 0.02;
        // A muzzle almost touching cover may not have room for the model.
        // Try the thrower's side of that cover before refusing the throw.
        for mut at in [position, shoulder] {
            let span = sub(at, shoulder);
            let distance = length(span);
            if distance > 0. && self.w.turret_cast(shoulder, divide(span, distance), distance).is_some() {
                continue;
            }
            if let Some(roof) = self.w.turret_cast(at, UP, top) {
                let lower = top - roof.distance;
                if self.w.turret_cast(at, [0., -1., 0.], lower + 0.02).is_some() {
                    continue;
                }
                at[1] -= lower;
            }
            if self.w.turret_surface(add_scaled(at, UP, height), model.radius).is_none() {
                return Some(at);
            }
        }
        None
    }

    /// dispense: a dispenser's throw; an owner already with
    /// `max_items` of this weapon's items about loses the oldest first.
    #[allow(clippy::too_many_arguments)]
    pub fn dispense(&mut self, weapon: &str, max_items: f64, def: DefId, position: Vec3, velocity: Vec3, yaw: f64, owner: ItemOwner, team: f64) -> Option<Ref<Item>> {
        let key = format!("{weapon}:{}", self.w.owner_key(owner));
        let key = self.strings().intern_str(&key);
        let mut list: Vec<Ref<Item>> = {
            let s = self.s();
            let held = s.items.owned.get(key).cloned().unwrap_or_default();
            held.into_iter().filter(|&r| s.item.get(r).is_some_and(|i| i.gone != Some(true))).collect()
        };
        let replacing = (max_items > 0.0 && list.len() as f64 >= max_items).then(|| list[0]);
        if !self.turret_room(def, replacing) { return None; }
        let position = self.release_position(def, position, owner)?;
        if replacing.is_some() {
            let oldest = list.remove(0);
            self.destroy(oldest);
        }
        let item = self.spawn(def, position, velocity, yaw, owner, team);
        if let Some(r) = item {
            list.push(r);
        }
        self.s().items.owned.set(key, list);
        item
    }

    /// Items.dispense with a lifecycle-prepared identity key and retained
    /// buffers. Keep the old canonical list visible until recursive effects
    /// finish; filter-then-set is observable when the oldest mine explodes.
    #[allow(clippy::too_many_arguments)]
    pub fn dispense_prepared(&mut self, key: crate::store::StrId, work: &mut Vec<Ref<Item>>, spare: &mut Vec<Ref<Item>>,
        most: f64, def: DefId, position: Vec3, velocity: Vec3, yaw: f64, owner: ItemOwner, team: f64) -> Option<Ref<Item>> {
        work.clear();
        {
            let store = self.s();
            if let Some(list) = store.items.owned.get(key) {
                for &item in list { if store.item.get(item).is_some_and(|i| i.gone != Some(true)) { work.push(item); } }
            }
        }
        let replacing = (most > 0.0 && work.len() as f64 >= most).then(|| work[0]);
        if !self.turret_room(def, replacing) { return None; }
        let position = self.release_position(def, position, owner)?;
        if replacing.is_some() { self.destroy(work.remove(0)); }
        let made = self.spawn(def,position,velocity,yaw,owner,team);
        if let Some(item) = made { work.push(item); }
        // Empty native entries retain their Vec as a tombstone. Re-adding
        // that logical key moves it to the end, as a deleted JS Map key does.
        let inactive = !self.w.dispenser_active(key);
        let old = if inactive { self.s().items.owned.remove(key) } else { None };
        let replaced = self.s().items.owned.replace(key,std::mem::take(work));
        *work = match old.or(replaced) { Some(buffer) => buffer, None => std::mem::take(spare) };
        self.w.dispenser_changed(key,false);
        made
    }

    /// dropFor: a soldier's drop at death, one roll down the
    /// class's drop list.
    pub fn drop_for(&mut self, drops: &[Drop], position: Vec3, velocity: Vec3, yaw: f64) -> Option<Ref<Item>> {
        let mut r = self.w.drop_roll();
        for drop in drops {
            r -= drop.probability.or_nullish(0.0);
            if r >= 0.0 {
                continue;
            }
            let def = drop.def?;
            // Thrown out to the soldier's side at 3 m/s, unless he was
            // moving faster than that.
            let speed = js_hypot(&[velocity[0], velocity[1], velocity[2]]);
            let out = if speed > 3.0 { velocity } else { scale([cos(yaw), 0.0, -sin(yaw)], 3.0) };
            return self.spawn(def, position, out, yaw, ItemOwner::Null, 0.0);
        }
        None
    }

    /// trigger_all_prepared: remotely trigger every live mine deployed under a
    /// detonator's owned key (`TriggerAll = 1`), firing `ExplosionTrigger`,
    /// reusing the caller's retained `work` scratch buffer.
    pub fn trigger_all_prepared(&mut self, key: crate::store::StrId, work: &mut Vec<Ref<Item>>) -> usize {
        work.clear();
        {
            let store = self.s();
            if let Some(list) = store.items.owned.get(key) {
                for &r in list {
                    if store.item.get(r).is_some_and(|i| i.mine && i.gone != Some(true)) {
                        work.push(r);
                    }
                }
            }
        }
        let mut count = 0;
        for &r in work.iter() {
            let Some((def, position, owner)) = self
                .s()
                .item
                .get(r)
                .filter(|i| i.gone != Some(true))
                .map(|i| (i.def, i.position, i.owner))
            else {
                continue;
            };
            self.remove_item(r);
            count += 1;
            let trigger = self.item_def(def).explosion_trigger.clone();
            if trigger.is_object() {
                self.w.explode(&trigger, position, owner);
            } else {
                let death = self.item_def(def).explosion_death.clone();
                if death.is_object() {
                    self.w.explode(&death, position, owner);
                }
            }
        }
        work.clear();
        count
    }

    /// destroy: gone without a blast (a mine pops).
    pub fn destroy(&mut self, r: Ref<Item>) {
        if self.item(r).gone == Some(true) {
            return;
        }
        // Gone before its blast, which reaches the mines beside it, whose
        // blasts reach back here: a mine already gone ends the chain.
        let turret = self.take_turret(r);
        self.remove_item(r);
        let (mine, def, position, owner) = {
            let i = self.item(r);
            (i.mine, i.def, i.position, i.owner)
        };
        let death = self.item_def(def).explosion_death.clone();
        if mine && death.truthy() && death.is_object() {
            self.w.explode(&death, position, owner);
        } else if self.defs().turret(def).is_some() {
            self.turret_blows_up(def, position, owner, turret);
        }
    }

    /// remove. A 2005 auto turret's state goes with its item.
    fn remove_item(&mut self, r: Ref<Item>) {
        self.item(r).gone = Some(true);
        self.take_turret(r);
        self.w.item_changed(r,false);
    }

    /// expire: the end of an item's LifeSpan (a time bomb goes off).
    fn expire(&mut self, r: Ref<Item>) {
        if self.item(r).gone == Some(true) {
            return;
        }
        let turret = self.take_turret(r);
        self.remove_item(r);
        let (mine, def, position, owner) = {
            let i = self.item(r);
            (i.mine, i.def, i.position, i.owner)
        };
        let expire = self.item_def(def).explosion_expire.clone();
        if mine && expire.is_object() {
            self.w.explode(&expire, position, owner);
        } else if self.defs().turret(def).is_some() {
            // A turret at the end of its LifeTime goes as it would destroyed.
            self.turret_blows_up(def, position, owner, turret);
        }
    }

    /// hurt: damage to one item (a mine at 0 health pops).
    pub fn hurt(&mut self, r: Ref<Item>, amount: f64) {
        if amount.is_nan() || amount <= 0.0 {
            return;
        }
        let turret = {
            let (store, defs) = (self.w.store(), self.w.definitions());
            store.item.get(r).is_some_and(|i| defs.turret(i.def).is_some())
        };
        {
            let i = self.item(r);
            if i.gone == Some(true) || !(i.mine || turret) || !i.health.is_finite() {
                return;
            }
            i.health = if amount.is_finite() { i.health - amount } else { 0.0 };
        }
        self.w.item_changed(r,false);
        let h = self.item(r).health;
        if h.is_nan() || h <= 0.0 {
            self.destroy(r);
        }
    }

    /// blast: an explosion's damage to the mines lying about.
    #[allow(clippy::neg_cmp_op_on_partial_ord)] // `!(damage > 0)`: NaN included, as the JavaScript tests it
    pub fn blast(&mut self, explosion: DefId, position: Vec3) {
        let mut at = 0;
        while at < self.s().items.items.len() {
            let r = self.s().items.items[at];
            at += 1;
            let (gone, mine, landed, health, def, center, radius) = {
                let i = self.item(r);
                (i.gone, i.mine, i.landed, i.health, i.def, i.position, i.radius)
            };
            let turret = self.defs().turret(def).is_some();
            if gone == Some(true) || !(mine || turret) || !landed || !health.is_finite() {
                continue;
            }
            let distance = blast_distance(position,center,radius);
            let damage = if let Some(damage) = self.w.item_blast_damage(explosion,def,distance) { damage } else {
                let health_type = &self.item_def(def).health_type;
                self.defs().explosion(explosion).damage_at(distance,health_type)
            };
            if !(damage > 0.0) || self.w.blocked(position, center) {
                continue;
            }
            let dead = {
                let i = self.item(r);
                i.health -= damage;
                i.health <= 0.0
            };
            self.w.item_changed(r,false);
            if dead {
                self.destroy(r);
            }
        }
    }

    /// update: each item ages and flies, a mine watches for an
    /// enemy, a power-up for a taker (`targets` of them, the world's), then
    /// the list keeps the items not gone and each dispenser's list its own.
    pub fn items_update(&mut self, dt: f64, targets: usize) {
        let mut at = 0;
        while at < self.s().items.items.len() {
            let r = self.s().items.items[at];
            at += 1;
            let gone = {
                let i = self.item(r);
                if i.gone != Some(true) {
                    i.age += dt;
                    i.life -= dt;
                }
                i.gone == Some(true)
            };
            if gone {
                continue;
            }
            // A carried mine is first put where its hull has taken it, as
            // the 2004 game does, so a time bomb on a moving hull goes off
            // there.
            if self.item(r).carrier.is_some() {
                self.carry(r, dt);
            }
            let (life, y) = {
                let i = self.item(r);
                (i.life, i.position[1])
            };
            if life <= 0.0 || y < FLOOR {
                // A time bomb's timer ran out: it goes off where it lies.
                if life <= 0.0 {
                    self.expire(r);
                } else {
                    self.remove_item(r);
                }
                continue;
            }
            if !self.item(r).landed {
                self.fly(r, dt);
            }
            let def = self.item(r).def;
            if self.item(r).mine {
                self.watch(r, targets);
            } else if self.defs().turret(def).is_some() {
                self.turret(r, dt, targets);
            } else {
                self.offer(r, targets);
            }
        }
        // A turret's state left with its item (remove_item).
        let owned = self.w.owned_item_frames();
        let mut read = 0;
        let mut write = 0;
        while read < self.s().items.items.len() {
            let item = self.s().items.items[read];read += 1;
            if self.s().item.get(item).is_some_and(|i| i.gone != Some(true)) {
                self.s().items.items[write] = item;write += 1;
                self.w.item_changed(item,false);
            } else if owned {
                // The terminal snapshot already went to the event stream;
                // no retired Vec needs to retain a second copy of this row.
                self.w.item_retired(item);
                self.s().item.remove(item);
            } else { self.s().item.retire(item); }
        }
        self.s().items.items.truncate(write);
        let mut index = 0;
        while index < self.s().items.owned.entries.len() {
            let (key,changed,empty) = {
                let store = self.s();
                let (key,list) = &mut store.items.owned.entries[index];
                let before = list.len();
                list.retain(|&r| store.item.get(r).is_some_and(|i| i.gone != Some(true)));
                (*key,before != list.len(),list.is_empty())
            };
            if changed || owned && empty { self.w.dispenser_changed(key,empty); }
            if empty && (!owned || !self.w.retain_empty_dispenser(key)) { self.s().items.owned.entries.remove(index); }
            else { index += 1; }
        }
    }

    /// fly: gravity in two half steps around the move.
    fn fly(&mut self, r: Ref<Item>, dt: f64) {
        let def = self.item(r).def;
        let g = -GRAVITY * self.item_def(def).gravity.or_nullish(1.0);
        let (mine, sinking, previous, position) = {
            let i = self.item(r);
            if i.sinking {
                i.velocity = [0.0, -MINE_SINK, 0.0];
            } else {
                i.velocity[1] += g * 0.5 * dt;
            }
            i.previous = i.position;
            i.position = add_scaled(i.position, i.velocity, dt);
            if !i.sinking {
                i.velocity[1] += g * 0.5 * dt;
            }
            (i.mine, i.sinking, i.previous, i.position)
        };
        if mine && !sinking && self.w.item_water_crossing(previous, position).is_some() {
            let i = self.item(r);
            i.sinking = true;
            i.velocity = [0.0, -MINE_SINK, 0.0];
        }
        self.contact(r);
        self.place(r);
    }

    /// Cast from the last safe position. The world's faces are two-sided:
    /// starting 5 cm behind a 2 cm rebound hits the underside on the way out.
    /// Only the foot can settle, and only on ground a soldier could stand on.
    fn turret_contact(&mut self, r: Ref<Item>, ray: Vec3, travel: f64) {
        use crate::movement::soldier::GROUND_NORMAL;
        let i = self.item(r);
        let (from, radius, height) = (i.previous, i.radius, turret_clearance(i.center, i.radius));
        let foot = self.w.turret_cast(from, ray, travel);
        let head = add_scaled(from, UP, height);
        let limit = foot.map_or(travel, |hit| hit.distance);
        // The visible gun and the foot can be on opposite sides of a ledge.
        // Stop the gun's sphere short of a face even if the foot passes below it.
        if let Some(hit) = self.w.turret_cast(head, ray, limit + radius) {
            let into = -dot(ray, hit.normal);
            if into > 0. {
                let distance = hit.distance - radius / into;
                if distance < limit && hit.normal[1] <= GROUND_NORMAL {
                    self.turret_bounce(r, add_scaled(from, ray, js_max(distance, 0.)), hit.normal);
                    return;
                }
            }
        }
        // At a glancing contact the centre ray can miss. Rebound away
        // from the nearest surface so gravity can slide the gun past it.
        let end = add_scaled(head, ray, limit);
        if let Some(closest) = self.w.turret_surface(end, radius) {
            let away = sub(end, closest);
            let normal = if length_sq(away) > 1e-12 { normalize(away) } else { scale(ray, -1.) };
            self.turret_bounce(r, from, normal);
            return;
        }
        let Some(hit) = foot else { return };
        let hull = hit.body.and_then(|body| self.w.hull_of(body));
        let i = self.item(r);
        let speed = -dot(i.velocity, hit.normal);
        if hull.is_none() && hit.normal[1] > GROUND_NORMAL && (0.0..HARD).contains(&speed) {
            i.position = hit.point;
            settle(i, UP);
        } else {
            self.turret_bounce(r, hit.point, hit.normal);
        }
    }

    fn turret_bounce(&mut self, r: Ref<Item>, point: Vec3, normal: Vec3) {
        // Near the apex the last half-step of gravity can already have
        // reversed the velocity. Keep the contact even without a rebound.
        if !self.bounce_off_body(r, point, normal) {
            self.item(r).position = point;
        }
    }

    /// contact: what the item meets between where it was and where
    /// it is.
    fn contact(&mut self, r: Ref<Item>) {
        let (position, previous, def, mine, owner, young) = {
            let i = self.item(r);
            (i.position, i.previous, i.def, i.mine, i.owner, i.life.is_finite() && i.age < 0.5)
        };
        let ray = sub(position, previous);
        let length = crate::ordnance::math::length(ray);
        if length < 1e-6 {
            return;
        }
        let ray = divide(ray, length);
        if self.defs().turret(def).is_some() {
            self.turret_contact(r, ray, length);
            return;
        }
        let start = add_scaled(previous, ray, -0.05);
        let hit = self.w.item_cast(start, ray, length + 0.1);
        // A mine meets soldiers and droids too, team mates included, and
        // bounces off them rather than sticking, as the 2004 game's do. Its
        // thrower is left out only for the first 0.5 s of an item with a
        // LifeSpan (a time bomb); a land mine meets him too, but not while it
        // is still inside him as the step starts (leaving his hand). A body
        // the mine is moving away from does not turn it; one it starts
        // inside of and moves into (a team mate point blank) does. A raised
        // droideka shield does not stop a mine: in the 2004 game a mine in
        // flight passes its bubble to the body behind it.
        if mine {
            let left_out = match owner {
                ItemOwner::Unit(unit) if young => OrdnanceOwner::Unit(unit),
                ItemOwner::Player if young => OrdnanceOwner::Player,
                _ => OrdnanceOwner::Null,
            };
            let mut met = self.w.raycast_units(start, ray, length + 0.1, left_out, None, None, None, false);
            if let (Some(body), ItemOwner::Unit(thrower)) = (&met, owner) {
                if body.distance <= 0.0 && body.unit == thrower {
                    met = self.w.raycast_units(start, ray, length + 0.1, OrdnanceOwner::Unit(thrower), None, None, None, false);
                }
            }
            if let Some(body) = met {
                if hit.as_ref().is_none_or(|h| body.distance < h.distance) && self.bounce_off_body(r, body.point, body.normal) {
                    return;
                }
            }
        }
        let Some(hit) = hit else { return };
        let n = hit.normal;
        // The hull it met, if it met one. A ridden animal is met as a living
        // body: a mine bounces off it.
        let hull = hit.body.and_then(|body| self.w.hull_of(body));
        if mine && hull.is_some_and(|hull| self.w.creature(hull)) {
            self.bounce_off_body(r, hit.point, n);
            return;
        }
        // And that hull's frame, if it can be undone.
        let hull = hull.and_then(|hull| self.s().vehicle.get(hull).map(|v| (hull, v.target_generation, v.matrix)))
            .filter(|&(_, _, matrix)| three::Matrix4 { elements: matrix }.determinant() != 0.0);
        let (rebound, friction) = {
            let d = self.item_def(def);
            (d.rebound.or_nullish(0.3), d.friction.or_nullish(0.5))
        };
        let i = self.item(r);
        let v = i.velocity;
        let d = dot(v, n);
        if d >= 0.0 {
            return;
        }
        if i.mine {
            // Stuck, upright on the surface (resting on it, the port's choice).
            i.position = add_scaled(hit.point, n, i.radius * 0.3);
            settle(i, n);
            // On a hull it rides along, held where it stuck in the hull's
            // frame, as the 2004 game's mines do.
            if let Some((carrier, life, matrix)) = hull {
                let mut inverse = three::Matrix4 { elements: matrix };
                inverse.invert();
                let forward = [sin(i.yaw), 0.0, cos(i.yaw)];
                i.carrier = Some(carrier);
                i.carrier_life = life;
                i.carried = transform_point(&inverse, i.position);
                i.carried_up = transform_direction(&inverse, i.up);
                i.carried_forward = transform_direction(&inverse, forward);
            }
            return;
        }
        if d > -HARD {
            i.position = hit.point;
            settle(i, n);
            return;
        }
        rebound_off(i, hit.point, n, d, rebound, friction);
    }

    /// bounce_off_body: off a body, by the item's Rebound and Friction; one moving
    /// away from the body's surface goes on as it was (false).
    fn bounce_off_body(&mut self, r: Ref<Item>, point: Vec3, n: Vec3) -> bool {
        let def = self.item(r).def;
        let (rebound, friction) = {
            let d = self.item_def(def);
            (d.rebound.or_nullish(0.3), d.friction.or_nullish(0.5))
        };
        let i = self.item(r);
        let d = dot(i.velocity, n);
        if d < 0.0 {
            rebound_off(i, point, n, d, rebound, friction);
        }
        d < 0.0
    }

    /// carry: a mine stuck to a hull goes where the hull has taken the
    /// place it stuck to, turned with it, still at rest on it (no velocity of
    /// its own); the tick the hull dies or is gone (cleared away, or another
    /// life of its slot) it falls from there, moving as the hull carried it
    /// over the last step.
    fn carry(&mut self, r: Ref<Item>, dt: f64) {
        let (carrier, life) = {
            let i = self.item(r);
            (i.carrier, i.carrier_life)
        };
        let frame = carrier.and_then(|hull| self.s().vehicle.get(hull))
            .filter(|v| v.alive && v.target_generation == life)
            .map(|v| v.matrix);
        let i = self.item(r);
        let Some(matrix) = frame else {
            i.carrier = None;
            i.landed = false;
            if dt > 0.0 {
                i.velocity = divide(sub(i.position, i.previous), dt);
            }
            return;
        };
        let m = three::Matrix4 { elements: matrix };
        let forward = transform_direction(&m, i.carried_forward);
        i.previous = i.position;
        i.position = transform_point(&m, i.carried);
        i.up = transform_direction(&m, i.carried_up);
        i.yaw = v8math::atan2(forward[0], forward[2]);
        self.place(r);
    }

    /// place: the model upright on its surface, facing its way.
    fn place(&mut self, r: Ref<Item>) {
        let i = self.item(r);
        if i.turn.is_none() {
            return;
        }
        let up = i.up;
        let mut forward = [sin(i.yaw), 0.0, cos(i.yaw)];
        forward = add_scaled(forward, up, -dot(forward, up));
        if length_sq(forward) < 1e-8 {
            forward = add_scaled([0.0, 0.0, 1.0], up, -up[2]);
        }
        let forward = normalize(forward);
        let right = normalize(cross(up, forward));
        i.turn = Some(from_basis(right, up, forward));
    }

    /// A turret destroyed or at the end of its life: gone, with its
    /// explosion (ExplosionName) where it stood, its thrower's as he was when
    /// he threw it (its state's frozen owner): not his later side or body.
    fn turret_blows_up(&mut self, def: DefId, position: Vec3, owner: ItemOwner, state: Option<TurretState>) {
        let blast = self.item_def(def).explosion_trigger.clone();
        if !(blast.truthy() && blast.is_object()) {
            return;
        }
        match state {
            Some(state) => self.w.explosion(&blast, position, state.owner),
            None => self.w.explode(&blast, position, owner),
        }
    }

    /// A 2005 auto turret on the ground: its head turns to the nearest enemy
    /// in reach (MinRange to MaxRange of its gun) and in sight, at its turn
    /// and pitch rates; aimed, it fires a salvo (SalvoCount rounds,
    /// SalvoDelay apart), and the next may start ShotDelay after. A salvo
    /// begun is finished. Its rounds are its thrower's.
    fn turret(&mut self, r: Ref<Item>, dt: f64, targets: usize) {
        let (def, landed, position, up, yaw, team, center, radius) = {
            let i = self.item(r);
            (i.def, i.landed, i.position, i.up, i.yaw, i.team, i.center, i.radius)
        };
        let Some(t) = self.defs().turret(def).cloned() else { return };
        if !landed {
            return;
        }
        // Its state was made as it was thrown (spawn).
        let Some(mut state) = self.w.turrets().and_then(|states| states.iter().find(|s| s.item == r).copied()) else { return };
        // The gun stands at the model's middle height, over its feet.
        let height = if t.muzzle_height.is_finite() { t.muzzle_height } else { center.map_or(radius, |c| c[1] + radius * 0.5) };
        let muzzle = add_scaled(position, up, height);
        // The nearest enemy in reach and in sight. Sight is tested nearest
        // first, at most TURRET_SIGHTS times a look; a turret with nobody in
        // its sights looks again TURRET_LOOK later, one with a target every tick.
        let mut best: Option<(f64, Vec3)> = None;
        state.look -= dt;
        if state.engaged || state.look <= 0.0 {
            let mut refused: Option<(f64, usize)> = None;
            for _ in 0..TURRET_SIGHTS {
                let mut near: Option<(f64, usize, Vec3)> = None;
                for index in 0..targets {
                    let target = self.w.watch(index, team);
                    // An enemy only (a NaN relation is no enemy).
                    if target.relation.is_nan() || target.relation >= 0.0 {
                        continue;
                    }
                    let hull = self.w.watched_hull(index).is_some();
                    if (hull && !t.vehicle) || (!hull && !(t.person || t.droid)) {
                        continue;
                    }
                    let gap = distance_to(target.center, muzzle);
                    if gap < t.min_range || gap > t.max_range || near.is_some_and(|(g, _, _)| g <= gap) {
                        continue;
                    }
                    // Past the ones already found out of sight (nearer, or as near and listed earlier).
                    if refused.is_some_and(|(g, i)| gap < g || (gap == g && index <= i)) {
                        continue;
                    }
                    near = Some((gap, index, target.center));
                }
                let Some((gap, index, center)) = near else { break };
                if self.w.blocked(muzzle, center) {
                    refused = Some((gap, index));
                    continue;
                }
                best = Some((gap, center));
                break;
            }
            state.engaged = best.is_some();
            if state.look <= 0.0 {
                state.look = TURRET_LOOK;
            }
        }
        let mut heading = yaw;
        let mut aimed = false;
        if let Some((_, at)) = best {
            let to = sub(at, muzzle);
            let want_yaw = v8math::atan2(to[0], to[2]);
            let want_pitch = v8math::atan2(to[1], js_hypot(&[to[0], to[2]]));
            let pitch_goal = clamp(want_pitch, t.pitch_min, t.pitch_max);
            let turn = wrap_angle(want_yaw - yaw);
            let step = t.turn_speed * dt;
            heading = wrap_angle(yaw + clamp(turn, -step, step));
            let lift = t.pitch_speed * dt;
            state.pitch += clamp(pitch_goal - state.pitch, -lift, lift);
            aimed = wrap_angle(want_yaw - heading).abs() < TURRET_AIMED && (pitch_goal - state.pitch).abs() < TURRET_AIMED;
        }
        if state.salvo > 0.0 {
            state.salvo_wait -= dt;
        } else {
            state.cooldown -= dt;
            if aimed && state.cooldown <= 0.0 {
                state.salvo = t.salvo_count;
                state.salvo_wait = 0.0;
                state.cooldown = t.shot_delay;
            }
        }
        while state.salvo > 0.0 && state.salvo_wait <= 1e-9 {
            let stray = v8math::max(t.spread_max, t.spread_min) * std::f64::consts::PI / 180.0;
            let aim_yaw = heading + stray * turret_stray(r, state.shots, 0);
            let aim_pitch = state.pitch + stray * turret_stray(r, state.shots, 1);
            let direction = [sin(aim_yaw) * cos(aim_pitch), sin(aim_pitch), cos(aim_yaw) * cos(aim_pitch)];
            let from = add_scaled(muzzle, direction, radius * 0.5);
            self.fire_round(t.ordnance, from, direction, state.owner, None, None, BeamSource::Null, 0.0, None, None);
            state.salvo -= 1.0;
            state.shots = state.shots.wrapping_add(1);
            state.salvo_wait += t.salvo_delay;
            if t.salvo_delay <= 0.0 && state.salvo > 0.0 {
                // Rounds of no delay leave together, but each has its own stray.
                state.salvo_wait = 0.0;
            }
        }
        if let Some(states) = self.w.turrets() {
            if let Some(s) = states.iter_mut().find(|s| s.item == r) {
                *s = state;
            }
        }
        if heading != yaw {
            self.item(r).yaw = heading;
            self.place(r);
            self.w.item_changed(r, false);
        }
    }

    /// The nearest 2005 auto turret a round going from `start` along
    /// `direction` meets within `far` (its model's sphere about its middle);
    /// one it starts inside (its own) is passed.
    /// Only the turrets standing are walked (the world's turret list, in the
    /// order they were thrown): none out, no work.
    pub(crate) fn turret_struck(&mut self, start: Vec3, direction: Vec3, far: f64) -> Option<(Ref<Item>, f64)> {
        let mut best: Option<(Ref<Item>, f64)> = None;
        let mut index = 0;
        while let Some(r) = self.w.turrets().and_then(|states| states.get(index).map(|s| s.item)) {
            index += 1;
            let Some(at) = self.w.store().item.get(r).and_then(|i| turret_entry(i, start, direction)) else { continue };
            if at > far || best.is_some_and(|(_, near)| near <= at) {
                continue;
            }
            best = Some((r, at));
        }
        best
    }

    /// Every standing 2005 auto turret a piercing ray from `start` along
    /// `direction` meets within `far`, in the standing list's order.
    pub(crate) fn turrets_pierced(&mut self, start: Vec3, direction: Vec3, far: f64, out: &mut [Option<Ref<Item>>]) -> usize {
        let mut count = 0;
        let mut index = 0;
        while let Some(r) = self.w.turrets().and_then(|states| states.get(index).map(|s| s.item)) {
            index += 1;
            if count < out.len()
                && self.w.store().item.get(r).and_then(|i| turret_entry(i, start, direction)).is_some_and(|at| at <= far)
            {
                out[count] = Some(r);
                count += 1;
            }
        }
        count
    }

    /// watch: a mine, set off by an enemy near enough and no longer
    /// closing in, unless a friend is near. A mine whose class says so
    /// (`TriggerContact`) is set off by an enemy touching it too, still
    /// closing or not and whoever else is near. An enemy whose class sets off
    /// no mines (a 2005 engineer) does neither; as a friend he still holds one.
    fn watch(&mut self, r: Ref<Item>, targets: usize) {
        let (landed, def, team, position, owner) = {
            let i = self.item(r);
            (i.landed, i.def, i.team, i.position, i.owner)
        };
        let (trigger, trigger_radius, suppress_radius, contact) = {
            let d = self.item_def(def);
            (d.explosion_trigger.clone(), d.trigger_radius.clone(), d.suppress_radius.clone(), d.trigger_contact.num().abs() >= 1.0)
        };
        let watches = trigger_radius.positive();
        if !landed || !trigger.truthy() || !(watches || contact) {
            return;
        }
        // Set off (watched or touched), held by a friend near, touched.
        let (mut fire, mut held, mut touched) = (false, false, false);
        for index in 0..targets {
            let target = self.w.watch(index, team);
            if target.relation == 0.0 {
                continue;
            }
            let toward = sub(target.center, position);
            let gap = length_sq(toward);
            if target.relation > 0.0 {
                // (x) ** 2: V8's pow is x * x for an exponent of 2.
                let reach = suppress_radius.num() + target.radius;
                if suppress_radius.positive() && gap < reach * reach {
                    held = true;
                }
                continue;
            }
            if target.immune {
                continue;
            }
            let reach = trigger_radius.num() + target.radius;
            if watches && gap < reach * reach && dot(target.velocity, toward) >= 0.0 {
                fire = true;
            }
            touched |= contact && self.touched_by(r, index, target);
        }
        // The other stuck mines are about too, as in the 2004 game: an
        // enemy's within reach of its own sphere sets this one off (it stands
        // still, so it is never closing in), a friend's within SuppressRadius
        // holds it.
        for at in 0..self.s().items.items.len() {
            let other = self.s().items.items[at];
            if other == r {
                continue;
            }
            let (stuck, other_team, centre, radius) = {
                let i = self.item(other);
                (i.mine && i.landed && i.gone != Some(true), i.team, i.position, i.radius)
            };
            if !stuck {
                continue;
            }
            let relation = self.w.teams(other_team, team);
            let gap = length_sq(sub(centre, position));
            if relation > 0.0 {
                let reach = suppress_radius.num() + radius;
                if suppress_radius.positive() && gap < reach * reach {
                    held = true;
                }
            } else if watches && relation < 0.0 {
                let reach = trigger_radius.num() + radius;
                if gap < reach * reach {
                    fire = true;
                }
            }
        }
        if !touched && (held || !fire) {
            return;
        }
        if trigger.is_object() {
            self.w.explode(&trigger, position, owner);
        }
        self.remove_item(r);
    }

    /// touched_by: whether target `index` touches a landed mine: a soldier's
    /// or a droid's main body, or a hull's own surface, within the mine's
    /// sphere. The hull it is stuck to never does, however that hull moves.
    fn touched_by(&mut self, r: Ref<Item>, index: usize, target: Watched) -> bool {
        let (c, radius, carrier) = {
            let i = self.item(r);
            (middle_of(i), i.radius, i.carrier)
        };
        let toward = sub(target.center, c);
        let gap = length_sq(toward);
        let reach = radius + target.radius;
        // NaN is no touch.
        if gap.is_nan() || gap >= reach * reach {
            return false;
        }
        let Some(hull) = self.w.watched_hull(index) else {
            let feet = self.w.standing(index);
            let body = self.w.taker_body(index);
            return touches(c, radius, feet, body);
        };
        if carrier == Some(hull) {
            return false;
        }
        if gap < 1e-12 {
            return true;
        }
        let hit = self.w.item_cast(c, divide(toward, gap.sqrt()), radius);
        hit.and_then(|hit| hit.body).and_then(|body| self.w.hull_of(body)) == Some(hull)
    }

    /// offer: a power-up, taken by the first soldier touching it
    /// that gets something. Its sphere touches his main body, as in the 2004
    /// game's collision pass: the body his collision holds off a wall still
    /// reaches an item lying at that wall.
    fn offer(&mut self, r: Ref<Item>, targets: usize) {
        let (landed, age, c, position, radius, def) = {
            let i = self.item(r);
            (i.landed, i.age, middle_of(i), i.position, i.radius, i.def)
        };
        if !landed && age <= PICKUP_DELAY {
            return;
        }
        for index in 0..targets {
            let p = self.w.standing(index);
            let body = self.w.taker_body(index);
            if !touches(c, radius, p, body) {
                continue;
            }
            if self.w.give(index, def) {
                self.w.pickup(def, position);
                self.remove_item(r);
                return;
            }
        }
    }
}

/// The bounce off a surface with normal `n` met at `d` (the velocity along
/// `n`, below 0): the part into it gone, then Friction times it times
/// (1 + Rebound) of the rest, and back out at Rebound times it.
fn rebound_off(i: &mut Item, point: Vec3, n: Vec3, d: f64, rebound: f64, friction: f64) {
    i.position = add_scaled(point, n, 0.02);
    let mut v = add_scaled(i.velocity, n, -d);
    let along = crate::ordnance::math::length(v);
    if along > 1e-6 {
        v = scale(v, 1.0 - js_min((friction * -d * (1.0 + rebound)) / along, 1.0));
    }
    i.velocity = add_scaled(v, n, rebound * -d);
}

/// A point and a direction by a matrix (three.js applyMatrix4 and
/// transformDirection).
fn transform_point(m: &three::Matrix4, p: Vec3) -> Vec3 {
    let mut v = three::Vector3::new(p[0], p[1], p[2]);
    v.apply_matrix4(m);
    [v.x, v.y, v.z]
}
fn transform_direction(m: &three::Matrix4, d: Vec3) -> Vec3 {
    let mut v = three::Vector3::new(d[0], d[1], d[2]);
    v.transform_direction(m);
    [v.x, v.y, v.z]
}

/// settle: landed, upright on what it touches.
fn settle(i: &mut Item, normal: Vec3) {
    i.landed = true;
    i.sinking = false;
    i.velocity = [0.0, 0.0, 0.0];
    i.up = normal;
}

#[cfg(test)]
mod tests {
    //! Items against a stand-in world: a floor at y = 0, a hull's deck at
    //! y = 1 over 3 <= x <= 6 (while the hull has not moved; the hull a ridden
    //! animal or not), and one soldier standing as a sphere of radius 0.9 about
    //! (2, 0.9, 0), whom the units' cast leaves out when he is the owner.
    use super::*;
    use crate::ordnance::defs::Defs;
    use crate::store::{Nullable, RefSet, StrId, Strings};

    const MINE: DefId = DefId(0);
    const TIME_BOMB: DefId = DefId(1);
    const POWERUP: DefId = DefId(2);
    const LANDMINE: DefId = DefId(3);
    const CONTACT_MINE: DefId = DefId(4);

    struct Stand {
        store: Store,
        strings: Strings,
        defs: Defs,
        soldier: Option<Ref<Unit>>,
        deck: Option<(Ref<Body>, Ref<Vehicle>)>,
        creature: bool,
        // Whether the class of what a mine watches sets off no mines.
        immune: bool,
        // The one thing a mine watches.
        target: Option<Watch>,
        explosions: Vec<(Field, Vec3)>,
        // Auto turrets: their states, the owners their blasts were set off
        // as, the sight lines tested, and whether a wall hides every target.
        turrets: Vec<TurretState>,
        blasts: Vec<OrdnanceOwner>,
        sights: usize,
        walled: bool,
        // A wall standing on the floor, its face at this x and solid beyond
        // it; the one taker a power-up is offered to (his feet and his
        // body), and what he took.
        wall: Option<f64>,
        // The deck's hull has a side here, seen from lower x.
        flank: Option<f64>,
        taker: Option<(Vec3, [f64; 3])>,
        taken: Vec<DefId>,
    }

    /// What the stand-in's mine watches, measured as F3 measures it.
    enum Watch {
        /// The deck's hull: its blast sphere from its model's sphere and its
        /// springs (the admission's hull_sphere), turned with its matrix.
        Hull { relation: f64, sphere: &'static str, springs: &'static str, velocity: Vec3 },
        /// The soldier, by his stance (F3's unit_sphere).
        Soldier { relation: f64, velocity: Vec3 },
    }

    impl World for Stand {
        fn store(&self) -> &Store { &self.store }
        fn store_mut(&mut self) -> &mut Store { &mut self.store }
        fn strings_mut(&mut self) -> &mut Strings { &mut self.strings }
        fn definitions(&self) -> &Defs { &self.defs }
        fn item_cast(&mut self, origin: Vec3, direction: Vec3, far: f64) -> Option<Hit> {
            let mut best: Option<Hit> = None;
            let mut plane = |height: f64, body: Option<Ref<Body>>, within: &dyn Fn(Vec3) -> bool| {
                if direction[1] >= 0.0 { return; }
                let distance = (height - origin[1]) / direction[1];
                let point = add_scaled(origin, direction, distance);
                if distance >= 0.0 && distance <= far && within(point) && best.as_ref().is_none_or(|b| distance < b.distance) {
                    best = Some(Hit { distance, point, normal: UP, terrain: body.is_none(), body });
                }
            };
            plane(0.0, None, &|_| true);
            if let Some((body, hull)) = self.deck {
                if self.store.vehicle.get(hull).is_some_and(|v| v.alive && v.matrix[12] == 0.0) {
                    plane(1.0, Some(body), &|p| (3.0..=6.0).contains(&p[0]));
                }
            }
            for (face, body) in [(self.wall, None), (self.flank, self.deck.map(|(body, _)| body))] {
                let Some(face) = face.filter(|_| direction[0] > 0.0) else { continue };
                let distance = (face - origin[0]) / direction[0];
                let point = add_scaled(origin, direction, distance);
                if distance >= 0.0 && distance <= far && point[1] >= 0.0 && best.as_ref().is_none_or(|b| distance < b.distance) {
                    best = Some(Hit { distance, point, normal: [-1.0, 0.0, 0.0], terrain: false, body });
                }
            }
            best
        }
        fn hull_of(&mut self, body: Ref<Body>) -> Option<Ref<Vehicle>> {
            self.deck.filter(|&(b, _)| b == body).map(|(_, hull)| hull)
        }
        fn creature(&mut self, _hull: Ref<Vehicle>) -> bool { self.creature }
        fn raycast_units(&mut self, origin: Vec3, direction: Vec3, far: f64, owner: OrdnanceOwner, _history_tick: Option<f64>, _ignore_body: Option<Ref<Body>>, _mount: Option<Ref<Vehicle>>, _bubbles: bool) -> Option<UnitHit> {
            let unit = self.soldier?;
            if owner == OrdnanceOwner::Unit(unit) { return None; }
            // The ray against the sphere about (2, 0.9, 0), met at once from
            // inside, as the units' cast does.
            let to = sub([2.0, 0.9, 0.0], origin);
            let c = dot(to, to) - 0.81;
            let b = dot(to, direction);
            let distance = if c <= 0.0 { 0.0 } else if b < 0.0 || b * b < c { return None } else { b - (b * b - c).sqrt() };
            if distance > far { return None; }
            let point = add_scaled(origin, direction, distance);
            Some(UnitHit { unit, distance, point, normal: normalize(sub(point, [2.0, 0.9, 0.0])), part: Nullable::Null })
        }
        fn item_model(&mut self, _def: DefId) -> ItemModel { ItemModel { mesh: true, radius: 0.2, center: None } }
        fn owner_key(&mut self, _owner: ItemOwner) -> String { "thrower".into() }
        fn item_water_crossing(&mut self, _from: Vec3, _to: Vec3) -> Option<Vec3> { None }
        fn cast(&mut self, _origin: Vec3, _direction: Vec3, _far: f64, _out: Out, _ignore_body: Nullable<Ref<Body>>, _static_only: Option<bool>) -> Option<Hit> { unimplemented!() }
        fn cast_moving(&mut self, _origin: Vec3, _direction: Vec3, _far: f64, _out: Out, _ignore_body: Nullable<Ref<Body>>) -> Option<Hit> { unimplemented!() }
        fn rider_mount(&mut self, _body: Nullable<Ref<Body>>) -> Option<RiderMount> { unimplemented!() }
        fn fat_query(&mut self, _center: Vec3, _radius: f64, _owner: OrdnanceOwner, _struck: &RefSet<Unit>, _ignore_body: Option<Ref<Body>>) -> Option<Vec<Ref<Unit>>> { unimplemented!() }
        fn unit_sphere(&mut self, _unit: Ref<Unit>) -> Option<(Vec3, f64)> { unimplemented!() }
        fn is_droid(&mut self, _unit: Ref<Unit>) -> bool { unimplemented!() }
        fn gone(&mut self, _x: BeamSource) -> bool { unimplemented!() }
        fn beam_local_origin(&mut self, _source: BeamSource, _origin: Vec3) -> Option<Vec3> { unimplemented!() }
        fn beam_pose(&mut self, _source: BeamSource, _local_origin: Vec3, _position: &mut Vec3, _direction: &mut Vec3) { unimplemented!() }
        fn shot_tick(&mut self, _owner: OrdnanceOwner, _channel: f64) -> Nullable<f64> { unimplemented!() }
        fn history_tick(&mut self) -> f64 { unimplemented!() }
        fn shooter(&mut self, _owner: OrdnanceOwner, _channel: f64) -> Shooter { unimplemented!() }
        fn missile_target(&mut self, _target_id: f64, _target_generation: f64, _position: Vec3, _heading: Vec3) -> Option<Vec3> { unimplemented!() }
        fn navigate_missile(&mut self, _position: Vec3, _velocity: &mut Vec3, _flight_class: Option<StrId>, _target_id: f64, _target_generation: f64, _dt: f64) -> f64 { unimplemented!() }
        fn water_crossing(&mut self, _from: Vec3, _to: Vec3) -> Option<Vec3> { unimplemented!() }
        fn waver(&mut self) -> f64 { unimplemented!() }
        fn spin(&mut self) -> f64 { unimplemented!() }
        fn explosion(&mut self, def: &Field, position: Vec3, owner: OrdnanceOwner) {
            self.explosions.push((def.clone(), position));
            self.blasts.push(owner);
        }
        fn turrets(&mut self) -> Option<&mut Vec<TurretState>> { Some(&mut self.turrets) }
        // The server's: the thrower captured whole as the turret leaves his hand.
        fn turret_owner(&mut self, owner: ItemOwner) -> OrdnanceOwner {
            let ItemOwner::Unit(r) = owner else { return OrdnanceOwner::Null };
            let key = F3UnitKey::of(r, self.store.unit.get(r).expect("the thrower"));
            OrdnanceOwner::OwnerSnapshot(crate::combat::owners::capture(&mut self.store, &key).expect("a live thrower"))
        }
        fn hit(&mut self, _body: Ref<Body>, _def: DefArg, _owner: OrdnanceOwner, _direction: Vec3, _point: Vec3) { unimplemented!() }
        fn hit_unit(&mut self, _unit: Ref<Unit>, _def: DefArg, _point: Point, _owner: OrdnanceOwner, _part: Nullable<HitPart>, _direction: Vec3) { unimplemented!() }
        fn projectile(&mut self, _shot: Shot, _kind: ShotKind) { unimplemented!() }
        fn launch(&mut self, _bolt: Ref<Bolt>, _tick: Nullable<f64>) { unimplemented!() }
        fn impact(&mut self, _shot: Shot, _info: &ImpactInfo) { unimplemented!() }
        fn grenade_contact(&mut self, _grenade: Ref<Grenade>) { unimplemented!() }
        fn bounce(&mut self, _def: DefId, _position: Vec3, _speed: f64) { unimplemented!() }
        fn blocked(&mut self, _position: Vec3, _target: Vec3) -> bool {
            self.sights += 1;
            self.walled
        }
        fn drop_roll(&mut self) -> f64 { unimplemented!() }
        fn explode(&mut self, def: &Field, position: Vec3, _owner: ItemOwner) {
            self.explosions.push((def.clone(), position));
        }
        fn watch(&mut self, _index: usize, _team: f64) -> Watched {
            match self.target.as_ref().expect("a watched target") {
                Watch::Hull { relation, sphere, springs, velocity } => {
                    let parse = |text: &str| bfe_content::json::parse(text).expect("synthetic JSON");
                    let (sphere, springs) = (parse(sphere), parse(springs));
                    let (center, radius) = crate::world::admit::rows::battle::bindings::hull_sphere(
                        sphere.as_array().unwrap(), springs.as_array().unwrap());
                    let (_, hull) = self.deck.expect("the watched hull");
                    let mut matrix = three::Matrix4::default();
                    matrix.elements = self.store.vehicle.get(hull).unwrap().matrix;
                    let mut center = three::Vector3::new(center[0], center[1], center[2]);
                    center.apply_matrix4(&matrix);
                    Watched { relation: *relation, immune: self.immune, center: [center.x, center.y, center.z], radius, velocity: *velocity }
                }
                Watch::Soldier { relation, velocity } => {
                    let unit = self.store.unit.get(self.soldier.expect("the watched soldier")).unwrap();
                    let (center, radius) = crate::units::f3_items::unit_sphere(unit, None);
                    Watched { relation: *relation, immune: self.immune, center, radius, velocity: *velocity }
                }
            }
        }
        fn watched_hull(&mut self, _index: usize) -> Option<Ref<Vehicle>> {
            self.deck.filter(|_| matches!(self.target, Some(Watch::Hull { .. }))).map(|(_, hull)| hull)
        }
        fn standing(&mut self, _index: usize) -> Vec3 { self.taker.expect("a taker").0 }
        fn taker_body(&mut self, _index: usize) -> [f64; 3] { self.taker.expect("a taker").1 }
        fn give(&mut self, _index: usize, _def: DefId) -> bool { true }
        fn pickup(&mut self, def: DefId, _position: Vec3) { self.taken.push(def); }
    }

    fn stand(soldier: bool, deck: bool) -> Stand {
        let mut store = Store::default();
        let soldier = soldier.then(|| store.unit.insert(Unit::default()));
        let deck = deck.then(|| {
            let body = Ref::<Body>::new(7, 1);
            let mut identity = [0.0; 16];
            for i in [0, 5, 10, 15] { identity[i] = 1.0; }
            let hull = store.vehicle.insert(Vehicle { body, matrix: identity, target_generation: 1.0, alive: true, ..Default::default() });
            (body, hull)
        });
        let num = |x: f64| Field::Num(x);
        let item = |base: &str, life_span: Field| ItemDef {
            base: Field::Str(base.into()), gravity: num(1.0), rebound: num(0.0), friction: num(1.0),
            life_span, max_health: num(200.0), health_type: Field::Undefined,
            explosion_death: Field::Undefined, explosion_trigger: Field::Undefined, explosion_expire: Field::Undefined,
            trigger_radius: Field::Undefined, suppress_radius: Field::Undefined, trigger_contact: Field::Undefined, gifts: Default::default(),
        };
        let mut landmine = item("mine", Field::Undefined);
        landmine.trigger_radius = num(1.0);
        landmine.explosion_trigger = num(1.0);
        // A timed contact mine (a 2005 seismic charge's numbers): a 3 m watch, a 10 s life, and a touch sets it off.
        let mut contact_mine = item("mine", num(10.0));
        contact_mine.trigger_radius = num(3.0);
        contact_mine.trigger_contact = num(1.0);
        contact_mine.explosion_trigger = num(1.0);
        let defs = Defs { item: vec![item("mine", Field::Undefined), item("mine", num(5.0)), item("powerupitem", num(30.0)), landmine, contact_mine], ..Default::default() };
        Stand { store, strings: Strings::default(), defs, soldier, deck, creature: false, immune: false, target: None, explosions: Vec::new(),
            turrets: Vec::new(), blasts: Vec::new(), sights: 0, walled: false, wall: None, flank: None, taker: None, taken: Vec::new() }
    }

    /// An item of `def` thrown by `owner` from `from` at `velocity`, flown
    /// for two seconds.
    fn throw_as(w: &mut Stand, def: DefId, owner: ItemOwner, from: Vec3, velocity: Vec3) -> Ref<Item> {
        let mut cx = Cx::new(w);
        let item = cx.spawn(def, from, velocity, 0.0, owner, 1.0).expect("room for an item");
        for _ in 0..120 { cx.items_update(1.0 / 60.0, 0); }
        item
    }
    fn throw(w: &mut Stand, from: Vec3, velocity: Vec3) -> Ref<Item> { throw_as(w, MINE, ItemOwner::Null, from, velocity) }
    fn at(w: &Stand, item: Ref<Item>) -> &Item { w.store.item.get(item).unwrap() }

    #[test]
    fn a_mine_bounces_off_a_soldier() {
        // Thrown level at 4 m/s from 1.5 m up, it would land 2.2 m away,
        // beyond the soldier; it meets him at 1.1 m and drops at his feet.
        let mut w = stand(false, false);
        let mine = throw(&mut w, [0.0, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, mine).position[0] > 2.1 && at(&w, mine).position[0] < 2.3, "{:?}", at(&w, mine).position);
        let mut w = stand(true, false);
        let mine = throw(&mut w, [0.0, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, mine).landed && at(&w, mine).position[0] > 1.0 && at(&w, mine).position[0] < 1.2, "{:?}", at(&w, mine).position);
        // Thrown from inside its thrower's body, it leaves him, even heading
        // down and on through his middle.
        let mut w = stand(true, false);
        let thrower = ItemOwner::Unit(w.soldier.unwrap());
        let mine = throw_as(&mut w, MINE, thrower, [2.1, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, mine).position[0] > 4.2 && at(&w, mine).position[0] < 4.4, "{:?}", at(&w, mine).position);
        let mut w = stand(true, false);
        let thrower = ItemOwner::Unit(w.soldier.unwrap());
        let mine = throw_as(&mut w, MINE, thrower, [1.6, 1.5, 0.0], [4.0, -1.0, 0.0]);
        assert!(at(&w, mine).landed && at(&w, mine).position[0] > 3.0, "{:?}", at(&w, mine).position);
        // Thrown point blank into a team mate (someone else's mine starting
        // inside him): it does not fly through him, it drops at his feet.
        let mut w = stand(true, false);
        let mine = throw(&mut w, [1.6, 1.5, 0.0], [4.0, -1.0, 0.0]);
        assert!(at(&w, mine).landed && at(&w, mine).position[0] < 2.6, "{:?}", at(&w, mine).position);
        // A power-up passes him.
        let mut w = stand(true, false);
        let powerup = throw_as(&mut w, POWERUP, ItemOwner::Null, [0.0, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, powerup).position[0] > 2.1 && at(&w, powerup).position[0] < 2.3, "{:?}", at(&w, powerup).position);
    }

    #[test]
    fn its_thrower_is_left_out_only_while_a_time_bomb_is_young() {
        // A land mine meets even its thrower; a time bomb not in its first 0.5 s.
        let mut w = stand(true, false);
        let thrower = ItemOwner::Unit(w.soldier.unwrap());
        let mine = throw_as(&mut w, MINE, thrower, [0.0, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, mine).position[0] > 1.0 && at(&w, mine).position[0] < 1.2, "{:?}", at(&w, mine).position);
        let bomb = throw_as(&mut w, TIME_BOMB, thrower, [0.0, 1.5, 3.0], [4.0, 0.0, 0.0]);
        let bomb_at = at(&w, bomb).position;
        let mut w = stand(true, false);
        let thrower = ItemOwner::Unit(w.soldier.unwrap());
        let young = throw_as(&mut w, TIME_BOMB, thrower, [0.0, 1.5, 0.0], [4.0, 0.0, 0.0]);
        assert!(at(&w, young).position[0] > 2.1 && at(&w, young).position[0] < 2.3, "{:?}", at(&w, young).position);
        assert!(bomb_at[0] > 2.1, "{bomb_at:?}");
    }

    #[test]
    fn a_mine_bounces_off_a_ridden_animal() {
        let mut w = stand(false, true);
        w.creature = true;
        let mine = throw(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        let item = at(&w, mine);
        assert!(item.carrier.is_none() && !item.landed && item.position[1] > 1.0 && item.position[1] < 1.1, "{:?}", item.position);
    }

    #[test]
    fn a_characters_fifth_mine_pops_his_first_after_a_death() {
        // One character's list, named the same for each of his lives: four
        // mines out (MaxItems 4), a death, and the new life's first throw.
        let mut w = stand(false, false);
        let key = w.strings.intern_str("mines:character:3:1");
        let mut cx = Cx::new(&mut w);
        let (mut work, mut spare) = (Vec::new(), Vec::new());
        let mines: Vec<_> = (0..4)
            .map(|n| cx.dispense_prepared(key, &mut work, &mut spare, 4.0, MINE, [n as f64, 1.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap())
            .collect();
        let (mut work, mut spare) = (Vec::new(), Vec::new());
        let fifth = cx.dispense_prepared(key, &mut work, &mut spare, 4.0, MINE, [5.0, 1.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap();
        assert_eq!(cx.s().item.get(mines[0]).unwrap().gone, Some(true));
        assert!(mines[1..].iter().chain([&fifth]).all(|&m| cx.s().item.get(m).unwrap().gone != Some(true)));
        assert_eq!(cx.s().items.owned.get(key).unwrap().as_slice(), &[mines[1], mines[2], mines[3], fifth]);
    }

    /// A land mine dropped at `from`, flown two seconds while it watches.
    fn lay(w: &mut Stand, from: Vec3, velocity: Vec3) -> Ref<Item> {
        let mut cx = Cx::new(w);
        let mine = cx.spawn(LANDMINE, from, velocity, 0.0, ItemOwner::Null, 1.0).expect("room for an item");
        for _ in 0..120 { cx.items_update(1.0 / 60.0, 1); }
        mine
    }
    fn went_off(w: &Stand, mine: Ref<Item>) -> bool { w.store.item.get(mine).is_none_or(|i| i.gone == Some(true)) }

    #[test]
    fn a_mine_on_a_parked_enemy_hull_goes_off_at_once() {
        // A hover whose model sphere (4.5, 0.5, 0) r 1.6 is widened by a
        // spring at (6, 1, 0) r 1.5 to 3.08, the deck its hull.
        const MODEL: &str = "[4.5, 0.5, 0, 1.6]";
        const SPRING: &str = r#"[{"at": [6, 1, 0], "radius": 1.5}]"#;
        let deck = |relation: f64, velocity: Vec3, springs: &'static str| {
            let mut w = stand(false, true);
            w.target = Some(Watch::Hull { relation, sphere: MODEL, springs, velocity });
            w
        };
        // Thrown onto an enemy's parked hull, it rides it and goes off at once.
        let mut w = deck(-1.0, [0.0; 3], SPRING);
        let mine = lay(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        assert!(went_off(&w, mine));
        // On an enemy's hull coming on at it, or on a friend's: it stays.
        for (relation, velocity) in [(-1.0, [-3.0, 0.0, 0.0]), (1.0, [0.0; 3])] {
            let mut w = deck(relation, velocity, SPRING);
            let mine = lay(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
            assert!(at(&w, mine).landed && at(&w, mine).carrier.is_some() && !went_off(&w, mine), "{relation} {velocity:?}");
        }
        // On the ground 3.5 m from the hover's middle: its springs reach
        // that far (1 m + 3.08); its model sphere alone (1 m + 1.6) does not.
        let mut w = deck(-1.0, [0.0; 3], SPRING);
        let mine = lay(&mut w, [8.0, 0.5, 0.0], [0.0; 3]);
        assert!(went_off(&w, mine));
        let mut w = deck(-1.0, [0.0; 3], "[]");
        let mine = lay(&mut w, [8.0, 0.5, 0.0], [0.0; 3]);
        assert!(at(&w, mine).landed && !went_off(&w, mine));
    }

    fn lay_def(w: &mut Stand, def: DefId, from: Vec3, velocity: Vec3) -> Ref<Item> {
        let mut cx = Cx::new(w);
        let mine = cx.spawn(def, from, velocity, 0.0, ItemOwner::Null, 1.0).expect("room for an item");
        for _ in 0..120 { cx.items_update(1.0 / 60.0, 1); }
        mine
    }

    #[test]
    fn a_contact_mine_goes_off_as_a_closing_enemy_soldier_touches_it() {
        // He stands at the origin and comes on toward +x, where the mine lies.
        let lay = |relation: f64, x: f64, set: &dyn Fn(&mut ItemDef)| {
            let mut w = stand(true, false);
            w.target = Some(Watch::Soldier { relation, velocity: [3.0, 0.0, 0.0] });
            w.taker = Some(([0.0; 3], crate::units::separate::MAIN_STAND));
            set(&mut w.defs.item[CONTACT_MINE.0 as usize]);
            let mine = lay_def(&mut w, CONTACT_MINE, [x, 0.5, 0.0], [0.0; 3]);
            went_off(&w, mine)
        };
        assert!(lay(-1.0, 0.4, &|_| {}), "his body on the mine");
        // Inside the sphere a blast measures him to, but a pace from his body.
        assert!(!lay(-1.0, 1.2, &|_| {}), "closing, not touching yet");
        assert!(!lay(1.0, 0.4, &|_| {}), "a friend");
        // A touch needs no watch; without the field it does nothing.
        assert!(lay(-1.0, 0.4, &|d| d.trigger_radius = Field::Undefined), "contact alone");
        for off in ["0", "0.0", "0.5"] {
            assert!(!lay(-1.0, 0.4, &|d| d.trigger_contact = Field::Str(off.into())), "TriggerContact {off}");
        }
        assert!(lay(-1.0, 0.4, &|d| d.trigger_contact = Field::Str("2.3".into())), "TriggerContact 2.3");
    }

    #[test]
    fn an_enemy_whose_class_is_immune_sets_off_no_mine_but_still_holds_his_teams() {
        // He stands over it, in reach of its watch and touching it.
        let lay = |def: DefId, immune: bool| {
            let mut w = stand(true, false);
            w.immune = immune;
            w.target = Some(Watch::Soldier { relation: -1.0, velocity: [0.0; 3] });
            w.taker = Some(([0.0; 3], crate::units::separate::MAIN_STAND));
            let mine = lay_def(&mut w, def, [0.4, 0.5, 0.0], [0.0; 3]);
            went_off(&w, mine)
        };
        for def in [LANDMINE, CONTACT_MINE] {
            assert!(lay(def, false), "{def:?} under an ordinary enemy");
            assert!(!lay(def, true), "{def:?} under an immune one");
        }
        // A friend of the mine's team within SuppressRadius holds it, immune or not, against an enemy's mine.
        for (relation, off) in [(1.0, false), (0.0, true)] {
            let mut w = stand(true, false);
            w.immune = true;
            w.target = Some(Watch::Soldier { relation, velocity: [0.0; 3] });
            w.defs.item[LANDMINE.0 as usize].suppress_radius = Field::Num(4.0);
            let mut cx = Cx::new(&mut w);
            let first = cx.spawn(LANDMINE, [2.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap();
            let second = cx.spawn(LANDMINE, [3.1, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 2.0).unwrap();
            for _ in 0..120 { cx.items_update(1.0 / 60.0, 1); }
            assert_eq!(went_off(&w, first) || went_off(&w, second), off, "relation {relation}");
        }
    }

    #[test]
    fn a_friend_near_holds_a_mines_watch_but_not_its_contact() {
        let lay = |x: f64| {
            let mut w = stand(true, false);
            w.target = Some(Watch::Soldier { relation: -1.0, velocity: [0.0; 3] });
            w.taker = Some(([0.0; 3], crate::units::separate::MAIN_STAND));
            w.defs.item[CONTACT_MINE.0 as usize].suppress_radius = Field::Num(4.0);
            // A friend's mine a metre further on.
            lay_def(&mut w, TIME_BOMB, [x + 1.0, 0.5, 0.0], [0.0; 3]);
            let mine = lay_def(&mut w, CONTACT_MINE, [x, 0.5, 0.0], [0.0; 3]);
            went_off(&w, mine)
        };
        assert!(!lay(1.2), "watched, and held");
        assert!(lay(0.4), "touched");
    }

    #[test]
    fn a_contact_mine_rides_the_hull_it_is_stuck_to_and_goes_off_on_another() {
        const MODEL: &str = "[4.5, 0.5, 0, 1.6]";
        const SPRING: &str = r#"[{"at": [6, 1, 0], "radius": 1.5}]"#;
        let hull = |velocity: Vec3| {
            let mut w = stand(false, true);
            w.target = Some(Watch::Hull { relation: -1.0, sphere: MODEL, springs: SPRING, velocity });
            w
        };
        // Stuck to the front of a hull coming on: it rides, contact mine or not.
        let mut w = hull([-3.0, 0.0, 0.0]);
        let mine = lay_def(&mut w, CONTACT_MINE, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        assert!(at(&w, mine).landed && !went_off(&w, mine), "on the hull it rides");
        // Lying before that hull: only its side at the mine sets it off.
        for (side, want) in [(2.1, true), (2.6, false)] {
            let mut w = hull([-3.0, 0.0, 0.0]);
            w.flank = Some(side);
            let mine = lay_def(&mut w, CONTACT_MINE, [2.0, 0.5, 0.0], [0.0; 3]);
            assert_eq!(went_off(&w, mine), want, "the hull's side at {side}");
        }
        // In watch reach and no longer closing, as any mine.
        let mut w = hull([0.0; 3]);
        let mine = lay_def(&mut w, CONTACT_MINE, [8.0, 0.5, 0.0], [0.0; 3]);
        assert!(went_off(&w, mine), "standing in watch reach");
    }

    #[test]
    fn a_mine_measures_an_enemy_soldier_by_his_stance() {
        // 2.2 m from his feet: a standing soldier reaches it (2.28 m), a
        // crouching one does not (1.99 m).
        for (posture, off) in [(Posture::Stand, true), (Posture::Crouch, false)] {
            let mut w = stand(true, false);
            let unit = w.soldier.unwrap();
            w.store.unit.get_mut(unit).unwrap().soldier = UnitBody::Soldier(Soldier { position: [10.0, 0.0, 0.0], posture, ..Default::default() });
            w.target = Some(Watch::Soldier { relation: -1.0, velocity: [0.0; 3] });
            let mine = lay(&mut w, [12.2, 0.5, 0.0], [0.0; 3]);
            assert_eq!(went_off(&w, mine), off, "{posture:?}");
        }
    }

    #[test]
    fn an_enemys_stuck_mine_sets_a_mine_off() {
        // Two land mines 1.1 m apart, within 1 m of each other's sphere
        // (radius 0.2): of two enemies' the one that finds the other lying
        // there goes off (in a battle its blast takes the other); a team's
        // own lie side by side.
        for (teams, off) in [((1.0, 2.0), true), ((1.0, 1.0), false)] {
            let mut w = stand(false, false);
            let mut cx = Cx::new(&mut w);
            let first = cx.spawn(LANDMINE, [4.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, teams.0).unwrap();
            let second = cx.spawn(LANDMINE, [5.1, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, teams.1).unwrap();
            for _ in 0..120 { cx.items_update(1.0 / 60.0, 0); }
            assert_eq!(went_off(&w, first) || went_off(&w, second), off, "{teams:?}");
        }
        // Out of reach (1.3 m apart), enemies' lie side by side too.
        let mut w = stand(false, false);
        let mut cx = Cx::new(&mut w);
        let first = cx.spawn(LANDMINE, [4.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap();
        let second = cx.spawn(LANDMINE, [5.3, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 2.0).unwrap();
        for _ in 0..120 { cx.items_update(1.0 / 60.0, 0); }
        assert!(!went_off(&w, first) && !went_off(&w, second));
    }

    #[test]
    fn a_full_pool_pops_the_oldest_and_throws_nothing() {
        // Three mines about (MaxItems 3, a pool of 3): the fourth throw pops
        // the oldest, and as the popped one counts until the next update,
        // nothing is thrown.
        let mut w = stand(false, false);
        w.defs.pools = vec![("mine".into(), Field::Num(3.0))];
        let key = w.strings.intern_str("mines:character:3:1");
        let mut cx = Cx::new(&mut w);
        let (mut work, mut spare) = (Vec::new(), Vec::new());
        let mines: Vec<_> = (0..3)
            .map(|n| cx.dispense_prepared(key, &mut work, &mut spare, 3.0, MINE, [n as f64, 1.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap())
            .collect();
        let fourth = cx.dispense_prepared(key, &mut work, &mut spare, 3.0, MINE, [4.0, 1.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0);
        assert!(fourth.is_none());
        assert_eq!(cx.s().item.get(mines[0]).unwrap().gone, Some(true));
        assert_eq!(cx.s().items.owned.get(key).unwrap().as_slice(), &[mines[1], mines[2]]);
    }

    #[test]
    fn a_mine_rides_the_hull_it_sticks_to() {
        let mut w = stand(false, true);
        let mine = throw(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        let (_, hull) = w.deck.unwrap();
        let stuck = at(&w, mine).position;
        assert_eq!(at(&w, mine).carrier, Some(hull));
        assert!(stuck[1] > 1.0 && stuck[1] < 1.2, "{stuck:?}");
        // The hull drives 5 m on and turns a quarter turn about its origin:
        // the mine keeps its place on the deck.
        let v = w.store.vehicle.get_mut(hull).unwrap();
        v.matrix = [0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0];
        Cx::new(&mut w).items_update(1.0 / 60.0, 0);
        let rode = at(&w, mine);
        let want = [5.0 + stuck[2], stuck[1], -stuck[0]];
        assert!(rode.landed && distance_to(rode.position, want) < 1e-9, "{:?} {want:?}", rode.position);
        // Its slot lives again elsewhere: the mine falls to the floor.
        w.store.vehicle.get_mut(hull).unwrap().target_generation = 2.0;
        for _ in 0..60 { Cx::new(&mut w).items_update(1.0 / 60.0, 0); }
        let fell = at(&w, mine);
        assert!(fell.landed && fell.carrier.is_none() && fell.position[1] < 0.1, "{:?}", fell.position);
    }

    #[test]
    fn detonator_trigger_all_sets_off_live_mines_with_trigger_explosion() {
        let mut w = stand(false, false);
        w.defs.item[0].explosion_death = Field::Explosion(DefId(4));
        w.defs.item[0].explosion_trigger = Field::Explosion(DefId(9));
        let key = w.strings.intern_str("detpack:character:1:1");
        let mut cx = Cx::new(&mut w);
        let (mut work, mut spare) = (Vec::new(), Vec::new());
        let first = cx
            .dispense_prepared(key, &mut work, &mut spare, 2.0, MINE, [2.0, 1.0, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0)
            .unwrap();
        let second = cx
            .dispense_prepared(key, &mut work, &mut spare, 2.0, MINE, [4.0, 1.0, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0)
            .unwrap();
        assert_eq!(cx.trigger_all_prepared(key, &mut work), 2);
        assert_eq!(cx.s().item.get(first).unwrap().gone, Some(true));
        assert_eq!(cx.s().item.get(second).unwrap().gone, Some(true));
        // Second call finds no live mines left.
        assert_eq!(cx.trigger_all_prepared(key, &mut work), 0);
        drop(cx);
        assert_eq!(w.explosions.len(), 2);
        assert_eq!(w.explosions[0], (Field::Explosion(DefId(9)), [2.0, 1.0, 0.0]));
        assert_eq!(w.explosions[1], (Field::Explosion(DefId(9)), [4.0, 1.0, 0.0]));
    }

    #[test]
    fn a_mine_falls_when_its_hull_is_gone_or_dies() {
        // The hull's row removed from the store.
        let mut w = stand(false, true);
        let mine = throw(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        let (_, hull) = w.deck.unwrap();
        w.store.vehicle.remove(hull);
        for _ in 0..60 { Cx::new(&mut w).items_update(1.0 / 60.0, 0); }
        assert!(at(&w, mine).carrier.is_none() && at(&w, mine).position[1] < 0.1, "{:?}", at(&w, mine).position);
        // The hull dies while driving at 12 m/s: the mine goes on at that
        // speed as it falls.
        let mut w = stand(false, true);
        let mine = throw(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        let (_, hull) = w.deck.unwrap();
        let stuck = at(&w, mine).position;
        w.store.vehicle.get_mut(hull).unwrap().matrix[12] = 0.2;
        Cx::new(&mut w).items_update(1.0 / 60.0, 0);
        w.store.vehicle.get_mut(hull).unwrap().alive = false;
        Cx::new(&mut w).items_update(1.0 / 60.0, 0);
        let freed = at(&w, mine);
        assert!(freed.carrier.is_none() && !freed.landed, "{:?}", freed.position);
        assert!((freed.velocity[0] - 12.0).abs() < 1e-6, "{:?}", freed.velocity);
        for _ in 0..60 { Cx::new(&mut w).items_update(1.0 / 60.0, 0); }
        assert!(at(&w, mine).position[0] > stuck[0] + 3.0, "{:?}", at(&w, mine).position);
        // Freed on an update with no time step: no speed to divide out, it
        // drops from where it was.
        let mut w = stand(false, true);
        let mine = throw(&mut w, [3.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
        let (_, hull) = w.deck.unwrap();
        let stuck = at(&w, mine).position;
        w.store.vehicle.get_mut(hull).unwrap().alive = false;
        Cx::new(&mut w).items_update(0.0, 0);
        let freed = at(&w, mine);
        assert!(freed.carrier.is_none() && freed.velocity.iter().all(|v| v.is_finite()), "{:?}", freed.velocity);
        for _ in 0..60 { Cx::new(&mut w).items_update(1.0 / 60.0, 0); }
        let fell = at(&w, mine).position;
        assert!(fell[1] < 0.1 && (fell[0] - stuck[0]).abs() < 0.05, "{fell:?}");
    }

    #[test]
    fn a_round_meets_an_auto_turret_unless_it_leaves_from_inside_it() {
        use crate::ordnance::defs::TurretDef;
        let mut w = stand(false, false);
        let turret = DefId(w.defs.item.len() as u32);
        w.defs.item.push(w.defs.item[0].clone());
        w.defs.turrets.resize(turret.0 as usize + 1, None);
        w.defs.turrets[turret.0 as usize] = Some(TurretDef::from_row(&[0.0; TurretDef::WORDS]));
        let r = w.store.item.insert(Item { def: turret, position: [0.0, 0.0, 10.0], up: UP, radius: 0.5,
            center: Some([0.0, 0.5, 0.0]), landed: true, ..Default::default() });
        w.store.items.items.push(r);
        w.turrets.push(TurretState { item: r, owner: OrdnanceOwner::Null, pitch: 0.0, cooldown: 0.0, salvo: 0.0, salvo_wait: 0.0, shots: 0, engaged: false, look: 0.0 });
        let mut cx = Cx::new(&mut w);
        let hit = cx.turret_struck([0.0, 0.5, 0.0], [0.0, 0.0, 1.0], 20.0);
        assert!(hit.is_some_and(|(item, at)| item == r && (at - 9.5).abs() < 1e-9), "{hit:?}");
        assert!(cx.turret_struck([0.0, 0.5, 0.0], [0.0, 0.0, 1.0], 9.0).is_none(), "beyond the round's step");
        assert!(cx.turret_struck([0.0, 0.5, 10.0], [0.0, 0.0, 1.0], 20.0).is_none(), "its own round leaves from inside");
        assert!(cx.turret_struck([0.0, 0.5, 0.0], [1.0, 0.0, 0.0], 20.0).is_none());
    }

    /// A stand with a 2005 auto turret class (40 m reach, soldiers its
    /// targets, a blast of its own) and the soldier, on team 1, for a thrower.
    fn turret_stand() -> (Stand, DefId) {
        turret_stand_with(false)
    }
    fn turret_stand_with(deck: bool) -> (Stand, DefId) {
        use crate::ordnance::defs::TurretDef;
        let mut w = stand(true, deck);
        let turret = DefId(w.defs.item.len() as u32);
        let mut item = w.defs.item[0].clone();
        item.base = Field::Str("portableturret".into());
        item.explosion_trigger = Field::Explosion(DefId(0));
        w.defs.item.push(item);
        w.defs.turrets.resize(turret.0 as usize + 1, None);
        let mut row = [0.0; TurretDef::WORDS];
        row[2] = 40.0; // MaxRange
        row[3] = 1.0; // ShotDelay; SalvoCount 0: it aims, the stand has no rounds to fire
        (row[6], row[7], row[8], row[9]) = (10.0, 10.0, -0.6, 0.6);
        row[13] = 1.0; // TargetPerson
        w.defs.turrets[turret.0 as usize] = Some(TurretDef::from_row(&row));
        let soldier = w.soldier.unwrap();
        let unit = w.store.unit.get_mut(soldier).unwrap();
        (unit.team, unit.alive, unit.character) = (1.0, true, Some(Ref::new(5, 1)));
        (w, turret)
    }

    /// The pool every turret counts in is bounded,
    /// and it is the bound the capture's item rows are sized with: a throw past
    /// it is refused, so live items never outrun the capture.
    #[test]
    fn a_throw_past_the_turret_pool_is_refused() {
        let (mut w, turret) = turret_stand();
        let mut cx = Cx::new(&mut w);
        let pool = TURRET_POOL as usize;
        for n in 0..pool {
            assert!(cx.spawn(turret, [n as f64, 0.0, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).is_some(), "turret {n}");
        }
        assert!(cx.spawn(turret, [0.0, 0.0, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).is_none(), "one past the pool");
        assert_eq!(cx.defs().pool(&Field::Str("portableturret".into())), TURRET_POOL);
    }

    /// The thrower is frozen as the turret leaves his hand. He
    /// changes sides while it stands; its blast is still his old side's.
    #[test]
    fn a_turrets_blast_is_its_thrower_as_he_threw_it() {
        let (mut w, turret) = turret_stand();
        let soldier = w.soldier.unwrap();
        let r = Cx::new(&mut w).spawn(turret, [0.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Unit(soldier), 1.0).unwrap();
        w.store.unit.get_mut(soldier).unwrap().team = 2.0;
        Cx::new(&mut w).destroy(r);
        assert_eq!(w.blasts.len(), 1, "it blows up once");
        let OrdnanceOwner::OwnerSnapshot(o) = w.blasts[0] else { panic!("{:?}", w.blasts[0]) };
        let o = w.store.owner_snapshot.get(o).unwrap();
        assert_eq!((o.team, o.character), (1.0, Some(Ref::new(5, 1))));
        assert!(w.turrets.is_empty(), "its state went with it");
    }

    /// At the turret pool's bound only standing turrets count, and the room is
    /// judged before anything is removed: a player re-throwing (MaxItems 1)
    /// replaces his own turret, as anywhere else; one with none out is refused
    /// and nothing of his or anyone's is touched.
    #[test]
    fn at_the_turret_pool_a_rethrow_replaces_and_a_first_throw_is_refused() {
        let (mut w, turret) = turret_stand();
        let key = w.strings.intern_str("portableturret:character:5:1");
        let (mut work, mut spare) = (Vec::new(), Vec::new());
        let mut cx = Cx::new(&mut w);
        let his = cx.dispense_prepared(key, &mut work, &mut spare, 1.0, turret, [0.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0).unwrap();
        for n in 1..TURRET_POOL as usize {
            cx.spawn(turret, [n as f64, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Null, 2.0).unwrap();
        }
        let again = cx.dispense_prepared(key, &mut work, &mut spare, 1.0, turret, [0.0, 0.5, 1.0], [0.0; 3], 0.0, ItemOwner::Null, 1.0);
        assert!(again.is_some(), "his re-throw replaces his own turret");
        assert_eq!(at(&w, his).gone, Some(true));
        assert_eq!(w.turrets.len(), TURRET_POOL as usize, "still the pool's worth standing");
        // Another player, none of his own out: refused, nothing removed.
        let other = w.strings.intern_str("portableturret:character:6:1");
        let before = w.explosions.len();
        let mut cx = Cx::new(&mut w);
        assert!(cx.dispense_prepared(other, &mut work, &mut spare, 1.0, turret, [9.0, 0.5, 9.0], [0.0; 3], 0.0, ItemOwner::Null, 2.0).is_none());
        assert_eq!(w.turrets.len(), TURRET_POOL as usize);
        assert_eq!(w.explosions.len(), before, "nothing blew up");
    }

    /// A player who leaves or changes sides takes his
    /// turrets with him, quietly; another player's stays.
    #[test]
    fn a_departing_player_takes_his_turrets_without_a_blast() {
        let (mut w, turret) = turret_stand();
        let soldier = w.soldier.unwrap();
        let other = w.store.unit.insert(Unit { team: 1.0, alive: true, character: Some(Ref::new(6, 1)), ..Default::default() });
        let his = Cx::new(&mut w).spawn(turret, [0.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Unit(soldier), 1.0).unwrap();
        let theirs = Cx::new(&mut w).spawn(turret, [3.0, 0.5, 0.0], [0.0; 3], 0.0, ItemOwner::Unit(other), 1.0).unwrap();
        assert_eq!(Cx::new(&mut w).withdraw_turrets(Ref::new(5, 1)), 1);
        assert_eq!(at(&w, his).gone, Some(true));
        assert_ne!(at(&w, theirs).gone, Some(true));
        assert!(w.blasts.is_empty() && w.explosions.is_empty(), "no blast");
        assert_eq!(w.turrets.len(), 1);
        assert_eq!(w.turrets[0].item, theirs);
    }

    /// A turret with nobody in sight looks ten times a second, at
    /// most TURRET_SIGHTS lines each look; one tick at a time it never tested
    /// more than that.
    #[test]
    fn an_idle_turret_looks_ten_times_a_second() {
        let (mut w, turret) = turret_stand();
        w.target = Some(Watch::Soldier { relation: -1.0, velocity: [0.0; 3] });
        w.walled = true;
        let r = Cx::new(&mut w).spawn(turret, [2.0, 0.0, 10.0], [0.0; 3], 0.0, ItemOwner::Null, 2.0).unwrap();
        w.store.item.get_mut(r).unwrap().landed = true;
        for _ in 0..60 {
            Cx::new(&mut w).items_update(1.0 / 60.0, 1);
        }
        assert!(w.sights > 0 && w.sights <= 10, "{} sight lines in a second", w.sights);
        // In sight, once it has seen its target it looks every tick.
        w.walled = false;
        for _ in 0..12 {
            Cx::new(&mut w).items_update(1.0 / 60.0, 1);
        }
        assert!(w.turrets[0].engaged);
        w.sights = 0;
        for _ in 0..30 {
            Cx::new(&mut w).items_update(1.0 / 60.0, 1);
        }
        assert_eq!(w.sights, 30, "one sight line a tick with a target");
    }

    /// Use the same two-sided triangle casts, masks and normals as live items.
    /// The floor has a separate terrain grid. The object is one thin quad.
    fn turret_scene(floor_slope: f32, quad: [f32; 12], mask: u8) -> (Box<crate::world::owner::World>, DefId) {
        use bfe_content::{
            bvh::{build, Positions},
            collision::{triangle_bounds, MapCollision, TriangleGrid},
        };
        let mut w = crate::battle::script::tests::combat_arena();
        let y = 20. * floor_slope;
        let floor = vec![-20., -y, -20., 20., y, -20., 20., y, 20., -20., -y, 20.];
        let indices = vec![0, 2, 1, 0, 3, 2];
        let buildings = build(Positions::F32(&quad), &indices);
        let terrain = build(Positions::F32(&floor), &indices);
        let map = MapCollision {
            tri_bounds: triangle_bounds(&quad, &indices),
            grid: Some(TriangleGrid::new(&floor, &indices).unwrap()),
            positions: quad.to_vec().into(), indices: indices.clone().into(), polygons: vec![0, 1].into(),
            masks: vec![mask; 2].into(), has_terrain: true, terrain_positions: floor.into(),
            terrain_indices: indices.into(), kill_y: -100.,
        };
        w.collision = crate::collision::CollisionOwner::new();
        let installed = w.collision.native_install(&map, &buildings, Some(&terrain)).unwrap();
        assert_eq!(installed.world as usize, crate::units::f3::collision_world_in(&w.units));
        let (stand, def) = turret_stand();
        let defs = crate::ordnance::module::defs_in(&mut w.ordnance);
        *defs = stand.defs;
        defs.item[def.0 as usize].rebound = Field::Num(0.3);
        defs.item[def.0 as usize].friction = Field::Num(0.5);
        crate::units::f3::items_in(&mut w.units).prepare(defs, F3ItemClass {
            def, model: ModelAnswer { mesh: true, center: Some([0., 1., 0.]), radius: 0.3 },
            pool: TURRET_POOL, ..Default::default()
        });
        (w, def)
    }

    fn fly_turret(w: &mut crate::world::owner::World, def: DefId, position: Vec3, velocity: Vec3, check: impl Fn(&Item)) {
        let r = w.sim.store.item.insert(Item {
            def, position, previous: position, velocity, center: Some([0., 1., 0.]), radius: 0.3, up: UP, ..Default::default()
        });
        let mut world = crate::ordnance::module::JsWorld::with_services(w, None);
        let mut cx = Cx::new(&mut world);
        for _ in 0..180 {
            cx.fly(r, 1. / 60.);
            let item = cx.item(r);
            check(item);
            if item.landed {
                assert_eq!(item.up, UP);
                return;
            }
        }
        panic!("turret never landed at {:?}", cx.item(r).position);
    }

    fn platform(y: f32) -> [f32; 12] {
        [-4., y, -4., 4., y, -4., 4., y, 4., -4., y, 4.]
    }

    #[test]
    fn a_turret_rebounds_on_the_near_side_of_terrain_and_object_floors() {
        use bfe_content::collision::mask;
        for (mask, support) in [(mask::SOLDIER, 1.), (mask::ORDNANCE, 1.), (mask::FLYER, 0.)] {
            let (mut w, def) = turret_scene(0., platform(1.), mask);
            fly_turret(&mut w, def, [0., 2., 0.], [0., -4., 0.], |i| {
                assert!(i.position[1] >= support - 1e-8, "entered the floor at {:?}", i.position);
                if i.landed { assert!((i.position[1] - support).abs() < 1e-8); }
            });
        }
    }

    #[test]
    fn a_turret_stays_upright_on_a_slope_and_never_stands_on_a_wall() {
        use bfe_content::collision::mask;
        let (mut w, def) = turret_scene(0.4, platform(-3.), mask::ALL);
        fly_turret(&mut w, def, [0., 1., 0.], [0., -2., 0.], |i| {
            let gap = i.position[1] - 0.4 * i.position[0];
            assert!(gap >= -1e-7 && (!i.landed || gap.abs() < 1e-7));
        });
        // A slow graze and a fast throw, against a complete wall and a
        // projecting obstacle at gun height that the foot passes under.
        for (low, speed) in [(0., 0.5), (1., 4.)] {
            let wall = [1.,low,-3., 1.,low,3., 1.,4.,3., 1.,4.,-3.];
            let (mut w, def) = turret_scene(0., wall, mask::ALL);
            fly_turret(&mut w, def, [0.65, 0.6, 0.], [speed, 0., 0.], |i| {
                assert!(i.position[0] <= 0.70001, "gun clipped into a wall at {:?}", i.position);
                if i.landed { assert!(i.position[1].abs() < 1e-7); }
            });
        }
        // A steep face under the foot has some upward normal, but cannot
        // support the turret even when the normal speed is below HARD.
        let steep = [1., 0., -3., 1., 0., 3., 2., 4., 3., 2., 4., -3.];
        let (mut w, def) = turret_scene(0., steep, mask::ALL);
        fly_turret(&mut w, def, [1.1, 0.6, 0.], [0.5, 0., 0.], |i| {
            if i.landed { assert!(i.position[1].abs() < 1e-7); }
        });
    }

    #[test]
    fn a_turret_cannot_release_through_cover_or_clip_a_ceiling_at_its_apex() {
        use bfe_content::collision::mask;
        let wall = [1., 0., -3., 1., 0., 3., 1., 4., 3., 1., 4., -3.];
        let (mut w, def) = turret_scene(0., wall, mask::SOLDIER);
        let owner = w.sim.store.unit.iter().find(|(_, u)| u.alive && !u.dead).unwrap().0;
        let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(owner).unwrap().soldier else { unreachable!() };
        body.position = [0.6, 0., 0.];
        let mut world = crate::ordnance::module::JsWorld::with_services(&mut w, None);
        let mut cx = Cx::new(&mut world);
        for x in [0.9, 1.4] {
            let point = cx.release_position(def, [x, 1., 0.], ItemOwner::Unit(owner)).unwrap();
            assert!(point[0] + 0.3 < 1.);
        }
        let (mut w, def) = turret_scene(0., platform(2.), mask::ALL);
        fly_turret(&mut w, def, [0., 0.6999, 0.], [0., 0.12, 0.], |i| {
            assert!(i.position[1] + 1.3 <= 2. + 1e-8, "crossed the ceiling at {:?}", i.position);
            if i.landed { assert!(i.position[1].abs() < 1e-7); }
        });
    }

    #[test]
    fn a_turret_throw_respects_the_ceiling_and_refusal_keeps_the_old_turret() {
        for (roof, fits) in [(2., true), (1.2, false)] {
            let (mut w, def) = turret_scene(0., platform(roof), bfe_content::collision::mask::ALL);
            let owner = w.sim.store.unit.iter().find(|(_, u)| u.alive && !u.dead).unwrap().0;
            let UnitBody::Soldier(body) = &mut w.sim.store.unit.get_mut(owner).unwrap().soldier else { unreachable!() };
            body.position = [0.; 3];
            let mut world = crate::ordnance::module::JsWorld::with_services(&mut w, None);
            let mut cx = Cx::new(&mut world);
            let pos = [0., 1., 0.25];
            let release = cx.release_position(def, pos, ItemOwner::Unit(owner));
            assert_eq!(release.is_some(), fits);
            if let Some(p) = release {
                assert!(p[1] > 0. && p[1] + 1.3 < f64::from(roof));
                continue;
            }
            let key = cx.strings().intern_str("turret:test");
            let old = cx.s().item.insert(Item { def, ..Default::default() });
            cx.s().items.owned.set(key, vec![old]);
            let refused = cx.dispense_prepared(key, &mut Vec::new(), &mut Vec::new(), 1., def, pos, [0.; 3], 0., ItemOwner::Unit(owner), 1.);
            assert!(refused.is_none());
            assert_eq!(cx.s().items.owned.get(key).unwrap(), &[old]);
            assert_ne!(cx.item(old).gone, Some(true));
        }
    }

    /// A turret bounces off a hull rather than settling on it (a
    /// turret on a deck would hang where the hull was once it moved), and on
    /// the ground it stands upright.
    #[test]
    fn a_turret_does_not_settle_on_a_hull() {
        let (mut w, turret) = turret_stand_with(true);
        let r = throw_as(&mut w, turret, ItemOwner::Null, [4.0, 1.6, 0.0], [0.0, -1.0, 0.0]);
        let i = at(&w, r);
        assert!(!(i.landed && (i.position[1] - 1.0).abs() < 0.05), "settled on the deck: {:?}", i.position);
        let (mut w, turret) = turret_stand();
        let r = throw_as(&mut w, turret, ItemOwner::Null, [0.0, 0.5, 0.0], [0.0, -1.0, 0.0]);
        assert!(at(&w, r).landed && at(&w, r).up == UP);
    }

    /// A power-up that drifts into a wall settles against it. A soldier
    /// walking at it is stopped by his own collision spheres, his feet 0.74 m
    /// off the wall: his main body still touches the item, as in the 2004
    /// game; the narrow 0.35 m reach it had before did not.
    #[test]
    fn a_soldier_held_off_a_wall_takes_a_power_up_lying_against_it() {
        use crate::movement::soldier::{standing_parts, STAND_SLACK};
        use crate::units::separate::MAIN_STAND;
        let mut w = stand(false, false);
        w.wall = Some(1.0);
        let item = throw_as(&mut w, POWERUP, ItemOwner::Null, [0.9, 0.6, 0.0], [0.5, 0.0, 0.0]);
        let (c, landed) = (at(&w, item).position, at(&w, item).landed);
        assert!(landed && (c[0] - 1.0).abs() < 1e-9 && c[1] > 0.3 && c[1] < 0.5, "settled against the wall: {c:?}");
        // Facing the wall (+x), his lower sphere stops at it.
        let [(lower, r), _] = standing_parts([0.0; 3], std::f64::consts::FRAC_PI_2);
        let feet = [1.0 - r - STAND_SLACK - lower[0], 0.0, 0.0];
        assert!((feet[0] - 0.26).abs() < 1e-9, "{feet:?}");
        assert!(!touches(c, 0.2, feet, HULL_TAKER), "the narrow reach misses it");
        // A step back from there, he does not reach it either.
        w.taker = Some(([feet[0] - 0.1, 0.0, 0.0], MAIN_STAND));
        Cx::new(&mut w).items_update(1.0 / 60.0, 1);
        assert!(w.taken.is_empty() && at(&w, item).gone != Some(true));
        w.taker = Some((feet, MAIN_STAND));
        Cx::new(&mut w).items_update(1.0 / 60.0, 1);
        assert_eq!(w.taken, [POWERUP]);
        // Measured as a sphere against the cylinder: over its top edge the
        // reach rounds off.
        let top = [0.57 + 0.1, 1.725 + 0.1, 0.0];
        assert!(touches(top, 0.15, [0.0; 3], MAIN_STAND) && !touches(top, 0.14, [0.0; 3], MAIN_STAND));
    }

    #[test]
    fn an_auto_turrets_stray_is_the_same_each_run_and_within_its_cone() {
        let r = Ref::<Item>::new(3, 2);
        let strays: Vec<f64> = (0..64).map(|shot| turret_stray(r, shot, 0)).collect();
        assert!(strays.iter().all(|s| (-1.0..1.0).contains(s)));
        assert_eq!(strays, (0..64).map(|shot| turret_stray(r, shot, 0)).collect::<Vec<_>>());
        assert!(strays.windows(2).all(|p| p[0] != p[1]), "each round strays its own way");
        assert_ne!(turret_stray(r, 5, 0), turret_stray(r, 5, 1), "yaw and pitch stray apart");
    }
}
