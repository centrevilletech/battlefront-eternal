//! Final sharpening, vignette and dither. Temporal frames consume the
//! reconstructed image here, preserving the original history and its alpha.
use super::{binding, dimensions, draw, f, group, image, texture, uniform, Chain, COLOR};
use std::cell::RefCell;
use wgpu::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Settings {
    peak: f32,
    vignette: [f32; 2],
}

impl Settings {
    pub(super) fn from_facts(facts: &[f64]) -> Self {
        let sharp = facts[f::LOOK_SHARPEN];
        let peak = if sharp >= 0. {
            (-1. / (8. - 3. * sharp.clamp(0., 1.))) as f32
        } else {
            0.
        };
        let mut vignette = [facts[f::LOOK_VIGNETTE], facts[f::LOOK_VIGNETTE + 1]].map(|n| n as f32);
        if !vignette.iter().all(|n| n.is_finite()) {
            vignette = [0.; 2];
        }
        Self { peak, vignette }
    }

    pub(super) fn bind(
        self,
        device: &Device,
        pipeline: &RenderPipeline,
        source: &TextureView,
        sharpness: Option<f32>,
    ) -> BindGroup {
        let [start, end] = self.vignette;
        let params = [self.peak, sharpness.unwrap_or(-1.), start, end];
        let buffer = uniform(device, "look finish", &params);
        group(device, pipeline, &[texture(0, source), binding(3, &buffer)])
    }
}

struct Input {
    view: TextureView,
    sharpness: Option<f32>,
    group: BindGroup,
}

pub(super) struct Temporal {
    pipeline: RenderPipeline,
    settings: Settings,
    // Resolve alternates between two images. A native upscaler has one.
    inputs: [Option<Input>; 2],
    output: Option<TextureView>,
}

impl Temporal {
    pub(super) fn new(pipeline: &RenderPipeline, settings: Settings) -> Self {
        Self {
            pipeline: pipeline.clone(),
            settings,
            inputs: [None, None],
            output: None,
        }
    }

    fn encode(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        source: &TextureView,
        sharpness: Option<f32>,
    ) -> TextureView {
        let sharpness = sharpness
            .filter(|s| self.settings.peak == 0. && s.is_finite())
            .map(|s| s.clamp(0., 1.));
        let size = dimensions(source);
        if self.output.as_ref().is_none_or(|o| dimensions(o) != size) {
            self.output = Some(image(device, "finished look", size, COLOR));
            self.inputs = [None, None];
        }
        let dest = self.output.as_ref().unwrap();
        if let Some(i) = self.inputs.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|v| &v.view == source && v.sharpness == sharpness)
        }) {
            self.inputs.swap(0, i);
        } else {
            self.inputs.swap(0, 1);
            self.inputs[0] = Some(Input {
                view: source.clone(),
                sharpness,
                group: self
                    .settings
                    .bind(device, &self.pipeline, source, sharpness),
            });
        }
        let group = &self.inputs[0].as_ref().unwrap().group;
        draw(
            encoder,
            &self.pipeline,
            group,
            dest,
            LoadOp::Clear(Color::BLACK),
        );
        dest.clone()
    }
}

type Cache = RefCell<Option<Chain>>;

pub(in crate::graphics) fn deferred(cache: &Cache) -> bool {
    cache
        .borrow()
        .as_ref()
        .is_some_and(|chain| chain.view.temporal)
}

pub(in crate::graphics) fn authored_sharpen(cache: &Cache) -> bool {
    cache
        .borrow()
        .as_ref()
        .and_then(|chain| chain.layout.look)
        .is_some_and(|look| look.finish.peak < 0.)
}

pub(in crate::graphics) fn finish_temporal(
    cache: &Cache,
    device: &Device,
    encoder: &mut CommandEncoder,
    source: &TextureView,
    sharpness: Option<f32>,
) -> TextureView {
    let mut chain = cache.borrow_mut();
    let Some(finish) = chain
        .as_mut()
        .and_then(|c| c.look.as_mut())
        .and_then(|l| l.temporal.as_mut())
    else {
        return source.clone();
    };
    finish.encode(device, encoder, source, sharpness)
}

/// An SDK can write in a native command buffer submitted after the world.
/// The finish must be ordered after that work on the same queue.
pub(in crate::graphics) fn finish_submitted(
    cache: &Cache,
    device: &Device,
    queue: &Queue,
    source: &TextureView,
    sharpness: Option<f32>,
) -> TextureView {
    if !deferred(cache) {
        return source.clone();
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    let result = finish_temporal(cache, device, &mut encoder, source, sharpness);
    queue.submit([encoder.finish()]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_sharpness_still_requests_cas_and_invalid_vignettes_do_nothing() {
        let mut facts = [0.; f::LEN];
        facts[f::LOOK_SHARPEN] = -1.;
        facts[f::LOOK_VIGNETTE..][..2].copy_from_slice(&[0.7, 0.2]);
        let plain = Settings::from_facts(&facts);
        assert_eq!(plain.peak, 0.);
        assert_eq!(plain.vignette, [0.7, 0.2]);
        facts[f::LOOK_SHARPEN] = 0.;
        facts[f::LOOK_VIGNETTE] = f64::NAN;
        let mild = Settings::from_facts(&facts);
        assert_eq!(mild.peak, -0.125);
        assert_eq!(mild.vignette, [0., 0.]);
        facts[f::LOOK_SHARPEN] = 2.;
        assert_eq!(Settings::from_facts(&facts).peak, -0.2);
    }
}
