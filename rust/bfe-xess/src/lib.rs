//! Intel XeSS Super Resolution for the Vulkan desktop renderer.
//!
//! Use [`instance`] and [`request_device`] before [`XeSS::new`]. The ordinary
//! wgpu device does not enable all the Vulkan features requested by XeSS.
//! Only the Windows x64 build accesses the optional, application-local DLL.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(unsafe_code)]

#[cfg(any(test, all(windows, target_arch = "x86_64")))]
mod config;

#[cfg(all(windows, target_arch = "x86_64"))]
#[allow(unsafe_code)]
mod native;
#[cfg(all(windows, target_arch = "x86_64"))]
pub use native::{
    device_extensions, instance, replacement_instance, request_device,
    request_device_with_extensions, XeSS,
};

#[cfg(not(all(windows, target_arch = "x86_64")))]
mod unsupported {
    use bfe_upscale::{Frame, Upscaler};
    use wgpu::{Adapter, Device, DeviceDescriptor, Instance, InstanceDescriptor, Queue};

    const REASON: &str = "Intel XeSS-SR requires Windows x86-64 and Vulkan";

    /// The Intel XeSS-SR SDK has no native runtime for this target.
    pub struct XeSS(std::convert::Infallible);

    pub fn instance(_: &InstanceDescriptor) -> Result<Instance, String> {
        Err(REASON.into())
    }

    pub fn request_device(
        _: &Adapter,
        _: &DeviceDescriptor<'_>,
    ) -> Result<(Device, Queue), String> {
        Err(REASON.into())
    }

    impl XeSS {
        pub fn new(_: &Adapter, _: &Device, _: &Queue) -> Result<Self, String> {
            Err(REASON.into())
        }
    }

    impl Upscaler for XeSS {
        fn prepare(&mut self, _: [u32; 2], _: f32) -> Result<[u32; 2], String> {
            match self.0 {}
        }

        fn render(&mut self, _: Frame<'_>) -> Result<(), String> {
            match self.0 {}
        }
    }

    #[test]
    fn unsupported_target_does_not_need_a_device_or_runtime() {
        assert_eq!(
            instance(&InstanceDescriptor::new_without_display_handle()).unwrap_err(),
            REASON
        );
    }
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub use unsupported::{instance, request_device, XeSS};
