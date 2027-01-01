//! Give temporal reconstruction the visible contribution of blended effects.
//! Both samples come from this frame and use the same jitter. Behind-wall
//! effects, rejected fragments and areas with only opaque motion stay black.
use super::{materials, Pipeline, Target};
use std::cell::RefCell;
use wgpu::*;

const FORMAT: TextureFormat = TextureFormat::R8Unorm;

pub(super) struct Mask {
    output: TextureView,
    stable_grid: bool,
    inputs: RefCell<Option<Inputs>>,
}

struct Inputs {
    scene: TextureView,
    opaque: Texture,
    pipeline: RenderPipeline,
    group: BindGroup,
}

impl Target {
    pub(in crate::graphics) fn track_effects(
        &mut self,
        device: &Device,
        grid: Option<bfe_upscale::MaskGrid>,
    ) {
        let Some(grid) = grid else {
            self.reactive = None;
            return;
        };
        let stable_grid = grid == bfe_upscale::MaskGrid::Stable;
        let mask = self.reactive.get_or_insert_with(|| {
            let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
            #[cfg(test)]
            let usage = usage | TextureUsages::COPY_SRC;
            let output = materials::texture(
                device,
                "reactive mask",
                [self.color.width(), self.color.height()],
                FORMAT,
                usage,
                1,
            )
            .create_view(&Default::default());
            Mask {
                output,
                stable_grid,
                inputs: RefCell::new(None),
            }
        });
        mask.stable_grid = stable_grid;
    }

    pub(in crate::graphics) fn reactive_mask(&self) -> Option<&TextureView> {
        self.reactive.as_ref().map(|m| &m.output)
    }
}

impl Mask {
    pub(super) fn capture(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: &Pipeline,
        scene: &TextureView,
        depth: &TextureView,
    ) {
        let pipe = world.reactive[usize::from(self.stable_grid)]
            .get_or_init(|| pipeline(device, self.stable_grid));
        let mut slot = self.inputs.borrow_mut();
        // A change of look can replace the HDR surface without a resize.
        if slot
            .as_ref()
            .is_none_or(|s| s.scene != *scene || s.pipeline != *pipe)
        {
            let src = scene.texture();
            let opaque = materials::texture(
                device,
                "opaque scene before blended effects",
                [src.width(), src.height()],
                src.format(),
                TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                1,
            );
            let before = opaque.create_view(&Default::default());
            let entries = [
                BindGroupEntry {
                    binding: 0,
                    resource: world.frames[1].0.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&before),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(scene),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(depth),
                },
            ];
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("temporal effect inputs"),
                layout: &pipe.get_bind_group_layout(0),
                entries: if self.stable_grid {
                    &entries
                } else {
                    &entries[1..]
                },
            });
            *slot = Some(Inputs {
                scene: scene.clone(),
                opaque,
                pipeline: pipe.clone(),
                group,
            });
        }
        encoder.copy_texture_to_texture(
            scene.texture().as_image_copy(),
            slot.as_ref().unwrap().opaque.as_image_copy(),
            scene.texture().size(),
        );
    }

    pub(super) fn finish(&self, encoder: &mut CommandEncoder) {
        let slot = self.inputs.borrow();
        let inputs = slot
            .as_ref()
            .expect("opaque capture precedes effect resolve");
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("temporal effect mask"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &self.output,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&inputs.pipeline);
        pass.set_bind_group(0, &inputs.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn pipeline(device: &Device, stable_grid: bool) -> RenderPipeline {
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("temporal effect coverage"),
        source: ShaderSource::Wgsl(
            concat!(
                include_str!("../camera.wgsl"),
                include_str!("reactive.wgsl")
            )
            .into(),
        ),
    });
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("temporal effect coverage"),
        layout: None,
        vertex: VertexState {
            module: &module,
            entry_point: Some("vertex"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &module,
            entry_point: Some(if stable_grid { "stable" } else { "raster" }),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}
