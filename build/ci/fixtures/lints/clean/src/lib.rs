//! Allowed: ordered maps, keyed hash lookups, integer arithmetic.
use std::collections::{BTreeMap, HashMap};

pub fn ordered(table: &BTreeMap<u8, u8>) -> u32 {
    table.iter().map(|(k, v)| u32::from(*k) + u32::from(*v)).sum()
}

pub fn lookup(table: &HashMap<u8, u8>, key: u8) -> Option<u8> {
    table.get(&key).copied()
}

pub fn has(table: &HashMap<u8, u8>, key: u8) -> bool {
    table.contains_key(&key) && !table.is_empty()
}
