//! Device support outlives a size or preset rejection. Only a failed
//! dispatch retires the backend, whose native state may then be invalid.
use bfe_interface::options::{set_available_upscalers, DeviceUpscaler};
use bfe_upscale::Upscaler;

#[derive(Clone, Copy, PartialEq)]
struct Request {
    size: [u32; 2],
    output: [u32; 2],
    min_height: u32,
}

#[derive(Default)]
pub(super) struct Upscalers {
    available: Vec<(DeviceUpscaler, Box<dyn Upscaler>)>,
    active: Option<DeviceUpscaler>,
    // Cache one answer, including rejection. A changed request or explicit
    // switch re-probes it. Never create an unsupported session every frame.
    prepared: Option<(Request, Option<[u32; 2]>)>,
}

impl Upscalers {
    #[cfg(any(test, windows, target_os = "linux"))]
    pub(super) fn supports(&self, kind: DeviceUpscaler) -> bool {
        self.available.iter().any(|(id, _)| *id == kind)
    }

    pub fn register(
        &mut self,
        kind: DeviceUpscaler,
        backend: Result<impl Upscaler + 'static, String>,
    ) {
        match backend {
            Ok(backend) => {
                self.available.push((kind, Box::new(backend)));
                eprintln!("graphics: {} available", kind.label());
            }
            Err(e) => eprintln!("graphics: {} unavailable ({e})", kind.label()),
        }
    }

    pub fn publish(&self) {
        set_available_upscalers(self.available.iter().map(|(kind, _)| *kind));
    }

    pub fn switch(&mut self, next: Option<DeviceUpscaler>) {
        if self.active == next {
            return;
        }
        self.prepared = None;
        if let Some(old) = self.active.take() {
            self.backend(old).release();
        }
        self.active = next.filter(|wanted| self.available.iter().any(|(kind, _)| kind == wanted));
    }

    fn backend(&mut self, kind: DeviceUpscaler) -> &mut dyn Upscaler {
        self.available
            .iter_mut()
            .find(|(id, _)| *id == kind)
            .expect("active upscaler is registered")
            .1
            .as_mut()
    }

    pub fn active(&mut self) -> Option<&mut dyn Upscaler> {
        self.active.map(|kind| self.backend(kind))
    }

    pub(super) fn prepare(
        &mut self,
        kind: DeviceUpscaler,
        size: [u32; 2],
        output: [u32; 2],
        min_height: u32,
    ) -> Option<[u32; 2]> {
        self.switch(Some(kind));
        let request = Request {
            size,
            output,
            min_height,
        };
        if let Some((last, result)) = self.prepared {
            if last == request {
                return result;
            }
        }
        let backend = self.active()?;
        let scale = size[0] as f32 / output[0] as f32;
        let result = if min_height == 0 {
            backend.prepare(output, scale)
        } else {
            backend.prepare_adaptive(output, scale, min_height)
        };
        let result = result.and_then(|input| {
            if input.contains(&0)
                || input[0] > output[0]
                || input[1] > output[1]
                || input[1] < min_height
            {
                Err(format!(
                    "unsuitable input {input:?}, minimum height {min_height}"
                ))
            } else {
                Ok(input)
            }
        });
        let extent = match result {
            Ok(input) => Some(input),
            Err(error) => {
                backend.release();
                eprintln!(
                    "graphics: {} cannot use {size:?} at {output:?} ({error}), using temporal reconstruction",
                    kind.label()
                );
                None
            }
        };
        self.prepared = Some((request, extent));
        extent
    }

    pub fn failed(&mut self, kind: DeviceUpscaler, error: String) {
        eprintln!(
            "graphics: {} failed ({error}), using temporal reconstruction",
            kind.label()
        );
        self.active = None;
        self.prepared = None;
        self.available.retain(|(id, _)| *id != kind);
        self.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_upscale::Frame;
    use std::{cell::Cell, rc::Rc};

    struct Mock(Rc<Cell<usize>>);
    impl Upscaler for Mock {
        fn prepare(&mut self, output: [u32; 2], _: f32) -> Result<[u32; 2], String> {
            Ok(output)
        }
        fn render(&mut self, _: Frame<'_>) -> Result<(), String> {
            unreachable!()
        }
        fn release(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn switching_frees_only_inactive_history_and_isolates_runtime_errors() {
        use DeviceUpscaler::*;
        let first = Rc::new(Cell::new(0));
        let second = Rc::new(Cell::new(0));
        let mut all = Upscalers::default();
        all.register(Fsr, Ok(Mock(first.clone())));
        all.register(MetalFx, Ok(Mock(second.clone())));
        all.switch(Some(Fsr));
        all.switch(Some(Fsr));
        assert_eq!(first.get(), 0);
        all.switch(Some(MetalFx));
        assert_eq!(first.get(), 1);
        all.failed(MetalFx, "simulated refusal".into());
        all.switch(Some(MetalFx));
        assert!(all.active().is_none());
        all.switch(Some(Fsr));
        assert!(all.active().is_some());
        all.switch(None);
        assert_eq!(first.get(), 2);
        assert_eq!(second.get(), 0);
    }
}
