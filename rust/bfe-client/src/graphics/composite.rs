//! Final pass for desktop and OpenXR. Native pages and HUDs share a
//! bottom-up overlay with the fallback canvas and screenshot writer.
use super::{antialias::Filter, materials};
use std::collections::HashMap;
use wgpu::*;

// Keep the grade beyond the three padded columns written by the XR mirror.
const GRADE_OFFSET: BufferAddress = size_of::<[[f32; 4]; 3]>() as BufferAddress;

pub(super) enum Stereo<'a> {
    Eye(&'a TextureView),
    Mirror(&'a TextureView, &'a super::eye_hud::Mirror),
}

/// The setup page covers the window. Menu pages have their own GPU
/// backdrop, while in-game panels can overlay an existing canvas.
#[derive(Default)]
pub(super) enum PageBase {
    #[default]
    Canvas,
    Setup,
    Shell(TextureView),
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Layer {
    Menu,
    Page,
    Controls,
    World(Filter),
    Headset(Filter),
    Mirror(Filter),
    Horizontal,
    Vertical,
}

pub(super) struct Composite {
    module: ShaderModule,
    layout: BindGroupLayout,
    sampler: Sampler,
    pipelines: HashMap<(TextureFormat, Layer), RenderPipeline>,
    parameters: Buffer,
    grade: [f32; 2],
    pub antialias: Filter,
    pub(super) overlay: Texture,
    pub(super) view: TextureView,
    pixels: Vec<u8>,
}

impl Composite {
    pub fn new(device: &Device) -> Self {
        let tex = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let entries = [
            tex,
            tex,
            BindingType::Sampler(SamplerBindingType::Filtering),
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        ];
        let entries: [_; 4] = std::array::from_fn(|i| BindGroupLayoutEntry {
            binding: i as u32,
            visibility: ShaderStages::FRAGMENT,
            ty: entries[i],
            count: None,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("composition layout"),
            entries: &entries,
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let overlay = Self::image(device, [1, 1]);
        let view = overlay.create_view(&Default::default());
        Self {
            module: device.create_shader_module(include_wgsl!("composite.wgsl")),
            layout,
            sampler,
            pipelines: HashMap::new(),
            antialias: Filter::Off,
            grade: [0.; 2],
            parameters: device.create_buffer(&BufferDescriptor {
                label: Some("composition parameters"),
                size: GRADE_OFFSET + 16,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            overlay,
            view,
            pixels: Vec::new(),
        }
    }

    pub fn grade(&self) -> [f32; 2] {
        self.grade
    }

    pub fn set_grade(&mut self, queue: &Queue, grade: [f32; 2]) {
        if self.grade != grade {
            queue.write_buffer(&self.parameters, GRADE_OFFSET, bytemuck::bytes_of(&grade));
            self.grade = grade;
        }
    }

    fn image(device: &Device, size: [u32; 2]) -> Texture {
        materials::texture(
            device,
            "interface canvas",
            size,
            materials::COLOR,
            TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST
                | TextureUsages::RENDER_ATTACHMENT,
            1,
        )
    }

    pub fn upload(&mut self, device: &Device, size: [u32; 2]) {
        if size != [self.overlay.width(), self.overlay.height()] {
            self.overlay = Self::image(device, size);
            self.view = self.overlay.create_view(&Default::default());
        }
    }

    /// Slint draws premultiplied color into a top-down texture. Setup can
    /// use the regular menu flip directly, without reading the previous page.
    pub(super) fn page(
        &mut self,
        device: &Device,
        queue: &Queue,
        controls: &TextureView,
        base: &PageBase,
    ) {
        let mut encoder = device.create_command_encoder(&Default::default());
        let target = self.view.clone();
        let (source, layer) = match base {
            PageBase::Canvas => (controls, Layer::Controls),
            PageBase::Shell(backdrop) => (backdrop, Layer::Page),
            PageBase::Setup => (controls, Layer::Menu),
        };
        self.draw(
            device, &mut encoder, Some(source), &target, materials::COLOR, layer,
            None, Some(controls), None,
        );
        queue.submit([encoder.finish()]);
    }

    pub fn canvas(
        &mut self,
        device: &Device,
        queue: &Queue,
        gl: &glow::Context,
        framebuffer: Option<glow::Framebuffer>,
        size: [u32; 2],
    ) -> Result<(), String> {
        self.upload(device, size);
        super::diagnostics::read_canvas(gl, framebuffer, size, &mut self.pixels)?;
        materials::write(queue, &self.overlay, &self.pixels);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compose(
        &mut self,
        device: &Device,
        queue: &Queue,
        world: Option<&TextureView>,
        target: &TextureView,
        format: TextureFormat,
        timing: Option<&mut super::timing::Timing>,
        stereo: Option<Stereo<'_>>,
    ) {
        let mut encoder = device.create_command_encoder(&Default::default());
        let (layer, overlay, viewport) = match (world, stereo) {
            (None, _) => (Layer::Menu, None, None),
            (Some(_), None) => (Layer::World(self.antialias), None, None),
            (Some(_), Some(Stereo::Eye(hud))) => (Layer::Headset(self.antialias), Some(hud), None),
            (Some(_), Some(Stereo::Mirror(hud, mirror))) => {
                let image = target.texture();
                let placement = mirror.placement([image.width(), image.height()]);
                queue.write_buffer(&self.parameters, 0, bytemuck::bytes_of(&placement.transform));
                (Layer::Mirror(self.antialias), Some(hud), Some(placement.viewport))
            }
        };
        self.draw(
            device,
            &mut encoder,
            world,
            target,
            format,
            layer,
            timing.as_deref().and_then(|t| t.display_pass()),
            overlay,
            viewport,
        );
        if let Some(timing) = timing {
            timing.submit(queue, encoder);
        } else {
            queue.submit([encoder.finish()]);
        }
    }

    pub(super) fn blur(
        &mut self,
        device: &Device,
        queue: &Queue,
        world: &TextureView,
        scratch: &[TextureView; 2],
        output: &TextureView,
        sigma: f32,
    ) {
        queue.write_buffer(&self.parameters, 0, bytemuck::bytes_of(&sigma));
        let mut encoder = device.create_command_encoder(&Default::default());
        for (src, dst, layer) in [
            (world, &scratch[0], Layer::World(self.antialias)),
            (&scratch[0], &scratch[1], Layer::Horizontal),
            (&scratch[1], output, Layer::Vertical),
        ] {
            self.draw(
                device,
                &mut encoder,
                Some(src),
                dst,
                materials::COLOR,
                layer,
                None,
                None,
                None,
            );
        }
        queue.submit([encoder.finish()]);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        device: &Device,
        encoder: &mut CommandEncoder,
        world: Option<&TextureView>,
        target: &TextureView,
        format: TextureFormat,
        layer: Layer,
        timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
        overlay: Option<&TextureView>,
        viewport: Option<[f32; 4]>,
    ) {
        let (fragment, antialias) = match layer {
            Layer::Menu => ("menu", Filter::Off),
            Layer::Page => ("page", Filter::Off),
            Layer::Controls => ("controls", Filter::Off),
            Layer::World(filter) => ("battle", filter),
            Layer::Headset(filter) => ("headset", filter),
            Layer::Mirror(filter) => ("mirror", filter),
            Layer::Horizontal => ("horizontal", Filter::Off),
            Layer::Vertical => ("vertical", Filter::Off),
        };
        let pipeline = self.pipelines.entry((format, layer)).or_insert_with(|| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("interface composite"),
                bind_group_layouts: &[Some(&self.layout)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("interface composite"),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &self.module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &self.module,
                    entry_point: Some(fragment),
                    compilation_options: PipelineCompilationOptions {
                        constants: &[
                            ("encode_srgb", f64::from(format.is_srgb())),
                            ("antialias", f64::from(antialias as u8)),
                        ],
                        ..Default::default()
                    },
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: (layer == Layer::Controls).then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("desktop and headset layers"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(world.unwrap_or(&self.view)),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(overlay.unwrap_or(&self.view)),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: self.parameters.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("present layers"),
            timestamp_writes,
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: if layer == Layer::Controls { LoadOp::Load } else { LoadOp::Clear(Color::BLACK) },
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        if let Some([x, y, w, h]) = viewport {
            pass.set_viewport(x, y, w, h, 0., 1.);
        }
        pass.draw(0..3, 0..1);
    }
}
