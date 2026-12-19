//! Keep the world and the interface at the same point in a page transition.
//! The page renderer still paints the chrome. A filter first composites
//! everything below that chrome at display resolution, then clears the canvas
//! so those same pixels cannot be blended into the final image a second time.
use super::{Desktop, Frame, Scene};
use crate::graphics::{antialias::Filter, capture::Capture, materials, Context};
use wgpu::{Device, TextureUsages, TextureView};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Pause,
    Dialog,
}

#[derive(Default)]
pub(in crate::graphics) struct Layers {
    deployment: Option<(TextureView, Filter)>,
    blur: Option<Blur>,
}

struct Blur {
    size: [u32; 2],
    scratch: [TextureView; 2],
    pause: Option<TextureView>,
    dialog: Option<TextureView>,
}

impl Blur {
    fn image(device: &Device, size: [u32; 2]) -> TextureView {
        materials::texture(
            device,
            "battle page backdrop",
            size,
            materials::COLOR,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            1,
        )
        .create_view(&Default::default())
    }

    fn for_page(&mut self, page: Page) -> &mut Option<TextureView> {
        match page {
            Page::Pause => &mut self.pause,
            Page::Dialog => &mut self.dialog,
        }
    }
}

impl Desktop {
    fn use_page(&mut self, scene: &mut Scene, view: TextureView, filter: Filter, grade: [f32; 2]) {
        self.native_hud = false;
        self.composite.antialias = filter;
        self.composite.set_grade(&self.queue, grade);
        if let Some(world) = scene.modern.as_mut() {
            world.capture = Some(Capture::new(&self.device, &self.queue, &view, &self.composite, None, None));
        }
        self.result = Some(view);
    }
}

impl Context {
    // The deployment controller has a matching retained GL stage, which is
    // restored separately. Reference the original world until the next draw.
    pub(crate) fn keep_deployment(&self, scene: &mut Scene) {
        if let (Some(desktop), Some(world)) = (&self.modern, scene.modern.as_mut()) {
            let desktop = desktop.borrow();
            world.pages.deployment = desktop
                .result
                .as_ref()
                .filter(|_| desktop.frame == Frame::World)
                .map(|view| (view.clone(), desktop.composite.antialias));
        }
    }

    pub(crate) fn reuse_deployment(&self, scene: &mut Scene) -> bool {
        let Some(world) = scene.modern.as_mut() else {
            // OpenGL stores its entire backdrop in the retained stage.
            return true;
        };
        let (Some(desktop), Some((view, filter))) = (&self.modern, world.pages.deployment.take())
        else {
            return false;
        };
        let mut desktop = desktop.borrow_mut();
        desktop.frame = Frame::Kept;
        // Deployment retains raw world color. Pause and dialog backdrops
        // below already include the adjusted scene and any UI over it.
        let grade = scene.bridge.r.post_chain.scene_grade();
        desktop.use_page(scene, view, filter, grade);
        true
    }

    pub(crate) fn reuse_page(&self, scene: &mut Scene, page: Page) -> Result<bool, String> {
        let Some(desktop) = &self.modern else {
            return Ok(false);
        };
        let size = scene.size.map(|n| n as u32);
        let Some(view) = scene
            .modern
            .as_mut()
            .and_then(|world| world.pages.blur.as_mut())
            .filter(|cache| cache.size == size)
            .and_then(|cache| cache.for_page(page).clone())
        else {
            return Ok(false);
        };
        let mut desktop = desktop.borrow_mut();
        desktop.frame = Frame::Kept;
        desktop.use_page(scene, view, Filter::Off, [0.; 2]);
        scene.modern_canvas(false)?;
        Ok(true)
    }

    pub(crate) fn blur_page(
        &self,
        scene: &mut Scene,
        page: Page,
        sigma: f64,
    ) -> Result<bool, String> {
        let (Some(desktop), Some(world)) = (&self.modern, scene.modern.as_mut()) else {
            return Ok(false);
        };
        let desktop = &mut *desktop.borrow_mut();
        let Some(background) = desktop
            .result
            .as_ref()
            .filter(|_| desktop.frame != Frame::Interface)
        else {
            return Ok(false);
        };
        let size = scene.size.map(|n| n as u32);
        let device = &desktop.device;
        let queue = &desktop.queue;
        if world.pages.blur.as_ref().is_none_or(|b| b.size != size) {
            world.pages.blur = Some(Blur {
                size,
                scratch: std::array::from_fn(|_| Blur::image(device, size)),
                pause: None,
                dialog: None,
            });
        }
        let layers = world.pages.blur.as_mut().unwrap();
        let result = layers
            .for_page(page)
            .get_or_insert_with(|| Blur::image(device, size))
            .clone();
        if !std::mem::take(&mut desktop.ui.pending) {
            desktop.composite.canvas(
                device,
                queue,
                &scene.bridge.r.core.gl,
                Some(scene.canvas.framebuffer),
                size,
            )?;
        }
        desktop.composite.blur(
            device,
            queue,
            background,
            &layers.scratch,
            &result,
            sigma as f32,
        );
        desktop.use_page(scene, result, Filter::Off, [0.; 2]);
        scene.modern_canvas(false)?;
        Ok(true)
    }
}
