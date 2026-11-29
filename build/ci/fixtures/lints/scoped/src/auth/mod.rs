pub fn larger(a: f64, b: f64) -> f64 {
    a.max(b)
}

pub fn order(table: &std::collections::HashMap<u8, u8>) -> Vec<u8> {
    table.values().copied().collect()
}

pub fn total(table: &std::collections::HashMap<u8, u8>) -> u32 {
    let mut sum = 0;
    for v in table.values() {
        sum += u32::from(*v);
    }
    sum
}
