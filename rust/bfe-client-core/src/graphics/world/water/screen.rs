//! Per-target color snapshots and underwater screen passes. An eye never
//! samples its own current attachment. A desktop tint also stays out of the
//! reconstruction history, including external upscalers' output images.
use super::{bloom, buffer, materials, pipelines::Programs, Draw, Pipelines, Plan, Target, COLOR};
use crate::graphics::world::Pipeline;
use wgpu::*;

pub(in crate::graphics::world) struct Copy {
    pub(super) plan: Plan,
    pub(super) surface: bool,
    pub(super) reflected: bool,
    uniform: Buffer,
    anisotropy: u16,
    tiled: Sampler,
    color: Option<Texture>,
    plain: BindGroup,
    mirror: Option<(Texture, BindGroup)>,
    post: Option<Output>,
}

/// Temporal reconstruction alternates two history views. Retain bindings for
/// both rather than constructing a new one every submerged desktop frame.
struct Output {
    color: TextureView,
    sources: [Option<(TextureView, BindGroup)>; 2],
    next: usize,
}

impl Output {
    fn new(device: &Device, source: &TextureView) -> Self {
        let t = source.texture();
        let color = materials::texture(
            device,
            "underwater display",
            [t.width(), t.height()],
            COLOR,
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            1,
        )
        .create_view(&Default::default());
        Self {
            color,
            sources: [None, None],
            next: 0,
        }
    }

    fn source(&mut self, device: &Device, pipes: &Programs, view: &TextureView) -> usize {
        if let Some(index) = self.sources.iter().position(|s| {
            s.as_ref()
                .is_some_and(|(v, _)| v.texture() == view.texture())
        }) {
            return index;
        }
        let index = self.next;
        self.next ^= 1;
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("underwater post input"),
            layout: &pipes.resolved,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(view),
            }],
        });
        self.sources[index] = Some((view.clone(), group));
        index
    }
}

impl Copy {
    fn bind(
        device: &Device,
        pipes: &Programs,
        target: &Target,
        uniform: &Buffer,
        color: Option<&Texture>,
        mirror: &TextureView,
        tiled: &Sampler,
    ) -> BindGroup {
        let opaque = color.map(|t| t.create_view(&Default::default()));
        let depth = if color.is_some() {
            target.sampled_depth(device)
        } else {
            &pipes.no_depth
        };
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("water eye and snapshots"),
            layout: &pipes.scene,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&pipes.clamp),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(depth),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(opaque.as_ref().unwrap_or(&pipes.empty)),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(mirror),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(tiled),
                },
            ],
        })
    }

    fn new(
        device: &Device,
        pipes: &Programs,
        target: &Target,
        format: Option<TextureFormat>,
        values: &Draw,
        anisotropy: u16,
    ) -> Self {
        let uniform = buffer(
            device,
            "water eye",
            bytemuck::bytes_of(values),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let color = format.map(|format| {
            materials::texture(
                device,
                "water scene color",
                [target.color.width(), target.color.height()],
                format,
                TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                1,
            )
        });
        // Only the eye groups depend on the sampling preference. Changing
        // it never rebuilds all of the normal, bump and mask frame pairs.
        let tiled = super::pipelines::filtered(device, AddressMode::Repeat, anisotropy);
        let plain = Self::bind(
            device,
            pipes,
            target,
            &uniform,
            color.as_ref(),
            &pipes.empty,
            &tiled,
        );
        Self {
            uniform,
            anisotropy,
            tiled,
            color,
            plain,
            mirror: None,
            post: None,
            plan: Plan::default(),
            surface: true,
            reflected: false,
        }
    }

    pub(super) fn ensure<'a>(
        slot: &'a mut Option<Self>,
        device: &Device,
        pipes: &Programs,
        target: &Target,
        format: Option<TextureFormat>,
        values: &Draw,
        anisotropy: u16,
    ) -> &'a mut Self {
        if slot.as_ref().is_none_or(|held| {
            held.anisotropy != anisotropy
                || (format.is_some() && held.color.as_ref().map(Texture::format) != format)
        }) {
            *slot = Some(Self::new(device, pipes, target, format, values, anisotropy));
        }
        slot.as_mut().unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn publish(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Programs,
        target: &Target,
        values: &Draw,
        plan: Plan,
        surface: bool,
        mirror: Option<&super::mirror::Sample<'_>>,
    ) {
        self.plan = plan;
        self.surface = surface;
        self.reflected = mirror.is_some();
        if let Some(image) = mirror {
            if self
                .mirror
                .as_ref()
                .is_none_or(|(texture, _)| texture != image.view.texture())
            {
                let group = Self::bind(
                    device,
                    pipes,
                    target,
                    &self.uniform,
                    self.color.as_ref(),
                    image.view,
                    &self.tiled,
                );
                self.mirror = Some((image.view.texture().clone(), group));
            }
        }
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(values));
    }

    pub(super) fn scene(&self) -> &BindGroup {
        if self.reflected {
            &self.mirror.as_ref().unwrap().1
        } else {
            &self.plain
        }
    }

    pub(super) fn snapshot(&self, encoder: &mut CommandEncoder, source: &Texture) {
        let Some(color) = &self.color else { return };
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            color.as_image_copy(),
            source.size(),
        );
    }
}

fn screen(
    encoder: &mut CommandEncoder,
    label: &'static str,
    image: &TextureView,
    pipeline: &RenderPipeline,
    eye: &BindGroup,
    source: Option<&BindGroup>,
    blend: bool,
) {
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: image,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: if blend {
                    LoadOp::Load
                } else {
                    LoadOp::Clear(Color::TRANSPARENT)
                },
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, eye, &[]);
    if let Some(source) = source {
        pass.set_bind_group(1, source, &[]);
    }
    pass.draw(0..3, 0..1);
}

impl Pipelines {
    pub(in crate::graphics::world) fn fog(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        target: &Target,
        color: &TextureView,
    ) -> usize {
        let cache = target.water.borrow();
        let Some(eye) = cache.as_ref().filter(|c| c.plan.fog) else {
            return 0;
        };
        eye.snapshot(encoder, color.texture());
        // Opaque depth is no longer in use. Refresh it after all transparent
        // draws, including the depth written by the underside of the water.
        encoder.copy_texture_to_texture(
            target.depth.texture().as_image_copy(),
            target.sampled_depth(device).texture().as_image_copy(),
            target.color.size(),
        );
        let pipes = &self.loaded().variants[usize::from(color.texture().format() == bloom::WIDE)];
        screen(
            encoder,
            "underwater fog",
            color,
            &pipes.fog,
            &eye.plain,
            None,
            false,
        );
        1
    }

    pub(in crate::graphics::world) fn tint(
        &self,
        encoder: &mut CommandEncoder,
        target: &Target,
    ) -> usize {
        let mut cache = target.water.borrow_mut();
        let Some(eye) = cache.as_mut().filter(|c| c.plan.tint) else {
            return 0;
        };
        eye.plan.tint = false;
        screen(
            encoder,
            "underwater tint",
            &target.view,
            &self.loaded().tint_overlay,
            &eye.plain,
            None,
            true,
        );
        1
    }
}

impl Pipeline {
    pub(in crate::graphics) fn tint_desktop(
        &self,
        device: &Device,
        queue: &Queue,
        target: &Target,
        color: TextureView,
        draws: &mut usize,
    ) -> TextureView {
        let mut cache = target.water.borrow_mut();
        let Some(eye) = cache.as_mut().filter(|c| c.plan.tint) else {
            return color;
        };
        eye.plan.tint = false;
        if eye
            .post
            .as_ref()
            .is_none_or(|o| o.color.texture().size() != color.texture().size())
        {
            eye.post = Some(Output::new(device, &color));
        }
        let output = eye.post.as_mut().unwrap();
        let index = output.source(device, self.water.loaded(), &color);
        let group = &output.sources[index].as_ref().unwrap().1;
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("post-reconstruction underwater tint"),
        });
        screen(
            &mut encoder,
            "underwater tint",
            &output.color,
            &self.water.loaded().tint_output,
            &eye.plain,
            Some(group),
            false,
        );
        queue.submit([encoder.finish()]);
        *draws += 1;
        output.color.clone()
    }
}
