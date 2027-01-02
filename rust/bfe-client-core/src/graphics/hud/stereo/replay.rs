//! A positive handle may exist only in the interface renderer. Replay just
//! that frame's HUD with the same projection and ranges as the native pass.
//! This never advances a publisher or renders another world frame.
use super::*;
use crate::graphics::composite::Composite;

pub(super) trait Canvas {
    fn geometry(&mut self) -> (&mut [f64], &mut [f32], &Spans);
    fn paint(&mut self, gpu: (&Device, &Queue), composite: &mut Composite) -> Result<(), String>;
}

impl Canvas for crate::scene::Scene {
    fn geometry(&mut self) -> (&mut [f64], &mut [f32], &Spans) {
        let bridge = &mut *self.bridge;
        let hud = &mut bridge.r.hud;
        (
            &mut hud.input,
            &mut hud.position,
            &bridge.hud_model.batch.anchors,
        )
    }

    fn paint(
        &mut self,
        (device, queue): (&Device, &Queue),
        composite: &mut Composite,
    ) -> Result<(), String> {
        self.modern_canvas(true)?;
        composite.canvas(
            device,
            queue,
            &self.bridge.r.core.gl,
            Some(self.canvas.framebuffer),
            self.size.map(|v| v as u32),
        )
    }
}

impl Stereo {
    pub(in crate::graphics) fn recover(
        &mut self,
        gpu: (&Device, &Queue),
        pipeline: &Pipeline,
        composite: &mut Composite,
        scene: &mut crate::scene::Scene,
        frame: &eye_hud::Frame,
        sizes: [[u32; 2]; 2],
    ) -> Result<bool, String> {
        self.replay_pair(gpu, pipeline, composite, scene, frame, sizes)
    }

    pub(super) fn replay_pair(
        &mut self,
        (device, queue): (&Device, &Queue),
        pipeline: &Pipeline,
        composite: &mut Composite,
        source: &mut impl Canvas,
        frame: &eye_hud::Frame,
        sizes: [[u32; 2]; 2],
    ) -> Result<bool, String> {
        self.active = false;
        let (input, position, _) = source.geometry();
        let Some(batch) = Frame::read(input, &mut self.replay_runs) else {
            return Ok(false);
        };
        let limit = device.limits().max_texture_dimension_2d;
        if sizes.iter().flatten().any(|&v| v == 0 || v > limit)
            || batch.vertices * 3 > position.len()
        {
            return Ok(false);
        }
        let Some(panels) = Panel::pair(frame, batch.camera, batch.viewport) else {
            return Ok(false);
        };
        let layers = self
            .layers
            .get_or_insert_with(|| Layers::new(device, pipeline, sizes));
        layers.resize(device, sizes);
        // Restore the full-precision uniforms, dirty span and vertex prefix
        // even when GL or the canvas transfer fails on the second eye.
        let Some(&header) = input.first_chunk::<{ hud::IN_FIRST_GROUP }>() else {
            return Ok(false);
        };
        layers.positions.clear();
        layers
            .positions
            .extend_from_slice(&position.as_chunks::<3>().0[..batch.vertices]);
        for (i, panel) in panels.iter().enumerate() {
            let (input, position, spans) = source.geometry();
            for block in input[hud::IN_CAMERA..hud::IN_SLOTS]
                .as_chunks_mut::<UNIFORM>()
                .0
            {
                let matrix = panel.camera[block[0] as usize];
                block[2..18].copy_from_slice(&matrix.map(f64::from));
            }
            place(
                &mut position.as_chunks_mut::<3>().0[..batch.vertices],
                spans,
                frame,
                panel,
                i,
            );
            let result = source.paint((device, queue), composite);
            let (input, position, _) = source.geometry();
            input[..header.len()].copy_from_slice(&header);
            position.as_chunks_mut::<3>().0[..batch.vertices].copy_from_slice(&layers.positions);
            result?;

            // Submit each filtered copy before the next canvas upload.
            let mut encoder = device.create_command_encoder(&Default::default());
            pipeline.mip_filter.downsample(
                device,
                &mut encoder,
                &composite.view,
                &layers.targets[i],
            );
            queue.submit([encoder.finish()]);
        }
        self.mirror = frame.mirror();
        self.active = true;
        Ok(true)
    }
}
