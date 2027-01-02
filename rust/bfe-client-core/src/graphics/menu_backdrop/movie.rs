//! A player owns the decoder and time line. A GPU slot borrows its current
//! I420 planes only for the upload. Fades can advance between decoded frames.
use super::*;
use bfe_shell::movies::{Frame as Decoded, Layer, MAX_LAYERS};
use wgpu::util::DeviceExt;

pub(super) struct Pipeline {
    convert: RenderPipeline,
    upscale: RenderPipeline,
    sharpen: RenderPipeline,
    gradient: RenderPipeline,
}

impl Pipeline {
    pub(super) fn new(device: &Device, module: &ShaderModule) -> Self {
        // A blend constant lets layers fade over the gradient or each other
        // without touching their saved scaled frames.
        let over = BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::Constant,
                dst_factor: BlendFactor::OneMinusConstant,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent::REPLACE,
        };
        let make = |entry, blend| pipeline(device, module, entry, None, &[], blend);
        Self {
            convert: make("convert", None),
            upscale: make("upscale", None),
            sharpen: make("sharpen", Some(over)),
            gradient: make("gradient", None),
        }
    }
}

fn planes(frame: &Decoded, max_edge: u32) -> Option<[[u32; 2]; 3]> {
    let size = [frame.width, frame.height];
    if size.contains(&0) || frame.width.max(frame.height) > max_edge {
        return None;
    }
    let chroma = size.map(|v| v.div_ceil(2));
    let sizes = [size, chroma, chroma];
    sizes
        .iter()
        .zip(&frame.planes)
        .all(|(&[w, h], bytes)| (w as usize).checked_mul(h as usize) == Some(bytes.len()))
        .then_some(sizes)
}

fn crop([w, h]: [u32; 2], [tw, th]: [u32; 2]) -> [f32; 2] {
    let source = w as f32 / h as f32;
    let target = tw as f32 / th as f32;
    [(target / source).min(1.), (source / target).min(1.)]
}

struct Slot {
    planes: [Texture; 3],
    rgb: TextureView,
    scaled: TextureView,
    convert: BindGroup,
    upscale: BindGroup,
    sharpen: BindGroup,
    serial: u32,
    pts: f64,
    opacity: f64,
}

impl Slot {
    fn new(gpu: &Gpu, pipes: &Pipeline, sizes: [[u32; 2]; 3], output: [u32; 2]) -> Self {
        let device = &gpu.device;
        let planes = sizes.map(|size| {
            materials::texture(
                device,
                "movie plane",
                size,
                TextureFormat::R8Unorm,
                TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
                1,
            )
        });
        let [y, u, v] = planes
            .each_ref()
            .map(|p| p.create_view(&Default::default()));
        let rgb = gpu.target("BT.601 movie", sizes[0]);
        let scaled = gpu.target("scaled movie", output);
        let bounds = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("movie aspect cover"),
            contents: bytemuck::bytes_of(&crop(sizes[0], output)),
            usage: BufferUsages::UNIFORM,
        });
        let convert = device.create_bind_group(&BindGroupDescriptor {
            label: Some("movie YUV"),
            layout: &pipes.convert.get_bind_group_layout(0),
            entries: &[sample(0, &y), gpu.sampler(), sample(2, &u), sample(3, &v)],
        });
        let upscale = device.create_bind_group(&BindGroupDescriptor {
            label: Some("movie Catmull-Rom"),
            layout: &pipes.upscale.get_bind_group_layout(0),
            entries: &[
                sample(0, &rgb),
                gpu.sampler(),
                BindGroupEntry {
                    binding: 4,
                    resource: bounds.as_entire_binding(),
                },
            ],
        });
        let sharpen = device.create_bind_group(&BindGroupDescriptor {
            label: Some("movie RCAS"),
            layout: &pipes.sharpen.get_bind_group_layout(0),
            entries: &[sample(0, &scaled)],
        });
        Self {
            planes,
            rgb,
            scaled,
            convert,
            upscale,
            sharpen,
            serial: 0,
            pts: f64::NAN,
            opacity: 0.,
        }
    }

    fn update(
        &mut self,
        queue: &Queue,
        pipes: &Pipeline,
        encoder: &mut CommandEncoder,
        layer: &Layer,
        frame: &Decoded,
    ) -> bool {
        let fade = self.opacity != layer.opacity;
        self.opacity = layer.opacity;
        // The player's changed bit includes the first frame of a new clip.
        // Also compare the latest frame if the shell skipped a presentation.
        let serial = u32::try_from(layer.serial).ok();
        if !layer.changed && Some(self.serial) == serial && self.pts == frame.pts {
            return fade;
        }
        for (plane, bytes) in self.planes.iter().zip(&frame.planes) {
            queue.write_texture(
                plane.as_image_copy(),
                bytes,
                TexelCopyBufferLayout {
                    bytes_per_row: Some(plane.width()),
                    ..Default::default()
                },
                plane.size(),
            );
        }
        for (target, pipe, group) in [
            (&self.rgb, &pipes.convert, &self.convert),
            (&self.scaled, &pipes.upscale, &self.upscale),
        ] {
            let mut render = pass(encoder, target, "movie frame", LoadOp::Clear(Color::BLACK));
            render.set_pipeline(pipe);
            render.set_bind_group(0, group, &[]);
            render.draw(0..3, 0..1);
        }
        self.serial = serial.unwrap_or_default();
        self.pts = frame.pts;
        true
    }
}

struct Output {
    view: TextureView,
    image: BindGroup,
}

#[derive(Default)]
pub(super) struct Movie {
    slots: [Option<Slot>; MAX_LAYERS],
    output: Option<Output>,
}

impl Movie {
    pub(super) fn release(&mut self) {
        if self.output.take().is_some() {
            self.slots = Default::default();
        }
    }

    pub(super) fn preview(&self) -> Option<&Texture> {
        self.slots.iter().flatten().next()?;
        Some(self.output.as_ref()?.view.texture())
    }

    pub(super) fn image(&self) -> Option<&BindGroup> {
        self.output.as_ref().map(|output| &output.image)
    }

    pub(super) fn draw(
        &mut self,
        gpu: &Gpu,
        pipes: &Pipeline,
        encoder: &mut CommandEncoder,
        player: &MoviePlayer,
        size: [i32; 2],
    ) {
        let size = size.map(|s| (s.clamp(1, 4096) as u32).min(gpu.max_edge));
        let mut dirty = self
            .output
            .as_ref()
            .is_none_or(|o| dimensions(&o.view) != size);
        if dirty {
            self.slots = Default::default();
            let view = gpu.target("composited movie", size);
            self.output = Some(Output {
                image: gpu.bind_image(&view),
                view,
            });
        }
        for (slot, layer) in self.slots.iter_mut().zip(&player.layers) {
            let Some((layer, frame, sizes)) = layer.as_ref().and_then(|layer| {
                let frame = layer.frame.as_ref()?;
                Some((layer, frame, planes(frame, gpu.max_edge)?))
            }) else {
                dirty |= slot.take().is_some();
                continue;
            };
            if slot
                .as_ref()
                .is_some_and(|s| dimensions(&s.rgb) != sizes[0])
            {
                *slot = None;
            }
            let slot = slot.get_or_insert_with(|| Slot::new(gpu, pipes, sizes, size));
            dirty |= slot.update(&gpu.queue, pipes, encoder, layer, frame);
        }
        if !dirty {
            return;
        }
        let output = &self.output.as_ref().unwrap().view;
        let mut render = pass(
            encoder,
            output,
            "movie crossfade",
            LoadOp::Clear(Color::BLACK),
        );
        // During ordinary playback an opaque movie covers the entire target.
        // During a fade only layers above the last opaque one contribute.
        let order = player.draw_order();
        let opaque = order
            .iter()
            .rposition(|&i| self.slots[i].as_ref().is_some_and(|s| s.opacity >= 1.));
        if opaque.is_none() {
            render.set_pipeline(&pipes.gradient);
            render.draw(0..3, 0..1);
        }
        render.set_pipeline(&pipes.sharpen);
        for &i in &order[opaque.unwrap_or(0)..] {
            let Some(slot) = &self.slots[i] else { continue };
            let a = slot.opacity;
            if a <= 0. {
                continue;
            }
            render.set_blend_constant(Color {
                r: a,
                g: a,
                b: a,
                a,
            });
            render.set_bind_group(0, &slot.sharpen, &[]);
            render.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i420_uses_ceil_chroma_dimensions_and_rejects_a_partial_plane() {
        let mut frame = Decoded {
            width: 5,
            height: 3,
            planes: [vec![0; 15], vec![0; 6], vec![0; 6]],
            ..Default::default()
        };
        assert_eq!(planes(&frame, 5), Some([[5, 3], [3, 2], [3, 2]]));
        assert!(planes(&frame, 4).is_none());
        frame.planes[1].pop();
        assert!(planes(&frame, 5).is_none());
        assert!(planes(&Decoded::default(), 5).is_none());
    }

    #[test]
    fn cover_crops_only_the_excess_axis_before_page_samples_the_movie() {
        assert_eq!(crop([8, 4], [6, 6]), [0.5, 1.]);
        assert_eq!(crop([4, 8], [6, 6]), [1., 0.5]);
        assert_eq!(crop([640, 480], [1280, 960]), [1.; 2]);
    }
}
