//! Battle blur target and active look state for page-look battle screens.
use super::settings::AppSettingsStore;
use crate::scene::Scene;
use bfe_shell::{page::Glide, transition::PAGE_FADE};
use std::time::Instant;

/// What a kept backdrop was made for: window size, settings revision and look.
pub(super) type BackdropKey = ([i32; 2], u64, String);

pub(super) struct PagePause {
    pub theme: String,
    pub blur: super::page_blur::PageBlur,
    blur_epoch: Instant,
    blur_glide: Glide,
    pending: bool,
    /// The paused battle's filtered frame is kept for this key (Instant Action only:
    /// its world stands still behind the menu).
    pub kept: Option<BackdropKey>,
    /// The filtered frame under a dialog over the pause menu is the blur's last
    /// picture, for this key.
    pub modal: Option<BackdropKey>,
}

impl PagePause {
    /// Glides the pause backdrop blur factor (`0.0..=1.0`) over 0.25 s ease in lockstep
    /// with `BattlePauseScreen`'s `page_in`/`page_out` fade.
    pub fn blur_factor(&mut self, open: bool) -> f64 {
        let now = self.blur_epoch.elapsed().as_secs_f64();
        self.blur_glide.toward(if open { 1.0 } else { 0.0 }, now);
        self.blur_glide.at(now)
    }

    pub fn set_theme(&mut self, index: usize) {
        let next = ["bf1", "bf2", "eternal"][index.min(2)];
        if self.theme != next {
            self.theme = next.into();
            self.pending = true;
        }
    }

    pub fn save(&mut self, settings: &mut AppSettingsStore) {
        if !self.pending {
            return;
        }
        self.pending = false;
        settings.player.shell.menu_theme = self.theme.clone();
        settings.sync_interface_from_player();
        if let Err(error) = settings.save_player() {
            eprintln!("cannot save menu look: {error}");
        }
    }

    pub fn admit(
        scene: &mut Scene,
        size: [i32; 2],
        settings: &AppSettingsStore,
    ) -> Result<Self, String> {
        let blur = super::page_blur::PageBlur::new(scene.canvas.shared_gl(), size);
        scene.bridge.r.core.state.reset();
        let blur = blur?;
        Ok(Self {
            blur,
            blur_epoch: Instant::now(),
            blur_glide: Glide::new(0., PAGE_FADE, [0.25, 0.1, 0.25, 1.]),
            theme: settings.player.shell.menu_theme.clone(),
            pending: false,
            kept: None,
            modal: None,
        })
    }
}
