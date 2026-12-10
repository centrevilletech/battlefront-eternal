//! What a download says of itself, from a few small reads: a package part's description, an
//! installer program's product name, the names of the files in an archive. Nothing is run or
//! unpacked. The Downloads watch uses it to know a mod's files whatever a new release names
//! them ([`crate::mods::catalogue::match_downloads`]).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use crate::mods::archive_io::{detect_source_format, list_source_files};
use crate::mods::installer::{self, Opened};
use crate::mods::SourceFormat;

/// The most file names kept from one archive.
const MAX_NAMES: usize = 256;

/// What kind of file a download is, as far as a few small reads tell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SaidKind {
    /// A package's part archive: a 7z with the package's description after it.
    Part,
    /// An installer program whose files are read here.
    Installer,
    /// An installer program whose parts come beside it.
    Launcher,
    /// An archive (only its file names are read).
    Archive,
    /// Nothing known: another program, or a file that could not be read.
    #[default]
    Nothing,
}

/// What a download says of itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Said {
    pub kind: SaidKind,
    /// A part's title, or an installer program's product name.
    pub title: Option<String>,
    /// The name a part's archive goes by in its package (`maps.7z`).
    pub archive: Option<String>,
    /// The package's version, as a part says it.
    pub version: Option<String>,
    /// The names of the files in an archive (without their folders).
    pub names: Vec<String>,
}

impl Said {
    /// Whether it is a program or a part the install reads (an installer, a launcher, a part).
    pub fn is_package_file(&self) -> bool {
        matches!(self.kind, SaidKind::Part | SaidKind::Installer | SaidKind::Launcher)
    }
}

/// Reads what the file at `path` says of itself: for a part, the description at its end; for
/// a program, its headers and version resource; for an archive, its list of files.
pub fn read(path: &Path) -> Said {
    let Ok(format) = detect_source_format(path) else { return Said::default() };
    let opened = || {
        let file = File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        Some((BufReader::with_capacity(1 << 16, file), len))
    };
    match format {
        SourceFormat::Installer => {
            let Some((mut reader, len)) = opened() else { return Said::default() };
            let (kind, title) = match installer::open_installer(&mut reader, len) {
                Ok(Opened::Installer(info)) => (SaidKind::Installer, info.title),
                Ok(Opened::PartsBeside(title)) => (SaidKind::Launcher, title),
                _ => return Said::default(),
            };
            Said { kind, title, ..Said::default() }
        }
        SourceFormat::SevenZip => {
            let described = opened().and_then(|(mut reader, len)| installer::part_info(&mut reader, len));
            match described {
                Some(info) => Said { kind: SaidKind::Part, title: info.title, archive: info.archive, version: info.version, names: Vec::new() },
                None => archive_names(path),
            }
        }
        SourceFormat::Zip | SourceFormat::Rar => archive_names(path),
        SourceFormat::Directory => Said::default(),
    }
}

/// An archive's file names, from its directory alone.
fn archive_names(path: &Path) -> Said {
    let Ok(listing) = list_source_files(path) else { return Said::default() };
    let names = listing
        .files
        .iter()
        .map(|f| f.rel_path.rsplit('/').next().unwrap_or(&f.rel_path).to_string())
        .take(MAX_NAMES)
        .collect();
    Said { kind: SaidKind::Archive, names, ..Said::default() }
}

/// Whether `name` fits `pattern`, without regard to case: `*` stands for any text, `?` for
/// one character.
pub fn fits_pattern(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let name: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    let (mut p, mut n) = (0, 0);
    // Where the last `*` was, and the name position it stands up to.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((at, upto)) = star {
            p = at + 1;
            n = upto + 1;
            star = Some((at, upto + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// Whether `text` says every word of `words` (letters and digits, without regard to case).
pub fn says_words(text: &str, words: &str) -> bool {
    let split = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
    };
    let said = split(text);
    let wanted = split(words);
    !wanted.is_empty() && wanted.iter().all(|w| said.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_and_words() {
        assert!(fits_pattern("Invented_Pack_*", "invented_pack_June_2027.zip"));
        assert!(fits_pattern("*Part ? - *.bin", "Invented Part 2 - Sides.bin"));
        assert!(!fits_pattern("Invented_Pack_*", "Other_Pack.zip"));
        assert!(fits_pattern("*", ""));
        assert!(says_words("Invented Pack Installer Part 1 - Maps", "invented pack"));
        assert!(!says_words("Invented Packs", "invented pack"));
    }
}
