//! Two passes over the same top-down canvas. Scissoring the second pass
//! preserves the original pixels outside the options panel.
use super::*;

type Rect = [u32; 4];

pub(super) fn panel(rect: [f64; 4], layout: [i32; 2], size: [u32; 2]) -> Option<Rect> {
    let [x, y, right, bottom] = std::array::from_fn(|i| {
        let axis = i % 2;
        let scale = f64::from(size[axis]) / f64::from(layout[axis].max(1));
        ((rect[i] * scale).round() as u32).min(size[axis])
    });
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}

// The vertical filter only needs columns within the panel and rows up to
// three sigma away. Keep one extra texel for the bilinear footprint.
fn horizontal([x, y, width, height]: Rect, [w, h]: [u32; 2], sigma: f32) -> Rect {
    let radius = ((3. * sigma).ceil() as u32).min(h) + 1;
    let left = x.saturating_sub(1);
    let top = y.saturating_sub(radius);
    let right = (x + width + 1).min(w);
    let bottom = (y + height + radius).min(h);
    [left, top, right - left, bottom - top]
}

struct Scratch {
    source: TextureView,
    temp: TextureView,
    groups: [BindGroup; 2],
}

pub(super) struct Blur {
    pipeline: RenderPipeline,
    spans: [Buffer; 2],
    scratch: Option<Scratch>,
}

impl Blur {
    pub(super) fn new(device: &Device, module: &ShaderModule) -> Self {
        Self {
            pipeline: pipeline(device, module, "blur", None, &[], None),
            spans: std::array::from_fn(|_| {
                device.create_buffer(&BufferDescriptor {
                    label: Some("menu blur step"),
                    size: 8,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            }),
            scratch: None,
        }
    }

    pub(super) fn release(&mut self) {
        self.scratch = None;
    }

    // A panel can close before a resize. Its bindings must not keep the
    // old full-size canvas alive until the next panel opens.
    pub(super) fn retain_target(&mut self, target: &TextureView) {
        if self
            .scratch
            .as_ref()
            .is_some_and(|s| s.source.texture() != target.texture())
        {
            self.release();
        }
    }

    pub(super) fn apply(
        &mut self,
        gpu: &Gpu,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        sigma: f32,
        clip: Option<Rect>,
    ) {
        self.retain_target(target);
        if sigma <= 0.05 {
            return;
        }
        let [w, h] = dimensions(target);
        let scratch = self.scratch.get_or_insert_with(|| {
            let temp = gpu.target("menu blur scratch", [w, h]);
            let groups = std::array::from_fn(|i| {
                gpu.device.create_bind_group(&BindGroupDescriptor {
                    label: Some("menu blur"),
                    layout: &self.pipeline.get_bind_group_layout(0),
                    entries: &[
                        sample(0, if i == 0 { target } else { &temp }),
                        gpu.sampler(),
                        BindGroupEntry {
                            binding: 4,
                            resource: self.spans[i].as_entire_binding(),
                        },
                    ],
                })
            });
            Scratch {
                source: target.clone(),
                temp,
                groups,
            }
        });
        let regions = clip.map(|rect| [horizontal(rect, [w, h], sigma), rect]);
        let steps = [[sigma / w as f32, 0.], [0., sigma / h as f32]];
        for (i, output) in [&scratch.temp, target].into_iter().enumerate() {
            gpu.queue
                .write_buffer(&self.spans[i], 0, bytemuck::bytes_of(&steps[i]));
            let load = if i == 1 && clip.is_some() {
                LoadOp::Load
            } else {
                LoadOp::Clear(Color::TRANSPARENT)
            };
            let mut render = pass(encoder, output, "menu blur", load);
            if let Some(regions) = regions {
                let [x, y, width, height] = regions[i];
                render.set_scissor_rect(x, y, width, height);
            }
            render.set_pipeline(&self.pipeline);
            render.set_bind_group(0, &scratch.groups[i], &[]);
            render.draw(0..3, 0..1);
        }
    }
}

#[test]
fn horizontal_filter_covers_the_vertical_taps_and_clamps_at_canvas_edges() {
    let canvas = [80, 60];
    assert_eq!(horizontal([8, 16, 24, 16], canvas, 3.5), [7, 4, 26, 40]);
    assert_eq!(horizontal([0, 2, 80, 48], canvas, 10.), [0, 0, 80, 60]);
}
