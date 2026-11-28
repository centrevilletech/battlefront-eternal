//! Deterministic arithmetic for water and shore geometry.

pub trait Math {
    fn sin(x: f64) -> f64;
    fn cos(x: f64) -> f64;
    fn tan(x: f64) -> f64;
    fn atan2(y: f64, x: f64) -> f64;
    fn hypot(x: f64, y: f64) -> f64;
}
pub struct V8;
impl Math for V8 {
    fn sin(x: f64) -> f64 { v8math::sin(x) }
    fn cos(x: f64) -> f64 { v8math::cos(x) }
    fn tan(x: f64) -> f64 { v8math::tan(x) }
    fn atan2(y: f64, x: f64) -> f64 { v8math::atan2(y, x) }
    fn hypot(x: f64, y: f64) -> f64 { v8math::hypot(x, y) }
}
