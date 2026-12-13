//! Preserve the far bank at the projection change. Every near surface
//! fades into this same image, even if another near surface drew first.
//! When possible, render into the immutable horizon directly. This avoids
//! copying the whole image and reloading the output at the bank boundary.
use super::{materials, sun, Pipeline, Target, COLOR};
use std::cell::OnceCell;
use wgpu::*;

pub(super) struct Snapshot {
    pub view: TextureView,
    inputs: BindGroup,
    pub receiver: BindGroup,
    backdrop: OnceCell<BindGroup>,
}

impl Snapshot {
    pub fn empty(device: &Device) -> TextureView {
        // A single texel identifies a pass without a far bank, e.g. arms
        // or a probe rendering a sky into its own texture.
        materials::texture(
            device,
            "no distant scene",
            [1; 2],
            COLOR,
            TextureUsages::TEXTURE_BINDING,
            1,
        )
        .create_view(&Default::default())
    }

    pub fn prepare<'a>(
        cache: &'a mut Option<Self>,
        device: &Device,
        pipeline: &Pipeline,
        maps: &sun::Maps,
        color: &TextureView,
    ) -> &'a Self {
        let src = color.texture();
        if cache
            .as_ref()
            .is_none_or(|s| s.view.texture().format() != src.format() || s.inputs != maps.receiver)
        {
            let view = materials::texture(
                device,
                "distant scene",
                [src.width(), src.height()],
                src.format(),
                TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_DST
                    | TextureUsages::RENDER_ATTACHMENT,
                1,
            )
            .create_view(&Default::default());
            let receiver = maps.inputs.bind(device, &pipeline.receiver, &view);
            *cache = Some(Self {
                view,
                inputs: maps.receiver.clone(),
                receiver,
                backdrop: OnceCell::new(),
            });
        }
        cache.as_ref().unwrap()
    }

    pub fn draw(&self, device: &Device, pipeline: &Pipeline, pass: &mut RenderPass<'_>) {
        let pipe = pipeline
            .distant
            .get(device, self.view.texture().format(), true);
        let group = self.backdrop.get_or_init(|| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("horizon backdrop"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&self.view),
                }],
            })
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub fn capture(
        device: &Device,
        encoder: &mut CommandEncoder,
        pipeline: &Pipeline,
        target: &Target,
        maps: &sun::Maps,
        color: &TextureView,
    ) -> BindGroup {
        let mut cache = target.horizon.borrow_mut();
        let far = Self::prepare(&mut cache, device, pipeline, maps, color);
        let src = color.texture();
        encoder.copy_texture_to_texture(
            src.as_image_copy(),
            far.view.texture().as_image_copy(),
            src.size(),
        );
        far.receiver.clone()
    }
}
