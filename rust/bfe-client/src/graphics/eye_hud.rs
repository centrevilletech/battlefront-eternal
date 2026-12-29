//! Presentation-only projections for a single located OpenXR frame. The
//! simulation and the two HUD models still advance once, on the game camera.
//! Screen coordinates are fractions from the upper left, as in both models.
mod instruments;
mod mirror;
pub(super) use mirror::Mirror;
pub(super) mod panel;
pub(super) use panel::Panel;

use crate::scene::View;
use bfe_render::{
    cameras::layout::shader_frame as frame,
    math::{mul, transform4, Mat4},
};
use smallvec::SmallVec;

type Point = [f64; 3];
pub(super) type Screen = [f64; 2];
type Pair = [Option<Screen>; 2];
type Rect = [f64; 4];

/// The same points used to publish the classic HUD and the mission aim.
/// Neither a hover target nor the tracked gaze is the player's aim.
#[derive(Clone, Copy, Default)]
pub(crate) struct Sight {
    pub(crate) aim: Option<Point>,
    pub(crate) lock: Option<Point>,
}

/// A pair of observations of the same target, before perspective division.
pub(crate) type Bounds = [(Point, f64); 2];

#[derive(Clone, Copy)]
struct Lens {
    clip: Mat4,
    scale: Screen,
}

impl Lens {
    fn new(view: &View) -> Self {
        let p = view.values[frame::PROJECTION..]
            .first_chunk::<16>()
            .unwrap();
        let v = view.values[frame::VIEW..].first_chunk::<16>().unwrap();
        Self {
            clip: mul(p, v),
            scale: [p[0], p[5]],
        }
    }

    // The gameplay aim is normally 1024 m away, often beyond the far
    // plane. It still defines a sight line. Actual labels use both planes.
    fn project(&self, [x, y, z]: Point, clip_depth: bool) -> Option<(Screen, f64)> {
        let [x, y, z, w] = transform4(&self.clip, [x, y, z, 1.]);
        if ![x, y, z, w].into_iter().all(f64::is_finite)
            || w <= f64::EPSILON
            || (clip_depth && z.abs() > w)
        {
            return None;
        }
        let at = [0.5 + 0.5 * x / w, 0.5 - 0.5 * y / w];
        at.iter().all(|v| v.is_finite()).then_some((at, w))
    }

    fn visible(&self, point: Point, clip_depth: bool) -> Option<Screen> {
        let (at, _) = self.project(point, clip_depth)?;
        at.iter().all(|v| (0. ..=1.).contains(v)).then_some(at)
    }

    fn rect(&self, (center, radius): (Point, f64)) -> Option<Rect> {
        let ([x, y], w) = self.project(center, false)?;
        if !radius.is_finite() || radius <= 0. {
            return None;
        }
        let [dx, dy] = self.scale.map(|scale| 0.5 * radius * scale / w);
        Some([x - dx, y - dy, x + dx, y + dy])
    }

    fn bounds(&self, [before, now]: Bounds, fraction: f64) -> Option<Rect> {
        let b = self.rect(now)?;
        let a = self.rect(before).unwrap_or(b);
        let rect = std::array::from_fn(|i| (a[i] + (b[i] - a[i]) * fraction).clamp(0., 1.));
        (rect[0] < rect[2] && rect[1] < rect[3]).then_some(rect)
    }
}

/// The frame owns the located views until submission. A marker may be in
/// only one eye, or absent from the untracked game camera entirely.
pub(crate) struct Frame {
    #[cfg(any(windows, target_os = "linux", test))]
    pub(super) views: [View; 2],
    pub(crate) instrument_scale: f64,
    // Flat panels stay on the headset's physical frusta even through a scope.
    visor: [Mat4; 2],
    lenses: [Lens; 2],
    center: Point,
    pub(super) aim: Option<Pair>,
    pub(super) lock: Option<Pair>,
    names: SmallVec<[Pair; 16]>,
    flags: SmallVec<[Pair; 4]>,
    pub(super) bracket: [Option<Rect>; 2],
}

impl Frame {
    pub(super) fn new(mut views: [View; 2], sight: Sight, zoom: f64) -> Self {
        let display = views.each_ref().map(Lens::new);
        let center = [0, 1, 2]
            .map(|i| (views[0].values[frame::EYE + i] + views[1].values[frame::EYE + i]) * 0.5);
        let visor = panel::visor(&views, &display, center);
        let lenses = if let Some(pivots) = optic_pivots(&display, sight.aim, zoom) {
            for (eye, [x, y]) in views.iter_mut().zip(pivots) {
                // Magnify about the existing sight line, including each
                // asymmetric lens offset. Changing focal length alone would
                // drag the reticle as the player turns their head.
                let p = &mut eye.values[frame::PROJECTION..];
                p[0] *= zoom;
                p[5] *= zoom;
                p[8] += (zoom - 1.) * (2. * x - 1. + p[8]);
                p[9] += (zoom - 1.) * (1. - 2. * y + p[9]);
            }
            views.each_ref().map(Lens::new)
        } else {
            display
        };
        Self {
            #[cfg(any(windows, target_os = "linux", test))]
            views,
            instrument_scale: 1.,
            visor,
            lenses,
            center,
            aim: sight
                .aim
                .map(|p| lenses.each_ref().map(|lens| lens.visible(p, false))),
            lock: sight
                .lock
                .map(|p| lenses.each_ref().map(|lens| lens.visible(p, true))),
            names: SmallVec::new(),
            flags: SmallVec::new(),
            bracket: [None; 2],
        }
    }

    pub(crate) fn distance(&self, point: [f32; 3]) -> f64 {
        (0..3)
            .map(|k| (f64::from(point[k]) - self.center[k]).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    /// Register only names the mission actually publishes, after its team,
    /// roster and distance checks. Use one visible pivot for the layout.
    pub(crate) fn name(&mut self, point: [f32; 3]) -> Option<[f32; 2]> {
        let pair = self
            .lenses
            .each_ref()
            .map(|lens| lens.visible(point.map(f64::from), true));
        let at = pair[0].or(pair[1])?;
        self.names.push(pair);
        Some(at.map(|v| v as f32))
    }

    /// Flag indices include every flag, even when the local player's
    /// carried flag has no world icon.
    pub(crate) fn flag(&mut self, point: [f32; 3]) -> Option<([f32; 2], f64)> {
        let pair = self
            .lenses
            .each_ref()
            .map(|lens| lens.visible(point.map(f64::from), true));
        self.flags.push(pair);
        let at = pair[0].or(pair[1])?;
        Some((at.map(|v| v as f32), self.distance(point)))
    }

    /// The scoring zone's mark, in the place of the flag the player carries. It
    /// can be beyond the map's far plane.
    pub(crate) fn zone(&mut self, point: [f64; 3]) -> Option<([f32; 2], f64)> {
        let pair = self.lenses.each_ref().map(|lens| lens.visible(point, false));
        self.flags.push(pair);
        let at = pair[0].or(pair[1])?;
        Some((at.map(|v| v as f32), self.distance(point.map(|v| v as f32))))
    }

    pub(super) fn name_at(&self, index: usize, eye: usize) -> Option<Screen> {
        self.names.get(index)?[eye]
    }

    pub(super) fn flag_at(&self, index: usize, eye: usize) -> Option<Screen> {
        self.flags.get(index)?[eye]
    }

    /// Interpolate each projected bound, just as the single-view HUD does.
    /// Choose one visible rectangle as the template for its four pictures.
    pub(crate) fn target(&mut self, bounds: Bounds, fraction: f32) -> Option<[f32; 4]> {
        let f = if fraction.is_finite() {
            fraction.clamp(0., 1.)
        } else {
            0.
        };
        self.bracket = self
            .lenses
            .each_ref()
            .map(|lens| lens.bounds(bounds, f64::from(f)));
        self.bracket
            .iter()
            .flatten()
            .next()
            .map(|r| r.map(|x| x as f32))
    }
}

// Do not apply a monocular zoom, or enlarge the whole room when the
// player is looking away. The sight can be beyond the map's far plane.
fn optic_pivots(display: &[Lens; 2], aim: Option<Point>, zoom: f64) -> Option<[Screen; 2]> {
    if !zoom.is_finite() || zoom <= 1. || zoom > 64. {
        return None;
    }
    let aim = aim?;
    let [left, right] = display.each_ref().map(|lens| lens.project(aim, false));
    let pair = [left?.0, right?.0];
    pair.iter()
        .any(|at| at.iter().all(|v| (0. ..=1.).contains(v)))
        .then_some(pair)
}

#[cfg(test)]
pub(super) mod tests;
