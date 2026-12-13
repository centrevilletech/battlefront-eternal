//! Per-view inputs to desktop temporal upscalers. The caller owns presentation
//! and the encoder. Backends own their GPU state and any history resources.
#![forbid(unsafe_code)]

use wgpu::{
    CommandEncoder, Device, Queue, TextureDimension, TextureFormat as Format,
    TextureUsages as Usage, TextureView,
};

/// Sampling convention for an optional effect mask.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaskGrid {
    /// Same subpixel displacement as the color input.
    Raster,
    /// Pixel centers without temporal jitter.
    Stable,
}

/// One unscaled battle frame. The UI is composited after reconstruction.
pub struct Frame<'a> {
    pub device: &'a Device,
    pub queue: &'a Queue,
    /// Normal wgpu commands, including transitions before any native dispatch.
    pub encoder: &'a mut CommandEncoder,
    /// Optional raw-HAL commands. The caller submits this immediately after
    /// the first encoder in the same submission, including on error.
    pub native: &'a mut Option<wgpu::CommandBuffer>,
    /// Display-referred Rgba8Unorm world color, before the HUD.
    pub color: &'a TextureView,
    /// Depth32Float in [0, 1], near = 0 and far = 1.
    pub depth: &'a TextureView,
    /// Rg16Float, current UV minus previous UV, without jitter. +Y is down.
    pub motion: &'a TextureView,
    /// Optional input-resolution R8Unorm mask on the grid requested by
    /// [`Upscaler::reactive_mask_grid`]. Zero preserves ordinary history.
    /// Higher values favor current shading for particles and transparency
    /// without matching motion.
    pub reactive: Option<&'a TextureView>,
    /// Separate Rgba8Unorm texture with storage, attachment and sampling usage.
    pub output: &'a TextureView,
    /// Actual raster displacement in input pixels. +X is right, +Y is down.
    pub jitter: [f32; 2],
    /// First frame, camera cut, or a change of resolution or scene.
    pub reset: bool,
    /// Time since the previous rendered frame in milliseconds.
    pub elapsed_ms: f32,
    pub near: f32,
    pub far: f32,
    /// Vertical field of view in radians.
    pub fov_y: f32,
}

impl Frame<'_> {
    /// Check assumptions shared by the WGSL and native dispatches. Native
    /// APIs may otherwise read invalid textures outside wgpu's validation.
    pub fn validate(&self) -> Result<(), String> {
        let input = self.input_size();
        let output = self.output_size();
        if input[0] > output[0]
            || input[1] > output[1]
            || self.color.texture() == self.output.texture()
        {
            return Err(
                "upscaling requires a separate destination at least as large as the input".into(),
            );
        }
        let read = Usage::TEXTURE_BINDING;
        let write = read | Usage::STORAGE_BINDING | Usage::RENDER_ATTACHMENT;
        let required = [
            ("color", self.color, input, Format::Rgba8Unorm, read),
            ("depth", self.depth, input, Format::Depth32Float, read),
            ("motion", self.motion, input, Format::Rg16Float, read),
            ("output", self.output, output, Format::Rgba8Unorm, write),
        ];
        let mask = self
            .reactive
            .map(|view| ("reactive", view, input, Format::R8Unorm, read));
        for (name, view, size, format, usage) in required.into_iter().chain(mask) {
            let texture = view.texture();
            if [texture.width(), texture.height()] != size
                || texture.format() != format
                || !texture.usage().contains(usage)
                || texture.dimension() != TextureDimension::D2
                || texture.depth_or_array_layers() != 1
                || texture.mip_level_count() != 1
                || texture.sample_count() != 1
            {
                return Err(format!(
                    "{name} must be a single {size:?} {format:?} texture with {usage:?}"
                ));
            }
        }
        if self.native.is_some() {
            return Err("native command slot is already in use".into());
        }
        if !(self.near > 0.
            && self.far > self.near
            && self.far.is_finite()
            && self.fov_y > 0.
            && self.fov_y < std::f32::consts::PI
            && self.elapsed_ms > 0.
            && self.elapsed_ms.is_finite()
            && self.jitter.iter().all(|v| v.abs() <= 0.5))
        {
            return Err("invalid camera or frame timing for temporal reconstruction".into());
        }
        Ok(())
    }

    pub fn input_size(&self) -> [u32; 2] {
        [self.color.texture().width(), self.color.texture().height()]
    }

    pub fn output_size(&self) -> [u32; 2] {
        [
            self.output.texture().width(),
            self.output.texture().height(),
        ]
    }
}

pub trait Upscaler {
    /// Create or reuse an appropriate session. Return the exact input extent
    /// to render. A scale of one requests native-resolution anti-aliasing.
    fn prepare(&mut self, output: [u32; 2], scale: f32) -> Result<[u32; 2], String>;

    /// Queried after preparation so an older runtime can skip the extra
    /// scene work. Providers must also accept frames without a mask.
    fn reactive_mask_grid(&self) -> Option<MaskGrid> {
        None
    }

    /// Select a configuration for dynamic resolution. Discrete presets may
    /// need a higher quality level to honor the minimum input height. The
    /// caller checks the returned pixels before drawing the scene.
    fn prepare_adaptive(
        &mut self,
        output: [u32; 2],
        scale: f32,
        min_height: u32,
    ) -> Result<[u32; 2], String> {
        let floor = min_height as f32 / output[1].max(1) as f32;
        self.prepare(output, scale.max(floor))
    }

    /// Encode into the supplied encoder. The caller finishes and submits it,
    /// including on error so the original world color is still available.
    fn render(&mut self, frame: Frame<'_>) -> Result<(), String>;

    /// Drop resolution-dependent history when another method is selected.
    /// The device and its capability probe can be reused.
    fn release(&mut self) {}

    /// Set the user-facing sharpening strength in [0, 1] before render.
    /// Backends with a fixed sharpening filter can use the default.
    fn set_sharpness(&mut self, _strength: f32) {}

    /// Subpixel displacement of geometry, in the convention of Frame::jitter.
    fn jitter(&self, index: usize, scale: f32) -> [f32; 2] {
        halton(index, self.jitter_phases(scale))
    }

    /// Optional override for the usual log2(render scale) texture bias.
    fn mip_bias(&self, scale: f32) -> f32 {
        scale.log2()
    }

    /// Optional override for the number of samples in a jitter cycle.
    fn jitter_phases(&self, scale: f32) -> u32 {
        (8. / (scale * scale)).round().clamp(8., 128.) as u32
    }
}

/// Centered Halton (2, 3) sequence, starting with sample one. The period is
/// measured in input frames and increases as the input gets smaller.
pub fn halton(index: usize, phases: u32) -> [f32; 2] {
    let sample = index % phases.max(1) as usize + 1;
    [2, 3].map(|base| {
        let mut n = sample;
        let mut weight = 1.;
        let mut value = 0.;
        while n != 0 {
            weight /= base as f32;
            value += (n % base) as f32 * weight;
            n /= base;
        }
        value - 0.5
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub;
    impl Upscaler for Stub {
        fn prepare(&mut self, _: [u32; 2], _: f32) -> Result<[u32; 2], String> {
            unreachable!()
        }
        fn render(&mut self, _: Frame<'_>) -> Result<(), String> {
            unreachable!()
        }
    }

    #[test]
    fn subpixel_sampling_cycles_at_the_resolution_dependent_period() {
        let backend: &dyn Upscaler = &Stub;
        for (scale, period) in [(1., 8), (2. / 3., 18), (0.5, 32), (0.25, 128)] {
            assert_eq!(backend.jitter_phases(scale), period);
            for index in 0..period as usize {
                let point = backend.jitter(index, scale);
                assert_eq!(point, backend.jitter(index + period as usize, scale));
                assert!(point.into_iter().all(|v| v.abs() < 0.5));
                assert!((0..index).all(|i| point != backend.jitter(i, scale)));
            }
        }
        assert_eq!(halton(0, 8)[0], 0.);
        assert!((halton(0, 8)[1] + 1. / 6.).abs() < 1e-6);
        assert_eq!(halton(1, 8)[0], -0.25);
        assert_eq!(backend.mip_bias(0.5), -1.);
    }
}
