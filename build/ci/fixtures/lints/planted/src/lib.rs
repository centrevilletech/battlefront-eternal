//! One planted determinism violation per function.
use std::collections::{HashMap as Table, HashSet};
use std::time::SystemTime as Wall;

pub fn platform_sine(a: f32) -> f32 {
    a.sin()
}

pub fn fused(a: f64, b: f64) -> f64 {
    a.mul_add(b, 1.0)
}

pub fn wall_clock() -> bool {
    Wall::now().elapsed().is_ok()
}

pub fn thread_count() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

pub fn walk(table: &Table<u32, u32>) -> u32 {
    let mut sum = 0;
    for (k, v) in table {
        sum += k ^ v;
    }
    sum
}

pub fn gather(table: Table<u8, u8>) -> Vec<(u8, u8)> {
    table.into_iter().collect()
}

pub fn joined(a: &HashSet<u8>, b: &HashSet<u8>) -> Vec<u8> {
    a.union(b).copied().collect()
}

pub fn prune(table: &mut Table<u8, u8>) {
    table.retain(|_, v| *v > 1);
}

pub fn seeded() -> std::hash::RandomState {
    std::hash::RandomState::new()
}
