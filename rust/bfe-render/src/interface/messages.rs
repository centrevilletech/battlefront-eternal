//! Headset-only message column. Reserve a fixed measure even on short
//! lines so the next long name cannot shrink all earlier messages.
use super::{Batch, Color, Matrix, UV};

pub struct MessagePanel {
    pub width: f64,
    step: f64,
}

impl MessagePanel {
    pub const ROWS: usize = 8;

    pub fn new(step: f64, width: f64) -> Self {
        Self {
            width: width.min(12.5 * step),
            step,
        }
    }

    /// Keep the hue of team notices and chat while lifting dark red or
    /// blue lettering over the panel. Preserve the line's original fade.
    pub fn ink([r, g, b, alpha]: Color) -> Color {
        let peak = r.max(g).max(b);
        let channel = |v: f64| {
            if peak > 0. {
                0.59 + 0.41 * (v / peak).clamp(0., 1.)
            } else {
                1.
            }
        };
        [channel(r), channel(g), channel(b), alpha]
    }

    pub fn draw(
        &self,
        batch: &mut Batch,
        matrix: Matrix,
        texture: u32,
        [x, y]: [f64; 2],
        rows: f64,
        opacity: f64,
    ) {
        if !batch.track_anchors || opacity <= 0. || self.width <= 0. || rows <= 0. {
            return;
        }
        let pad = self.step * 0.45;
        batch.quad(
            matrix,
            [
                x - pad,
                y - pad,
                x + self.width + pad,
                y + rows * self.step + pad,
            ],
            texture,
            UV,
            [0.018, 0.042, 0.074, 0.78 * opacity],
            0.,
            0,
        );
    }
}
