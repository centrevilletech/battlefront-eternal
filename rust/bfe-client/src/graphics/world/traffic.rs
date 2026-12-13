//! Mission sky traffic. The existing SkyHost owns admission and flight. A
//! class publishes a single pair of instance ranges for all its model parts.
//! Replaying them for another eye never steps the sky or renders into its probe.
mod gpu;
mod pipelines;
mod publication;
#[cfg(test)]
mod readback;
#[cfg(test)]
mod tests;

use super::{buffer, Blend, Key, Materials, Pipeline, View, World};
use crate::sky_host::SkyHost;
use bfe_content_native::{geometry::MODEL_STRIDE, loader, BattleContent, GameFamily};
use bfe_environment::SkyPhase;
pub(super) use gpu::Resident;
pub(super) use pipelines::Pipelines;
use publication::{Flights, Pose};

/// The native sky pack contains local indices and contiguous position,
/// normal and UV triples/pairs. Keep these bytes and the existing image ID.
struct Source {
    vertices: Vec<u8>,
    indices: Vec<u32>,
    key: Key,
}

impl Source {
    fn read(
        mesh: &loader::Mesh,
        image: &mut impl FnMut(usize) -> Result<usize, String>,
    ) -> Result<Option<Self>, String> {
        let geometry = &mesh.geometry;
        if geometry.vertices == 0 || geometry.indices.is_empty() {
            return Ok(None);
        }
        geometry.validate()?;
        let vertices = geometry
            .buffers
            .first()
            .ok_or("missing sky model vertices")?;
        if geometry
            .vertices
            .checked_mul(MODEL_STRIDE * size_of::<f32>())
            != Some(vertices.len())
        {
            return Err("invalid sky model vertex stride".into());
        }
        let texture = mesh.material.texture.map(image).transpose()?;
        Ok(Some(Self {
            vertices: vertices.clone(),
            indices: geometry.indices.clone(),
            key: material(texture, mesh.material.flags),
        }))
    }
}

// Bridge::actor_flyer gives alpha blending priority over a simultaneous
// cutout flag. Glass, cutouts and additive parts are double sided.
fn material(texture: Option<usize>, flags: u32) -> Key {
    use crate::graphics::map::Lighting;
    let blend = if flags & 0x80 != 0 {
        Blend::Add
    } else if flags & 4 != 0 {
        Blend::Alpha
    } else if flags & 2 != 0 {
        Blend::Cutout
    } else {
        Blend::Opaque
    };
    let light = if flags & 1 != 0 {
        Lighting::Lit
    } else {
        Lighting::Unlit
    };
    Key::new(texture, blend, light, false, None)
        .with_raster(if blend == Blend::Opaque { 0 } else { 2 }, false)
}

#[derive(Default)]
pub(in crate::graphics) struct Frame {
    sources: Vec<Option<Source>>,
    // An authored class may use the same parts as another class. Its flight
    // and active range remain independent in both looks.
    parts: Vec<(usize, usize)>,
    flights: Flights,
    probe_view: Option<Box<View>>,
}

impl Frame {
    pub(in crate::graphics) fn new(
        content: &BattleContent,
        mut image: impl FnMut(usize) -> Result<usize, String>,
    ) -> Result<Self, String> {
        let mut frame = Self::default();
        if content.family == GameFamily::Swbf1 && content.sky_flyers.is_some() {
            for mesh in SkyHost::models(content) {
                frame.sources.push(Source::read(mesh, &mut image)?);
            }
        }
        Ok(frame)
    }

    fn publish(&mut self, view: &View, phase: &SkyPhase) {
        self.flights.publish(phase);
        if phase.sky.as_ref().is_some_and(|sky| sky.probe_needed()) {
            **self.probe_view.get_or_insert_with(|| Box::new(*view)) = *view;
        } else {
            self.probe_view = None;
        }
    }

    pub(super) fn counts(&self) -> [usize; 2] {
        self.flights.counts()
    }

    pub(super) fn omit(&mut self) {
        self.flights.clear();
    }
}

impl World {
    pub(crate) fn set_traffic(&mut self, view: &View, host: Option<&mut SkyHost>, far: f64) {
        let frame = &mut self.traffic;
        let Some(host) = host else {
            frame.omit();
            return;
        };
        if frame.parts.is_empty() {
            frame.parts.extend(host.parts());
        }
        frame.publish(view, host.publish(view, far));
    }
}
