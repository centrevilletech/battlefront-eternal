//! One complete set of scripted asteroid looks, independent of the lossy
//! destruction effects. Placement and motion already come from the admitted map.
//! The field follows the world animation revision with the first live building
//! index and count (little-endian u16s), then four two-bit looks per byte,
//! lowest index first. The collision look order is built, destroyed, unbuilt.

use bfe_content::{battle::Battle, world_anim::MAX_ANIMATED_OBJECTS, GameFamily, Value};
use std::ops::Range;

pub const ID: u32 = 1;
const INVALID: &str = "invalid Battlefront II asteroid field";
const MAX_BYTES: usize = MAX_ANIMATED_OBJECTS.div_ceil(4);
const _: () = assert!(6 + MAX_BYTES <= 900);

/// The field length, including the revision.
pub const fn bytes(count: usize) -> usize { 6 + count.div_ceil(4) }

/// Map admission appends the generated instances after all authored ones.
/// Only generated rows can have `asteroidMotion`. They all have a live model.
/// In particular, an ordinary authored asteroid keeps its building summary.
pub fn count(battle: &Battle) -> usize {
    if battle.family != GameFamily::Swbf2 {
        return 0;
    }
    battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Value::as_array)
        .unwrap_or(&[]).iter().rev().take_while(|row| {
            row.get("asteroidMotion").is_some() && row.get("base").and_then(Value::as_str) == Some("asteroid")
        }).count()
}

/// Resolve the generated suffix against this scene's own live building list.
/// A receiver must not let a field name unrelated buildings.
pub fn ids(battle: &Battle, buildings: usize) -> Result<Range<usize>, &'static str> {
    suffix(count(battle), buildings)
}

pub(crate) fn suffix(count: usize, buildings: usize) -> Result<Range<usize>, &'static str> {
    if count > MAX_ANIMATED_OBJECTS || count > buildings || (count != 0 && buildings > usize::from(u16::MAX) + 1) {
        return Err(INVALID);
    }
    Ok(buildings - count..buildings)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Looks {
    first: u16,
    count: u16,
    packed: [u8; MAX_BYTES],
}

impl Looks {
    fn empty(ids: Range<usize>) -> Result<Self, &'static str> {
        if ids.is_empty() || ids.len() > MAX_ANIMATED_OBJECTS || ids.end > usize::from(u16::MAX) + 1 {
            return Err(INVALID);
        }
        Ok(Self { first: ids.start as u16, count: ids.len() as u16, packed: [0; MAX_BYTES] })
    }

    /// Sample the canonical looks even on the first publication, before a
    /// staggered building summary would normally have become due.
    pub fn capture(ids: Range<usize>, mut look: impl FnMut(usize) -> Option<u8>) -> Result<Self, &'static str> {
        let mut out = Self::empty(ids.clone())?;
        for (i, id) in ids.enumerate() {
            let value = look(id).filter(|&look| look <= 2).ok_or(INVALID)?;
            out.packed[i / 4] |= value << ((i % 4) * 2);
        }
        Ok(out)
    }

    /// Write the complete field, revision included, into reserved storage.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.clear();
        out.extend_from_slice(&super::REVISION.to_le_bytes());
        out.extend_from_slice(&self.first.to_le_bytes());
        out.extend_from_slice(&self.count.to_le_bytes());
        out.extend_from_slice(&self.packed[..usize::from(self.count).div_ceil(4)]);
    }

    /// Validate the complete body before making any of its looks visible.
    pub fn read(body: &[u8]) -> Result<Self, &'static str> {
        let [a, b, c, d, packed @ ..] = body else { return Err(INVALID) };
        let first = usize::from(u16::from_le_bytes([*a, *b]));
        let count = usize::from(u16::from_le_bytes([*c, *d]));
        let mut out = Self::empty(first..first + count)?;
        if packed.len() != count.div_ceil(4)
            || packed.iter().any(|b| b & (b >> 1) & 0x55 != 0)
            || (count % 4 != 0 && packed[packed.len() - 1] >> ((count % 4) * 2) != 0)
        {
            return Err(INVALID);
        }
        out.packed[..packed.len()].copy_from_slice(packed);
        Ok(out)
    }

    pub fn ids(&self) -> Range<usize> {
        let start = usize::from(self.first);
        start..start + usize::from(self.count)
    }

    pub fn get(&self, building: usize) -> Option<u8> {
        let i = building.checked_sub(usize::from(self.first))?;
        (i < usize::from(self.count)).then(|| (self.packed[i / 4] >> ((i % 4) * 2)) & 3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asteroid_looks_require_canonical_ranges_and_padding() {
        for count in [1, 2, 3, 4, 200, MAX_ANIMATED_OBJECTS] {
            let ids = 37..37 + count;
            let sample = Looks::capture(ids.clone(), |i| Some((i % 3) as u8)).unwrap();
            let mut field = Vec::new();
            sample.write(&mut field);
            assert_eq!(field.len(), bytes(count));
            let read = Looks::read(&field[2..]).unwrap();
            assert_eq!(read, sample);
            assert_eq!(read.ids(), ids);
            assert_eq!(read.get(36), None);
            assert_eq!(read.get(ids.end), None);
            for id in ids {
                assert_eq!(read.get(id), Some((id % 3) as u8));
            }
            assert!(Looks::read(&field[2..field.len() - 1]).is_err());
            field.push(0);
            assert!(Looks::read(&field[2..]).is_err());
        }
        for body in [[0, 0, 0, 0, 0], [255, 255, 2, 0, 0], [0, 0, 4, 0, 0xc0], [0, 0, 3, 0, 0x40]] {
            assert!(Looks::read(&body).is_err());
        }
        assert!(Looks::capture(0..MAX_ANIMATED_OBJECTS + 1, |_| Some(0)).is_err());
        assert!(Looks::capture(0..1, |_| Some(3)).is_err());
        assert!(Looks::capture(0..1, |_| None).is_err());
        assert!(super::super::validate(2, &[0, 0, 1, 0, 0]).is_err());
    }
}
