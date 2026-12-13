//! Name what was actually presented, including SDK rounding, device
//! fallback, stereo eye sizes and the negotiated multisample count.
use super::{antialias::Filter, resolve::Mode, ActiveUpscaler};
use bfe_interface::options::DeviceUpscaler;
use std::fmt::{self, Display};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Presentation {
    pub backend: &'static str,
    pub input: [u32; 2],
    pub output: [u32; 2],
    pub method: &'static str,
    pub aa: &'static str,
}

pub(super) struct Applied {
    pub backend: wgpu::Backend,
    pub input: [u32; 2],
    pub output: [u32; 2],
    pub stereo: bool,
    pub requested: Mode,
    pub temporal: bool,
    pub device: Option<ActiveUpscaler>,
    pub samples: u32,
    pub filter: Filter,
}

impl Applied {
    pub fn presentation(&self) -> Presentation {
        let backend = match self.backend {
            wgpu::Backend::Metal => "Metal",
            wgpu::Backend::Vulkan => "Vulkan",
            wgpu::Backend::Dx12 => "DX12",
            _ => "wgpu",
        };
        let mut input = self.input;
        let mut output = self.output;
        let method = if let Some(active) = self.device {
            input = active.input;
            output = active.output;
            match active.kind {
                DeviceUpscaler::MetalFx => "MetalFX",
                DeviceUpscaler::Dlss => "DLSS",
                DeviceUpscaler::XeSS => "XeSS",
                DeviceUpscaler::Fsr => "FSR 3.1",
            }
        } else if self.temporal {
            "Temporal"
        } else if input[0] > output[0] || input[1] > output[1] {
            "SSAA"
        } else if input == output {
            "Native"
        } else if self.requested == Mode::Spatial {
            "Spatial"
        } else {
            "Bilinear"
        };
        let aa = if self.temporal || self.device.is_some() || method == "SSAA" {
            ""
        } else {
            match (self.samples, self.filter) {
                (8, _) => "MSAA 8x",
                (4, _) => "MSAA 4x",
                (2, _) => "MSAA 2x",
                (_, Filter::Fast) => "FXAA Fast",
                (_, Filter::Quality) => "FXAA",
                (_, Filter::Off) => "AA off",
            }
        };
        let method = if self.stereo {
            match method {
                "FSR 3.1" => "OpenXR FSR 3.1",
                "Temporal" => "OpenXR Temporal",
                "Spatial" => "OpenXR Spatial",
                "Bilinear" => "OpenXR Bilinear",
                "SSAA" => "OpenXR SSAA",
                _ => "OpenXR",
            }
        } else {
            method
        };
        Presentation {
            backend,
            input,
            output,
            method,
            aa,
        }
    }
}

impl Display for Presentation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [iw, ih] = self.input;
        let [ow, oh] = self.output;
        write!(f, "{} {} {iw}x{ih}", self.backend, self.method)?;
        if self.input != self.output {
            write!(f, ">{ow}x{oh}")?;
        }
        if !self.aa.is_empty() {
            write!(f, " {}", self.aa)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn selection() -> Applied {
        Applied {
            backend: wgpu::Backend::Metal,
            input: [1280, 720],
            output: [1920, 1080],
            stereo: false,
            requested: Mode::Device(DeviceUpscaler::MetalFx),
            temporal: true,
            device: None,
            samples: 4,
            filter: Filter::Quality,
        }
    }
    #[test]
    fn sdk_rounding_and_fallback_reflect_the_submitted_frame() {
        let mut a = selection();
        a.device = Some(ActiveUpscaler {
            kind: DeviceUpscaler::MetalFx,
            input: [1286, 723],
            output: a.output,
        });
        assert_eq!(
            a.presentation().to_string(),
            "Metal MetalFX 1286x723>1920x1080"
        );
        assert_eq!(
            selection().presentation().to_string(),
            "Metal Temporal 1280x720>1920x1080"
        );
    }
    #[test]
    fn a_headset_has_its_own_resolution_and_multisampling() {
        let mut a = selection();
        a.stereo = true;
        a.backend = wgpu::Backend::Vulkan;
        assert_eq!(
            a.presentation().to_string(),
            "Vulkan OpenXR Temporal 1280x720>1920x1080"
        );
        a.temporal = false;
        a.output = a.input;
        assert_eq!(
            a.presentation().to_string(),
            "Vulkan OpenXR 1280x720 MSAA 4x"
        );
    }
    #[test]
    fn above_native_suspends_reconstruction_and_antialiasing() {
        let mut a = selection();
        a.temporal = false;
        a.input = [2560, 1440];
        assert_eq!(
            a.presentation().to_string(),
            "Metal SSAA 2560x1440>1920x1080"
        );
    }
}
