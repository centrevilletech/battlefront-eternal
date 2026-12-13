//! Vulkan compatibility for VUID-StandaloneSpirv-None-10684. Naga 30
//! decorates even shader-local arrays and structs with host memory layouts.
//! Correct only the SPIR-V generated through wgpu's write_vec entry point.
//! Remove this patch when Naga emits logical types for local variables.
#![no_std]
#![forbid(unsafe_code)]

pub use upstream::*;

#[cfg(feature = "spv-out")]
extern crate alloc;

#[cfg(feature = "spv-out")]
mod layout;

#[cfg(feature = "spv-out")]
pub mod back {
    pub use upstream::back::*;

    pub mod spv {
        pub use upstream::back::spv::*;

        pub fn write_vec(
            module: &upstream::Module,
            info: &upstream::valid::ModuleInfo,
            options: &Options,
            pipeline_options: Option<&PipelineOptions>,
        ) -> Result<alloc::vec::Vec<u32>, Error> {
            let mut words =
                upstream::back::spv::write_vec(module, info, options, pipeline_options)?;
            crate::layout::fix(&mut words);
            Ok(words)
        }
    }
}
