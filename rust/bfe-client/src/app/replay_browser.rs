//! The desktop library reads finished files when opened or refreshed.
use super::{text_language::caption, replays, settings::AppSettingsStore, shell::ShellTransition};
use bfe_family::GameFamily;
use bfe_storage::replay::{Source, Tape, EXTENSION};
use bfe_transport::layout::network_contract;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const PAGE: usize = 6;

pub struct Entry {
    pub title: String,
    pub detail: String,
    pub duration: String,
    pub available: bool,
    path: PathBuf,
}
impl Entry {
    fn load(path: PathBuf, content: Option<&Path>) -> Self {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let unreadable = |reason: String| Self {
            title: name.to_string(),
            detail: reason,
            duration: String::new(),
            available: false,
            path: path.clone(),
        };
        let tape = match Tape::open(&path) {
            Ok(t) => t,
            Err(e) => {
                let reason = e.to_string();
                return unreadable(if e.kind() == io::ErrorKind::InvalidData { caption(&reason).to_owned() } else { reason });
            }
        };
        let h = &tape.header;
        let Some(family) = GameFamily::parse(&h.family) else {
            return unreadable(caption("Unknown game.").into());
        };
        if !replays::valid_map(&h.map) {
            return unreadable(caption("Invalid replay map.").into());
        }
        let map = match family {
            GameFamily::Swbf1 => bfe_family::swbf1::map_title(&h.map),
            GameFamily::Swbf2 => bfe_family::swbf2::map_title(&h.map),
        }
        .map(caption).unwrap_or(&h.map);
        let (source, mode) = match h.source {
            Source::InstantAction => ("Instant Action", h.setup.pointer("/options/mode")),
            Source::Server => ("Server recording", h.setup.get("mode")),
            Source::Client if h.setup["scores_only"] == true => {
                ("Public scoreboard", h.setup.get("mode"))
            }
            Source::Client => ("Client recording", h.setup.get("mode")),
        };
        let title = match mode.and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            Some(mode) => format!(
                "{map}   {}",
                match mode {
                    "conquest" => caption("Conquest"),
                    "eli" => caption("Hero Assault"),
                    "ass" => caption("Space Assault"),
                    _ => bfe_family::swbf2::mode_name(mode).map(caption).unwrap_or(mode),
                }
            ),
            None => map.into(),
        };
        let game = if family == GameFamily::Swbf2 {
            "Battlefront II (2005)"
        } else {
            "Battlefront (2004)"
        };
        let reason = if h.protocol != network_contract::PROTOCOL as u32 {
            Some("Unsupported publication format")
        } else if h.source == Source::InstantAction && h.simulation != network_contract::SIMULATION
        {
            Some("Requires the recorded simulation version")
        } else if h.setup["scores_only"] != true
            && !content.is_some_and(|root| {
                super::instant::content_root(root, family)
                    .join("maps")
                    .join(&h.map)
                    .join("map.json")
                    .is_file()
            })
        {
            Some("Prepare this map to watch the battle")
        } else {
            None
        };
        let game = caption(game);
        let source = caption(source);
        let detail = match reason.map(caption) {
            Some(reason) => format!("{game}   /   {source}   /   {reason}"),
            None => format!("{game}   /   {source}   /   {name}"),
        };
        let seconds = tape.duration / u32::from(h.tick_rate);
        Self {
            title,
            detail,
            duration: format!("{}:{:02}", seconds / 60, seconds % 60),
            available: reason.is_none(),
            path,
        }
    }
}
pub struct Browser {
    folder: PathBuf,
    content: Option<PathBuf>,
    entries: Vec<Entry>,
    page: usize,
    pub selected: usize,
    pub recording: bool,
    pub note: String,
}
impl Browser {
    pub fn open(settings: &AppSettingsStore, content: Option<PathBuf>) -> Self {
        let mut browser = Self {
            folder: settings.paths.user_data_dir.join("replays"),
            content,
            entries: Vec::new(),
            page: 0,
            selected: 0,
            recording: replays::enabled(settings),
            note: String::new(),
        };
        browser.refresh();
        browser
    }
    fn scan(dir: &Path, content: Option<&Path>) -> io::Result<Vec<Entry>> {
        let mut files = Vec::new();
        match fs::read_dir(dir) {
            Ok(entries) => {
                for result in entries {
                    let entry = result?;
                    if entry.file_type()?.is_file()
                        && entry.path().extension().and_then(|s| s.to_str()) == Some(EXTENSION)
                    {
                        files.push((entry.metadata()?.modified()?, entry.path()));
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        files.sort_unstable_by(|a, b| b.cmp(a));
        Ok(files
            .into_iter()
            .map(|(_, path)| Entry::load(path, content))
            .collect())
    }
    fn refresh(&mut self) {
        match Self::scan(&self.folder, self.content.as_deref()) {
            Ok(entries) => {
                self.entries = entries;
                self.note.clear();
            }
            Err(e) => self.note = say!("Cannot read the recordings folder. {error}", error = e),
        }
        self.page = self.page.min(self.entries.len().saturating_sub(1) / PAGE);
        self.selected = self.selected.min(self.shown().len() + 4);
    }
    pub fn shown(&self) -> &[Entry] {
        &self.entries[self.page * PAGE..self.entries.len().min((self.page + 1) * PAGE)]
    }
    pub fn pages(&self) -> (usize, usize) {
        (self.page + 1, self.entries.len().div_ceil(PAGE).max(1))
    }
    pub fn focus(&mut self, index: usize) {
        if index <= self.shown().len() + 4 {
            self.selected = index;
        }
    }
    pub fn key(
        &mut self,
        key: &str,
        settings: &mut AppSettingsStore,
    ) -> (bool, Option<ShellTransition>) {
        let n = self.shown().len();
        match key {
            "Escape" => (true, None),
            "ArrowUp" | "ArrowLeft" => {
                self.selected = self.selected.checked_sub(1).unwrap_or(n + 4);
                (false, None)
            }
            "ArrowDown" | "ArrowRight" | "Tab" => {
                self.selected = (self.selected + 1) % (n + 5);
                (false, None)
            }
            "Home" => {
                self.selected = 0;
                (false, None)
            }
            "End" => {
                self.selected = n + 4;
                (false, None)
            }
            "Enter" | " " => self.activate(self.selected, settings),
            "PageUp" => self.activate(n + 1, settings),
            "PageDown" => self.activate(n + 2, settings),
            _ => (false, None),
        }
    }
    fn activate(
        &mut self,
        index: usize,
        settings: &mut AppSettingsStore,
    ) -> (bool, Option<ShellTransition>) {
        let n = self.shown().len();
        if let Some(entry) = self.shown().get(index) {
            return (
                false,
                entry
                    .available
                    .then(|| ShellTransition::PlayReplay(entry.path.clone())),
            );
        }
        match index.saturating_sub(n) {
            0 => {
                let old = settings.desktop.record_battles.replace(!self.recording);
                match settings.save_desktop() {
                    Ok(()) => {
                        self.recording = !self.recording;
                        self.note.clear();
                    }
                    Err(e) => {
                        settings.desktop.record_battles = old;
                        self.note = e;
                    }
                }
            }
            1 if self.page > 0 => {
                self.page -= 1;
                self.selected = 0;
            }
            2 if self.page + 1 < self.pages().1 => {
                self.page += 1;
                self.selected = 0;
            }
            3 => self.refresh(),
            4 => return (true, None),
            _ => {}
        }
        (false, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_storage::replay::{Header, Recorder};
    #[test]
    fn recording_sources_and_modes_are_translated_but_file_names_are_not() {
        crate::app::text_language::in_german(|| {
            let dir = std::env::temp_dir().join(format!("replay-caption-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let header = Header {
                source: Source::Client, family: "swbf1".into(), map: "yard".into(), query: "?map=yard".into(),
                simulation: network_contract::SIMULATION.into(), protocol: network_contract::PROTOCOL as u32,
                fingerprint: String::new(), tick_rate: 60, setup: serde_json::json!({"mode":"conquest","scores_only":true}),
            };
            let mut file = Recorder::create(&dir, &header).unwrap();
            file.segment(0, true).unwrap();
            file.record(0, 1, &[]).unwrap();
            file.finish(3600).unwrap();
            let path = dir.join("SPACE.bfereplay");
            fs::rename(fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path(), &path).unwrap();
            let entry = Entry::load(path, None);
            fs::remove_dir_all(&dir).unwrap();
            assert_eq!(entry.title, "yard   Eroberung");
            assert_eq!(entry.detail, "Battlefront (2004)   /   Öffentliche Punktetafel   /   SPACE");
        });
    }

    #[test]
    fn an_unrecognized_replay_keeps_its_name_and_explains_the_problem() {
        crate::app::text_language::in_german(|| {
            let dir = std::env::temp_dir().join(format!("replay-error-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("SPACE. {name}.bfereplay");
            fs::write(&path, b"notatape").unwrap();
            let entry = Entry::load(path, None);
            fs::remove_dir_all(dir).unwrap();
            assert_eq!(entry.title, "SPACE. {name}");
            assert!(!entry.available);
            assert_eq!(entry.detail, "Unbekannte Wiederholungsdatei.");
        });
    }

    #[test]
    fn library_lists_finished_files_and_keeps_the_recording_choice() {
        let dir = std::env::temp_dir().join(format!("bfe-replay-library-{}", std::process::id()));
        let opts = bfe_desktop::paths::DesktopPathsOptions {
            platform: "linux".into(),
            home: Some(dir.clone()),
            project_root: dir.clone(),
            ..Default::default()
        };
        let paths = bfe_desktop::paths::resolve_desktop_paths(&opts);
        let mut settings = AppSettingsStore::load(paths.clone());
        let mut browser = Browser::open(&settings, Some(dir.clone()));
        assert!(browser.shown().is_empty());
        browser.key("Enter", &mut settings);
        assert!(browser.recording);
        assert!(replays::enabled(&AppSettingsStore::load(paths)));
        fs::create_dir_all(dir.join("maps/yard")).unwrap();
        fs::write(dir.join("maps/yard/map.json"), b"{}").unwrap();
        fs::create_dir_all(&browser.folder).unwrap();
        fs::write(browser.folder.join("lost.partial"), b"short").unwrap();
        fs::write(browser.folder.join("damaged.bfereplay"), b"short").unwrap();
        for (source, map, version) in [
            (Source::Client, "yard", "other"),
            (Source::InstantAction, "yard", "other"),
            (Source::Server, "elsewhere", "other"),
        ] {
            let header = Header {
                source,
                family: "swbf1".into(),
                map: map.into(),
                query: format!("?map={map}"),
                simulation: version.into(),
                protocol: network_contract::PROTOCOL as u32,
                fingerprint: String::new(),
                tick_rate: 60,
                setup: serde_json::json!({"mode":"conquest"}),
            };
            let mut file = Recorder::create(&browser.folder, &header).unwrap();
            file.segment(0, true).unwrap();
            file.record(0, 1, &[]).unwrap();
            file.finish(3600).unwrap();
        }
        browser.refresh();
        assert_eq!(browser.shown().len(), 4);
        assert_eq!(browser.shown().iter().filter(|x| x.available).count(), 1);
        let i = browser.shown().iter().position(|r| r.available).unwrap();
        assert_eq!(browser.shown()[i].duration, "1:00");
        assert!(matches!(
            browser.activate(i, &mut settings),
            (false, Some(ShellTransition::PlayReplay(_)))
        ));
        browser.focus(browser.shown().len());
        browser.key("Enter", &mut settings);
        assert!(!browser.recording);
        assert!(browser.key("Escape", &mut settings).0);
        fs::remove_dir_all(dir).unwrap();
    }
}
