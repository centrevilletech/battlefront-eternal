//! Player labels use the same space and bitmap fonts as the surrounding HUD.
//! The caller supplies names in priority order, with the current aim first.
use super::{alpha, mix, scale, translate, Anchor, Batch, Color, Matrix};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NameTag<'a> {
    pub name: &'a str,
    /// Full viewport fractions, including any space outside the HUD's safe area.
    pub at: [f32; 2],
    pub friendly: bool,
    /// A teammate the local player has pinned.
    pub pinned: bool,
    pub alpha: f32,
}

/// Reserve at most a quarter of the battle's quad budget, even in a full lobby.
/// Test the measured text rectangles, so a short name beside a long one can fit.
#[derive(Default)]
pub struct NameLayout {
    boxes: [[f64; 4]; 12],
    count: usize,
    quads: usize,
}

impl NameLayout {
    /// Keep the bottom of a name clear of the sight in the game's own HUD
    /// units. Ease back towards the head as the sight moves past. The anchor
    /// stays on the head, including when the eyes reproject it in stereo.
    pub fn clear_sight([x, y]: [f64; 2], [cx, cy]: [f64; 2], radius: f64, width: f64) -> [f64; 2] {
        let ease = |t: f64| {
            let t = t.clamp(0., 1.);
            1. - t * t * (3. - 2. * t)
        };
        let dx = ((x - cx).abs() - width * 0.5).max(0.);
        let lift = (y - cy + radius).max(0.) * ease(dx / radius) * ease((y - cy) / radius);
        [x, y - lift]
    }

    pub fn admit(&mut self, tag: NameTag<'_>, at: [f64; 2], width: f64, height: f64) -> bool {
        // Two layers of lettering, three shade strips and the marker.
        let cost = 2 * tag.name.chars().take(32).count() + 3
            + if !tag.friendly { 2 } else if tag.pinned { 11 } else { 4 };
        if self.count == self.boxes.len() || self.quads + cost > super::QUADS / 4
            || !(width > 0. && height > 0. && tag.alpha > 0.)
            || !tag.at.into_iter().all(|v| (0. ..=1.).contains(&v))
        {
            return false;
        }
        let [x, y] = at;
        let half = (0.5 * width + 8.).max(9.);
        let top = y - height - tag.gap() - 2.;
        if self.boxes[..self.count].iter().any(|&[l, t, r, b]| x + half > l && x - half < r && y > t && top < b) {
            return false;
        }
        self.boxes[self.count] = [x - half, top, x + half, y];
        self.count += 1;
        self.quads += cost;
        true
    }
}

impl NameTag<'_> {
    /// Keep the native face at close range. The fade reduces its size by less than a fifth.
    pub fn scale(self) -> f64 {
        0.86 + 0.14 * self.opacity()
    }
    pub fn gap(self) -> f64 {
        (if self.pinned && self.friendly { 16. } else { 9. }) * self.scale()
    }
    /// Fine bitmap strokes can disappear against the sky halfway through
    /// the distance fade. Keep the same cutoff and soften the first part.
    fn opacity(self) -> f64 {
        let a = f64::from(self.alpha.clamp(0., 1.));
        a * (2. - a)
    }
    /// Lift the team's instrument ink toward white. The pointer keeps the full colour.
    pub fn ink(self, team: Color) -> Color {
        alpha(mix(team, [1.; 4], if self.friendly { 0.56 } else { 0.38 }), self.opacity())
    }
    /// Feather the ends of the shade behind the lettering. A pair of gold
    /// ticks frames a friend's call sign, even when the star is over snow.
    pub fn shade(self, batch: &mut Batch, at: Matrix, solid: u32, width: f64, height: f64) {
        let mid = -self.gap() - 0.5 * height;
        let half = width * 0.5 + 1.;
        let top = mid - height * 0.5 - 1.;
        let bottom = mid + height * 0.5 + 1.;
        let shadow = [0.015, 0.035, 0.065, 0.46 * self.opacity()];
        let clear = alpha(shadow, 0.);
        batch.quad(at, [-half, top, half, bottom], solid, [0.5; 4], shadow, 0., 0);
        for s in [-1., 1.] {
            let near = half * s;
            let far = (half + 8.) * s;
            batch.vertices(at, [[near, top], [near, bottom], [far, top], [far, bottom]],
                solid, [[0.5; 2]; 4], [shadow, shadow, clear, clear], 0., 0);
            if self.pinned && self.friendly {
                let x = (half + 3.) * s;
                let tick = [[x, mid - 3.], [x, mid + 3.], [x + 5. * s, mid - 1.], [x + 5. * s, mid + 1.]];
                batch.vertices(at, tick, solid, [[0.5; 2]; 4], [[1., 0.83, 0.27, self.opacity()]; 4], 0., 0);
            }
        }
    }
    /// One small downward chevron for allies, a solid arrowhead for a target
    /// and a gold four-point star for a pinned ally. These use the HUD's solid
    /// texel, so no font needs to contain a star or arrow glyph.
    pub fn marker(self, batch: &mut Batch, at: Matrix, solid: u32, team: Color) {
        let pinned = self.friendly && self.pinned;
        let m = scale(at, self.scale());
        let tint = if pinned { [1., 0.83, 0.27, 1.] } else { team };
        for (offset, color) in [(1.25, [0., 0., 0., 0.85]), (0., tint)] {
            let m = translate(m, 0., offset, 0.);
            let tint = [alpha(color, self.opacity()); 4];
            let mut facet = |xy| batch.vertices(m, xy, solid, [[0.5; 2]; 4], tint, 0., 0);
            if pinned {
                for s in [-1., 1.] {
                    let shoulder = [2.6 * s, -9.6];
                    let base = [2.6 * s, -4.4];
                    facet([[0., -14.], [0., 0.], shoulder, base]);
                    facet([shoulder, base, [8.5 * s, -7.], [8.5 * s, -7.]]);
                }
            } else if self.friendly {
                for s in [-1., 1.] {
                    facet([[0., -3.], [0., 0.], [6. * s, -7.], [6. * s, -4.]]);
                }
            } else {
                facet([[-6., -7.], [0., 0.], [6., -7.], [0., 0.]]);
            }
        }
        if pinned {
            let glint = [[0., -10.], [-2.5, -7.], [2.5, -7.], [0., -4.]];
            batch.vertices(m, glint, solid, [[0.5; 2]; 4], [[1., 1., 0.88, self.opacity()]; 4], 0., 0);
        }
    }
    pub fn anchor(self, index: usize) -> Anchor {
        Anchor::Name(index, self.at.map(f64::from))
    }
}

#[test]
fn call_signs_clear_the_live_reticle_and_stay_over_unrelated_players() {
    let place = |x, y| NameLayout::clear_sight([x, y], [610., 204.], 50., 64.);
    assert_eq!(place(610., 190.), [610., 154.]);
    assert_eq!(place(641., 204.), [641., 154.]);
    assert_eq!(place(610., 145.), [610., 145.]);
    assert_eq!(place(610., 270.), [610., 270.]);
    assert_eq!(place(510., 190.), [510., 190.]);
    assert_eq!(place(667., 190.), [667., 172.]);
}
