//! Pack the published colour and motion records together. The colour
//! stream is split and distance sorted, while motion stays in launch order.
use super::SkyPhase;
use bfe_environment::{
    layout::{sky_frame as sf, sky_result as sr},
    sky::Sky,
};
use std::ops::Range;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Pose {
    pub matrix: [f32; 16],
    pub look: [f32; 4],      // fade, haze, beyond reach, draw scale
    pub motion: [f32; 4],    // previous minus current in world space, shown
    pub eye_reach: [f32; 4], // centre of the shared placement and far distance
}

#[derive(Default)]
pub(super) struct Flights {
    pub poses: Vec<Pose>,
    pub ranges: Vec<[Range<u32>; 2]>,
    headings: Vec<usize>,
}

impl Flights {
    pub fn clear(&mut self) {
        self.poses.clear();
        self.ranges.clear();
    }

    pub fn counts(&self) -> [usize; 2] {
        std::array::from_fn(|i| self.ranges.iter().map(|pair| pair[i].len()).sum())
    }

    pub fn publish(&mut self, phase: &SkyPhase) {
        self.clear();
        let Some(sky) = &phase.sky else { return };
        let frame = &phase.frame;
        let eye_reach = [sf::EYE, sf::EYE + 1, sf::EYE + 2, sf::FAR].map(|i| frame[i] as f32);
        if !eye_reach.iter().all(|n| n.is_finite()) {
            return;
        }
        let flying = frame[sf::DT] > 0.;
        for (class, row) in phase
            .result
            .as_chunks::<{ sr::STRIDE }>()
            .0
            .iter()
            .enumerate()
        {
            if row[sr::ON] == 0. {
                self.ranges.push(Default::default());
                continue;
            }
            let motion = Motion::new(sky, class, &mut self.headings, flying);
            let mut ranges = [0..0, 0..0];
            for (i, field) in [sr::SOLIDS, sr::FADINGS].into_iter().enumerate() {
                let begin = self.poses.len() as u32;
                let matrices = sky.array(class, 2 * i).as_chunks::<16>().0;
                let looks = sky.array(class, 2 * i + 1).as_chunks::<4>().0;
                for (&matrix, &look) in matrices.iter().zip(looks).take(row[field] as usize) {
                    if look[3] <= 0. || !matrix.iter().chain(&look).all(|n| n.is_finite()) {
                        continue;
                    }
                    self.poses.push(Pose {
                        matrix,
                        look,
                        motion: motion.offset(&matrix, look, eye_reach),
                        eye_reach,
                    });
                }
                ranges[i] = begin..self.poses.len() as u32;
            }
            self.ranges.push(ranges);
        }
    }
}

struct Motion<'a> {
    now: &'a [[f32; 16]],
    previous: &'a [[f32; 16]],
    shown: &'a [f32],
    headings: &'a [usize],
}

impl<'a> Motion<'a> {
    fn new(sky: &'a Sky, class: usize, headings: &'a mut Vec<usize>, flying: bool) -> Self {
        let now = sky.array(class, 4).as_chunks::<16>().0;
        let previous = sky.array(class, 5).as_chunks::<16>().0;
        let shown = sky.array(class, 6);
        headings.clear();
        if flying {
            headings.extend((0..now.len()).filter(|&i| shown[i] != 0.));
            headings.sort_unstable_by(|&a, &b| now[a][0].total_cmp(&now[b][0]));
        }
        Self {
            now,
            previous,
            shown,
            headings,
        }
    }

    // A ship never turns in flight. Match its heading AND centre at the
    // published scale, allowing for the independent f64 -> f32 roundings.
    // Looking up the draw ordinal directly swaps velocity when ships cross
    // or move between the solid and fading lists. A relaunch resets both
    // poses. Ambiguous matches and pauses keep just the eye's own motion.
    fn offset(&self, drawn: &[f32; 16], look: [f32; 4], eye: [f32; 4]) -> [f32; 4] {
        if look[0] < 0.5 {
            return [0.; 4];
        }
        let still = [0., 0., 0., 1.];
        let scale = look[3];
        let tol = 4. * f32::EPSILON * scale;
        let heading = |i: usize| self.now[i][0] * scale;
        let start = self
            .headings
            .partition_point(|&i| heading(i) < drawn[0] - tol);
        let mut found = None;
        for &i in &self.headings[start..] {
            if heading(i) > drawn[0] + tol {
                break;
            }
            let now = &self.now[i];
            if (now[8] * scale - drawn[8]).abs() > tol {
                continue;
            }
            let same = (0..3).all(|axis| {
                let p = now[12 + axis];
                let expected = eye[axis] + (p - eye[axis]) * scale;
                let margin = 8. * f32::EPSILON * (1. + eye[axis].abs() + (p * scale).abs());
                (expected - drawn[12 + axis]).abs() <= margin
            });
            if same && found.replace(i).is_some() {
                return still;
            }
        }
        let Some(i) = found else { return still };
        let delta = |k: usize| self.previous[i][k] - self.now[i][k];
        let offset = [delta(12), delta(13), delta(14), self.shown[i]];
        if offset.iter().all(|v| v.is_finite()) {
            offset
        } else {
            still
        }
    }
}
