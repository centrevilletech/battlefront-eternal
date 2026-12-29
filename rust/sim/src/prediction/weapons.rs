//! Private infantry and mounted weapon replay. The client supplies commands
//! and mirrors; this owner retains weapons, selections and barrel counters.
//! No gameplay or presentation callback runs inside a command.

use crate::combat::defs::{Js, JsObj, WeaponClass, WeaponDefs, K};
use crate::combat::weapons::{
    Admission, Aim, Arsenal, ArsenalInput, Shot, ShotKind, Trigger, WeaponDraws,
};
use crate::gen::{Posture, Weapon, ClientValueKind, ClientWeapons, ClientArsenalTail, ClientBarrelResult};
use crate::combat::shared_rules;
use crate::store::DefId;
use crate::units::infantry::{detonator_trigger_all, stealth_field};
use jsrt::conv::{js_max, js_mod};
use bfe_family::GameFamily;
use std::rc::Rc;

const INVALID: &str = "invalid prediction weapon command";

/// Unseeded draws normally use the midpoint. Online, the server's world
/// stream is private. Sample only cosmetic infantry bolts, using the tick
/// so replaying a correction cannot reroll them. A press's seeded draws
/// bypass both callbacks and still agree with the authority.
#[derive(Default)]
struct ReplayDraws {
    faults: u32,
    scatter: [Option<(u32, jsrt::rng::Mulberry32)>; 2],
}
impl WeaponDraws for ReplayDraws {
    fn draw(&mut self, weapon: u32) -> f64 {
        self.scatter.iter_mut().flatten().find(|(i, _)| *i == weapon)
            .map_or(0.5, |(_, rng)| rng.next_f64())
    }
    fn legacy(&mut self, weapon: u32) -> f64 {
        self.draw(weapon)
    }
    fn seeded(&mut self, _: f64, _: f64) {}
    fn admit(&mut self, _: u32) -> Admission {
        Admission::Yes
    }
    fn record_weapon_fault(&mut self, _: &'static str) {
        self.faults = self.faults.saturating_add(1);
    }
}

struct Reader<'a> {
    words: &'a [f64],
    at: usize,
}
impl<'a> Reader<'a> {
    fn new(words: &'a [f64]) -> Self {
        Self { words, at: 0 }
    }
    fn word(&mut self) -> Result<f64, &'static str> {
        let v = *self.words.get(self.at).ok_or(INVALID)?;
        self.at += 1;
        Ok(v)
    }
    fn count(&mut self) -> Result<usize, &'static str> {
        let v = self.word()?;
        if !v.is_finite() || v < 0.0 || v.fract() != 0.0 || v > u32::MAX as f64 {
            return Err(INVALID);
        }
        Ok(v as usize)
    }
    fn flag(&mut self) -> Result<bool, &'static str> {
        Ok(self.word()? != 0.0)
    }
    fn text(&mut self) -> Result<Rc<str>, &'static str> {
        let n = self.count()?;
        if n > self.words.len() - self.at {
            return Err(INVALID);
        }
        let mut chars = Vec::with_capacity(n);
        for _ in 0..n {
            chars.push(self.count()?.try_into().map_err(|_| INVALID)?);
        }
        Ok(Rc::from(String::from_utf16_lossy(&chars)))
    }
    fn value(&mut self, depth: usize) -> Result<Js, &'static str> {
        if depth > 16 {
            return Err(INVALID);
        }
        let tag = u8::try_from(self.count()?).ok().and_then(ClientValueKind::from_u8).ok_or(INVALID)?;
        Ok(match tag {
            ClientValueKind::Undefined => Js::Undefined,
            ClientValueKind::Null => Js::Null,
            ClientValueKind::False => Js::Bool(false),
            ClientValueKind::True => Js::Bool(true),
            ClientValueKind::Number => Js::Num(self.word()?),
            ClientValueKind::String => Js::Str(self.text()?),
            ClientValueKind::Array => {
                let n = self.count()?;
                if n > self.words.len() - self.at {
                    return Err(INVALID);
                }
                let mut values = Vec::with_capacity(n);
                for _ in 0..n {
                    values.push(self.value(depth + 1)?);
                }
                Js::Arr(Rc::new(values))
            }
            ClientValueKind::Object => {
                let n = self.count()?;
                if n > self.words.len() - self.at {
                    return Err(INVALID);
                }
                let mut fields = Vec::with_capacity(n);
                for _ in 0..n {
                    fields.push((self.text()?, self.value(depth + 1)?));
                }
                Js::Obj(Rc::new(JsObj { fields, def: None }))
            }
        })
    }
    fn done(&self) -> Result<(), &'static str> {
        if self.at == self.words.len() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
}

/// The air word of command 2. Only powered jet flight keeps the guns free in the air.
pub(crate) mod air_word {
    /// On the ground.
    pub const GROUND: f64 = -1.0;
    /// Jumping, falling or thrown.
    pub const BLOCKED: f64 = 0.0;
    /// In the jet.
    pub const JET: f64 = 3.0;
}

/// Whether a soldier's guns are held this tick, as the battle holds them
/// (`combat::fire_blocked`): an air state they do not fire in, a dive, a lock,
/// a roll or a refusal of the movement step, crawling prone, or a gun under water.
pub(crate) fn fire_blocked(air: f64, dive: bool, lock: f64, rolled: bool, posture: Option<Posture>, stick: f64, underwater: bool) -> bool {
    // The word says whether the air state holds his guns (`shared_rules::air_holds_guns`).
    let air_held = air >= 0.0 && air != air_word::JET;
    crate::combat::shared_rules::guns_held(air_held, dive, lock, rolled, posture == Some(Posture::Prone), stick, underwater)
}

/// The scalar protocol used by weapon-prediction-sim.js and native twins.
/// 0: definition id, recursive Js value (tags 0..7; strings as UTF-16).
/// 1: weapon count and generated Weapon rows, selections, zoom, barrel count/values.
/// 2: id, generation, primary/secondary pressed+held, reload, selection actions,
/// zoom action, forward/right, posture, air, dive, lock, rolled, underwater,
/// then each press's presence/value.
/// 3: entry count, then weapon/owner slots, advance/tow flags, pressed/held/reload.
/// 4: owner slot, current barrel, shot count; returns the advanced barrel.
/// Commands 1..3 return rows, selections, zoom, barrels with write flags,
/// then ordered shots (weapon, kind, yaw, pitch, charge, target, generation, swing).
#[derive(Default)]
pub struct Session {
    pub input: Vec<f64>,
    pub output: Vec<f64>,
    pub(crate) defs: WeaponDefs,
    pub(crate) weapons: Vec<Weapon>,
    pub(crate) selected: [f64; 2],
    pub(crate) zoom: f64,
    /// A 2005 soldier's melee, thrown blade and powers answer his triggers
    /// themselves: the arsenal holding them does not.
    pub(crate) soldier_abilities: bool,
    pub(crate) online_tick: Option<f64>,
    /// A 2005 soldier's press of each trigger that nothing spent yet, his
    /// button still down: it is the next tick's press again.
    pub(crate) pending: [bool; 2],
    /// The last tick's press went to the 2005 stealth field in hand.
    pub(crate) stealth_pressed: bool,
    barrels: Vec<f64>,
    barrel_writes: Vec<bool>,
    pub(crate) shots: Vec<Shot>,
}

impl Session {
    /// His 2005 stealth field's device, if he carries one.
    pub(crate) fn stealth_device(&self) -> Option<&Weapon> {
        self.weapons.iter().find(|w| stealth_field(self.defs.class(w.def)))
    }
    /// A weapon class as the battle reads it, 2005 base kinds included (a
    /// detpack's `detonator`); no 2004 weapon has a base that reads otherwise.
    pub(crate) fn class(def: Rc<JsObj>) -> WeaponClass {
        WeaponClass::new_for_family(GameFamily::Swbf2, def)
    }
    // Reservations belong to native resource admission; repeated corrections
    // refill the same arsenal, barrel and ordered-shot storage.
    pub(crate) fn reserve_native(&mut self, weapons: usize) {
        self.input.reserve(16384); self.output.reserve(32768);
        self.weapons.reserve(weapons); self.barrels.reserve(128);
        self.barrel_writes.reserve(128); self.shots.reserve(1024);
    }
    pub fn run(&mut self, op: u32) -> Result<(), &'static str> {
        self.output.clear();
        self.shots.clear();
        self.barrel_writes.fill(false);
        let mut r = Reader::new(&self.input);
        match op {
            0 => {
                let id = DefId(r.count()? as u32);
                let Js::Obj(def) = r.value(0)? else {
                    return Err(INVALID);
                };
                r.done()?;
                self.defs.set(id, Self::class(def));
                return Ok(());
            }
            1 => {
                let n = r.count()?;
                if n > (r.words.len() - r.at) / Weapon::WORDS {
                    return Err(INVALID);
                }
                let rows = r.at;
                for _ in 0..n {
                    let w = Weapon::take(&r.words[r.at..r.at + Weapon::WORDS], &[]);
                    r.at += Weapon::WORDS;
                    if !self.defs.has(w.def)
                        || !w.level.is_finite()
                        || w.level < 0.0
                        || w.level.fract() != 0.0
                        || w.level >= self.defs.class(w.def).levels.len() as f64
                    {
                        return Err(INVALID);
                    }
                }
                let selected = [r.word()?, r.word()?];
                let zoom = r.word()?;
                let count = r.count()?;
                if count > r.words.len() - r.at {
                    return Err(INVALID);
                }
                let barrels = r.at;
                for _ in 0..count { r.word()?; }
                r.done()?;
                // Validate before replacing state, then refill the retained
                // storage instead of allocating it on each correction.
                self.weapons.clear();
                for row in r.words[rows..rows + n * Weapon::WORDS].chunks_exact(Weapon::WORDS) {
                    self.weapons.push(Weapon::take(row, &[]));
                }
                self.selected = selected;
                self.zoom = zoom;
                self.barrels.clear();
                self.barrels.extend_from_slice(&r.words[barrels..barrels + count]);
                self.barrel_writes.resize(count, false);
                self.barrel_writes.fill(false);
            }
            2 => {
                let id = r.word()?;
                let generation = r.word()?;
                let primary = Trigger {
                    pressed: r.flag()?,
                    held: r.flag()?,
                    ..Trigger::default()
                };
                let secondary = Trigger {
                    pressed: r.flag()?,
                    held: r.flag()?,
                    ..Trigger::default()
                };
                let mut input = ArsenalInput {
                    primary,
                    secondary,
                    reload: r.flag()?,
                };
                let down = [input.primary.held, input.secondary.held];
                let next = r.flag()?;
                let previous = r.flag()?;
                let next_secondary = r.flag()?;
                let zoom = r.flag()?;
                let stick = js_max(r.word()?.abs(), r.word()?.abs());
                let posture = match r.word()? {
                    0.0 => Some(Posture::Stand),
                    1.0 => Some(Posture::Crouch),
                    2.0 => Some(Posture::Prone),
                    _ => None,
                };
                let air = r.word()?;
                let dive = r.flag()?;
                let lock = r.word()?;
                let rolled = r.flag()?;
                let underwater = r.flag()?;
                for (channel, trigger) in [&mut input.primary, &mut input.secondary]
                    .into_iter()
                    .enumerate()
                {
                    let has = r.flag()?;
                    let press = r.word()?;
                    trigger.held |= trigger.pressed;
                    if has && trigger.pressed {
                        trigger.seed = Some(jsrt::rng::spread_seed_f64(
                            id,
                            generation,
                            channel as f64,
                            press,
                        ));
                    }
                }
                r.done()?;
                // A 2005 soldier's press that nothing spent on an earlier tick
                // waits while he holds the button, as the battle keeps it
                // (`Units::combat_update`).
                if self.soldier_abilities {
                    for (channel, trigger) in [&mut input.primary, &mut input.secondary].into_iter().enumerate() {
                        trigger.pressed |= shared_rules::pressed_again(self.pending[channel], down[channel]);
                    }
                }
                let pressed = [input.primary.pressed, input.secondary.pressed];
                let airborne = air >= 0.0 && air != air_word::JET;
                let blocked = fire_blocked(air, dive, lock, rolled, posture, stick, underwater);
                let mut arsenal = Arsenal {
                    weapons: &mut self.weapons,
                    selected: &mut self.selected,
                };
                let family = if self.soldier_abilities { GameFamily::Swbf2 } else { GameFamily::Swbf1 };
                if next && arsenal.next_for_family(&self.defs, family, 0, 1.0) {
                    self.zoom = 0.0;
                }
                if previous && arsenal.next_for_family(&self.defs, family, 0, -1.0) {
                    self.zoom = 0.0;
                }
                if next_secondary {
                    arsenal.next_for_family(&self.defs, family, 1, 1.0);
                }
                let primary = arsenal.current(&self.defs, 0);
                if zoom {
                    if let Some(index) = primary {
                        let weapon = &arsenal.weapons[index];
                        let count = crate::combat::combat::zoom_count(weapon.level(self.defs.class(weapon.def)));
                        self.zoom = js_mod(self.zoom + 1.0, count as f64);
                    }
                }
                let reloading = primary.is_some_and(|index| arsenal.weapons[index].reloading());
                if shared_rules::zoom_ends(airborne, dive, rolled, reloading) {
                    self.zoom = 0.0;
                }
                let mut taken = [false; 2];
                if self.soldier_abilities {
                    // A 2005 soldier's `rolled` word is his movement's refusal
                    // to fire; a droideka's is its roll, and a droideka's one
                    // taker, its shield, waits on the whole `blocked` anyway.
                    taken = Self::swbf2_filter_triggers(&self.defs, &mut arsenal, &mut input, rolled, blocked);
                } else {
                    Self::released_filter_triggers(&self.defs, &arsenal, &mut input);
                }
                self.stealth_pressed = [0, 1].into_iter().any(|channel| {
                    taken[channel]
                        && arsenal.current(&self.defs, channel).is_some_and(|i| stealth_field(self.defs.class(arsenal.weapons[i].def)))
                });
                let mut draws = ReplayDraws::default();
                if let Some(tick) = self.online_tick.filter(|_| self.soldier_abilities) {
                    for (channel, slot) in draws.scatter.iter_mut().enumerate() {
                        let Some(i) = arsenal.current(&self.defs, channel) else { continue };
                        let w = &arsenal.weapons[i];
                        if w.melee.is_some() || (!down[channel] && !pressed[channel] && w.salvos_left <= 0.0) {
                            continue;
                        }
                        let level = w.level(self.defs.class(w.def));
                        if level.get(K::TriggerSingle).num() > 0.0
                            || !level.get(K::Ordnance).get("base").is_str("bolt")
                            || !(level.get(K::YawSpread).num() > 0.0 || level.get(K::PitchSpread).num() > 0.0)
                        {
                            continue;
                        }
                        let seed = jsrt::rng::spread_seed(id, generation, channel as f64, tick);
                        *slot = Some((i as u32, jsrt::rng::Mulberry32::from_seed_u32(seed)));
                    }
                }
                let aim = Aim {
                    stick,
                    posture,
                    zoomed: self.zoom > 0.0,
                    repair_target: false,
                };
                let spent = arsenal.update_for_family(
                    &self.defs,
                    family,
                    1.0 / 60.0,
                    &input,
                    &aim,
                    blocked,
                    &mut draws,
                    &mut self.shots,
                );
                if draws.faults > 0 {
                    return Err(INVALID);
                }
                if self.soldier_abilities {
                    self.pending = [0, 1].map(|channel| shared_rules::press_waits(pressed[channel], down[channel], spent[channel], taken[channel]));
                }
                if primary.is_some_and(|index| arsenal.weapons[index].reloading()) {
                    self.zoom = 0.0;
                }
                // A detpack this prediction just threw is deployed from
                // here on: the next press detonates it, as the battle does,
                // even before a correction carrying the flag arrives.
                for shot in &self.shots {
                    if !matches!(shot.kind, ShotKind::Round { .. }) {
                        continue;
                    }
                    let Some(weapon) = arsenal.weapons.get_mut(shot.weapon as usize) else {
                        continue;
                    };
                    if detonator_trigger_all(weapon.level(self.defs.class(weapon.def))) {
                        weapon.deployed = true;
                    }
                }
            }
            3 => {
                let n = r.count()?;
                let entries = r.at;
                for _ in 0..n {
                    let weapon = r.count()?;
                    let owner = r.count()?;
                    for _ in 0..5 { r.flag()?; }
                    if weapon >= self.weapons.len() || owner >= self.barrels.len() {
                        return Err(INVALID);
                    }

                }
                r.done()?;
                let aim = Aim {
                    stick: 0.0,
                    posture: Some(Posture::Stand),
                    zoomed: false,
                    repair_target: false,
                };
                for row in self.input[entries..entries + n * 7].chunks_exact(7) {
                    let (index, owner) = (row[0] as usize, row[1] as usize);
                    let (advance, tow, pressed, held, reload) = (row[2] != 0.0, row[3] != 0.0, row[4] != 0.0, row[5] != 0.0, row[6] != 0.0);
                    let weapon = &mut self.weapons[index];
                    let random = weapon.random;
                    let admission = weapon.admit_shot;
                    weapon.random = true;
                    weapon.admit_shot = false;
                    let before = self.shots.len();
                    let mut draws = ReplayDraws::default();
                    let trigger = Trigger {
                        pressed: !tow && pressed,
                        held: !tow && (pressed || held),
                        ..Trigger::default()
                    };
                    weapon.update(
                        index as u32,
                        self.defs.class(weapon.def),
                        1.0 / 60.0,
                        true,
                        &trigger,
                        reload,
                        &aim,
                        &mut draws,
                        &mut self.shots,
                    );
                    weapon.random = random;
                    weapon.admit_shot = admission;
                    if draws.faults > 0 {
                        return Err(INVALID);
                    }
                    if advance {
                        self.barrels[owner] += (self.shots.len() - before) as f64;
                        self.barrel_writes[owner] = true;
                    }
                }
            }
            4 => {
                let owner = r.count()?;
                let barrel = r.word()?;
                let count = r.word()?;
                r.done()?;
                if owner >= self.barrels.len() {
                    return Err(INVALID);
                }
                self.barrels[owner] = barrel + count;
                self.output.push(self.barrels[owner]);
                return Ok(());
            }
            _ => return Err(INVALID),
        }
        self.write();
        Ok(())
    }

    fn released_filter_triggers(defs: &WeaponDefs, arsenal: &Arsenal<'_>, input: &mut ArsenalInput) {
        for (channel, trigger) in [&mut input.primary, &mut input.secondary]
            .into_iter()
            .enumerate()
        {
            if let Some(index) = arsenal.current(defs, channel) {
                let weapon = &arsenal.weapons[index];
                let def = weapon.level(defs.class(weapon.def));
                if (weapon.deployed && def.get(K::Droid).truthy())
                    || def.get(K::Base).is_str("shield")
                {
                    *trigger = Trigger::default();
                }
            }
        }
    }

    /// The triggers a 2005 soldier's arsenal does not answer: an ability's, a
    /// flown droid's, a deployed detpack's (its press is the detonation) and a
    /// shield's, by the battle's own rule (`press_taker`, `takes_press`).
    /// Returns, for each channel, whether one of them took the press; one that
    /// cannot answer yet (`refused`: his movement refuses to fire; `blocked`:
    /// that or his body cannot fire) leaves the press waiting.
    fn swbf2_filter_triggers(defs: &WeaponDefs, arsenal: &mut Arsenal<'_>, input: &mut ArsenalInput, refused: bool, blocked: bool) -> [bool; 2] {
        use crate::units::infantry::{press_taker, takes_press, PressTaker};
        let mut taken = [false; 2];
        for (channel, trigger) in [&mut input.primary, &mut input.secondary]
            .into_iter()
            .enumerate()
        {
            let Some(index) = arsenal.current(defs, channel) else { continue };
            let taker = press_taker(defs, &arsenal.weapons[index], channel);
            if taker == PressTaker::Arsenal {
                continue;
            }
            if trigger.pressed && takes_press(taker, refused, blocked) {
                taken[channel] = true;
                // A deployed detpack's press is its detonation: the pack is
                // gone from that press on, in prediction as in battle.
                if taker == PressTaker::Detonation {
                    arsenal.weapons[index].deployed = false;
                }
            }
            *trigger = Trigger::default();
        }
        taken
    }

    pub(crate) fn write(&mut self) {
        let count = ClientWeapons { count: self.weapons.len() as u32 };
        self.output.resize(ClientWeapons::WORDS, 0.0);
        count.put(&mut self.output, &mut Vec::new());
        for weapon in &self.weapons {
            let at = self.output.len();
            self.output.resize(at + Weapon::WORDS, 0.0);
            weapon.put(&mut self.output[at..], &mut Vec::new());
        }
        // reads the same generated selection/zoom tail.
        // Preserve the old Session.write word order for frozen checkpoints.
        let tail = ClientArsenalTail { primary: self.selected[0], secondary: self.selected[1],
            zoom_step: self.zoom, barrels_count: self.barrels.len() as u32 };
        let at = self.output.len(); self.output.resize(at + ClientArsenalTail::WORDS, 0.0);
        tail.put(&mut self.output[at..], &mut Vec::new());
        for (value, written) in self.barrels.iter().zip(&self.barrel_writes) {
            let row = ClientBarrelResult { barrel: *value, written: *written };
            let at = self.output.len(); self.output.resize(at + ClientBarrelResult::WORDS, 0.0);
            row.put(&mut self.output[at..], &mut Vec::new());
        }
        self.output.push(self.shots.len() as f64);
        for shot in &self.shots {
            let mut out = [0.0; 8];
            out[0] = shot.weapon as f64;
            match shot.kind {
                ShotKind::Round {
                    yaw,
                    pitch,
                    charge,
                    target_id,
                    target_generation,
                    ..
                } => {
                    out[2] = yaw;
                    out[3] = pitch;
                    out[4] = charge;
                    out[5] = target_id;
                    out[6] = target_generation;
                }
                ShotKind::Repair => out[1] = 1.0,
                ShotKind::MeleeStart { swing } => {
                    out[1] = 2.0;
                    out[7] = swing;
                }
                ShotKind::MeleeHit => out[1] = 3.0,
                ShotKind::MeleeEnd => out[1] = 4.0,
            }
            self.output.extend(out);
        }
    }
}

// ClientPrediction shares the existing cold tagged-definition reader with
// recon preparation; mutable frames never parse authored property trees.
pub(crate) fn read_definition(words: &[f64]) -> Result<Js, &'static str> {
    let mut reader = Reader::new(words);
    let value = reader.value(0)?;
    reader.done()?;
    Ok(value)
}

#[cfg(test)]
mod waiting_press_tests {
    use super::*;

    /// One tick of command 2 for a soldier standing on the ground: the primary
    /// trigger's press and level, and whether his guns are held this tick.
    fn step(session: &mut Session, pressed: bool, down: bool, held: bool) -> bool {
        let b = f64::from;
        session.input = vec![7., 1., b(pressed), b(down), 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., air_word::GROUND, 0., 0., b(held), 0., 0., 0., 0., 0.];
        session.run(2).unwrap();
        !session.shots.is_empty()
    }

    #[test]
    fn a_2005_award_swap_shows_only_the_rounds_the_rifle_can_fire() {
        use crate::combat::combat::rearm;
        use crate::gen::Combat;
        use crate::units::infantry::screen::ammunition;

        let mut session = Session { soldier_abilities: true, ..Session::default() };
        for (id, rounds) in [(0, 10.), (1, 3.)] {
            let fields = [
                ("base", Js::Str("cannon".into())), ("channel", Js::Num(0.)),
                ("RoundsPerClip", Js::Num(rounds)), ("ammo", Js::Num(2.)),
                ("TriggerSingle", Js::Num(1.)), ("ShotDelay", Js::Num(0.1)), ("ReloadTime", Js::Num(0.2)),
            ].into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
            session.defs.set(DefId(id), Session::class(Rc::new(JsObj { fields, def: None })));
        }
        // Four shots spent out of twenty. The same share of six is 4.8 rounds.
        let mut combat = Combat { player: true, ..Default::default() };
        let mut rifle = Weapon::create(DefId(0), &session.defs, true);
        rifle.clip -= 4. * rifle.per_shot;
        combat.weapons.push(rifle);
        assert!(rearm(&mut combat, &[DefId(1)], &session.defs));
        session.weapons = combat.weapons;

        let hud = |s: &Session| ammunition(&s.weapons[0], 3., "cannon");
        for (loaded, spare) in [(3, 1), (2, 1), (1, 1), (1, 0)] {
            assert_eq!(hud(&session), (Some(loaded), Some(spare), Some(loaded as f32 / 3.)));
            assert!(step(&mut session, true, true, false));
            for _ in 0..15 {
                assert!(!step(&mut session, false, false, false));
            }
        }
        assert!(session.weapons[0].empty());
        assert_eq!(hud(&session), (Some(0), Some(0), Some(0.)));
        assert!(!step(&mut session, true, true, false));
    }

    fn launcher(swbf2: bool) -> Session {
        let fields = [("base", Js::Str("launcher".into())), ("channel", Js::Num(0.0)), ("TriggerSingle", Js::Num(1.0)),
            ("InitialSalvoDelay", Js::Num(0.25)), ("ShotDelay", Js::Num(0.0)), ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(4.0)),
            ("ammo", Js::Num(8.0))].into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
        let mut session = Session { soldier_abilities: swbf2, ..Session::default() };
        session.defs.set(DefId(0), Session::class(Rc::new(JsObj { fields, def: None })));
        session.weapons = vec![Weapon::create(DefId(0), &session.defs, true)];
        session
    }

    /// The tick (from the press) the round leaves, if it does within two seconds.
    fn fired(session: &mut Session, script: impl Fn(usize) -> (bool, bool, bool)) -> Option<usize> {
        (0..120).find(|&tick| {
            let (pressed, down, held) = script(tick);
            step(session, pressed, down, held)
        })
    }

    /// One tick of command 2 on the secondary trigger: its press and level, the
    /// secondary cycle key, and whether the guns are held. The rounds it fires.
    fn secondary(session: &mut Session, pressed: bool, down: bool, cycle: bool, held: bool) -> Vec<u32> {
        let b = f64::from;
        session.input = vec![7., 1., 0., 0., b(pressed), b(down), 0., 0., 0., b(cycle), 0., 0., 0., 0., air_word::GROUND, 0., 0., b(held), 0., 0., 0., 0., 0.];
        session.run(2).unwrap();
        session.shots.iter().filter(|s| matches!(s.kind, ShotKind::Round { .. })).map(|s| s.weapon).collect()
    }

    /// A 2005 engineer's secondaries as the data gives them: the detpack (held to
    /// charge, 0.25 s after the release) and the power-up dispenser (0.5 s).
    fn engineer() -> Session {
        let class = |fields: Vec<(&str, Js)>| Session::class(Rc::new(JsObj { fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(), def: None }));
        let mut session = Session { soldier_abilities: true, ..Session::default() };
        session.defs.set(DefId(0), class(vec![("base", Js::Str("detonator".into())), ("channel", Js::Num(1.0)), ("TriggerAll", Js::Num(1.0)),
            ("MaxPressedTime", Js::Num(0.5)), ("InitialSalvoDelay", Js::Num(0.25)), ("ShotDelay", Js::Num(0.5)), ("RoundsPerClip", Js::Num(1.0)),
            ("ReloadTime", Js::Num(3.0)), ("ammo", Js::Num(3.0))]));
        session.defs.set(DefId(1), class(vec![("base", Js::Str("dispenser".into())), ("channel", Js::Num(1.0)), ("InitialSalvoDelay", Js::Num(0.5)),
            ("ShotDelay", Js::Num(1.0)), ("RoundsPerClip", Js::Num(1.0)), ("ReloadTime", Js::Num(1.0)), ("ammo", Js::Num(5.0))]));
        session.weapons = vec![Weapon::create(DefId(0), &session.defs, true), Weapon::create(DefId(1), &session.defs, true)];
        session
    }

    // A 2005 detpack held in hand while the soldier's guns are held (a roll, a hard landing) is put
    // back with nothing thrown, and a rocket in its wind-up when they are held is not fired, as the
    // game's weapon stops when its soldier may not fire. Before, the pack was thrown at the charge
    // reached and the rocket left in the middle of the roll.
    #[test]
    fn a_2005_charge_or_wind_up_cut_by_held_guns_throws_and_fires_nothing() {
        let mut session = engineer();
        let mut rounds = Vec::new();
        for tick in 0..90 {
            // Pressed and held for 15 ticks; the guns held from tick 10 to 20, so the button is let go
            // while they are.
            rounds.extend(secondary(&mut session, tick == 0, tick < 15, false, (10..20).contains(&tick)));
        }
        assert_eq!(rounds, Vec::<u32>::new(), "no pack after a charge the roll ended");
        // A press after it throws as before.
        let rounds: Vec<u32> = (0..60).flat_map(|tick| secondary(&mut session, tick == 0, tick < 6, false, false)).collect();
        assert_eq!(rounds, vec![0]);
        // The rocket: pressed free, its wind-up cut by held guns at tick 5.
        let fired = fired(&mut launcher(true), |tick| (tick == 0, tick < 3, (5..10).contains(&tick)));
        assert_eq!(fired, None);
    }

    // A 2005 detpack's charge put away with the secondary cycle (the wheel) while the button is still
    // down throws nothing, and the next secondary takes the button as its press at once, as the game's
    // trigger is spent only by a single shot's pull: the power-up dispenser drops its item.
    #[test]
    fn a_detpack_charge_cycled_away_drops_no_pack_and_the_next_secondary_takes_the_held_button() {
        let mut session = engineer();
        let mut rounds = Vec::new();
        for tick in 0..100 {
            rounds.extend(secondary(&mut session, tick == 0, tick < 30, tick == 15, false));
        }
        assert_eq!(rounds, vec![1], "the dispenser's item, never a pack");
    }

    // A 2005 soldier presses fire as his roll ends (his guns held for six ticks more) and keeps the
    // button down: his prediction fires as the battle does, the wind-up starting the first tick his
    // guns are free. Let go before then, the press is gone, as in the game. A 2004 soldier's press
    // keeps the released rule.
    #[test]
    fn a_2005_press_held_through_a_roll_fires_when_the_guns_are_free() {
        let held_down = |tick: usize| (tick == 0, tick < 20, tick < 6);
        assert_eq!(fired(&mut launcher(true), held_down), Some(6 + 15));
        let let_go = |tick: usize| (tick == 0, tick < 4, tick < 6);
        assert_eq!(fired(&mut launcher(true), let_go), None);
        assert_eq!(fired(&mut launcher(false), held_down), None);
        // Free at the press: the round leaves after the launcher's own wind-up alone.
        let free = |tick: usize| (tick == 0, tick < 4, false);
        assert_eq!(fired(&mut launcher(true), free), Some(15));
    }

    // The same press made as a hard landing's lock holds him (six ticks more): kept down, the
    // wind-up starts on the tick the lock is over; let go before then, it is gone.
    #[test]
    fn a_2005_press_held_through_a_hard_landing_fires_when_the_lock_ends() {
        let landed = |session: &mut Session, down: usize| (0..120).find(|&tick| {
            let b = f64::from;
            let lock = if tick < 6 { (6 - tick) as f64 / 60.0 } else { 0.0 };
            session.input = vec![7., 1., b(tick == 0), b(tick < down), 0., 0., 0., 0., 0., 0., 0., 0., 0., 0., air_word::GROUND, 0., lock, 0., 0., 0., 0., 0., 0.];
            session.run(2).unwrap();
            !session.shots.is_empty()
        });
        assert_eq!(landed(&mut launcher(true), 20), Some(6 + 15));
        assert_eq!(landed(&mut launcher(true), 4), None);
    }

    // The Bothan Spy's two primaries as the stock data gives them: the
    // Incinerator and, second on the same channel, the stealth field
    // (HeatPerShot 5.0 against a 0.01 threshold: one predicted round would
    // fill its heat gauge and overheat it at once). With the field in hand
    // a press is the soldier's toggle, never the arsenal's: the prediction
    // fires nothing and the device stays cold.
    #[test]
    fn a_2005_spy_pressing_his_stealth_field_fires_nothing_and_never_heats_it() {
        let class = |fields: Vec<(&str, Js)>| Session::class(Rc::new(JsObj { fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(), def: None }));
        let mut session = Session { soldier_abilities: true, ..Session::default() };
        session.defs.set(DefId(0), class(vec![("base", Js::Str("cannon".into())), ("channel", Js::Num(0.)),
            ("RoundsPerClip", Js::Num(10.)), ("ammo", Js::Num(10.)), ("ShotDelay", Js::Num(0.1))]));
        session.defs.set(DefId(1), class(vec![("base", Js::Str("invisibility".into())), ("channel", Js::Num(0.)),
            ("TriggerSingle", Js::Num(1.)), ("InitialSalvoDelay", Js::Num(0.3)), ("ReloadTime", Js::Num(0.)),
            ("HeatPerShot", Js::Num(5.)), ("HeatRecoverRate", Js::Num(1.)), ("HeatThreshold", Js::Num(0.01)),
            ("InitialEnergyDrain", Js::Num(40.)), ("EnergyDrain", Js::Num(18.))]));
        session.weapons = vec![Weapon::create(DefId(0), &session.defs, true), Weapon::create(DefId(1), &session.defs, true)];
        session.selected = [1., 0.];
        let mut shots = 0;
        for tick in 0..180 {
            if step(&mut session, tick == 0, tick < 10, false) { shots += 1; }
            assert_eq!(session.weapons[1].heat, 0., "tick {tick}: the stealth field heated");
            assert!(!session.weapons[1].overheated, "tick {tick}: the stealth field overheated");
            assert_eq!(session.stealth_pressed, tick == 0, "tick {tick}: one press toggles the field once");
        }
        assert_eq!(shots, 0, "the toggle press was predicted as shots");
    }

    // A press made in the launcher's reload and kept down fires when the reload ends, the
    // wind-up starting that tick; let go before then, it is gone.
    #[test]
    fn a_2005_press_held_through_the_reloads_end_fires_when_it_ends() {
        // A round leaves after the wind-up; the reload then runs until six ticks are left.
        let reloading = || {
            let mut session = launcher(true);
            assert_eq!(fired(&mut session, |tick| (tick == 0, tick < 2, false)), Some(15));
            for _ in 0..600 {
                if session.weapons[0].reloading() && session.weapons[0].reload_left <= 6.0 / 60.0 + 1e-9 { break; }
                step(&mut session, false, false, false);
            }
            assert!(session.weapons[0].reloading());
            session
        };
        // The reload's last tick is tick 5; the trigger held then starts the wind-up that tick.
        assert_eq!(fired(&mut reloading(), |tick| (tick == 0, tick < 40, false)), Some(5 + 15));
        assert_eq!(fired(&mut reloading(), |tick| (tick == 0, tick < 4, false)), None);
    }
}

#[cfg(test)]
mod detonator_filter_tests {
    use super::*;

    fn detonator_arsenal(deployed: bool) -> (WeaponDefs, Vec<Weapon>, [f64; 2]) {
        let fields = [
            ("base", Js::Str("detonator".into())),
            ("channel", Js::Num(1.0)),
            ("TriggerAll", Js::Num(1.0)),
            ("MaxPressedTime", Js::Num(0.5)),
            ("InitialSalvoDelay", Js::Num(0.25)),
            ("RoundsPerClip", Js::Num(1.0)),
            ("ammo", Js::Num(3.0)),
            ("ReloadTime", Js::Num(3.0)),
        ]
        .into_iter()
        .map(|(k, v)| (Rc::from(k), v))
        .collect();
        let mut defs = WeaponDefs::default();
        // Prediction sessions configure authored weapons through the legacy
        // class constructor, so exercise that exact representation here.
        defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields, def: None })));
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        weapon.deployed = deployed;
        (defs, vec![weapon], [0.0, 0.0])
    }

    #[test]
    fn a_deployed_detpack_press_is_not_predicted_as_a_throw() {
        // With a pack out, the battle detonates it on the press; the
        // prediction must not throw another pack the battle never throws.
        let (defs, mut weapons, mut selected) = detonator_arsenal(true);
        let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
        let mut input = ArsenalInput {
            primary: Trigger::default(),
            secondary: Trigger { pressed: true, held: true, seed: None, late: 0.0 },
            reload: false,
        };
        assert_eq!(Session::swbf2_filter_triggers(&defs, &mut arsenal, &mut input, false, false), [false, true]);
        assert_eq!(input.secondary, Trigger::default());
        // The press detonated the pack: it is deployed no longer, and the
        // next press throws again.
        assert!(!arsenal.weapons[0].deployed);
        let mut input = ArsenalInput {
            primary: Trigger::default(),
            secondary: Trigger { pressed: true, held: true, seed: None, late: 0.0 },
            reload: false,
        };
        assert_eq!(Session::swbf2_filter_triggers(&defs, &mut arsenal, &mut input, false, false), [false, false]);
        assert!(input.secondary.pressed && input.secondary.held);

        // While his guns are held the battle sets nothing off: the press waits for them.
        let (defs, mut weapons, mut selected) = detonator_arsenal(true);
        let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
        let mut input = ArsenalInput {
            primary: Trigger::default(),
            secondary: Trigger { pressed: true, held: true, seed: None, late: 0.0 },
            reload: false,
        };
        assert_eq!(Session::swbf2_filter_triggers(&defs, &mut arsenal, &mut input, true, true), [false, false]);
        assert!(arsenal.weapons[0].deployed);

        // With no pack out, the same press is a throw and passes through.
        let (defs, mut weapons, mut selected) = detonator_arsenal(false);
        let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
        let mut input = ArsenalInput {
            primary: Trigger::default(),
            secondary: Trigger { pressed: true, held: true, seed: None, late: 0.0 },
            reload: false,
        };
        assert_eq!(Session::swbf2_filter_triggers(&defs, &mut arsenal, &mut input, false, false), [false, false]);
        assert!(input.secondary.pressed && input.secondary.held);
    }

    fn obj(fields: Vec<(&str, Js)>) -> Rc<JsObj> {
        Rc::new(JsObj { fields: fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect(), def: None })
    }

    /// One weapon of `fields`, its droid or packs out or not, as the session reads it.
    fn one(fields: Vec<(&str, Js)>, deployed: bool) -> (WeaponDefs, Vec<Weapon>, [f64; 2]) {
        let mut defs = WeaponDefs::default();
        defs.set(DefId(0), Session::class(obj(fields)));
        let mut weapon = Weapon::create(DefId(0), &defs, true);
        weapon.deployed = deployed;
        (defs, vec![weapon], [0.0, 0.0])
    }

    fn secondary_press() -> ArsenalInput {
        ArsenalInput { primary: Trigger::default(), secondary: Trigger { pressed: true, held: true, seed: None, late: 0.0 }, reload: false }
    }

    // The prediction answers a press its arsenal does not by the battle's own rule
    // (`press_taker`, `takes_press`): a flown droid's press waits while his movement
    // refuses to fire (a roll) and flies the droid whatever holds only his body (his
    // gun under water); an ability takes its press under water too; a power (a gun
    // firing an emitter on the secondary trigger) is the soldier's, never the arsenal's.
    #[test]
    fn the_prediction_answers_a_press_by_the_battles_rule() {
        let check = |fields: Vec<(&str, Js)>, deployed: bool, refused: bool, blocked: bool| {
            let (defs, mut weapons, mut selected) = one(fields, deployed);
            let mut arsenal = Arsenal { weapons: &mut weapons, selected: &mut selected };
            let mut input = secondary_press();
            let taken = Session::swbf2_filter_triggers(&defs, &mut arsenal, &mut input, refused, blocked);
            (taken[1], input.secondary.pressed)
        };
        let droid = || vec![("base", Js::Str("remote".into())), ("channel", Js::Num(1.0)),
            ("ordnance", Js::Obj(obj(vec![("base", Js::Str("droid".into()))])))];
        assert_eq!(check(droid(), true, true, true), (false, false), "a roll: the press waits");
        assert_eq!(check(droid(), true, false, true), (true, false), "under water: the droid flies");
        let melee = || vec![("base", Js::Str("melee".into())), ("channel", Js::Num(1.0))];
        assert_eq!(check(melee(), false, false, true), (true, false), "under water: the ability takes it");
        assert_eq!(check(melee(), false, true, true), (false, false), "a roll: the press waits");
        let power = || vec![("base", Js::Str("cannon".into())), ("channel", Js::Num(1.0)), ("RoundsPerClip", Js::Num(1.0)),
            ("ordnance", Js::Obj(obj(vec![("base", Js::Str("emitterordnance".into()))])))];
        assert_eq!(check(power(), false, false, false), (true, false), "a power is the soldier's");
        // A gun keeps its press for the arsenal.
        let gun = vec![("base", Js::Str("cannon".into())), ("channel", Js::Num(1.0)), ("RoundsPerClip", Js::Num(1.0))];
        assert_eq!(check(gun, false, false, false), (false, true));
    }

    #[test]
    fn weapon_prediction_clears_zoom_on_rolled_fire_refused_and_reload_start_tick() {
        let fields = [
            ("base", Js::Str("cannon".into())),
            ("channel", Js::Num(0.0)),
            ("ZoomMin", Js::Num(2.5)),
            ("RoundsPerClip", Js::Num(2.0)),
            ("ammo", Js::Num(2.0)),
            ("ReloadTime", Js::Num(2.0)),
        ]
        .into_iter()
        .map(|(k, v)| (Rc::from(k), v))
        .collect();
        let mut session = Session { soldier_abilities: true, ..Session::default() };
        session.defs.set(DefId(0), WeaponClass::new(Rc::new(JsObj { fields, def: None })));
        let mut weapon = Weapon::create(DefId(0), &session.defs, true);
        weapon.clip = 0.5;
        session.weapons.push(weapon);
        let step = |s: &mut Session, zoom: bool, reload: bool, rolled: bool| {
            s.input.clear();
            s.input.extend([
                1.0, 1.0, // id, generation
                0.0, 0.0, 0.0, 0.0, // primary & secondary triggers
                f64::from(reload),
                0.0, 0.0, 0.0, // next/prev/next_secondary
                f64::from(zoom),
                0.0, 0.0, // forward, right
                0.0, -1.0, 0.0, 0.0, // stand, grounded, no dive, no lock
                f64::from(rolled),
                0.0, // underwater
                0.0, 0.0, 0.0, 0.0, // press seeds
            ]);
            s.run(2).unwrap();
        };

        step(&mut session, true, false, false);
        assert_eq!(session.zoom, 1.0);

        // rolled (also used for 2005 fire_refused on sprint/roll/tumble) must clear zoom.
        step(&mut session, false, false, true);
        assert_eq!(session.zoom, 0.0, "rolled or fire_refused must clear predicted zoom");

        // Pressing zoom while rolled/fire_refused must not engage zoom.
        step(&mut session, true, false, true);
        assert_eq!(session.zoom, 0.0, "zoom press while rolled or fire_refused must stay unzoomed");

        // Manual reload must clear predicted zoom on the same tick reload begins.
        step(&mut session, true, false, false);
        assert_eq!(session.zoom, 1.0);
        step(&mut session, false, true, false);
        assert!(session.weapons[0].reloading());
        assert_eq!(session.zoom, 0.0, "predicted zoom must clear on the reload-start tick");
    }
}
