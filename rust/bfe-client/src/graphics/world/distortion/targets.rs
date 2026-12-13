//! A target owns its field and scene copy. A supersampled desktop can also
//! need a reduced blur copy. Reuse all level views and bindings across frames.
use super::{Pipelines, Plan, Snapshot};
use crate::graphics::world::{bloom, materials, Pipeline, Resident, Target};
use std::cell::OnceCell;
use wgpu::*;

#[derive(Default)]
pub(in crate::graphics::world) struct Cache {
    full: Option<Pyramid>,
    reduced: Option<Pyramid>,
}

struct Pyramid {
    source: TextureView,
    input: BindGroup,
    scene: TextureView,
    sample: BindGroup,
    levels: Vec<(TextureView, BindGroup)>,
    field: OnceCell<Field>,
}

struct Field {
    view: TextureView,
    depth: BindGroup,
    composite: BindGroup,
}

fn texture(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

fn sampler(pipes: &Pipelines) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding: 1,
        resource: BindingResource::Sampler(&pipes.clamp),
    }
}

fn pass<'a>(
    encoder: &'a mut CommandEncoder,
    label: &'static str,
    view: &TextureView,
    load: LoadOp<Color>,
    depth: Option<&TextureView>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: depth.map(|view| RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

impl Cache {
    fn pyramid(
        &mut self,
        device: &Device,
        pipes: &Pipelines,
        source: &TextureView,
        size: [u32; 2],
    ) -> &Pyramid {
        let color = source.texture();
        let slot = if size == [color.width(), color.height()] {
            &mut self.full
        } else {
            &mut self.reduced
        };
        // Bloom can replace the source even at the same size and format.
        if slot.as_ref().is_none_or(|p| {
            let t = p.scene.texture();
            &p.source != source || [t.width(), t.height()] != size
        }) {
            *slot = Some(Pyramid::new(device, pipes, source, size));
        }
        slot.as_ref().unwrap()
    }
}

impl Pyramid {
    fn new(device: &Device, pipes: &Pipelines, source: &TextureView, size: [u32; 2]) -> Self {
        let count = 1 + size[0].max(size[1]).ilog2();
        let image = materials::texture(
            device,
            "distortion scene copy",
            size,
            source.texture().format(),
            TextureUsages::COPY_DST
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::RENDER_ATTACHMENT,
            count,
        );
        let bind = |view: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("distortion color"),
                layout: &pipes.scene,
                entries: &[texture(0, view), sampler(pipes)],
            })
        };
        let scene = image.create_view(&Default::default());
        let levels = (0..count)
            .map(|level| {
                // Source and render attachment must be disjoint subresources.
                let view = image.create_view(&TextureViewDescriptor {
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                });
                let group = bind(&view);
                (view, group)
            })
            .collect();
        Self {
            source: source.clone(),
            input: bind(source),
            sample: bind(&scene),
            scene,
            levels,
            field: OnceCell::new(),
        }
    }

    fn capture(
        &self,
        encoder: &mut CommandEncoder,
        downsample: &RenderPipeline,
        snapshot: Snapshot,
    ) -> usize {
        let src = self.source.texture();
        let dst = self.scene.texture();
        let resize = src.size() != dst.size();
        let copy = !resize && !snapshot.skip_base;
        if copy {
            encoder.copy_texture_to_texture(src.as_image_copy(), dst.as_image_copy(), src.size());
        }
        let first = usize::from(!resize);
        let mut draws = 0;
        for level in first..=snapshot.last_mip as usize {
            let source = if level == first && !copy {
                &self.input
            } else {
                &self.levels[level - 1].1
            };
            let mut render = pass(
                encoder,
                "distortion mip",
                &self.levels[level].0,
                LoadOp::Clear(Color::TRANSPARENT),
                None,
            );
            render.set_pipeline(downsample);
            render.set_bind_group(0, source, &[]);
            render.draw(0..3, 0..1);
            draws += 1;
        }
        draws
    }
}

impl Field {
    fn new(device: &Device, pipes: &Pipelines, target: &Target, scene: &TextureView) -> Self {
        let color = target.color.size();
        let view = materials::texture(
            device,
            "signed heat distortion",
            [color.width.div_ceil(2), color.height.div_ceil(2)],
            bloom::WIDE,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            1,
        )
        .create_view(&Default::default());
        let opaque = target.sampled_depth(device);
        let depth = device.create_bind_group(&BindGroupDescriptor {
            label: Some("heat particle depth"),
            layout: &pipes.depth,
            entries: &[texture(2, opaque)],
        });
        let composite = device.create_bind_group(&BindGroupDescriptor {
            label: Some("heat composite"),
            layout: &pipes.composite,
            entries: &[
                texture(0, scene),
                sampler(pipes),
                texture(2, opaque),
                texture(3, &view),
            ],
        });
        Self {
            view,
            depth,
            composite,
        }
    }
}

impl Pipeline {
    pub(in crate::graphics::world) fn draw_distortion(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: &Resident,
        target: &Target,
        color: &TextureView,
        plan: Plan,
    ) -> usize {
        let particles = &world.distortion;
        let Some(instances) = &particles.instances else {
            return 0;
        };
        let pipes = &self.distortion;
        let camera = &self.frames[1].1;
        let variant = &pipes.variants[usize::from(color.texture().format() == bloom::WIDE)];
        let mut cache = target.distortion.borrow_mut();
        let mut draws = 0;
        if let Some(snapshot) = plan.blur {
            let pyramid = cache.pyramid(device, pipes, color, snapshot.size);
            draws += pyramid.capture(encoder, &variant.downsample, snapshot);
            let mut render = pass(
                encoder,
                "refraction particles",
                color,
                LoadOp::Load,
                Some(&target.depth),
            );
            render.set_pipeline(&variant.blur);
            render.set_bind_group(0, camera, &[]);
            render.set_bind_group(2, &pyramid.sample, &[]);
            render.set_vertex_buffer(0, instances.slice(..));
            for draw in &particles.blur {
                render.set_bind_group(1, &particles.materials[draw.material].1, &[]);
                render.draw(0..6, draw.range.clone());
                draws += 1;
            }
        }
        if let (Some((snapshot, [x, y, w, h])), Some(draw)) = (plan.heat, &particles.heat) {
            let pyramid = cache.pyramid(device, pipes, color, snapshot.size);
            let field = pyramid
                .field
                .get_or_init(|| Field::new(device, pipes, target, &pyramid.scene));
            let material = &particles.materials[draw.material].1;
            {
                let mut render = pass(
                    encoder,
                    "heat field",
                    &field.view,
                    LoadOp::Clear(Color::TRANSPARENT),
                    None,
                );
                render.set_pipeline(&pipes.field);
                render.set_bind_group(0, camera, &[]);
                render.set_bind_group(1, material, &[]);
                render.set_bind_group(2, &field.depth, &[]);
                render.set_vertex_buffer(0, instances.slice(..));
                render.draw(0..6, draw.range.clone());
                draws += 1;
            }
            // This must include the blur draws even when both copies reuse
            // the very same mip chain.
            draws += pyramid.capture(encoder, &variant.downsample, snapshot);
            let mut render = pass(encoder, "heat composite", color, LoadOp::Load, None);
            render.set_pipeline(&variant.composite);
            render.set_scissor_rect(x, y, w, h);
            render.set_bind_group(0, camera, &[]);
            render.set_bind_group(1, material, &[]);
            render.set_bind_group(2, &field.composite, &[]);
            render.draw(0..3, 0..1);
            draws += 1;
        }
        draws
    }
}
