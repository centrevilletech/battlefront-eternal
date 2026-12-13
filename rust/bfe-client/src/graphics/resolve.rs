//! One reconstruction history per camera. Desktop and the two OpenXR eyes
//! each own their own color, jitter sequence and previous pose.
#[cfg(any(test, windows, target_os = "linux"))]
pub(super) mod stereo;
use super::{
    bloom,
    materials::{self, COLOR},
    upscalers::Upscalers,
    world::{Pipeline, Resident, Sample, Target},
};
use crate::scene::View;
use bfe_interface::options::DeviceUpscaler;
use std::{cell::OnceCell, time::Instant};
use wgpu::*;

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Linear,
    Spatial,
    Temporal,
    Device(DeviceUpscaler),
}
impl Mode {
    pub(super) fn temporal(self) -> bool {
        matches!(self, Self::Temporal | Self::Device(_))
    }

    pub fn from_setting(value: &str) -> Self {
        match value {
            "spatial" => Self::Spatial,
            "temporal" => Self::Temporal,
            id => DeviceUpscaler::from_id(id).map_or(Self::Linear, Self::Device),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Settings {
    pub mode: Mode,
    pub size: [u32; 2],
    pub output: [u32; 2],
    pub sharpness: f32,
    pub adaptive: bool,
}

/// SDK negotiation precedes all scene sizing, including reflection targets.
/// Keep the request to report fallback and recover a stereo pair together.
#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub settings: Settings,
    pub mode: Mode,
    pub size: [u32; 2],
}

// Target::resize replaces all world views together. The optional mask
// can also change on recovery from a native provider failure.
struct Inputs {
    source: TextureView,
    mask: Option<TextureView>,
    group: BindGroup,
}

struct History {
    input: [u32; 2],
    output: [u32; 2],
    mode: Mode,
    images: [TextureView; 2],
    inputs: [Option<Inputs>; 2],
    finish: [Option<BindGroup>; 2],
    display: Option<TextureView>,
    previous: Option<View>,
    deferred: bool,
    last: Option<Instant>,
    index: usize,
}

fn image(device: &Device, size: [u32; 2], mode: Mode) -> TextureView {
    let mut usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
    if matches!(mode, Mode::Device(_)) {
        usage |= TextureUsages::STORAGE_BINDING;
    }
    #[cfg(test)]
    {
        usage |= TextureUsages::COPY_SRC;
    }
    let format = if mode == Mode::Temporal {
        bloom::WIDE
    } else {
        COLOR
    };
    materials::texture(device, "reconstructed world", size, format, usage, 1)
        .create_view(&Default::default())
}

impl History {
    fn new(device: &Device, input: [u32; 2], output: [u32; 2], mode: Mode) -> Self {
        let first = image(device, output, mode);
        let second = if mode == Mode::Temporal {
            image(device, output, mode)
        } else {
            first.clone()
        };
        Self {
            input,
            output,
            mode,
            images: [first, second],
            inputs: [None, None],
            finish: [None, None],
            display: None,
            previous: None,
            deferred: false,
            last: None,
            index: 0,
        }
    }

    fn compatible(&self, mode: Mode, input: [u32; 2], output: [u32; 2]) -> bool {
        // Built-in motion uses UVs, so changing just the render scale does
        // not invalidate an output-sized history. SDK sessions own their
        // input resources and still receive a reset on every size change.
        self.mode == mode
            && self.output == output
            && (!matches!(mode, Mode::Device(_)) || self.input == input)
    }
}

pub(super) struct Resolve {
    upscalers: Upscalers,
    filters: OnceCell<Filters>,
    history: Option<History>,
}

/// Match the post chain's five-meter and view-direction cuts. A scope
/// or lens jump must also discard unrelated pixels. The desktop owner
/// resets the entire history on a change of map or a switch to stereo.
fn cut(view: &View, old: &View) -> bool {
    let a = &view.values;
    let b = &old.values;
    let delta = |i: usize| a[i] - b[i];
    delta(0).abs() > 0.2
        || delta(5).abs() > 0.2
        || delta(32).powi(2) + delta(33).powi(2) + delta(34).powi(2) > 25.
        || (a[18] * b[18] + a[22] * b[22] + a[26] * b[26]) < 0.77
}

// The battle supplies a WebGL perspective projection. The world vertex
// shaders then remap clip Z to wgpu's [0, w] depth interval.
fn lens(view: &View) -> [f32; 3] {
    let p = &view.values;
    [
        p[14] / (p[10] - 1.),
        p[14] / (p[10] + 1.),
        2. * p[5].abs().recip().atan(),
    ]
    .map(|v| v as f32)
}

fn jitter(index: usize, input: u32, output: u32) -> [f32; 2] {
    let ratio = f64::from(output) / f64::from(input);
    let phases = (8. * ratio * ratio).round().clamp(8., 32.) as u32;
    let [x, y] = bfe_upscale::halton(index, phases);
    // The GL reference jitters in bottom-up pixels. All wgpu paths use
    // the actual raster displacement, with +Y down.
    [x, -y]
}

impl Resolve {
    pub fn new(_device: &Device, upscalers: Upscalers) -> Self {
        upscalers.publish();
        Self::for_camera(upscalers)
    }

    fn for_camera(upscalers: Upscalers) -> Self {
        Self {
            upscalers,
            filters: OnceCell::new(),
            history: None,
        }
    }

    pub fn reset(&mut self) {
        self.history = None;
        self.upscalers.switch(None);
    }

    pub fn temporal(&self) -> bool {
        self.history
            .as_ref()
            .is_some_and(|h| h.mode.temporal())
    }

    pub fn device_upscaler(&self) -> Option<super::ActiveUpscaler> {
        let history = self.history.as_ref()?;
        let Mode::Device(kind) = history.mode else {
            return None;
        };
        Some(super::ActiveUpscaler {
            kind,
            input: history.input,
            output: history.output,
        })
    }

    fn select(&mut self, settings: Settings) -> (Mode, [u32; 2]) {
        let Settings {
            mode, size, output, ..
        } = settings;
        if size[0] > output[0] || size[1] > output[1] || (mode == Mode::Spatial && size == output) {
            self.upscalers.switch(None);
            return (Mode::Linear, size);
        }
        let Mode::Device(kind) = mode else {
            self.upscalers.switch(None);
            return (mode, size);
        };
        // A minimized or transiently tiny window is not a permanent GPU
        // capability failure. Do not try to initialize an SDK at 1x1.
        if output[0] < 128 || output[1] < 72 {
            self.upscalers.switch(None);
            return (Mode::Temporal, size);
        }
        let minimum = if settings.adaptive {
            output[1].div_ceil(2).max(720).min(size[1])
        } else {
            0
        };
        match self.upscalers.prepare(kind, size, output, minimum) {
            Some(input) => (mode, input),
            None => (Mode::Temporal, size),
        }
    }

    pub(super) fn plan(&mut self, settings: Settings) -> Plan {
        let (mode, size) = self.select(settings);
        Plan {
            settings,
            mode,
            size,
        }
    }

    pub fn draw(
        &mut self,
        gpu: (&Device, &Queue),
        pipeline: &Pipeline,
        world: &Resident,
        view: &View,
        target: &mut Target,
        plan: Plan,
    ) -> (usize, TextureView) {
        self.draw_planned(gpu, view, target, plan, |sample, target| {
            pipeline.encode(gpu.0, gpu.1, world, sample, target)
        })
    }

    #[cfg(test)]
    fn draw_with(
        &mut self,
        gpu: (&Device, &Queue),
        view: &View,
        target: &mut Target,
        settings: Settings,
        encode: impl FnOnce(Sample<'_>, &Target) -> (CommandEncoder, usize),
    ) -> (usize, TextureView) {
        let plan = self.plan(settings);
        self.draw_planned(gpu, view, target, plan, encode)
    }

    fn draw_planned(
        &mut self,
        gpu: (&Device, &Queue),
        view: &View,
        target: &mut Target,
        plan: Plan,
        encode: impl FnOnce(Sample<'_>, &Target) -> (CommandEncoder, usize),
    ) -> (usize, TextureView) {
        let (device, queue) = gpu;
        let Plan {
            settings,
            mode,
            size: input,
        } = plan;
        let output = settings.output;
        target.resize(device, input);
        target.post_view = bloom::View {
            output,
            temporal: mode.temporal(),
        };
        let grid = match mode {
            Mode::Temporal => Some(bfe_upscale::MaskGrid::Raster),
            Mode::Device(_) => self.upscalers.active().and_then(|s| s.reactive_mask_grid()),
            _ => None,
        };
        target.track_effects(device, grid);
        if mode == Mode::Linear {
            self.reset();
            let (encoder, count) = encode(
                Sample {
                    view,
                    previous: view,
                    offset: [0.; 3],
                    headset: false,
                },
                target,
            );
            queue.submit([encoder.finish()]);
            return (count, target.view.clone());
        }
        if self
            .history
            .as_ref()
            .is_none_or(|h| !h.compatible(mode, input, output))
        {
            self.history = Some(History::new(device, input, output, mode));
        }
        let history = self.history.as_mut().unwrap();
        if history.input != input {
            // Don't pin a retired world color/depth/motion set until the
            // other bank next draws. Only the sampled inputs changed.
            history.inputs = [None, None];
            history.input = input;
        }
        let previous = history.previous.as_ref().filter(|old| !cut(view, old));
        let mut reset = previous.is_none();
        if reset {
            history.index = 0;
        }
        let scale = input[0] as f32 / output[0] as f32;
        let (displacement, bias) = match mode {
            Mode::Temporal => (jitter(history.index, input[0], output[0]), scale.log2()),
            Mode::Device(_) => {
                let backend = self.upscalers.active().expect("prepared upscaler");
                (
                    backend.jitter(history.index, scale),
                    backend.mip_bias(scale),
                )
            }
            _ => ([0.; 2], 0.),
        };
        let sample = Sample {
            view,
            previous: previous.unwrap_or(view),
            offset: [
                2. * displacement[0] / input[0] as f32,
                -2. * displacement[1] / input[1] as f32,
                bias,
            ],
            headset: false,
        };
        let (mut encoder, draws) = encode(sample, target);
        // Prepared looks must finish once, after temporal reconstruction.
        // A transition into or out of a look also changes history's colors.
        let deferred = bloom::deferred(&target.bloom);
        reset |= deferred != history.deferred;
        history.deferred = deferred;
        let sharpness = if deferred || bloom::authored_sharpen(&target.bloom) {
            0.
        } else {
            settings.sharpness
        };
        if let Mode::Device(kind) = mode {
            let now = Instant::now();
            let elapsed_ms = history
                .last
                .replace(now)
                .map_or(1000. / 60., |last| (now - last).as_secs_f32() * 1000.)
                .clamp(0.01, 1000.);
            let dst = &history.images[0];
            let mut native = None;
            let [near, far, fov_y] = lens(view);
            let frame = bfe_upscale::Frame {
                device,
                queue,
                encoder: &mut encoder,
                native: &mut native,
                color: &target.view,
                depth: &target.depth,
                motion: &target.motion,
                reactive: target.reactive_mask(),
                output: dst,
                jitter: displacement,
                elapsed_ms,
                reset,
                near,
                far,
                fov_y,
            };
            let backend = self.upscalers.active().expect("prepared upscaler");
            backend.set_sharpness(sharpness);
            let result = backend.render(frame);
            // Native commands share the submission fence even on errors.
            queue.submit(std::iter::once(encoder.finish()).chain(native));
            match result {
                Ok(()) => {
                    if history.index == 0 {
                        eprintln!(
                            "graphics: upscaler={} input={}x{} output={}x{}",
                            kind.id(),
                            input[0],
                            input[1],
                            output[0],
                            output[1]
                        );
                    }
                    history.previous = Some(*view);
                    history.index = history.index.wrapping_add(1);
                    let result = bloom::finish_submitted(
                        &target.bloom,
                        device,
                        queue,
                        dst,
                        Some(settings.sharpness),
                    );
                    return (draws, result);
                }
                Err(e) => {
                    self.upscalers.failed(kind, e);
                    // Never present the SDK's partial output or the jittered
                    // source. Reconstruct the submitted world with its actual
                    // displacement into a fresh pair of built-in banks.
                    *history = History::new(device, input, output, Mode::Temporal);
                    history.deferred = deferred;
                    reset = true;
                    encoder = device.create_command_encoder(&Default::default());
                }
            }
        }
        let filters = self.filters.get_or_init(|| Filters::new(device));
        let params = Params::new(history, view, displacement, sharpness, reset);
        queue.write_buffer(&filters.params, 0, bytemuck::bytes_of(&params));
        let dest = filters.reconstruct(device, &mut encoder, history, target);
        let result = if deferred {
            bloom::finish_temporal(
                &target.bloom,
                device,
                &mut encoder,
                &dest,
                Some(settings.sharpness),
            )
        } else {
            dest
        };
        queue.submit([encoder.finish()]);
        if history.mode == Mode::Temporal {
            history.previous = Some(*view);
            history.index = history.index.wrapping_add(1);
        }
        (draws, result)
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    frame: [f32; 4],
    grid: [f32; 4],
    weights: [[f32; 4]; 4],
    lens: [f32; 4],
    previous_depth: [f32; 4],
}

// For an unjittered NDC ray (x, y, 1), previous eye depth is affine
// in its present eye-space point (x*d, y*d, d). Project the previous
// forward vector onto the current camera basis once per frame.
fn previous_depth(view: &View, old: &View) -> [f32; 4] {
    let a = &view.values;
    let b = &old.values;
    let dot = |i: usize| a[i] * b[18] + a[i + 4] * b[22] + a[i + 8] * b[26];
    let x = -dot(16) / a[0];
    let y = -dot(17) / a[5];
    let z = dot(18) + x * a[8] + y * a[9];
    let shift = (b[32] - a[32]) * b[18] + (b[33] - a[33]) * b[22] + (b[34] - a[34]) * b[26];
    [x, y, z, shift].map(|v| v as f32)
}

impl Params {
    fn new(history: &History, view: &View, [x, y]: [f32; 2], sharpness: f32, reset: bool) -> Self {
        let [w, h] = history.output.map(|v| v as f32);
        let sx = history.input[0] as f32 / w;
        let sy = history.input[1] as f32 / h;
        let limit = if reset {
            0.
        } else {
            (12. * sx * sx).clamp(4., 12.)
        };
        let mut weights = [[0.; 4]; 4];
        if history.mode == Mode::Temporal && history.input == history.output {
            // The separable native kernels are identical across the image.
            // Normalize only the wide kernel, which contributes one sample
            // regardless of phase. The narrow kernel retains its mass.
            for (i, offset) in [x, y].into_iter().enumerate() {
                // A provider can request exactly +0.5 pixels, moving the
                // kernel's integer center to the next pixel on fallback.
                let offset = offset - (0.5 + offset).floor();
                let distance = [-1., 0., 1.].map(|d| (d - offset).powi(2));
                weights[i][..3].copy_from_slice(&distance.map(|d| (-2.29 * d).exp()));
                let wide = distance.map(|d| (-1.2 * d).exp());
                let sum: f32 = wide.iter().sum();
                weights[i + 2][..3].copy_from_slice(&wide.map(|v| v / sum));
            }
        }
        let previous_depth = history
            .previous
            .as_ref()
            .filter(|_| !reset)
            .map_or([0., 0., 1., 0.], |old| previous_depth(view, old));
        let [a, b, c, d] = previous_depth;
        let moved = a.abs() + b.abs() + (c - 1.).abs() + d.abs() > 1e-5;
        let p = &view.values;
        Self {
            frame: [x, y, sharpness, limit],
            grid: [sx, sy, w, h],
            weights,
            lens: [
                (-0.5 * p[14]) as f32,
                (-0.5 * (1. + p[10])) as f32,
                f32::from(moved),
                0.,
            ],
            previous_depth,
        }
    }
}

// Compile and allocate only for the paths actually selected on this device.
struct Filters {
    shader: ShaderModule,
    spatial: OnceCell<RenderPipeline>,
    temporal: OnceCell<RenderPipeline>,
    sharpen: OnceCell<RenderPipeline>,
    sampler: Sampler,
    params: Buffer,
}

impl Filters {
    fn new(device: &Device) -> Self {
        Self {
            shader: device.create_shader_module(include_wgsl!("resolve.wgsl")),
            spatial: OnceCell::new(),
            temporal: OnceCell::new(),
            sharpen: OnceCell::new(),
            sampler: device.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
            params: device.create_buffer(&BufferDescriptor {
                label: Some("reconstruction settings"),
                size: size_of::<Params>() as BufferAddress,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    fn pipeline(&self, device: &Device, entry: &str, format: TextureFormat) -> RenderPipeline {
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(entry),
            layout: None,
            vertex: VertexState {
                module: &self.shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(FragmentState {
                module: &self.shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn reconstruct(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        history: &mut History,
        target: &Target,
    ) -> TextureView {
        let temporal = history.mode == Mode::Temporal;
        let pipeline = if temporal {
            self.temporal
                .get_or_init(|| self.pipeline(device, "temporal", bloom::WIDE))
        } else {
            self.spatial
                .get_or_init(|| self.pipeline(device, "spatial", COLOR))
        };
        let i = history.index & 1;
        let slot = &mut history.inputs[i];
        let params = BindGroupEntry {
            binding: 1,
            resource: self.params.as_entire_binding(),
        };
        let mask = target.reactive_mask();
        if slot.as_ref().is_none_or(|b| b.source != target.view || b.mask.as_ref() != mask) {
            let entries = [
                texture(0, &target.view),
                params.clone(),
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                texture(3, &target.depth),
                texture(4, &target.motion),
                texture(5, &history.images[1 - i]),
                // Spatial omits this binding. A fresh recovery frame has
                // zero history weight and exits before sampling the mask.
                texture(6, mask.unwrap_or(&target.view)),
            ];
            *slot = Some(Inputs {
                source: target.view.clone(),
                mask: mask.cloned(),
                group: group(
                    device,
                    pipeline,
                    if temporal { &entries } else { &entries[..3] },
                ),
            });
        }
        let dest = &history.images[i];
        draw(encoder, pipeline, &slot.as_ref().unwrap().group, dest);
        if !temporal || history.deferred {
            return dest.clone();
        }

        let sharpen = self
            .sharpen
            .get_or_init(|| self.pipeline(device, "sharpen", COLOR));
        let inputs = history.finish[i]
            .get_or_insert_with(|| group(device, sharpen, &[texture(0, dest), params]));
        // The input is dead after reconstruction. At native resolution we
        // can finish directly into it without another display-sized image.
        let display = if history.input == history.output {
            &target.view
        } else {
            history
                .display
                .get_or_insert_with(|| image(device, history.output, Mode::Spatial))
        };
        draw(encoder, sharpen, inputs, display);
        display.clone()
    }
}

fn texture(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

fn group(device: &Device, pipe: &RenderPipeline, entries: &[BindGroupEntry<'_>]) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("reconstruction inputs"),
        layout: &pipe.get_bind_group_layout(0),
        entries,
    })
}

fn draw(
    encoder: &mut CommandEncoder,
    pipe: &RenderPipeline,
    inputs: &BindGroup,
    dest: &TextureView,
) {
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("resolve world color"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: dest,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::BLACK),
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, inputs, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod readback;
