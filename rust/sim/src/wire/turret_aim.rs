//! A manned 2005 turret's asked aim as a personal field in its gunner's own datagram (`BNO1`,
//! record kind 37, `TURRET_AIM`): the yaw and pitch his mouse asked for that the turret has not
//! turned yet, tied to the authority tick of his own correction.
//!
//! It never travels in the shared world snapshot (`BNS1`), never reaches watchers or other
//! players, and is never emitted for bot-manned turrets or 2004 battles. A match whose record
//! table names kind 37 turns 2005 turrets by their class speeds (`bfe_pose::slew`); the gunner's
//! client enables that prediction only when the match names it. A client built without kind 37
//! skips the optional field inside `BNO1` with no fault and keeps its ordinary own-player
//! envelope (`mode = 3`, `flags = 0`, 6 values).

/// Personal field schema: kind 37 (`0x0200 + kind`). Its id is the turret record's own; its
/// generation is the `BNO1` authority tick so every correction tick carries its matching ask even
/// when the ask returns to `[0, 0]` against an older baseline.
pub const SCHEMA: f64 = 549.;
pub const REVISION: u16 = 1;
/// Encoded length: revision, then the asked yaw and pitch.
pub const LEN: usize = 18;

/// The asked yaw and pitch, as one field's payload.
pub fn encode_into(ask: [f64; 2], out: &mut Vec<u8>) {
    out.clear();
    out.extend(REVISION.to_le_bytes());
    for v in ask {
        out.extend(v.to_le_bytes());
    }
}

/// Clamps finite asked angles to a full turn (and maps non-finite values to zero) before encoding,
/// so the server never writes a payload its own decoder refuses.
pub fn encode_safe(ask: [f64; 2], out: &mut Vec<u8>) {
    let tau = std::f64::consts::TAU;
    let safe = ask.map(|v| if v.is_finite() { v.clamp(-tau, tau) } else { 0.0 });
    encode_into(safe, out);
}

/// The asked yaw and pitch from a whole payload (revision first); none when it is not exactly one
/// revision 1 record of finite numbers within a full turn.
pub fn decode(bytes: &[u8]) -> Option<[f64; 2]> {
    if bytes.len() != LEN || u16::from_le_bytes([bytes[0], bytes[1]]) != REVISION {
        return None;
    }
    let at = |i: usize| f64::from_le_bytes(bytes[2 + 8 * i..10 + 8 * i].try_into().unwrap());
    let ask = [at(0), at(1)];
    ask.iter()
        .all(|v| v.is_finite() && v.abs() <= std::f64::consts::TAU)
        .then_some(ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_asked_aim_round_trips_and_a_bad_one_is_refused() {
        let mut out = Vec::new();
        encode_into([0.75, -0.25], &mut out);
        assert_eq!(out.len(), LEN);
        assert_eq!(decode(&out), Some([0.75, -0.25]));
        let mut bad = out.clone();
        bad[0] = 2;
        assert_eq!(decode(&bad), None);
        encode_into([f64::NAN, 0.0], &mut out);
        assert_eq!(decode(&out), None);
        encode_into([10.0, 0.0], &mut out);
        assert_eq!(decode(&out), None);
        assert_eq!(decode(&[1, 0, 0]), None);
        encode_safe([f64::NAN, 99.0], &mut out);
        assert_eq!(decode(&out), Some([0.0, std::f64::consts::TAU]));
    }

    // Drives the real server turret mount writer for both 2004 and 2005 turrets: both emit the
    // unchanged 6-value mode-3 envelope (flags = 0), while only a 2005 slewing turret yields a
    // TURRET_AIM ask for the gunner's own datagram.
    #[test]
    fn wire_own_turret_returns_asked_aim_only_for_2005_turrets_and_keeps_released_mount_bytes() {
        use crate::combat::defs::WeaponDefs;
        use crate::prediction::corrections::decode_mounted_fixed;
        use crate::seats::turrets::{Slew, TurretDesc, TurretSide};
        use crate::wire::store_own::Capture;

        let defs = WeaponDefs::default();
        let mut own = Capture::new(&defs);

        let t2004 = TurretSide {
            yaw: 0.4, pitch: -0.1, yaw_vel: 0.2, pitch_vel: 0.0, gun_yaw: 0.4, gun_pitch: -0.1,
            ask_yaw: 1.0, ask_pitch: 0.2,
            desc: TurretDesc { slew: None, ..Default::default() },
            ..Default::default()
        };
        let ask2004 = crate::vehicles::module::f2::live_seats::wire_own_turret_mount(&t2004, 5., 2., None, &mut own, &defs).unwrap();
        assert_eq!(ask2004, None);
        let decoded2004 = decode_mounted_fixed(Some(&own.mounted.value)).unwrap();
        assert_eq!((decoded2004.mode, decoded2004.flags, decoded2004.value_count, decoded2004.id, decoded2004.generation), (3, 0, 6, 5, 2));

        let t2005 = TurretSide {
            yaw: 0.4, pitch: -0.1, yaw_vel: 0.2, pitch_vel: 0.0, gun_yaw: 0.4, gun_pitch: -0.1,
            ask_yaw: 0.75, ask_pitch: -0.15,
            desc: TurretDesc {
                slew: Some(Slew { yaw_speed: 1.5, pitch_speed: 1.0, yaw_ramp: 10.0, pitch_ramp: 10.0 }),
                ..Default::default()
            },
            ..Default::default()
        };
        let ask2005 = crate::vehicles::module::f2::live_seats::wire_own_turret_mount(&t2005, 5., 2., None, &mut own, &defs).unwrap();
        assert_eq!(ask2005, Some((5., [0.75, -0.15])));
        let decoded2005 = decode_mounted_fixed(Some(&own.mounted.value)).unwrap();
        assert_eq!((decoded2005.mode, decoded2005.flags, decoded2005.value_count, decoded2005.id, decoded2005.generation), (3, 0, 6, 5, 2));
        assert_eq!(decoded2004.values[..6], decoded2005.values[..6]);
    }
}
