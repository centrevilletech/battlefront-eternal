//! Only an admitted StormHost can publish an active sky. Its strike clock
//! continues on the water display time, even on a mod's flat water.
use super::{Mesh, View, World};
use crate::storm_host::StormHost;
use bfe_content_native::loader::{self, Blend, MaterialKind};
use bfe_environment::{layout::surface::STORM_VERTICES, storm::Storm, surface_math::V8};
use bfe_render::cameras::layout::shader_frame as frame;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Horizon {
    pub start: usize,
    pub tied: usize,
    pub additive: Arc<[bool]>,
}

impl Horizon {
    fn new(meshes: &[loader::Mesh]) -> Self {
        // Match map::world::append's stable layer order and empty geometry
        // exclusions. Use the original blend even if ordinary sky classification
        // selected a cutout or opaque variant. All storm layers use texel alpha.
        let mut layers: Vec<_> = meshes
            .iter()
            .filter(|m| {
                m.material.kind == MaterialKind::Sky
                    && m.geometry.vertices != 0
                    && !m.geometry.indices.is_empty()
            })
            .map(|m| {
                (
                    m.material.record["skyLayer"].as_f64().unwrap_or(0.),
                    m.material.blend == Blend::Additive,
                )
            })
            .collect();
        layers.sort_by(|a, b| a.0.total_cmp(&b.0));
        // The opaque cloud quad at 0.5 completely covers any earlier artwork.
        let start = layers.partition_point(|&(layer, _)| layer < 0.5);
        let visible = &layers[start..];
        Self {
            start,
            tied: visible.partition_point(|&(layer, _)| layer == 0.5),
            additive: visible.iter().map(|&(_, add)| add).collect(),
        }
    }

    pub(super) fn layers<'a>(&'a self, meshes: &'a [Mesh]) -> [(&'a [Mesh], &'a [bool]); 2] {
        let meshes = meshes.get(self.start..).unwrap_or_default();
        let n = meshes.len().min(self.additive.len());
        let tied = self.tied.min(n);
        [
            (&meshes[..tied], &self.additive[..tied]),
            (&meshes[tied..n], &self.additive[tied..n]),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::graphics::world) struct Capture {
    pub time: f64,
    pub eye: [f64; 3],
}

impl Capture {
    /// FramePlan::select uses distance from the last capture, including
    /// vertical movement. Eye rotation and frame count do not enter.
    pub(super) fn due(self, last: Option<Self>) -> bool {
        let Some(last) = last else { return true };
        let [x, y, z] = std::array::from_fn(|i| self.eye[i] - last.eye[i]);
        self.time - last.time >= 0.1 || x * x + y * y + z * z >= 256.
    }
}

#[derive(Clone, Copy)]
pub(in crate::graphics::world) struct Sky {
    pub capture: Capture,
    pub wind: [f32; 2],
    pub light: [f32; 4],
    pub bolt: bool,
}

// The same attributes as effects/storm-lightning-s2, interleaved once
// when a new strike replaces the previous trunk and branches.
pub(super) type Vertex = [f32; 9];

pub(in crate::graphics::world) struct Frame {
    pub(super) horizon: Horizon,
    // A capture probe can omit the published sky for one frame without
    // touching its admission, strike sequence or retained mesh.
    pub(in crate::graphics::world) sky: Option<Sky>,
    pub(super) bolt: Vec<Vertex>,
    pub(super) strikes: u32,
}

impl Frame {
    pub(super) fn new(meshes: &[loader::Mesh]) -> Self {
        Self {
            horizon: Horizon::new(meshes),
            sky: None,
            bolt: Vec::with_capacity(STORM_VERTICES),
            strikes: 0,
        }
    }

    pub(super) fn publish(&mut self, capture: Capture, source: Option<([f64; 2], &mut Storm)>) {
        self.sky = None;
        let Some((wind, storm)) = source else { return };
        let finite = |v: f64| (v as f32).is_finite();
        if !finite(capture.time) || !capture.eye.into_iter().all(finite) {
            return;
        }
        storm.update::<V8>(capture.time, capture.eye, true);
        let [x, y, z] = storm.position.map(|v| v as f32);
        self.sky = Some(Sky {
            capture,
            wind: wind.map(|v| v as f32),
            light: [x, y, z, storm.flash as f32],
            bolt: storm.flash > 0.005,
        });
        if self.strikes != storm.strikes {
            self.strikes = storm.strikes;
            self.bolt.clear();
            self.bolt.extend((0..storm.count).map(|i| {
                let at = 3 * i;
                [
                    storm.positions[at],
                    storm.positions[at + 1],
                    storm.positions[at + 2],
                    storm.tangents[at],
                    storm.tangents[at + 1],
                    storm.tangents[at + 2],
                    storm.edges[i],
                    storm.widths[i],
                    storm.energies[i],
                ]
            }));
        }
    }
}

impl World {
    pub(crate) fn admit_storm(&mut self, meshes: &[loader::Mesh]) {
        self.storm = Some(Frame::new(meshes));
    }

    pub(crate) fn set_storm(&mut self, view: &View, host: Option<&mut StormHost>, time: f64) {
        let Some(frame) = self.storm.as_mut() else {
            return;
        };
        let eye = std::array::from_fn(|i| view.values[frame::EYE + i]);
        frame.publish(
            Capture { time, eye },
            host.and_then(StormHost::presentation),
        );
    }
}

/// The distant frame was published before StormHost applied the pulse.
/// The near and first-person cameras each start with their own fresh copy.
pub(super) fn illuminate(camera: &mut [f32], bank: usize, flash: f32) {
    if bank == 0 || flash == 0. {
        return;
    }
    for at in [
        frame::AMBIENT,
        frame::AMBIENT_TOP,
        frame::AMBIENT_BOTTOM,
        frame::CHARACTER_AMBIENT,
    ] {
        for (i, amount) in [0.10, 0.13, 0.18].into_iter().enumerate() {
            camera[at + i] += flash * amount;
        }
    }
}
