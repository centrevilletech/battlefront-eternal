//! Temporary fix for Vulkan VUID-vkCmdDraw-None-07839 in wgpu 30.
//!
//! The Vulkan backend declares STENCIL_REFERENCE dynamic. wgpu-core sets
//! it only for pipelines whose stencil state reports needing a reference.
//! FemtoVG's winding pass always passes the comparison and increments or
//! decrements the stencil. Vulkan still requires the dynamic state to be set.
//! Remove this patch once wgpu-core sets it for every stencil-enabled draw
//! or the Vulkan backend restricts dynamic state to pipelines that read it.
//!
//! Forward all types and behavior to wgpu-types 30.0.1 except this predicate.
//! The two descriptor types are the API boundary for that single change.
#![forbid(unsafe_code)]
#![no_std]

pub use upstream::*;

#[repr(C)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StencilState {
    pub front: StencilFaceState,
    pub back: StencilFaceState,
    pub read_mask: u32,
    pub write_mask: u32,
}

impl StencilState {
    fn original(&self) -> upstream::StencilState {
        upstream::StencilState {
            front: self.front,
            back: self.back,
            read_mask: self.read_mask,
            write_mask: self.write_mask,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.original().is_enabled()
    }

    pub fn is_read_only(&self, cull_mode: Option<Face>) -> bool {
        self.original().is_read_only(cull_mode)
    }

    pub fn needs_ref_value(&self) -> bool {
        (cfg!(any(windows, target_os = "linux")) && self.is_enabled())
            || self.original().needs_ref_value()
    }
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DepthStencilState {
    pub format: TextureFormat,
    pub depth_write_enabled: Option<bool>,
    pub depth_compare: Option<CompareFunction>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub stencil: StencilState,
    #[cfg_attr(feature = "serde", serde(default))]
    pub bias: DepthBiasState,
}

impl DepthStencilState {
    pub fn stencil(format: TextureFormat, stencil: StencilState) -> Self {
        let state = upstream::DepthStencilState::stencil(format, stencil.original());
        Self {
            format: state.format,
            depth_write_enabled: state.depth_write_enabled,
            depth_compare: state.depth_compare,
            stencil,
            bias: state.bias,
        }
    }

    fn original(&self) -> upstream::DepthStencilState {
        upstream::DepthStencilState {
            format: self.format,
            depth_write_enabled: self.depth_write_enabled,
            depth_compare: self.depth_compare,
            stencil: self.stencil.original(),
            bias: self.bias,
        }
    }

    pub fn is_depth_enabled(&self) -> bool {
        self.original().is_depth_enabled()
    }

    pub fn is_depth_read_only(&self) -> bool {
        self.original().is_depth_read_only()
    }

    pub fn is_stencil_read_only(&self, cull_mode: Option<Face>) -> bool {
        self.original().is_stencil_read_only(cull_mode)
    }

    pub fn is_read_only(&self, cull_mode: Option<Face>) -> bool {
        self.original().is_read_only(cull_mode)
    }
}
