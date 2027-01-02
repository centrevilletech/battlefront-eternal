//! Snapshot field leases expire at the next receive. Retain one bounded copy
//! of changed semantic fields until their native owners consume this batch.
use bfe_presentation::network_layout::{net_kind as k, net_limits as l, net_record as r};
const CAPACITY: usize = 2048;
#[derive(Clone)]
pub struct Field {
    pub row: [f64; r::STRIDE],
    pub bytes: [u8; l::FIELD_PAYLOAD],
    pub length: usize,
}
impl Field {
    /// The hero flag belongs to a unit life, independent of its class.
    pub(crate) fn awarded_hero(&self) -> Option<((u32, u32), bool)> {
        if self.row[r::KIND] != f64::from(k::SUMMARY) || self.row[r::SCHEMA] != 6. {
            return None;
        }
        let bytes = self.bytes.get(..self.length)?;
        let (id, _) = super::hud_feed::unit_slot(&self.row, bytes)?;
        Some(((id, self.row[r::GENERATION] as u32), bytes[4] & 1 != 0))
    }
}

impl Default for Field {
    fn default() -> Self {
        Self { row: [0.; r::STRIDE], bytes: [0; l::FIELD_PAYLOAD], length: 0 }
    }
}
// A receive can publish more than one semantic field for a wire identity.
// Preserve arrival order until the displayed frame consumes the journal.
// Payload bytes outlive Session's temporary publication leases, but resource
// views never borrow these copies beyond that frame's synchronous call.
// This bank is sized before the first datagram, including a paused window.
pub struct Publications {
    recent: Recent,
    // Schema 8 is a staggered delta. A gunner may enter after the last
    // attachment changed, long after that frame's journal was consumed.
    attached_tows: Vec<(u32, u32)>,
    // Soldiers (slot, life) whose stealth field was switched on since the
    // journal was last consumed.
    stealth_on: Vec<(u32, u32)>,
    rows: Vec<Field>,
    at: usize,
    count: usize,
    pub refused: u64,
}
impl Default for Publications {
    fn default() -> Self {
        Self { recent: Default::default(), attached_tows: Vec::with_capacity(l::SLOTS),
            stealth_on: Vec::with_capacity(l::SLOTS),
            rows: vec![Field::default(); CAPACITY], at: 0, count: 0, refused: 0 }
    }
}
impl Publications {
    pub(super) fn tow_attached(&self, id: u32, generation: u32) -> bool {
        self.attached_tows.contains(&(id, generation))
    }

    pub(super) fn push_stealth_on(&mut self, id: (u32, u32)) {
        if self.stealth_on.len() < l::SLOTS && !self.stealth_on.contains(&id) {
            self.stealth_on.push(id);
        }
    }
    pub(super) fn stealth_on(&self) -> &[(u32, u32)] {
        &self.stealth_on
    }

    fn observe_tow(&mut self, row: &[f64], bytes: &[u8]) {
        let generation = row[r::GENERATION] as u32;
        if row[r::KIND] == f64::from(k::TOMBSTONE) {
            self.attached_tows.retain(|&key| key != (row[r::ID] as u32, generation));
            return;
        }
        if row[r::KIND] != f64::from(k::SUMMARY) || row[r::SCHEMA] != 8. { return; }
        // WorldFields::take puts the source id in the payload and its life
        // in the field header. Ignore the leg name without allocating it.
        type Tow = (u32, u32, u32, [f64; 3], serde::de::IgnoredAny, f64, f64);
        let Ok((id, target, ..)) = serde_json::from_slice::<Tow>(bytes) else { return };
        if row[r::ID] != 300_000. + f64::from(id) { return; }
        if let Some(at) = self.attached_tows.iter().position(|&(owner, _)| owner == id) {
            if self.attached_tows[at].1 > generation { return; }
            self.attached_tows.swap_remove(at);
        }
        if target != 0 && self.attached_tows.len() < l::SLOTS {
            self.attached_tows.push((id, generation));
        }
    }

    // Keep the newest field when a long pause exhausts the journal. Identity
    // and generation travel with every payload; array position is no lease.
    pub fn push(&mut self, row: &[f64], bytes: &[u8]) {
        if row[r::KIND] == f64::from(k::COMBAT) && !self.recent.accept(row) {
            return;
        }
        if bytes.len() > l::FIELD_PAYLOAD {
            self.refused += 1;
            return;
        }
        self.observe_tow(row, bytes);
        if self.count == CAPACITY {
            self.at = (self.at + 1) % CAPACITY;
            self.count -= 1;
            self.refused += 1;
        }
        let at = (self.at + self.count) % CAPACITY;
        let field = &mut self.rows[at];
        field.row.copy_from_slice(row);
        field.bytes[..bytes.len()].copy_from_slice(bytes);
        field.length = bytes.len();
        self.count += 1;
    }
    pub fn iter(&self) -> impl Iterator<Item = &Field> {
        (0..self.count).map(|n| &self.rows[(self.at + n) % CAPACITY])
    }
    // Clearing consumed rows must retain duplicate suppression across frames.
    // Resetting an epoch is different: the same ids and ticks can legitimately
    // appear in another battle, so its receipt clocks must be discarded too.
    // Both operations retain the backing bytes and identity table.
    pub fn reset(&mut self) {
        self.clear();
        self.recent.clear();
        self.attached_tows.clear();
    }
    pub fn clear(&mut self) {
        self.at = 0;
        self.count = 0;
        self.stealth_on.clear();
    }
}

// NetworkCombatViews.seen suppresses a reliable repeat and a datagram repeat
// together. Keep schema clocks separately: an end can share its birth's id.
struct Seen {
    key: Option<(u32, u32)>,
    ticks: [f64; 9],
}
struct Recent {
    rows: Vec<Seen>,
    index: super::index::Index,
    next: usize,
}
impl Default for Recent {
    fn default() -> Self {
        Self {
            rows: (0..4096).map(|_| Seen { key: None, ticks: [f64::NEG_INFINITY; 9] }).collect(),
            index: super::index::Index::new(4096),
            next: 0,
        }
    }
}
impl Recent {
    fn clear(&mut self) {
        self.index.clear();
        for row in &mut self.rows {
            row.key = None;
            row.ticks.fill(f64::NEG_INFINITY);
        }
        self.next = 0;
    }
    // NetworkCombatViews treats reliable and datagram delivery as one stream.
    // A terminal may share a birth's id and tick; keep separate schema clocks
    // so suppressing a repeated birth cannot suppress its first terminal.
    // The oldest identity is evicted with its index entry before slot reuse.
    fn accept(&mut self, row: &[f64]) -> bool {
        let schema = row[r::SCHEMA] as usize;
        if schema >= 9 {
            return false;
        }
        let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
        let index = if let Some(&index) = self.index.get(&key) {
            index
        } else {
            let index = self.next;
            self.next = (self.next + 1) % self.rows.len();
            if let Some(old) = self.rows[index].key {
                self.index.remove(&old);
            }
            self.rows[index] = Seen { key: Some(key), ticks: [f64::NEG_INFINITY; 9] };
            self.index.insert(key, index);
            index
        };
        if row[r::TICK] <= self.rows[index].ticks[schema] {
            return false;
        }
        self.rows[index].ticks[schema] = row[r::TICK];
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server sends the cue of a blast twice. It must flash and sound once.
    #[test]
    fn the_second_copy_of_a_cue_is_dropped_even_in_a_later_frame() {
        let mut fields = Publications::default();
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = f64::from(k::COMBAT);
        row[r::SCHEMA] = 8.;
        (row[r::ID], row[r::GENERATION], row[r::TICK]) = (40., 1., 100.);
        let cue = br#"{"kind":"shot","ownerId":9,"weaponId":1}"#;
        fields.push(&row, cue);
        assert_eq!(fields.iter().count(), 1);
        fields.clear();
        fields.push(&row, cue);
        assert_eq!(fields.iter().count(), 0);
        // IDs may skip: the pellets of a blast use up theirs.
        row[r::ID] = 48.;
        fields.push(&row, cue);
        assert_eq!(fields.iter().count(), 1);
    }

    #[test]
    fn tow_flags_belong_to_the_source_life_and_end_at_retirement_or_epoch_change() {
        let mut fields = Publications::default();
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = f64::from(k::SUMMARY);
        row[r::SCHEMA] = 8.;
        row[r::ID] = 300007.;
        row[r::GENERATION] = 4.;
        let attached = br#"[7,12,9,[0,1,2],"right",1.2,0.4]"#;
        fields.push(&row, attached);
        fields.clear();
        assert!(fields.tow_attached(7, 4));
        assert!(!fields.tow_attached(7, 5));
        assert!(!fields.tow_attached(12, 9));
        fields.push(&row, b"[7,0");
        assert!(fields.tow_attached(7, 4));

        row[r::GENERATION] = 5.;
        fields.push(&row, attached);
        assert!(!fields.tow_attached(7, 4));
        let mut tombstone = [0.; r::STRIDE];
        tombstone[r::KIND] = f64::from(k::TOMBSTONE);
        tombstone[r::ID] = 7.;
        tombstone[r::GENERATION] = 4.;
        fields.push(&tombstone, &[]);
        assert!(fields.tow_attached(7, 5));
        tombstone[r::GENERATION] = 5.;
        fields.push(&tombstone, &[]);
        assert!(!fields.tow_attached(7, 5));

        fields.push(&row, attached);
        fields.reset();
        assert!(!fields.tow_attached(7, 5));
    }
}
