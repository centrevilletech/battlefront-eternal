//! Files added to prepared 2004 content since it was prepared: the picture a battle ends with.
//! A new preparation writes it; content prepared before gets it here, by one run of the tools that
//! takes seconds and runs no preparation step (`prepare.py --additions`), at a low priority while
//! the player is in the menus, at most once a start. Without it (no installation to read, or the
//! run failed) the game plays as before and shows the result in words.

use super::settings::AppSettingsStore;
use crate::online::hud::END_PICTURE;
use bfe_desktop::prepare::PrepareSession;
use std::path::{Path, PathBuf};

/// The log of the run, beside prepare.log.
const LOG: &str = "additions.log";

/// Whether `content` is prepared 2004 content without a file added since.
pub fn due(content: &Path) -> bool {
    super::startup::is_usable_content_dir(content) && !content.join(END_PICTURE).is_file()
}

#[derive(Default)]
pub struct Additions {
    session: Option<PrepareSession>,
    /// The content folder looked at this start.
    seen: Option<PathBuf>,
}

impl Additions {
    /// A frame in the menus: starts the run when `content` is due, and says whether one is still
    /// going (the other background work waits: they write under one lock).
    pub fn step(&mut self, content: &Path, settings: &AppSettingsStore) -> bool {
        if let Some(session) = &self.session {
            let mut ended = None;
            while let Ok(snapshot) = session.events.try_recv() {
                if matches!(snapshot.status.as_str(), "done" | "failed" | "cancelled") {
                    ended = Some(snapshot.status);
                }
            }
            // Its end is sent once the tools have exited.
            let Some(ended) = ended else { return true };
            let added = content.join(END_PICTURE).is_file();
            eprintln!("content additions: {ended}, end of battle picture {}", if added { "added" } else { "not added" });
            self.session = None;
            return false;
        }
        if self.seen.as_deref() == Some(content) {
            return false;
        }
        self.seen = Some(content.to_path_buf());
        if !due(content) {
            return false;
        }
        let family = bfe_family::GameFamily::Swbf1;
        let Some(game) = settings.desktop.game_dir_for(family).map(PathBuf::from).filter(|game| game.is_dir()) else {
            eprintln!("content additions: no 2004 game folder to read; the end of a battle is shown in words");
            return false;
        };
        let mut options = super::first_run::options_for(family, &game, content, settings, false);
        options.env.insert("BFE_LOW_PRIORITY".into(), "1".into());
        match PrepareSession::start_additions(options, settings.paths.prepare_log_file.with_file_name(LOG)) {
            Ok(session) => {
                eprintln!("content additions: adding the end of battle picture to {}", content.display());
                self.session = Some(session);
                true
            }
            Err(error) => {
                eprintln!("content additions: could not start: {error}");
                false
            }
        }
    }

    /// The menus were left: a run still going is stopped (its one file is written whole or not at
    /// all) and tried again in the menus.
    pub fn stop(&mut self) {
        if self.session.take().is_some() {
            eprintln!("content additions: stopped (the menus were left)");
            self.seen = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_prepared_2004_content_without_the_picture_is_due() {
        let dir = std::env::temp_dir().join(format!("bfe-content-additions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("common/end")).unwrap();
        assert!(!due(&dir), "nothing prepared yet");
        std::fs::write(dir.join("common/common.json"), "{}").unwrap();
        assert!(due(&dir));
        std::fs::write(dir.join(END_PICTURE), "picture").unwrap();
        assert!(!due(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
