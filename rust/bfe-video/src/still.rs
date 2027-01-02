//! One frame of a movie as a picture: the 2004 game shows a map by its flyover, so the map lists
//! show a frame of the same film.
use crate::Source;

/// A decoded frame, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Still {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// How far into the movie to look, and the time between two frames looked at (seconds).
const SEARCH: f64 = 12.;
const EVERY: f64 = 0.5;
/// The luma samples read are this many pixels apart.
const STRIDE: usize = 4;
/// The luma of black in the movies' limited range.
const BLACK: f32 = 16.;

// Limit decoder allocations before opening a flyover. The game uses at most 720x480.
// The file size bounds a single packet even when the declared largest packet is wrong.
pub(super) fn fits_preview(header: &[u8; 44]) -> bool {
    let field = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    field(4) <= (64 << 20) - 8 && field(8) <= 36_000
        && field(20) <= 1280 && field(24) <= 720 && field(40) <= 8
}

/// The frame of the movie's first seconds that shows the most: the contrast of its brightness times
/// the detail in it. Flyovers open black, fade between shots and pass over bare ground, so no fixed
/// time suits them all. `None` when the movie cannot be read or shows nothing.
pub fn still(source: &Source) -> Option<Still> {
    let mut movie = crate::decoder(source, true).ok()?;
    let mut best: Option<(f32, u32, u32, [Vec<u8>; 3])> = None;
    let mut planes: [Vec<u8>; 3] = Default::default();
    let mut next = 0.;
    // A damaged end leaves what was read before it.
    // Bound work independently of the file's clock (12 seconds at up to 60 fps).
    for _ in 0..=720 {
        let Ok(Some(frame)) = movie.next_frame() else { break };
        if frame.damaged || frame.time > SEARCH {
            break;
        }
        if frame.time + 1e-6 < next {
            continue;
        }
        next += EVERY;
        frame.picture.copy_i420(&mut planes);
        let (width, height) = (frame.picture.width, frame.picture.height);
        let shows = interest(&planes[0], width as usize, height as usize);
        if shows > best.as_ref().map_or(0., |(most, ..)| *most) {
            let kept = best.take().map_or_else(Default::default, |(.., planes)| planes);
            best = Some((shows, width, height, std::mem::replace(&mut planes, kept)));
        }
    }
    let (_, width, height, planes) = best?;
    let rgba = to_rgba(&planes, width as usize, height as usize)?;
    // Letterbox edges and compression noise alone can score contrast during a fade.
    // Require visible colour in at least a tenth of the sampled pixels.
    let pixels = rgba.as_chunks::<4>().0.iter().step_by(STRIDE);
    let required = pixels.len().div_ceil(10);
    if pixels.filter(|p| p[0].max(p[1]).max(p[2]) >= 40).take(required).count() < required {
        return None;
    }
    Some(Still { width, height, rgba })
}

fn interest(luma: &[u8], width: usize, height: usize) -> f32 {
    let at = |x: usize, y: usize| luma.get(y * width + x).copied().map_or(0., f32::from);
    let (mut count, mut sum, mut squares, mut detail) = (0f32, 0f32, 0f32, 0f32);
    for y in (STRIDE..height).step_by(STRIDE) {
        for x in (STRIDE..width).step_by(STRIDE) {
            let v = at(x, y);
            count += 1.;
            sum += v;
            squares += v * v;
            detail += (v - at(x - STRIDE, y)).abs() + (v - at(x, y - STRIDE)).abs();
        }
    }
    if count == 0. {
        return 0.;
    }
    let mean = sum / count;
    if mean < BLACK + 4. {
        return 0.;
    }
    let contrast = (squares / count - mean * mean).max(0.).sqrt();
    // A flat picture that is not black still counts for a little.
    contrast * detail / count + (mean - BLACK).max(0.) * 1e-3
}

/// BT.601 limited range, as the menus' movie shaders convert it.
fn to_rgba([luma, blue, red]: &[Vec<u8>; 3], width: usize, height: usize) -> Option<Vec<u8>> {
    let half = width.div_ceil(2);
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let l = (f32::from(*luma.get(y * width + x)?) - BLACK) * (255. / 219.);
            let c = y / 2 * half + x / 2;
            let u = (f32::from(*blue.get(c)?) - 128.) * (255. / 224.);
            let v = (f32::from(*red.get(c)?) - 128.) * (255. / 224.);
            let rgb = [l + 1.402 * v, l - 0.344_136 * u - 0.714_136 * v, l + 1.772 * u];
            rgba.extend(rgb.map(|value| value.round() as u8));
            rgba.push(255);
        }
    }
    Some(rgba)
}

impl Still {
    /// The middle of the picture in the shape `width` to `height`, so that a window filled with it
    /// shows it unstretched. The films have a black edge of a few pixels at the sides: it is left out.
    pub fn cropped(self, width: u32, height: u32) -> Self {
        let (full, h) = (self.width as usize, self.height as usize);
        let edge = full / 64;
        let w = full - 2 * edge;
        let shape = width.max(1) as f32 / height.max(1) as f32;
        let cw = ((h as f32 * shape).round() as usize).clamp(1, w.max(1));
        let ch = ((w as f32 / shape).round() as usize).clamp(1, h.max(1));
        let (left, top) = (edge + (w - cw) / 2, (h - ch) / 2);
        let rgba = self.rgba.chunks_exact((full * 4).max(4)).skip(top).take(ch)
            .flat_map(|row| &row[left * 4..(left + cw) * 4]).copied().collect();
        Self { width: cw as u32, height: ch as u32, rgba }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_movie_gives_a_picture_and_a_missing_or_damaged_one_none() {
        let dir = std::env::temp_dir().join(format!("bfe-video-still-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.bin");
        let film = crate::tests::PATTERN;
        std::fs::write(&path, [b"before it".as_slice(), film].concat()).unwrap();
        let source = Source { path, offset: 9, length: film.len().try_into().unwrap() };
        let picture = still(&source).unwrap();
        assert_eq!((picture.width, picture.height, picture.rgba.len()), (32, 24, 32 * 24 * 4));
        // The film's first frame is one colour throughout.
        let colour = to_rgba(&[vec![20], vec![60], vec![200]], 1, 1).unwrap();
        assert!(picture.rgba.as_chunks::<4>().0.iter().all(|p| colour == p), "{:?}", &picture.rgba[..4]);
        assert_eq!(still(&source), Some(picture));
        assert_eq!(still(&Source { offset: 3, ..source.clone() }), None);
        assert_eq!(still(&Source { length: source.length - 1, ..source.clone() }), None);
        for (at, over) in [(4, 64_u32 << 20), (8, 36_001), (20, 1281), (24, 721), (40, 9)] {
            let mut head: [u8; 44] = film[..44].try_into().unwrap();
            head[at..at + 4].copy_from_slice(&over.to_le_bytes());
            assert!(!fits_preview(&head));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(still(&source), None);
    }

    #[test]
    #[ignore = "requires a game install in BFE_GAME_DIR"]
    fn every_real_flyover_gives_a_picture_when_the_game_is_there() {
        // Local check, as the movies' own: BFE_GAME_DIR names a game install.
        let game = std::env::var_os("BFE_GAME_DIR").expect("set BFE_GAME_DIR to run this test");
        let library = crate::MovieLibrary::open(bfe_family::GameFamily::Swbf1, None, &[game.into()]);
        for map in ["bes1", "bes2", "end1", "geo1", "hot1", "kam1", "kas1", "kas2", "nab1", "nab2", "rhn1", "rhn2", "tat1", "tat2", "tat3", "yav1", "yav2"] {
            let start = std::time::Instant::now();
            let Some(source) = library.resolve(&format!("{map}fly")) else { continue };
            let picture = still(&source).unwrap_or_else(|| panic!("{map}: no picture"));
            let mean = picture.rgba.as_chunks::<4>().0.iter().map(|p| f32::from(p[1])).sum::<f32>() / (picture.rgba.len() / 4) as f32;
            eprintln!("{map}: {}x{}, green {mean:.0}, {:.0} ms", picture.width, picture.height, start.elapsed().as_secs_f64() * 1000.);
            assert!(mean > 12., "{map} is too dark: {mean}");
            assert!(still(&source).as_ref() == Some(&picture), "{map} changed between reads");
        }
    }

    #[test]
    fn the_fullest_frame_wins_over_black_flat_and_dim_ones() {
        let picture = |low: u8, high: u8| (0..64 * 64).map(|i| if (i / 8 + i / 512) % 2 == 0 { low } else { high }).collect::<Vec<u8>>();
        let shows = |luma: &[u8]| interest(luma, 64, 64);
        assert_eq!(shows(&picture(16, 16)), 0.);
        assert_eq!(shows(&picture(16, 20)), 0.);
        assert!(shows(&picture(200, 200)) > 0. && shows(&picture(200, 200)) < shows(&picture(20, 40)));
        assert!(shows(&picture(20, 40)) < shows(&picture(20, 180)));
        assert_eq!(interest(&[], 0, 0), 0.);
    }

    #[test]
    fn below_black_is_not_a_picture() {
        let noise = (0..4096).map(|i| 15 + ((i / 4) % 2) as u8).collect::<Vec<_>>();
        assert_eq!(interest(&noise, 64, 64), 0.);
    }

    #[test]
    fn colours_follow_the_movie_shaders() {
        let one = |y, u, v| to_rgba(&[vec![y; 4], vec![u], vec![v]], 2, 2).unwrap()[..4].to_vec();
        assert_eq!(one(16, 128, 128), [0, 0, 0, 255]);
        assert_eq!(one(235, 128, 128), [255, 255, 255, 255]);
        assert_eq!(one(81, 90, 240), [254, 0, 0, 255]);
    }

    #[test]
    fn a_crop_keeps_the_middle() {
        let made = || Still { width: 6, height: 4, rgba: (0..24u8).flat_map(|i| [i, 0, 0, 255]).collect() };
        let reds = |s: Still| (s.width, s.height, s.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect::<Vec<_>>());
        assert_eq!(reds(made().cropped(1, 1)), (4, 4, vec![1, 2, 3, 4, 7, 8, 9, 10, 13, 14, 15, 16, 19, 20, 21, 22]));
        assert_eq!(reds(made().cropped(300, 100)), (6, 2, (6..18).collect()));
        assert_eq!(made().cropped(3, 2), made());
        let film = Still { width: 130, height: 1, rgba: (0..130u8).flat_map(|i| [i, 0, 0, 255]).collect() };
        assert_eq!(reds(film.cropped(126, 1)), (126, 1, (2..128).collect()));
    }
}
