//! Optional retention for this server's recordings. Never prune the operator's
//! regular replay folder. Refuse to follow links in the managed directory.
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const ONE_FILE: u32 = 512 * 1024 * 1024;
const ARCHIVE: usize = 3 * 1024 * 1024 * 1024;
const KEEP: Duration = Duration::from_secs(30 * 86400);

pub fn prepare(root: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let dir = root.join("server-review");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(e) = builder.create(&dir) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::other("Invalid replay archive directory."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("Replay archive must be owner-only."));
        }
    }
    reserve(&dir, SystemTime::now(), ARCHIVE - ONE_FILE as usize)?;
    Ok(dir)
}

// Match exactly the recorder's timestamp, sanitized map and numeric suffix.
fn recording(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".bfereplay") else {
        return false;
    };
    let Some((time, rest)) = stem.split_once('-') else {
        return false;
    };
    let Some((whole, ms)) = time.split_once('.') else {
        return false;
    };
    let Some((map, number)) = rest.split_once('-') else {
        return false;
    };
    whole.len() >= 10
        && ms.len() == 3
        && map.len() <= 32
        && (1..=2).contains(&number.len())
        && [whole, ms, number]
            .iter()
            .all(|x| x.bytes().all(|b| b.is_ascii_digit()))
        && map.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn reserve(dir: &Path, now: SystemTime, mut remaining: usize) -> io::Result<()> {
    let mut completed = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        if !item.file_type()?.is_file() {
            continue;
        }
        let meta = item.metadata()?;
        let bytes = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        if !item.file_name().to_str().is_some_and(recording) {
            // Count unrelated files and interrupted writes against the budget
            // without removing either.
            remaining = remaining
                .checked_sub(bytes)
                .ok_or_else(|| io::Error::other("Replay archive full."))?;
            continue;
        }
        completed.push((meta.modified()?, item.path(), bytes));
    }
    completed.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
    for (when, path, bytes) in completed {
        if now.duration_since(when).unwrap_or_default() > KEEP || bytes > remaining {
            fs::remove_file(path)?;
        } else {
            remaining -= bytes;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_quota_and_expiry_leave_other_files_and_links_untouched() {
        let root = std::env::temp_dir().join(format!("review-quota-{}", std::process::id()));
        let dir = prepare(&root).unwrap();
        let outside = root.join("1700000000.000-yard-2.bfereplay");
        let other = dir.join("archive.bfereplay");
        let owned = dir.join("1700000000.000-yard-0.bfereplay");
        for file in [&outside, &other, &owned] {
            fs::write(file, b"12345").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, dir.join("1700000000.000-yard-3.bfereplay")).unwrap();
        reserve(&dir, SystemTime::now(), 9).unwrap();
        assert!(!owned.exists());
        fs::write(&owned, b"12345").unwrap();
        reserve(
            &dir,
            SystemTime::now() + KEEP + Duration::from_secs(10),
            100,
        )
        .unwrap();
        assert!(!owned.exists() && other.exists() && outside.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
