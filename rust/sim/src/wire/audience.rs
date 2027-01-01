//! Entitlements belong to an image the recipient was actually sent. A delta
//! projects both images independently before comparing fields or entity slots.
use crate::gen::{WireClass, WireEntry, WireField};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Audience {
    pub(crate) offer: Option<u16>,
    pub(crate) dedicated: bool,
    // Only a nonempty repair target needs a distinct audience.
    pub(crate) repair: Option<u32>,
    // Indexed by canonical soldier identity, never by its reused wire slot.
    pub(super) hidden: [u32; 16],
}

impl Audience {
    pub(crate) fn hide(&mut self, id: u32) {
        if let Some(word) = self.hidden.get_mut((id / 32) as usize) {
            *word |= 1 << (id % 32);
        }
    }

    fn hidden(&self, id: f64) -> bool {
        let index = id as u32;
        id == f64::from(index)
            && self
                .hidden
                .get((index / 32) as usize)
                .is_some_and(|word| word & (1 << (index % 32)) != 0)
    }

    pub(crate) fn count(&self) -> u32 {
        self.hidden.iter().map(|word| word.count_ones()).sum()
    }

    pub(crate) fn reveal_units(&mut self) {
        self.hidden.fill(0);
    }

    pub(crate) fn permits_entry(&self, entry: &WireEntry) -> bool {
        !matches!(entry.cls, WireClass::Soldier | WireClass::Droideka)
            || !self.hidden(entry.entity_id)
    }

    /// Only private corrections carry precise cooldowns and target identities.
    /// Decode the canonical sparse schema 6 into reserved scratch, preserving the
    /// selected equipment and public activity cues. Never alter a retained field.
    pub(crate) fn project<'a>(
        &self,
        field: &'a WireField,
        scratch: &'a mut WireField,
    ) -> Result<&'a WireField, &'static str> {
        if !self.dedicated || field.schema != 6. {
            return Ok(field);
        }
        let input = &field.payload;
        let header = input.get(..21).ok_or("invalid unit header")?;
        let id = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        if f64::from(id) + 100000. != field.id
            || header[19] > 12
            || input.len() > scratch.payload.capacity()
        {
            return Err("invalid unit field");
        }
        scratch.id = field.id;
        scratch.schema = field.schema;
        scratch.generation = field.generation;
        let out = &mut scratch.payload;
        out.clear();
        out.extend_from_slice(header);
        let mut at = 21 + usize::from(header[20]);
        let repair = input.get(21..at).ok_or("invalid repair length")?;
        if self.repair == Some(id) {
            out.extend_from_slice(repair);
        } else {
            out[20] = 0;
        }
        for _ in 0..header[19] {
            let row = input.get(at..at + 5).ok_or("invalid unit activity")?;
            at += 5;
            out.extend_from_slice(&row[..3]);
            out.push(row[3] & 0x0f); // Exclude lock completion.
            let mask = row[4];
            let write_mask = out.len();
            out.push(0);
            for i in 0..7 {
                if mask & (1 << i) == 0 {
                    continue;
                }
                let bytes = input.get(at..at + 4).ok_or("invalid unit timer")?;
                at += 4;
                let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                // Busy and reload are positive. Throwing uses a -1 idle sentinel.
                if ((i == 1 || i == 2) && value > 0.) || (i == 3 && value >= 0.) {
                    out[write_mask] |= 1 << i;
                    out.extend_from_slice(&1_f32.to_le_bytes());
                }
            }
            if mask & 128 != 0 {
                at += 6;
            }
        }
        if at != input.len() {
            return Err("invalid unit field length");
        }
        Ok(scratch)
    }

    pub(crate) fn permits_field(&self, field: &WireField) -> bool {
        if field.schema == f64::from(super::mission::HERO_OFFER_SCHEMA) {
            let Some(slot) = self.offer.filter(|&slot| field.id == f64::from(slot)) else { return false };
            // The mission bank prefixes every body with its record revision.
            let Ok((super::mission::REVISION, body)) = super::revisions::split_revision(&field.payload) else { return false };
            return super::mission::read_hero_offer(body).is_ok_and(|offer| offer.slot == slot);
        }
        if field.schema == 6.
            || field.schema == f64::from(crate::movement::soldier::swbf2::body::DISPLAY_SCHEMA)
        {
            return !self.hidden(field.id - 100000.);
        }
        true
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Projection {
    pub current: Audience,
    pub baseline: Audience,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn precise_timers_and_target_keys_are_not_shared_and_changes_are_indistinguishable() {
        let mut field = WireField {
            id: 100003.,
            schema: 6.,
            generation: 5.,
            payload: vec![0; 21],
        };
        field.payload[0] = 3;
        field.payload[4] = crate::wire::presentation::UNIT_DISGUISED;
        field.payload[19] = 1;
        field.payload[20] = 3;
        field.payload.extend_from_slice(b"key");
        field.payload.extend_from_slice(&[8, 0, 1, 0x1f, 255]);
        for value in [0.5_f32, 0.2, 2.1, 0.4, 0.65, 0.72, 1.5] {
            field.payload.extend(value.to_le_bytes());
        }
        field.payload.extend_from_slice(&[21, 1, 2, 3, 4, 5]);
        let mut scratch = WireField {
            payload: Vec::with_capacity(900),
            ..Default::default()
        };
        let other = Audience {
            dedicated: true,
            ..Audience::default()
        };
        let mut owner = other;
        owner.repair = Some(3);
        let public = other.project(&field, &mut scratch).unwrap().payload.clone();
        assert_eq!(public[4], crate::wire::presentation::UNIT_DISGUISED);
        assert_eq!(public[20], 0);
        assert_eq!(&public[21..26], &[8, 0, 1, 15, 14]);
        assert_eq!(public.len(), 26 + 12);
        let own = owner.project(&field, &mut scratch).unwrap();
        assert_eq!(own.payload[4], crate::wire::presentation::UNIT_DISGUISED);
        assert_eq!(&own.payload[21..24], b"key");
        assert_eq!(&own.payload[24..], &public[21..]);
        field.payload[21..24].copy_from_slice(b"new");
        field.payload[33..37].copy_from_slice(&0.37_f32.to_le_bytes());
        field.payload.pop();
        assert!(other.project(&field, &mut scratch).is_err());
        field.payload.push(66);
        assert_eq!(other.project(&field, &mut scratch).unwrap().payload, public);
        for end in 0..field.payload.len() {
            let mut cut = field.clone();
            cut.payload.truncate(end);
            assert!(other.project(&cut, &mut scratch).is_err());
        }
    }
}
