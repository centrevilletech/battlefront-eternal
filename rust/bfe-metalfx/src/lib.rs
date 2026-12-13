//! Apple MetalFX temporal anti-aliasing and upscaling on wgpu's Metal device.
//!
//! Use a separate [`MetalFx`] per view. Call [`bfe_upscale::Upscaler::prepare`]
//! before allocating scene targets and submit the scene and native command
//! buffers together, in that order, before sampling the result. The caller
//! must submit each successful frame before encoding the next. Scales below
//! the GPU's minimum render size use its smallest supported input. This crate
//! does not submit command buffers or wait on the GPU.
//!
//! Query [`bfe_upscale::Upscaler::reactive_mask_grid`] after each successful
//! preparation. On macOS 14.4 and later, compatible scalers accept an R8Unorm
//! [reactive mask](https://developer.apple.com/documentation/metalfx/mtlfxtemporalscalerbase/reactivemasktexture)
//! at input resolution. Zero keeps normal accumulation, one favors the
//! current frame. An omitted mask uses zero without replacing the history.
//! Older or incompatible scalers ignore the optional input.
//!
//! Motion and jitter follow Apple's [MetalFX sample](https://developer.apple.com/documentation/metalfx/applying-temporal-antialiasing-and-upscaling-using-metalfx)
//! and [temporal sampling guidance](https://developer.apple.com/videos/play/wwdc2022/10103/).
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(unsafe_code)]

#[cfg(any(target_os = "macos", test))]
mod params;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod metal;
#[cfg(target_os = "macos")]
pub use metal::MetalFx;

#[cfg(not(target_os = "macos"))]
mod unavailable {
    /// MetalFX is unavailable on this target.
    pub struct MetalFx(std::convert::Infallible);

    impl MetalFx {
        pub fn new(_: &wgpu::Adapter, _: &wgpu::Device, _: &wgpu::Queue) -> Result<Self, String> {
            Err("MetalFX temporal upscaling requires macOS and Metal".into())
        }
    }

    impl bfe_upscale::Upscaler for MetalFx {
        fn prepare(&mut self, _: [u32; 2], _: f32) -> Result<[u32; 2], String> {
            match self.0 {}
        }

        fn render(&mut self, _: bfe_upscale::Frame<'_>) -> Result<(), String> {
            match self.0 {}
        }
    }
}
#[cfg(not(target_os = "macos"))]
pub use unavailable::MetalFx;
