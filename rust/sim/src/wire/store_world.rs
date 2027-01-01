//! captureUnitState reads canonical F3 bodies and their complete arsenals at
//! the world's publication tick. Presentation never samples a body facade.
use crate::{gen::{Member, Store, UnitBody}, store::Strings};
use super::{codec::Result, presentation, stagger::Stagger, store_capture::Capture};
use crate::combat::defs::WeaponDefs;

pub struct Units { payload: Vec<u8>, repair: Vec<u8> }
impl Default for Units {
    fn default() -> Self { Self { payload: Vec::with_capacity(617), repair: Vec::with_capacity(512) } }
}
impl Units {
    /// The stagger asks before any weapon or string work. Removed bodies do
    /// not offer schema 6, matching captureSnapshot's omission and retention.
    pub fn take(&mut self, tick: f64, store: &Store, strings: &Strings, defs: &WeaponDefs,
        maps: &Capture, stagger: &mut Stagger,
        disguised: impl Fn(crate::store::Ref<crate::gen::Unit>, &crate::gen::Unit) -> bool,
        visible: impl Fn(crate::store::Ref<crate::gen::Unit>, &crate::gen::Unit) -> bool) -> Result<()> {
        for member in &store.units.list {
            let Member::Unit(reference) = *member else { continue };
            let Some(unit) = store.unit.get(reference).filter(|u| !u.removed) else { continue };
            let id = 100000. + reference.slot as f64;
            let uniform = disguised(reference, unit);
            if !stagger.unit_due(tick, id, uniform) { continue; }
            // captureUnitState omits removed registry lives but keeps dead bodies.
            // The roster field uses the Character's stable slot, not this loop index.
            // Visibility is the native owning phase's predicate at this completed tick.
            let combat = &unit.combat;
            if combat.weapons.len() > 12 { return Err("Unit weapon count exceeds presentation limit"); }
            // The nine header words and twelve words per weapon are internal
            // arguments to the shared writer, never another boundary layout.
            let mut words = [0.; presentation::UNIT_HEADER + 12 * presentation::WEAPON_WORDS];
            words[0] = reference.slot as f64;
            words[1] = (u8::from(unit.hero) | (u8::from(unit.targetable.unwrap_or(false)) << 1)
                | (u8::from(visible(reference, unit)) << 2) | (u8::from(combat.blow_apart) << 3)
                | if uniform { presentation::UNIT_DISGUISED } else { 0 }) as f64;
            words[2] = jsrt::num_or(unit.dead_time, 0.);
            words[3] = jsrt::num_or(match &unit.soldier { UnitBody::Soldier(s) => s.state_time, UnitBody::Droideka(d) => d.state_time }, 0.);
            words[4] = unit.character.and_then(|r| store.character.get(r)).and_then(|c| c.roster_slot).unwrap_or(65535.);
            for channel in 0..2 {
                words[5 + channel] = super::store_capture::current(&combat.weapons, combat.selected[channel], channel as f64, defs)
                    .and_then(|weapon| maps.weapon_id(weapon.def.0)).unwrap_or(0.);
            }
            words[7] = combat.repair_lock.0 as f64; words[8] = combat.weapons.len() as f64;
            for (index, weapon) in combat.weapons.iter().enumerate() {
                let row = &mut words[presentation::UNIT_HEADER + index * presentation::WEAPON_WORDS..][..presentation::WEAPON_WORDS];
                row[0] = maps.weapon_id(weapon.def.0).ok_or("Unknown unit weapon")?; row[1] = weapon.level;
                row[2] = (u8::from(weapon.overheated) | u8::from(weapon.released) << 1 | u8::from(weapon.hidden) << 2
                    | u8::from(weapon.charging) << 3 | u8::from(weapon.lock_complete) << 4) as f64;
                row[3..10].copy_from_slice(&[weapon.heat, weapon.wait, weapon.reload_left, weapon.throw_time,
                    weapon.charge, weapon.held, weapon.lock_elapsed]);
                row[10] = weapon.lock_target_id; row[11] = weapon.lock_generation;
            }
            presentation::unit_payload_into(&words[..presentation::UNIT_HEADER + combat.weapons.len() * presentation::WEAPON_WORDS],
                strings, &mut self.payload, &mut self.repair).map_err(|error| match error {
                    presentation::Error::WeaponCount => "Unit weapon count exceeds presentation limit",
                    presentation::Error::RepairLength => "Repair identity too long",
                    presentation::Error::Weapon => "Unknown unit weapon",
                    _ => "Invalid unit presentation number",
                })?;
            stagger.offer_unit(tick, id, unit.generation, &self.payload)?;
        }
        Ok(())
    }
}

/// A 2005 battle's soldier display fields (`0x0203`), keyed like the unit
/// field and offered at its cadence: energy, sprint and the roll in flight.
/// Every body on the field also keeps its unit field, which a 2005 battle
/// sweeps with the bodies that leave: a class change takes another body, so
/// a match's keyframe would else carry one for every body it ever fielded.
/// A 2004 battle never calls this.
pub(super) fn take_swbf2(tick: f64, store: &Store, units: &crate::units::owner::Units,
    lives: &crate::movement::Swbf2Lives, stagger: &mut Stagger) -> Result<()> {
    use crate::movement::soldier::swbf2::body;
    let schema = f64::from(body::DISPLAY_SCHEMA);
    for member in &store.units.list {
        let Member::Unit(reference) = *member else { continue };
        let Some(unit) = store.unit.get(reference).filter(|u| !u.removed) else { continue };
        let id = 100000. + reference.slot as f64;
        stagger.keep(6., id);
        let original = crate::units::module::original_max_health_in(units, reference);
        let maximum = if original.is_some_and(|value| value != unit.combat.max_health) {
            Some(super::store_capture::health(unit.combat.max_health)? as u16)
        } else { None };
        let pose = match &unit.soldier {
            UnitBody::Soldier(soldier) => {
                // Every admitted soldier must have a matching movement life.
                let (tuning, state) = lives.state(reference.slot, unit.generation, unit.class_name)
                    .ok_or("Battlefront II class tuning prerequisite missing")?;
                if !tick.is_finite() || !(0.0..=u32::MAX as f64).contains(&tick) { return Err("invalid canonical world facts"); }
                body::display(&state, &tuning, tick as u32, soldier.aim_yaw)
            }
            // Keep sending an idle record for the rest of a scripted
            // droideka's life. A keyframe after a lost reset delta must
            // explicitly clear the old maximum even without a pose.
            UnitBody::Droideka(_) if original.is_some() => ([0; 9], 3),
            UnitBody::Droideka(_) => continue,
        };
        let (payload, length, shown) = body::display_record(pose, maximum);
        stagger.offer_display(tick, schema, id, unit.generation, &payload[..length], shown)?;
    }
    Ok(())
}

#[test]
fn a_droideka_reset_survives_a_lost_delta_until_the_life_ends() {
    use crate::gen::{Combat, Unit};
    use crate::movement::soldier::swbf2::body;
    use crate::units::module::remember_max_health_in;
    let mut store = Store::default();
    let r = store.unit.insert_at(2, 3, Unit {
        generation: 7., soldier: UnitBody::Droideka(Default::default()),
        combat: Combat { max_health: 250., ..Default::default() }, ..Default::default()
    });
    store.units.list.push(Member::Unit(r));
    let mut units = crate::units::owner::Units::new();
    let lives = crate::movement::Swbf2Lives::new();
    let mut stagger = Stagger::with_capacity(1);
    let mut snapshot = |tick, store: &Store, units: &crate::units::owner::Units| {
        stagger.begin();
        take_swbf2(tick, store, units, &lives, &mut stagger).unwrap();
        stagger.finish(&[f64::from(body::DISPLAY_SCHEMA)]);
        stagger.world()
    };
    assert!(snapshot(1., &store, &units).is_empty());
    remember_max_health_in(&mut units, r, 250.);
    store.unit.get_mut(r).unwrap().combat.max_health = 4000.;
    let read = |rows: Vec<crate::gen::WireField>| {
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].id, rows[0].generation), (100_002., 7.));
        let (rev, bytes) = super::revisions::split_revision(&rows[0].payload).unwrap();
        body::read_display_revision(rev, bytes).unwrap().max_health
    };
    assert_eq!(read(snapshot(2., &store, &units)), Some(4000));
    store.unit.get_mut(r).unwrap().combat.max_health = 250.;
    let _lost = snapshot(3., &store, &units);
    assert_eq!(read(snapshot(4., &store, &units)), None);
    store.unit.get_mut(r).unwrap().removed = true;
    assert!(snapshot(5., &store, &units).is_empty());
}

/// The buffs a viewer can see, including on joining a battle in progress.
/// One sparse list per 128 unit slots keeps all 512 lives within four world
/// fields. Only the active bits travel, so the clocks ticking down or a
/// medal refreshing every tick cost no deltas.
pub mod buffs {
    use super::{Result, Stagger, Store};
    use crate::combat::powers::{EffectTable, LifeKey};
    use crate::wire::{records::SLOT_COUNT, revisions};

    pub const SCHEMA: u16 = revisions::field_schema(revisions::BUFFS);
    pub const REVISION: u16 = 2;
    pub const PAGE: usize = 128;
    pub const PAGES: usize = SLOT_COUNT.div_ceil(PAGE);
    // Slot within the page, life (little-endian u32), then bits 0..3 for
    // offense, defense, health and (since revision 2) poison. No timers or multipliers are predicted.
    const ENTRY: usize = 6;
    pub(crate) const MAX_BYTES: usize = 2 + PAGE * ENTRY;
    const _: () = assert!(MAX_BYTES <= 900);
    const INVALID: &str = "invalid Battlefront II soldier buffs";

    pub(crate) fn take(tick: f64, epoch: f64, store: &Store, effects: &EffectTable, stagger: &mut Stagger) -> Result<()> {
        let schema = f64::from(SCHEMA);
        let mut bytes = [0; MAX_BYTES];
        bytes[..2].copy_from_slice(&REVISION.to_le_bytes());
        for page in 0..PAGES {
            let mut len = 2;
            let start = page * PAGE;
            for slot in start..(start + PAGE).min(effects.slots()).min(SLOT_COUNT) {
                let Some((r, u)) = store.unit.at(slot as u32) else { continue };
                let Some(rx) = effects.get(LifeKey::of(r, u)) else { continue };
                if !u.alive || u.dead || u.combat.dead || u.removed || u.seat.is_some() {
                    continue;
                }
                let mask = u8::from(rx.offense.active())
                    | u8::from(rx.defense.active()) << 1
                    | u8::from(rx.regen.active()) << 2
                    | u8::from(rx.poison.is_some()) << 3;
                if mask == 0 {
                    continue;
                }
                bytes[len] = (slot - start) as u8;
                bytes[len + 1..len + 5].copy_from_slice(&(u.generation as u32).to_le_bytes());
                bytes[len + 5] = mask;
                len += ENTRY;
            }
            // Once a page has had a buff, publish even the empty list so the
            // last glow ends on a fresh keyframe as well as on a delta.
            let id = page as f64;
            if len == 2 && !stagger.entries.iter().any(|e| e.schema == schema && e.id == id) {
                continue;
            }
            if stagger.has_room(schema, id, crate::wire::melee::RESERVE) {
                stagger.offer_record(tick, schema, id, epoch, &bytes[..len], 0, 1.)?;
            }
        }
        Ok(())
    }

    /// Check the whole page before a receiver replaces any of its lives.
    pub fn read(id: u32, payload: &[u8]) -> Result<impl Iterator<Item = (usize, u32, u8)> + '_> {
        let (revision, body) = revisions::split_revision(payload)?;
        let (rows, tail) = body.as_chunks::<ENTRY>();
        let max_mask = match revision {
            1 => 7,
            REVISION => 15,
            _ => return Err(INVALID),
        };
        if id as usize >= PAGES || !tail.is_empty() || rows.len() > PAGE {
            return Err(INVALID);
        }
        let mut next = 0;
        for &[slot, _, _, _, _, mask] in rows {
            if usize::from(slot) < next || usize::from(slot) >= PAGE || !(1..=max_mask).contains(&mask) {
                return Err(INVALID);
            }
            next = usize::from(slot) + 1;
        }
        Ok(rows.iter().map(|&[slot, a, b, c, d, mask]| (usize::from(slot), u32::from_le_bytes([a, b, c, d]), mask)))
    }
}

/// Active stealth-field state on 2005 soldiers, for remote players and late joiners.
/// One sparse list per 128 unit slots keeps all 512 lives within four world fields.
pub mod cloak {
    use super::{Result, Stagger, Store};
    use crate::wire::{records::SLOT_COUNT, revisions};

    pub const SCHEMA: u16 = revisions::field_schema(revisions::CLOAK);
    pub const REVISION: u16 = 1;
    pub const PAGE: usize = 128;
    pub const PAGES: usize = SLOT_COUNT.div_ceil(PAGE);
    /// Slot within page, life (little-endian u32), quantized invisibility (0..=255),
    /// and flags (bit 0 stealthed, bit 1 active).
    const ENTRY: usize = 7;
    pub(crate) const MAX_BYTES: usize = 2 + PAGE * ENTRY;
    const _: () = assert!(MAX_BYTES <= 900);
    const INVALID: &str = "invalid Battlefront II soldier cloak";

    pub(crate) fn take(
        tick: f64,
        epoch: f64,
        store: &Store,
        units: &crate::units::owner::Units,
        stagger: &mut Stagger,
    ) -> Result<()> {
        if units.infantry.is_none() {
            return Ok(());
        }
        let schema = f64::from(SCHEMA);
        let mut bytes = [0u8; MAX_BYTES];
        bytes[..2].copy_from_slice(&REVISION.to_le_bytes());
        for page in 0..PAGES {
            let mut len = 2;
            let start = page * PAGE;
            for slot in start..(start + PAGE).min(SLOT_COUNT) {
                let Some((_, u)) = store.unit.at(slot as u32) else {
                    continue;
                };
                if !u.alive || u.dead || u.combat.dead || u.removed || u.seat.is_some() {
                    continue;
                }
                let Some(wire) =
                    crate::units::infantry::cloak::wire_state_in(units, slot as u32, u.generation)
                else {
                    continue;
                };
                bytes[len] = (slot - start) as u8;
                bytes[len + 1..len + 5].copy_from_slice(&(u.generation as u32).to_le_bytes());
                bytes[len + 5] = wire.level;
                bytes[len + 6] = wire.flags;
                len += ENTRY;
            }
            let id = page as f64;
            if len == 2 && !stagger.entries.iter().any(|e| e.schema == schema && e.id == id) {
                continue;
            }
            if stagger.has_room(schema, id, crate::wire::melee::RESERVE) {
                stagger.offer_record(tick, schema, id, epoch, &bytes[..len], 0, 1.)?;
            }
        }
        Ok(())
    }

    /// Validate a whole cloak page before a receiver replaces any slot on it.
    pub fn read(id: u32, payload: &[u8]) -> Result<impl Iterator<Item = (usize, u32, u8, u8)> + '_> {
        let (revision, body) = revisions::split_revision(payload)?;
        let (rows, tail) = body.as_chunks::<ENTRY>();
        if revision != REVISION || id as usize >= PAGES || !tail.is_empty() || rows.len() > PAGE {
            return Err(INVALID);
        }
        let mut next = 0;
        for &[slot, _, _, _, _, level, flags] in rows {
            if usize::from(slot) < next
                || usize::from(slot) >= PAGE
                || flags > 3
                || (level == 0 && flags == 0)
            {
                return Err(INVALID);
            }
            next = usize::from(slot) + 1;
        }
        Ok(rows.iter().map(|&[slot, a, b, c, d, level, flags]| {
            (usize::from(slot), u32::from_le_bytes([a, b, c, d]), level, flags)
        }))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn cloak_page_roundtrips_and_rejects_malformed_bytes() {
            let mut payload = REVISION.to_le_bytes().to_vec();
            payload.push(5);
            payload.extend_from_slice(&42u32.to_le_bytes());
            payload.push(200);
            payload.push(3);
            let rows: Vec<_> = read(0, &payload).unwrap().collect();
            assert_eq!(rows, vec![(5, 42, 200, 3)]);
            // Empty page is valid (clears cloak on that page).
            assert_eq!(read(0, &REVISION.to_le_bytes()).unwrap().count(), 0);
            // Invalid flag bits, zero level+flags, out-of-order slots, bad page id rejected.
            let mut bad_flags = payload.clone();
            bad_flags[8] = 4;
            assert!(read(0, &bad_flags).is_err());
            let mut zero_entry = payload.clone();
            zero_entry[7] = 0;
            zero_entry[8] = 0;
            assert!(read(0, &zero_entry).is_err());
            assert!(read(PAGES as u32, &payload).is_err());
            let mut truncated = payload.clone();
            truncated.pop();
            assert!(read(0, &truncated).is_err());
        }
    }
}

#[derive(Clone, Copy)]
pub struct Building { pub turret: bool, pub state: u8, pub health: f64, pub team: f64, pub facing: f64, pub yaw: f64, pub station: Option<Station> }
#[derive(Clone, Copy)]
pub struct Station { pub active_mode: bool, pub active: f64, pub pulse: f64, pub served_health: bool, pub served_ammo: bool }
/// F4 supplies scalar views in authored order; the native rigs are never
/// advanced, copied or exported as a side effect of network capture.
pub trait Props {
    fn building_count(&self) -> usize;
    fn building(&self, index: usize) -> Option<Building>;
    /// Only a plain prop promoted by a space mission has a visibility flag
    /// and a pre-interned hidden display mode.
    fn script_prop(&self, _index: usize) -> Option<(bool, crate::store::StrId)> { None }
    /// The canonical collision look in built, destroyed, unbuilt order.
    fn building_look(&self, index: usize) -> Option<u8>;
    fn animation_count(&self) -> usize;
    fn animation(&self, index: usize) -> Option<[f64; 7]>;
    fn trap_count(&self) -> usize;
    fn trap(&self, index: usize) -> Option<[f64; 3]>;
}
// captureWorldPresentation encodes small JSON arrays in authored order.
// The token scratch is internal to the retained writer, not an ABI block.
// Its numeric formatter preserves JSON.stringify rounding and null rules.
struct Json { words: [f64; 64], count: usize }
impl Json {
    fn new(length: usize) -> Self { let mut words = [0.; 64]; words[0] = 4.; words[1] = length as f64; Self { words, count: 2 } }
    fn pair(&mut self, kind: f64, value: f64) { self.words[self.count] = kind; self.words[self.count + 1] = value; self.count += 2; }
    fn number(&mut self, value: f64) { self.pair(1., value); }
    fn boolean(&mut self, value: bool) { self.pair(2., u8::from(value) as f64); }
    fn string(&mut self, value: crate::store::StrId) { self.pair(3., value.0 as f64); }
    fn null(&mut self) { self.words[self.count] = 0.; self.count += 1; }
    // captureWorldPresentation writes into one retained 900-byte payload.
    // A formatter overflow faults before any stagger field is replaced.
    fn bytes(&self, strings: &Strings, out: &mut Vec<u8>) -> Result<()> {
        presentation::world_payload_into(&self.words[..self.count], strings, out).map_err(|_| "World presentation record too large")
    }
}
pub struct WorldFields { payload: Vec<u8>, asteroids: Option<std::ops::Range<usize>> }
impl Default for WorldFields { fn default() -> Self { Self { payload: Vec::with_capacity(900), asteroids: None } } }
impl WorldFields {
    pub(super) fn has_asteroids(&self) -> bool { self.asteroids.is_some() }

    /// The map appends scripted rocks after all other live buildings. Preserve
    /// these IDs even if the first snapshot already finds some destroyed.
    pub fn set_asteroids(&mut self, count: usize, buildings: usize) -> Result<()> {
        let ids = super::world_anim::asteroids::suffix(count, buildings)?;
        self.asteroids = (!ids.is_empty()).then_some(ids);
        Ok(())
    }

    /// captureWorldPresentation's JSON record order and held checks. The
    /// native rows include cold affiliation and headings alongside health,
    /// station clocks, grabs, traps and tethers. No prop value is imported.
    pub fn take(&mut self, tick: f64, epoch: f64, store: &Store, strings: &Strings,
        props: &impl Props, names: [crate::store::StrId; 5], stagger: &mut Stagger) -> Result<()> {
        let buildings = props.building_count();
        let ordinary = self.asteroids.as_ref().map_or(buildings, |ids| ids.start);
        for index in 0..ordinary {
            let Some(building) = props.building(index).filter(|b| !b.turret) else { continue };
            let name = names.get(building.state as usize).copied().ok_or("invalid canonical building state")?;
            let team = jsrt::num_or(building.team, 0.);
            // JSON normalizes both signed zeros to 0, and all nonfinite team
            // numbers to null. The immediate-change identity does the same.
            let key = (building.state, if team == 0. { 0 } else if team.is_finite() { team.to_bits() } else { u64::MAX });
            let id = 200000. + index as f64;
            let script_prop = props.script_prop(index);
            if script_prop.is_none() && !stagger.needs_native(tick, 7., id, Some(key)) { continue; }
            let mut json = Json::new(11); json.number(index as f64); json.string(name); json.number(building.health); json.number(team);
            // Schema 7's nullable mode is otherwise unused on plain props.
            // Showing one again restores null. Its look still controls collision.
            if let Some(station) = building.station { json.string(names[if station.active_mode { 4 } else { 3 }]); }
            else if let Some((false, hidden)) = script_prop { json.string(hidden); }
            else { json.null(); }
            json.number(building.station.map_or(0., |s| jsrt::num_or(s.active, 0.)));
            json.number(building.station.map_or(0., |s| jsrt::num_or(s.pulse, 0.)));
            json.number(jsrt::num_or(building.facing, 0.)); json.number(jsrt::num_or(building.yaw, 0.));
            json.boolean(building.station.is_some_and(|s| s.served_health)); json.boolean(building.station.is_some_and(|s| s.served_ammo));
            json.bytes(strings, &mut self.payload)?;
            if let Some((visible, _)) = script_prop {
                // PostLoad can already have hidden a prop. Include it on the
                // first capture and let the delta writer skip identical bytes.
                stagger.offer_record(tick, 7., id, epoch, &self.payload, u64::from(visible), 1.)?;
            } else {
                stagger.offer_native(tick, 7., id, epoch, &self.payload, Some(key))?;
            }
        }
        if let Some(ids) = &self.asteroids {
            use super::world_anim::{asteroids, SCHEMA};
            if ids.end != buildings { return Err("scripted asteroid range changed"); }
            let looks = asteroids::Looks::capture(ids.clone(), |index| props.building_look(index))?;
            looks.write(&mut self.payload);
            // Offer the full image each capture. The delta writer compares
            // exact bytes, so even simultaneous deaths need only one change.
            stagger.offer_record(tick, f64::from(SCHEMA), f64::from(asteroids::ID), epoch, &self.payload, 0, 1.)?;
        }
        // captureWorldPresentation rounds creature time with toFixed(4), then
        // converts it back to a JSON number. Binary rounding followed by a decimal
        // formatter is observably different at ties and for signed zero.
        for index in 0..props.animation_count() {
            let Some(mut state) = props.animation(index) else { continue };
            state[2] = jsrt::numfmt::fixed_four_number(state[2]).ok_or("invalid creature publication clock")?;
            let mut json = Json::new(8); json.number(index as f64); for value in state { json.number(value); }
            json.bytes(strings, &mut self.payload)?;
            stagger.offer_native(tick, 9., 400000. + index as f64, epoch, &self.payload, None)?;
        }
        // captureWorldPresentation places traps after creature animation rows.
        // Their schema has its own stagger clock and retained insertion order.
        // A short publication cannot shift ids of authored traps that still exist.
        for index in 0..props.trap_count() {
            let Some(state) = props.trap(index) else { continue };
            let mut json = Json::new(4); json.number(index as f64); for value in state { json.number(value); }
            json.bytes(strings, &mut self.payload)?;
            stagger.offer_native(tick, 10., 500000. + index as f64, epoch, &self.payload, None)?;
        }
        // captureWorldPresentation keeps tows in canonical fleet order.
        // Only live source hulls offer rows; a dead target can still be referenced.
        // The target generation is serialized even though its current pose is not.
        for reference in &store.vehicles.vehicles {
            let Some(hull) = store.vehicle.get(*reference).filter(|v| v.alive) else { continue };
            let id = 300000. + hull.target_id;
            if !stagger.needs_native(tick, 8., id, None) { continue; }
            // A tow may name a dead hull still present in the fleet. Array
            // indexing rejects fractional, negative and NaN keys before cast.
            let target = if hull.tow_target.is_finite() && hull.tow_target >= 0. && hull.tow_target.fract() == 0. {
                store.vehicles.vehicles.get(hull.tow_target as usize).and_then(|r| store.vehicle.get(*r))
            } else { None };
            let mut json = Json::new(7); json.number(hull.target_id);
            json.number(target.map_or(0., |v| v.target_id)); json.number(target.map_or(0., |v| v.target_generation));
            json.pair(4., 3.); for value in hull.tow_local { json.number(value); }
            json.string(hull.tow_leg); json.number(jsrt::num_or(hull.tow_angle, 0.)); json.number(jsrt::num_or(hull.tow_winding, 0.));
            json.bytes(strings, &mut self.payload)?;
            stagger.offer_native(tick, 8., id, hull.target_generation, &self.payload, None)?;
        }
        Ok(())
    }
}
