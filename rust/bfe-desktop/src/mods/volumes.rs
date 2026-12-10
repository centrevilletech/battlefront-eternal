//! Archives split into numbered pieces (`name.7z.001`, `name.7z.002`, ... or the same for a
//! `.zip`): 7-Zip and many download sites cut a large archive into pieces of a few gigabytes.
//! The pieces joined in order are the whole archive, so they are read here as one file, and
//! never written out joined. Any piece may be given: the set is read from its first piece.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::mods::installer::seek_target;

/// The most pieces one archive is read from.
const MAX_PIECES: usize = 999;

/// Archive kinds whose pieces are read joined (a RAR set has its own volumes, `rar.rs`).
const SPLIT_KINDS: &[&str] = &["7z", "zip"];

/// The pieces of the split archive `path` belongs to, in order from the first, when its name
/// ends in a piece number (`.7z.001`); `None` for a file that is not a piece. Every piece must
/// lie in one folder; a set without its first piece is refused in plain words.
pub fn pieces(path: &Path) -> Result<Option<Vec<PathBuf>>, String> {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return Ok(None) };
    let Some((stem, number)) = name.rsplit_once('.') else { return Ok(None) };
    let kind = stem.rsplit_once('.').map(|(_, kind)| kind.to_ascii_lowercase()).unwrap_or_default();
    if number.len() < 3 || !number.bytes().all(|b| b.is_ascii_digit()) || !SPLIT_KINDS.contains(&kind.as_str()) {
        return Ok(None);
    }
    let width = number.len();
    let piece = |n: usize| path.with_file_name(format!("{stem}.{n:0width$}"));
    let first = piece(1);
    if !first.is_file() {
        return Err(format!(
            "This is one piece of an archive split into several. Put every piece in one folder and add the first \
             ({stem}.{:0width$}).",
            1
        ));
    }
    let mut found = vec![first];
    for n in 2..=MAX_PIECES {
        let next = piece(n);
        if !next.is_file() {
            break;
        }
        found.push(next);
    }
    Ok(Some(found))
}

/// The first piece of the split archive `path` belongs to, or `path` itself.
pub fn first_piece(path: &Path) -> Result<PathBuf, String> {
    Ok(pieces(path)?.and_then(|p| p.into_iter().next()).unwrap_or_else(|| path.to_path_buf()))
}

/// A file, or the pieces of a split archive joined in order, read as one file.
pub struct Joined {
    pieces: Vec<(File, usize)>,
    len: usize,
    pos: usize,
    /// The piece the reads are at and where in the whole it is positioned, when known.
    at: Option<(usize, usize)>,
    /// Whether it was read as the pieces of a split archive.
    split: bool,
}

impl Joined {
    /// Opens `path`: a plain file, or every piece of the split archive it belongs to.
    pub fn open(path: &Path) -> Result<Self, String> {
        // A lone first piece is a split archive too (its other pieces missing).
        let named = pieces(path)?;
        let split = named.is_some();
        let paths = named.unwrap_or_else(|| vec![path.to_path_buf()]);
        let mut opened = Vec::with_capacity(paths.len());
        let mut len = 0usize;
        for piece in paths {
            let file = File::open(&piece).map_err(|e| format!("Failed opening {}: {e}", piece.display()))?;
            let size = file
                .metadata()
                .ok()
                .and_then(|m| usize::try_from(m.len()).ok())
                .ok_or_else(|| format!("Failed reading {}", piece.display()))?;
            len = len.checked_add(size).ok_or("This archive is too large to read on this computer.")?;
            opened.push((file, size));
        }
        Ok(Self { pieces: opened, len, pos: 0, at: None, split })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether it is an archive read from several pieces.
    pub fn is_split(&self) -> bool {
        self.split
    }
}

impl Read for Joined {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let mut start = 0usize;
        for (index, (file, size)) in self.pieces.iter_mut().enumerate() {
            let end = start + *size;
            if self.pos < end {
                if self.at != Some((index, self.pos)) {
                    file.seek(SeekFrom::Start((self.pos - start).try_into().map_err(|_| io::Error::other("offset too large"))?))?;
                }
                let take = buf.len().min(end - self.pos);
                let n = file.read(&mut buf[..take])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "a piece of the archive ended early"));
                }
                self.pos += n;
                self.at = Some((index, self.pos));
                return Ok(n);
            }
            start = end;
        }
        Ok(0)
    }
}

impl Seek for Joined {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.len)?;
        self.pos.try_into().map_err(|_| io::Error::other("offset too large"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pieces_of_a_split_archive_read_as_one_file() {
        let dir = std::env::temp_dir().join(format!("bfe-volumes-{}-{}", std::process::id(), crate::archive::random_hex_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        let whole: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        for (n, chunk) in whole.chunks(4096).enumerate() {
            std::fs::write(dir.join(format!("pack.7z.{:03}", n + 1)), chunk).unwrap();
        }
        let second = dir.join("pack.7z.002");
        assert_eq!(first_piece(&second).unwrap(), dir.join("pack.7z.001"));
        let mut joined = Joined::open(&second).unwrap();
        assert!(joined.is_split());
        assert_eq!(joined.len(), whole.len());
        let mut read = Vec::new();
        joined.read_to_end(&mut read).unwrap();
        assert_eq!(read, whole);
        joined.seek(SeekFrom::Start(4090)).unwrap();
        let mut across = [0u8; 12];
        joined.read_exact(&mut across).unwrap();
        assert_eq!(across, whole[4090..4102]);
        assert!(joined.seek(SeekFrom::Current(-20_000)).is_err());

        assert_eq!(pieces(&dir.join("notes.txt")).unwrap(), None);
        assert_eq!(pieces(&dir.join("photo.2024.001")).unwrap(), None, "only archives are joined");
        std::fs::remove_file(dir.join("pack.7z.001")).unwrap();
        let refused = Joined::open(&second).err().unwrap();
        assert!(refused.contains("pack.7z.001") && refused.contains("one folder"), "{refused}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
