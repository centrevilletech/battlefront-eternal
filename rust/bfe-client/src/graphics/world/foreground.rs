//! A view model has its own short projection. After world effects, let
//! temporal reconstruction see a screen-locked surface over the scene.
//! Keep the original scene depth available until the last world draw.
use super::{Pipeline, Target, DEPTH};
use wgpu::*;

fn pipeline(device: &Device) -> RenderPipeline {
    let shader = device.create_shader_module(include_wgsl!("foreground.wgsl"));
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("first-person coverage"),
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Pipeline {
    pub(super) fn cover_foreground(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        target: &Target,
        coverage: &TextureView,
    ) {
        let pipe = self.foreground.get_or_init(|| pipeline(device));
        let group = target.foreground_input.get_or_init(|| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("first-person coverage"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(coverage),
                }],
            })
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("lock first-person depth for reconstruction"),
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}
