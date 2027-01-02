//! Motion samples are post-skinning world positions in the current vertex
//! order. A record offset can change when visibility or material batches do.
use super::{draw, HashMap, Range, Row, Vertex};

#[derive(PartialEq, Eq, Hash)]
struct Identity {
    // Game records encode both the entity namespace and its local index in
    // one scalar. Treat that value as an opaque key, including its high bits.
    id: [u8; 8],
    generation: u32,
    part: u32,
    geometry: u32,
    view: bool,
}

#[derive(Default)]
pub(super) struct History {
    positions: Vec<[f32; 3]>,
    last: HashMap<Identity, Range<usize>>,
    current: HashMap<Identity, Range<usize>>,
}

impl History {
    /// Count only on an explicit capture.  Empty ranges mark duplicate keys
    /// for which we suppressed both previous poses.
    pub(super) fn counts(&self) -> ([usize; 7], usize) {
        let mut namespaces = [0; 7];
        let mut ambiguous = 0;
        for (key, range) in &self.current {
            let kind = (f64::from_ne_bytes(key.id) / 4_294_967_296.) as usize;
            if let Some(n) = namespaces.get_mut(kind) {
                *n += 1;
            }
            ambiguous += usize::from(range.is_empty());
        }
        (namespaces, ambiguous)
    }

    pub fn reset(&mut self) {
        self.last.clear();
        self.current.clear();
    }

    /// Snapshot the last successful poses before the vertex arena is reused.
    /// Only the immediately preceding frame is eligible, even after culling.
    pub fn begin(&mut self, vertices: &[Vertex]) {
        self.last.clear();
        std::mem::swap(&mut self.last, &mut self.current);
        self.positions.clear();
        if !self.last.is_empty() {
            self.positions.extend(vertices.iter().map(|v| v.position));
        }
    }

    /// Warm both sides when the visible set grows. Stable frames allocate
    /// neither per entity nor when swapping the two maps.
    pub fn reserve(&mut self, count: usize) {
        if !self.current.is_empty() {
            self.positions
                .reserve(count.saturating_sub(self.positions.len()));
            self.last
                .reserve(self.current.len().saturating_sub(self.last.len()));
        }
    }

    pub fn append(
        &mut self,
        row: &Row,
        view: bool,
        vertices: &[Vertex],
        previous: &mut Vec<[f32; 3]>,
    ) {
        let start = previous.len();
        let id = row[draw::REC_MOTION_ID];
        if id > 0. && id.is_finite() {
            let key = Identity {
                id: id.to_ne_bytes(),
                generation: row[draw::REC_MOTION_GENERATION] as u32,
                part: row[draw::REC_MOTION_PART] as u32,
                geometry: row[draw::REC_GEOMETRY] as u32,
                view,
            };
            let last = self.last.get(&key);
            match self.current.entry(key) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(start..vertices.len());
                    if let Some(old) = last.filter(|old| old.len() == vertices.len() - start) {
                        previous.extend_from_slice(&self.positions[old.start..old.end]);
                        return;
                    }
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    // An ambiguous identity cannot supply motion in either
                    // direction. Undo the first match and invalidate the next.
                    for index in slot.insert(0..0) {
                        previous[index] = vertices[index].position;
                    }
                }
            }
        }
        previous.extend(vertices[start..].iter().map(|v| v.position));
    }
}
