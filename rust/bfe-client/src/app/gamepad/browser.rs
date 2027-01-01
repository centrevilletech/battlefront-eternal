//! A controller-operated picker for the same preparation and transfer requests as the OS dialog.
use super::Key;
use super::super::{folder_dialog::EXPORT_NAME, text_language::{caption, told}};
use bfe_render::say;
use std::{
    ffi::OsStr,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
};

#[derive(Clone, Copy, PartialEq)]
pub(in crate::app) enum Purpose {
    Folder,
    Import,
    Export,
}

type Answer = Result<Option<PathBuf>, String>;
type Items = Result<Vec<(PathBuf, bool)>, String>;

pub(super) struct Browser {
    purpose: Purpose,
    dir: PathBuf,
    entries: Vec<(PathBuf, bool)>,
    pending: Option<Receiver<Items>>,
    row: usize,
    message: String,
    confirm_replace: bool,
    answer: Sender<Answer>,
}

impl Browser {
    pub fn open(purpose: Purpose, dir: PathBuf, message: String) -> (Self, Receiver<Answer>) {
        let (answer, rx) = mpsc::channel();
        let mut browser = Self {
            purpose,
            dir: dir.clone(),
            entries: Vec::new(),
            pending: None,
            row: 0,
            message,
            confirm_replace: false,
            answer,
        };
        browser.enter(dir);
        (browser, rx)
    }

    fn enter(&mut self, dir: PathBuf) {
        self.dir = dir.clone();
        self.row = 0;
        self.entries.clear();
        let purpose = self.purpose;
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let items = std::fs::read_dir(dir)
                .map_err(|e| e.to_string())
                .map(|iter| {
                    let mut entries = Vec::new();
                    for entry in iter.flatten() {
                        let path = entry.path();
                        let folder = path.is_dir();
                        if folder
                            || purpose == Purpose::Import
                                && path.is_file()
                                && path.extension().and_then(OsStr::to_str).is_some_and(|e| {
                                    e.eq_ignore_ascii_case("bfepack")
                                        || e.eq_ignore_ascii_case("zip")
                                })
                        {
                            entries.push((path, folder));
                        }
                    }
                    entries.sort_by(|(a, ad), (b, bd)| {
                        bd.cmp(ad).then_with(|| a.file_name().cmp(&b.file_name()))
                    });
                    entries
                });
            let _ = tx.send(items);
        });
    }

    pub fn refresh(&mut self) -> bool {
        let Some(result) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.pending = None;
        match result {
            Ok(items) => self.entries = items,
            Err(e) => self.message = e,
        }
        true
    }

    fn top(&self) -> usize {
        1 + usize::from(self.purpose != Purpose::Import)
    }

    fn up(&mut self) {
        if let Some(parent) = self.dir.parent() {
            self.enter(parent.to_owned());
        } else {
            #[cfg(windows)]
            {
                self.pending = None;
                self.entries = ('A'..='Z')
                    .map(|letter| PathBuf::from(format!("{letter}:\\")))
                    .filter(|drive| drive.is_dir())
                    .map(|d| (d, true))
                    .collect();
                self.row = self.top();
            }
        }
    }

    pub fn cancel(&self) {
        let _ = self.answer.send(Ok(None));
    }

    pub fn press(&mut self, key: Key) -> bool {
        if !self.message.is_empty() {
            self.message.clear();
            return false;
        }
        if self.confirm_replace {
            self.confirm_replace = false;
            if key == Key::South {
                let _ = self.answer.send(Ok(Some(
                    self.dir.join(EXPORT_NAME),
                )));
                return true;
            }
            return false;
        }
        let top = self.top();
        match key {
            Key::East | Key::Start => {
                self.cancel();
                return true;
            }
            Key::Up => self.row = self.row.saturating_sub(1),
            Key::Down => self.row = (self.row + 1).min(top + self.entries.len() - 1),
            Key::Lb => self.row = self.row.saturating_sub(6),
            Key::Rb => self.row = (self.row + 6).min(top + self.entries.len() - 1),
            Key::Left => self.up(),
            Key::South | Key::Right if self.row + 1 == top => self.up(),
            Key::South if self.row < top => {
                let path = if self.purpose == Purpose::Export {
                    self.dir.join(EXPORT_NAME)
                } else {
                    self.dir.clone()
                };
                if self.purpose == Purpose::Export && path.exists() {
                    self.confirm_replace = true;
                } else {
                    let _ = self.answer.send(Ok(Some(path)));
                    return true;
                }
            }
            Key::South | Key::Right if self.row >= top => {
                if let Some((path, folder)) = self.entries.get(self.row - top).cloned() {
                    if folder {
                        self.enter(path);
                    } else if key == Key::South {
                        let _ = self.answer.send(Ok(Some(path)));
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    }

    pub fn title(&self) -> &'static str {
        caption(match self.purpose {
            Purpose::Folder => "Choose game folder",
            Purpose::Import => "Import prepared content",
            Purpose::Export => "Export prepared content",
        })
    }

    pub fn text(&self, confirm: &str, back: &str) -> String {
        if !self.message.is_empty() {
            return format!("{}\n\n{}", told(&self.message), say!("{confirm} Continue", confirm));
        }
        if self.confirm_replace {
            return say!("Replace {file} in this folder?\n\n{confirm} Replace    {back} Cancel", file = EXPORT_NAME, confirm, back);
        }
        let top = self.top();
        let mut out = format!("{}\n", self.dir.display());
        let first = self.row.saturating_sub(4);
        for i in first..(first + 6).min(top + self.entries.len()) {
            out.push_str(if i == self.row { "\n▶ " } else { "\n   " });
            if i + 1 == top {
                out.push_str(caption("Parent folder"));
            } else if i < top {
                out.push_str(caption(if self.purpose == Purpose::Folder {
                    "Use this folder"
                } else {
                    "Save export here"
                }));
            } else {
                let (p, folder) = &self.entries[i - top];
                out.push_str(&p.file_name().unwrap_or(p.as_os_str()).to_string_lossy());
                if *folder {
                    out.push('/');
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_export_requires_confirmation_to_replace_and_back_keeps_the_existing_file() {
        let dir = std::env::temp_dir().join(format!("bfe-pad-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(EXPORT_NAME);
        std::fs::write(&path, b"existing").unwrap();
        let (mut picker, rx) = Browser::open(Purpose::Export, dir.clone(), String::new());
        assert!(!picker.press(Key::South));
        assert!(!picker.press(Key::East));
        assert!(rx.try_recv().is_err());
        assert!(!picker.press(Key::South));
        assert!(picker.press(Key::South));
        assert_eq!(rx.recv().unwrap().unwrap(), Some(path.clone()));
        assert_eq!(std::fs::read(path).unwrap(), b"existing");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
