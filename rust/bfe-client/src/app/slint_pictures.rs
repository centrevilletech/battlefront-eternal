//! Off-thread cached picture decoder for Instant Action, Host, and Server Browser
//! map previews so changing selection or opening a screen never blocks the render thread.

use bfe_shell::{data::ShellData, movies::Source};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
};
use winit::window::Window;

enum PictureRequest {
    /// Decodes a PNG or lossless WebP file on disk (`data.map_pictures`).
    File { key: String, path: PathBuf },
    /// Decodes a frame of a map's flyover from the player's game folder.
    Movie { key: String, source: Source, fallback: Option<PathBuf> },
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

/// Non-blocking result of querying [`AsyncPictureCache`].
pub(super) enum PictureLookup {
    /// Ask again on the next redraw, when the worker finishes its current selection.
    Pending,
    /// Decode finished (`Some(image)` if readable, `None` if missing or invalid).
    Ready(Option<Image>),
}

/// Single-worker background decoder and UI-thread image cache shared across
/// Instant Action, Host Server, and Multiplayer `GAME INFO` previews.
pub(super) struct AsyncPictureCache {
    req_tx: mpsc::Sender<PictureRequest>,
    done_rx: mpsc::Receiver<DecodedPicture>,
    entries: VecDeque<(String, Option<Image>)>,
    busy: bool,
    discard: bool,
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
                while let Ok(req) = req_rx.recv() {
                    let (key, rgba) = match req {
                        PictureRequest::Movie { key, source, fallback } => {
                            let image = bfe_shell::movies::still(&source)
                                .map(|s| (s.width, s.height, s.rgba))
                                .or_else(|| fallback.as_deref().and_then(decode_file));
                            (key, image)
                        }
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
            entries: VecDeque::new(),
            busy: false,
            discard: false,
        }
    }

    /// A refreshed profile may reuse a path for a different map.
    pub(super) fn invalidate(&mut self) {
        self.entries.clear();
        self.discard = self.busy;
    }

    pub(super) fn busy(&self) -> bool { self.busy }

    pub(super) fn poll(&mut self) {
        if let Ok(done) = self.done_rx.try_recv() {
            self.busy = false;
            if std::mem::take(&mut self.discard) {
                return;
            }
            let image = done.rgba.and_then(|(w, h, pixels)| {
                let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
                let slice = pixels.get(..expected)?;
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(slice, w, h);
                Some(Image::from_rgba8(buf))
            });
            // Limit both missing keys and decoded RGBA pixels. A single 4096-square
            // picture fits the pixel budget by itself.
            let pixels = |image: &Image| image.size().width * image.size().height;
            let mut total = image.as_ref().map_or(0, pixels)
                + self.entries.iter().filter_map(|(_, i)| i.as_ref()).map(pixels).sum::<u32>();
            while self.entries.len() >= 64 || total > 16 << 20 {
                let Some((_, old)) = self.entries.pop_front() else { break };
                total -= old.as_ref().map_or(0, pixels);
            }
            self.entries.push_back((done.key, image));
        }
    }

    // Only the visible selection is requested on the redraw after a decode.
    // Holding one request at a time skips every map scrolled past in between.
    fn lookup(&mut self, key: String, request: impl FnOnce(String) -> PictureRequest) -> PictureLookup {
        if let Some((_, image)) = self.entries.iter().find(|(k, _)| *k == key) {
            return PictureLookup::Ready(image.clone());
        }
        if !self.busy {
            if self.req_tx.send(request(key)).is_err() {
                return PictureLookup::Ready(None);
            }
            self.busy = true;
        }
        PictureLookup::Pending
    }

    pub(super) fn get_file(&mut self, data: &ShellData, path: &str) -> PictureLookup {
        self.lookup(format!("file:{path}"), |key| match data.picture_movies.get(path) {
            Some((source, fallback)) => PictureRequest::Movie {
                key, source: source.clone(), fallback: fallback.as_ref().map(PathBuf::from),
            },
            None => PictureRequest::File { key, path: PathBuf::from(path) },
        })
    }

    pub(super) fn get_still(&mut self, still_key: &str, root: &Path, rel_path: &str) -> PictureLookup {
        self.lookup(format!("still:{still_key}"), |key| PictureRequest::LibraryStill {
            key,
            root: root.to_path_buf(),
            rel_path: rel_path.to_string(),
        })
    }
}

fn decode_file(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = bfe_content::files::read_file(path, 64 << 20).ok()?;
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

    /// How long one wait for the picture worker may take before the test gives up: only a
    /// guard against a worker that stopped, as on a busy computer each lookup of a missing
    /// file has been seen to take a tenth of a second.
    const GUARD: Duration = Duration::from_secs(60);

    #[test]
    fn scrolling_keeps_a_bounded_list() {
        let mut cache = AsyncPictureCache::new(None);
        let data = ShellData::default();
        for n in 0..1000 {
            let _ = cache.get_file(&data, &format!("missing-{n}"));
        }
        assert!(cache.busy && cache.entries.is_empty());
        cache.invalidate();
        let deadline = Instant::now() + GUARD;
        while cache.busy {
            assert!(Instant::now() < deadline, "the discarded lookup was never answered");
            cache.poll();
            std::thread::yield_now();
        }
        assert!(cache.entries.is_empty());
        let deadline = Instant::now() + GUARD;
        for n in 0..100 {
            let key = format!("missing-{n}");
            while matches!(cache.get_file(&data, &key), PictureLookup::Pending) {
                cache.poll();
                assert!(Instant::now() < deadline, "{n} of 100 lookups answered in {GUARD:?}");
                std::thread::yield_now();
            }
        }
        assert_eq!(cache.entries.len(), 64);
    }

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
        assert!(matches!(cache.get_file(&ShellData::default(), &path_str), PictureLookup::Pending));
        let deadline = Instant::now() + GUARD;
        let mut decoded = None;
        while Instant::now() < deadline {
            cache.poll();
            if let PictureLookup::Ready(img) = cache.get_file(&ShellData::default(), &path_str) {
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
        let mut data = ShellData::default();
        let source = Source { length: std::fs::metadata(&film).unwrap().len(), path: film, offset: 0 };
        data.picture_movies.insert("/common/shell/movies/far1fly.bik".into(), (source.clone(), None));
        data.picture_movies.insert("partial".into(), (Source { length: 10, ..source }, Some(path_str)));
        let mut size = |url: &str| {
            let deadline = Instant::now() + GUARD;
            loop {
                cache.poll();
                if let PictureLookup::Ready(image) = cache.get_file(&data, url) {
                    break image.map(|i| (i.size().width, i.size().height));
                }
                assert!(Instant::now() < deadline, "{url} was never answered");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(size("/common/shell/movies/far1fly.bik"), Some((32, 24)));
        assert_eq!(size("/common/shell/movies/gone.bik"), None);
        assert_eq!(size("partial"), Some((2, 2)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
