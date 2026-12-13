//! The 2005 blur particles read one scene snapshot. Engine heat adds signed
//! bends into a half-resolution field and reads a *new* snapshot, including
//! the blur. The two eyes share only particle rows and immutable materials.
mod pipelines;
mod targets;
#[cfg(test)]
mod tests;

use super::{upload, Materials, Target, World};
use crate::online::particles::{refraction_size, Distortion, Particles};
use bfe_render::math::Frustum;
use std::ops::Range;
use wgpu::*;
pub(super) use pipelines::Pipelines;
pub(super) use targets::Cache;

type Particle = [f32; 21];

struct Batch {
    material: Distortion,
    order: u32,
    rows: Range<usize>,
}

#[derive(Default)]
pub(super) struct Frame {
    rows: Vec<Particle>,
    batches: Vec<Batch>,
    window: [i32; 2],
    anisotropy: u16,
}

impl World {
    pub(crate) fn set_distortion(&mut self, particles: &Particles, data: &[f32], window: [i32; 2]) {
        self.distortion.anisotropy = self.anisotropy;
        self.distortion.publish(particles.distortions(data), window);
    }

    #[cfg(test)]
    pub(in crate::graphics) fn test_distortion(
        &mut self,
        batches: &[(bool, usize, [f32; 2], &[Particle])],
    ) {
        self.distortion.anisotropy = self.anisotropy;
        self.distortion.publish(
            batches
                .iter()
                .enumerate()
                .map(|(order, &(haze, image, settings, rows))| {
                    (
                        Distortion {
                            haze,
                            image,
                            settings,
                        },
                        order as u32,
                        rows,
                    )
                }),
            [0; 2],
        );
    }
}

impl Frame {
    pub(super) fn counts(&self) -> [usize; 2] {
        let mut counts = [0; 2];
        for batch in &self.batches {
            counts[usize::from(batch.material.haze)] += batch.rows.len();
        }
        counts
    }

    pub(super) fn omit(&mut self, haze: bool) {
        self.batches.retain(|batch| batch.material.haze != haze);
    }

    fn publish<'a>(
        &mut self,
        batches: impl Iterator<Item = (Distortion, u32, &'a [Particle])>,
        window: [i32; 2],
    ) {
        self.window = window;
        self.rows.clear();
        self.batches.clear();
        for (material, order, rows) in batches {
            if rows.is_empty() || !material.settings.iter().all(|n| n.is_finite()) {
                continue;
            }
            let start = self.rows.len();
            self.rows.extend_from_slice(rows);
            self.batches.push(Batch {
                material,
                order,
                rows: start..self.rows.len(),
            });
        }
        // The first use of a material determines the tie break at order 10.5.
        self.batches
            .sort_unstable_by_key(|b| (b.material.haze, b.order));
    }
}

struct Draw {
    material: usize,
    range: Range<u32>,
}

#[derive(Default)]
pub(super) struct Resident {
    instances: Option<Buffer>,
    sampler: Option<(u16, Sampler)>,
    materials: Vec<(Distortion, BindGroup)>,
    blur: Vec<Draw>,
    heat: Option<Draw>,
    bounds: Bounds,
}

impl Resident {
    pub(super) fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        frame: &Frame,
    ) -> Result<(), String> {
        self.blur.clear();
        self.heat = None;
        self.bounds.update(frame);
        if frame.rows.is_empty() {
            return Ok(());
        }
        let bytes = bytemuck::cast_slice(&frame.rows);
        let instances = self.instances.get_or_insert_with(|| {
            device.create_buffer(&BufferDescriptor {
                label: Some("distortion particles"),
                size: 4,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        upload(device, queue, instances, bytes)?;
        // The masks are content images. Only those follow the live anisotropy
        // setting, while the screen copies always use trilinear clamp.
        if self
            .sampler
            .as_ref()
            .is_none_or(|(n, _)| *n != frame.anisotropy)
        {
            let repeat = pipelines::linear_sampler(device, AddressMode::Repeat, frame.anisotropy);
            self.sampler = Some((frame.anisotropy, repeat));
            self.materials.clear();
        }
        let repeat = &self.sampler.as_ref().unwrap().1;
        for batch in &frame.batches {
            let key = batch.material;
            let material = match self.materials.iter().position(|(m, _)| *m == key) {
                Some(index) => index,
                None => {
                    let mask = materials
                        .images
                        .get(key.image)
                        .ok_or("missing distortion mask")?;
                    let group = pipes.bind_material(device, mask, repeat, key.settings);
                    self.materials.push((key, group));
                    self.materials.len() - 1
                }
            };
            let draw = Draw {
                material,
                range: batch.rows.start as u32..batch.rows.end as u32,
            };
            if key.haze {
                // Admission combines all hot air into one batch.
                self.heat = Some(draw);
            } else {
                self.blur.push(draw);
            }
        }
        Ok(())
    }

    pub(super) fn plan(&self, camera: &[f32; 244], frustum: &Frustum, target: &Target) -> Plan {
        self.bounds.plan(
            camera,
            frustum,
            [target.color.width(), target.color.height()],
        )
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Plan {
    blur: Option<Snapshot>,
    heat: Option<(Snapshot, [u32; 4])>,
}

impl Plan {
    pub(super) fn needs_depth(self) -> bool {
        self.heat.is_some()
    }

    pub(super) fn is_empty(self) -> bool {
        self.blur.is_none() && self.heat.is_none()
    }
}

#[derive(Clone, Copy)]
struct Snapshot {
    size: [u32; 2],
    last_mip: u32,
    // At least 512 pixels across, even the sharpest refraction is read
    // at mip 1 or above. Filter straight from the scene when sizes match.
    skip_base: bool,
}

impl Snapshot {
    fn new(size: [u32; 2], lod: f32, blur: bool) -> Self {
        let extent = size[0].max(size[1]);
        let floor = if blur {
            (extent as f32 / 256.).max(1.).log2()
        } else {
            0.
        };
        Self {
            size,
            last_mip: (lod.max(floor).ceil() as u32).min(extent.ilog2()),
            skip_base: floor >= 1.,
        }
    }
}

// Keep just enough CPU data for per-eye culling and the composite scissor.
// No GL draw records are consulted here. They describe the central camera.
struct BlurBounds {
    center: [f32; 3],
    radius: f32,
    billboard: bool,
}

#[derive(Default)]
struct Bounds {
    blur: Vec<BlurBounds>,
    heat: Vec<[f32; 4]>,
    blur_res: f32,
    soften: f32,
    window: [i32; 2],
}

impl Bounds {
    fn update(&mut self, frame: &Frame) {
        self.window = frame.window;
        self.blur.clear();
        self.heat.clear();
        self.blur_res = 0.;
        self.soften = 0.;
        for batch in &frame.batches {
            let rows = &frame.rows[batch.rows.clone()];
            if batch.material.haze {
                self.soften = batch.material.settings[1];
                self.heat.extend(
                    rows.iter()
                        .filter(|p| p[6] >= 0.002)
                        .map(|p| [p[0], p[1], p[2], p[7]]),
                );
            } else {
                self.blur_res = self.blur_res.max(batch.material.settings[1]);
                // Match the GL blur batch's conservative bounds, including streak length.
                self.blur
                    .extend(
                        rows.iter()
                            .filter(|p| p[6] > 0. && p[7] != 0.)
                            .map(|p| BlurBounds {
                                center: [p[0], p[1], p[2]],
                                radius: 3. * p[7].abs() + p[9].abs() + 1.,
                                billboard: p[10] <= 0.5,
                            }),
                    );
            }
        }
    }

    fn plan(&self, camera: &[f32; 244], frustum: &Frustum, size: [u32; 2]) -> Plan {
        let visible = self.blur.iter().any(|b| {
            (!b.billboard || component(&camera[16..32], b.center, 2) < -1.)
                && frustum.sphere(&b.center.map(f64::from), f64::from(b.radius))
        });
        let blur = visible.then(|| {
            let copy = refraction_size(size.map(|n| n as i32), self.window);
            Snapshot::new(copy.map(|n| n as u32), self.blur_res, true)
        });
        let heat = scissor(&self.heat, camera, size)
            .map(|rect| (Snapshot::new(size, self.soften, false), rect));
        Plan { blur, heat }
    }
}

fn component(m: &[f32], [x, y, z]: [f32; 3], i: usize) -> f32 {
    m[i] * x + m[4 + i] * y + m[8 + i] * z + m[12 + i]
}

// The hot part of a rotated billboard is a disc. Leave three full-resolution
// pixels around it for bilinear sampling of the half-resolution field.
fn scissor(rows: &[[f32; 4]], camera: &[f32; 244], size: [u32; 2]) -> Option<[u32; 4]> {
    let [width, height] = size.map(|n| n as f32);
    let mut rect = [width, height, 0., 0.];
    let p = &camera[..16];
    let v = &camera[16..32];
    for &[x, y, z, radius] in rows {
        let eye = std::array::from_fn(|i| component(v, [x, y, z], i));
        let z = eye[2];
        if -z <= 1. || radius <= 0. || radius * p[5] / -z <= 0.004 {
            continue;
        }
        let clip = |i| component(p, eye, i);
        let w = clip(3);
        if w <= 0. || clip(2).abs() > w {
            continue;
        }
        let cx = (1. + clip(0) / w + camera[236]) * (0.5 * width);
        let cy = (1. - clip(1) / w - camera[237]) * (0.5 * height);
        let rx = (p[0] * radius / w).abs() * (0.5 * width) + 3.;
        let ry = (p[5] * radius / w).abs() * (0.5 * height) + 3.;
        if cx + rx <= 0. || cy + ry <= 0. || cx - rx >= width || cy - ry >= height {
            continue;
        }
        rect[0] = rect[0].min(cx - rx);
        rect[1] = rect[1].min(cy - ry);
        rect[2] = rect[2].max(cx + rx);
        rect[3] = rect[3].max(cy + ry);
    }
    let [left, top, right, bottom] = rect;
    let (x, y) = (left.floor() as u32, top.floor() as u32);
    let (r, b) = (
        right.ceil().min(width) as u32,
        bottom.ceil().min(height) as u32,
    );
    (x < r && y < b).then(|| [x, y, r - x, b - y])
}
