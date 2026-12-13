//! One reusable snapshot per eye. The basin consumes level zero before
//! the jets overwrite it and build only the two levels their refraction
//! actually samples. Neither snapshot depends on the window's dimensions.
use super::{
    bloom, materials,
    pipelines::{filter, texture, Variant},
    Draws, Pipeline, Pipelines, Resources, Target, COLOR, LAYERS, SPLASHES,
};
use crate::graphics::world::Resident;
use std::ops::Range;
use wgpu::*;

pub(in crate::graphics::world) struct Copy {
    pub(super) scene: TextureView,
    scene_group: BindGroup,
    pub(super) mist: TextureView,
    composite: BindGroup,
    levels: Vec<(TextureView, BindGroup)>,
}

pub(super) fn half_size(size: [u32; 2]) -> [u32; 2] {
    size.map(|n| n.div_ceil(2).max(1))
}

impl Copy {
    fn for_eye<'a>(
        slot: &'a mut Option<Self>,
        device: &Device,
        pipes: &Pipelines,
        target: &Target,
        color: &TextureView,
    ) -> &'a Self {
        let format = color.texture().format();
        if slot
            .as_ref()
            .is_none_or(|s| s.scene.texture().format() != format)
        {
            *slot = Some(Self::new(device, pipes, target, format));
        }
        slot.as_ref().unwrap()
    }

    fn new(device: &Device, pipes: &Pipelines, target: &Target, format: TextureFormat) -> Self {
        let size = [target.color.width(), target.color.height()];
        let mips = 1 + 2.min(size[0].max(size[1]).ilog2());
        let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
        let scene = materials::texture(
            device,
            "fountain scene",
            size,
            format,
            usage | TextureUsages::COPY_DST,
            mips,
        );
        let mist = materials::texture(
            device,
            "fountain soft spray",
            half_size(size),
            COLOR,
            usage,
            1,
        )
        .create_view(&Default::default());
        let variant = &pipes.ready().variants[usize::from(format == bloom::WIDE)];
        let layout = variant.mip.get_bind_group_layout(0);
        let level = |i| {
            scene.create_view(&TextureViewDescriptor {
                base_mip_level: i,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        let levels = (1..mips)
            .map(|i| {
                let bind = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("fountain refraction source"),
                    layout: &layout,
                    entries: &[texture(0, &level(i - 1)), filter(1, &pipes.clamp)],
                });
                (level(i), bind)
            })
            .collect();
        let scene = scene.create_view(&Default::default());
        let depth = target.sampled_depth(device);
        Self {
            scene_group: pipes.bind_eye(device, &scene, depth),
            composite: pipes.bind_eye(device, &mist, depth),
            scene,
            mist,
            levels,
        }
    }

    fn capture(&self, encoder: &mut CommandEncoder, color: &TextureView) {
        let source = color.texture();
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            self.scene.texture().as_image_copy(),
            source.size(),
        );
    }

    fn downsample(&self, encoder: &mut CommandEncoder, variant: &Variant) -> usize {
        for (view, source) in &self.levels {
            let mut pass = render(encoder, "fountain refraction mip", view, None);
            pass.set_pipeline(&variant.mip);
            pass.set_bind_group(0, source, &[]);
            pass.draw(0..3, 0..1);
        }
        self.levels.len()
    }
}

fn render<'a>(
    encoder: &'a mut CommandEncoder,
    label: &'static str,
    color: &TextureView,
    depth: Option<&TextureView>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: if depth.is_some() {
                    LoadOp::Load
                } else {
                    LoadOp::Clear(Color::TRANSPARENT)
                },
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

struct Eye<'a> {
    camera: &'a BindGroup,
    resources: &'a Resources,
    draws: Draws,
    copy: &'a Copy,
    variant: &'a Variant,
    mist: &'a RenderPipeline,
    color: &'a TextureView,
    depth: &'a TextureView,
}

impl Eye<'_> {
    fn bind(&self, pass: &mut RenderPass<'_>) {
        pass.set_bind_group(0, self.camera, &[]);
        pass.set_bind_group(1, &self.resources.material, &[]);
        pass.set_bind_group(2, &self.copy.scene_group, &[]);
    }

    fn basins(&self, encoder: &mut CommandEncoder) -> usize {
        self.copy.capture(encoder, self.color);
        let mut pass = render(encoder, "fountain pools", self.color, Some(self.depth));
        pass.set_pipeline(&self.variant.basin);
        self.bind(&mut pass);
        let mut count = 0;
        for (mesh, draw) in self.resources.geometry.pools.iter().zip(self.draws.basins) {
            if draw {
                mesh.draw(&mut pass, 0, 1);
                count += 1;
            }
        }
        count
    }

    // A soft layer opens its own cleared target before the next group of
    // full-size draws. Bind the spray as input only for that composite.
    fn group(&self, encoder: &mut CommandEncoder, range: Range<usize>) -> usize {
        if !self.draws.jets[range.clone()].contains(&true) {
            return 0;
        }
        let first = range.start;
        let mut count = 0;
        if LAYERS[first].soft() && self.draws.jets[first] {
            let mut pass = render(encoder, "fountain fine spray", &self.copy.mist, None);
            pass.set_pipeline(self.mist);
            self.bind(&mut pass);
            self.resources
                .geometry
                .draw(&mut pass, first, self.draws.shown);
            count += 1;
        }
        let mut pass = render(encoder, "fountain jets", self.color, Some(self.depth));
        self.bind(&mut pass);
        for i in range {
            if !self.draws.jets[i] {
                continue;
            }
            if LAYERS[i].soft() {
                pass.set_pipeline(&self.variant.composite);
                pass.set_bind_group(2, &self.copy.composite, &[]);
                pass.draw(0..3, 0..1);
                pass.set_bind_group(2, &self.copy.scene_group, &[]);
            } else {
                pass.set_pipeline(self.variant.surface(LAYERS[i]));
                self.resources.geometry.draw(&mut pass, i, self.draws.shown);
            }
            count += 1;
        }
        count
    }

    fn jets(&self, encoder: &mut CommandEncoder) -> usize {
        self.copy.capture(encoder, self.color);
        let mut count = self.copy.downsample(encoder, self.variant);
        let mut start = 0;
        for (i, layer) in LAYERS.iter().enumerate() {
            if layer.soft() && self.draws.jets[i] {
                count += self.group(encoder, start..i);
                start = i;
            }
        }
        count + self.group(encoder, start..LAYERS.len())
    }
}

impl Pipeline {
    fn fountain_eye<'a>(
        &'a self,
        device: &Device,
        world: &'a Resident,
        target: &'a Target,
        color: &'a TextureView,
        slot: &'a mut Option<Copy>,
    ) -> Option<Eye<'a>> {
        let resources = world.fountains.resources.as_deref()?;
        let copy = Copy::for_eye(slot, device, &self.fountains, target, color);
        let pipes = self.fountains.ready();
        let wide = color.texture().format() == bloom::WIDE;
        Some(Eye {
            camera: &self.frames[1].1,
            resources,
            draws: world.fountains.draws,
            copy,
            variant: &pipes.variants[usize::from(wide)],
            mist: &pipes.mist,
            color,
            depth: &target.depth,
        })
    }

    pub(in crate::graphics::world) fn draw_fountain_basins(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: &Resident,
        target: &Target,
        color: &TextureView,
    ) -> usize {
        let mut slot = target.fountains.borrow_mut();
        self.fountain_eye(device, world, target, color, &mut slot)
            .map_or(0, |eye| eye.basins(encoder))
    }

    pub(in crate::graphics::world) fn draw_fountain_jets(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: &Resident,
        target: &Target,
        color: &TextureView,
    ) -> usize {
        let mut slot = target.fountains.borrow_mut();
        self.fountain_eye(device, world, target, color, &mut slot)
            .map_or(0, |eye| eye.jets(encoder))
    }

    pub(in crate::graphics::world) fn draw_fountain_splashes(
        &self,
        pass: &mut RenderPass<'_>,
        world: &Resident,
        target: &Target,
        wide: bool,
    ) -> usize {
        let slot = target.fountains.borrow();
        let Some(copy) = slot.as_ref() else {
            return 0;
        };
        let Some(gpu) = world
            .fountains
            .resources
            .as_deref()
            .filter(|_| world.fountains.draws.splashes)
        else {
            return 0;
        };
        let Some(seeds) = gpu.seeds.as_ref() else {
            return 0;
        };
        let variant = &self.fountains.ready().variants[usize::from(wide)];
        pass.set_pipeline(&variant.splash);
        pass.set_bind_group(0, &self.frames[1].1, &[]);
        pass.set_bind_group(1, &gpu.material, &[]);
        pass.set_bind_group(2, &copy.scene_group, &[]);
        pass.set_vertex_buffer(0, seeds.slice(..));
        pass.draw(0..4, 0..SPLASHES as u32);
        1
    }
}
