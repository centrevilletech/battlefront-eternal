//! Only the `auth` module is measured; `draw` is presentation.
pub mod auth;

pub mod draw {
    pub fn wave(t: f64) -> f64 {
        t.sin() + t.cos()
    }

    pub fn circle(r: f64) -> f64 {
        return 3.14159 * r * r;
    }

    pub fn keys(table: &std::collections::HashMap<u8, u8>) -> usize {
        table.keys().count()
    }
}
