//! Scalar interpolation and angle conversion used by the native scene and simulation.

use jsrt::conv::{js_max, js_min};

/// `MathUtils.DEG2RAD`: `Math.PI / 180`, as a double.
pub const DEG2RAD: f64 = core::f64::consts::PI / 180.0;

/// `clamp(value, min, max)`: `Math.max(min, Math.min(max, value))`,
/// with JavaScript's NaN and signed-zero rules.
#[inline(always)]
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    js_max(min, js_min(max, value))
}

/// `lerp(x, y, t)`: `(1 - t) * x + t * y`, spelled that way (it is
/// not `x + (y - x) * t`).
pub fn lerp(x: f64, y: f64, t: f64) -> f64 {
    (1.0 - t) * x + t * y
}

/// `smoothstep(x, min, max)`.
pub fn smoothstep(x: f64, min: f64, max: f64) -> f64 {
    if x <= min {
        return 0.0;
    }
    if x >= max {
        return 1.0;
    }
    let x = (x - min) / (max - min);
    x * x * (3.0 - 2.0 * x)
}

/// `degToRad(degrees)`.
pub fn deg_to_rad(degrees: f64) -> f64 {
    degrees * DEG2RAD
}
