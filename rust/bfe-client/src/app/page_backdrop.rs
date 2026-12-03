//! MovieBackdrop/SideMovie. Each side keeps playing
//! beneath every page; a screen without its own movie must not clear it.
//!
//! Which game's movies each side plays follows what the player owns and has prepared ([`plan`]):
//! the 2004 game's alone as before (Clone Wars on the left, Galactic Civil War on the right);
//! with the 2005 game's list of its menu movies prepared too, the 2004 movies on the left and the
//! 2005 ones on the right; the 2005 game's alone on both sides, each its own movies.
use bfe_shell::{
    data::{MovieClip, ScreenMovie},
    movies::{MovieLibrary, MoviePlayer},
    page::FrameTexture,
};

// SIDES and CROSS. The existing decoder and compositor own
// frame recycling, sharpening and fades, independently of menu transitions.
const SIDES: [[&str; 3]; 2] = [
    ["republic_win", "republic_base", "cis_win"],
    ["imperial_win", "rebel_base", "rebel_win"],
];
const CROSS: f64 = 1.2;

/// The game whose movies a side plays: an index into the libraries the menu passes
/// (`[2004, 2005]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Game {
    #[default]
    Bf1,
    Bf2,
}

/// The movies each side plays, by game, in order.
pub(super) fn plan(libraries: [&MovieLibrary; 2]) -> [(Game, Vec<String>); 2] {
    let [bf1, bf2] = libraries;
    let url = |name: &str| format!("/common/shell/movies/{name}.bik");
    let own: [Vec<String>; 2] = SIDES.map(|names| {
        names.iter().filter(|name| bf1.resolve(&url(name)).is_some()).map(|name| (*name).to_string()).collect()
    });
    let newer: Vec<String> = bf2.backdrop().iter().filter(|name| bf2.resolve(&url(name)).is_some()).cloned().collect();
    if newer.is_empty() {
        return own.map(|names| (Game::Bf1, names));
    }
    if own.iter().all(Vec::is_empty) {
        // One game: each side its own movies, every other one on the left starting at the list's top.
        let split: [Vec<String>; 2] =
            std::array::from_fn(|side| newer.iter().skip(side).step_by(2).cloned().collect());
        return if split[1].is_empty() {
            [(Game::Bf2, newer.clone()), (Game::Bf2, newer)]
        } else {
            split.map(|names| (Game::Bf2, names))
        };
    }
    // Both games: every 2004 movie on the left, the two eras in turn; the 2005 ones on the right.
    let [cw, gcw] = own;
    let mut left = Vec::new();
    for at in 0..cw.len().max(gcw.len()) {
        left.extend(cw.get(at).cloned());
        left.extend(gcw.get(at).cloned());
    }
    [(Game::Bf1, left), (Game::Bf2, newer)]
}

#[derive(Default)]
struct Side {
    game: Game,
    clips: Vec<MovieClip>,
    at: usize,
    queued_after: Option<u64>,
    aspect: f64,
    /// Movies passed over since one last played. At the length of the sequence (all of them
    /// broken) the side rests on the plain backdrop until `retry`.
    failures: usize,
    /// The layer that showed the side's last frame.
    shown: Option<u64>,
    /// The 2005 movies' own black bands (a wide picture in a 4:3 frame): the share of the height
    /// left out at the top and as much at the bottom, so the picture fills the side. None until a
    /// frame of a movie shows enough to tell.
    bands: Option<f64>,
    /// The movie playing has had its bands measured.
    measured: bool,
}

/// The share of a frame's height a letterboxed movie leaves black at the top and as much at the
/// bottom: rows whose brightest pixel is near black, counted in from both edges. None when the
/// frame is too dark to tell (a fade, a night scene); 0 when the picture reaches the edges.
fn letterbox(frame: &bfe_shell::movies::Frame) -> Option<f64> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let luma = &frame.planes[0];
    if width == 0 || height < 8 || luma.len() < width * height {
        return None;
    }
    let brightest = |row: usize| luma[row * width..(row + 1) * width].iter().copied().max().unwrap_or(0);
    if brightest(height / 2) < 64 {
        return None;
    }
    let dark = |row: &usize| brightest(*row) < 24;
    let top = (0..height / 4).take_while(dark).count();
    let bottom = (0..height / 4).map(|r| height - 1 - r).take_while(dark).count();
    let share = top.min(bottom) as f64 / height as f64;
    Some(if share >= 0.04 { share } else { 0. })
}
#[derive(Default)]
pub(super) struct PageBackdrop {
    sides: [Side; 2],
}
impl PageBackdrop {
    /// Starts both sides on what [`plan`] gives for `libraries` (`[2004, 2005]`).
    pub fn start(&mut self, libraries: [&MovieLibrary; 2], left: &mut MoviePlayer, right: &mut MoviePlayer) {
        for ((side, (game, names)), player) in self.sides.iter_mut().zip(plan(libraries)).zip([left, right]) {
            *side = Side { game, ..Side::default() };
            // Missing optional movies are skipped exactly as SideMovie's error
            // handler advances to the next name. No still image is substituted.
            side.clips = names
                .iter()
                .map(|name| MovieClip {
                    url: format!("/common/shell/movies/{name}.bik"),
                    fade_in: CROSS,
                    fade_out: CROSS,
                })
                .collect();
            if let Some(clip) = side.clips.first() {
                Self::play(player, libraries[game as usize], clip.clone());
            }
        }
    }
    /// What is owned or prepared changed (the 2005 game's list of menu movies came in): the sides
    /// whose plan changed cross-fade to it; the others play on. Returns whether any changed.
    pub fn follow(&mut self, libraries: [&MovieLibrary; 2], left: &mut MoviePlayer, right: &mut MoviePlayer) -> bool {
        let now = plan(libraries);
        let same = self.sides.iter().zip(&now).all(|(side, (game, names))| {
            side.game == *game
                && side.clips.len() == names.len()
                && side.clips.iter().zip(names).all(|(clip, name)| clip.url == format!("/common/shell/movies/{name}.bik"))
        });
        if !same {
            self.start(libraries, left, right);
        }
        !same
    }
    /// The library side `side` plays from.
    pub fn library<'a>(&self, side: usize, libraries: [&'a MovieLibrary; 2]) -> &'a MovieLibrary {
        libraries[self.sides[side].game as usize]
    }
    fn play(player: &mut MoviePlayer, movies: &MovieLibrary, clip: MovieClip) {
        player.play(
            movies,
            ScreenMovie {
                intro: None,
                loop_clip: Some(clip),
            },
            false,
            0.,
        );
    }
    pub fn update(
        &mut self,
        libraries: [&MovieLibrary; 2],
        dt: f64,
        left: &mut MoviePlayer,
        right: &mut MoviePlayer,
    ) {
        for (side, player) in self.sides.iter_mut().zip([left, right]) {
            let movies = libraries[side.game as usize];
            player.update(movies, dt);
            // A movie that cannot play is passed over, as SideMovie's error handler loads the next.
            let failed = std::mem::take(&mut player.failures) as usize;
            if failed > 0 {
                side.failures += failed;
                side.queued_after = None;
            }
            let retry = side.failures < side.clips.len();
            if player.idle() && retry {
                side.at = (side.at + 1) % side.clips.len();
                Self::play(player, movies, side.clips[side.at].clone());
            }
            let front = player
                .layers
                .iter()
                .flatten()
                .filter(|layer| layer.frame.is_some())
                .max_by_key(|layer| layer.serial);
            if let Some(layer) = front {
                let frame = layer.frame.as_ref().unwrap();
                side.aspect = f64::from(frame.width) / f64::from(frame.height.max(1));
                if side.shown != Some(layer.serial) {
                    side.shown = Some(layer.serial);
                    side.failures = 0;
                    side.measured = false;
                }
                // The 2004 movies fill their frames and are drawn as they always were. A new movie
                // keeps the last one's bands until one of its own frames tells.
                if side.game == Game::Bf2 && !side.measured {
                    if let Some(bands) = letterbox(frame) {
                        side.bands = Some(bands);
                        side.measured = true;
                    }
                }
                if side.clips.len() > 1
                    && retry
                    && frame.duration - frame.pts <= CROSS
                    && side.queued_after != Some(layer.serial)
                {
                    side.queued_after = Some(layer.serial);
                    side.at = (side.at + 1) % side.clips.len();
                    Self::play(player, movies, side.clips[side.at].clone());
                }
            }
        }
    }
    /// A new screen tries a side whose movies all failed again (a file may be back).
    pub fn retry(&mut self) {
        for side in &mut self.sides {
            side.failures = 0;
        }
    }
    /// Upscale at the movie's aspect, then crop as object-fit: cover does.
    /// This avoids stretching a 4:3 movie into a tall side panel.
    /// A letterboxed 2005 movie is upscaled taller by its bands, so the picture between them fills
    /// the side's height.
    pub fn output_size(&self, side: usize, size: [i32; 2]) -> [i32; 2] {
        let kept = 1. - 2. * self.sides[side].bands.unwrap_or(0.);
        let height = ((f64::from(size[1].max(1)) / kept).round() as i32).max(1);
        [
            ((height as f64 * self.sides[side].aspect.max(1.)).round() as i32).max(1),
            height,
        ]
    }
    pub fn frames(&self, handles: [u32; 2], size: [i32; 2]) -> [FrameTexture; 2] {
        let panel_aspect = f64::from(size[0].max(1)) * 0.56 / f64::from(size[1].max(1));
        std::array::from_fn(|side| {
            let bands = self.sides[side].bands.unwrap_or(0.);
            // The picture between the bands: wider for its height than the whole frame.
            let aspect = self.sides[side].aspect.max(1.) / (1. - 2. * bands);
            let visible = (panel_aspect / aspect).min(1.);
            FrameTexture {
                texture: handles[side],
                uv: [(1. - visible) / 2., bands, (1. + visible) / 2., 1. - bands],
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_shell::movies::Source;
    use std::path::PathBuf;

    const PATTERN: &[u8] = include_bytes!("../../../../tests/fixtures/video/pattern.bik");

    /// A library naming each side movie; `broken` ones point at a file that is not there.
    fn library(dir: &std::path::Path, broken: &[&str]) -> MovieLibrary {
        let good = dir.join("pattern.bik");
        std::fs::write(&good, PATTERN).unwrap();
        let mut library = MovieLibrary::default();
        for name in SIDES.concat() {
            let path = if broken.contains(&name) { dir.join("missing.bik") } else { good.clone() };
            library.insert(name, pattern_at(path));
        }
        library
    }

    /// The fixture movie as a whole file at `path`.
    fn pattern_at(path: PathBuf) -> Source {
        Source { path, offset: 0, length: PATTERN.len() as u64 }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-backdrop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Steps the backdrop for `seconds` of real time (the decoders run on their own threads).
    fn run(b: &mut PageBackdrop, movies: &MovieLibrary, players: &mut [MoviePlayer; 2], seconds: f64) {
        let start = std::time::Instant::now();
        let mut last = start;
        let none = MovieLibrary::default();
        while start.elapsed().as_secs_f64() < seconds {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let now = std::time::Instant::now();
            let [left, right] = players;
            b.update([movies, &none], now.duration_since(last).as_secs_f64(), left, right);
            last = now;
        }
    }

    /// A 2005 library whose prepared list names `count` backdrop movies (`v0`, `v1`, ...), and one
    /// listed movie the game folder lacks.
    fn newer(dir: &std::path::Path, count: usize) -> MovieLibrary {
        std::fs::create_dir_all(dir).unwrap();
        let good = dir.join("pattern.bik");
        std::fs::write(&good, PATTERN).unwrap();
        let names: Vec<String> = (0..count).map(|i| format!("v{i}")).collect();
        let mut library = MovieLibrary::default();
        for name in &names {
            library.insert(name, pattern_at(good.clone()));
        }
        let mut listed: Vec<&str> = names.iter().map(String::as_str).collect();
        listed.push("lacking");
        library.set_backdrop(&listed);
        library
    }

    fn named(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// One game's movies alone where only it is there; both games side by side.
    #[test]
    fn each_side_plays_the_games_the_player_has_prepared() {
        let dir = scratch("plan");
        let older = library(&dir, &[]);
        let none = MovieLibrary::default();
        let four = newer(&dir.join("four"), 4);
        let one = newer(&dir.join("one"), 1);
        assert_eq!(
            plan([&older, &none]),
            [(Game::Bf1, named(&SIDES[0])), (Game::Bf1, named(&SIDES[1]))],
            "2004 alone: as before"
        );
        assert_eq!(
            plan([&none, &four]),
            [(Game::Bf2, named(&["v0", "v2"])), (Game::Bf2, named(&["v1", "v3"]))],
            "2005 alone: each side its own movies"
        );
        assert_eq!(plan([&none, &one]), [(Game::Bf2, named(&["v0"])), (Game::Bf2, named(&["v0"]))]);
        assert_eq!(
            plan([&older, &four]),
            [
                (Game::Bf1, named(&["republic_win", "imperial_win", "republic_base", "rebel_base", "cis_win", "rebel_win"])),
                (Game::Bf2, named(&["v0", "v1", "v2", "v3"]))
            ],
            "both: 2004 on the left, 2005 on the right"
        );
        assert_eq!(plan([&none, &none]), [(Game::Bf1, Vec::new()), (Game::Bf1, Vec::new())]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A wide picture in a 4:3 frame: its black bands are measured, a dark frame is not taken for
    /// one, and a full picture keeps all of its height.
    #[test]
    fn a_letterboxed_movie_s_bands_are_measured_from_a_bright_frame() {
        let frame = |bands: usize, light: u8| {
            let (w, h) = (16usize, 120usize);
            let mut luma = vec![light; w * h];
            luma[..bands * w].fill(8);
            luma[(h - bands) * w..].fill(8);
            bfe_shell::movies::Frame {
                planes: [luma, vec![128; w * h / 4], vec![128; w * h / 4]],
                width: w as u32,
                height: h as u32,
                pts: 0.,
                duration: 1.,
                decode_ms: 0.,
            }
        };
        assert_eq!(letterbox(&frame(15, 200)), Some(0.125));
        assert_eq!(letterbox(&frame(15, 30)), None, "too dark to tell");
        assert_eq!(letterbox(&frame(0, 200)), Some(0.));
        assert_eq!(letterbox(&frame(2, 200)), Some(0.), "a thin dark edge is part of the picture");
    }

    /// The 2005 list arriving while the menu plays: only the side whose plan changed starts again.
    #[test]
    fn the_second_games_movies_join_without_a_restart() {
        let dir = scratch("follow");
        let older = library(&dir, &[]);
        let none = MovieLibrary::default();
        let four = newer(&dir.join("four"), 4);
        let mut b = PageBackdrop::default();
        let mut players = [MoviePlayer::default(), MoviePlayer::default()];
        let [left, right] = &mut players;
        b.start([&older, &none], left, right);
        assert!(!b.follow([&older, &none], left, right), "nothing new");
        assert!(b.follow([&older, &four], left, right));
        assert_eq!(b.sides[1].game, Game::Bf2);
        assert_eq!(b.sides[1].clips[0].url, "/common/shell/movies/v0.bik");
        assert!(std::ptr::eq(b.library(1, [&older, &four]), &four));
        assert!(!b.follow([&older, &four], left, right));
        drop(players);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A movie of the sequence that cannot be read is passed over: the side keeps playing.
    #[test]
    fn a_broken_movie_in_the_sequence_does_not_darken_the_side() {
        let dir = scratch("broken");
        let movies = library(&dir, &["republic_base", "rebel_base"]);
        let none = MovieLibrary::default();
        let mut b = PageBackdrop::default();
        let mut players = [MoviePlayer::default(), MoviePlayer::default()];
        {
            let [left, right] = &mut players;
            b.start([&movies, &none], left, right);
        }
        run(&mut b, &movies, &mut players, 4.0);
        for (side, player) in players.iter().enumerate() {
            assert!(player.has_frame(), "side {side} went dark");
        }
        // The decoders may still hold the files for a moment; Windows does not remove an open file.
        drop(players);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Every movie of a side unreadable: the side rests on the plain backdrop without trying
    /// again each frame, and the next screen tries again, playing once the files are back.
    #[test]
    fn a_side_whose_movies_all_fail_tries_again_on_the_next_screen() {
        let dir = scratch("gone");
        let movies = library(&dir, &[]);
        let none = MovieLibrary::default();
        let good = dir.join("pattern.bik");
        let away = dir.join("away.bik");
        std::fs::rename(&good, &away).unwrap();
        let mut b = PageBackdrop::default();
        let mut players = [MoviePlayer::default(), MoviePlayer::default()];
        {
            let [left, right] = &mut players;
            b.start([&movies, &none], left, right);
        }
        run(&mut b, &movies, &mut players, 1.0);
        for (side, player) in players.iter().enumerate() {
            assert!(player.idle() && !player.has_frame(), "side {side}");
            assert_eq!(b.sides[side].failures, 3);
        }
        std::fs::rename(&away, &good).unwrap();
        run(&mut b, &movies, &mut players, 0.5);
        assert!(players.iter().all(MoviePlayer::idle), "tried again before a screen change");
        b.retry();
        run(&mut b, &movies, &mut players, 1.5);
        for (side, player) in players.iter().enumerate() {
            assert!(player.has_frame(), "side {side} did not try again");
        }
        // The decoders may still hold the files for a moment; Windows does not remove an open file.
        drop(players);
        let _ = std::fs::remove_dir_all(dir);
    }
}
