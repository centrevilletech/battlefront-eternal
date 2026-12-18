//! Stock bloom, focus, vehicle blur and prepared 2005 looks. Each eye owns
//! its render targets. Only the immutable grading table follows the map.
mod grading;
mod finish;
#[cfg(test)]
mod readback;

pub(super) use finish::{authored_sharpen, deferred, finish_submitted, finish_temporal};
pub(super) use grading::upload_table;
use super::materials::{self, COLOR};
use bfe_render::post_chain::{layout::facts as f, HDR_PASSES};
use std::cell::OnceCell;
use wgpu::{util::DeviceExt, *};

pub(super) const WIDE: TextureFormat = TextureFormat::Rgba16Float;

#[cfg(test)]
pub(super) const HDR_FACTS: [f64; f::LEN] = {
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_FACTOR] = 1.;
    facts
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Glow {
    Classic,
    Light {
        threshold: f32,
        factor: f32,
        passes: f32,
        weight: f32,
        scale: f64,
    },
}
impl Glow {
    pub(super) fn from_scene(enabled: bool, scale: f64, facts: &[f64]) -> Option<Self> {
        if !enabled {
            return None;
        }
        if facts[f::HDR] == 0. {
            return Some(Self::Classic);
        }
        let factor = facts[f::HDR_FACTOR].max(0.) as f32;
        let passes = facts[f::HDR_PASSES];
        (factor > 0.).then_some(Self::Light {
            threshold: facts[f::HDR_THRESHOLD] as f32,
            factor,
            passes: if passes.is_finite() {
                passes.floor().max(0.) as f32
            } else {
                0.
            },
            weight: facts[f::HDR_WEIGHT] as f32,
            scale: scale.clamp(1. / 64., 1.),
        })
    }

    fn reduced(self, size: [u32; 2]) -> [u32; 2] {
        let scale = match self {
            Self::Light { scale, .. } => scale,
            Self::Classic => 0.25,
        };
        reduced_size(size, scale)
    }
}

// Stock bloom and focus use the same window-relative ceil as post_extent.
// Keep the authored scale in f64 until rounding to avoid an extra texel.
fn reduced_size(grid: [u32; 2], scale: f64) -> [u32; 2] {
    grid.map(|s| (f64::from(s) * scale).ceil().max(1.) as u32)
}

// Only static options participate in the resource key. Vehicle speed
// and turn change every frame and must never rebuild the render targets.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
struct Layout {
    hdr: bool,
    glow: Option<Glow>,
    focus_scale: Option<f64>,
    look: Option<grading::Look>,
}

impl Layout {
    fn scene_format(self) -> TextureFormat {
        // Like the GL scene, 2004 clips additive light after each draw.
        // Clipping only at composite lets bright flashes shine through smoke.
        if self.hdr || self.look.is_some() {
            WIDE
        } else {
            COLOR
        }
    }
}

/// The display grid is independent of the raster size. The default uses
/// this target's dimensions, which also covers each unjittered XR eye.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub output: [u32; 2],
    pub temporal: bool,
}

pub(super) struct Frame<'a> {
    settings: Settings,
    table: Option<&'a TextureView>,
    view: View,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Settings {
    layout: Layout,
    // Blend, radial speed, turn and padding.
    mix: [f32; 4],
}
impl Settings {
    pub(super) fn from_scene(
        bloom: bool,
        scale: f64,
        focus: bool,
        blur_scale: f64,
        facts: &[f64],
    ) -> Self {
        let glow = Glow::from_scene(bloom, scale, facts);
        let blend = if focus && facts[f::BLUR_ENABLED] != 0. {
            facts[f::BLUR_BLEND].clamp(0., 1.) as f32
        } else {
            0.
        };
        let focus_scale = (blend > 0.).then_some(blur_scale.clamp(1. / 64., 1.));
        let speed = if facts[f::SPEED_ENABLED] != 0. {
            (facts[f::SPEED_AMOUNT].clamp(0., 1.) * 0.085) as f32
        } else {
            0.
        };
        let turn = facts[f::SPEED_TURN].clamp(-2., 2.) as f32;
        Self {
            layout: Layout {
                hdr: facts[f::HDR] != 0.,
                glow,
                focus_scale,
                look: grading::Look::from_facts(facts),
            },
            mix: [blend, speed, turn, 0.],
        }
    }

    pub(super) fn for_view(mut self, table: Option<&TextureView>, mut view: View) -> Frame<'_> {
        // A table alone must not enable the look (e.g. a post bypass).
        // As in look_steps, the look owns the entire bloom decision.
        let table = table.filter(|_| self.layout.look.is_some());
        if table.is_some() {
            self.layout.glow = None;
        } else {
            self.layout.look = None;
            view.temporal = false;
        }
        Frame {
            settings: self,
            table,
            view,
        }
    }

    fn active(&self) -> bool {
        self.layout.look.is_some()
            || self.layout.glow.is_some()
            || self.layout.focus_scale.is_some()
            || self.mix[1] > 0.0001
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Filter {
    offset: [f32; 2],
    strength: f32,
    stage: u32,
}
const LIGHT: u32 = 0;
const DIAGONAL: u32 = 1;
const CLASSIC: u32 = 2;
const GAUSSIAN: u32 = 3;
const COPY: u32 = 4;

pub(super) struct Pipelines {
    filter: RenderPipeline,
    combine: RenderPipeline,
    sampler: Sampler,
    grading: OnceCell<grading::Pipelines>,
}

fn pipeline(
    device: &Device,
    module: &ShaderModule,
    entry: &str,
    target: ColorTargetState,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(entry),
        layout: None,
        vertex: VertexState {
            module,
            entry_point: Some("vertex"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module,
            entry_point: Some(entry),
            targets: &[Some(target)],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn image(device: &Device, label: &str, size: [u32; 2], format: TextureFormat) -> TextureView {
    materials::texture(
        device,
        label,
        size,
        format,
        TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        1,
    )
    .create_view(&Default::default())
}

fn dimensions(view: &TextureView) -> [u32; 2] {
    [view.texture().width(), view.texture().height()]
}

impl Pipelines {
    pub(super) fn new(device: &Device) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("world bloom"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("bloom/shared.wgsl"),
                    include_str!("bloom.wgsl")
                )
                .into(),
            ),
        });
        Self {
            // Like the original post targets, these copies are 8-bit. Only
            // the scene and the look's linear bloom levels need headroom.
            filter: pipeline(device, &module, "filter_pass", COLOR.into()),
            combine: pipeline(device, &module, "combine", COLOR.into()),
            grading: OnceCell::new(),
            sampler: device.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
        }
    }
}

pub(super) struct Chain {
    pub scene: TextureView,
    layout: Layout,
    view: View,
    output: TextureView,
    look: Option<grading::Chain>,
    mix: Buffer,
    last_mix: [f32; 4],
    passes: Vec<(BindGroup, TextureView)>,
}

impl Chain {
    pub(super) fn for_target<'a>(
        cache: &'a mut Option<Self>,
        device: &Device,
        pipes: &Pipelines,
        output: &TextureView,
        mut frame: Frame<'_>,
        queue: &Queue,
    ) -> Option<&'a Self> {
        if !frame.settings.active() {
            *cache = None;
            return None;
        }
        if frame.view.output.contains(&0) {
            frame.view.output = dimensions(output);
        }
        if cache.as_ref().is_none_or(|c| {
            c.layout != frame.settings.layout
                || c.view != frame.view
                || &c.output != output
                || c.look.as_ref().map(|g| &g.table) != frame.table
        }) {
            *cache = Some(Self::build(device, pipes, output, &frame));
        }
        let chain = cache.as_mut()?;
        if chain.last_mix != frame.settings.mix {
            chain.last_mix = frame.settings.mix;
            queue.write_buffer(&chain.mix, 0, bytemuck::bytes_of(&chain.last_mix));
        }
        Some(chain)
    }

    fn build(device: &Device, pipes: &Pipelines, output: &TextureView, frame: &Frame<'_>) -> Self {
        let layout = frame.settings.layout;
        let size = dimensions(output);
        let grid = frame.view.output;
        let scene = image(device, "world before post", size, layout.scene_format());
        let mut passes = Vec::new();
        let blurred = layout.focus_scale.map(|scale| {
            let dest = image(device, "map soft focus", reduced_size(grid, scale), COLOR);
            let copy = Filter {
                stage: COPY,
                strength: 0.,
                offset: [0.; 2],
            };
            passes.push(copy.pass(device, pipes, &scene, &dest));
            dest
        });
        let mix = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("focus and vehicle blur"),
            contents: bytemuck::bytes_of(&frame.settings.mix),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let mut chain = Self {
            scene,
            layout,
            view: frame.view,
            output: output.clone(),
            look: None,
            mix,
            last_mix: frame.settings.mix,
            passes,
        };
        let blurred = blurred.unwrap_or_else(|| chain.scene.clone());
        if let Some((look, table)) = layout.look.zip(frame.table) {
            chain.look = Some(grading::Chain::new(
                device, pipes, &chain, &blurred, look, table,
            ));
        } else {
            chain.stock(device, pipes, &blurred);
        }
        chain
    }

    fn stock(&mut self, device: &Device, pipes: &Pipelines, blurred: &TextureView) {
        // Without glow the shader ignores this binding, so alias the scene
        // instead of allocating any light extraction or diffusion images.
        let (input, stage, strength) = match self.layout.glow {
            Some(glow) => self.spread(device, pipes, glow),
            None => (self.scene.clone(), COPY, 0.),
        };
        let params = Filter {
            stage,
            strength,
            offset: [0.; 2],
        };
        let buffer = uniform(device, "bloom composite", &params);
        let inputs = group(
            device,
            &pipes.combine,
            &[
                texture(0, &input),
                texture(1, &self.scene),
                sampler(&pipes.sampler),
                binding(3, &buffer),
                texture(4, blurred),
                binding(5, &self.mix),
            ],
        );
        self.passes.push((inputs, self.output.clone()));
    }

    fn spread(
        &mut self,
        device: &Device,
        pipes: &Pipelines,
        glow: Glow,
    ) -> (TextureView, u32, f32) {
        let small = glow.reduced(self.view.output);
        let scratch =
            ["light extraction", "light diffusion"].map(|label| image(device, label, small, COLOR));
        let texel = small.map(|n| 1. / n as f32);
        let mut add = |input, dest, stage, offset, strength| {
            let filter = Filter {
                stage,
                offset,
                strength,
            };
            self.passes.push(filter.pass(device, pipes, input, dest));
        };
        match glow {
            Glow::Light {
                threshold,
                factor,
                passes,
                weight,
                ..
            } => {
                add(&self.scene, &scratch[0], LIGHT, [0.; 2], threshold);
                let count = (passes as usize).min(HDR_PASSES);
                for i in 0..count {
                    let offset = texel.map(|t| t * (i as f32 + 0.5));
                    let strength = 0.25 + (weight - 1.) * i as f32 / passes;
                    add(
                        &scratch[i % 2],
                        &scratch[(i + 1) % 2],
                        DIAGONAL,
                        offset,
                        strength,
                    );
                }
                (scratch[count % 2].clone(), LIGHT, factor)
            }
            Glow::Classic => {
                let pixel = dimensions(&self.scene).map(|n| 1. / n as f32);
                add(&self.scene, &scratch[0], CLASSIC, pixel, 1.);
                add(&scratch[0], &scratch[1], GAUSSIAN, [texel[0], 0.], 1.);
                add(&scratch[1], &scratch[0], GAUSSIAN, [0., texel[1]], 1.);
                (scratch[0].clone(), CLASSIC, 0.65)
            }
        }
    }

    pub(super) fn encode(&self, encoder: &mut CommandEncoder, pipes: &Pipelines) {
        for (i, (group, view)) in self.passes.iter().enumerate() {
            let pipeline = if self.look.is_none() && i + 1 == self.passes.len() {
                &pipes.combine
            } else {
                &pipes.filter
            };
            draw(encoder, pipeline, group, view, LoadOp::Clear(Color::BLACK));
        }
        if let Some(look) = &self.look {
            look.encode(encoder);
        }
    }
}

impl Filter {
    fn pass(
        self,
        device: &Device,
        pipes: &Pipelines,
        input: &TextureView,
        dest: &TextureView,
    ) -> (BindGroup, TextureView) {
        let params = uniform(device, "bloom filter", &self);
        let inputs = group(
            device,
            &pipes.filter,
            &[
                texture(0, input),
                sampler(&pipes.sampler),
                binding(3, &params),
            ],
        );
        (inputs, dest.clone())
    }
}

fn uniform(device: &Device, label: &str, value: &impl bytemuck::Pod) -> Buffer {
    device.create_buffer_init(&util::BufferInitDescriptor {
        label: Some(label),
        contents: bytemuck::bytes_of(value),
        usage: BufferUsages::UNIFORM,
    })
}

fn texture(binding: u32, view: &TextureView) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: BindingResource::TextureView(view),
    }
}

fn binding(binding: u32, buffer: &Buffer) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: buffer.as_entire_binding(),
    }
}

fn sampler(sampler: &Sampler) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding: 2,
        resource: BindingResource::Sampler(sampler),
    }
}

fn group(device: &Device, pipe: &RenderPipeline, entries: &[BindGroupEntry<'_>]) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("world post inputs"),
        layout: &pipe.get_bind_group_layout(0),
        entries,
    })
}

fn draw(
    encoder: &mut CommandEncoder,
    pipe: &RenderPipeline,
    group: &BindGroup,
    view: &TextureView,
    load: LoadOp<Color>,
) {
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("world post"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipe);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_bloom_and_focus_keep_the_2004_scene_in_eight_bits() {
        for (mut facts, format) in [([0.; f::LEN], COLOR), (HDR_FACTS, WIDE)] {
            facts[f::BLUR_ENABLED] = 1.;
            facts[f::BLUR_BLEND] = 0.3;
            for (bloom, focus) in [(true, false), (false, true), (true, true)] {
                let settings = Settings::from_scene(bloom, 0.5, focus, 0.25, &facts);
                assert!(settings.active());
                assert_eq!(settings.layout.scene_format(), format);
            }
        }
    }

    #[test]
    fn independent_focus_and_speed_leave_the_resource_key_stable() {
        let mut facts = [0.; f::LEN];
        let read = |facts: &[f64]| Settings::from_scene(false, 0.5, true, 0.25, facts);
        assert!(!read(&facts).active());
        facts[f::BLUR_ENABLED] = 1.;
        facts[f::BLUR_BLEND] = 0.3;
        let focus = read(&facts);
        assert_eq!(focus.layout.focus_scale, Some(0.25));
        assert!(focus.active());
        facts[f::SPEED_ENABLED] = 1.;
        facts[f::SPEED_AMOUNT] = 2.;
        facts[f::SPEED_TURN] = -3.;
        assert_eq!(read(&facts).layout, focus.layout);
        assert_eq!(read(&facts).mix, [0.3, 0.085, -2., 0.]);
        facts[f::BLUR_ENABLED] = 0.;
        assert!(read(&facts).active());
        facts[f::SPEED_AMOUNT] = 0.001;
        assert!(!read(&facts).active());
    }

    #[test]
    fn absent_table_preserves_user_bloom_and_never_defers_a_finish() {
        let mut facts = [0.; f::LEN];
        facts[f::LOOK] = 1.;
        facts[f::LOOK_BLOOM] = 1.;
        facts[f::HDR] = 1.;
        facts[f::HDR_FACTOR] = 0.75;
        let view = View {
            output: [803, 51],
            temporal: true,
        };
        let frame = Settings::from_scene(true, 0.5, false, 1., &facts).for_view(None, view);
        assert!(matches!(
            frame.settings.layout.glow,
            Some(Glow::Light { .. })
        ));
        assert!(frame.settings.layout.look.is_none());
        assert!(!frame.view.temporal);
        let off = Settings::from_scene(false, 0.5, false, 1., &facts).for_view(None, view);
        assert!(!off.settings.active());
    }

    #[test]
    fn disabled_and_zero_gain_maps_need_no_targets() {
        let mut facts = [0.; f::LEN];
        assert_eq!(Glow::from_scene(false, 1., &facts), None);
        facts[f::HDR] = 1.;
        assert_eq!(Glow::from_scene(true, 1., &facts), None);
        facts[f::HDR_FACTOR] = 1.;
        assert_eq!(Glow::from_scene(false, 1., &facts), None);
    }

    #[test]
    fn reduced_images_cover_odd_dimensions_and_never_collapse() {
        let mut facts = [0.; f::LEN];
        let classic = Glow::from_scene(true, 1., &facts).unwrap();
        assert_eq!(classic.reduced([803, 1]), [201, 1]);
        facts[f::HDR] = 1.;
        facts[f::HDR_FACTOR] = 0.4;
        let light = Glow::from_scene(true, 0.5, &facts).unwrap();
        assert_eq!(light.reduced([803, 1]), [402, 1]);
    }
}
