//! The rain cover cache (RainCover): a small toroidal grid of
//! the height of the first roof or floor over each cell around the camera,
//! shared by every drop and flake. Only cells newly entered are asked of the
//! page's collision world, a few at a time; the shader clips what falls
//! below the cover.

/// A cell's key before it holds any: no real cell has it.
const NONE: i32 = 2147483647;
/// The height of a cell with no roof or floor under it.
pub const OPEN: f32 = -100000.0;
/// How far, m, the eye goes past its 32 m height band before the band
/// follows it.
const BAND_MARGIN: f64 = 8.0;

pub struct Cover {
    pub size: usize,
    pub cell: f64,
    /// The cache's heights: `size` squared of them in use, room for the
    /// largest size the owner will switch to.
    pub heights: Vec<f32>,
    keys_x: Vec<i32>,
    keys_z: Vec<i32>,
    /// The height band each cell was asked from.
    keys_band: Vec<f64>,
    band: Option<f64>,
    /// Cells asked of the collision world in the last update.
    pub queries: usize,
    /// Cells the last update left for later (its budget spent).
    pub pending: usize,
}

impl Cover {
    pub fn new(range: f64, size: usize) -> Cover {
        Cover::with_capacity(range, size, size)
    }

    /// A cache of `size` with room for one of up to `largest`, so a switch
    /// (`reset`) allocates nothing and the client's views stay valid.
    pub fn with_capacity(range: f64, size: usize, largest: usize) -> Cover {
        let mut cover = Cover {
            size,
            cell: 0.0,
            heights: vec![OPEN; largest * largest],
            keys_x: vec![NONE; largest * largest],
            keys_z: vec![NONE; largest * largest],
            keys_band: vec![f64::NAN; largest * largest],
            band: None,
            queries: 0,
            pending: 0,
        };
        cover.reset(range, size);
        cover
    }

    /// An empty cache of another range and size (a new RainCover).
    pub fn reset(&mut self, range: f64, size: usize) {
        self.size = size;
        self.cell = (range * 2.0 + 8.0) / size as f64;
        self.heights.fill(OPEN);
        self.keys_x.fill(NONE);
        self.keys_z.fill(NONE);
        self.keys_band.fill(f64::NAN);
        self.band = None;
        self.queries = 0;
    }

    /// The cells in use.
    pub fn cells(&self) -> usize {
        self.size * self.size
    }

    /// Asks for the cells now around `at` that the cache does not hold, at
    /// most `budget` of them (RainCover.update). `height(x, y, z)` is the
    /// page's answer for a cell: the first thing hit looking down 512 m from
    /// the point, or the water's level over it if higher. Returns whether
    /// every cell holds a height for its place, and whether any changed.
    ///
    /// The cells are asked from 160 m over the floor of the eye's 32 m height
    /// band. The band follows the eye only once it is BAND_MARGIN past it, so
    /// a jump, a roll or the camera looking up or down never moves it; and a
    /// cell asked from another band keeps its height until it is asked again
    /// (a few a frame), so a band change never leaves the cache without
    /// heights. (It used to forget every cell at once: the rain stopped
    /// until all of them were asked again, a sixth of a second each time the
    /// eye crossed a band, and for as long as it hovered at one.)
    pub fn update(&mut self, at: [f64; 3], budget: usize, height: &mut dyn FnMut(f64, f64, f64) -> f64) -> (bool, bool) {
        let band = match self.band {
            Some(band) if at[1] >= band * 32.0 - BAND_MARGIN && at[1] < band * 32.0 + 32.0 + BAND_MARGIN => band,
            _ => (at[1] / 32.0).floor(),
        };
        self.band = Some(band);
        let size = self.size as i64;
        let x0 = (at[0] / self.cell).floor() as i64 - size / 2;
        let z0 = (at[2] / self.cell).floor() as i64 - size / 2;
        let (mut changed, mut pending) = (false, 0);
        self.queries = 0;
        // The cells that hold another place (or none) first, then those whose
        // height was asked from another band.
        for placed in [false, true] {
            for z in z0..z0 + size {
                for x in x0..x0 + size {
                    let index = (z.rem_euclid(size) * size + x.rem_euclid(size)) as usize;
                    let here = self.keys_x[index] == x as i32 && self.keys_z[index] == z as i32;
                    if here != placed || (here && self.keys_band[index] == band) {
                        continue;
                    }
                    if self.queries >= budget {
                        pending += usize::from(!here);
                        continue;
                    }
                    self.heights[index] = height((x as f64 + 0.5) * self.cell, band * 32.0 + 160.0, (z as f64 + 0.5) * self.cell) as f32;
                    self.keys_x[index] = x as i32;
                    self.keys_z[index] = z as i32;
                    self.keys_band[index] = band;
                    self.queries += 1;
                    changed = true;
                }
            }
        }
        self.pending = pending;
        (pending == 0, changed)
    }
}

#[cfg(test)]
mod tests {
    use crate::layout::{weather_frame as wf, weather_result as wr};
    use crate::weather::{Impact, Weather};

    // One frame of Enhanced rain (range 40 m, a 32 by 32 cache) with the eye at `eye`: whether the drops are drawn.
    fn drawn(rain: &mut Weather, eye: [f64; 3], height: &mut dyn FnMut(f64, f64, f64) -> f64) -> bool {
        let mut frame = [0.0; wf::STRIDE];
        frame[wf::DT] = 1.0 / 60.0;
        frame[wf::POSITION..wf::POSITION + 3].copy_from_slice(&eye);
        let mut result = [0.0; wr::STRIDE];
        let mut cast = |_: f64, _: f64, _: f64| Impact { y: 30.0, normal: [0.0, 1.0, 0.0], water: false };
        rain.update(&frame, height, &mut cast, &mut result);
        result[wr::COVERED] != 0.0
    }

    #[test]
    fn the_rain_stays_while_the_eye_bobs_across_a_height_band() {
        // Kamino's platform: a soldier's eye a metre under 32 m, a jump takes it over, a roll under again. The
        // cache used to forget every cell each time the eye crossed 32 m, and the rain was not drawn until a
        // thousand cells were asked again, 96 a frame: while the eye kept crossing, it never came back.
        let mut rain = Weather::new(true, 40.0, 32);
        let mut floor = |_: f64, _: f64, _: f64| 30.0;
        for frame in 0..120 {
            let eye = [frame as f64 * 0.1, if (frame / 7) % 2 == 0 { 31.2 } else { 33.4 }, 4.0];
            assert!(drawn(&mut rain, eye, &mut floor), "frame {frame}: no rain at eye height {}", eye[1]);
        }
    }

    #[test]
    fn a_new_height_band_keeps_the_rain_while_its_cells_are_asked_again() {
        // A roof at 170 m is seen only from the higher band's cast (192 m); the old heights stand meanwhile.
        let mut rain = Weather::new(true, 40.0, 32);
        let mut roof = |_: f64, start: f64, _: f64| if start > 170.0 { 170.0 } else { 0.0 };
        assert!(drawn(&mut rain, [0.0, 10.0, 0.0], &mut roof));
        assert!(rain.cover.heights[..rain.cover.cells()].iter().all(|h| *h == 0.0));
        for frame in 0..11 {
            assert!(drawn(&mut rain, [0.0, 50.0, 0.0], &mut roof), "frame {frame} after the climb");
        }
        assert!(rain.cover.heights[..rain.cover.cells()].iter().all(|h| *h == 170.0), "every cell asked from the new band");
    }

    #[test]
    fn a_new_place_still_waits_for_its_cells() {
        // A respawn far away: the cells hold another place's heights, so the rain waits until they are asked.
        let mut rain = Weather::new(true, 40.0, 32);
        let mut floor = |_: f64, _: f64, _: f64| 0.0;
        assert!(drawn(&mut rain, [0.0, 10.0, 0.0], &mut floor));
        assert!(!drawn(&mut rain, [900.0, 10.0, 0.0], &mut floor));
        let frames = (1..20).find(|_| drawn(&mut rain, [900.0, 10.0, 0.0], &mut floor));
        assert_eq!(frames, Some(10), "1024 cells, 96 a frame");
    }
}
