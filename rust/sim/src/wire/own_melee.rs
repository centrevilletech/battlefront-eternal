//! A 2005 hero's own combo state as a personal field in his own datagram (`BNO1`, record kind
//! 38, `OWN_MELEE`): the state his combo machine is in and the tick its clock read zero, as the
//! battle has them at the tick of his own correction.
//!
//! His prediction reconciles his combo against it at the correction's own tick. Without it the
//! only combo pose he gets is the shared 20 Hz display (`0x0205`), which is of an earlier tick
//! than the correction whenever the two do not coincide: once an input of his reached the server
//! late, his prediction cannot tell the state the server took from it until a display of a later
//! tick arrives, and draws the old state meanwhile.
//!
//! It never travels in the shared world snapshot (`BNS1`), never reaches watchers or other
//! players, and is written only for a living, unseated saber hero (no combo machine, no field).
//! Its id is the soldier's own (`melee::ID_BASE` plus the unit slot) and its generation his life,
//! so a new life is a new field. The clock origin is rounded to 1/65,536 of a tick (well inside the
//! combo's own time tolerance) so the field stays byte-identical while a state runs, and the
//! codec drops a field equal to the acknowledged baseline's: it is on the wire only until the
//! client has acknowledged a change. A client keeps the last one it read; it stands for every
//! later correction of that life until it changes or is removed. A client built without kind 38
//! skips it inside `BNO1` with no fault; a server that does not name kind 38 never writes it,
//! and its clients reconcile from the shared display as before.

/// Personal field schema: kind 38 (`0x0200 + kind`).
pub const SCHEMA: f64 = 550.;
pub const REVISION: u16 = 1;
/// Encoded length: revision, state, clock origin.
pub const LEN: usize = 12;
/// The clock origin's grid: 1/65,536 of a tick.
const GRID: f64 = 65_536.;

/// The hero's own combo state at his correction's tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnMelee {
    /// Index of the active state in his class's combo machine.
    pub state: u16,
    /// Battle tick at which the state's clock read zero.
    pub origin: f64,
}

impl OwnMelee {
    /// The state and its origin rounded to the record's grid (a non-finite origin is none).
    pub fn of(state: u16, origin: f64) -> Option<Self> {
        origin.is_finite().then(|| Self { state, origin: jsrt::js_round(origin * GRID) / GRID })
    }

    /// The record as one field's payload.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend(REVISION.to_le_bytes());
        out.extend(self.state.to_le_bytes());
        out.extend(self.origin.to_le_bytes());
    }

    /// The record from a whole payload (revision first); none when it is not exactly one
    /// revision 1 record with a finite origin.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != LEN || u16::from_le_bytes([bytes[0], bytes[1]]) != REVISION {
            return None;
        }
        let origin = f64::from_le_bytes(bytes[4..12].try_into().unwrap());
        origin.is_finite().then(|| Self { state: u16::from_le_bytes([bytes[2], bytes[3]]), origin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hero_combo_record_round_trips_and_a_bad_one_is_refused() {
        let mut out = Vec::new();
        let pose = OwnMelee::of(7, 1234.5).unwrap();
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
