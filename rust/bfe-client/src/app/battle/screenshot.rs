//! A single frame in flight. Only the renderer readback runs on the game thread.
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
    thread::{self, JoinHandle},
    time::{Instant, SystemTime},
};

#[derive(Default)]
pub(super) struct Screenshots {
    pending: bool,
    worker: Option<JoinHandle<Result<(), String>>>,
    notice: Option<(&'static str, Option<Instant>)>,
}

impl Screenshots {
    pub fn request(&mut self) {
        self.reap_finished();
        if self.worker.is_none() {
            self.pending = true;
            // Keep the previous notification out of the next picture.
            self.notice = None;
        }
    }

    pub fn take_request(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }

    /// A menu or focus change may cover the view between keydown and draw.
    /// Don't save that screen or take a surprise picture when play resumes.
    pub fn frame(&mut self, visible: bool) -> (bool, Option<&'static str>) {
        let requested = self.take_request();
        if !visible {
            if requested {
                self.notice = Some(("Screenshot cancelled", None));
            }
            return (false, None);
        }
        (requested, self.message())
    }

    pub fn capture(&mut self, pixels: Result<Vec<u8>, String>, size: [i32; 2], profile: &Path) {
        let dir = profile.join("screenshots");
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let result = pixels.and_then(|frame| {
            thread::Builder::new()
                .name("screenshot".into())
                .spawn(move || {
                    let name = format!("battle-{}-{:03}", stamp.as_secs(), stamp.subsec_millis());
                    save(&dir, &name, frame, size).map_err(|e| e.to_string())
                })
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => self.finished(Err(error)),
        }
    }

    fn finished(&mut self, result: Result<(), String>) {
        let message = match result {
            Ok(()) => "Screenshot saved",
            Err(error) => {
                eprintln!("Could not save screenshot: {error}");
                "Could not save screenshot"
            }
        };
        self.notice = Some((message, None));
    }

    fn finish(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.finished(
                worker
                    .join()
                    .unwrap_or_else(|_| Err("encoder stopped".into())),
            );
        }
    }

    fn reap_finished(&mut self) {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.finish();
        }
    }

    fn message(&mut self) -> Option<&'static str> {
        self.reap_finished();
        let (message, started) = self.notice.as_mut()?;
        if started.get_or_insert_with(Instant::now).elapsed().as_secs() >= 2 {
            self.notice = None;
            return None;
        }
        Some(*message)
    }
}

impl Drop for Screenshots {
    fn drop(&mut self) {
        // A quit immediately after taking a picture must not truncate the PNG.
        self.finish();
    }
}

fn save(dir: &Path, name: &str, mut pixels: Vec<u8>, size: [i32; 2]) -> io::Result<()> {
    let [width, height] = size.map(|v| u32::try_from(v).unwrap_or_default());
    let stride = (width as usize).checked_mul(4).unwrap_or_default();
    if stride == 0 || height == 0 || stride.checked_mul(height as usize) != Some(pixels.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid screenshot dimensions",
        ));
    }
    // Scene::pixels supplies bottom-up RGBA. The window is opaque even when
    // a pass left a different value in the alpha channel.
    let half = height as usize / 2 * stride;
    let (bottom, rest) = pixels.split_at_mut(half);
    for (a, b) in bottom
        .chunks_exact_mut(stride)
        .zip(rest.rchunks_exact_mut(stride))
    {
        a.swap_with_slice(b);
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut out = BufWriter::new(&mut file);
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut png = encoder.write_header()?;
        png.write_image_data(&pixels)?;
        png.finish()?;
        out.flush()?;
    }
    // Publish only a complete file. Two windows may capture in the same millisecond.
    let mut path = dir.join(format!("{name}.png"));
    for suffix in 1..=100 {
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
                file = e.file;
                path = dir.join(format!("{name}-{suffix}.png"));
            }
            Err(e) => return Err(e.error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_the_idle_capture_and_notice_does_not_allocate() {
        let mut shots = Screenshots::default();
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            assert_eq!(shots.message(), None);
            shots.finished(Ok(()));
            assert_eq!(shots.message(), Some("Screenshot saved"));
            shots.request();
            assert_eq!(shots.message(), None);
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn publishes_upright_full_size_opaque_pixels_without_replacing_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join("test.png");
        fs::write(&previous, b"keep").unwrap();
        let bottom_up = vec![0, 0, 255, 0, 0, 255, 0, 100, 255, 0, 0, 255];
        save(dir.path(), "test", bottom_up, [1, 3]).unwrap();
        assert_eq!(fs::read(previous).unwrap(), b"keep");
        let bytes = fs::read(dir.path().join("test-1.png")).unwrap();
        let mut reader = png::Decoder::new(io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut image = [0; 12];
        let info = reader.next_frame(&mut image).unwrap();
        assert_eq!((info.width, info.height), (1, 3));
        assert_eq!(image, [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn every_notice_fits_the_stats_line_in_letters_the_game_fonts_have() {
        // Both games' fonts stop at Latin-1: a typographic apostrophe would come from ours.
        for file in [
            include_str!("../catalogue-de.json"),
            include_str!("../catalogue-fr.json"),
        ] {
            let words: std::collections::BTreeMap<String, String> =
                serde_json::from_str(file).unwrap();
            for notice in [
                "Screenshot saved",
                "Screenshot cancelled",
                "Could not save screenshot",
            ] {
                let text = &words[notice];
                assert!(text.chars().all(|c| u8::try_from(c).is_ok()), "{text}");
                assert!(text.chars().count() <= 64, "{text}");
            }
        }
    }

    #[test]
    fn one_readback_per_request_and_errors_stay_local() {
        let profile = tempfile::tempdir().unwrap();
        let mut shots = Screenshots::default();
        shots.request();
        shots.request();
        assert!(shots.take_request());
        assert!(!shots.take_request());
        shots.capture(Err("lost surface".into()), [1, 1], profile.path());
        assert_eq!(shots.message(), Some("Could not save screenshot"));
        shots.capture(Ok(vec![0; 4]), [i32::MAX, i32::MAX], profile.path());
        shots.finish();
        assert_eq!(shots.message(), Some("Could not save screenshot"));
        let dir = profile.path().join("screenshots");
        assert!(!dir.exists());
        fs::write(&dir, b"keep").unwrap();
        shots.capture(Ok(vec![0; 4]), [1, 1], profile.path());
        shots.finish();
        assert_eq!(shots.message(), Some("Could not save screenshot"));
        assert_eq!(fs::read(dir).unwrap(), b"keep");
    }

    #[test]
    fn covering_the_view_before_draw_cancels_and_reports_on_return_to_play() {
        let mut shots = Screenshots::default();
        shots.request();
        assert_eq!(shots.frame(false), (false, None));
        assert_eq!(shots.frame(false), (false, None));
        assert_eq!(shots.notice, Some(("Screenshot cancelled", None)));
        assert_eq!(shots.frame(true), (false, Some("Screenshot cancelled")));
        shots.request();
        assert_eq!(shots.frame(true), (true, None));
    }

    #[test]
    fn the_next_press_reaps_a_completed_worker_before_the_next_hud_poll() {
        let (release, wait) = std::sync::mpsc::channel();
        let mut shots = Screenshots {
            worker: Some(thread::spawn(move || wait.recv().unwrap())),
            ..Default::default()
        };
        shots.request();
        let busy = shots.take_request();
        release.send(Ok(())).unwrap();
        assert!(!busy);
        while !shots.worker.as_ref().unwrap().is_finished() {
            thread::yield_now();
        }
        shots.request();
        assert!(shots.take_request());
        assert_eq!(shots.message(), None);
    }

    #[test]
    fn quitting_waits_for_the_single_save() {
        let profile = tempfile::tempdir().unwrap();
        let mut shots = Screenshots::default();
        shots.capture(Ok(vec![0; 4]), [1, 1], profile.path());
        drop(shots);
        assert_eq!(
            fs::read_dir(profile.path().join("screenshots"))
                .unwrap()
                .count(),
            1
        );
    }
}
