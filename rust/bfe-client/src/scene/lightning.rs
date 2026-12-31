//! The map's own lightning on a frame's light, before either renderer draws it.
use super::{Scene, View};
use crate::static_scene::SKY_DARK;
use bfe_environment::lightning::{Lightning, Lit, Thunder};
use bfe_render::cameras::layout::shader_frame as frame;

pub(super) struct Sky {
    lightning: Lightning,
    time: f64,
}

impl Sky {
    pub(super) fn new(swbf2: bool, weather: &serde_json::Value) -> Option<Self> {
        if !swbf2 { return None; }
        Lightning::new(weather).map(|lightning| Self { lightning, time: f64::NAN })
    }

    /// To the frame's clock, with all of a slow frame's time. A stopped battle's stands still.
    fn step(&mut self, clock: f64) -> Thunder {
        let dt = if self.time.is_nan() { 0. } else { (clock - self.time).max(0.) };
        self.time = clock;
        self.lightning.update(dt)
    }
}

impl Scene {
    /// Lights the frame's own copy of the view by the map's lightning, and answers the
    /// names of the thunder it starts. The Enhanced storm has lightning of its own.
    pub fn lightning(&mut self, view: &mut View) -> [Option<&str>; 2] {
        let storm = self.storm.as_ref().is_some_and(|storm| storm.enabled);
        let Some(sky) = self.lightning.as_mut().filter(|_| !storm) else { return [None; 2] };
        let clock = view.values[frame::TIME];
        let thunder = sky.step(clock);
        apply(&sky.lightning, view);
        let [crack, sub] = &sky.lightning.sounds;
        [(thunder.crack, crack), (thunder.sub, sub)].map(|(on, name)| (on && !name.is_empty()).then_some(name.as_str()))
    }

    /// The player's LIGHTNING FLASHES: off, neither the map's lightning nor the Enhanced
    /// storm's lights anything. The dome keeps the map's dark and the thunder is heard.
    pub fn set_lightning_flashes(&mut self, on: bool) {
        if let Some(sky) = &mut self.lightning { sky.lightning.still = !on; }
        if let Some(storm) = &mut self.storm { storm.set_flashes(on); }
    }
}

fn apply(lightning: &Lightning, view: &mut View) {
    const AMBIENTS: [usize; 4] = [frame::AMBIENT, frame::AMBIENT_TOP, frame::AMBIENT_BOTTOM, frame::CHARACTER_AMBIENT];
    view.values[SKY_DARK] = lightning.dome_dark();
    let read = |view: &View, at: usize| std::array::from_fn(|i| view.values[at + i]);
    let own = Lit { sun: read(view, frame::SUN_COLOR), ambients: AMBIENTS.map(|at| read(view, at)) };
    let Some(lit) = lightning.light(&own) else { return };
    view.values[frame::SUN_COLOR..frame::SUN_COLOR + 3].copy_from_slice(&lit.sun);
    for (at, color) in AMBIENTS.into_iter().zip(lit.ambients) {
        view.values[at..at + 3].copy_from_slice(&color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_lightning_only_runs_in_battlefront_two() {
        let weather = serde_json::json!({"lightning": {"FadeTime": [0.2]}});
        assert!(Sky::new(true, &weather).is_some());
        assert!(Sky::new(false, &weather).is_none());
    }

    #[test]
    fn a_slow_frame_counts_in_full_and_a_clock_set_back_not_at_all() {
        let weather = serde_json::json!({"lightning": {"TimeBetweenFlashesMinMax": [3., 3.], "NumSubFlashesMinMax": [1., 0.]}});
        let mut sky = Sky::new(true, &weather).unwrap();
        // Two frames a second: the burst due after three seconds comes then.
        let heard: Vec<_> = (0..14).map(|frame| sky.step(20. + f64::from(frame) * 0.5).crack).collect();
        assert_eq!(heard.iter().position(|crack| *crack), Some(7), "{heard:?}");
        assert_eq!(sky.step(1.), Thunder::default());
        assert_eq!(sky.step(1.), Thunder::default());
    }

    #[test]
    fn only_a_flash_changes_the_maps_light_and_the_dome_stays_dark_after_it() {
        let weather = serde_json::json!({"lightning": {"SkyDomeDarkenFactor": [0.4], "FadeTime": [0.2],
            "TimeBetweenFlashesMinMax": [1., 1.], "NumSubFlashesMinMax": [1., 1.], "BrightnessMin": [1.]}});
        let mut lightning = Lightning::new(&weather).unwrap();
        let mut own = View { values: [0.25; bfe_render::shader::FRAME_FLOATS] };
        own.values[SKY_DARK] = 0.;
        let mut frame_view = own;
        apply(&lightning, &mut frame_view);
        assert_eq!(frame_view.values[SKY_DARK], 0.4);
        frame_view.values[SKY_DARK] = 0.;
        assert_eq!(frame_view.values, own.values);
        while !lightning.update(1. / 60.).crack {}
        frame_view = own;
        apply(&lightning, &mut frame_view);
        assert_ne!(frame_view.values[frame::SUN_COLOR], 0.25);
        assert_ne!(frame_view.values[frame::CHARACTER_AMBIENT], 0.25);
        assert_eq!(frame_view.values[frame::SUN_DIRECTION], 0.25);
        for _ in 0..20 {
            assert_eq!(lightning.update(1. / 60.), Thunder::default());
        }
        frame_view = own;
        apply(&lightning, &mut frame_view);
        assert_eq!(frame_view.values[SKY_DARK], 0.4);
        frame_view.values[SKY_DARK] = 0.;
        assert_eq!(frame_view.values, own.values);
    }
}
