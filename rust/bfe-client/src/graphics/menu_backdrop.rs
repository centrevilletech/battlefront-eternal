//! The front end's layer below Slint. The shell publishes the same ordered
//! quads, movie players and crops to both renderers. Every texture here has
//! its first row at the top and stores display-space values.
mod blur;
mod movie;
mod page;
#[cfg(test)]
mod tests;

use super::materials::{self, COLOR};
use bfe_render::interface::Batch;
use bfe_shell::{movies::MoviePlayer, page::MediaTextures};
pub(crate) use page::LoadingImages;
use wgpu::*;

/// Reserved only in the menu batch. Zero tells Batch to omit a quad.
pub(crate) const PATTERN: u32 = u32::MAX;

pub(crate) struct Frame<'a> {
    pub batch: &'a Batch,
    /// Left, right and the server browser's flyover, in that order.
    pub players: [&'a MoviePlayer; 3],
    pub sizes: [[i32; 2]; 3],
    pub media: MediaTextures,
    pub solid: u32,
    pub look: usize,
    pub layout_size: [i32; 2],
    /// Logical panel bounds (left, top, right, bottom) and physical blur radius.
    pub panel: Option<([f64; 4], f32)>,
}

pub(crate) struct MenuBackdrop {
    gpu: Gpu,
    page: page::Pipeline,
    movies: [movie::Movie; 3],
    video: movie::Pipeline,
    pattern: Option<Pattern>,
    filter: blur::Blur,
}

struct Pattern {
    size: [u32; 2],
    look: usize,
    image: BindGroup,
}

impl MenuBackdrop {
    pub(crate) fn new(device: &Device, queue: &Queue) -> Self {
        let gpu = Gpu::new(device, queue);
        let module = device.create_shader_module(include_wgsl!("menu_backdrop/video.wgsl"));
        Self {
            page: page::Pipeline::new(&gpu),
            movies: Default::default(),
            video: movie::Pipeline::new(device, &module),
            pattern: None,
            filter: blur::Blur::new(device, &module),
            gpu,
        }
    }

    /// The texture is stable across frames at a given size. Slint can import
    /// a clone of the handle directly on the same device.
    pub(crate) fn preview_texture(&self) -> Option<&Texture> {
        self.movies[2].preview()
    }

    pub(crate) fn draw(&mut self, target: &TextureView, frame: Frame<'_>) {
        let gpu = &self.gpu;
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (i, movie) in self.movies.iter_mut().enumerate() {
            if i == 2 && !frame.players[i].has_frame() {
                movie.release();
                continue;
            }
            movie.draw(
                gpu,
                &self.video,
                &mut encoder,
                frame.players[i],
                frame.sizes[i],
            );
        }
        let size = frame
            .layout_size
            .map(|s| (s.max(1) as u32).min(gpu.max_edge));
        if self
            .pattern
            .as_ref()
            .is_none_or(|p| (p.size, p.look) != (size, frame.look))
            && frame.batch.draws.iter().any(|d| d.texture == PATTERN)
        {
            let pixels =
                crate::app::page_surfaces::pattern(size[0] as usize, size[1] as usize, frame.look);
            self.pattern = Some(Pattern {
                size,
                look: frame.look,
                image: gpu.rgba(size, &pixels),
            });
        }
        let [left, right] = frame.media.backdrops;
        self.page.draw(
            gpu,
            &mut encoder,
            target,
            frame.batch,
            frame.solid,
            |handle| {
                if handle == PATTERN {
                    self.pattern.as_ref().map(|p| &p.image)
                } else if handle == left.texture {
                    self.movies[0].image()
                } else if handle == right.texture {
                    self.movies[1].image()
                } else if frame.media.preview.is_some_and(|p| p.texture == handle) {
                    self.movies[2].image()
                } else {
                    None
                }
            },
        );
        let panel = frame.panel.and_then(|(rect, sigma)| {
            let clip = blur::panel(rect, frame.layout_size, dimensions(target))?;
            Some((clip, sigma))
        });
        if let Some((clip, sigma)) = panel {
            self.filter
                .apply(gpu, &mut encoder, target, sigma, Some(clip));
        } else {
            self.filter.retain_target(target);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    /// Between Slint's base and dialog passes, blur the finished base in place.
    pub(crate) fn blur(&mut self, target: &TextureView, sigma: f32) {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.filter
            .apply(&self.gpu, &mut encoder, target, sigma, None);
        self.gpu.queue.submit([encoder.finish()]);
    }

    pub(crate) fn loading_images(&self) -> LoadingImages {
        LoadingImages::new(&self.gpu)
    }

    /// Both games' loading screens publish ordinary shell quads, including
    /// bitmap glyphs, rotating art and the 2005 lamps' separate alpha mask.
    pub(crate) fn draw_loading(
        &mut self,
        target: &TextureView,
        batch: &Batch,
        solid: u32,
        images: &LoadingImages,
    ) {
        for movie in &mut self.movies {
            movie.release();
        }
        self.pattern = None;
        self.filter.release();
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.page
            .draw(&self.gpu, &mut encoder, target, batch, solid, |id| {
                images.get(id)
            });
        self.gpu.queue.submit([encoder.finish()]);
    }
}

#[derive(Clone)]
struct Gpu {
    device: Device,
    queue: Queue,
    max_edge: u32,
    linear: Sampler,
    image: BindGroupLayout,
}

impl Gpu {
    fn new(device: &Device, queue: &Queue) -> Self {
        let linear = device.create_sampler(&SamplerDescriptor {
            label: Some("menu linear clamp"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let image = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("shell image or mask"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        Self {
            device: device.clone(),
            queue: queue.clone(),
            max_edge: device.limits().max_texture_dimension_2d,
            linear,
            image,
        }
    }

    fn rgba(&self, size: [u32; 2], pixels: &[u8]) -> BindGroup {
        let texture = materials::texture(
            &self.device,
            "shell picture",
            size,
            COLOR,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            1,
        );
        materials::write(&self.queue, &texture, pixels);
        self.bind_image(&texture.create_view(&Default::default()))
    }

    fn bind_image(&self, view: &TextureView) -> BindGroup {
        self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("shell picture"),
            layout: &self.image,
            entries: &[sample(0, view), self.sampler()],
        })
    }

    fn sampler(&self) -> BindGroupEntry<'_> {
        BindGroupEntry {
            binding: 1,
            resource: BindingResource::Sampler(&self.linear),
        }
    }

    fn target(&self, label: &str, size: [u32; 2]) -> TextureView {
        materials::texture(
            &self.device,
            label,
            size,
            COLOR,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
            1,
        )
        .create_view(&Default::default())
    }
}

fn sample(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

fn dimensions(view: &TextureView) -> [u32; 2] {
    [view.texture().width(), view.texture().height()]
}

fn pass<'a>(
    encoder: &'a mut CommandEncoder,
    target: &TextureView,
    label: &'static str,
    load: LoadOp<Color>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}

fn pipeline(
    device: &Device,
    module: &ShaderModule,
    fragment: &'static str,
    layout: Option<&PipelineLayout>,
    buffers: &[Option<VertexBufferLayout<'_>>],
    blend: Option<BlendState>,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(fragment),
        layout,
        vertex: VertexState {
            module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers,
        },
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: COLOR,
                blend,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}
