//! Native combat services over canonical unit rows. Construction loads
//! immutable definitions; the owning unit phase supplies retained scratch,
//! registry queries and ordnance services. Character bookkeeping is the
//! declared synchronous foreign leaf; presentation returns as notices.

use super::combat::{CombatDefs, Edge};
use super::defs::{DefTable, Js, JsObj, WeaponClass};
use super::weapons::{arm, Admission, Shot, ShotKind, WeaponDraws};
use super::world::{ArcTarget, CastHit, CombatWorld, DamageInfo, Droid, LockPick, Presentation};
use crate::gen::*;
use crate::store::{word_u32, DefId, Nullable, Ref, StrId, Strings};
use std::rc::Rc;
use three::Vector3;

/// The battle's content as combat reads it: weapon and unit classes
/// (cmb_weapon, cmb_class) and explosions (cmb_explosion). A command holds
/// its own handle on them for its whole run: a class registered while it
/// runs (a unit built by a hook) makes a new table rather than moving the
/// one it reads.
struct Content {
    defs: Rc<CombatDefs>,
    explosion_packets: Vec<super::impacts::BlastPacket>,
}

/// Combat definitions and the lent-body marker have one lifetime. The marker
/// is a disjoint scalar loan: holding an Rc definition never borrows it.
pub(crate) struct CombatOwner {
    content: Option<Content>,
    taken: Option<u32>,
    /// A 2005 battle's hero powers; absent in every other battle.
    pub(crate) powers: Option<Box<super::powers::world::Powers>>,
    /// What powers left on each life. It stays here while a power pass runs,
    /// so every hit in the pass sees it; empty in every other battle.
    pub(crate) power_effects: super::powers::effects::EffectTable,
}
impl CombatOwner {
    pub(crate) const fn new() -> Self {
        Self { content: None, taken: None, powers: None, power_effects: super::powers::effects::EffectTable::new() }
    }
}

fn content(owner: &mut CombatOwner) -> &mut Content {
    owner.content.get_or_insert_with(|| Content {
        defs: Rc::new(CombatDefs::default()), explosion_packets: Vec::new(),
    })
}

/// Install prebuilt combat definitions on a world (for deterministic tests).
pub fn set_defs_in(w: &mut crate::world::owner::World, defs: CombatDefs) {
    content(&mut w.combat).defs = Rc::new(defs);
}

/// The combat classes and weapons the battle has given the module (a
/// command's or the units' phase's own handle on them).
pub(crate) fn defs_in(owner: &mut CombatOwner) -> Rc<CombatDefs> { content(owner).definitions() }

// PlayerCombat.zoom is a native seat read with no foreign callback. Borrow
// prepared definitions directly; each rider needs no new Rc owner or array.
pub(crate) fn zoom_in(owner: &mut CombatOwner, c: &mut Combat) -> f64 { content(owner).zoom(c) }

/// Numeric blast fields are cached with the same construction id as the
/// legacy definition. Victim traversal copies this small value, not a table.
pub(crate) fn blast_packet_in(owner: &mut CombatOwner, id: u32) -> super::impacts::BlastPacket { content(owner).blast_packet(id) }

fn unit_ref(store: &Store, id: u32) -> Ref<Unit> {
    store.unit.reference(id).unwrap_or(Ref::new(id, 0))
}

// ---- Content: JavaScript values as words (`valueWords`):
// 0 undefined, 1 null, 2 false, 3 true, 4 a number, 5 a string (its index),
// 6 an array (its length, then its items), 7 an object (its keys' count,
// then each key's index and value), 8 a weapon class by its index in the
// battle's weapon table, 9 anything else (an object combat never reads).

pub(crate) fn read_js(words: &[f64], at: &mut usize, strings: &Strings) -> Js {
    let tag = word_u32(words[*at]);
    *at += 1;
    match tag {
        0 => Js::Undefined,
        1 => Js::Null,
        2 => Js::Bool(false),
        3 => Js::Bool(true),
        4 => {
            let v = words[*at];
            *at += 1;
            Js::Num(v)
        }
        5 => {
            let id = word_u32(words[*at]);
            *at += 1;
            Js::Str(Rc::from(String::from_utf16_lossy(strings.units(StrId(id))).as_str()))
        }
        6 => {
            let n = word_u32(words[*at]) as usize;
            *at += 1;
            let items = (0..n).map(|_| read_js(words, at, strings)).collect();
            Js::Arr(Rc::new(items))
        }
        7 => {
            let n = word_u32(words[*at]) as usize;
            *at += 1;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                let key = word_u32(words[*at]);
                *at += 1;
                let name: Rc<str> = Rc::from(String::from_utf16_lossy(strings.units(StrId(key))).as_str());
                fields.push((name, read_js(words, at, strings)));
            }
            Js::Obj(Rc::new(JsObj { fields, def: None }))
        }
        8 => {
            let id = word_u32(words[*at]);
            *at += 1;
            Js::Obj(Rc::new(JsObj {
                fields: Vec::new(),
                def: Some((DefTable::Weapon, DefId(id))),
            }))
        }
        _ => Js::Obj(Rc::new(JsObj::default())),
    }
}

/// The value JavaScript wrote into the call block.
fn call_value(s: &crate::abi::Sim) -> Js {
    let (row, heap) = s.calls.args();
    let words: Vec<f64> = row.iter().chain(heap.iter()).copied().collect();
    let mut at = 0;
    read_js(&words, &mut at, &s.strings)
}

fn obj_of(v: Js) -> Rc<JsObj> {
    match v {
        Js::Obj(o) => o,
        _ => Rc::new(JsObj::default()),
    }
}

/// Weapon class `id` (the battle's weapon table), its definition in the
/// call block.
pub(crate) fn cmb_weapon_in(w: &mut crate::world::owner::World, id: u32) {
    let family = w.movement.family();
    let value = call_value(&w.sim);
    let faults = content(&mut w.combat).weapon_for_family(family, id, value);
    if faults > 0 {
        w.record_fault(crate::world::owner::FaultKind::WeaponData, "invalid numeric field in weapon definition");
    }
}

/// Unit class `id` (the battle's unitClass table): what combat reads of it
/// (AddHealth, base, its loadout, its cameras, its model's box), in the
/// call block.
pub(crate) fn cmb_class_in(w: &mut crate::world::owner::World, id: u32) { let value = call_value(&w.sim); content(&mut w.combat).class(id, value); }

/// Explosion `id` (src/f3-combat.js's table), in the call block.
pub(crate) fn cmb_explosion_in(w: &mut crate::world::owner::World, id: u32) { let value = call_value(&w.sim); content(&mut w.combat).explosion(id, value); }

/// A command's answer in the call block: what it wrote into the unit, then
/// the combat's record. `flag`: a command's own answer (a weapon chosen).
fn answer(s: &mut crate::abi::Sim, r: Ref<Unit>) -> Option<&[f64]> {
    let u = s.store.unit.get(r).expect("a constructed unit");
    s.calls.result(Combat::WORDS, |row, heap| u.combat.put(row, heap));
    Some(&s.calls.block.words[..])
}

// Unit.tick and Unit.onMoved own the complete body. Lend its combat in place
// too; splitting it just to reunite it would construct another empty Combat.
pub(crate) fn take_body_in(w: &mut crate::world::owner::World, r: Ref<Unit>) -> Unit { CombatOwner::lend_body(&mut w.sim.store, &mut w.combat.taken, r) }
pub(crate) fn put_body_in(w: &mut crate::world::owner::World, r: Ref<Unit>, unit: Unit) { CombatOwner::restore_body(&mut w.sim.store, &mut w.combat.taken, r, unit) }

// PlayerCombat methods borrow body and combat separately. Only that call
// frame needs an empty Combat field; movement and aim handoffs do not.
pub(crate) fn take_in(w: &mut crate::world::owner::World, r: Ref<Unit>) -> (Unit, Combat) {
    let mut unit = take_body_in(w, r);
    let combat = std::mem::take(&mut unit.combat);
    (unit, combat)
}
pub(crate) fn put_in(w: &mut crate::world::owner::World, r: Ref<Unit>, mut unit: Unit, combat: Combat) {
    unit.combat = combat;
    put_body_in(w, r,unit);
}

// ---- The commands (CombatFacade).

/// A combat made for unit `unit` of class `class` (PlayerCombat's
/// constructor): full health, its class's loadout armed (a player's
/// weapons keep a player's spread floor), and the numbers JavaScript took
/// from its class (MaxHealth || 300, the chunk roll, the health scale's
/// name). The answer as every command's.
pub(crate) fn cmb_new_in(w: &mut crate::world::owner::World, unit: u32, class: u32, player: u32, max_health: f64, chunks: f64, scale: u32) -> Option<&[f64]> {
    let defs = content(&mut w.combat).defs.clone();
    let r = unit_ref(&w.sim.store, unit);
    let weapons = arm(defs.loadout(DefId(class)), &defs.weapons, player != 0);
    let n = weapons.len();
    let combat = Combat {
        owner: r,
        player: player != 0,
        last_attacker: Attacker::Undefined,
        aim_override: Nullable::Null,
        max_health,
        health: max_health,
        dead: false,
        death_time: 0.0,
        team: 0.0,
        repair_target: None,
        repair_lock: w.sim.strings.intern_str(""),
        blow_apart: false,
        chunks,
        zoom_step: 0.0,
        kick: Kick {
            rate: 0.0,
            hold: 0.0,
            offset: 0.0,
        },
        scale: StrId(scale),
        first_person: false,
        mounted: Some(false),
        gun_underwater: false,
        defer_muzzles: false,
        pending_muzzles: Vec::new(),
        random: false,
        has_remotes: false,
        weapons,
        selected: [0.0, 0.0],
        seen: vec![
            Seen {
                known: false,
                reloading: false,
                throwing: false
            };
            n
        ],
        ..Combat::default()
    };
    {
        let s = &mut w.sim;
        let u = s.store.unit.ensure(r);
        u.class_def = DefId(class);
        u.combat = combat;
    }
    answer(&mut w.sim, r)
}

/// Arsenal.select (:517).
pub(crate) fn select(c: &mut Combat, defs: &CombatDefs, i: usize) -> bool {
    super::weapons::select(c,&defs.weapons,i)
}

/// A field the battle sets on a combat (CombatFacade's
/// setters): 0 health, 1 zoomStep, 2 dead, 3 deathTime, 4 blowApart; and
/// what the battle's JavaScript keeps on a combat, which the units' phase
/// reads from the store: 5 mounted, 6 gunUnderwater, 7 team, 8 player,
/// 9 deferMuzzles, 10 whether it has a generator (random), 11 whether it
/// has recon droids (remotes).
pub(crate) fn cmb_set_in(w: &mut crate::world::owner::World, unit: u32, field: u32, value: f64) -> u32 {
    let Ok(code) = u8::try_from(field) else {
        return 0;
    };
    let Some(field) = F3CombatField::from_u8(code) else {
        return 0;
    };
    if w.combat.taken == Some(unit) {
        return 0;
    }
    let Some((_, body)) = w.sim.store.unit.at_mut(unit) else {
        return 0;
    };
    let c = &mut body.combat;
    match field {
        F3CombatField::Health => c.health = value,
        F3CombatField::ZoomStep => c.zoom_step = value,
        F3CombatField::Dead => c.dead = value != 0.,
        F3CombatField::DeathTime => c.death_time = value,
        F3CombatField::BlowApart => c.blow_apart = value != 0.,
        F3CombatField::Mounted => c.mounted = Some(value != 0.),
        F3CombatField::GunUnderwater => c.gun_underwater = value != 0.,
        F3CombatField::Team => c.team = value,
        F3CombatField::Player => c.player = value != 0.,
        F3CombatField::DeferMuzzles => c.defer_muzzles = value != 0.,
        F3CombatField::Random => c.random = value != 0.,
        F3CombatField::Remotes => c.has_remotes = value != 0.,
    }
    1
}

/// WeaponFacade settings validate their generated field and arsenal index.
/// A rejected command leaves the row intact and reports failure to its host.
pub(crate) fn cmb_weapon_set_in(w: &mut crate::world::owner::World, unit: u32, weapon: u32, field: u32, value: f64) -> u32 {
    let Ok(code) = u8::try_from(field) else {
        return 0;
    };
    let Some(field) = F3WeaponField::from_u8(code) else {
        return 0;
    };
    if w.combat.taken == Some(unit) {
        return 0;
    }
    let Some((_, body)) = w.sim.store.unit.at_mut(unit) else {
        return 0;
    };
    let Some(w) = body.combat.weapons.get_mut(weapon as usize) else {
        return 0;
    };
    match field {
        F3WeaponField::Reserve => w.reserve = value,
        F3WeaponField::Kick => w.kick = value,
        F3WeaponField::Clip => w.clip = value,
        F3WeaponField::Heat => w.heat = value,
        F3WeaponField::Floor => w.floor = value,
        F3WeaponField::Random => w.random = value != 0.,
        F3WeaponField::SpreadScale => w.spread_scale = value,
        F3WeaponField::YawSpreadOverride => w.yaw_spread_override = Some(value),
        F3WeaponField::ClearYawSpread => w.yaw_spread_override = None,
    }
    1
}

// ---- The battle, as the imports give it.

fn a3(v: &Vector3) -> Vec3 {
    [v.x, v.y, v.z]
}

/// The battle as the module's imports give it, for unit `unit`'s combat.
pub(crate) struct JsWorld<'w, 'a> {
    w: &'w mut crate::world::owner::World,
    unit: f64,
    r: Ref<Unit>,
    /// Whether he has recon droids (combat.remotes): without, no droid of
    /// his is out and nobody is asked.
    remotes: bool,
    team: f64,
    life: f64,
    character: Option<Ref<Character>>,
    human: bool,
    // Game.arcTargets snapshots one acquisition. Nested blasts can mutate
    // its victims, but cannot replace which index each later link names.
    arc: Option<Vec<super::live::ArcVictim>>,
    arc_weapon: Option<DefId>,
    recon: Option<crate::units::f3::WorldServices<'a>>,
}

impl<'w, 'a> JsWorld<'w, 'a> {
    pub(crate) fn with_services_in(w: &'w mut crate::world::owner::World, r: Ref<Unit>, unit: &Unit, combat: &Combat, recon: Option<crate::units::f3::WorldServices<'a>>) -> Self {
        Self { w,
            unit: r.slot as f64,
            r,
            remotes: combat.has_remotes,
            team: combat.team,
            life: unit.generation,
            character: unit.character,
            human: unit.human,
            arc: None,
            arc_weapon: None,
            recon,
        }
    }

    // Notifications can be emitted while the Unit is out of its slab. Keep
    // the invocation's gameplay life rather than reading an empty placeholder.
    fn key(&self) -> F3UnitKey {
        F3UnitKey {
            slot: self.r.slot,
            generation: self.r.gen,
            life: self.life,
        }
    }

    /// An import that runs the battle's code: the unit and his combat back
    /// in the store for it (JavaScript syncs from them first and gives his
    /// view back after), then out again as the battle left them.
    fn changing(&mut self, u: &mut Unit, c: &mut Combat, call: impl FnOnce(&mut crate::world::owner::World, Option<crate::units::f3::WorldServices<'_>>)) {
        put_in(self.w, self.r, std::mem::take(u), std::mem::take(c));
        // Native fire, repair and recursive deaths need committed state, but
        // no mirror reader ran. Keep their touched rows pending until an
        // actual foreign leaf or phase return consumes the publication.
        crate::units::f3::changed_in(self.w, self.r);
        call(self.w, self.recon.as_mut().map(crate::units::f3::WorldServices::reborrow));
        let (nu, nc) = take_in(self.w, self.r);
        *u = nu;
        *c = nc;
    }

    fn shot(&self, shot: &Shot) -> CbShot {
        let mut s = CbShot {
            unit: self.unit,
            weapon: shot.weapon as f64,
            ..CbShot::default()
        };
        match shot.kind {
            ShotKind::Round {
                yaw,
                pitch,
                charge,
                target_id,
                target_generation,
                admission,
            } => {
                s.kind = CbShotKind::Round;
                s.yaw = yaw;
                s.pitch = pitch;
                s.charge = charge;
                s.target_id = target_id;
                s.target_generation = target_generation;
                s.admission = admission;
            }
            ShotKind::Repair => s.kind = CbShotKind::Repair,
            ShotKind::MeleeStart { swing } => {
                s.kind = CbShotKind::MeleeStart;
                s.swing = swing;
            }
            ShotKind::MeleeHit | ShotKind::MeleeEnd => unreachable!("a swing's hit or end is not a shot the battle is told of"),
        }
        s
    }
}

impl JsWorld<'_, '_> {
    pub(crate) fn finish(mut self) {
        // Return the invocation's handle buffer even when the shot produced
        // no links. The next tick must not allocate another acquisition list.
        if let Some(targets) = self.arc.take() {
            crate::units::f3::put_arc_in(&mut self.w.units, self.r, targets);
        }
    }

    /// Give back a recon slot reserved for a launch that is refused.
    fn release_admission(&mut self, token: f64) {
        if let Some(services) = self.recon.as_mut() {
            if let Some(reservation) = services.recon.reservation(token) {
                services.recon.cancel(reservation);
            }
        }
    }
}

impl WeaponDraws for JsWorld<'_, '_> {
    fn draw(&mut self, weapon: u32) -> f64 {
        return crate::units::f3::random_draw_in(&mut self.w.units, self.r, Some(weapon));
    }

    fn legacy(&mut self, _weapon: u32) -> f64 {
        crate::units::f3::fail_in(&mut self.w.units);
        0.0
    }

    fn seeded(&mut self, _seed: f64, _value: f64) {}

    fn admit(&mut self, _weapon: u32) -> Admission {
        // CombatWorld.admitRemote: `remotes?.admitLaunch?.(weapon) ?? true`.
        if !self.remotes {
            return Admission::Yes;
        }

        return crate::units::f3::required_services!(&mut self.w.units; self.recon.as_mut(), Admission::No)
            .recon
            .reserve(&self.w.sim.store)
            .map_or(Admission::No, |r| Admission::Token(crate::recon::Authority::token(r)));
    }

    fn admit_visible(&mut self, weapon: u32, state: &mut Weapon) -> Admission {
        if !self.remotes {
            return Admission::Yes;
        }
        if let Some((class, _)) = crate::recon::module::weapon_opt_in(self.w, state.def) {
            if !self.w.remote_publishable(class) {
                self.w.record_fault(
                    crate::world::owner::FaultKind::UnpublishableRemote,
                    "recon droid class absent from wire registry",
                );
                return Admission::No;
            }
        }
        self.admit(weapon)
    }

    fn record_weapon_fault(&mut self, detail: &'static str) {
        self.w.record_fault(crate::world::owner::FaultKind::WeaponTick, detail);
    }
}

impl CombatWorld for JsWorld<'_, '_> {
    fn fire_permitted(&self) -> bool {
        if self.w.movement.family() == bfe_family::GameFamily::Swbf1 {
            return true;
        }
        if !self.w.movement.swbf2.fire_permitted(self.r.slot) {
            return false;
        }
        !self.w.space().is_some_and(|s| {
            crate::space::carried(self.w, self.r.slot, self.life)
                || s.terminal_feet(self.r.slot, self.life).is_some()
        })
    }

    fn cast(&mut self, origin: &Vector3, direction: &Vector3, far: f64, static_only: bool) -> Option<CastHit> {
        return crate::units::native::cast_static_masked_in(self.w, crate::units::f3::collision_world_in(&self.w.units), origin, direction, far, static_only, bfe_content::collision::mask::ORDNANCE).map(|h| CastHit {
            distance: h.distance,
            point: h.point,
            normal: h.normal,
        });
    }

    fn blast_blocked(&mut self, from: &Vector3, to: &Vector3) -> bool {
        let world = crate::units::f3::collision_world_in(&self.w.units);
        crate::units::native::blast_sight_blocked_in(self.w, world, [from.x, from.y, from.z], [to.x, to.y, to.z], None)
    }

    fn remote_of(&mut self, weapon: u32) -> Option<Droid> {
        // CombatWorld.remoteOf: `remotes?.of(weapon) || null`.
        if !self.remotes {
            return None;
        }

        let context = crate::recon::module::context_for_in(self.w, self.r, self.life)?;
        return crate::units::f3::required_services!(&mut self.w.units; self.recon.as_ref(), None)
            .recon
            .of(&self.w.sim.store, context, weapon)
            .map(|r| Droid(r.slot));
    }

    fn remote_enter(&mut self, droid: Droid, unit: &mut Unit, combat: &mut Combat) {
        combat.zoom_step = 0.0;
        self.changing(unit, combat, |w, authority| {
            let services = authority.unwrap();
            let authority = services.recon;
            let reference = w.sim.store.recon_droid.at(droid.0).expect("live remote droid").0;
            authority.enter(&mut w.sim.store, reference);
            crate::recon::module::publish_active_in(w, authority);
        });
        return;
    }

    fn remote_kill(&mut self, droid: Droid, unit: &mut Unit, combat: &mut Combat) {
        self.changing(unit, combat, |w, authority| {
            let mut services = authority.unwrap();
            let authority = services.recon;
            let reference = w.sim.store.recon_droid.at(droid.0).expect("live remote droid").0;
            crate::recon::module::with_native(w, None, authority, services.queries, services.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks), |authority, store, world| authority.kill(store, world, reference));
            crate::recon::module::publish_active_in(w, authority);
        });
        return;
    }

    fn remote_launch(&mut self, weapon: u32, origin: &Vector3, velocity: &Vector3, yaw: f64, team: f64, admission: Option<f64>, unit: &mut Unit, combat: &mut Combat) -> bool {
        // CombatWorld.remoteLaunch is a no-op for bots without a context,
        // even though their remote weapon still consumes its throw.
        let Some(context) = crate::recon::module::context_for_in(self.w, self.r, self.life) else { return true };
        let definition = combat.weapons[weapon as usize].def;
        let Some((class, immediate)) = crate::recon::module::weapon_opt_in(self.w, definition) else {
            if let Some(token) = admission {
                self.release_admission(token);
            }
            self.w.record_fault(crate::world::owner::FaultKind::UnpublishableRemote, "remote weapon has no prepared droid class");
            return false;
        };
        if !self.w.remote_publishable(class) {
            if let Some(token) = admission {
                self.release_admission(token);
            }
            self.w.record_fault(crate::world::owner::FaultKind::UnpublishableRemote, "recon droid class absent from wire registry");
            return false;
        }
        let (origin, velocity) = (*origin, *velocity);
        // From here the throw is spent whatever happens, as in the original game: no free droid
        // slot, or a launch the authority refuses, still uses it up. Only the two refusals above
        // (a droid that cannot be published) hand the throw back.
        if immediate {
            combat.zoom_step = 0.0;
        }
        self.changing(unit, combat, |w, authority| {
            let mut services = authority.unwrap();
            let authority = services.recon;
            let token = admission
                .and_then(|t| authority.reservation(t))
                .or_else(|| if admission.is_none() { authority.reserve(&w.sim.store) } else { None });
            if let Some(token) = token {
                if crate::recon::module::with_native(w, None, authority, services.queries, services.ai.as_mut().map(|ai|&mut **ai as &mut dyn crate::ai::owned::callbacks::Callbacks), |authority, store, world| authority.launch(store, world, context, token, class, weapon, origin, velocity, yaw, team, immediate, ))
                    .is_err()
                {
                    authority.cancel(token);
                    crate::units::f3::fail_in(&mut w.units);
                    return;
                }
                crate::recon::module::publish_active_in(w, authority);
            }
        });
        true
    }

    fn lock_on(&mut self, eye: &Vector3, dir: &Vector3, _weapon: u32, tool: &Weapon, current: Option<RepairTarget>, held: bool, team: f64) -> Option<RepairTarget> {
        let defs = defs_in(&mut self.w.combat);
        let definition = &tool.level(defs.weapons.class(tool.def)).repair;
        return crate::units::f3_props::lock_on_in(self.w,
            *eye,
            *dir,
            definition,
            current,
            held,
            team,
            crate::units::f3::required_services!(&mut self.w.units; self.recon.as_mut(), None).reborrow(),
        );
    }

    fn lock_key(&mut self, target: Option<RepairTarget>) -> StrId {
        match target {None=>crate::units::f3::empty_text_in(&self.w.units),Some(target)=>crate::units::f3_props::lock_key_in(self.w,target)}
    }

    fn repair(&mut self, weapon: u32, target: Option<RepairTarget>, team: f64, unit: &mut Unit, combat: &mut Combat) -> bool {
        let defs = defs_in(&mut self.w.combat);
        let tool = &combat.weapons[weapon as usize];
        let definition = &tool.level(defs.weapons.class(tool.def)).repair;
        let mut done = false;
        let repairer = self.r;
        self.changing(unit, combat, |w, services| {
            done = crate::units::f3_props::repair_in(w, target, definition, team, repairer, crate::units::f3::required_services!(&mut w.units; services, ()));
        });
        return done;
    }

    fn lock_pick(&mut self, _weapon: u32, launcher: &Weapon, origin: &Vector3, dir: &Vector3, held: bool) -> LockPick {
        return crate::units::f3_sensors::lock_pick_in(self.w, self.r, self.life, self.team, launcher, origin, dir, held);
    }

    fn fire_round(&mut self, from: &Vector3, dir: &Vector3, shot: &Shot, _bind: bool, _selected: Option<(f64, f64)>, unit: &mut Unit, combat: &mut Combat) {
        let weapon = &combat.weapons[shot.weapon as usize];
        let service = crate::units::f3::weapon_service_in(&self.w.units, weapon.def, weapon.level);
        let secondary = crate::units::f3::secondary_ordnance_for_shot_in(
            &mut self.w.units,
            self.r.slot,
            shot.weapon as usize,
            weapon.def,
            weapon.level,
        );
        let ShotKind::Round { target_id, target_generation, .. } = shot.kind else { return };
        let (from, direction, owner) = (a3(from), a3(dir), OrdnanceOwner::Unit(self.r));
        self.changing(unit, combat, |w, recon| {
            let mut world = crate::ordnance::module::JsWorld::with_services(w, recon);
            // Definitions are immutable during this phase. The shooter is
            // back in the store before F1 can emit instant-hit callbacks.
            let mut cx = crate::ordnance::Cx::new(&mut world);
            {
                service.fire(&mut cx, from, direction, owner, target_id, target_generation);
                if let Some(sec_def) = secondary {
                    cx.fire_round(
                        sec_def,
                        from,
                        direction,
                        owner,
                        None,
                        None,
                        BeamSource::Null,
                        service.channel,
                        Some(target_id),
                        Some(target_generation),
                    );
                }
            }
            world.finish();
        });
        return;
    }

    fn dispense(&mut self, weapon: u32, most: f64, origin: &Vector3, velocity: &Vector3, yaw: f64, team: f64, unit: &mut Unit, combat: &mut Combat) -> bool {
        let w = &combat.weapons[weapon as usize];
        let service = crate::units::f3::weapon_service_in(&self.w.units, w.def, w.level);
        let Some(def) = service.item else {
            self.w.record_fault(crate::world::owner::FaultKind::UnpublishableItem, "dispenser has no prepared item definition");
            return false;
        };
        if !self.w.item_publishable(def.0) {
            self.w.record_fault(crate::world::owner::FaultKind::UnpublishableItem, "dispenser item absent from wire registry");
            return false;
        }
        // Borrow buffers out of the sidecar before F1 can recursively
        // damage or publish items. No binding borrow crosses that work.
        let mut frame = crate::units::f3::items_in(&mut self.w.units).take(self.r.slot, self.life, w.def, w.level as u32);
        let (origin, velocity, owner) = (a3(origin), a3(velocity), ItemOwner::Unit(self.r));
        let mut made = false;
        self.changing(unit, combat, |w, recon| {
            let mut world = crate::ordnance::module::JsWorld::with_services(w, recon);
            let mut cx = crate::ordnance::Cx::new(&mut world);
            made = service.dispense(&mut cx, frame.key, &mut frame.work, &mut frame.spare, most, origin, velocity, yaw, owner, team);
            world.finish();
        });
        crate::units::f3::items_in(&mut self.w.units).restore(frame);
        if !made
            && self.w.movement.family() == bfe_family::GameFamily::Swbf2
            && service.item.is_some_and(|d| crate::ordnance::module::is_turret_item_in(&self.w.ordnance, d))
        {
            crate::ordnance::module::record_deploy_refused_in(&mut self.w.ordnance, self.r.slot, self.life as u32);
        }
        return made;
    }

    fn detonator_deployed(&mut self, weapon: u32, combat: &Combat) -> bool {
        if self.w.movement.family() != bfe_family::GameFamily::Swbf2 {
            return false;
        }
        let w = &combat.weapons[weapon as usize];
        let Some(key) = crate::units::f3::items_in(&mut self.w.units).owned_key(self.r.slot, self.life, w.def, w.level as u32) else {
            return false;
        };
        let store = &self.w.sim.store;
        store
            .items
            .owned
            .get(key)
            .is_some_and(|list| list.iter().any(|&r| store.item.get(r).is_some_and(|i| i.mine && i.gone != Some(true))))
    }

    fn detonator_trigger(&mut self, weapon: u32, unit: &mut Unit, combat: &mut Combat) -> bool {
        if self.w.movement.family() != bfe_family::GameFamily::Swbf2 {
            return false;
        }
        let w = &combat.weapons[weapon as usize];
        if crate::units::f3::items_in(&mut self.w.units)
            .owned_key(self.r.slot, self.life, w.def, w.level as u32)
            .is_none()
        {
            return false;
        }
        let mut frame = crate::units::f3::items_in(&mut self.w.units).take(self.r.slot, self.life, w.def, w.level as u32);
        let mut count = 0usize;
        self.changing(unit, combat, |w, recon| {
            let mut world = crate::ordnance::module::JsWorld::with_services(w, recon);
            let mut cx = crate::ordnance::Cx::new(&mut world);
            count = cx.trigger_all_prepared(frame.key, &mut frame.work);
            world.finish();
        });
        crate::units::f3::items_in(&mut self.w.units).restore(frame);
        if count > 0 {
            crate::units::f3::end_spawn_on_attack_in(&mut self.w.units, self.r.slot, unit.human);
        }
        count > 0
    }

    fn throw_started(&mut self, unit: &Unit) {
        crate::units::f3::end_spawn_on_attack_in(&mut self.w.units, self.r.slot, unit.human);
    }

    fn melee_strike(&mut self, unit: &mut Unit, combat: &mut Combat) {
        // Commit the attacker before a defender's damage can recursively
        // explode. The candidate buffer belongs to this invocation's Unit.
        let (owner, origin, aim, source) = (self.r, combat.origin, combat.aim_dir, a3(&unit.position()));
        self.changing(unit, combat, |w, recon| crate::units::f3_sensors::melee_in(w, owner, origin, aim, source, recon));
        return;
    }

    fn observe_arc_weapon(&mut self, weapon: DefId) {
        self.arc_weapon = self.w.units.infantry.as_ref().map(|_| weapon);
    }
    fn arc_targets(&mut self) -> Vec<ArcTarget> {
        unreachable!("native arc acquisition requires retained scratch");
    }

    fn damage_scale(&mut self, attacker: Attacker) -> Option<f64> {
        super::powers::world::damage_scale_in(self.w, attacker, super::powers::LifeKey::from(&self.key()))
    }

    fn ai_damage_threshold(&self, attacker: Attacker) -> f64 {
        let Some((key, fraction)) = self.w.battle.unit_ai_damage_thresholds.get(&self.r.slot) else { return 0. };
        if *key != self.key() { return 0.; }
        let ai = match attacker {
            Attacker::Unit(r) if r == self.r => !self.human,
            _ => crate::space::attacker_is_ai(self.w, attacker),
        };
        if ai { *fraction } else { 0. }
    }

    fn battle_family(&self) -> bfe_family::GameFamily {
        self.w.movement.family()
    }

    fn spawn_protected(&self, unit: &Unit) -> bool {
        crate::units::f3::spawn_protected_in(&self.w.units, self.r.slot, unit)
    }

    fn arc_targets_into(&mut self, out: &mut Vec<ArcTarget>) {
        let targets = self.arc.get_or_insert_with(|| crate::units::f3::take_arc_in(&mut self.w.units, self.r));
        crate::units::f3_sensors::arc_targets_in(self.w,
            self.r,
            self.team,
            self.human,
            out,
            targets,
            crate::units::f3::required_services!(&mut self.w.units; self.recon.as_ref(), ()).recon,
        );
    }

    fn hurt_arc_target(&mut self, index: usize, amount: f64, from: &Vector3, unit: &mut Unit, combat: &mut Combat) {
        let victim = self.arc.as_ref().expect("acquired arc targets")[index];
        let (owner, from) = (self.r, *from);
        if let (Some(weapon), super::live::ArcVictim::Unit(target)) = (self.arc_weapon, victim) {
            self.changing(unit, combat, |w, recon| {
                use crate::units::infantry::contact::Impact;
                let observed = Impact::power(w, target, owner, weapon, [from.x, from.y, from.z]);
                let previous = observed.and_then(|hit| hit.enter(w));
                super::live::arc_hit_in(w, victim, amount, from, owner, recon);
                if let Some(hit) = observed {
                    hit.finish(w, previous);
                }
            });
            return;
        }
        // Commit the shooter before a link can kill a mine or start a
        // class blast that reaches back into this same combat.
        self.changing(unit, combat, |w, recon| super::live::arc_hit_in(w, victim, amount, from, owner, recon));
        return;
    }

    fn apply_burn_arc_target(&mut self, index: usize, dps: f64, seconds: f64, effect: Option<&str>) {
        if self.w.movement.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        let Some(super::live::ArcVictim::Unit(target)) = self.arc.as_ref().and_then(|a| a.get(index).copied()) else {
            return;
        };
        let Some((victim_life, victim_team, victim_human, protected)) = self
            .w
            .sim
            .store
            .unit
            .get(target)
            .filter(|u| u.alive && !u.dead && !u.removed)
            .map(|u| (
                super::powers::LifeKey::of(target, u),
                u.team,
                u.human,
                crate::units::f3::spawn_protected_in(&self.w.units, target.slot, u),
            ))
        else {
            return;
        };
        if protected {
            return;
        }
        let ff = crate::units::f3::friendly_fire_in(&self.w.units);
        if super::impacts::team_damage(self.team, self.human, victim_team, victim_human, ff) <= 0.0 {
            return;
        }
        let fx_id = effect.filter(|s| !s.is_empty()).map(|s| self.w.sim.strings.intern_str(s));
        let attacker_life = super::powers::LifeKey::from(&self.key());
        if dps == 0.0 {
            if let (Some(powers), Some(effect)) = (self.w.combat.powers.as_deref_mut(), fx_id) {
                powers.show_smolder(attacker_life, victim_life, effect, seconds);
            }
            return;
        }
        self.w.combat.power_effects.reserve(target.slot as usize + 1);
        self.w.combat.power_effects.ignite(victim_life, attacker_life, dps, seconds, fx_id);
    }

    fn emit_swbf2_effect(&mut self, name: &str, position: &Vector3, forward: Option<&Vector3>, duration: Option<f64>) {
        crate::units::f3::push_swbf2_effect_in(
            self.w,
            name,
            a3(position),
            forward.map(a3),
            duration,
            None,
        );
    }

    fn has_lightning(&mut self, _name: &str) -> bool {
        unreachable!("native lightning requires a prepared weapon service");
    }

    fn has_lightning_for(&mut self, definition: DefId, level: f64, _name: &str) -> bool {
        return crate::units::f3::weapon_service_in(&self.w.units, definition, level).has_lightning;
    }

    fn headshot_effect(&mut self, point: &Vector3) {
        F3EffectNotice {
            key: self.key(),
            effect: F3Effect::Headshot,
            position: a3(point),
        }
        .emit(&mut self.w.sim.events);
    }

    fn headshot_credit(&mut self, previous: Attacker) {
        // Game.onHitUnit credits the previous attacker, before damage replaces
        // it. The victim itself may be out of the slab during that decision.
        let character = match previous {
            Attacker::Unit(_) | Attacker::Player => {
                let r = match previous {
                    Attacker::Unit(r) => r,
                    _ => crate::units::f3::viewpoint_in(&self.w.units),
                };
                if r == self.r {
                    self.character
                } else {
                    self.w.sim.store.unit.get(r).and_then(|u| u.character)
                }
            }
            Attacker::OwnerSnapshot(r) => self.w.sim.store.owner_snapshot.get(r).and_then(|o| o.character),
            // Hulls and turrets have no Character of their own. A null credit
            // does not create or change any BattleStats record.
            _ => None,
        };
        if crate::battle::f4_core::active_in(&mut self.w.battle) {
            crate::battle::f4_core::achievement_in(self.w, character, F4CommandOp::Headshot);
        } else if let Some(character) = character { import_f3_head_credit(&F3HeadCredit { character }); }
    }

    fn fired(&mut self, shot: &Shot, unit: &mut Unit, combat: &mut Combat) {
        crate::units::f3::end_spawn_on_attack_in(&mut self.w.units, self.r.slot, unit.human);
        // instrument.onFired is a pure notice. Capture its origin and life
        // now; later separation or reuse must not change the journal row.
        crate::wire::shots::native_observe_in(self.w, self.r.slot as f64, unit.generation, unit.generation);
        F3ShotNotice {
            key: F3UnitKey::of(self.r, unit),
            shot: self.shot(shot),
            position: super::live::origin(unit, combat),
            direction: combat.shot_dir,
            team: unit.team,
        }
        .emit(&mut self.w.sim.events);
        return;
    }

    fn damaged(&mut self, amount: f64, attacker: Attacker, info: &DamageInfo, _source: Option<Vector3>, unit: &mut Unit, _combat: &mut Combat) {
        // instrument.onDamaged keeps the authored amount/scale fields as
        // well as actual health damage. Preserve absent and null points.
        let (attacker_ref, attacker_team) = super::live::attribution_in(self.w, attacker, self.r, unit);
        let point_state = match info.point {
            None => F3OptionalState::Absent,
            Some(None) => F3OptionalState::Null,
            Some(Some(_)) => F3OptionalState::Value,
        };
        let point = info.point.flatten().map_or([0.0; 3], |p| a3(&p));
        F3DamageNotice {
            key: F3UnitKey::of(self.r, unit),
            amount,
            attacker,
            has_attacker_ref: attacker_ref.is_some(),
            attacker_ref: attacker_ref.unwrap_or_default(),
            attacker_team,
            position: a3(&unit.position()),
            team: unit.team,
            info: F3DamageInfo {
                explosion: info.explosion,
                amount: info.amount,
                typed: info.typed,
                generic: info.generic,
                known: info.known,
                point_state,
                point,
                source_present: _source.is_some(),
                source: _source.map_or([0.0; 3], |p| a3(&p)),
            },
        }
        .emit(&mut self.w.sim.events);
        return;
    }

    fn died(&mut self, unit: &mut Unit, combat: &mut Combat) {
        // DroidekaAnimator.die marks the body on the damage tick, before
        // UnitFactory.onDeath. A blown-apart body skips that animator call.
        if !combat.blow_apart {
            if let UnitBody::Droideka(body) = &mut unit.soldier {
                body.dead = true;
            }
        }
        // UnitFactory.onDeath changes life flags before Game.onDeath.
        // Character bookkeeping must finish before the drop's RNG draw.
        unit.alive = false;
        unit.dead = true;
        unit.dead_time = 0.0;
        if unit.seat.is_some() {
            // Game.onDeath calls leaveKilled before Character credit and
            // item drops. A gunner falls from the last native rider pose.
            let reference = self.r;
            self.changing(unit, combat, |w, services| {
                crate::vehicles::module::f2::live_seats::leave_killed_in(w, reference, crate::units::f3::required_services!(&mut w.units; services, ()));
            });
        }
        if let UnitBody::Soldier(body) = &mut unit.soldier {
            if body.air == Some(Air::Jet) {
                body.air = Some(Air::Fall);
                body.posture = Posture::Stand;
                body.state_time = 0.0;
            }
        }
        let key = F3UnitKey::of(self.r, unit);
        let attacker = combat.last_attacker;
        let (attacker_ref, attacker_team) = super::live::attribution_in(self.w, attacker, self.r, unit);
        let killer = super::live::character_in(self.w, attacker, self.r, unit);
        let credit = F3DeathCredit {
            key: F3UnitKey::of(self.r, unit),
            unit: self.r,
            killer,
            relation: if killer.is_some() { crate::units::f3::relation_in(&self.w.units, attacker_team, unit.team) } else { 0.0 },
        };
        let mut controller = None;
        self.changing(unit, combat, |w, services| {
            if crate::battle::f4_core::owns_lifecycle_in(&mut w.battle) {
                controller=crate::battle::f4_core::died_in(w, credit.unit,credit.killer,credit.relation,crate::units::f3::required_services!(&mut w.units; services,()));
            } else {
                crate::units::f3::foreign_barrier_in(w);
                controller=import_f3_death_credit(&credit).controller;
            }
        });
        unit.controller = controller;
        // A quiet exit (a hero take, a change of unit, spectating) is no death: no death record, no kill line,
        // and its body drops nothing.
        if self.w.battle.quiet_exit == Some(self.r) {
            return;
        }
        F3DeathNotice {
            key,
            attacker,
            has_attacker_ref: attacker_ref.is_some(),
            attacker_ref: attacker_ref.unwrap_or_default(),
            attacker_team,
            position: a3(&unit.position()),
            team: unit.team,
        }
        .emit(&mut self.w.sim.events);
        let (class, mut position, velocity, yaw) = (unit.class_def, a3(&unit.position()), a3(&unit.velocity()), unit.aim_yaw());
        position[1] += 1.048;
        // Items.dropFor draws once even when the authored list is empty.
        // The retained immutable list has no sidecar borrow across spawn.
        let drops = crate::units::f3::items_in(&mut self.w.units).drops(class);
        self.changing(unit, combat, |w, recon| {
            let mut world = crate::ordnance::module::JsWorld::with_services(w, recon);
            let mut cx = crate::ordnance::Cx::new(&mut world);
            {
                cx.drop_for(&drops, position, velocity, yaw);
            }
            world.finish();
        });
        return;
    }

    fn blown_apart(&mut self, health: f64, unit: &mut Unit, combat: &mut Combat) {
        // A quiet exit leaves whole: no death blast, no pieces.
        if self.w.battle.quiet_exit == Some(self.r) {
            combat.blow_apart = false;
            return;
        }
        let reference = self.r;
        self.changing(unit, combat, |w, recon| super::live::blow_apart_in(w, reference, health, recon));
        return;
    }

    fn respawn(&mut self, unit: &mut Unit, combat: &mut Combat) {
        if crate::battle::f4_tail::owns_player_in(self.w, self.r) {
            self.changing(unit,combat,|w, services| crate::battle::f4_tail::auto_respawn_in(w, services.expect("native player body services")));
            return;
        }
        // PlayerCombat.onRespawn only notifies the host. Deliver it after
        // the owning phase, when its canonical health is already published.

        F3BodyNotice {
            key: self.key(),
            event: F3BodyEvent::Respawn,
            health: combat.health,
        }
        .emit(&mut self.w.sim.events);
        return;
    }

    fn presentation(&mut self, event: &Presentation) {
        let empty = crate::units::f3::empty_text_in(&self.w.units);
        let mut notice = F3Presentation {
            key: self.key(),
            bank: empty,
            name: empty,
            ..Default::default()
        };
        match event {
            Presentation::WeaponAction {
                definition,
                action,
                posture,
                prepare,
                ..
            } => {
                notice.kind = F3PresentKind::WeaponAction;
                notice.action = Some(present_action(action));
                notice.bank = crate::units::f3::weapon_service_in(&self.w.units, *definition, 0.0).bank;
                notice.posture = posture.map(|p| match p {
                    "prone" => Posture::Prone,
                    "crouch" => Posture::Crouch,
                    _ => Posture::Stand,
                });
                notice.prepare = *prepare;
            }
            Presentation::EndWeaponAction { action } => {
                notice.kind = F3PresentKind::EndWeaponAction;
                notice.action = action.map(present_action);
            }
            Presentation::Lightning {
                definition,
                level,
                from,
                to,
                charge,
                channel,
                ..
            } => {
                notice.kind = F3PresentKind::Lightning;
                notice.name = crate::units::f3::weapon_service_in(&self.w.units, *definition, *level).lightning;
                notice.from = a3(from);
                notice.to = a3(to);
                notice.charge = *charge;
                notice.channel = *channel;
            }
        }
        notice.emit(&mut self.w.sim.events);
        return;
    }

    fn next_gun(&mut self, unit: &mut Unit, _combat: &mut Combat) -> Option<Vector3> {
        match crate::units::muzzles::next_gun_in(&mut self.w.units, self.r.slot, unit) {
            Some(point) => point,
            None => { crate::units::f3::fail_in(&mut self.w.units); None }
        }
    }

    fn gun_at(&mut self, selected: (f64, f64)) -> Option<Vector3> {
        match crate::units::muzzles::gun_at_in(&mut self.w.units, self.r.slot, selected) {
            Some(point) => point,
            None => { crate::units::f3::fail_in(&mut self.w.units); None }
        }
    }

    // The shooter is out of the slab here, so the unit ray passes over him
    // without a separate exclusion. Soldiers are met where the network
    // player's screen showed them, as his bolts are. As in the 2004 game the
    // aim ray passes through a droideka's raised shield to the body behind.
    fn aim_reach(&mut self, unit: &Unit, origin: &Vector3, direction: &Vector3, far: f64, channel: f64) -> f64 {
        let wall = self.cast(origin, direction, far, false).map_or(far, |hit| hit.distance);
        let tick = crate::units::f3_sensors::view_tick_in(self.w, self.r, unit.generation,
            unit.network_human == Some(true), unit.alive, unit.seat.is_some(), channel);
        crate::units::f3_sensors::ordnance_raycast_in(self.w, a3(origin), a3(direction), wall,
            OrdnanceOwner::Unit(self.r), tick, None, None, false).map_or(wall, |hit| hit.distance)
    }

    fn turn_guns(&mut self, unit: &mut Unit, target: Option<&Vector3>, dt: f64) {
        if !crate::units::muzzles::turn_guns_in(&mut self.w.units, self.r.slot, unit, target, dt) {
            crate::units::f3::fail_in(&mut self.w.units);
        }
    }

    fn gun_along(&mut self, selected: (f64, f64)) -> Option<Vector3> {
        match crate::units::muzzles::gun_along_in(&mut self.w.units, self.r.slot, selected) {
            Some(along) => along,
            None => { crate::units::f3::fail_in(&mut self.w.units); None }
        }
    }

    fn bot_target_point(&mut self) -> Option<Vector3> {
        let target = crate::units::f3::bot_target_in(&self.w.units, self.r.slot).flatten()?;
        Some(crate::units::f3_fleet::aim_in(self.w, target))
    }

    fn shield_hit(&mut self, taken: f64, left: f64, _source: Option<Vector3>, explosion: bool) {
        F3ShieldNotice {
            key: self.key(),
            taken,
            left,
            explosion,
            source_present: _source.is_some(),
            source: _source.map_or([0.0; 3], |p| a3(&p)),
        }
        .emit(&mut self.w.sim.events);
        return;
    }

    fn draw_combat(&mut self, generator: bool) -> f64 {
        if !generator { crate::units::f3::fail_in(&mut self.w.units); return 0.; }
        return crate::units::f3::random_draw_in(&mut self.w.units, self.r, None);
    }

    fn text(&self, _id: StrId) -> String {
        unreachable!("native explosions require prepared health scales");
    }
}

// PlayerCombat uses this finite action vocabulary; an action is never a
// content lookup or a newly allocated String on the owned phase path.
fn present_action(name: &str) -> F3WeaponAction {
    match name {
        "reload" => F3WeaponAction::Reload,
        "shoot2" => F3WeaponAction::Shoot2,
        "shoot3" => F3WeaponAction::Shoot3,
        "shoot" => F3WeaponAction::Shoot,
        _ => unreachable!("weapon action"),
    }
}

/// Copy the generation-qualified network edge into retained native controls.
pub(crate) fn edge(e: &CbEdge) -> Edge {
    Edge {
        button: e.button,
        id: e.id,
        late: e.late,
        aim_yaw: e.aim_yaw,
        aim_pitch: e.aim_pitch,
    }
}

impl CombatOwner {
    fn lend_body(store: &mut Store, taken: &mut Option<u32>, r: Ref<Unit>) -> Unit {
        let unit = store.unit.lend(r).expect("a unit the store holds");
        *taken = Some(r.slot);
        unit
    }
}

impl CombatOwner {
    fn restore_body(store: &mut Store, taken: &mut Option<u32>, r: Ref<Unit>, unit: Unit) {
        store.unit.restore(r,unit).unwrap_or_else(|_| panic!("return the same owned unit"));
        *taken = None;
    }
}

impl Content {
    fn definitions(&self) -> Rc<CombatDefs> {
        self.defs.clone()
    }
    fn zoom(&self, c: &mut Combat) -> f64 {
        super::combat::zoom_factor(c, &self.defs)
    }
    fn blast_packet(&self, id: u32) -> super::impacts::BlastPacket {
        self
            .explosion_packets
            .get(id as usize)
            .copied()
            .unwrap_or_else(|| super::impacts::BlastPacket::read(&Js::Undefined))
    }
    fn weapon_for_family(&mut self, family: bfe_family::GameFamily, id: u32, value: Js) -> u32 {
        let class = WeaponClass::new_for_family(family, obj_of(value));
        let faults = class.data_faults();
        Rc::make_mut(&mut self.defs).weapons.set(DefId(id), class);
        faults
    }
    fn class(&mut self, id: u32, value: Js) {
        let class = obj_of(value);
        Rc::make_mut(&mut self.defs).set_class(DefId(id), class);
    }
    fn explosion(&mut self, id: u32, value: Js) {
        let v = value;
        let packet = super::impacts::BlastPacket::read(&v);
        let packets = &mut self.explosion_packets;
        if packets.len() <= id as usize {
            packets.resize_with(id as usize + 1, || super::impacts::BlastPacket::read(&Js::Undefined));
        }
        packets[id as usize] = packet;
    }
}


pub(crate) fn defs_ref(owner:&CombatOwner)->&CombatDefs { &owner.content.as_ref().expect("prepared combat content").defs }

/// Tests give a prepared battle one more weapon class (`fields` over a cannon).
#[cfg(test)]
pub(crate) fn test_weapon(owner: &mut CombatOwner, fields: &[(&str, f64)]) -> DefId {
    let defs = Rc::make_mut(&mut content(owner).defs);
    let id = DefId(u32::try_from(defs.weapons.classes.len()).expect("few weapon classes"));
    let mut all = vec![("base".into(), Js::Str("cannon".into()))];
    all.extend(fields.iter().map(|(k, v)| ((*k).into(), Js::Num(*v))));
    defs.weapons.set(id, WeaponClass::new(Rc::new(JsObj { fields: all, def: None })));
    id
}

#[cfg(test)]
pub(crate) fn test_weapon_js(owner: &mut CombatOwner, fields: &[(&str, Js)]) -> DefId {
    let defs = Rc::make_mut(&mut content(owner).defs);
    let id = DefId(u32::try_from(defs.weapons.classes.len()).expect("few weapon classes"));
    let mut all = vec![("base".into(), Js::Str("cannon".into()))];
    all.extend(fields.iter().map(|(k, v)| ((*k).into(), v.clone())));
    defs.weapons.set(id, WeaponClass::new(Rc::new(JsObj { fields: all, def: None })));
    id
}

#[cfg(test)]
#[test]
fn a_lethal_arc_keeps_the_casting_weapon_in_the_mission_journal() {
    use crate::{
        battle::script::tests::{combat_arena, tick_world},
        units::infantry::contact::{Cause, Weapon},
    };

    let mut world = combat_arena();
    let member = |team| {
        world.sim.store.unit.iter()
            .find(|(_, u)| u.team == team && u.alive && !u.dead && !u.removed)
            .unwrap().0
    };
    let caster = member(1.);
    let victim = member(2.);
    world.sim.store.unit.get_mut(victim).unwrap().combat.health = 1.;
    let definition = world.sim.store.unit.get(caster).unwrap().combat.weapons[0].def;
    crate::units::f3::with_services_in(&mut world, |world, services| {
        let (mut unit, mut combat) = take_in(world, caster);
        let from = unit.position();
        let mut scene = JsWorld::with_services_in(world, caster, &unit, &combat, services);
        scene.observe_arc_weapon(definition);
        scene.arc_targets_into(&mut Vec::new());
        let index = scene.arc.as_ref().unwrap().iter().position(|v|
            matches!(v, super::live::ArcVictim::Unit(r) if *r == victim)
        ).expect("the arc acquired the opposing soldier");
        scene.hurt_arc_target(index, 10., &from, &mut unit, &mut combat);
        scene.finish();
        put_in(world, caster, unit, combat);
    });
    tick_world(&mut world, 1. / 60.);
    let (death, rest) = world.mission_view().unwrap().host.deaths.split_first().unwrap();
    assert!(rest.is_empty());
    assert_eq!(death.killer.map(|life| life.slot), Some(caster.slot));
    assert_eq!(death.victim.slot, victim.slot);
    assert_eq!(death.cause, Some(Cause::Power { definition: definition.0 }));
    assert_eq!(death.weapon, Some(Weapon::RangedClass(definition)));
}

#[cfg(test)]
#[test]
fn swbf2_burn_arc_target_respects_friendly_fire_policy() {
    use crate::battle::script::tests::combat_arena;

    let mut world = combat_arena();
    world.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
    let team1: Vec<Ref<Unit>> = world
        .sim
        .store
        .unit
        .iter()
        .filter(|(_, u)| u.team == 1.0 && u.alive && !u.dead && !u.removed)
        .map(|(r, _)| r)
        .collect();
    assert!(team1.len() >= 2, "arena needs at least two team-1 soldiers");
    let caster = team1[0];
    let ally = team1[1];
    let ally_life = super::powers::LifeKey::of(ally, world.sim.store.unit.get(ally).unwrap());

    // Friendly fire OFF: igniting a teammate must do nothing.
    crate::units::f3::set_friendly_fire_for_test_in(&mut world.units, false);
    crate::units::f3::with_services_in(&mut world, |world, services| {
        let (unit, combat) = take_in(world, caster);
        let mut scene = JsWorld::with_services_in(world, caster, &unit, &combat, services);
        scene.arc = Some(vec![super::live::ArcVictim::Unit(ally)]);
        scene.apply_burn_arc_target(0, 25.0, 2.0, None);
        scene.finish();
        put_in(world, caster, unit, combat);
    });
    assert!(
        world.combat.power_effects.burning(ally_life).is_none(),
        "teammate must not be ignited when friendly fire is off"
    );

    // Friendly fire ON: igniting a teammate applies burn.
    crate::units::f3::set_friendly_fire_for_test_in(&mut world.units, true);
    crate::units::f3::with_services_in(&mut world, |world, services| {
        let (unit, combat) = take_in(world, caster);
        let mut scene = JsWorld::with_services_in(world, caster, &unit, &combat, services);
        scene.arc = Some(vec![super::live::ArcVictim::Unit(ally)]);
        scene.apply_burn_arc_target(0, 25.0, 2.0, None);
        scene.finish();
        put_in(world, caster, unit, combat);
    });
    assert!(
        world.combat.power_effects.burning(ally_life).is_some(),
        "teammate should ignite when friendly fire is on"
    );
}

#[cfg(test)]
#[test]
fn swbf2_incinerator_attaches_a_visual_without_extending_a_damaging_burn() {
    use super::powers::{self, LifeKey};
    let mut world = crate::battle::script::tests::combat_arena();
    world.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
    let member = |team| world.sim.store.unit.iter()
        .find(|(_, u)| u.team == team && u.alive && !u.dead && !u.removed)
        .map(|(r, u)| LifeKey::of(r, u)).unwrap();
    let caster = member(1.0);
    let victim = member(2.0);
    powers::install_in(&mut world, 128, [], |_| None).unwrap();
    let name = world.sim.strings.intern_str("inv_disperse");
    let pulse = |world: &mut crate::world::owner::World| {
        crate::units::f3::with_services_in(world, |world, services| {
            let (unit, combat) = take_in(world, caster.reference());
            let mut scene = JsWorld::with_services_in(world, caster.reference(), &unit, &combat, services);
            scene.arc = Some(vec![super::live::ArcVictim::Unit(victim.reference())]);
            scene.apply_burn_arc_target(0, 0.0, 1.5, Some("inv_disperse"));
            scene.finish();
            put_in(world, caster.reference(), unit, combat);
        });
    };
    pulse(&mut world);
    let mut out = Vec::new();
    powers::drain_published_in(&mut world, &mut out);
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].caster, out[0].target, out[0].burn), (caster, Some(victim), Some((name, 1.5))));
    assert!(world.combat.power_effects.burning(victim).is_none());

    world.combat.power_effects.ignite(victim, victim, 4., 0.25, None);
    let existing = world.combat.power_effects.burning(victim).unwrap();
    pulse(&mut world);
    assert_eq!(world.combat.power_effects.burning(victim), Some(existing));
}

#[cfg(test)]
#[test]
fn swbf2_burn_arc_target_respects_spawn_protection() {
    use crate::battle::script::tests::combat_arena;

    let mut world = combat_arena();
    world.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
    let caster = world.sim.store.unit.iter()
        .find(|(_, u)| u.team == 1.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    let victim = world.sim.store.unit.iter()
        .find(|(_, u)| u.team == 2.0 && u.alive && !u.dead && !u.removed)
        .unwrap().0;
    world.sim.store.unit.get_mut(victim).unwrap().human = true;
    let victim_life = super::powers::LifeKey::of(victim, world.sim.store.unit.get(victim).unwrap());

    crate::units::f3::set_tick_in(&mut world.units, 0);
    crate::units::f3::set_spawn_protection_in(&mut world.units, 3);
    crate::units::f3::note_spawn_in(&mut world.units, victim.slot);
    crate::units::f3::with_services_in(&mut world, |world, services| {
        let (unit, combat) = take_in(world, caster);
        let mut scene = JsWorld::with_services_in(world, caster, &unit, &combat, services);
        scene.arc = Some(vec![super::live::ArcVictim::Unit(victim)]);
        scene.apply_burn_arc_target(0, 25.0, 2.0, None);
        scene.finish();
        put_in(world, caster, unit, combat);
    });
    assert!(
        world.combat.power_effects.burning(victim_life).is_none(),
        "spawn-protected player must not be ignited"
    );

    crate::units::f3::set_tick_in(&mut world.units, 180);
    crate::units::f3::with_services_in(&mut world, |world, services| {
        let (unit, combat) = take_in(world, caster);
        let mut scene = JsWorld::with_services_in(world, caster, &unit, &combat, services);
        scene.arc = Some(vec![super::live::ArcVictim::Unit(victim)]);
        scene.apply_burn_arc_target(0, 25.0, 2.0, None);
        scene.finish();
        put_in(world, caster, unit, combat);
    });
    assert!(
        world.combat.power_effects.burning(victim_life).is_some(),
        "player ignites once spawn protection ends"
    );
}

#[cfg(test)]
#[test]
fn unpublishable_item_and_remote_are_refused_at_creation_and_counted() {
    use crate::gen::{WireStoreDefinition, WireStoreSetup};
    use crate::wire::store_capture::Capture;
    use crate::world::owner::World;

    let mut world = World::new();
    let unbuilt = world.sim.strings.intern_str("unbuilt");
    let built = world.sim.strings.intern_str("built");
    let destroyed = world.sim.strings.intern_str("destroyed");
    let setup = WireStoreSetup {
        unbuilt,
        built,
        destroyed,
        item_capacity: 8,
        remote_capacity: 8,
        entity_capacity: 16,
        record_capacity: 64,
        seat_capacity: 8,
        items: vec![WireStoreDefinition { definition: 0, id: 1 }],
        remotes: vec![WireStoreDefinition { definition: 0, id: 1 }],
        ..Default::default()
    };
    let capture = Capture::new(&setup, &world.sim.strings).unwrap();
    // Directly exercise World::item_publishable and World::remote_publishable against Capture's maps.
    assert_eq!(capture.item_id(0), 1.0);
    assert_eq!(capture.item_id(1), 0.0);
    assert!(capture.remote_id(0).is_some());
    assert!(capture.remote_id(1).is_none());

    // Without a wire source, spawn is permitted; with a wire source, unregistered defs are refused.
    assert!(world.item_publishable(1));
    assert!(world.remote_publishable(1));
    world.sim.calls.result(WireStoreSetup::WORDS, |row, heap| setup.put(row, heap));
    let source = crate::wire::store_source::wire_store_source_create_in(&mut world);
    assert!(source > 0);
    assert!(world.item_publishable(0));
    assert!(!world.item_publishable(1), "unregistered item def must be refused");
    assert!(world.remote_publishable(0));
    assert!(!world.remote_publishable(1), "unregistered remote class must be refused");

    // Spawning an unregistered item via ordnance Cx::spawn must refuse, spawn nothing, and count a battle fault.
    {
        let mut ord = crate::ordnance::module::JsWorld::with_services(&mut world, None);
        let mut cx = crate::ordnance::Cx::new(&mut ord);
        assert!(cx.spawn(DefId(1), [0.0; 3], [0.0; 3], 0.0, ItemOwner::Null, 1.0).is_none());
        ord.finish();
    }
    assert!(world.sim.store.items.items.is_empty(), "unpublishable item must never enter world");
    assert_eq!(world.battle_faults(), 1);
    assert_eq!(world.fault_counts().unpublishable_item, 1);
}
