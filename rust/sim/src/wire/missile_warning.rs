//! The 2005 incoming-missile warning as a personal field in a player's own datagram (`BNO1`,
//! record kind 40, `MISSILE_WARNING`): how far away the nearest missile is that guides on the
//! craft he flies, or on the craft, vehicle, turret or ship's gun he is the gunner of, in metres.
//! A ground vehicle's driver and a rider without a gun have no warning, as in the 2005 game.
//!
//! The field is there only while such a missile flies: its removal ends the warning. It never
//! travels in the shared world snapshot (`BNS1`), never reaches watchers or other players, and is
//! never written in a 2004 battle. A client built without kind 40 skips it with no fault.

use crate::store::Ref;
use crate::gen::{Store, Vehicle};
use crate::ordnance::module::{steers_in, OrdnanceOwnerState};

/// Personal field schema: kind 40 (`0x0200 + kind`). A player has one, with id 0.
pub const SCHEMA: f64 = 552.;
pub const REVISION: u16 = 1;
/// Encoded length: revision, then the distance.
pub const LEN: usize = 6;

pub fn encode_into(metres: f32, out: &mut Vec<u8>) {
    out.clear();
    out.extend(REVISION.to_le_bytes());
    out.extend(metres.to_le_bytes());
}

/// The distance from a whole payload; none when it is not exactly one revision 1 record of a
/// finite distance.
pub fn decode(bytes: &[u8]) -> Option<f32> {
    let bytes: [u8; LEN] = bytes.try_into().ok()?;
    let metres = f32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    (u16::from_le_bytes([bytes[0], bytes[1]]) == REVISION && metres.is_finite() && metres >= 0.0).then_some(metres)
}

/// The distance from `at` to the nearest of `missiles`.
pub(crate) fn nearest(at: [f64; 3], missiles: impl Iterator<Item = [f64; 3]>) -> Option<f32> {
    missiles
        .map(|m| v8math::hypot3(m[0] - at[0], m[1] - at[1], m[2] - at[2]))
        .filter(|d| d.is_finite())
        .reduce(v8math::min)
        .map(|d| d as f32)
}

/// The nearest missile guiding on this life of a ground battle's vehicle.
pub(crate) fn on_vehicle(store: &Store, ordnance: &OrdnanceOwnerState, hull: Ref<Vehicle>) -> Option<f32> {
    let v = store.vehicle.get(hull).filter(|v| v.alive)?;
    nearest(v.position, after(store, ordnance, v.target_id, v.target_generation))
}

/// The soldiers' and vehicles' missiles that turn toward the target `id` in its life `life`. A
/// round that cannot turn warns nobody, whatever it was fired at.
pub(crate) fn after<'a>(store: &'a Store, ordnance: &'a OrdnanceOwnerState, id: f64, life: f64) -> impl Iterator<Item = [f64; 3]> + 'a {
    store.ordnance.rounds.iter().filter_map(|&r| store.round.get(r))
        .filter(move |r| !r.dead && r.gone != Some(true) && r.target_id == Some(id) && r.target_generation == Some(life)
            && steers_in(ordnance, r.def))
        .map(|r| r.position)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::Round;

    #[test]
    fn a_distance_round_trips_and_a_bad_one_is_refused() {
        let mut out = Vec::new();
        encode_into(123.5, &mut out);
        assert_eq!((out.len(), decode(&out)), (LEN, Some(123.5)));
        assert_eq!(decode(&out[..5]), None);
        out[0] = 2;
        assert_eq!(decode(&out), None);
        for bad in [f32::NAN, f32::INFINITY, -1.0] {
            encode_into(bad, &mut out);
            assert_eq!(decode(&out), None);
        }
    }

    // The nearest missile counts, and only one that flies after this life of this vehicle.
    #[test]
    fn a_vehicle_is_warned_of_the_nearest_missile_that_follows_it() {
        let mut store = Store::default();
        let hull = store.vehicle.insert(Vehicle {
            alive: true, target_id: 7.0, target_generation: 3.0, position: [10.0, 0.0, 0.0], ..Default::default()
        });
        // Round classes: a missile that turns, a rocket that cannot, a shell.
        let ordnance = OrdnanceOwnerState::with_rounds(&[("missile", 2.0), ("missile", 0.0), ("shell", 2.0)]);
        assert_eq!(on_vehicle(&store, &ordnance, hull), None);
        let mut shot = |def: u32, x: f64, target: Option<f64>, life: f64, dead: bool| {
            let r = store.round.insert(Round {
                def: crate::store::DefId(def),
                position: [x, 0.0, 0.0], target_id: target, target_generation: Some(life), dead, ..Default::default()
            });
            store.ordnance.rounds.push(r);
            on_vehicle(&store, &ordnance, hull)
        };
        assert_eq!(shot(0, 11.0, None, 3.0, false), None);
        assert_eq!(shot(0, 12.0, Some(8.0), 3.0, false), None);
        assert_eq!(shot(0, 13.0, Some(7.0), 2.0, false), None);
        assert_eq!(shot(1, 13.5, Some(7.0), 3.0, false), None);
        assert_eq!(shot(2, 13.5, Some(7.0), 3.0, false), None);
        assert_eq!(shot(0, 14.0, Some(7.0), 3.0, true), None);
        assert_eq!(shot(0, 110.0, Some(7.0), 3.0, false), Some(100.0));
        assert_eq!(shot(0, 60.0, Some(7.0), 3.0, false), Some(50.0));
        assert_eq!(shot(0, 210.0, Some(7.0), 3.0, false), Some(50.0));
        store.vehicle.get_mut(hull).unwrap().alive = false;
        assert_eq!(on_vehicle(&store, &ordnance, hull), None);
    }
}
