//! Content-addressed Zstandard blob installation (`updates/blobs/<aa>/<sha256>.zst`),
//! local tree deduplication (hardlinking on Linux when inside `root`, copying otherwise),
//! and atomic staging into `<root>/versions/<version>`.
//!
//! Mirrors the desktop host (`blobPathFor`, `placeFromLocal`,
//! `downloadToFile`, `installRelease`, `DEFAULT_CONCURRENCY`, `DEFAULT_BLOB_TIMEOUT_MS`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::launch::iso8601_now;
use crate::paths::{normalize_lexical, resolve_from};
use crate::update::feed::{
    decompress_zstd_stream, join_url, open_range, open_url_reader, validate_link_target,
    ManifestFileEntry, PlatformManifest, RANGE_PAST_END,
};
use crate::update::bundle::top_level_app;
use crate::update::signer::{check_bundle, Signer};
use crate::update::state::{
    versions_dir, InstallFileEntry, InstallRecord, INSTALL_RECORD,
};
use crate::update::tree::{
    index_tree, is_valid_sha256, safe_relative_path, sha256_file,
};
use crate::update::version::{is_newer, parse_version};

/// Default number of concurrent blob download workers (`6`).
///
/// Mirrors `DEFAULT_CONCURRENCY` in the desktop host.
pub const DEFAULT_CONCURRENCY: usize = 6;

/// How long a blob download may go without receiving a byte before it is opened again from
/// where it stopped, in milliseconds (`30_000`). A slow download that keeps moving never times
/// out (the released updater gave each blob 120 s in all, which a slow link could never meet).
pub const DEFAULT_BLOB_TIMEOUT_MS: u64 = 30 * 1000;

/// Resolves the relative blob path (`updates/blobs/<aa>/<sha256>.zst`) for `entry`.
///
/// Mirrors `blobPathFor` in the desktop host.
pub fn blob_path_for(entry: &ManifestFileEntry) -> Result<String, String> {
    if let Some(blob) = entry.blob.as_deref().filter(|b| !b.is_empty()) {
        if blob.starts_with('/') || blob.contains("..") || blob.contains(':') {
            return Err(format!("Unsafe blob path: {blob}"));
        }
        return Ok(blob.to_string());
    }
    if !is_valid_sha256(&entry.sha256) {
        return Err("Invalid blob hash".to_string());
    }
    Ok(format!(
        "updates/blobs/{}/{}.zst",
        &entry.sha256[..2],
        entry.sha256
    ))
}

fn apply_file_mode(path: &Path, mode: Option<u32>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bits = match mode {
            Some(m) if (m & 0o111) != 0 => 0o755,
            Some(m) if (m & 0o777) != 0 => m & 0o777,
            _ => 0o644,
        };
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(bits));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

/// Indexes local candidate files across `sources` (`[own_dir, bootstrap_dir, ...installed_versions]`).
fn local_files(
    sources: &[PathBuf],
    manifest_files: &[ManifestFileEntry],
) -> BTreeMap<String, PathBuf> {
    let mut by_hash = BTreeMap::new();
    let wanted: BTreeSet<&str> = manifest_files.iter().map(|f| f.sha256.as_str()).collect();
    let mut seen = BTreeSet::new();
    for dir in sources {
        if by_hash.len() == wanted.len() {
            break;
        }
        if !seen.insert(normalize_lexical(dir)) {
            continue;
        }
        let indexed = index_tree(dir);
        if !indexed.is_empty() {
            for (sha256, full) in indexed {
                if wanted.contains(sha256.as_str()) {
                    by_hash.entry(sha256).or_insert(full);
                }
            }
            continue;
        }
        for file in manifest_files {
            if by_hash.contains_key(&file.sha256) {
                continue;
            }
            let Some(rel) = safe_relative_path(&file.path) else {
                continue;
            };
            let candidate = resolve_from(dir, Path::new(&rel));
            if let Ok(meta) = fs::metadata(&candidate) {
                if meta.is_file() && meta.len() == file.size {
                    if let Ok((digest, size)) = sha256_file(&candidate) {
                        if size == file.size && digest == file.sha256 {
                            by_hash.insert(file.sha256.clone(), candidate);
                        }
                    }
                }
            }
        }
    }
    by_hash
}

// On macOS defer the drive-wide cache flush until the complete tree is ready to publish.
fn sync_staged(file: &File) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    return super::bundle::sync_handle(file, false);
    #[cfg(not(target_os = "macos"))]
    file.sync_all()
}

fn sync_file(path: &Path) -> std::io::Result<()> {
    // Windows FlushFileBuffers (sync_all) requires write access; File::open is read-only there.
    #[cfg(windows)]
    {
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                // On Windows this only clears FILE_ATTRIBUTE_READONLY (not Unix world-writable mode bits).
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
        }
        File::options().write(true).open(path)?.sync_all()
    }
    #[cfg(not(windows))]
    {
        sync_staged(&File::open(path)?)
    }
}

/// Whether `source` is a file of the update root, which holds the staging folder as well.
fn inside_root(source: &Path, norm_root: &Path) -> bool {
    let source = normalize_lexical(source);
    source != norm_root && source.starts_with(norm_root)
}

/// Whether a file of the update root is placed in the staging folder without taking space:
/// Linux links it, unless the file system has no hard links (exFAT, some network drives), which
/// is tried here with the lock file. macOS copies it as a clone that shares its blocks, on the
/// APFS volume every start disk is. Windows writes a full copy.
fn reuse_is_free(lock_path: &Path, parts_dir: &Path) -> bool {
    if !cfg!(target_os = "linux") {
        return cfg!(target_os = "macos");
    }
    // Named like the other temporary files here, so a killed attempt's is removed by the next.
    let probe = parts_dir.join("out-link.tmp");
    let _ = fs::remove_file(&probe);
    let linked = fs::hard_link(lock_path, &probe).is_ok();
    let _ = fs::remove_file(&probe);
    linked
}

/// Places a file at `dest` from an existing local installation file `source`.
pub fn place_from_local(
    source: &Path,
    dest: &Path,
    mode: Option<u32>,
    root: &Path,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(dest);

    if cfg!(target_os = "linux")
        && inside_root(source, &normalize_lexical(root))
        && fs::hard_link(source, dest).is_ok()
    {
        return Ok(());
    }

    fs::copy(source, dest).map_err(|e| e.to_string())?;
    clear_quarantine(dest);
    apply_file_mode(dest, mode);
    sync_file(dest).map_err(|e| e.to_string())?;
    Ok(())
}

/// macOS marks every file of a downloaded app as quarantined, and a copy made by the system
/// carries the mark along. A file reused from the installed app must not bring it into the new
/// version: Gatekeeper would then question programs the player already accepted.
pub(crate) fn clear_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
            // SAFETY: both pointers are valid NUL-terminated strings for the duration of the call.
            unsafe {
                libc::removexattr(c_path.as_ptr(), c"com.apple.quarantine".as_ptr(), libc::XATTR_NOFOLLOW);
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}

/// Streams a Zstandard-compressed blob from `url`, decompresses it on the fly while
/// computing its SHA-256 and enforcing `expected_size`, and atomically renames the
/// verified file into `dest`.
///
/// Mirrors `downloadToFile` in the desktop host.
pub fn download_to_file(
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    expected_size: u64,
    mode: Option<u32>,
    timeout_ms: u64,
) -> Result<(), String> {
    let entry = ManifestFileEntry { path: String::new(), sha256: expected_sha256.into(), size: expected_size,
        mode, blob: None, compressed_size: None };
    install_blob(open_url_reader(url, timeout_ms)?, dest, &entry)
}

fn install_blob(reader: impl Read, dest: &Path, entry: &ManifestFileEntry) -> Result<(), String> {
    install_blob_in_dir(reader, dest, None, entry)
}

fn install_blob_in_dir(
    reader: impl Read,
    dest: &Path,
    temp_dir: Option<&Path>,
    entry: &ManifestFileEntry,
) -> Result<(), String> {
    let expected_size = entry.size;
    // Older manifests omit the compressed size. Allow block overhead for incompressible files.
    let limit = entry.compressed_size.unwrap_or_else(|| expected_size.saturating_add(expected_size / 128).saturating_add(65536));
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut nonce = [0u8; 4];
    let _ = getrandom::getrandom(&mut nonce);
    let hex_nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let temp = match temp_dir {
        Some(dir) => {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            dir.join(format!("out-{}-{hex_nonce}.tmp", std::process::id()))
        }
        None => {
            let temp_name = format!(
                "{}.part-{}-{}",
                dest.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("blob"),
                std::process::id(),
                hex_nonce
            );
            dest.with_file_name(temp_name)
        }
    };
    let _ = fs::remove_file(&temp);

    let result: Result<(), String> = (|| {
        let mut input = reader.take(limit.saturating_add(1));
        let file = File::create(&temp).map_err(|e| e.to_string())?;
        let mut hashing_writer = HashingFileWriter {
            file,
            hasher: Sha256::new(),
        };

        let written = decompress_zstd_stream(
            &mut input,
            &mut hashing_writer,
            expected_size,
            "Blob exceeded declared size",
        )?;
        if input.limit() == 0 || entry.compressed_size.is_some() && input.limit() != 1 {
            return Err("Compressed blob size does not match the release".into());
        }
        hashing_writer
            .file
            .flush()
            .map_err(|e| format!("Failed to flush blob {}: {e}", dest.display()))?;
        // On the disk before its name appears: a power cut never leaves a named file whose
        // bytes were not written.
        sync_staged(&hashing_writer.file)
            .map_err(|e| format!("Failed to write blob {} to the disk: {e}", dest.display()))?;
        drop(hashing_writer.file);

        if written != expected_size {
            return Err(format!(
                "Size mismatch for {}: expected {expected_size}, got {written}",
                dest.display()
            ));
        }
        let digest = hashing_writer.hasher.finalize();
        let actual_sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if actual_sha256 != entry.sha256.to_ascii_lowercase() {
            return Err(format!("SHA-256 mismatch for {}", dest.display()));
        }

        apply_file_mode(&temp, entry.mode);
        fs::rename(&temp, dest).map_err(|e| e.to_string())?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

struct HashingFileWriter {
    file: File,
    hasher: Sha256,
}

impl Write for HashingFileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.file.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// Progress snapshot reported during [`install_release`].
///
/// Mirrors the object passed to `onProgress` in the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallProgress {
    /// Target release version being installed.
    pub version: String,
    /// Number of files completed so far.
    pub completed: usize,
    /// Total number of files in the manifest.
    pub total: usize,
    /// Number of files reused from local installation trees.
    pub reused: usize,
    /// Number of files downloaded from content-addressed blobs.
    pub downloaded: usize,
}

/// Live counters of one installation, read by the menus while it runs (`update/service.rs`).
/// Bytes are counted in 32 bits: a release's download is a few hundred megabytes at most.
#[derive(Debug, Default)]
pub struct Meter {
    /// Compressed bytes this installation fetches, including what an earlier attempt kept.
    pub total: AtomicU32,
    /// Compressed bytes on the disk so far.
    pub done: AtomicU32,
    /// Files in the release.
    pub files: AtomicUsize,
    /// Files in place.
    pub placed: AtomicUsize,
    /// Set once every file is in place, while the version is checked and written down.
    pub finishing: AtomicBool,
}

/// Options for [`install_release`].
///
/// Mirrors the parameter object of `installRelease` in the desktop host.
#[derive(Debug, Clone)]
pub struct InstallReleaseOptions {
    /// Update root directory (`<root>/versions` and `<root>/staging` live beneath `root`).
    pub root: PathBuf,
    /// Verified platform manifest for the target release.
    pub manifest: PlatformManifest,
    /// Base URL of the update server (`https://get.battlefronteternal.com/downloads/` or test HTTP server).
    pub base_url: String,
    /// Existing local directories (`[own_dir, bootstrap_dir, ...installed_versions]`) to index for file reuse.
    pub local_trees: Vec<PathBuf>,
    /// Maximum concurrent blob downloads (`DEFAULT_CONCURRENCY`).
    pub concurrency: usize,
    /// How long a download may go without receiving a byte before it is tried again, in
    /// milliseconds (`DEFAULT_BLOB_TIMEOUT_MS`). A slow download that keeps moving never times out.
    pub timeout_ms: u64,
    /// macOS: who has to have signed the app bundle of this release
    /// (`update/signer.rs`). [`Signer::Anyone`] on the other systems.
    pub signer: Signer,
    /// Live counters for whoever shows the installation; `None` when nobody does.
    pub meter: Option<Arc<Meter>>,
    /// Set to stop the installation. What it fetched so far is kept for the next attempt.
    pub cancel: Option<Arc<AtomicBool>>,
}

/// [`InstallOutcome::reason`] of a release that was fetched whole and then not installed
/// because its app bundle is not signed by [`InstallReleaseOptions::signer`].
pub const REFUSED: &str = "refused";

/// The error of an installation another copy of the game on this computer is already making.
pub const BUSY: &str = "another copy of Battlefront Eternal is installing this update";

/// The error of an installation stopped through [`InstallReleaseOptions::cancel`].
pub const CANCELLED: &str = "the update was stopped";

/// The start of the error of an installation that does not fit on the disk.
pub const NO_SPACE: &str = "not enough free disk space";

/// Free space left over beside an installation, so that it never fills a disk to the last byte.
const SPACE_MARGIN: u32 = 64 * 1024 * 1024;

/// A size the manifest or the file system gives, in the 32 bits the installation counts in.
fn bytes32<N: TryInto<u32>>(size: N) -> u32 {
    size.try_into().unwrap_or(u32::MAX)
}

/// Outcome returned by [`install_release`].
///
/// Mirrors the return value of `installRelease` in the desktop host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    /// True if the version was newly installed; false if already present or refused.
    pub installed: bool,
    /// Status code: `"installed"`, `"already-installed"` or [`REFUSED`].
    pub reason: String,
    /// Why, for a refused release.
    pub detail: Option<String>,
    /// Path to `<root>/versions/<version>`.
    pub dir: PathBuf,
    /// Number of files reused from local trees.
    pub reused: usize,
    /// Number of files downloaded from remote `.zst` blobs.
    pub downloaded: usize,
}

/// The folder name of the one app bundle `manifest` consists of: its program is
/// `<Name>.app/Contents/MacOS/<program>` and every file, link and folder it lists is inside
/// `<Name>.app`. An error says what is not.
fn release_app(manifest: &PlatformManifest, exe_rel: &str) -> Result<String, String> {
    let app = top_level_app(Path::new(exe_rel))
        .and_then(|app| app.to_str())
        .ok_or_else(|| format!("its program {exe_rel} is not directly in the MacOS folder of the release's own app bundle"))?;
    let listed = manifest
        .files
        .iter()
        .map(|file| &file.path)
        .chain(manifest.links.iter().map(|link| &link.path))
        .chain(manifest.dirs.iter());
    for path in listed {
        let inside = safe_relative_path(path).is_some_and(|rel| {
            let rel = Path::new(&rel);
            rel.starts_with(app) && rel != Path::new(app)
        });
        if !inside {
            return Err(format!("it holds {path}, which is not inside its app bundle {app}"));
        }
    }
    Ok(app.to_string())
}

/// Writes a folder's own entries (the names in it) to the disk. Unix only: elsewhere the file
/// system keeps its folders on its own.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(folder) = File::open(dir) {
            let _ = sync_staged(&folder);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// [`sync_dir`] for `dir` and every folder below it (links are not followed).
fn sync_dirs_below(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                sync_dirs_below(&entry.path());
            }
        }
    }
    sync_dir(dir);
}

/// Releases the staging lock explicitly on drop so a concurrently forked child process
/// (between `fork` and `exec`) cannot keep the file lock held after the call returns.
struct StagingLock(File);

impl Drop for StagingLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Matches the staging folder naming used by Preview 395 and earlier (`<version>-<pid>`),
/// returning the `<version>` part when the suffix is a decimal process id.
fn legacy_staging_version(name: &str) -> Option<&str> {
    let (ver, pid) = name.rsplit_once('-')?;
    if !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && parse_version(ver).is_some() {
        Some(ver)
    } else {
        None
    }
}

/// Removes what earlier installations left in `staging` that nobody works on: the folders of
/// other versions whose lock no copy of the game holds, and folders without a lock (those of
/// released builds, `<version>-<process>`) that are older than `keep` or untouched for an hour.
fn clean_staging(staging_root: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(staging_root) else {
        return;
    };
    let names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .collect();
    for name in &names {
        let base = name
            .strip_suffix(".lock")
            .or_else(|| name.strip_suffix(".parts"))
            .unwrap_or(name);
        if base == keep {
            continue;
        }
        let lock_path = staging_root.join(format!("{base}.lock"));
        if lock_path.exists() {
            if name.ends_with(".lock") {
                let free = File::options()
                    .write(true)
                    .open(&lock_path)
                    .is_ok_and(|file| {
                        if file.try_lock().is_ok() {
                            let _ = file.unlock();
                            true
                        } else {
                            false
                        }
                    });
                if free {
                    let _ = fs::remove_dir_all(staging_root.join(base));
                    let _ = fs::remove_dir_all(staging_root.join(format!("{base}.parts")));
                    let _ = fs::remove_file(&lock_path);
                }
            }
            continue;
        }
        let path = staging_root.join(name);
        let legacy_older = legacy_staging_version(name).is_some_and(|ver| is_newer(keep, ver));
        let idle = fs::symlink_metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if legacy_older || idle {
            let _ = fs::remove_dir_all(&path);
            let _ = fs::remove_file(&path);
        }
    }
}

/// Removes leftover staging entries after `settled_version` has settled healthy:
/// unlocked staging folders for `settled_version` or older (keeping newer resumable partial
/// downloads intact) and legacy unlocked `<version>-<pid>` folders left by Preview 395 and
/// earlier when their version is `settled_version` or older (or untouched for an hour).
pub(crate) fn clean_staging_on_settle(root: &Path, settled_version: &str) -> Vec<String> {
    let staging_root = root.join("staging");
    let Ok(entries) = fs::read_dir(&staging_root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    let mut removed = Vec::new();
    for name in &names {
        let base = name
            .strip_suffix(".lock")
            .or_else(|| name.strip_suffix(".parts"))
            .unwrap_or(name);
        let lock_path = staging_root.join(format!("{base}.lock"));
        if lock_path.exists() {
            if name.ends_with(".lock") && !is_newer(base, settled_version) {
                let free = File::options()
                    .write(true)
                    .open(&lock_path)
                    .is_ok_and(|file| {
                        if file.try_lock().is_ok() {
                            let _ = file.unlock();
                            true
                        } else {
                            false
                        }
                    });
                if free {
                    let _ = fs::remove_dir_all(staging_root.join(base));
                    let _ = fs::remove_dir_all(staging_root.join(format!("{base}.parts")));
                    let _ = fs::remove_file(&lock_path);
                    removed.push(base.to_string());
                }
            }
            continue;
        }
        let path = staging_root.join(name);
        let legacy_superseded =
            legacy_staging_version(name).is_some_and(|ver| !is_newer(ver, settled_version));
        let idle = fs::symlink_metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if legacy_superseded || idle {
            let deleted = fs::remove_dir_all(&path).is_ok() || fs::remove_file(&path).is_ok();
            if deleted {
                removed.push(name.clone());
            }
        }
    }
    let _ = fs::remove_dir(&staging_root);
    removed
}

/// Sleeps `pause`, or less when the installation is stopped meanwhile.
fn pause_unless_cancelled(pause: Duration, cancel: &AtomicBool) -> Result<(), String> {
    let until = Instant::now() + pause;
    while Instant::now() < until {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.to_string());
        }
        thread::sleep(Duration::from_millis(50).min(until.saturating_duration_since(Instant::now())));
    }
    Ok(())
}

/// Fetches a blob's compressed bytes into `part`, going on from what an earlier attempt left
/// there. `counted` is how much of `part` is counted in `meter` already; it is kept up to date
/// as bytes arrive or are thrown away. A download that stalls or drops is opened again from
/// where it stopped; three attempts in a row that bring nothing give up with the last error.
fn fetch_part(
    url: &str,
    part: &Path,
    entry: &ManifestFileEntry,
    meter: &Meter,
    counted: &mut u32,
    cancel: &AtomicBool,
    opts: &InstallReleaseOptions,
) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let expected = entry.compressed_size.map(bytes32);
    let stall_ms = bytes32(opts.timeout_ms);
    let mut idle_attempts = 0u32;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(CANCELLED.to_string());
        }
        let mut have = fs::metadata(part).map(|meta| bytes32(meta.len())).unwrap_or(0);
        if let Some(want) = expected {
            if have == want {
                // Complete already (an earlier attempt fetched it all); its hash is checked next.
                meter.done.fetch_add(want - (*counted).min(want), Ordering::SeqCst);
                *counted = want;
                return Ok(());
            }
            if have > want {
                let _ = fs::remove_file(part);
                meter.done.fetch_sub(*counted, Ordering::SeqCst);
                *counted = 0;
                have = 0;
            }
        }
        let before = have;
        let attempt: Result<bool, String> = (|| {
            let reply = match open_range(url, have, stall_ms) {
                // The part already holds the whole file (the size is checked below by the hash).
                Err(error) if error == RANGE_PAST_END => return Ok(expected.is_none() && have > 0),
                Err(error) => return Err(error),
                Ok(reply) => reply,
            };
            let mut file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(part)
                .map_err(|e| e.to_string())?;
            if !reply.from_offset && have > 0 {
                // The server ignored the offset and sends the file from its start.
                file.set_len(0).map_err(|e| e.to_string())?;
                meter.done.fetch_sub(*counted, Ordering::SeqCst);
                *counted = 0;
                have = 0;
            }
            file.seek(SeekFrom::Start(have.into())).map_err(|e| e.to_string())?;
            let want = expected.or(reply.total);
            let mut body = reply.body;
            let mut buffer = vec![0u8; 64 * 1024];
            loop {
                if cancel.load(Ordering::SeqCst) {
                    let _ = sync_staged(&file);
                    return Err(CANCELLED.to_string());
                }
                let n = match body.read(&mut buffer) {
                    Ok(n) => n,
                    Err(error) => {
                        let _ = sync_staged(&file);
                        return Err(format!("download interrupted: {error}"));
                    }
                };
                if n == 0 {
                    break;
                }
                let n32 = bytes32(n);
                if want.is_some_and(|want| have.saturating_add(n32) > want) {
                    let _ = file.set_len(0);
                    meter.done.fetch_sub(*counted, Ordering::SeqCst);
                    *counted = 0;
                    return Err("the download is longer than the release says".to_string());
                }
                file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
                have = have.saturating_add(n32);
                *counted = counted.saturating_add(n32);
                meter.done.fetch_add(n32, Ordering::SeqCst);
            }
            sync_staged(&file).map_err(|e| e.to_string())?;
            match want {
                Some(want) if have != want => Err(format!("the download ended early ({have} of {want} bytes)")),
                _ => Ok(true),
            }
        })();
        let last_error = match attempt {
            Ok(true) => return Ok(()),
            Ok(false) => "the download site sent nothing".to_string(),
            Err(error) if error == CANCELLED => return Err(error),
            Err(error) => error,
        };
        let now = fs::metadata(part).map(|meta| bytes32(meta.len())).unwrap_or(0);
        if now > before {
            idle_attempts = 0;
        } else {
            idle_attempts += 1;
            if idle_attempts >= 3 {
                return Err(last_error);
            }
        }
        // A short pause before going on, longer each time nothing arrived.
        pause_unless_cancelled(Duration::from_millis(500) * 4u32.pow(idle_attempts), cancel)?;
    }
}

/// One file of the plan of [`install_release`].
struct Step {
    /// Index into the manifest's files.
    index: usize,
    /// Where the file goes in the staging folder.
    dest: PathBuf,
    /// The staging folder holds a file of the right size from an earlier attempt (its hash is
    /// checked before it is kept).
    kept: bool,
    /// A local file with the same contents, for a file that is reused.
    source: Option<PathBuf>,
    /// Where the compressed bytes of a downloaded file are collected.
    part: PathBuf,
    /// Bytes of `part` counted in the meter when the plan was made.
    counted: u32,
}

/// Places one file of the plan: keeps a checked file of an earlier attempt, reuses a local
/// copy, or downloads it. Returns whether the file was downloaded (rather than reused).
fn place_step(step: &Step, opts: &InstallReleaseOptions, meter: &Meter, cancel: &AtomicBool) -> Result<bool, String> {
    let entry = &opts.manifest.files[step.index];
    if step.kept {
        if sha256_file(&step.dest).is_ok_and(|(hash, size)| hash == entry.sha256 && size == entry.size) {
            let _ = fs::remove_file(&step.part);
            return Ok(step.source.is_none());
        }
        let _ = fs::remove_file(&step.dest);
        if step.source.is_none() {
            // The plan counted it as fetched; it is fetched again.
            meter.done.fetch_sub(bytes32(entry.compressed_size.unwrap_or(entry.size)), Ordering::SeqCst);
        }
    }
    if let Some(source) = &step.source {
        if place_from_local(source, &step.dest, entry.mode, &opts.root).is_ok() {
            // A copy from outside `root` (the installed package, an AppImage's folder) is checked
            // in case the file changed after its tree record was written.
            let inside = normalize_lexical(source).starts_with(normalize_lexical(&opts.root));
            if inside || sha256_file(&step.dest).is_ok_and(|(hash, size)| hash == entry.sha256 && size == entry.size) {
                return Ok(false);
            }
        }
        let _ = fs::remove_file(&step.dest);
    }
    let url = join_url(&opts.base_url, &blob_path_for(entry)?)?;
    let mut counted = step.counted;
    // A blob whose contents do not match (a damaged part, a bad copy on the way) is thrown away
    // and fetched once more from its first byte.
    for attempt in 0..2 {
        fetch_part(&url, &step.part, entry, meter, &mut counted, cancel, opts)?;
        let opened = File::open(&step.part).map_err(|e| e.to_string())?;
        match install_blob_in_dir(opened, &step.dest, step.part.parent(), entry) {
            Ok(()) => {
                let _ = fs::remove_file(&step.part);
                return Ok(true);
            }
            Err(error) => {
                let _ = fs::remove_file(&step.part);
                meter.done.fetch_sub(counted, Ordering::SeqCst);
                counted = 0;
                if attempt == 1 {
                    return Err(error);
                }
            }
        }
    }
    Err("unreachable".to_string())
}

/// Installs a verified [`PlatformManifest`] into `<root>/versions/<version>`.
///
/// The files are gathered in `staging/<version>`, which one copy of the game works on at a time
/// (`staging/<version>.lock`; another gets [`BUSY`]). An attempt that stops (an error, a lost
/// connection, [`InstallReleaseOptions::cancel`], the program ending, a power cut) leaves what
/// it gathered there, and the next attempt keeps every file whose hash checks and goes on with
/// partly downloaded blobs from where they stopped. Everything is written to the disk before
/// the staging folder becomes the version folder in one rename, so a version folder is
/// complete or does not exist.
pub fn install_release<F>(
    opts: &InstallReleaseOptions,
    mut on_progress: Option<F>,
) -> Result<InstallOutcome, String>
where
    F: FnMut(InstallProgress),
{
    if opts.root.as_os_str().is_empty() {
        return Err("Update root is not configured".to_string());
    }
    if parse_version(&opts.manifest.version).is_none() {
        return Err("Invalid update version".to_string());
    }
    let exe_rel = safe_relative_path(&opts.manifest.executable)
        .ok_or_else(|| "Invalid update executable".to_string())?;
    let version = opts.manifest.version.clone();

    let final_dir = versions_dir(&opts.root).join(&version);
    // macOS, for an app that states who signs its updates: the release has to be one app
    // bundle and nothing beside it, with its program directly in that bundle, so that the
    // check of the bundle's signature further down is a check of everything the release
    // holds. Anything else is refused before a single file is fetched.
    let signed_app = match &opts.signer {
        Signer::Anyone => None,
        Signer::Requirement(_) => match release_app(&opts.manifest, &exe_rel) {
            Ok(app) => Some(app),
            Err(why) => {
                return Ok(InstallOutcome {
                    installed: false,
                    reason: REFUSED.to_string(),
                    detail: Some(why),
                    dir: final_dir,
                    reused: 0,
                    downloaded: 0,
                })
            }
        },
    };
    let already = |dir: PathBuf| InstallOutcome {
        installed: false,
        reason: "already-installed".to_string(),
        detail: None,
        dir,
        reused: 0,
        downloaded: 0,
    };
    if final_dir.join(INSTALL_RECORD).exists() {
        return Ok(already(final_dir));
    }

    let meter = opts.meter.clone().unwrap_or_default();
    let cancel = opts.cancel.clone().unwrap_or_default();
    let staging_root = opts.root.join("staging");
    fs::create_dir_all(&staging_root).map_err(|e| e.to_string())?;
    // One installation of a version at a time, across every copy of the game on this computer.
    let lock_path = staging_root.join(format!("{version}.lock"));
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| e.to_string())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err(BUSY.to_string()),
        Err(std::fs::TryLockError::Error(error)) => return Err(error.to_string()),
    }
    let mut lock = Some(StagingLock(lock));
    // Another copy may have finished it while this one read the feed.
    if final_dir.join(INSTALL_RECORD).exists() {
        lock.take();
        let _ = fs::remove_file(&lock_path);
        return Ok(already(final_dir));
    }
    clean_staging(&staging_root, &version);
    let stage_dir = staging_root.join(&version);
    let parts_dir = staging_root.join(format!("{version}.parts"));
    let mut discard = || {
        let _ = fs::remove_dir_all(&stage_dir);
        let _ = fs::remove_dir_all(&parts_dir);
        lock.take();
        let _ = fs::remove_file(&lock_path);
    };
    fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&parts_dir).map_err(|e| e.to_string())?;
    // Clear any temporary decompression files left by a killed attempt while keeping partial `.zst` downloads.
    if let Ok(entries) = fs::read_dir(&parts_dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("out-") && name.ends_with(".tmp"))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    let norm_stage = normalize_lexical(&stage_dir);
    for dir_entry in &opts.manifest.dirs {
        let Some(rel) = safe_relative_path(dir_entry) else {
            discard();
            return Err(format!("Unsafe directory in update manifest: {dir_entry}"));
        };
        let dest = resolve_from(&norm_stage, Path::new(&rel));
        if !dest.starts_with(&norm_stage) {
            discard();
            return Err(format!("Unsafe directory destination: {rel}"));
        }
        fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    }

    // The plan: for every file, what is already there, what a local copy gives and what has to
    // come over the network.
    let files = &opts.manifest.files;
    let local_index = local_files(&opts.local_trees, files);
    let norm_root = normalize_lexical(&opts.root);
    let (mut fetches, mut locals) = (Vec::new(), Vec::new());
    // A blob two files share (the server program and its copy for older server setups) is
    // fetched once; the second file is made from the first afterwards.
    let mut first_fetch: BTreeMap<String, (PathBuf, Option<u32>)> = BTreeMap::new();
    let mut twins: Vec<(usize, PathBuf, PathBuf, bool)> = Vec::new();
    let free_reuse = reuse_is_free(&lock_path, &parts_dir);
    // Counted in the manifest's own size type; only the progress meter is 32-bit.
    let mut needed = SPACE_MARGIN.into();
    let (mut fetch_total, mut fetch_have) = (0u32, 0u32);
    for (index, entry) in files.iter().enumerate() {
        let Some(rel) = safe_relative_path(&entry.path) else {
            discard();
            return Err(format!("Unsafe path in update manifest: {}", entry.path));
        };
        let dest = resolve_from(&norm_stage, Path::new(&rel));
        if !dest.starts_with(&norm_stage) || dest == norm_stage {
            discard();
            return Err(format!("Unsafe destination path: {rel}"));
        }
        if !is_valid_sha256(&entry.sha256) {
            discard();
            return Err(format!("Invalid hash in update manifest: {}", entry.path));
        }
        let kept = fs::symlink_metadata(&dest).is_ok_and(|meta| meta.is_file() && meta.len() == entry.size);
        let part = parts_dir.join(format!("{}.zst", entry.sha256.to_ascii_lowercase()));
        let source = local_index.get(&entry.sha256).cloned();
        let mut step = Step { index, dest, kept, source, part, counted: 0 };
        match &step.source {
            Some(source) => {
                if !kept && !(free_reuse && inside_root(source, &norm_root)) {
                    needed = entry.size.saturating_add(needed);
                }
                locals.push(step);
            }
            None if first_fetch.contains_key(&entry.sha256) => {
                let (from, mode) = &first_fetch[&entry.sha256];
                let same_mode = *mode == entry.mode;
                if !kept && !(same_mode && free_reuse) {
                    needed = needed.saturating_add(entry.size);
                }
                twins.push((index, step.dest, from.clone(), same_mode));
            }
            None => {
                first_fetch.insert(entry.sha256.clone(), (step.dest.clone(), entry.mode));
                let compressed = entry.compressed_size.unwrap_or(entry.size);
                fetch_total = fetch_total.saturating_add(bytes32(compressed));
                if kept {
                    fetch_have = fetch_have.saturating_add(bytes32(compressed));
                } else {
                    let part_len = fs::metadata(&step.part).map(|meta| meta.len()).unwrap_or(0).min(compressed);
                    step.counted = bytes32(part_len);
                    fetch_have = fetch_have.saturating_add(step.counted);
                    needed = needed.saturating_add(entry.size).saturating_add(compressed - part_len);
                }
                fetches.push(step);
            }
        }
    }
    meter.files.store(files.len(), Ordering::SeqCst);
    meter.placed.store(0, Ordering::SeqCst);
    meter.total.store(fetch_total, Ordering::SeqCst);
    meter.done.store(fetch_have, Ordering::SeqCst);
    meter.finishing.store(false, Ordering::SeqCst);

    // A full disk is said in one line before anything is written.
    if let Ok(free) = fs4::available_space(&staging_root) {
        if free < needed {
            return Err(format!(
                "{NO_SPACE}: the update needs {} MB free in {}, and there are {} MB",
                needed.div_ceil(1024 * 1024),
                opts.root.display(),
                free.div_ceil(1024 * 1024)
            ));
        }
    }

    // The largest downloads start first: they decide how long the whole takes.
    fetches.sort_by_key(|step| std::cmp::Reverse(bytes32(files[step.index].compressed_size.unwrap_or(files[step.index].size))));
    let next_fetch = AtomicUsize::new(0);
    let next_local = AtomicUsize::new(0);
    let reused_count = AtomicUsize::new(0);
    let downloaded_count = AtomicUsize::new(0);
    let first_error: Mutex<Option<String>> = Mutex::new(None);
    let net_workers = opts.concurrency.clamp(1, 32).min(fetches.len().max(1));
    let disk_workers = 2usize.min(locals.len().max(1));
    let failed = || first_error.lock().map(|g| g.is_some()).unwrap_or(true);
    let work = |step: &Step| {
        match place_step(step, opts, &meter, &cancel) {
            Ok(true) => {
                downloaded_count.fetch_add(1, Ordering::SeqCst);
            }
            Ok(false) => {
                reused_count.fetch_add(1, Ordering::SeqCst);
            }
            Err(error) => {
                if let Ok(mut guard) = first_error.lock() {
                    guard.get_or_insert(error);
                }
                return false;
            }
        }
        meter.placed.fetch_add(1, Ordering::SeqCst);
        true
    };
    thread::scope(|scope| {
        for _ in 0..net_workers {
            // Downloads first; a worker with no download left helps with the local files.
            scope.spawn(|| loop {
                if failed() {
                    break;
                }
                let i = next_fetch.fetch_add(1, Ordering::SeqCst);
                let step = match fetches.get(i) {
                    Some(step) => step,
                    None => match locals.get(next_local.fetch_add(1, Ordering::SeqCst)) {
                        Some(step) => step,
                        None => break,
                    },
                };
                if !work(step) {
                    break;
                }
            });
        }
        for _ in 0..disk_workers {
            scope.spawn(|| loop {
                if failed() {
                    break;
                }
                let Some(step) = locals.get(next_local.fetch_add(1, Ordering::SeqCst)) else {
                    break;
                };
                if !work(step) {
                    break;
                }
            });
        }
    });
    if let Some(error) = first_error.lock().ok().and_then(|mut g| g.take()) {
        // What was gathered stays for the next attempt.
        return Err(error);
    }
    for (index, dest, from, same_mode) in &twins {
        let entry = &files[*index];
        let kept = sha256_file(dest).is_ok_and(|(hash, size)| hash == entry.sha256 && size == entry.size);
        if !kept {
            let _ = fs::remove_file(dest);
            if *same_mode {
                place_from_local(from, dest, entry.mode, &opts.root)?;
            } else {
                // A link would share the first file's mode: a copy gets its own.
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::copy(from, dest).map_err(|e| e.to_string())?;
                apply_file_mode(dest, entry.mode);
                sync_file(dest).map_err(|e| e.to_string())?;
            }
        }
        reused_count.fetch_add(1, Ordering::SeqCst);
        meter.placed.fetch_add(1, Ordering::SeqCst);
    }
    meter.finishing.store(true, Ordering::SeqCst);

    for link in &opts.manifest.links {
        let Some(rel) = safe_relative_path(&link.path) else {
            discard();
            return Err(format!("Unsafe link path in update manifest: {}", link.path));
        };
        if validate_link_target(&rel, &link.target).is_none() {
            discard();
            return Err(format!("Unsafe link target in update manifest: {}", link.path));
        }
        let dest = resolve_from(&norm_stage, Path::new(&rel));
        if !dest.starts_with(&norm_stage) || dest == norm_stage {
            discard();
            return Err(format!("Unsafe link destination: {rel}"));
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let _ = fs::remove_file(&dest);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&link.target, &dest)
                .map_err(|err| format!("Failed to create symlink {}: {err}", link.path))?;
        }
        #[cfg(not(unix))]
        {
            let target_path = dest.parent().unwrap_or(&stage_dir).join(&link.target);
            if target_path.exists() {
                let _ = fs::copy(&target_path, &dest);
            }
        }
    }

    let reused = reused_count.load(Ordering::SeqCst);
    let downloaded = downloaded_count.load(Ordering::SeqCst);
    if let Some(cb) = &mut on_progress {
        cb(InstallProgress {
            version: version.clone(),
            completed: files.len(),
            total: files.len(),
            reused,
            downloaded,
        });
    }

    let exe_path = stage_dir.join(&exe_rel);
    if !exe_path.exists() {
        discard();
        return Err(format!(
            "Installed update is missing executable: {}",
            opts.manifest.executable
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755));
    }

    // macOS: the build is here as the app's own developer sealed it, or it is no update of
    // this app. Checked before the record below makes the folder an installed version, so
    // nothing ever starts a build that was not checked.
    if let Some(app) = &signed_app {
        if let Err(why) = check_bundle(&stage_dir.join(app), &opts.signer) {
            discard();
            return Ok(InstallOutcome {
                installed: false,
                reason: REFUSED.to_string(),
                detail: Some(why),
                dir: final_dir,
                reused,
                downloaded,
            });
        }
    }

    let record = InstallRecord {
        version: version.clone(),
        release_id: opts.manifest.release_id.clone(),
        revision: opts.manifest.revision.clone(),
        platform: Some(opts.manifest.platform.clone()),
        executable: exe_rel,
        files: files
            .iter()
            .filter_map(|f| {
                let rel = safe_relative_path(&f.path)?;
                Some(InstallFileEntry {
                    path: rel,
                    size: f.size,
                    sha256: f.sha256.clone(),
                    mode: f.mode,
                })
            })
            .collect(),
        installed_at: Some(iso8601_now()),
    };
    let mut record_bytes = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
    record_bytes.push(b'\n');
    let mut record_file = File::create(stage_dir.join(INSTALL_RECORD)).map_err(|e| e.to_string())?;
    record_file.write_all(&record_bytes).map_err(|e| e.to_string())?;
    #[cfg(not(target_os = "macos"))]
    record_file.sync_all().map_err(|e| e.to_string())?;
    // Every name in the staging folder is on the disk before the folder gets its final name.
    sync_dirs_below(&stage_dir);
    // One F_FULLFSYNC on a regular file after all staged data and directory fsyncs.
    // Fall back to fsync only on volumes that reject the stronger request as unsupported.
    #[cfg(target_os = "macos")]
    super::bundle::sync_handle(&record_file, true).map_err(|e| e.to_string())?;
    drop(record_file);

    let versions = versions_dir(&opts.root);
    fs::create_dir_all(&versions).map_err(|e| e.to_string())?;
    if final_dir.exists() && !final_dir.join(INSTALL_RECORD).exists() {
        let _ = fs::remove_dir_all(&final_dir);
    }
    if let Err(err) = fs::rename(&stage_dir, &final_dir) {
        if final_dir.join(INSTALL_RECORD).exists() {
            discard();
            return Ok(already(final_dir));
        }
        return Err(err.to_string());
    }
    sync_dir(&versions);
    let _ = fs::remove_dir_all(&parts_dir);
    lock.take();
    let _ = fs::remove_file(&lock_path);

    Ok(InstallOutcome {
        installed: true,
        reason: "installed".to_string(),
        detail: None,
        dir: final_dir,
        reused,
        downloaded,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::feed::encode_zstd_store_frame;
    use crate::update::tree::sha256_bytes;
    use std::io::BufRead;
    use std::net::TcpListener;

    fn temp_dir(label: &str) -> PathBuf {
        let mut nonce = [0u8; 6];
        let _ = getrandom::getrandom(&mut nonce);
        let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("bfe-install-test-{label}-{hex}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Made-up file contents that do not compress away: a counter through a simple mix.
    fn noise(len: usize, seed: u32) -> Vec<u8> {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            })
            .collect()
    }

    /// Writes the blobs of `files` into a store under `http_root` and returns the manifest.
    fn publish(http_root: &Path, files: &[(&str, &[u8])]) -> PlatformManifest {
        let entries = files
            .iter()
            .map(|(path, bytes)| {
                let sha = sha256_bytes(bytes);
                let zst = encode_zstd_store_frame(bytes);
                let blob = http_root.join(format!("updates/blobs/{}/{sha}.zst", &sha[..2]));
                fs::create_dir_all(blob.parent().unwrap()).unwrap();
                fs::write(&blob, &zst).unwrap();
                ManifestFileEntry {
                    path: (*path).to_string(),
                    size: bytes.len().try_into().unwrap(),
                    sha256: sha,
                    mode: Some(if path.ends_with("client") { 0o755 } else { 0o644 }),
                    blob: None,
                    compressed_size: Some(zst.len().try_into().unwrap()),
                }
            })
            .collect();
        PlatformManifest {
            version: "0.1.0-preview.7".to_string(),
            release_id: Some("preview-7".to_string()),
            revision: None,
            platform: "linux-x64".to_string(),
            executable: files[0].0.to_string(),
            server_executable: None,
            files: entries,
            links: Vec::new(),
            dirs: Vec::new(),
        }
    }

    fn options(root: &Path, base_url: String, manifest: PlatformManifest, meter: &Arc<Meter>) -> InstallReleaseOptions {
        InstallReleaseOptions {
            root: root.to_path_buf(),
            manifest,
            base_url,
            local_trees: Vec::new(),
            concurrency: 3,
            timeout_ms: 2000,
            signer: Signer::Anyone,
            meter: Some(meter.clone()),
            cancel: None,
        }
    }

    /// A small HTTP server over `dir` that honours `Range: bytes=N-`. The first answer for each
    /// path ending in `cut` stops after `cut_at` bytes and drops the connection, as a lost
    /// connection does. Returns its address and the count of body bytes it sent.
    fn serve(dir: PathBuf, cut: &'static str, cut_at: usize) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = sent.clone();
        thread::spawn(move || {
            let mut cut_done = false;
            for stream in listener.incoming().flatten() {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let (mut path, mut from) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(rest) = line.strip_prefix("GET ") {
                        path = rest.split(' ').next().unwrap_or("").to_string();
                    }
                    if let Some(range) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        from = range.trim().trim_end_matches('-').parse().unwrap_or(0);
                    }
                }
                let mut stream = stream;
                let Ok(body) = fs::read(dir.join(path.trim_start_matches('/'))) else {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                };
                let head = if from > 0 {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\nConnection: close\r\n\r\n",
                        body.len() - from,
                        body.len() - 1,
                        body.len()
                    )
                } else {
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                };
                let _ = stream.write_all(head.as_bytes());
                let mut rest = &body[from..];
                if path.ends_with(cut) && !cut_done && from == 0 {
                    cut_done = true;
                    rest = &rest[..cut_at];
                }
                if stream.write_all(rest).is_ok() {
                    counter.fetch_add(rest.len(), Ordering::SeqCst);
                }
                let _ = stream.flush();
            }
        });
        (address, sent)
    }

    #[test]
    fn disk_check_counts_copies_twins_and_remaining_compressed_bytes_above_four_gib() {
        let work = tempfile::tempdir().unwrap();
        let root = work.path().join("root");
        let local = root.join("versions/old");
        fs::create_dir_all(&local).unwrap();
        let mib = 1024 * 1024;
        let reused = vec![1; 2 * mib];
        fs::write(local.join("local"), &reused).unwrap();
        let mut manifest = publish(&work.path().join("http"), &[
            ("bfe-client", b"blob"), ("copy-client", b"blob"), ("different-mode", b"blob"),
            ("local", &reused), ("kept-client", b"blob"),
        ]);
        // Force the space check to fail without allocating a huge file. The three new
        // destinations share one compressed blob. Only one twin can share the inode.
        for file in &mut manifest.files[..3] {
            file.size = 1 << 50;
            file.compressed_size = Some(1 << 33);
        }
        let staging = root.join("staging");
        let stage = staging.join(&manifest.version);
        let parts = staging.join(format!("{}.parts", manifest.version));
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(&parts).unwrap();
        fs::write(stage.join("kept-client"), b"blob").unwrap();
        fs::write(parts.join(format!("{}.zst", manifest.files[0].sha256)), vec![0; mib]).unwrap();
        let mut opts = options(&root, String::new(), manifest, &Arc::default());
        opts.local_trees = vec![local];
        let error = install_release::<fn(InstallProgress)>(&opts, None).unwrap_err();
        // Linux links and macOS clones what the update root holds already; Windows copies it.
        let (copies, local_mb) = if cfg!(windows) { (3, 2) } else { (2, 0) };
        let needed_mb = copies * (1usize << 30) + local_mb + 8192 - 1 + 64;
        assert!(error.starts_with(&format!("{NO_SPACE}: the update needs {needed_mb} MB free in ")), "{error}");
    }

    #[test]
    fn range_requests_reuse_one_connection_across_blobs() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            drop(listener);
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = std::io::BufReader::new(stream);
            for name in ["first", "second"] {
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                assert!(request.starts_with(&format!("GET /{name} ")));
                while !request.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut request).unwrap(), 0);
                }
                reader.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").unwrap();
            }
        });
        for (name, stall) in [("first", 1500), ("second", 2000)] {
            let mut reply = open_range(&format!("{base}/{name}"), 0, stall).unwrap();
            let mut body = String::new();
            reply.body.read_to_string(&mut body).unwrap();
            assert_eq!(body, "ok");
        }
        server.join().unwrap();
    }

    #[test]
    fn a_dropped_download_goes_on_from_where_it_stopped() {
        let work = temp_dir("resume");
        let (http, root) = (work.join("http"), work.join("root"));
        let big = noise(300_000, 1);
        let small = b"#!/bin/sh\necho made up\n".to_vec();
        // The program twice, as the server program and its copy are: one blob, two files.
        let manifest = publish(&http, &[("bfe-client", &big), ("resources/small.txt", &small), ("resources/copy/bfe-client", &big)]);
        let big_sha = manifest.files[0].sha256.clone();
        let blob_bytes: usize = manifest.files[..2].iter().map(|f| f.compressed_size.unwrap() as usize).sum();
        let cut: &'static str = format!("{big_sha}.zst").leak();
        let (address, sent) = serve(http.clone(), cut, 100_000);
        let meter = Arc::new(Meter::default());
        let outcome = install_release::<fn(InstallProgress)>(&options(&root, address, manifest, &meter), None).unwrap();
        assert!(outcome.installed);
        assert_eq!(fs::read(outcome.dir.join("bfe-client")).unwrap(), big);
        assert_eq!(fs::read(outcome.dir.join("resources/small.txt")).unwrap(), small);
        assert_eq!(fs::read(outcome.dir.join("resources/copy/bfe-client")).unwrap(), big);
        // Every byte of the blobs crossed the connection once: the second request asked for the
        // rest of the dropped one, not for all of it again, and the shared blob came once.
        assert_eq!(sent.load(Ordering::SeqCst), blob_bytes);
        assert_eq!(meter.done.load(Ordering::SeqCst), meter.total.load(Ordering::SeqCst));
        assert_eq!(meter.placed.load(Ordering::SeqCst), 3);
        // Nothing of the installation is left beside the version.
        assert_eq!(fs::read_dir(root.join("staging")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn an_interrupted_installation_keeps_what_checks_and_replaces_what_does_not() {
        let work = temp_dir("kept");
        let (http, root) = (work.join("http"), work.join("root"));
        let one = noise(50_000, 2);
        let two = noise(40_000, 3);
        let three = noise(30_000, 4);
        let manifest = publish(&http, &[("bfe-client", &one), ("resources/two.bin", &two), ("resources/three.bin", &three)]);
        // What an earlier attempt left: one file whole, one of the right size and wrong bytes,
        // and the first half of the third file's blob.
        let stage = root.join("staging/0.1.0-preview.7");
        fs::create_dir_all(stage.join("resources")).unwrap();
        fs::write(stage.join("bfe-client"), &one).unwrap();
        fs::write(stage.join("resources/two.bin"), noise(40_000, 9)).unwrap();
        let three_entry = &manifest.files[2];
        let three_blob = fs::read(http.join(format!("updates/blobs/{}/{}.zst", &three_entry.sha256[..2], three_entry.sha256))).unwrap();
        fs::create_dir_all(root.join("staging/0.1.0-preview.7.parts")).unwrap();
        fs::write(root.join(format!("staging/0.1.0-preview.7.parts/{}.zst", three_entry.sha256)), &three_blob[..15_000]).unwrap();
        // And something a released build's installer left (`<version>-<process>`), untouched
        // for two hours.
        let abandoned = root.join("staging/0.1.0-preview.6-4242");
        let two_hours_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
        File::create(&abandoned).unwrap().set_modified(two_hours_ago).unwrap();

        let meter = Arc::new(Meter::default());
        let url = format!("file://{}", http.display());
        let outcome = install_release::<fn(InstallProgress)>(&options(&root, url, manifest, &meter), None).unwrap();
        assert!(outcome.installed);
        assert_eq!(fs::read(outcome.dir.join("bfe-client")).unwrap(), one);
        assert_eq!(fs::read(outcome.dir.join("resources/two.bin")).unwrap(), two);
        assert_eq!(fs::read(outcome.dir.join("resources/three.bin")).unwrap(), three);
        assert!(!abandoned.exists());
        assert_eq!(meter.done.load(Ordering::SeqCst), meter.total.load(Ordering::SeqCst));
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn one_copy_of_the_game_installs_a_version_at_a_time() {
        let work = temp_dir("busy");
        let (http, root) = (work.join("http"), work.join("root"));
        let manifest = publish(&http, &[("bfe-client", b"made up program")]);
        fs::create_dir_all(root.join("staging")).unwrap();
        let held = File::create(root.join("staging/0.1.0-preview.7.lock")).unwrap();
        held.lock().unwrap();
        let meter = Arc::new(Meter::default());
        let url = format!("file://{}", http.display());
        let busy = install_release::<fn(InstallProgress)>(&options(&root, url.clone(), manifest.clone(), &meter), None);
        assert_eq!(busy, Err(BUSY.to_string()));
        held.unlock().unwrap();
        drop(held);
        let outcome = install_release::<fn(InstallProgress)>(&options(&root, url, manifest, &meter), None).unwrap();
        assert!(outcome.installed);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn a_stopped_installation_keeps_its_files_for_the_next_attempt() {
        let work = temp_dir("cancel");
        let (http, root) = (work.join("http"), work.join("root"));
        let manifest = publish(&http, &[("bfe-client", &noise(20_000, 5))]);
        let meter = Arc::new(Meter::default());
        let mut stopped = options(&root, format!("file://{}", http.display()), manifest, &meter);
        stopped.cancel = Some(Arc::new(AtomicBool::new(true)));
        let result = install_release::<fn(InstallProgress)>(&stopped, None);
        assert_eq!(result, Err(CANCELLED.to_string()));
        assert!(root.join("staging/0.1.0-preview.7").is_dir());
        stopped.cancel = None;
        assert!(install_release::<fn(InstallProgress)>(&stopped, None).unwrap().installed);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn decompression_writes_temporaries_outside_the_staged_version_tree() {
        let work = temp_dir("temp-dir");
        let stage_dir = work.join("stage");
        let parts_dir = work.join("parts");
        fs::create_dir_all(&stage_dir).unwrap();
        fs::create_dir_all(&parts_dir).unwrap();
        let raw = noise(16_384, 11);
        let zst = encode_zstd_store_frame(&raw);
        let entry = ManifestFileEntry {
            path: "bfe-client".into(),
            size: raw.len().try_into().unwrap(),
            sha256: sha256_bytes(&raw),
            mode: Some(0o755),
            blob: None,
            compressed_size: Some(zst.len().try_into().unwrap()),
        };
        struct ObservingReader {
            data: Vec<u8>,
            pos: usize,
            stage_dir: PathBuf,
            parts_dir: PathBuf,
            saw_temp: bool,
        }
        impl Read for ObservingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos == 0 {
                    assert_eq!(fs::read_dir(&self.stage_dir).unwrap().count(), 0, "stage dir must stay clean during decompression");
                    let temps: Vec<_> = fs::read_dir(&self.parts_dir)
                        .unwrap()
                        .flatten()
                        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with("out-") && n.ends_with(".tmp")))
                        .collect();
                    assert_eq!(temps.len(), 1, "temp file must live inside parts_dir");
                    self.saw_temp = true;
                }
                let n = buf.len().min(self.data.len() - self.pos);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        let mut reader = ObservingReader {
            data: zst,
            pos: 0,
            stage_dir: stage_dir.clone(),
            parts_dir: parts_dir.clone(),
            saw_temp: false,
        };
        let dest = stage_dir.join("bfe-client");
        install_blob_in_dir(&mut reader, &dest, Some(&parts_dir), &entry).unwrap();
        assert!(reader.saw_temp);
        assert_eq!(fs::read(&dest).unwrap(), raw);
        assert_eq!(fs::read_dir(&parts_dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&work);
    }
}
