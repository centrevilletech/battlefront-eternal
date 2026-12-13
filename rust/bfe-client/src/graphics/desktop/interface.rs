//! Slint renders directly into the battle device. Keep panel color separate
//! from scenery so filters, temporal scaling and XR never resample its text.
use super::Desktop;
use crate::{
    graphics::{
        capture,
        composite::PageBase,
        materials,
        menu_backdrop::{LoadingImages, MenuBackdrop},
        Context,
    },
    scene::Scene,
};
use slint::platform::femtovg_renderer::FemtoVGWGPURenderer;
use wgpu::{Device, Texture, TextureUsages, TextureView};

struct Controls {
    texture: Texture,
    view: TextureView,
}

impl Controls {
    fn new(device: &Device, size: [u32; 2], label: &str) -> Self {
        let texture = materials::texture(
            device,
            label,
            size,
            materials::COLOR,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            1,
        );
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }

    fn size(&self) -> [u32; 2] {
        [self.texture.width(), self.texture.height()]
    }
}

#[derive(Default)]
pub(super) struct Interface {
    controls: Option<Controls>,
    backdrop: Option<Controls>,
    base: PageBase,
    over: Option<wgpu::util::TextureBlitter>,
    // A modal can paint twice before the one host-owned present. A filter
    // in between consumes the first layer and starts a fresh overlay.
    pub(super) pending: bool,
    // Keep the last composed page available to the screenshot harness.
    last: Option<Texture>,
}

impl Interface {
    pub(super) fn reset(&mut self) {
        self.pending = false;
        self.base = PageBase::Canvas;
        self.last = None;
    }

    fn target(&mut self, device: &Device, size: [u32; 2]) -> Texture {
        if self.controls.as_ref().is_none_or(|c| c.size() != size) {
            self.pending = false;
            self.last = None;
            self.controls = Some(Controls::new(device, size, "Slint controls"));
        }
        self.controls.as_ref().unwrap().texture.clone()
    }
}

impl Context {
    pub(crate) fn setup_page(&self) {
        if let Some(desktop) = &self.modern {
            desktop.borrow_mut().ui.base = PageBase::Setup;
        }
    }

    pub(crate) fn loading_images(&self) -> Option<LoadingImages> {
        Some(self.modern.as_ref()?.borrow().menu.loading_images())
    }

    pub(crate) fn menu_preview(&self) -> Option<Texture> {
        self.modern
            .as_ref()?
            .borrow()
            .menu
            .preview_texture()
            .cloned()
    }

    /// The shell owns its models and movies. This canvas lives on the
    /// presentation device and is also used for the headset's panel.
    pub(crate) fn with_menu<R>(
        &self,
        draw: impl FnOnce(&mut MenuBackdrop, &TextureView) -> R,
    ) -> Option<R> {
        let desktop = &mut *self.modern.as_ref()?.borrow_mut();
        if desktop.health.failed() {
            return None;
        }
        let size = [desktop.config.width, desktop.config.height];
        let ui = &mut desktop.ui;
        if ui.backdrop.as_ref().is_none_or(|b| b.size() != size) {
            ui.backdrop = Some(Controls::new(&desktop.device, size, "menu backdrop"));
        }
        let view = &ui.backdrop.as_ref()?.view;
        ui.base = PageBase::Shell(view.clone());
        Some(draw(&mut desktop.menu, view))
    }

    pub(crate) fn page_renderer(&self) -> Result<Option<FemtoVGWGPURenderer>, String> {
        let Some(native) = &self.modern else {
            return Ok(None);
        };
        let gpu = native.borrow();
        gpu.health.check()?;
        let renderer =
            FemtoVGWGPURenderer::new(gpu.instance.clone(), gpu.device.clone(), gpu.queue.clone())
                .map_err(|e| e.to_string())?;
        eprintln!("graphics: wgpu Slint pages on {:?}", gpu.adapter.backend);
        Ok(Some(renderer))
    }

    pub(crate) fn render_ui(
        &self,
        renderer: &FemtoVGWGPURenderer,
        gl: &glow::Context,
        framebuffer: glow::Framebuffer,
        size: [i32; 2],
        pass: i32,
    ) -> Result<(), String> {
        let native = self
            .modern
            .as_ref()
            .ok_or("missing Slint graphics device")?;
        let size = size.map(|n| n.max(1) as u32);
        // Slint can invoke application callbacks. Do not keep the desktop
        // mutably borrowed across a call into the component tree.
        let target = {
            let desktop = &mut *native.borrow_mut();
            desktop.health.check()?;
            desktop.ui.target(&desktop.device, size)
        };
        renderer
            .render_to_texture(&target)
            .map_err(|e| e.to_string())?;
        let mut desktop = native.borrow_mut();
        desktop.health.check()?;
        desktop.finish_ui(gl, framebuffer, size, pass)
    }

    /// Gate and user screenshots see the same controls as the swapchain.
    pub(crate) fn menu_pixels(&self, size: [i32; 2]) -> Option<Result<Vec<u8>, String>> {
        let desktop = self.modern.as_ref()?.borrow();
        let image = desktop.ui.last.as_ref()?;
        (size == [image.width() as i32, image.height() as i32])
            .then(|| capture::rgba(&desktop.device, &desktop.queue, image, false))
    }

    pub(crate) fn capture_ui(&self, scene: &mut Scene) {
        let Some(modern) = &self.modern else { return };
        let desktop = modern.borrow();
        if desktop.ui.pending {
            if let Some(capture) = scene.modern.as_mut().and_then(|w| w.capture.as_mut()) {
                capture.attach_overlay(
                    desktop
                        .stereo_hud
                        .view(0)
                        .unwrap_or(&desktop.composite.view),
                );
            }
        }
    }
}

impl Desktop {
    fn finish_ui(
        &mut self,
        gl: &glow::Context,
        framebuffer: glow::Framebuffer,
        size: [u32; 2],
        pass: i32,
    ) -> Result<(), String> {
        let controls = self
            .ui
            .controls
            .as_ref()
            .ok_or("Slint lost its render target")?;
        if controls.size() != size {
            return Err("Slint target changed while painting".into());
        }
        if let PageBase::Shell(base) = &self.ui.base {
            if pass == 1 {
                // The shell blurs this page before painting the dialog.
                // Both inputs are top-down at this stage.
                let over = self.ui.over.get_or_insert_with(|| {
                    wgpu::util::TextureBlitterBuilder::new(&self.device, materials::COLOR)
                        .sample_type(wgpu::FilterMode::Linear)
                        .blend_state(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING)
                        .build()
                });
                let mut encoder = self.device.create_command_encoder(&Default::default());
                over.copy(&self.device, &mut encoder, &controls.view, base);
                self.queue.submit([encoder.finish()]);
                return Ok(());
            }
        }
        if !matches!(self.ui.base, PageBase::Canvas) {
            self.composite.upload(&self.device, size);
        } else if pass != 2 || !self.ui.pending {
            self.composite
                .canvas(&self.device, &self.queue, gl, Some(framebuffer), size)?;
        }
        self.composite
            .page(&self.device, &self.queue, &controls.view, &self.ui.base);
        self.ui.base = PageBase::Canvas;
        self.ui.last = Some(self.composite.overlay.clone());
        self.ui.pending = true;
        Ok(())
    }
}
