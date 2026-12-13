//! First-person rigs contain hands, forearms and held items. Complete the
//! headset view from the local player's animated mesh. The pose is common
//! to both eyes and never feeds the game camera or the simulation.
use super::{frame, source::Source, Actors, Batch, Draw, Vertex};
use smallvec::SmallVec;

#[cfg(test)]
mod tests;

type Point = [f64; 3];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Hidden,
    Leg,
    Chest,
    Collar,
}

impl Part {
    fn joint(name: &str) -> Self {
        match name {
            "bone_ribcage" | "bone_a_spine" | "bone_b_spine" | "bone_l_clavicle"
            | "bone_r_clavicle" => Self::Chest,
            "bone_pelvis" | "bone_root" | "bone_l_thigh" | "bone_r_thigh" | "bone_l_calf"
            | "bone_r_calf" | "bone_l_foot" | "bone_r_foot" | "bone_l_toe" | "bone_r_toe" => {
                Self::Leg
            }
            "bone_neck" | "bone_head" => Self::Collar,
            _ => Self::Hidden,
        }
    }
}

pub(super) struct Body {
    joints: SmallVec<[Part; 64]>,
    origin: Point,
    target: Point,
    yaw: [f64; 2],
    hip: f64,
    shoulders: [Point; 2],
}

fn distance_squared(a: Point, b: Point) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

impl Body {
    fn from_pose(
        names: &[String],
        joint: impl Fn(usize) -> Option<Point>,
        eye: Point,
        right: [f64; 2],
    ) -> Option<Self> {
        let index = |name| names.iter().position(|s| s == name);
        let hip = joint(index("bone_pelvis")?)?[1];
        index("bone_ribcage")?;
        let a = joint(index("bone_l_upperarm")?)?;
        let b = joint(index("bone_r_upperarm")?)?;
        let origin = [0, 1, 2].map(|i| (a[i] + b[i]) * 0.5);
        // No spectator, fallen body or broken rig can pull the arms away.
        let width = (b[0] - a[0]).hypot(b[2] - a[2]);
        if !(0.18..=0.78).contains(&width)
            || !(0.18..=0.85).contains(&(origin[1] - hip))
            || !(0. ..=0.8f64.powi(2)).contains(&distance_squared(origin, eye))
            || !(0.99..=1.01).contains(&right[0].hypot(right[1]))
        {
            return None;
        }

        // The third-person shoulder line turns into the stock and can cross
        // the camera. Bring the shoulders behind the untracked eye, retaining
        // a small lead on the support side. Pitch and tracked lean move only
        // the view. Feet remain planted at their original world coordinates.
        let angle = right[1].atan2(right[0]) - (b[2] - a[2]).atan2(b[0] - a[0]) + 0.1;
        let (sin, cos) = angle.sin_cos();
        if cos < 0. {
            return None;
        }
        let scale = (width / 0.46).clamp(0.8, 1.2);
        let back = 0.31 * scale;
        let target = [
            eye[0] - right[1] * back,
            eye[1] - 0.18 * scale,
            eye[2] + right[0] * back,
        ];
        let mut body = Self {
            joints: names.iter().map(|s| Part::joint(s)).collect(),
            origin,
            target,
            yaw: [sin, cos],
            hip,
            shoulders: [a, b],
        };
        body.shoulders = [a, b].map(|p| {
            // Finish inside the costume so a turned head cannot see a cap.
            let socket = body.position(p, 1.);
            [0, 1, 2].map(|i| {
                target[i] + 0.56 * (socket[i] - target[i]) - if i == 1 { 0.055 * scale } else { 0. }
            })
        });
        Some(body)
    }

    fn position(&self, point: Point, weight: f64) -> Point {
        let [x, y, z] = [0, 1, 2].map(|i| point[i] - self.origin[i]);
        let [sin, cos] = self.yaw;
        let turned = [cos * x - sin * z, y, cos * z + sin * x];
        [0, 1, 2].map(|i| point[i] + weight * (self.target[i] + turned[i] - point[i]))
    }

    fn fit(&self, v: &mut Vertex) {
        let p = v.position.map(f64::from);
        let t = ((p[1] - self.hip + 0.32) / (self.origin[1] - self.hip + 0.24)).clamp(0., 1.);
        let weight = t * t * (3. - 2. * t);
        if weight == 0. {
            return;
        }
        v.position = self.position(p, weight).map(|x| x as f32);
        let [sin, cos] = self.yaw;
        let [x, _, z] = v.normal.map(f64::from);
        v.normal[0] = (x + weight * (cos * x - sin * z - x)) as f32;
        v.normal[2] = (z + weight * (cos * z + sin * x - z)) as f32;
    }
}

#[derive(Default)]
pub(super) struct Scratch {
    parts: Vec<Part>,
    chest: Vec<u32>,
}

impl Scratch {
    pub(super) fn fit(&mut self, body: &Body, src: &Source, vertices: &mut [Vertex]) {
        self.parts.clear();
        for (v, skin) in vertices.iter_mut().zip(&src.skin) {
            let mut mass = [0.; 4];
            for (bone, w) in skin.joints.into_iter().zip(skin.weights) {
                let part = body
                    .joints
                    .get(usize::from(bone))
                    .copied()
                    .unwrap_or(Part::Hidden);
                mass[part as usize] += w;
            }
            let [_, leg, chest, head] = mass;
            let part = if leg + chest >= 0.5 {
                body.fit(v);
                if leg >= chest {
                    Part::Leg
                } else {
                    Part::Chest
                }
            } else if head > 0.5 {
                // Keep only the transition into the collar. Closing the opening
                // avoids seeing the ground through an empty torso from above.
                let [x, y, z] = body.target;
                v.position = [x, y + 0.055, z].map(|x| x as f32);
                v.normal = [0., 1., 0.];
                Part::Collar
            } else {
                Part::Hidden
            };
            self.parts.push(part);
        }
    }

    // Each eye uses the same X/Y projection for its body and arms. Split
    // at whole triangles so legs use scene depth and shoulders share the
    // shorter near plane of the hands without a seam.
    pub(super) fn append(&mut self, out: &mut Vec<u32>, base: u32, indices: &[u32]) -> u32 {
        self.chest.clear();
        for tri in indices.as_chunks::<3>().0 {
            let parts = tri.map(|i| self.parts[i as usize]);
            if parts.contains(&Part::Hidden) || parts == [Part::Collar; 3] {
                continue;
            }
            let triangle = tri.map(|i| base + i);
            if parts == [Part::Leg; 3] {
                out.extend(triangle);
            } else {
                self.chest.extend(triangle);
            }
        }
        let split = out.len() as u32;
        out.extend_from_slice(&self.chest);
        split
    }
}

pub(super) fn submit(mut draw: Draw, split: u32, draws: &mut Vec<Draw>) {
    if draw.indices.start < split {
        draws.push(Draw {
            indices: draw.indices.start..split,
            ..draw.clone()
        });
    }
    if split < draw.indices.end {
        draw.indices.start = split;
        draw.view = true;
        draw.side = 2;
        draws.push(draw);
    }
}

impl Actors {
    pub(crate) fn append_avatar(
        &mut self,
        input: &[f64],
        bones: &[f32],
        records: usize,
        names: &[String],
        joint: impl Fn(usize) -> Option<Point>,
    ) {
        if self.eyes.is_none() || records == 0 {
            return;
        }
        let Some(&eye) = input.get(frame::EYE..).and_then(|x| x.first_chunk::<3>()) else {
            return;
        };
        let right = [input[frame::VIEW], input[frame::VIEW + 8]];
        let Some(body) = Body::from_pose(names, joint, eye, right) else {
            return;
        };
        let first = self.draws.len();
        self.append(input, bones, 0..records, Batch::Avatar(&body));
        self.shoulders = self.draws[first..]
            .iter()
            .any(|d| d.view)
            .then_some(body.shoulders);
    }
}
