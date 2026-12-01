// Sponsor logos in the server browser.
//
// A listing row from the online directory may name a logo by its SHA-256 (`logo`), which the
// directory sets only for a server it sponsors. The client fetches the picture from that same
// directory (`GET <directory>/v1/logos/<sha256>`, no other host, and without the player's
// signature), keeps it on disk under its hash, and decodes it here. The picture is treated as
// hostile: at most 256 KB and 1024x512 pixels, PNG only, its bytes must hash to the name it was
// asked by, and it is decoded by the `png` crate (safe Rust) off the interface thread. A logo that
// is missing, slow or broken is simply not drawn.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};
use ureq::config::Config;

// Largest logo file the client takes (the directory's own limit too).
pub const LOGO_MAX_BYTES: usize = 256 * 1024;
// Largest logo in pixels: a wide banner fits.
pub const LOGO_MAX_WIDTH: u32 = 1024;
pub const LOGO_MAX_HEIGHT: u32 = 512;
// One byte past the largest logo is read, so a larger answer is told as too large.
const READ_LIMIT: u32 = LOGO_MAX_BYTES as u32 + 1;
// The whole fetch, connection included.
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
// A logo that failed is asked for again only after this long.
const RETRY_AFTER: Duration = Duration::from_secs(300);
// Bounds on what logos may take: files and bytes kept on disk, logos waiting to load, failures
// remembered, and decoded logos held for drawing.
const CACHE_MAX_FILES: usize = 64;
const CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_PENDING: usize = 64;
const MAX_FAILED: usize = 256;
pub const SHELF_MAX: usize = 64;
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

// A decoded logo: 8-bit RGBA rows, top first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Logo {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

// Whether `value` names a logo: 64 lowercase hex digits.
pub fn is_logo_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

// Decodes a logo after checking its size, its PNG signature and its dimensions (before any
// pixel buffer is made). Every colour type comes out as RGBA.
pub fn decode_logo(bytes: &[u8]) -> Result<Logo, String> {
    if bytes.len() > LOGO_MAX_BYTES {
        return Err("logo larger than 256 KB".into());
    }
    if bytes.len() < 8 || bytes[..8] != SIGNATURE {
        return Err("logo is not a PNG".into());
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    // A bound on what the decoder may allocate, whatever the header says.
    decoder.set_limits(png::Limits { bytes: (LOGO_MAX_WIDTH * LOGO_MAX_HEIGHT * 8) as usize });
    let mut reader = decoder.read_info().map_err(|e| format!("logo header: {e}"))?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width > LOGO_MAX_WIDTH || height > LOGO_MAX_HEIGHT {
        return Err(format!("logo {width}x{height} larger than 1024x512"));
    }
    let pixels = (width * height) as usize;
    let size = reader.output_buffer_size().ok_or("logo size overflows")?;
    let mut out = vec![0u8; size.max(pixels * 4)];
    let frame = reader.next_frame(&mut out[..size]).map_err(|e| format!("logo pixels: {e}"))?;
    let channels = frame.color_type.samples();
    // Widen to RGBA in place, last pixel first, so no second buffer is made.
    if channels != 4 {
        for pixel in (0..pixels).rev() {
            let src = pixel * channels;
            let rgba = match frame.color_type {
                png::ColorType::Rgb => [out[src], out[src + 1], out[src + 2], 255],
                png::ColorType::Grayscale => [out[src], out[src], out[src], 255],
                png::ColorType::GrayscaleAlpha => [out[src], out[src], out[src], out[src + 1]],
                _ => return Err("logo palette not expanded".into()),
            };
            out[pixel * 4..pixel * 4 + 4].copy_from_slice(&rgba);
        }
    }
    out.truncate(pixels * 4);
    Ok(Logo { width, height, rgba: out })
}

// A logo's bytes checked against the hash it was asked by, then decoded.
pub fn verified_logo(hash: &str, bytes: &[u8]) -> Result<Logo, String> {
    if bytes.len() > LOGO_MAX_BYTES {
        return Err("logo larger than 256 KB".into());
    }
    if sha256_hex(bytes) != hash {
        return Err("logo does not match its name".into());
    }
    decode_logo(bytes)
}

// Logos kept on disk by hash (`<dir>/<sha256>.png`): a file is used only when it still hashes to
// its name, and a damaged one is removed.
pub struct LogoCache {
    dir: PathBuf,
}

impl LogoCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn path(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.png"))
    }

    // The kept logo, decoded, if there is a good one.
    pub fn load(&self, hash: &str) -> Option<Logo> {
        if !is_logo_hash(hash) {
            return None;
        }
        let path = self.path(hash);
        let mut bytes = Vec::new();
        std::fs::File::open(&path).ok()?.take(READ_LIMIT.into()).read_to_end(&mut bytes).ok()?;
        match verified_logo(hash, &bytes) {
            Ok(logo) => Some(logo),
            Err(_) => {
                let _ = std::fs::remove_file(&path);
                None
            }
        }
    }

    // Keeps a verified logo's bytes (written beside, then renamed, so a reader never sees half).
    pub fn store(&self, hash: &str, bytes: &[u8]) -> std::io::Result<()> {
        if !is_logo_hash(hash) {
            return Err(std::io::Error::other("not a logo name"));
        }
        std::fs::create_dir_all(&self.dir)?;
        let part = self.dir.join(format!("{hash}.part"));
        std::fs::write(&part, bytes)?;
        std::fs::rename(&part, self.path(hash))?;
        self.prune(hash);
        Ok(())
    }

    // Keeps at most `CACHE_MAX_FILES` logos and `CACHE_MAX_BYTES` on disk, the newest first (the
    // one just stored always stays); anything else in the folder is removed.
    fn prune(&self, keep: &str) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut logos = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Some(hash) = name.strip_suffix(".png").filter(|h| is_logo_hash(h)) else {
                let _ = std::fs::remove_file(&path);
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            let when = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            logos.push((hash == keep, when, meta.len(), path));
        }
        // The kept one first, then the newest.
        logos.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let (mut files, mut bytes) = (0usize, 0usize);
        for (_, _, len, path) in logos {
            files += 1;
            bytes = bytes.saturating_add(usize::try_from(len).unwrap_or(usize::MAX));
            if files > CACHE_MAX_FILES || (files > 1 && bytes > CACHE_MAX_BYTES) {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

// Fetches a logo from the directory that listed it: `<directory>/v1/logos/<hash>`, with the
// online notice's header (the directory asks for it as for the list) and nothing that names the
// player. Read with the size cap; the caller verifies and decodes.
pub fn fetch_logo(directory: &str, hash: &str) -> Result<Vec<u8>, String> {
    if !is_logo_hash(hash) {
        return Err("not a logo name".into());
    }
    let base = directory.trim_end_matches('/');
    let loopback = crate::http::loopback_http(base);
    if !(base.starts_with("https://") || loopback) {
        return Err("the directory is not on https".into());
    }
    // The answer is the directory's own or none: a redirect is an answer that is no logo, never
    // followed (to another host, or down to plain http).
    let config = Config::builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .https_only(!loopback)
        .timeout_global(Some(FETCH_TIMEOUT))
        .build();
    let agent = crate::http::agent(config);
    let mut response = agent
        .get(format!("{base}/v1/logos/{hash}"))
        .header("accept", "image/png")
        .header("x-bfe-notice", crate::identity::ONLINE_NOTICE_VERSION)
        .call()
        .map_err(|e| format!("logo: {e}"))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("logo: the directory answered {status}"));
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(READ_LIMIT.into())
        .read_to_vec()
        .map_err(|e| format!("logo: {e}"))?;
    if bytes.len() > LOGO_MAX_BYTES {
        return Err("logo larger than 256 KB".into());
    }
    Ok(bytes)
}

// Loads logos on a thread of its own: the disk copy first, else the directory, then decodes.
// The interface asks with `want` and takes finished ones with `poll`; it never waits.
pub struct LogoLoader {
    requests: SyncSender<(String, String)>,
    results: Receiver<(String, Result<Logo, String>)>,
    asked: HashSet<String>,
    failed: HashMap<String, Instant>,
}

impl LogoLoader {
    // Starts the loader thread, keeping logos in `cache_dir`.
    pub fn start(cache_dir: PathBuf) -> std::io::Result<Self> {
        Self::start_with(cache_dir, fetch_logo)
    }

    // As `start`, with the fetch given (tests).
    pub fn start_with(
        cache_dir: PathBuf,
        fetch: fn(&str, &str) -> Result<Vec<u8>, String>,
    ) -> std::io::Result<Self> {
        // At most `MAX_PENDING` waiting: the interface never asks for more than that at once.
        let (requests, inbox) = mpsc::sync_channel::<(String, String)>(MAX_PENDING);
        let (outbox, results) = mpsc::channel();
        std::thread::Builder::new().name("bfe-logos".into()).spawn(move || {
            let cache = LogoCache::new(cache_dir);
            for (directory, hash) in inbox {
                let result = match cache.load(&hash) {
                    Some(logo) => Ok(logo),
                    None => fetch(&directory, &hash).and_then(|bytes| {
                        let logo = verified_logo(&hash, &bytes)?;
                        let _ = cache.store(&hash, &bytes);
                        Ok(logo)
                    }),
                };
                if outbox.send((hash, result)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { requests, results, asked: HashSet::new(), failed: HashMap::new() })
    }

    // Asks for the logo `hash` from `directory` once (again after a failure only once
    // `RETRY_AFTER` has passed).
    pub fn want(&mut self, directory: &str, hash: &str) {
        if !is_logo_hash(hash) || self.asked.contains(hash) {
            return;
        }
        if self.failed.get(hash).is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return;
        }
        // A full queue takes nothing more; the logo is asked for again once there is room.
        if self.asked.len() >= MAX_PENDING || self.requests.try_send((directory.to_string(), hash.to_string())).is_err() {
            return;
        }
        self.asked.insert(hash.to_string());
    }

    // How many logos are asked for and not back yet.
    pub fn pending(&self) -> usize {
        self.asked.len()
    }

    // Remembers a failure, keeping at most `MAX_FAILED`: those past their wait go first, then the
    // oldest.
    fn remember_failure(&mut self, hash: &str) {
        if self.failed.len() >= MAX_FAILED {
            self.failed.retain(|_, at| at.elapsed() < RETRY_AFTER);
        }
        while self.failed.len() >= MAX_FAILED {
            let Some(oldest) = self.failed.iter().min_by_key(|(_, at)| **at).map(|(h, _)| h.clone()) else { break };
            self.failed.remove(&oldest);
        }
        self.failed.insert(hash.to_string(), Instant::now());
    }

    // Logos finished since the last call (a failed one comes back as `Err`, and is asked for
    // again later).
    pub fn poll(&mut self) -> Vec<(String, Result<Logo, String>)> {
        let done: Vec<_> = self.results.try_iter().collect();
        for (hash, result) in &done {
            self.asked.remove(hash);
            if result.is_err() {
                self.remember_failure(hash);
            } else {
                self.failed.remove(hash);
            }
        }
        done
    }
}

// Decoded logos held for drawing: at most `SHELF_MAX`, only those of servers still listed. When
// more sponsored servers are listed than it holds, the extra ones are simply not drawn (and not
// asked for), so the shelf never empties and refills in a loop.
pub struct LogoShelf<T> {
    held: HashMap<String, T>,
}

impl<T: Clone> Default for LogoShelf<T> {
    fn default() -> Self {
        Self { held: HashMap::new() }
    }
}

impl<T: Clone> LogoShelf<T> {
    // Lets go of the logos no listed server names any more.
    pub fn keep_listed(&mut self, listed: &HashSet<&str>) {
        self.held.retain(|hash, _| listed.contains(hash.as_str()));
    }

    pub fn get(&self, hash: &str) -> Option<T> {
        self.held.get(hash).cloned()
    }

    // Whether one more logo may be asked for, with `pending` already on their way.
    pub fn has_room(&self, pending: usize) -> bool {
        self.held.len() + pending < SHELF_MAX
    }

    // Holds a loaded logo if there is room.
    pub fn insert(&mut self, hash: String, logo: T) {
        if self.held.len() < SHELF_MAX || self.held.contains_key(&hash) {
            self.held.insert(hash, logo);
        }
    }

    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

// The folder logos are kept in, under the player's data folder (`sponsor-logos`).
pub fn cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("sponsor-logos")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, colour: png::ColorType) -> Vec<u8> {
        let channels = match colour {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            png::ColorType::GrayscaleAlpha => 2,
            _ => 1,
        };
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(colour);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut data = vec![0u8; (width * height * channels) as usize];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        writer.write_image_data(&data).unwrap();
        writer.finish().unwrap();
        out
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-logos-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn every_colour_type_decodes_to_rgba() {
        for colour in [png::ColorType::Rgba, png::ColorType::Rgb, png::ColorType::GrayscaleAlpha, png::ColorType::Grayscale] {
            let logo = decode_logo(&png(1024, 227, colour)).unwrap();
            assert_eq!((logo.width, logo.height, logo.rgba.len()), (1024, 227, 1024 * 227 * 4), "{colour:?}");
        }
        let grey = decode_logo(&png(2, 1, png::ColorType::GrayscaleAlpha)).unwrap();
        assert_eq!(grey.rgba, vec![0, 0, 0, 1, 2, 2, 2, 3]);
    }

    #[test]
    fn oversized_truncated_and_wrong_type_pictures_are_refused() {
        assert!(decode_logo(&png(1025, 4, png::ColorType::Rgba)).unwrap_err().contains("1024x512"));
        assert!(decode_logo(&png(4, 513, png::ColorType::Rgba)).unwrap_err().contains("1024x512"));
        let mut big = png(8, 8, png::ColorType::Rgba);
        big.resize(LOGO_MAX_BYTES + 1, 0);
        assert!(decode_logo(&big).unwrap_err().contains("256 KB"));
        let whole = png(64, 64, png::ColorType::Rgba);
        for cut in [10, 40, whole.len() / 2, whole.len() - 13] {
            assert!(decode_logo(&whole[..cut]).is_err(), "cut at {cut}");
        }
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0, 1];
        assert!(decode_logo(&jpeg).unwrap_err().contains("not a PNG"));
        assert!(decode_logo(b"GIF89a....").unwrap_err().contains("not a PNG"));
        assert!(decode_logo(b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap_err().contains("not a PNG"));
        assert!(decode_logo(&[]).is_err());
        // A header claiming a huge picture is refused before any pixels are made.
        let mut liar = png(8, 8, png::ColorType::Rgba);
        liar[16..20].copy_from_slice(&40000u32.to_be_bytes());
        assert!(decode_logo(&liar).is_err());
    }

    #[test]
    fn bytes_must_hash_to_the_name_they_were_asked_by() {
        let bytes = png(8, 8, png::ColorType::Rgba);
        let hash = sha256_hex(&bytes);
        assert!(verified_logo(&hash, &bytes).is_ok());
        assert!(verified_logo(&hash, &png(9, 8, png::ColorType::Rgba)).unwrap_err().contains("match"));
        assert!(is_logo_hash(&hash));
        assert!(!is_logo_hash(&hash.to_uppercase()));
        assert!(!is_logo_hash("../../etc/passwd"));
        assert!(!is_logo_hash(&hash[..63]));
    }

    #[test]
    fn the_disk_copy_is_used_only_while_it_hashes_to_its_name() {
        let dir = temp("cache");
        let cache = LogoCache::new(&dir);
        let bytes = png(16, 8, png::ColorType::Rgb);
        let hash = sha256_hex(&bytes);
        assert!(cache.load(&hash).is_none());
        cache.store(&hash, &bytes).unwrap();
        assert_eq!(cache.load(&hash).unwrap().width, 16);
        std::fs::write(dir.join(format!("{hash}.png")), b"damaged").unwrap();
        assert!(cache.load(&hash).is_none());
        assert!(!dir.join(format!("{hash}.png")).exists(), "a damaged copy is removed");
        assert!(cache.store("../x", &bytes).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_loader_answers_off_the_caller_and_never_twice_for_one_ask() {
        fn good(_: &str, hash: &str) -> Result<Vec<u8>, String> {
            let bytes = png(4, 4, png::ColorType::Rgba);
            if sha256_hex(&bytes) == hash { Ok(bytes) } else { Err("unknown".into()) }
        }
        let dir = temp("loader");
        let mut loader = LogoLoader::start_with(dir.clone(), good).unwrap();
        let hash = sha256_hex(&png(4, 4, png::ColorType::Rgba));
        let broken = "0".repeat(64);
        loader.want("https://directory.example", &hash);
        loader.want("https://directory.example", &hash);
        loader.want("https://directory.example", &broken);
        let mut done = Vec::new();
        let until = Instant::now() + Duration::from_secs(10);
        while done.len() < 2 && Instant::now() < until {
            done.extend(loader.poll());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(done.len(), 2, "one answer per logo");
        assert!(done.iter().any(|(h, r)| h == &hash && r.is_ok()));
        assert!(done.iter().any(|(h, r)| h == &broken && r.is_err()));
        // A failed logo is not asked for again at once; a good one is on disk now.
        loader.want("https://directory.example", &broken);
        assert!(loader.asked.is_empty());
        assert!(LogoCache::new(&dir).load(&hash).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A one-answer-per-request HTTP server on loopback; counts the requests it was sent.
    pub(crate) fn serve(answer: String) -> (u16, std::sync::Arc<std::sync::atomic::AtomicU32>) {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        (port, hits)
    }

    #[test]
    fn a_redirect_is_never_followed() {
        let bytes = png(4, 4, png::ColorType::Rgba);
        let hash = sha256_hex(&bytes);
        let (other, hits) = serve(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()));
        let (port, _) = serve(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{other}/v1/logos/{hash}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let result = fetch_logo(&format!("http://127.0.0.1:{port}"), &hash);
        assert!(result.is_err(), "a redirect answer is no logo");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "the other host is never contacted");
    }

    #[test]
    fn plain_http_only_for_loopback_itself() {
        let hash = "a".repeat(64);
        for base in ["http://localhost.evil.example", "http://127.0.0.1.evil.example", "http://localhostx", "http://[::1].evil"] {
            assert!(fetch_logo(base, &hash).unwrap_err().contains("https"), "{base}");
        }
    }

    #[test]
    fn the_disk_copy_is_capped_oldest_first() {
        let dir = temp("cap");
        let cache = LogoCache::new(&dir);
        let mut hashes = Vec::new();
        for i in 0..70u32 {
            let bytes = png(1 + i, 1, png::ColorType::Rgba);
            let hash = sha256_hex(&bytes);
            cache.store(&hash, &bytes).unwrap();
            let when = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs((1_000_000 + i * 10).into());
            std::fs::File::options().write(true).open(dir.join(format!("{hash}.png"))).unwrap().set_modified(when).unwrap();
            hashes.push(hash);
        }
        let kept = std::fs::read_dir(&dir).unwrap().count();
        assert!(kept <= 64, "{kept} files kept");
        assert!(dir.join(format!("{}.png", hashes[69])).exists(), "the newest stays");
        assert!(!dir.join(format!("{}.png", hashes[0])).exists(), "the oldest goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_loader_keeps_bounded_books() {
        fn broken(_: &str, _: &str) -> Result<Vec<u8>, String> {
            Err("no".into())
        }
        let dir = temp("books");
        let mut loader = LogoLoader::start_with(dir.clone(), broken).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        for i in 0..400u32 {
            loader.want("https://directory.example", &format!("{i:064x}"));
            assert!(loader.asked.len() <= 65, "{} pending", loader.asked.len());
            loader.poll();
        }
        while !loader.asked.is_empty() && Instant::now() < until {
            loader.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(loader.failed.len() <= 256, "{} failures kept", loader.failed.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    static FETCHES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static PICTURES: std::sync::OnceLock<HashMap<String, Vec<u8>>> = std::sync::OnceLock::new();

    #[test]
    fn more_listed_logos_than_the_shelf_holds_are_each_asked_for_once() {
        fn counted(_: &str, hash: &str) -> Result<Vec<u8>, String> {
            FETCHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            PICTURES.get().and_then(|p| p.get(hash).cloned()).ok_or_else(|| "unknown".to_string())
        }
        let pictures: HashMap<String, Vec<u8>> = (0..100u32).map(|i| png(1 + i, 2, png::ColorType::Rgb)).map(|b| (sha256_hex(&b), b)).collect();
        let listed: Vec<String> = pictures.keys().cloned().collect();
        PICTURES.set(pictures).unwrap();
        let dir = temp("shelf");
        let mut loader = LogoLoader::start_with(dir.clone(), counted).unwrap();
        let mut shelf: LogoShelf<u32> = LogoShelf::default();
        let names: HashSet<&str> = listed.iter().map(String::as_str).collect();
        // Frames of the browser: keep the listed, ask for what is missing while there is room, take results.
        for _ in 0..400 {
            shelf.keep_listed(&names);
            for hash in &listed {
                if shelf.get(hash).is_none() && shelf.has_room(loader.pending()) {
                    loader.want("https://directory.example", hash);
                }
            }
            for (hash, result) in loader.poll() {
                if let Ok(logo) = result {
                    shelf.insert(hash, logo.width);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(shelf.len(), SHELF_MAX);
        assert_eq!(FETCHES.load(std::sync::atomic::Ordering::SeqCst) as usize, SHELF_MAX, "each fetched once, no refill loop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_logo_is_fetched_only_from_an_https_directory() {
        let hash = "a".repeat(64);
        assert!(fetch_logo("http://directory.example", &hash).unwrap_err().contains("https"));
        assert!(fetch_logo("https://directory.example", "nope").is_err());
    }
}
