//! Native eye-resolution interface attachments. Images, UVs, masks, tints,
//! index ranges and painter order are shared with the desktop draw. Only the
//! camera and the position stream may differ between eyes.
mod replay;

use super::*;
use crate::graphics::eye_hud::{self, Panel};
use bfe_render::interface::Anchor;

type Spans = [(Range<usize>, Anchor)];

#[derive(Default)]
pub(in crate::graphics) struct Stereo {
    layers: Option<Layers>,
    // A UI transition can still draw a canvas above the stereo HUD.
    over: Option<util::TextureBlitter>,
    active: bool,
    mirror: Option<eye_hud::Mirror>,
    replay_runs: Vec<Run>,
}

struct Layers {
    targets: [TextureView; 2],
    positions: Vec<[f32; 3]>,
    right: Buffer,
    camera: Buffer,
    matrices: BindGroup,
}

impl Layers {
    fn new(device: &Device, pipeline: &Pipeline, sizes: [[u32; 2]; 2]) -> Self {
        let camera = device.create_buffer(&BufferDescriptor {
            label: Some("right HUD camera"),
            size: pipeline.camera.size(),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let matrices = device.create_bind_group(&BindGroupDescriptor {
            label: Some("right HUD camera"),
            layout: &pipeline.render.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let right = device.create_buffer(&BufferDescriptor {
            label: Some("right HUD positions"),
            size: pipeline.streams[0].size(),
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            targets: sizes.map(|size| Self::target(device, size)),
            positions: Vec::with_capacity(hud::QUADS * 4),
            right,
            camera,
            matrices,
        }
    }

    fn resize(&mut self, device: &Device, sizes: [[u32; 2]; 2]) {
        for (target, size) in self.targets.iter_mut().zip(sizes) {
            let texture = target.texture();
            if size != [texture.width(), texture.height()] {
                *target = Self::target(device, size);
            }
        }
    }

    fn target(device: &Device, size: [u32; 2]) -> TextureView {
        materials::texture(
            device,
            "eye HUD",
            size,
            materials::COLOR,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            1,
        )
        .create_view(&Default::default())
    }
}

fn place(
    vertices: &mut [[f32; 3]],
    spans: &Spans,
    frame: &eye_hud::Frame,
    panel: &Panel,
    eye: usize,
) {
    for (quads, anchor) in spans {
        // Pending images and the published group limit can shorten the
        // uploaded prefix. A range can also cross merged texture runs.
        let start = quads.start.saturating_mul(4).min(vertices.len());
        let end = quads.end.saturating_mul(4).min(vertices.len());
        let Some(quad) = vertices.get_mut(start..end) else {
            continue;
        };
        match *anchor {
            Anchor::Instrument(role, units) => panel.instruments.place(quad, role, units),
            Anchor::Aim(from) => {
                if let Some(at) = frame.aim {
                    panel.place(quad, from, at[eye]);
                }
            }
            Anchor::Lock(from) => {
                if let Some(at) = frame.lock {
                    panel.place(quad, from, at[eye]);
                }
            }
            Anchor::Name(i, from) => panel.place(quad, from, frame.name_at(i, eye)),
            Anchor::Flag(i, from) => panel.place(quad, from, frame.flag_at(i, eye)),
            Anchor::Bracket(size) => panel.corners(quad, size, frame.bracket[eye]),
        }
    }
}

impl Stereo {
    /// Called before each desktop draw, including skipped frames and menus.
    pub(in crate::graphics) fn reset(&mut self) {
        self.active = false;
        self.mirror = None;
    }

    pub(in crate::graphics) fn mirror(&self) -> Option<&eye_hud::Mirror> {
        self.mirror.as_ref().filter(|_| self.active)
    }

    pub(in crate::graphics) fn view(&self, eye: usize) -> Option<&TextureView> {
        self.layers
            .as_ref()
            .filter(|_| self.active)?
            .targets
            .get(eye)
    }

    /// A premultiplied interface canvas, e.g. a curtain, goes over both
    /// completed layers. The canvas itself no longer contains a mono HUD.
    pub(in crate::graphics) fn canvas(&mut self, device: &Device, queue: &Queue, ui: &TextureView) {
        let Some(layers) = self.layers.as_ref().filter(|_| self.active) else {
            return;
        };
        let over = self.over.get_or_insert_with(|| {
            util::TextureBlitterBuilder::new(device, materials::COLOR)
                .sample_type(FilterMode::Linear)
                .blend_state(BlendState::PREMULTIPLIED_ALPHA_BLENDING)
                .build()
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        for view in &layers.targets {
            over.copy(device, &mut encoder, ui, view);
        }
        queue.submit([encoder.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::graphics) fn draw(
        &mut self,
        gpu: (&Device, &Queue),
        pipeline: &Pipeline,
        resident: &mut Resident,
        hud: &HudPass<glow::Context>,
        images: &mut Images,
        spans: &Spans,
        frame: &eye_hud::Frame,
        sizes: [[u32; 2]; 2],
    ) -> bool {
        let batch = Batch {
            input: &hud.input,
            streams: [&hud.position, &hud.uv, &hud.mask_uv, &hud.tint],
        };
        self.draw_batch(gpu, pipeline, resident, batch, images, spans, frame, sizes)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_batch(
        &mut self,
        (device, queue): (&Device, &Queue),
        pipeline: &Pipeline,
        resident: &mut Resident,
        batch: Batch<'_>,
        images: &mut Images,
        spans: &Spans,
        frame: &eye_hud::Frame,
        sizes: [[u32; 2]; 2],
    ) -> bool {
        self.active = false;
        let limit = device.limits().max_texture_dimension_2d;
        if sizes.iter().flatten().any(|&v| v == 0 || v > limit) {
            return false;
        }
        let Some((published, mut encoder)) =
            resident.prepare(device, queue, pipeline, &batch, images, None)
        else {
            return false;
        };
        let panels = Panel::pair(frame, published.camera, published.viewport);
        if published.vertices != 0 && panels.is_none() {
            // Preserve admitted mip uploads but never present a partial pair.
            queue.submit([encoder.finish()]);
            return false;
        }
        let layers = self
            .layers
            .get_or_insert_with(|| Layers::new(device, pipeline, sizes));
        layers.resize(device, sizes);
        for (i, size) in sizes.into_iter().enumerate() {
            let (camera, matrices, position) = if i == 0 {
                (&pipeline.camera, &pipeline.matrices, &pipeline.streams[0])
            } else {
                (&layers.camera, &layers.matrices, &layers.right)
            };
            if let Some(panel) = panels.as_ref().map(|pair| &pair[i]) {
                layers.positions.clear();
                layers
                    .positions
                    .extend_from_slice(&batch.streams[0].as_chunks::<3>().0[..published.vertices]);
                place(&mut layers.positions, spans, frame, panel, i);
                queue.write_buffer(camera, 0, bytemuck::bytes_of(&panel.camera));
                queue.write_buffer(position, 0, bytemuck::cast_slice(&layers.positions));
            }
            resident.encode(
                &mut encoder,
                pipeline,
                matrices,
                position,
                size,
                &layers.targets[i],
            );
        }
        queue.submit([encoder.finish()]);
        self.mirror = frame.mirror();
        self.active = true;
        true
    }
}

#[cfg(test)]
mod tests;
