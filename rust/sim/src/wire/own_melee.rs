//! A 2005 hero's own combo state as a personal field in his own datagram (`BNO1`, record kind
//! 38, `OWN_MELEE`): the state his combo machine is in, the tick its clock read zero and the tick
//! the server took the newest press still waiting in his combo, as the battle has them at the tick
//! of his own correction.
//!
//! His prediction reconciles his combo against it at the correction's own tick. Without it the
//! only combo pose he gets is the shared 20 Hz display (`0x0205`), which is of an earlier tick
//! than the correction whenever the two do not coincide: once an input of his reached the server
//! late, his prediction cannot tell the state the server took from it until a display of a later
//! tick arrives, and draws the old state meanwhile. The waiting press tells it when the server took
//! a late press it has not used yet (a press made before a chain window and taken inside it acts
//! only at the state's end, and differs from the state and clock only from then).
//!
//! It never travels in the shared world snapshot (`BNS1`), never reaches watchers or other
//! players, and is written only for a living, unseated saber hero (no combo machine, no field).
//! Its id is the soldier's own (`melee::ID_BASE` plus the unit slot) and its generation his life,
//! so a new life is a new field. The clock origin is rounded to 1/65,536 of a tick (well inside the
//! combo's own time tolerance) and the waiting press kept as its tick modulo 255, so the field
//! stays byte-identical while a state runs and a press waits, and the codec drops a field equal to
//! the acknowledged baseline's: it is on the wire only until the client has acknowledged a change.
//! A client takes it with each correction, from that datagram or the one it was encoded against.
//! A client built without kind 38 skips it inside `BNO1` with no fault; a server that does not
//! name kind 38 never writes it, and its clients reconcile from the shared display as before.

/// Personal field schema: kind 38 (`0x0200 + kind`).
pub const SCHEMA: f64 = 550.;
pub const REVISION: u16 = 1;
/// Encoded length: revision, state, clock origin, waiting press.
pub const LEN: usize = 13;
/// The clock origin's grid: 1/65,536 of a tick.
const GRID: f64 = 65_536.;
/// The waiting press's tick is kept modulo this; the value itself says no press waits.
const PRESS_WRAP: u32 = 255;
const NO_PRESS: u8 = 255;

/// The hero's own combo state at his correction's tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnMelee {
    /// Index of the active state in his class's combo machine.
    pub state: u16,
    /// Battle tick at which the state's clock read zero.
    pub origin: f64,
    /// The tick, modulo 255, at which the server took the newest press still waiting in his combo
    /// (a button press no transition has used or dropped yet); 255 when none waits.
    pub press: u8,
}

impl OwnMelee {
    /// The state and its origin rounded to the record's grid, no press waiting (a non-finite
    /// origin is none).
    pub fn of(state: u16, origin: f64) -> Option<Self> {
        origin.is_finite().then(|| Self { state, origin: jsrt::js_round(origin * GRID) / GRID, press: NO_PRESS })
    }

    /// With the newest waiting press taken on `tick` (none: no press waits).
    pub fn pressed(self, tick: Option<f64>) -> Self {
        let press = tick.filter(|t| t.is_finite() && *t >= 0.0).map_or(NO_PRESS, |t| (jsrt::js_round(t) as u32 % PRESS_WRAP) as u8);
        Self { press, ..self }
    }

    /// The tick the server took the newest waiting press on, for a press his prediction has on tick
    /// `mine`: the first tick at or after it with the record's remainder. A press is taken on its own
    /// tick or a few ticks later, never 255 ticks later, however long it then waits.
    pub fn press_after(&self, mine: f64) -> Option<f64> {
        if self.press == NO_PRESS || !mine.is_finite() || mine < 0.0 {
            return None;
        }
        let own = jsrt::js_round(mine) as u32 % PRESS_WRAP;
        let later = (u32::from(self.press) + PRESS_WRAP - own) % PRESS_WRAP;
        Some(jsrt::js_round(mine) + f64::from(later))
    }

    /// The record as one field's payload.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend(REVISION.to_le_bytes());
        out.extend(self.state.to_le_bytes());
        out.extend(self.origin.to_le_bytes());
        out.push(self.press);
    }

    /// The record from a whole payload (revision first); none when it is not exactly one
    /// revision 1 record with a finite origin.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != LEN || u16::from_le_bytes([bytes[0], bytes[1]]) != REVISION {
            return None;
        }
        let origin = f64::from_le_bytes(bytes[4..12].try_into().unwrap());
        origin.is_finite().then(|| Self { state: u16::from_le_bytes([bytes[2], bytes[3]]), origin, press: bytes[12] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hero_combo_record_round_trips_and_a_bad_one_is_refused() {
        let mut out = Vec::new();
        let pose = OwnMelee::of(7, 1234.5).unwrap().pressed(Some(1250.));
        pose.encode_into(&mut out);
        assert_eq!(out.len(), LEN);
        assert_eq!(OwnMelee::decode(&out), Some(pose));
        let mut bad = out.clone();
        bad[0] = 2;
        assert_eq!(OwnMelee::decode(&bad), None);
        assert_eq!(OwnMelee::decode(&out[..LEN - 1]), None);
        assert_eq!(OwnMelee::decode(&[out.as_slice(), &[0]].concat()), None);
        bad = out.clone();
        bad[4..12].copy_from_slice(&f64::NAN.to_le_bytes());
        assert_eq!(OwnMelee::decode(&bad), None);
        assert_eq!(OwnMelee::of(1, f64::INFINITY), None);
    }

    // The waiting press reads back as the tick the server took it, for the prediction's own press of that
    // tick or of up to 254 ticks before, across the wrap of its remainder, however long it has waited; none
    // reads as none.
    #[test]
    fn a_waiting_press_reads_back_as_the_tick_it_was_taken() {
        for taken in [0., 63., 254., 255., 1000., 4_000_000.] {
            let record = OwnMelee::of(1, 0.).unwrap().pressed(Some(taken));
            for earlier in [0., 1., 6., 200., 254.] {
                if taken >= earlier {
                    assert_eq!(record.press_after(taken - earlier), Some(taken), "taken {taken}, his own {earlier} before");
                }
            }
        }
        assert_eq!(OwnMelee::of(1, 0.).unwrap().press_after(90.), None);
        assert_eq!(OwnMelee::of(1, 0.).unwrap().pressed(None).press, NO_PRESS);
    }

    // The combo clock adds a sixtieth of a second each tick, so the origin it implies drifts in its
    // last bits from tick to tick; on the grid it is one value for the whole state.
    #[test]
    fn a_running_state_keeps_one_record() {
        let (entry, mut eval) = (1000.0, 0.0);
        let mut seen = Vec::new();
        for tick in 1000..1200 {
            eval += 1.0 / 60.0;
            let mut out = Vec::new();
            OwnMelee::of(3, (tick + 1) as f64 - eval * 60.0).unwrap().encode_into(&mut out);
            seen.push(out);
        }
        seen.dedup();
        assert_eq!(seen.len(), 1);
        assert_eq!(OwnMelee::decode(&seen[0]).unwrap().origin, entry);
        assert!((OwnMelee::of(3, 10.0 + 1.0 / 3.0).unwrap().origin - (10.0 + 1.0 / 3.0)).abs() < 1.0 / GRID);
    }
}
