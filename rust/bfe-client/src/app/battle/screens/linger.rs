//! The 2005 target panel after the reticle leaves its target: the game disables the panel and
//! its pieces fade out over their fade-out time, keeping the last name and bar, the bar in the
//! neutral colour. A new target replaces the panel at once.
use bfe_battle_ui::battle2::{Caption, Gauge, Lock, Sample, Subject, Target};

/// The target panel's fade-out time in the game's HUD definition (one second), in ticks.
const FADE_TICKS: f32 = 60.;

#[derive(Clone, Copy)]
struct Held {
    subject: Subject,
    team: u8,
    health: Option<Gauge>,
    lock: Lock,
    shielded: bool,
    key: bool,
    lost_at: Option<u32>,
}

/// The last target the panel showed, with its name kept in a buffer of its own.
#[derive(Default)]
pub(super) struct TargetMemory {
    held: Option<Held>,
    name: String,
}

impl TargetMemory {
    /// An unmarked Space sighting lasts only as long as the visible surface is hit.
    pub(super) fn panel<'a>(&'a mut self, unit: Option<Target<'a>>, space: Option<Target<'a>>, tick: u32, fraction: f32) -> Option<Target<'a>> {
        if space.is_some() {
            self.held = None;
            return space;
        }
        self.observe(unit.as_ref(), tick, fraction).or(unit)
    }

    /// The panel's target at `tick` (plus `fraction` of the next): none to add while the reticle
    /// holds one (the frame's own target is drawn), else the target it last held while that
    /// panel fades. A lock's own group is not this panel and is not kept.
    pub(super) fn observe(&mut self, now: Option<&Target<'_>>, tick: u32, fraction: f32) -> Option<Target<'_>> {
        if let Some(t) = now.filter(|t| t.lock != Lock::Locked) {
            let (key, text) = match t.name {
                Caption::Key(text) => (true, text),
                Caption::Literal(text) => (false, text),
            };
            if self.name != text {
                self.name.clear();
                self.name.push_str(text);
            }
            let health = t.health.map(|g| Gauge { value: Sample::steady(g.value.current), maximum: g.maximum });
            self.held = Some(Held { subject: t.subject, team: t.team, health, lock: t.lock, shielded: t.shielded, key, lost_at: None });
            return None;
        }
        if now.is_some() {
            self.held = None;
            return None;
        }
        let held = self.held.as_mut()?;
        let lost_at = *held.lost_at.get_or_insert(tick);
        let fraction = if fraction.is_finite() { fraction.clamp(0., 1.) } else { 0. };
        let age = tick.saturating_sub(lost_at) as f32 + fraction;
        if age >= FADE_TICKS {
            self.held = None;
            return None;
        }
        let held = *held;
        let left = 1. - age / FADE_TICKS;
        Some(Target {
            subject: held.subject,
            team: held.team,
            name: if held.key { Caption::Key(&self.name) } else { Caption::Literal(&self.name) },
            health: held.health,
            lock: held.lock,
            shielded: held.shielded,
            fading: Some(left * left * (3. - 2. * left)),
            ..Target::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aimed(name: &str) -> Target<'_> {
        Target {
            subject: Subject { id: 9, generation: 2 },
            team: 3,
            name: Caption::Literal(name),
            health: Some(Gauge { value: Sample { previous: 4., current: 6. }, maximum: 8. }),
            lock: Lock::None,
            shielded: true,
            fading: None,
            ..Target::default()
        }
    }

    // Held: nothing added. Left at tick 100: the same panel, fading, until one second has gone.
    #[test]
    fn a_left_target_fades_over_one_second_and_a_new_one_replaces_it() {
        let mut memory = TargetMemory::default();
        assert!(memory.observe(Some(&aimed("Pylon")), 99, 0.).is_none());
        let half = memory.observe(None, 100, 0.).map(|t| (t.fading, t.shielded, t.health.map(|g| g.value.current)));
        assert_eq!(half, Some((Some(1.), true, Some(6.))));
        let later = memory.observe(None, 130, 0.).expect("still fading");
        assert!(matches!(later.name, Caption::Literal("Pylon")) && (later.fading.unwrap() - 0.5).abs() < 1e-6);
        assert!(memory.observe(None, 160, 0.).is_none());
        assert!(memory.observe(None, 161, 0.).is_none(), "gone for good");
        // A new target while the old one fades replaces it at once.
        memory.observe(Some(&aimed("Pylon")), 200, 0.);
        assert!(memory.observe(None, 201, 0.).is_some());
        assert!(memory.observe(Some(&aimed("Mast")), 202, 0.).is_none());
        assert!(matches!(memory.observe(None, 203, 0.).unwrap().name, Caption::Literal("Mast")));
    }
}
