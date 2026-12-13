//! A flat camera looking straight ahead through the same plane as the HUD.
//! Sample the left color and HUD together. No third world render or readback.
use super::{panel, Frame, Screen};

#[derive(Clone, Copy)]
pub(in crate::graphics) struct Mirror {
    // x, y and constant columns of the visor-to-left-eye homography.
    columns: [[f64; 3]; 3],
    required: Screen,
}

pub(in crate::graphics) struct Placement {
    pub viewport: [f32; 4],
    // WGSL mat3x3f columns have vec4 alignment.
    pub transform: [[f32; 4]; 3],
}

impl Frame {
    pub(in crate::graphics) fn mirror(&self) -> Option<Mirror> {
        let fit = self.instrument_fit()?;
        let m = self.visor[0];
        Some(Mirror {
            columns: [0, 4, 12].map(|i| [m[i], m[i + 1], m[i + 3]]),
            required: panel::GUARD.map(|extent| extent * fit),
        })
    }
}

impl Mirror {
    /// A centered rectangle of half-size (x, y) is inside the lens iff
    /// a*x + b*y <= margin for each of the four clip planes. The absolute
    /// values include all four corners, even for rotated display panels.
    fn bounds(&self) -> [[f64; 3]; 4] {
        std::array::from_fn(|index| {
            let axis = index / 2;
            let side = if index % 2 == 0 { -1. } else { 1. };
            let [a, b, margin] = self.columns.map(|c| c[2] + side * c[axis]);
            [a.abs(), b.abs(), margin]
        })
    }

    pub(in crate::graphics) fn placement(&self, size: [u32; 2]) -> Placement {
        let [w, h] = size.map(|n| f64::from(n.max(1)));
        let aspect = w / h;
        let bounds = self.bounds();
        let half = bounds
            .iter()
            .map(|[a, b, margin]| margin / (a * aspect + b))
            .fold(f64::INFINITY, f64::min);
        let mut extent = [aspect * half, half];

        // Fill the window whenever the centered crop keeps every instrument.
        // Otherwise keep the short axis, then take as much of the long axis
        // as the physical lens permits. Clear the unused part of the window.
        for axis in 0..2 {
            if extent[axis] < self.required[axis] {
                extent[axis] = self.required[axis];
                let other = 1 - axis;
                for edge in &bounds {
                    if edge[other] > 0. {
                        let limit = (edge[2] - edge[axis] * extent[axis]) / edge[other];
                        extent[other] = extent[other].min(limit.max(self.required[other]));
                    }
                }
            }
        }
        let pixels = (w / extent[0]).min(h / extent[1]);
        let [dx, dy] = extent;
        let width = (dx * pixels).min(w);
        let height = (dy * pixels).min(h);
        let transform = std::array::from_fn(|i| {
            let scale = [dx, dy, 1.][i];
            let [x, y, w] = self.columns[i].map(|v| (v * scale) as f32);
            [x, y, w, 0.]
        });
        Placement {
            viewport: [(w - width) * 0.5, (h - height) * 0.5, width, height].map(|v| v as f32),
            transform,
        }
    }
}
