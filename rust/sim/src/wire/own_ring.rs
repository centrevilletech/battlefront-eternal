//! Per-client own baselines keep the exact body and personal fields the
//! client received. Retired frames return storage, independently of tick gaps.
use crate::gen::WireField;
use super::{codec::Result, host::Own, ring::SnapshotRing};

struct Row { audience: Option<super::audience::Audience>, value: Own, payload: Vec<u8>, fields: Vec<WireField> }
impl Row {
    // prepareOwn reserves four personal fields (spawn, personal record, a manned
    // 2005 turret's asked aim or a hero's combo state, and a missile warning)
    // and one complete correction. Nested
    // buffers belong to the row across optional-section changes. They are
    // never dropped when a dead player temporarily has no body.
    fn new() -> Self {
        Self { audience: None, value: Own { payload: None, summaries: Vec::with_capacity(4) }, payload: Vec::with_capacity(768),
            fields: (0..4).map(|_| WireField { payload: Vec::with_capacity(96), ..Default::default() }).collect() }
    }
    // prepareOwn replaces personal fields rather than merging omissions.
    // Return the previous optional payload to its original byte bank first.
    // Failure leaves that bank available for a later valid publication.
    fn write(&mut self, payload: Option<&[u8]>, fields: &[WireField]) -> Result<()> {
        if let Some(old) = self.value.payload.take() { self.payload = old; }
        self.fields.extend(self.value.summaries.drain(..));
        if let Some(bytes) = payload {
            if bytes.len() > 1100 { return Err("own-player envelope exceeds budget"); }
            if bytes.len() > self.payload.capacity() { self.payload.try_reserve(bytes.len().saturating_sub(self.payload.len()))
                .map_err(|_| "own-player envelope exceeds budget")?; }
            self.payload.clear(); self.payload.extend_from_slice(bytes);
            self.value.payload = Some(std::mem::take(&mut self.payload));
        }
        for source in fields {
            let field = self.fields.pop().ok_or("own summary capacity exceeded")?;
            self.value.summaries.push(field); let field = self.value.summaries.last_mut().unwrap();
            if source.payload.len() > 900 { return Err("summary exceeds bounds"); }
            if source.payload.len() > field.payload.capacity() { field.payload.try_reserve(source.payload.len().saturating_sub(field.payload.len()))
                .map_err(|_| "summary exceeds bounds")?; }
            field.id = source.id; field.schema = source.schema; field.generation = source.generation;
            field.payload.clear(); field.payload.extend_from_slice(&source.payload);
        }
        Ok(())
    }
}
/// The baseline's row remains readable through this encoding operation even
/// if insertion evicted its tick. It can be reused by the next write only.
pub struct Prepared { current: usize, baseline: Option<usize> }
pub struct Ring { ring: SnapshotRing<usize>, rows: Vec<Row>, free: Vec<usize> }
impl Ring {
    // SnapshotRing holds one extra staging row beyond its visible depth.
    // The selected baseline may be the frame evicted by this insertion.
    // Keep its bytes alive until both own packet sections finish encoding.
    pub fn new(depth: usize) -> Result<Self> {
        if depth == 0 || depth > 128 { return Err("invalid own ring capacity"); }
        Ok(Self { ring: SnapshotRing::new(depth)?, rows: (0..=depth).map(|_| Row::new()).collect(), free: (0..=depth).rev().collect() })
    }
    /// prepareOwn can reserve a known exceptional body at a cold boundary.
    /// Ordinary battle bodies fit 768 bytes and personal fields fit 96.
    pub fn reserve(&mut self, bytes: usize) -> Result<()> {
        if bytes > 1100 { return Err("own-player envelope exceeds budget"); }
        for row in &mut self.rows {
            let bank = row.value.payload.as_mut().unwrap_or(&mut row.payload);
            bank.try_reserve(bytes.saturating_sub(bank.len())).map_err(|_| "own-player envelope exceeds budget")?;
        }
        Ok(())
    }
    pub fn latest(&self) -> Option<&Own> { self.ring.get(self.ring.newest_tick(), None).map(|&at| &self.rows[at].value) }
    /// Only a completed publication can be acknowledged as a shared baseline.
    /// An own-only send can still supply a correction via get().
    pub fn has(&self, tick: f64, epoch: f64) -> bool { self.audience(tick, epoch).is_some() }
    pub fn get(&self, tick: f64, epoch: f64) -> Option<&Own> {
        self.ring.get(tick as i64, Some(epoch as u32)).map(|&at| &self.rows[at].value)
    }
    fn index(&self, tick: f64, epoch: f64) -> Option<usize> {
        // Require an exact wire stamp. A narrowing conversion alone could
        // alias an invalid acknowledgement to a valid tick or epoch.
        let stamp = tick as u32;
        let battle = epoch as u16;
        if f64::from(stamp) != tick || f64::from(battle) != epoch { return None; }
        self.ring.get(stamp.into(), Some(battle.into())).copied()
    }
    /// prepareOwn retains a missing correction's baseline body, and always
    /// replaces the personal field set. It does not retain omitted statistics.
    pub fn write(&mut self, tick: f64, epoch: f64, baseline: f64, correction: Option<&[u8]>, summaries: &[WireField]) -> Result<Prepared> {
        if !tick.is_finite() || tick.fract() != 0. || tick.abs() > 9007199254740991. { return Err("invalid snapshot ring tick"); }
        if self.ring.len() == self.ring.capacity() && tick < self.ring.oldest_tick() as f64 { return Err("snapshot not held"); }
        // Baseline 0 names no snapshot (a keyframe), and the reader decodes
        // it that way. A battle's own tick 0 is held here for its first 128
        // ticks: reading it as the baseline made every correction in that
        // time a delta the reader could not apply once the body had changed.
        let base = if baseline == 0. { None } else { self.ring.get(baseline as i64, Some(epoch as u32)).copied() };
        let at = self.free.pop().ok_or("own ring capacity exceeded")?;
        let (left, right) = self.rows.split_at_mut(at); let (row, right) = right.split_first_mut().unwrap();
        row.audience = None;
        let old = base.map(|p| if p < at { &left[p].value } else { &right[p - at - 1].value });
        let payload = correction.or_else(|| old.and_then(|b| b.payload.as_deref()));
        if let Err(error) = row.write(payload, summaries) { self.free.push(at); return Err(error); }
        // SnapshotRing permits replacement of an already published tick.
        // Replacement and age eviction return different rows to the free bank.
        // Neither can return the staging row currently being encoded.
        let replaced = self.ring.get(tick as i64, None).copied(); let free = &mut self.free;
        self.ring.set_with_eviction(tick as i64, epoch as u32, at, |old, _| free.push(old))?;
        if let Some(old) = replaced { self.free.push(old); }
        Ok(Prepared { current: at, baseline: base })
    }
    /// Only a complete publication is eligible as a shared delta baseline.
    pub(crate) fn complete(&mut self, tick: f64, epoch: f64, audience: super::audience::Audience) {
        if let Some(at) = self.index(tick, epoch) { self.rows[at].audience = Some(audience); }
    }
    pub(crate) fn audience(&self, tick: f64, epoch: f64) -> Option<super::audience::Audience> {
        let at = self.index(tick, epoch)?;
        self.rows[at].audience
    }
    pub fn prepared(&self, prepared: &Prepared) -> (&Own, Option<&Own>) {
        (&self.rows[prepared.current].value, prepared.baseline.map(|at| &self.rows[at].value))
    }
}

#[cfg(test)]
mod tests {
    use super::{super::audience::Audience, Ring};

    // A turret's gunner with a missile after him has every personal field at once:
    // spawn, record, asked aim and warning. The next row takes them all again.
    #[test]
    fn a_warned_gunners_four_personal_fields_fit_a_row() {
        let mut ring = Ring::new(2).unwrap();
        let fields: Vec<_> = (0..4).map(|id| super::WireField { id: f64::from(id), payload: vec![1; 6], ..Default::default() }).collect();
        for tick in 1..6 {
            ring.write(f64::from(tick), 1., 0., None, &fields).unwrap();
            assert_eq!(ring.get(f64::from(tick), 1.).unwrap().summaries.len(), 4);
        }
    }

    #[test]
    fn only_complete_publications_with_exact_wire_stamps_can_be_acknowledged() {
        let mut ring = Ring::new(2).unwrap();
        ring.write(0., 1., 0., None, &[]).unwrap();
        assert!(ring.get(0., 1.).is_some());
        assert!(!ring.has(0., 1.));
        ring.complete(0., 1., Audience::default());
        assert!(ring.has(0., 1.));
        for tick in [-1., 0.1, f64::NAN, f64::INFINITY] {
            assert!(!ring.has(tick, 1.));
        }
        for epoch in [1.5, 65_537., f64::NAN] {
            assert!(!ring.has(0., epoch));
        }
        ring.write(0., 1., 0., None, &[]).unwrap();
        assert!(!ring.has(0., 1.), "replacing a row clears the completion mark");
        let (tick, epoch) = (f64::from(u32::MAX), f64::from(u16::MAX));
        ring.write(tick, epoch, 0., None, &[]).unwrap();
        ring.complete(tick, epoch, Audience::default());
        assert!(ring.has(tick, epoch));
        assert!(!ring.has(tick + 1., epoch));
        assert!(!ring.has(tick, epoch + 1.));
    }
}
