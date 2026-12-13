//! A renderer owns the window, Slint backend and graphics device for one
//! session. Switch at a normal client shutdown, only from the main menu.
use super::{cli::StandaloneOptions, AppState, StandaloneWindowApp};
use bfe_desktop::update::service::AFTER_UPDATE_ENV;
use std::{env, ffi::OsString, path::PathBuf, process::Command};

pub(super) fn available(opts: &StandaloneOptions) -> bool {
    interactive(opts) && env::var_os("BFE_RENDERER").is_none() && env::var_os("BFE_BENCH").is_none()
}

fn interactive(opts: &StandaloneOptions) -> bool {
    !opts.desktop_gl && opts.script.is_none() && opts.replay.is_none() && opts.bake_icon.is_none()
}

fn command(exe: PathBuf, args: impl IntoIterator<Item = OsString>) -> Command {
    let mut cmd = Command::new(exe);
    // Preserve the original content directory, user profile, window flags
    // and environment. A previous update's handoff and join are one-shot.
    cmd.args(args)
        .env_remove("BFE_LAUNCH_TOKEN")
        .env_remove("BFE_LAUNCH_DIR")
        .env_remove(AFTER_UPDATE_ENV);
    cmd
}

impl StandaloneWindowApp {
    pub(super) fn prepare_renderer_restart(&mut self) -> bool {
        let Some(shell) = &mut self.shell else {
            return false;
        };
        let Some(selected) = shell.renderer_restart.take() else {
            return false;
        };
        if !matches!(self.state, AppState::Shell)
            || !shell.is_interface_options_active()
            || !shell
                .options_ctrl
                .stack
                .top()
                .is_some_and(|s| s.id == "options-video")
            || self.updates.restarting()
            || !available(&self.opts)
            || selected == bfe_interface::options::active_renderer_id()
            || selected != self.settings.interface.get_string("renderer")
        {
            return false;
        }

        let notice = if !self
            .host_controller
            .lock()
            .is_ok_and(|host| host.close_prompt().is_none())
        {
            "A HOSTED GAME MAY STILL BE RUNNING.\nCLOSE IT BEFORE RESTARTING."
        } else if let Some(exe) = env::current_exe().ok().filter(|path| path.is_file()) {
            match self.settings.save_for_restart() {
                Ok(()) => {
                    self.restart = Some(command(exe, env::args_os().skip(1)));
                    return true;
                }
                Err(error) => {
                    eprintln!("renderer: could not save settings before restart ({error})");
                    "COULD NOT SAVE SETTINGS.\nTHE GAME WILL STAY OPEN."
                }
            }
        } else {
            "COULD NOT FIND THE GAME FILE.\nPLEASE RESTART MANUALLY."
        };
        shell
            .options_ctrl
            .stack
            .push(bfe_interface::popup::ok_popup(
                notice,
                &shell.options_ctrl.context.strings,
            ));
        false
    }
}

pub(super) fn launch(mut command: Command) -> Result<(), String> {
    // Keep the original PID and any AppImage mount. The profile lock
    // closes on exec before the new client takes it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(format!(
            "Could not restart Battlefront Eternal. {}",
            command.exec()
        ))
    }
    #[cfg(not(unix))]
    {
        #[cfg(windows)]
        super::instance::release_for_restart()
            .map_err(|e| format!("Could not release the player profile. {e}"))?;
        let _client = command
            .spawn()
            .map_err(|e| format!("Could not restart Battlefront Eternal. {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn relaunch_preserves_arguments_but_never_repeats_an_update_join() {
        let exe = PathBuf::from("Game Folder/Battlefront Eternal");
        let args = [
            "--content-dir",
            "Two Game Files",
            "--width",
            "1420",
            "--no-audio",
        ]
        .map(OsString::from);
        let cmd = command(exe.clone(), args.clone());
        assert_eq!(cmd.get_program(), exe);
        assert!(cmd.get_args().eq(args.iter().map(OsString::as_os_str)));
        for key in ["BFE_LAUNCH_TOKEN", "BFE_LAUNCH_DIR", AFTER_UPDATE_ENV] {
            assert!(cmd
                .get_envs()
                .any(|(k, v)| k == OsStr::new(key) && v.is_none()));
        }
    }

    #[test]
    fn replay_automation_and_forced_gl_runs_never_offer_a_restart() {
        let default = StandaloneOptions::default();
        assert!(interactive(&default));
        for opts in [
            StandaloneOptions {
                desktop_gl: true,
                ..default.clone()
            },
            StandaloneOptions {
                replay: Some("saved".into()),
                ..default.clone()
            },
            StandaloneOptions {
                script: Some("platform-smoke".into()),
                ..default.clone()
            },
            StandaloneOptions {
                bake_icon: Some("icons".into()),
                ..default
            },
        ] {
            assert!(!interactive(&opts));
        }
    }
}
