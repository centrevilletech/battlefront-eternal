//! Files added to prepared content since it was prepared: the picture a 2004 battle ends with, the
//! cockpits, body scales, capes and vehicle rider poses, and each game's list of the suns its maps draw in the sky. A new preparation writes them;
//! content prepared before gets them here, by one run of the tools a game that takes seconds and
//! runs no preparation step (`prepare.py --additions`), at a low priority while the player is in
//! the menus, at most once a start. Without them (no installation to read, or the run failed)
//! the game plays as before: the result is shown in words, the sky has no sun and a cockpit view
//! shows the world alone.

use super::settings::AppSettingsStore;
use crate::online::{first_person::cockpits::FILE as COCKPITS, hud::END_PICTURE};
use crate::sun_host::FILE as SUNS;
use bfe_desktop::prepare::PrepareSession;
use bfe_family::GameFamily;
use std::path::{Path, PathBuf};

/// The log of the run, beside prepare.log.
const LOG: &str = "additions.log";

/// Whether `content` is prepared 2004 content without a file added since.
pub fn due(content: &Path) -> bool {
    super::startup::is_usable_content_dir(content)
        && (![END_PICTURE, SUNS, COCKPITS, "common/riders.bin", "common/riders.json"].iter().all(|file| content.join(file).is_file())
            || content.join("sides").read_dir().into_iter().flatten().flatten().any(|entry| {
                let side = entry.path();
                side.join("units.json").is_file() && !side.join("root-scales.json").is_file()
            }))
}

/// The 2005 game's content inside the library `content`, when it is prepared and lacks a file
/// added since.
pub fn due_swbf2(content: &Path) -> Option<PathBuf> {
    let dir = content.join("swbf2").join(".content");
    (bfe_content::layout::is_swbf2_marked_dir(&dir) && dir.join("common").join("common.json").is_file() && !dir.join(SUNS).is_file())
        .then_some(dir)
}

#[derive(Default)]
pub struct Additions {
    session: Option<(PrepareSession, PathBuf)>,
    /// The runs still to start this visit to the menus: a game and the folder its files land in.
    waiting: Vec<(GameFamily, PathBuf)>,
    /// The content folder looked at this start.
    seen: Option<PathBuf>,
}

impl Additions {
    /// A frame in the menus: starts a run when `content` is due, and says whether one is still
    /// going (the other background work waits: they write under one lock).
    pub fn step(&mut self, content: &Path, settings: &AppSettingsStore) -> bool {
        if let Some((session, folder)) = &self.session {
            let mut ended = None;
            while let Ok(snapshot) = session.events.try_recv() {
                if matches!(snapshot.status.as_str(), "done" | "failed" | "cancelled") {
                    ended = Some(snapshot.status);
                }
            }
            // Its end is sent once the tools have exited.
            let Some(ended) = ended else { return true };
            let there = |file: &str| if folder.join(file).is_file() { "there" } else { "not there" };
            eprintln!(
                "content additions: {ended} in {}: end of battle picture {}, suns {}, cockpits {}",
                folder.display(), there(END_PICTURE), there(SUNS), there(COCKPITS)
            );
            self.session = None;
        }
        if self.seen.as_deref() != Some(content) {
            self.seen = Some(content.to_path_buf());
            self.waiting.clear();
            if let Some(dir) = due_swbf2(content) {
                self.waiting.push((GameFamily::Swbf2, dir));
            }
            if due(content) {
                self.waiting.push((GameFamily::Swbf1, content.to_path_buf()));
            }
        }
        while let Some((family, folder)) = self.waiting.pop() {
            let Some(game) = settings.desktop.game_dir_for(family).map(PathBuf::from).filter(|game| game.is_dir()) else {
                eprintln!("content additions: no {} game folder to read; {} is left as it is", family.as_str(), folder.display());
                continue;
            };
            // The tools are given the library: they find the 2005 game's own folder inside it.
            let mut options = super::first_run::options_for(family, &game, content, settings, false);
            options.env.insert("BFE_LOW_PRIORITY".into(), "1".into());
            match PrepareSession::start_additions(options, settings.paths.prepare_log_file.with_file_name(LOG)) {
                Ok(session) => {
                    eprintln!("content additions: adding what {} lacks", folder.display());
                    self.session = Some((session, folder));
                    return true;
                }
                Err(error) => eprintln!("content additions: could not start: {error}"),
            }
        }
        false
    }

    /// The menus were left: a run still going is stopped (each file is written whole or not at
    /// all) and tried again in the menus.
    pub fn stop(&mut self) {
        if self.session.take().is_some() || !self.waiting.is_empty() {
            eprintln!("content additions: stopped (the menus were left)");
            self.waiting.clear();
            self.seen = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_prepared_2004_content_without_an_added_file_is_due() {
        let dir = std::env::temp_dir().join(format!("bfe-content-additions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("common/end")).unwrap();
        std::fs::create_dir_all(dir.join("common/sky")).unwrap();
        assert!(!due(&dir), "nothing prepared yet");
        std::fs::write(dir.join("common/common.json"), "{}").unwrap();
        assert!(due(&dir));
        std::fs::write(dir.join(END_PICTURE), "picture").unwrap();
        assert!(due(&dir), "the suns are still to add");
        std::fs::write(dir.join(SUNS), "{}").unwrap();
        assert!(due(&dir), "the cockpits are still to add");
        std::fs::create_dir_all(dir.join("common/cockpits")).unwrap();
        std::fs::write(dir.join(COCKPITS), "{}").unwrap();
        assert!(due(&dir), "the capes and riders are still to add");
        std::fs::write(dir.join("common/riders.bin"), []).unwrap();
        assert!(due(&dir), "an interrupted update is retried");
        std::fs::write(dir.join("common/riders.json"), "{}").unwrap();
        assert!(!due(&dir));
        let side = dir.join("sides/local");
        std::fs::create_dir_all(&side).unwrap();
        std::fs::write(side.join("units.json"), "{}").unwrap();
        assert!(due(&dir));
        std::fs::write(side.join("root-scales.json"), "{}").unwrap();
        assert!(!due(&dir));
        assert!(due_swbf2(&dir).is_none(), "no 2005 content in this library");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
