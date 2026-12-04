//! The menu process's half of the icon made from the player's game files: once the menu has
//! drawn and content is ready, a background thread reuses the cached icon or runs the bake
//! process (`icon_bake`), and the next frame puts the result on the window (and, on Windows,
//! the taskbar). Nothing here draws or opens a graphics context.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bfe_desktop::icon;
use winit::window::{Icon, Window};

use super::frame_log::since_start;

#[derive(Default)]
pub struct IconHost {
    started: bool,
    applied: bool,
    ready: Arc<Mutex<Option<PathBuf>>>,
}

fn load(dir: &Path, size: usize) -> Option<Icon> {
    let bytes = std::fs::read(dir.join(icon::png_name(size))).ok()?;
    let img = icon::art::decode_png(&bytes).ok()?;
    Icon::from_rgba(img.to_rgba8(), img.width as u32, img.height as u32).ok()
}

impl IconHost {
    /// Called on every menu frame; starts the work once, when a content folder is known.
    pub fn on_menu_frame(&mut self, content: Option<&Path>, user_data: &Path) {
        if self.started || cfg!(target_os = "macos") {
            return;
        }
        let Some(content) = content else { return };
        self.started = true;
        let (content, user_data, ready) = (content.to_path_buf(), user_data.to_path_buf(), self.ready.clone());
        let Ok(exe) = std::env::current_exe() else { return };
        let started_at = since_start(Instant::now());
        let _ = std::thread::Builder::new().name("launcher-icon".into()).spawn(move || {
            let begun = Instant::now();
            let mut baked = false;
            let outcome = icon::ensure(&user_data, &content, |dir| {
                baked = true;
                eprintln!("launcher icon: bake started {started_at:.3} s after start");
                icon::bake_with_process(&exe, &content, dir, icon::BAKE_TIMEOUT)
            });
            match outcome {
                icon::Outcome::Ready(dir) => {
                    eprintln!(
                        "launcher icon: {} in {:.1} s ({})",
                        if baked { "baked from the game files" } else { "from the cache" },
                        begun.elapsed().as_secs_f32(),
                        dir.display()
                    );
                    // The launcher takes the icon in use at once: one baked now, or a cached one this
                    // content had made earlier while the start's refresh still had another
                    // (`current` changes only here). Nothing is written when the files already match.
                    bfe_desktop::linux_integration::integrate_in_background();
                    // A Steam shortcut of ours whose icon was an earlier bake's (deleted with it) or
                    // the packaged one now points at the copy that follows each bake.
                    let fixed = bfe_desktop::steam::shortcut::refresh_shortcut_icon_here(&user_data, &content);
                    if !fixed.is_empty() {
                        eprintln!("launcher icon: the Steam shortcut's icon follows it now ({} account(s))", fixed.len());
                    }
                    if let Ok(mut slot) = ready.lock() {
                        *slot = Some(dir);
                    }
                }
                icon::Outcome::Packaged(reason) => eprintln!("launcher icon: the packaged icon stays ({reason})"),
            }
        });
    }

    /// Puts a finished icon on the window, once.
    pub fn apply(&mut self, window: &Window) {
        if self.applied {
            return;
        }
        let Some(dir) = self.ready.lock().ok().and_then(|mut slot| slot.take()) else { return };
        self.applied = true;
        window.set_window_icon(load(&dir, 64));
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowExtWindows;
            window.set_taskbar_icon(load(&dir, 256));
        }
        eprintln!("launcher icon: on the window {:.3} s after start", since_start(Instant::now()));
    }
}
