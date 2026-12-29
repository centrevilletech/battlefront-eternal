//! Off-thread cached picture decoder for Instant Action, Host, and Server Browser
//! map previews so changing selection or opening a screen never blocks the render thread.

use bfe_shell::movies::{MovieLibrary, Source};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
};
use winit::window::Window;

enum PictureRequest {
    /// Decodes a PNG or lossless WebP file on disk (`data.map_pictures`).
    File { key: String, path: PathBuf },
    /// Decodes a frame of a map's flyover from the player's game folder.
    Movie { key: String, source: Source },
    /// Decodes a prepared map still through `bfe_content_native::textures::Library`.
    LibraryStill {
        key: String,
        root: PathBuf,
        rel_path: String,
    },
}

struct DecodedPicture {
    key: String,
    rgba: Option<(u32, u32, Vec<u8>)>,
}

enum CacheEntry {
    Pending,
    Ready(Option<Image>),
}

/// Non-blocking result of querying [`AsyncPictureCache`].
pub(super) enum PictureLookup {
    /// Decode is queued on the background worker; caller should keep waiting until ready.
    Pending,
    /// Decode finished (`Some(image)` if readable, `None` if missing or invalid).
    Ready(Option<Image>),
}

/// Single-worker background decoder and UI-thread image cache shared across
/// Instant Action, Host Server, and Multiplayer `GAME INFO` previews.
pub(super) struct AsyncPictureCache {
    req_tx: mpsc::Sender<PictureRequest>,
    done_rx: mpsc::Receiver<DecodedPicture>,
    entries: HashMap<String, CacheEntry>,
}

impl AsyncPictureCache {
    /// Spawns the background decode thread; when `wake` is `Some`, requests a window
    /// redraw whenever a decoded image arrives so idle menus update on the next frame.
    pub(super) fn new(wake: Option<Arc<Window>>) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<PictureRequest>();
        let (done_tx, done_rx) = mpsc::channel::<DecodedPicture>();
        let _ = std::thread::Builder::new()
            .name("bfe-ui-pictures".to_string())
            .spawn(move || {
                // The last asked for comes first: it is the map on the screen, the others were passed over.
                let mut asked = Vec::new();
                loop {
                    if asked.is_empty() {
                        asked.extend(req_rx.recv());
                    }
                    asked.extend(req_rx.try_iter());
                    let Some(req) = asked.pop() else { break };
                    let (key, rgba) = match req {
                        PictureRequest::Movie { key, source } => (key, bfe_shell::movies::still(&source).map(|s| (s.width, s.height, s.rgba))),
                        PictureRequest::File { key, path } => (key, decode_file(&path)),
                        PictureRequest::LibraryStill {
                            key,
                            root,
                            rel_path,
                        } => (key, decode_library_still(&root, &rel_path)),
                    };
                    if done_tx.send(DecodedPicture { key, rgba }).is_err() {
                        break;
                    }
                    if let Some(window) = &wake {
                        window.request_redraw();
                    }
                }
            });
        Self {
            req_tx,
            done_rx,
            entries: HashMap::new(),
        }
    }

    /// Drains all completed background decodes into the UI-thread cache without blocking.
    /// Returns `true` when at least one entry became ready.
    pub(super) fn poll(&mut self) -> bool {
        let mut updated = false;
        while let Ok(done) = self.done_rx.try_recv() {
            let image = done.rgba.and_then(|(w, h, pixels)| {
                let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
                let slice = pixels.get(..expected)?;
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(slice, w, h);
                Some(Image::from_rgba8(buf))
            });
            self.entries.insert(done.key, CacheEntry::Ready(image));
            updated = true;
        }
        updated
    }

    /// Looks up a map's picture (`data.map_pictures`: a file, or a movie of `movies`), queueing an
    /// off-thread decode on first request.
    pub(super) fn get_file(&mut self, movies: &MovieLibrary, path: &str) -> PictureLookup {
        let key = format!("file:{path}");
        if let Some(entry) = self.entries.get(&key) {
            return match entry {
                CacheEntry::Pending => PictureLookup::Pending,
                CacheEntry::Ready(img) => PictureLookup::Ready(img.clone()),
            };
        }
        self.entries.insert(key.clone(), CacheEntry::Pending);
        let _ = self.req_tx.send(match movies.resolve(path).filter(|_| path.starts_with("/common/shell/movies/")) {
            Some(source) => PictureRequest::Movie { key, source },
            None => PictureRequest::File { key, path: PathBuf::from(path) },
        });
        PictureLookup::Pending
    }

    /// Looks up a prepared map still (`<family>/<map>`), queueing an off-thread
    /// decode on first request.
    pub(super) fn get_still(&mut self, still_key: &str, root: &Path, rel_path: &str) -> PictureLookup {
        let key = format!("still:{still_key}");
        if let Some(entry) = self.entries.get(&key) {
            return match entry {
                CacheEntry::Pending => PictureLookup::Pending,
                CacheEntry::Ready(img) => PictureLookup::Ready(img.clone()),
            };
        }
        self.entries.insert(key.clone(), CacheEntry::Pending);
        let _ = self.req_tx.send(PictureRequest::LibraryStill {
            key,
            root: root.to_path_buf(),
            rel_path: rel_path.to_string(),
        });
        PictureLookup::Pending
    }
}

fn decode_file(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let img = bfe_render::texture_image::decode_image(&bytes, 4096).ok()?;
    Some((img.width, img.height, img.rgba))
}

fn decode_library_still(root: &Path, rel_path: &str) -> Option<(u32, u32, Vec<u8>)> {
    let mut library = bfe_content_native::textures::Library::new(root, false, 1024, 0).ok()?;
    let index = library.load(rel_path).ok()?;
    let image = library.images.get(index)?;
    let bytes = (image.width as usize)
        .checked_mul(image.height as usize)?
        .checked_mul(4)?;
    let pixels = image.data.get(..bytes)?.to_vec();
    Some((image.width, image.height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn async_picture_cache_decodes_png_off_thread() {
        let dir = std::env::temp_dir().join(format!("bfe-pic-cache-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let png_path = dir.join("sample.png");
        {
            let file = std::fs::File::create(&png_path).unwrap();
            let mut encoder = png::Encoder::new(file, 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255u8; 16]).unwrap();
        }
        let path_str = png_path.to_string_lossy().into_owned();
        let mut cache = AsyncPictureCache::new(None);
        assert!(matches!(cache.get_file(&MovieLibrary::default(), &path_str), PictureLookup::Pending));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut decoded = None;
        while Instant::now() < deadline {
            cache.poll();
            if let PictureLookup::Ready(img) = cache.get_file(&MovieLibrary::default(), &path_str) {
                decoded = img;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let img = decoded.expect("PNG decoded asynchronously");
        assert_eq!(img.size().width, 2);
        assert_eq!(img.size().height, 2);
        // A flyover's url gives a frame of the movie in the player's own game folder.
        let film = dir.join("film.bik");
        std::fs::write(&film, include_bytes!("../../../../tests/fixtures/video/pattern.bik")).unwrap();
        let mut movies = MovieLibrary::default();
        movies.insert("far1fly", Source { length: std::fs::metadata(&film).unwrap().len(), path: film, offset: 0 });
        let mut size = |url: &str| loop {
            cache.poll();
            if let PictureLookup::Ready(image) = cache.get_file(&movies, url) {
                break image.map(|i| (i.size().width, i.size().height));
            }
            assert!(Instant::now() < deadline, "{url} was never answered");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(size("/common/shell/movies/far1fly.bik"), Some((32, 24)));
        assert_eq!(size("/common/shell/movies/gone.bik"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
