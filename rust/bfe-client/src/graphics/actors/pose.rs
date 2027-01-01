//! Per-frame pose conversion. The live instance bank already contains the
//! animation, attachment, and network interpolation chosen by the game.
use super::{fold_bone, frame, map::Lighting, skin, source::Source, Row, Vertex, ViewLens};
use bfe_presentation::cameras::lens::Arms;
use bfe_render::{instances as draw, math};

pub(super) fn matrix(values: &[f64], at: usize) -> math::Mat4 {
    values[at..at + 16].try_into().expect("instance matrix")
}

/// The first normalized byte slot on dynamic actors carries the draw's
/// sun scale and pulls towards black and white. Gain follows lighting.
fn actor_look([sun, darken, lighten, brightness]: [f64; 4]) -> ([u8; 4], f32) {
    if [sun, darken, lighten, brightness] == [0.; 4] {
        // Treat an empty row as neutral. A fully suppressed sun has a
        // brightness of its own and must keep its zero sun scale.
        return ([0; 4], 1.);
    }
    let byte = |value: f64, fallback: u8| {
        if value.is_finite() {
            (value.clamp(0., 1.) * 255.).round() as u8
        } else {
            fallback
        }
    };
    let brightness = brightness as f32;
    (
        [byte(sun, 255), byte(darken, 0), byte(lighten, 0), 255],
        if brightness.is_finite() {
            brightness.max(0.)
        } else {
            1.
        },
    )
}

/// A selected lamp row already contains the gain. Otherwise the same four
/// bytes can carry it losslessly, without making a new material each frame.
/// Gain is nonnegative, so its sign bit can distinguish it from a row index.
fn lamp_or_gain(lamp: [u8; 4], brightness: f32) -> [u8; 4] {
    if lamp == [0; 4] && brightness != 1. {
        (brightness.to_bits() | 0x8000_0000).to_le_bytes()
    } else {
        lamp
    }
}

/// A projected eye for pre-skinning part selection. Copy just the two
/// matrices from each submitted eye; menu frames use the desktop camera.
pub(super) struct Lens {
    projection: math::Mat4,
    view: math::Mat4,
}

impl Lens {
    pub fn read(input: &[f64]) -> Self {
        Self {
            projection: matrix(input, frame::PROJECTION),
            view: matrix(input, frame::VIEW),
        }
    }

    fn volume(&self, arms: Option<ViewLens>, distant: Option<[f64; 2]>) -> Volume {
        let mut projection = arms.map_or(self.projection, |lens| lens.projection(&self.projection));
        if let Some([z, w]) = distant {
            projection[10] = z;
            projection[14] = w;
        }
        let view = self.view;
        Volume {
            frustum: math::Frustum::from_matrix(&math::mul(&projection, &view)),
            z: [view[2], view[6], view[10], view[14]],
        }
    }
}

struct Volume {
    frustum: math::Frustum,
    z: [f64; 4],
}

impl Volume {
    fn depth(&self, center: [f64; 3]) -> f64 {
        -(self.z[0] * center[0] + self.z[1] * center[1] + self.z[2] * center[2] + self.z[3])
    }
}

pub(super) struct Culling {
    primary: Volume,
    other: Option<Volume>,
    far: f64,
}

impl Culling {
    fn cameras(
        input: &[f64],
        eyes: Option<&[Lens; 2]>,
        arms: Option<Arms>,
        distant: Option<[f64; 2]>,
        far: f64,
    ) -> Self {
        let (primary, other) = match eyes {
            Some(pair) => {
                let [left, right] = pair
                    .each_ref()
                    .map(|eye| eye.volume(arms.map(|_| ViewLens::Headset), distant));
                (left, Some(right))
            }
            None => (Lens::read(input).volume(arms.map(ViewLens::Desktop), distant), None),
        };
        Self {
            primary,
            other,
            far,
        }
    }

    pub fn distant(input: &[f64], zw: [f64; 2], eyes: Option<&[Lens; 2]>) -> Self {
        Self::cameras(input, eyes, None, Some(zw), 0.)
    }

    pub fn new(
        input: &[f64],
        arms: Option<Arms>,
        eyes: Option<&[Lens; 2]>,
        fade: Option<[f64; 2]>,
    ) -> Self {
        let far = if arms.is_some() {
            ViewLens::FAR
        } else {
            fade.map_or(input[frame::FADE + 1], |range| range[1])
        };
        Self::cameras(input, eyes, arms, None, far)
    }

    pub fn depth(&self, center: [f64; 3], radius: f64) -> Option<f64> {
        self.depth_with_mirror(center, radius, None)
    }

    pub fn depth_with_mirror(
        &self,
        center: [f64; 3],
        radius: f64,
        reflected: Option<&[math::Frustum; 2]>,
    ) -> Option<f64> {
        // Fade is measured along the viewing axis in the shader. At a wide
        // optical edge, Euclidean distance can exceed it by several meters.
        let visible = |volume: &Volume| {
            let depth = volume.depth(center);
            ((self.far <= 0. || depth - radius <= self.far)
                && volume.frustum.sphere(&center, radius))
            .then_some(depth)
        };
        let depth = match (
            visible(&self.primary),
            self.other.as_ref().and_then(visible),
        ) {
            (Some(d), Some(e)) => Some(d.min(e)),
            (d, e) => d.or(e),
        };
        depth.or_else(|| {
            reflected
                .filter(|pair| pair.iter().any(|f| f.sphere(&center, radius)))
                .map(|_| self.primary.depth(center))
        })
    }
}

#[derive(PartialEq)]
struct Binding {
    first: usize,
    count: usize,
    inverse: math::Mat4,
    bind: math::Mat4,
}

#[derive(Default)]
pub(super) struct Palette {
    binding: Option<Binding>,
    matrices: Vec<[f32; 16]>,
}

/// One submitted instance, evaluated against the bones in its own bank.
pub(super) struct Pose<'a> {
    pub row: &'a Row,
    pub bones: &'a [f32],
    pub world: &'a math::Mat4,
    pub time: f32,
}

impl Palette {
    pub fn begin_bank(&mut self) {
        self.binding = None;
    }

    /// Adjacent material batches of a character share a palette. Reuse it
    /// within this bank only, since the same offsets hold new poses in the
    /// first-person pass and next frame.
    fn prepare(&mut self, row: &Row, bones: &[f32]) -> Option<&[[f32; 16]]> {
        let binding = Binding {
            first: row[draw::REC_BONE_AT] as usize,
            count: row[draw::REC_BONES] as usize,
            inverse: matrix(row, draw::REC_BIND_INVERSE),
            bind: matrix(row, draw::REC_BIND),
        };
        if self.binding.as_ref() != Some(&binding) {
            let joints = bones
                .as_chunks::<16>()
                .0
                .get(binding.first..)?
                .get(..binding.count)?;
            self.matrices.clear();
            self.matrices.extend(
                joints
                    .iter()
                    .map(|bone| fold_bone(&binding.inverse, bone, &binding.bind)),
            );
            self.binding = Some(binding);
        }
        Some(&self.matrices)
    }

    pub fn append(
        &mut self,
        vertices: &mut Vec<Vertex>,
        source: &Source,
        pose: Pose<'_>,
        lamps: &mut crate::graphics::world::lamps::Rows,
    ) -> Option<()> {
        let Pose { row, bones, world, time } = pose;
        let skinned = matches!(row[draw::REC_KIND], 1. | draw::KIND_BLENDED);
        let palette = if skinned {
            Some(self.prepare(row, bones)?)
        } else {
            None
        };
        let normal = math::normal_matrix(world).map(|x| x as f32);
        let world = world.map(|x| x as f32);
        let (look, brightness) = actor_look(std::array::from_fn(|i| row[draw::REC_LOOK + i]));
        let lighting = source.surface.lighting;
        let dynamic = matches!(lighting, Lighting::Lit | Lighting::LitWithoutShadow);
        let slot = lamp_or_gain(lamps.append(row, lighting, brightness), brightness);
        let opacity = 1. - row[draw::REC_FADE].clamp(0., 1.) as f32;
        let scroll = if row[draw::REC_DETAIL] > 0. {
            [0.; 2] // Preserve unscrolled detail UVs. See Finish::actor_uv.
        } else {
            [row[draw::REC_EXTRA] as f32 * time, row[draw::REC_EXTRA + 1] as f32 * time]
        };
        vertices.reserve(source.vertices.len());
        for (i, mut vertex) in source.vertices.iter().copied().enumerate() {
            let ([x, y, z], [nx, ny, nz]) = if let Some(joints) = palette {
                let influence = source.skin.get(i)?;
                skin(
                    vertex.position,
                    vertex.normal,
                    influence.joints,
                    influence.weights,
                    joints,
                )?
            } else {
                (vertex.position, vertex.normal)
            };
            // World translation is applied once, after the weighted bone sum.
            vertex.position = std::array::from_fn(|k| {
                world[k] * x + world[k + 4] * y + world[k + 8] * z + world[k + 12]
            });
            if !vertex.position.iter().all(|x| x.is_finite()) {
                return None;
            }
            let n: [f32; 3] =
                std::array::from_fn(|k| normal[k] * nx + normal[k + 3] * ny + normal[k + 6] * nz);
            let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            vertex.normal = if length > 1e-5 && length.is_finite() {
                n.map(|x| x / length)
            } else {
                [0., 1., 0.]
            };
            for (uv, offset) in vertex.uv.iter_mut().zip(scroll) {
                *uv -= offset;
            }
            // Baked actors, including glowing parts, keep their separate tint.
            if dynamic {
                vertex.weights0 = look;
            }
            vertex.weights1 = slot;
            vertex.color[3] *= opacity;
            vertices.push(vertex);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::actor_look;

    #[test]
    fn actor_lighting_preserves_suppressed_sun_and_hdr_brightness() {
        assert_eq!(actor_look([0.; 4]), ([0; 4], 1.));
        assert_eq!(actor_look([0., 0., 0., 1.]), ([0, 0, 0, 255], 1.));
        assert_eq!(actor_look([1., 0., 0., 0.]), ([255, 0, 0, 255], 0.));
        assert_eq!(actor_look([0.5, 0.25, 0.75, 3.]), ([128, 64, 191, 255], 3.));
        assert_eq!(actor_look([1.1, -1., 2., 1.]), ([255, 0, 255, 255], 1.));
        assert_eq!(actor_look([f64::NAN; 4]), ([255, 0, 0, 255], 1.));
    }
}
