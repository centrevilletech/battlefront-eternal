//! The Enhanced reticle look (2004 HUD): sharp pictures made at the screen's own pixel size
//! in place of the stretched textures, and short motion when the reticle changes state.
//! Classic leaves this empty and the HUD draws exactly the authored textures.
//!
//! Motion is drawing only: it scales, turns and fades the reticle about its own centre for
//! 80 to 200 ms and never moves the aim point or touches where shots go.

use crate::interface::Color;

/// A sharp picture standing in for HUD texture `from`: asset `to`, `size` screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReticleSwap {
    pub from: u32,
    pub to: u32,
    pub size: [f64; 2],
}

impl ReticleSwap {
    /// The quad in HUD units about an anchor at screen fraction `at`, for a screen of
    /// `canvas` pixels and a HUD `height` units tall, times `scale`. Unscaled, its corner
    /// sits on a whole pixel so the picture is drawn texel for pixel.
    pub fn rect(&self, at: [f64; 2], canvas: [f64; 2], height: f64, scale: f64) -> [f64; 4] {
        let unit = [canvas[0] / 1024., canvas[1] / height];
        let centre = [at[0] * canvas[0], at[1] * canvas[1]];
        let mut corner = [centre[0] - self.size[0] / 2., centre[1] - self.size[1] / 2.];
        if scale == 1. {
            corner = corner.map(f64::round);
        }
        let mid = [corner[0] + self.size[0] / 2. - centre[0], corner[1] + self.size[1] / 2. - centre[1]];
        let half = [self.size[0] / 2. * scale, self.size[1] / 2. * scale];
        [(mid[0] - half[0]) / unit[0], (mid[1] - half[1]) / unit[1], (mid[0] + half[0]) / unit[0], (mid[1] + half[1]) / unit[1]]
    }
}

/// One way of moving (developer switch `BFE_RETICLE_MOTION`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub name: &'static str,
    /// How long a pulse lasts, seconds.
    pub time: f64,
    /// How much larger a pulse starts.
    pub pulse: f64,
    /// How far a lock turns the reticle into place, degrees.
    pub turn: f64,
    /// Overshoot of the ease (0: plain ease-out; above: springs past and back).
    pub spring: f64,
    /// How long a colour change takes, seconds.
    pub fade: f64,
}

/// No motion lasts longer than this, seconds.
const LONGEST: f64 = 0.2;

pub const SUBTLE: Motion = Motion { name: "subtle", time: 0.12, pulse: 0.06, turn: 0., spring: 0., fade: 0.1 };
pub const LIVELY: Motion = Motion { name: "lively", time: 0.16, pulse: 0.12, turn: 10., spring: 0.8, fade: 0.14 };
pub const BOUNCY: Motion = Motion { name: "bouncy", time: 0.2, pulse: 0.18, turn: 16., spring: 2.2, fade: 0.16 };

impl Motion {
    pub fn named(name: &str) -> Option<Motion> {
        [SUBTLE, LIVELY, BOUNCY].into_iter().find(|m| m.name == name)
    }
    /// What is left of a change `age` seconds old over `time`: 1 at the start, 0 at rest,
    /// below 0 while a spring overshoots.
    fn left(&self, age: f64, time: f64) -> f64 {
        if time <= 0. || age >= time {
            return 0.;
        }
        let u = age / time - 1.;
        // Back ease-out: 1 + (s + 1) u^3 + s u^2, as what remains.
        -((self.spring + 1.) * u * u * u + self.spring * u * u)
    }
}

/// A short pulse: its age and what it starts at.
#[derive(Clone, Copy, Debug, Default)]
struct Kick {
    age: f64,
    time: f64,
    scale: f64,
    turn: f64,
    fade: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct Channel {
    relation: u32,
    texture: u32,
    from: Color,
    shown: Color,
    colour_age: f64,
    kick: Kick,
    /// The reticle being switched away from and how long ago.
    old: u32,
    old_age: f64,
}

/// The state the HUD keeps for the Enhanced reticle.
#[derive(Clone, Debug, Default)]
pub struct ReticleLook {
    pub swaps: Vec<ReticleSwap>,
    /// The screen size the swaps were made for; zero draws the authored textures.
    pub canvas: [f64; 2],
    /// None: no motion (Classic, or the switch says off).
    pub motion: Option<Motion>,
    channels: [Channel; 2],
    scoped: bool,
    hits: f64,
    started: bool,
}

/// How to draw one reticle this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub scale: f64,
    /// Radians.
    pub turn: f64,
    pub alpha: f64,
}

impl ReticleLook {
    pub fn swap(&self, from: u32) -> Option<ReticleSwap> {
        if self.canvas[0] <= 0. {
            return None;
        }
        self.swaps.iter().find(|s| s.from == from).copied()
    }

    pub fn advance(&mut self, dt: f64) {
        for c in &mut self.channels {
            c.colour_age += dt;
            c.kick.age += dt;
            c.old_age += dt;
        }
    }

    /// Notes this frame's state of channel `ch` (relation 0 nothing, 1 friend, 2 enemy),
    /// starting a motion on a change, and gives the colour to draw.
    pub fn observe(&mut self, ch: usize, relation: u32, texture: u32, colour: Color, scoped: bool, hits: f64) -> Color {
        let Some(m) = self.motion else { return colour };
        let first = !self.started;
        let c = &mut self.channels[ch];
        if first || c.texture == 0 {
            *c = Channel { relation, texture, from: colour, shown: colour, colour_age: 1., old_age: 1., ..Channel::default() };
            c.kick.age = 1.;
        }
        let kick = |scale: f64, turn: f64, time: f64, fade: f64| Kick { age: 0., time, scale, turn, fade };
        if relation != c.relation {
            c.from = c.shown;
            c.colour_age = 0.;
            c.kick = match (c.relation, relation) {
                // Locking on an enemy: a pop and a turn into place.
                (_, 2) => kick(m.pulse, m.turn, m.time, 0.),
                // On a friend: a gentler pop.
                (_, 1) => kick(m.pulse * 0.6, -m.turn * 0.5, m.time, 0.),
                // Target lost: a slow, soft settle.
                _ => kick(-m.pulse * 0.4, 0., (m.time * 1.3).min(LONGEST), 0.),
            };
            c.relation = relation;
        }
        if texture != c.texture {
            c.old = c.texture;
            c.old_age = 0.;
            c.texture = texture;
        }
        if ch == 0 && hits > self.hits + 1e-9 && !first {
            // A hit confirmed: a quick spread snap, unless a bigger change is playing.
            if c.kick.age >= c.kick.time * 0.5 {
                c.kick = kick(m.pulse * 0.7, 0., (m.time * 0.6).max(0.08), 0.);
            }
        }
        if ch == 0 && scoped != self.scoped && !first {
            // Zooming in or out: the reticle arrives from larger, fading in.
            c.kick = kick(m.pulse * 1.5, 0., (m.time * 1.2).min(LONGEST), 0.5);
        }
        if ch == 0 {
            self.hits = hits;
            self.scoped = scoped;
            self.started = true;
        }
        let t = if m.fade > 0. { (c.colour_age / m.fade).min(1.) } else { 1. };
        let e = 1. - (1. - t) * (1. - t) * (1. - t);
        c.shown = if t >= 1. { colour } else { std::array::from_fn(|i| c.from[i] + (colour[i] - c.from[i]) * e) };
        c.shown
    }

    /// The current reticle's pose on channel `ch`.
    pub fn pose(&self, ch: usize) -> Pose {
        let Some(m) = self.motion else { return Pose { scale: 1., turn: 0., alpha: 1. } };
        let c = &self.channels[ch];
        let k = &c.kick;
        let left = m.left(k.age, k.time);
        let mut pose = Pose { scale: 1. + k.scale * left, turn: (k.turn * left).to_radians(), alpha: 1. - k.fade * left.max(0.) };
        // A new weapon's reticle grows in from smaller and fades in over the old one.
        let switch = m.left(c.old_age, (m.time * 1.2).min(LONGEST));
        if c.old != 0 && switch != 0. {
            pose.scale *= 1. - 0.2 * switch;
            pose.alpha *= 1. - 0.65 * switch.max(0.);
        }
        pose
    }

    /// The reticle being switched away from on channel `ch`, while it fades out, larger.
    pub fn leaving(&self, ch: usize) -> Option<(u32, Pose)> {
        let m = self.motion?;
        let c = &self.channels[ch];
        let left = m.left(c.old_age, (m.time * 1.2).min(LONGEST)).max(0.);
        (c.old != 0 && left > 0.).then_some((c.old, Pose { scale: 1. + 0.25 * (1. - left), turn: 0., alpha: left }))
    }

    /// Whether any motion is playing (pictures are then not snapped to whole pixels).
    pub fn moving(&self, ch: usize) -> bool {
        let p = self.pose(ch);
        p.scale != 1. || p.turn != 0. || self.leaving(ch).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLUE: Color = [0.2, 0.6, 0.9, 1.];
    const RED: Color = [0.9, 0.1, 0.1, 1.];

    #[test]
    fn no_motion_draws_as_given() {
        let mut look = ReticleLook::default();
        assert_eq!(look.observe(0, 2, 5, RED, false, 0.), RED);
        assert_eq!(look.pose(0), Pose { scale: 1., turn: 0., alpha: 1. });
    }

    #[test]
    fn every_style_settles_within_its_time_and_keeps_the_centre_visible() {
        for m in [SUBTLE, LIVELY, BOUNCY] {
            assert!((0.08..=0.2).contains(&m.time), "{}", m.name);
            let mut look = ReticleLook { motion: Some(m), ..ReticleLook::default() };
            look.observe(0, 0, 5, BLUE, false, 0.);
            look.observe(0, 2, 5, RED, false, 0.);
            let mut lowest = f64::MAX;
            for _ in 0..30 {
                look.advance(1. / 120.);
                look.observe(0, 2, 5, RED, false, 0.);
                let p = look.pose(0);
                lowest = lowest.min(p.alpha);
                assert!(p.scale > 0.7 && p.scale < 1.3, "{} {p:?}", m.name);
            }
            assert!(lowest > 0.3, "{} fades too far: {lowest}", m.name);
            assert_eq!(look.pose(0), Pose { scale: 1., turn: 0., alpha: 1. }, "{} at rest", m.name);
            assert_eq!(look.observe(0, 2, 5, RED, false, 0.), RED, "{} colour arrives", m.name);
        }
    }

    #[test]
    fn colour_cross_fades_instead_of_swapping() {
        let mut look = ReticleLook { motion: Some(LIVELY), ..ReticleLook::default() };
        look.observe(0, 0, 5, BLUE, false, 0.);
        look.advance(0.03);
        let mid = look.observe(0, 2, 5, RED, false, 0.);
        assert_eq!(mid, BLUE, "starts from the old colour");
        look.advance(0.05);
        let between = look.observe(0, 2, 5, RED, false, 0.);
        assert!(between[0] > BLUE[0] && between[0] < RED[0], "{between:?}");
    }

    #[test]
    fn a_weapon_switch_fades_the_old_reticle_out() {
        let mut look = ReticleLook { motion: Some(SUBTLE), ..ReticleLook::default() };
        look.observe(0, 0, 5, BLUE, false, 0.);
        look.observe(0, 0, 7, BLUE, false, 0.);
        look.advance(0.01);
        let (old, pose) = look.leaving(0).unwrap();
        assert_eq!(old, 5);
        assert!(pose.alpha > 0.5);
        look.advance(0.5);
        assert!(look.leaving(0).is_none());
    }
}
