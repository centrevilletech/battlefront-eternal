//! A lost surface can be replaced and a lost headset can be disconnected.
//! The Vulkan device is shared by both, so losing it ends this session.
//! Driver callbacks may run inside a poll or on another thread. Do not
//! borrow the renderer, submit work, or hold a device handle in either one.
use std::sync::{Arc, OnceLock};
use wgpu::{Device, DeviceLostReason, Error};

#[derive(Default, Clone)]
pub(super) struct Health(Arc<OnceLock<&'static str>>);

impl Health {
    pub(super) fn watch(device: &Device) -> Self {
        let status = Self::default();
        let lost = status.clone();
        device.set_device_lost_callback(move |reason, message| {
            if lost
                .0
                .set("The graphics device disconnected or was reset.")
                .is_ok()
                && reason != DeviceLostReason::Destroyed
            {
                eprintln!("graphics: device lost ({reason:?}) {message}");
            }
        });
        let errors = status.clone();
        device.on_uncaptured_error(Arc::new(move |error: Error| {
            // Feature and asset probes have their own error scopes and
            // recovery paths. Only unhandled failures reach this callback.
            let reason = match error {
                Error::OutOfMemory { .. } => "The graphics device ran out of memory.",
                Error::Internal { .. } => "The graphics driver reported an internal error.",
                Error::Validation { .. } => "The graphics device rejected a rendering command.",
            };
            if errors.0.set(reason).is_ok() {
                eprintln!("graphics: {error}");
            }
        }));
        status
    }

    pub(super) fn failed(&self) -> bool {
        self.0.get().is_some()
    }

    pub(super) fn check(&self) -> Result<(), String> {
        match self.0.get() {
            None => Ok(()),
            Some(message) => Err(format!(
                "{message} Restart the game. If this keeps happening, launch with BFE_RENDERER=opengl."
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_fault_is_shared_only_with_this_device() {
        let device = Health::default();
        let monitor = device.clone();
        std::thread::spawn(move || {
            let _ = monitor.0.set("Original fault.");
            let _ = monitor.0.set("Cleanup fault.");
        })
        .join()
        .unwrap();
        let message = device.check().unwrap_err();
        assert!(message.starts_with("Original fault."));
        assert!(message.contains("BFE_RENDERER=opengl"));
        assert!(device.failed());
        assert!(Health::default().check().is_ok());
    }

    #[test]
    #[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
    fn a_scoped_error_can_recover_but_a_destroyed_device_cannot() {
        use wgpu::*;
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN | Backends::METAL,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (gpu, _queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let state = Health::watch(&gpu);
        let scope = gpu.push_error_scope(ErrorFilter::Validation);
        let invalid = gpu.create_buffer(&BufferDescriptor {
            label: Some("invalid optional buffer for fallback test"),
            size: 16,
            usage: BufferUsages::empty(),
            mapped_at_creation: false,
        });
        assert!(pollster::block_on(scope.pop()).is_some());
        drop(invalid);
        state.check().unwrap();
        gpu.destroy();
        let _ = gpu.poll(PollType::wait_indefinitely());
        assert!(state.failed());
        assert!(state.check().unwrap_err().contains("reset"));
    }
}
