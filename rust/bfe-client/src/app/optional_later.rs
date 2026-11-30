//! The optional work a PLAY NOW left for later (the Enhanced sound, the 2004 textures).
//!
//! PLAY NOW records the finished core as complete and leaves the optional steps out; the record
//! here ([`FILE`] in the user data folder) says which games of which content folder still have
//! them to do. While the player is in the menus, the menu runs that preparation again in the
//! background at a low priority ([`Later`]): the finished steps are skipped, so only the optional
//! work runs, and every sound bank that ends is kept. It stops whenever the menus are left (a
//! battle, YOUR GAME CONTENT, closing the game) and starts again in the menus. A preparation that
//! starts by itself on content with work left for later (the next start after the app closed
//! mid-way) only records the core again ([`pending_for`], `PrepQueue::deferring`), so the game
//! opens in seconds and the menu carries on. A stage that was far too slow on this computer
//! (`sound_stage::was_slow`) is not started by itself again; YOUR GAME CONTENT still adds it.

use bfe_desktop::prepare::{PrepareSession, PrepareSnapshot};
use bfe_family::GameFamily;
use std::path::{Path, PathBuf};

/// The record's name in the user data folder.
pub const FILE: &str = "optional-later.json";
/// The log of the background runs, beside prepare.log (which the first run's log keeps).
pub const LOG: &str = "prepare-later.log";

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Record {
    content: String,
    families: Vec<String>,
}

fn read(user_data: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(user_data.join(FILE)).ok()?).ok()
}

fn write(user_data: &Path, record: &Record) {
    let path = user_data.join(FILE);
    if record.families.is_empty() {
        let _ = std::fs::remove_file(path);
    } else if let Ok(body) = serde_json::to_vec(record) {
        let _ = bfe_storage::write_text_record(&path, &body, |text| serde_json::from_str::<Record>(text).is_ok());
    }
}

/// The games of `content` with optional work left for later.
pub fn pending(user_data: &Path, content: &Path) -> Vec<GameFamily> {
    read(user_data)
        .filter(|record| Path::new(&record.content) == content)
        .map(|record| record.families.iter().filter_map(|f| GameFamily::parse(f)).collect())
        .unwrap_or_default()
}

/// Whether `family` of `content` has optional work left for later.
pub fn pending_for(user_data: &Path, content: &Path, family: GameFamily) -> bool {
    pending(user_data, content).contains(&family)
}

/// PLAY NOW left the optional work of `family` in `content` for later.
pub fn remember(user_data: &Path, content: &Path, family: GameFamily) {
    let mut record = read(user_data)
        .filter(|record| Path::new(&record.content) == content)
        .unwrap_or_else(|| Record { content: content.to_string_lossy().into_owned(), families: Vec::new() });
    if !record.families.iter().any(|f| f == family.as_str()) {
        record.families.push(family.as_str().to_string());
    }
    write(user_data, &record);
}

/// The optional work of `family` in `content` is done (or a whole preparation ran).
pub fn forget(user_data: &Path, content: &Path, family: GameFamily) {
    if let Some(mut record) = read(user_data).filter(|record| Path::new(&record.content) == content) {
        record.families.retain(|f| f != family.as_str());
        write(user_data, &record);
    }
}

/// The share of a snapshot's optional steps that are finished.
pub fn optional_share(snapshot: &PrepareSnapshot) -> f64 {
    let optional: Vec<_> = snapshot.steps.iter().filter(|s| s.kind == "extra").collect();
    let counted: Vec<_> = optional.iter().filter(|s| !matches!(s.status.as_str(), "off" | "unavailable")).collect();
    if counted.is_empty() {
        return 0.;
    }
    let done = counted.iter().filter(|s| matches!(s.status.as_str(), "done" | "failed" | "left-out")).count();
    done as f64 / counted.len() as f64
}

/// A background run of the optional work, owned by the menu. Dropping it stops the tools.
pub struct Later {
    pub session: PrepareSession,
    pub latest: PrepareSnapshot,
    pub family: GameFamily,
    pub content: PathBuf,
    /// When the tools last reported anything.
    pub heard: std::time::Instant,
}

impl Later {
    /// The menu's line while it runs.
    pub fn note(&self) -> String {
        let what = if self.latest.enhanced_sound { "FINISHING THE ENHANCED SOUND" } else { "FINISHING THE TEXTURES" };
        let share = optional_share(&self.latest);
        if share > 0. {
            format!("{what}: {}%", (share * 100.).floor() as u32)
        } else {
            what.to_string()
        }
    }

    /// Takes the session's news; `Some(true)` once it finished complete, `Some(false)` once it
    /// ended otherwise (its tools have exited either way).
    pub fn poll(&mut self) -> Option<bool> {
        while let Ok(snapshot) = self.session.events.try_recv() {
            self.latest = snapshot;
            self.heard = std::time::Instant::now();
        }
        let ended = matches!(self.latest.status.as_str(), "done" | "failed" | "cancelled");
        (ended && self.session.exited()).then(|| self.latest.status == "done" && self.latest.complete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_follows_each_game_of_one_content_folder() {
        let dir = std::env::temp_dir().join(format!("bfe-optional-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let content = dir.join("game-data");
        assert!(pending(&dir, &content).is_empty());
        remember(&dir, &content, GameFamily::Swbf1);
        remember(&dir, &content, GameFamily::Swbf2);
        remember(&dir, &content, GameFamily::Swbf2);
        assert_eq!(pending(&dir, &content), vec![GameFamily::Swbf1, GameFamily::Swbf2]);
        assert!(!pending_for(&dir, &dir.join("other"), GameFamily::Swbf1));
        forget(&dir, &content, GameFamily::Swbf1);
        assert!(pending_for(&dir, &content, GameFamily::Swbf2) && !pending_for(&dir, &content, GameFamily::Swbf1));
        forget(&dir, &content, GameFamily::Swbf2);
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
