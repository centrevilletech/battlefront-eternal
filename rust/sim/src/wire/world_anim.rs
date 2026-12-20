//! A 2005 battle's world animation clocks (kind
//! `WORLD_ANIM` = 35, shared world field `0x0223`, id 0, revisions 1 and 2,
//! little-endian): which of the map's animation groups place objects, in
//! the order they apply (the paused ones, the earliest to have placed their
//! objects first, then the playing ones in the groups' order; a client
//! applies them in the field's order), each with its clock (a map without
//! terrain sends its clocks in the Space record):
//!
//! - u16 revision (the field's), u8 count (at most [`MAX_GROUPS`]);
//! - per group: u16 group (its place in the map's groups), u8 state (1
//!   playing, 2 paused), u32 origin (playing: the tick its clip time was 0;
//!   paused: the ticks into its clip it last placed its objects at).
//!
//! The groups that place nothing (never played, or paused before they
//! did) are left out. A client places every animated prop from these alone
//! (`SpaceWorldAnims::pose_from_clocks`), the same at any tick it joins.
//! Clocks alone are optional.
//!
//! Revision 2 adds id 1 for the looks of script-created asteroids. A map
//! with no authored animation groups can publish this field alone. When
//! this field exists, receiving this kind is required to join the battle.
use super::revisions::{field_schema, WORLD_ANIM};

pub mod asteroids;

pub const CLOCKS_ONLY: u16 = 1;
pub const REVISION: u16 = 2;
pub const SCHEMA: u16 = field_schema(WORLD_ANIM);
/// The most groups one field carries.
pub const MAX_GROUPS: usize = 64;
// Every group a map may hold fits the field (`bfe_content::world_anim::check_limits`).
const _: () = assert!(bfe_content::world_anim::MAX_GROUPS <= MAX_GROUPS);
const ENTRY_BYTES: usize = 7;
/// The field at its largest, its revision included.
pub const LARGEST_BYTES: usize = 2 + 1 + MAX_GROUPS * ENTRY_BYTES;
const INVALID: &str = "invalid Battlefront II world animation field";

/// The body (after the revision) of `clocks`.
pub fn write(clocks: &[(u16, u8, u32)], out: &mut Vec<u8>) -> Result<(), &'static str> {
    if clocks.len() > MAX_GROUPS {
        return Err(INVALID);
    }
    out.push(clocks.len() as u8);
    for &(group, state, origin) in clocks {
        if !(1..=2).contains(&state) {
            return Err(INVALID);
        }
        out.extend(group.to_le_bytes());
        out.push(state);
        out.extend(origin.to_le_bytes());
    }
    Ok(())
}

fn parse(id: u32, body: &[u8], mut emit: impl FnMut((u16, u8, u32))) -> Result<(), &'static str> {
    let (&count, entries) = body.split_first().ok_or(INVALID)?;
    let count = usize::from(count);
    if id != 0 || count > MAX_GROUPS || entries.len() != count * ENTRY_BYTES {
        return Err(INVALID);
    }
    let (rows, _) = entries.as_chunks::<ENTRY_BYTES>();
    for (at, entry) in rows.iter().enumerate() {
        let group = u16::from_le_bytes([entry[0], entry[1]]);
        let state = entry[2];
        let origin = u32::from_le_bytes([entry[3], entry[4], entry[5], entry[6]]);
        // A group is applied once: a repeat is a malformed field.
        let repeated = rows[..at].iter().any(|e| e[..2] == entry[..2]);
        if !(1..=2).contains(&state) || repeated {
            return Err(INVALID);
        }
        emit((group, state, origin));
    }
    Ok(())
}

/// Checks a field's id and body whole.
pub fn validate(id: u32, body: &[u8]) -> Result<(), &'static str> {
    if id == asteroids::ID {
        return asteroids::Looks::read(body).map(drop);
    }
    parse(id, body, |_| {})
}

/// Reads a field's body into `out` (cleared first).
pub fn read_into(id: u32, body: &[u8], out: &mut Vec<(u16, u8, u32)>) -> Result<(), &'static str> {
    out.clear();
    parse(id, body, |entry| out.push(entry)).inspect_err(|_| out.clear())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_read_back_whole_and_a_bad_field_is_refused() {
        let clocks = [(3u16, 2u8, 240u32), (0, 1, 0), (300, 1, 4_000_000_000)];
        let mut body = Vec::new();
        write(&clocks, &mut body).unwrap();
        assert_eq!(body.len(), 1 + 3 * 7);
        let mut back = Vec::new();
        read_into(0, &body, &mut back).unwrap();
        assert_eq!(back, clocks);
        // An empty list is a field too: nothing has played yet.
        let mut empty = Vec::new();
        write(&[], &mut empty).unwrap();
        read_into(0, &empty, &mut back).unwrap();
        assert!(back.is_empty());
        // Another id, a short or long body, a stopped or unknown state, a
        // group twice, too many groups: refused.
        assert!(validate(1, &body).is_err());
        assert!(validate(0, &body[..body.len() - 1]).is_err());
        assert!(validate(0, &[body.as_slice(), &[0]].concat()).is_err());
        assert!(validate(0, &[]).is_err());
        for state in [0u8, 3] {
            let mut bad = body.clone();
            bad[3] = state;
            assert!(validate(0, &bad).is_err());
        }
        let mut twice = Vec::new();
        write(&[(5, 1, 0), (5, 2, 9)], &mut twice).unwrap();
        assert!(validate(0, &twice).is_err());
        assert!(write(&[(0, 0, 0)], &mut Vec::new()).is_err());
        let many: Vec<_> = (0..=MAX_GROUPS as u16).map(|g| (g, 1, 0)).collect();
        assert!(write(&many, &mut Vec::new()).is_err());
    }
}
