//! The sea replaces the flat water in both depth banks. The mask and
//! material constants are the ones admitted by OceanSurface. The shared
//! water phase owns placement and time, including pauses and settings changes.
mod gpu;
mod pipelines;
pub(super) mod probe;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod readback;

use super::{View, World};
use crate::{
    ocean_host::Ocean,
    water_host::{Images, WaterHost},
};
use bfe_environment::layout::surface_result as out;
use bfe_render::{
    cameras::layout::shader_frame as camera, effect_layout as kinds, water_resources as water,
};
pub(super) use gpu::Resident;
pub(super) use pipelines::Pipelines;

/// Resolve the compact inspector image table before it goes away. The mask
/// is transferred later, only when the native recipe admits a potential sea.
#[derive(Default)]
pub(in crate::graphics) struct Source {
    main: Option<usize>,
    foam: Option<usize>,
    surface: Option<Surface>,
}

struct Surface {
    grid: u32,
    mask: Vec<u8>,
    look: Look,
}

impl Source {
    pub(in crate::graphics) fn images(
        images: &Images,
        mut resolve: impl FnMut(usize) -> Result<usize, String>,
    ) -> Result<Self, String> {
        let main = images.main.map(&mut resolve).transpose()?;
        let foam = images.foam.map(resolve).transpose()?.or(main);
        Ok(Self {
            main,
            foam,
            surface: None,
        })
    }
}

impl Surface {
    fn new(grid: usize, mask: Vec<u8>, look: Look) -> Result<Self, String> {
        if !(1..=4096).contains(&grid) || mask.len() != grid * grid {
            return Err("invalid ocean occupancy grid".into());
        }
        Ok(Self {
            grid: grid as u32,
            mask,
            look,
        })
    }
}

// Both records come from water_resources::defaults. Use its descriptor names
// at admission only, independent of GL uniform locations or sampler handles.
struct Record<'a> {
    fields: &'static [(&'static str, u32)],
    values: &'a [f64],
}

impl<'a> Record<'a> {
    fn new(kind: usize, values: &'a [f64]) -> Result<Self, String> {
        Ok(Self {
            fields: water::fields(kind)?,
            values,
        })
    }

    fn read<const N: usize>(&self, name: &str) -> Result<[f32; N], String> {
        if let Some((at, n)) = water::field(self.fields, name) {
            if n == N && at + N <= self.values.len() {
                let row = std::array::from_fn(|i| self.values[at + i] as f32);
                if row.iter().all(|x| x.is_finite()) {
                    return Ok(row);
                }
            }
        }
        Err(format!("invalid ocean material field {name}"))
    }

    fn scalar(&self, name: &str) -> Result<f32, String> {
        Ok(self.read::<1>(name)?[0])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Classic,
    Dry,
    Storm,
}

/// Aligned with Ocean in ocean.wgsl. Zeros in the last four rows are
/// replaced together at publication, before either eye can see the frame.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    bytemuck::Pod,
    bytemuck::Zeroable
)]
struct Params {
    grid: [f32; 4],
    wind: [f32; 4],
    tiles: [f32; 4],
    flow: [f32; 4],
    color: [f32; 4],
    fog: [f32; 4],
    origin_time: [f32; 4],
    previous: [f32; 4],
    eyes: [f32; 4],
    lightning: [f32; 4],
}

#[derive(Clone, Copy)]
struct Look {
    params: Params,
    stormy: bool,
}

impl Look {
    fn read(height: f64, stormy: bool, classic: &[f64], enhanced: &[f64]) -> Result<Self, String> {
        let base = Record::new(kinds::OCEAN_CLASSIC, classic)?;
        let kind = if stormy {
            kinds::OCEAN_STORM
        } else {
            kinds::OCEAN
        };
        let sea = Record::new(kind, enhanced)?;
        let [x, z] = base.read::<2>("gridOffset")?;
        let width = base.scalar("gridWidth")?;
        let cell = base.scalar("cell")?;
        let height = height as f32;
        if width <= 0. || cell <= 0. || !height.is_finite() {
            return Err("invalid ocean dimensions".into());
        }
        let [dx, dz] = base.read::<2>("wind")?;
        let [u, v] = base.read::<2>("tile")?;
        let [fu, fv] = base.read::<2>("foamTile")?;
        let [du, dv] = base.read::<2>("velocity")?;
        let [r, g, b] = sea.read::<3>(if stormy { "hazeColor" } else { "waterColor" })?;
        let reflect = if stormy {
            0.
        } else {
            sea.scalar("reflectAmount")?
        };
        Ok(Self {
            stormy,
            params: Params {
                grid: [x, z, width, cell],
                wind: [
                    dx,
                    dz,
                    base.scalar("amplitude")?,
                    sea.scalar("stormStrength")?,
                ],
                tiles: [u, v, fu, fv],
                flow: [du, dv, sea.scalar("rainRipples")?, f32::from(stormy)],
                color: [r, g, b, reflect],
                fog: [base.scalar("fogLinear")?, 0., 0., 0.],
                origin_time: [0., height, 0., 0.],
                ..Default::default()
            },
        })
    }

    fn mode(&self, enhanced: bool) -> Mode {
        match (enhanced, self.stormy) {
            (false, _) => Mode::Classic,
            (true, false) => Mode::Dry,
            (true, true) => Mode::Storm,
        }
    }
}

pub(super) struct Frame {
    view: View,
    origin: [f32; 2],
    seconds: f64,
    enhanced: bool,
    anisotropy: u16,
}

impl Frame {
    fn read(view: &View, result: &[f64], enhanced: bool, anisotropy: u16) -> Option<Self> {
        let origin = [
            *result.get(out::OCEAN_X)? as f32,
            *result.get(out::OCEAN_Z)? as f32,
        ];
        let seconds = *result.get(out::OCEAN_TIME)?;
        if !origin.iter().all(|v| v.is_finite())
            || !(seconds as f32).is_finite()
            || !view.values[camera::EYE..camera::EYE + 3]
                .iter()
                .all(|&v| (v as f32).is_finite())
        {
            return None;
        }
        Some(Self {
            view: *view,
            origin,
            seconds,
            enhanced,
            anisotropy: anisotropy.clamp(1, 16),
        })
    }

    fn eye(&self) -> [f32; 2] {
        [camera::EYE, camera::EYE + 2].map(|i| self.view.values[i] as f32)
    }
}

impl Params {
    /// Motion tracks the same rest point, even when the 8 m grid snaps.
    /// A newly selected mesh has no matching vertex history.
    fn publish(&mut self, frame: &Frame, continuous: bool, panorama: bool, light: [f32; 4]) {
        let [x, z] = frame.origin;
        let [ex, ez] = frame.eye();
        let now = [x, self.origin_time[1], z, frame.seconds as f32];
        let old = if continuous { self.origin_time } else { now };
        self.previous = [old[0], old[2], old[3], f32::from(panorama)];
        self.eyes = if continuous {
            [ex, ez, self.eyes[0], self.eyes[1]]
        } else {
            [ex, ez, ex, ez]
        };
        self.origin_time = now;
        self.lightning = if panorama && light.iter().all(|x| x.is_finite()) {
            light
        } else {
            [0.; 4]
        };
    }
}

impl World {
    pub(crate) fn admit_ocean(
        &mut self,
        host: &Ocean,
        grid: usize,
        mask: Vec<u8>,
    ) -> Result<(), String> {
        let (level, stormy, classic, enhanced) = host.surface_look();
        let look = Look::read(level, stormy, classic, enhanced)?;
        let map = self
            .pending
            .as_mut()
            .ok_or("ocean admission after map upload")?;
        map.ocean.surface = Some(Surface::new(grid, mask, look)?);
        Ok(())
    }

    /// WaterHost resolves forced oceans, four-edge eligibility and a mod's
    /// ownership. Quality only selects the flat-water and underwater paths.
    pub(crate) fn set_ocean(&mut self, view: &View, water: Option<&WaterHost>) {
        self.ocean = match (
            self.water_frame.ocean(),
            water.and_then(WaterHost::ocean),
            self.water_frame.result(),
        ) {
            (true, Some(ocean), Some(result)) => {
                Frame::read(view, result, ocean.enhanced, self.anisotropy)
            }
            _ => None,
        };
    }
}
