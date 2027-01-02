//! Exercise the actual LUT upload, per-eye chain and temporal finish without
//! requiring a particular game installation or a third-party preset.
use super::*;
use crate::look::{Bloom, Look, TABLE_SIDE};
use std::cell::RefCell;

const SIZE: u32 = 64;
const CENTER: usize = 32 * SIZE as usize + 32;

struct Target {
    output: TextureView,
    cache: RefCell<Option<Chain>>,
}

struct Gpu {
    device: Device,
    queue: Queue,
    pipes: Pipelines,
    stripes: RenderPipeline,
}

impl Gpu {
    fn new() -> Self {
        let instance = Instance::new(InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                Backends::METAL
            } else {
                Backends::VULKAN
            },
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let pipes = Pipelines::new(&device);
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("post fixture stripes"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("shared.wgsl"),
                    r#"
                @fragment
                fn stripes(v: Interpolated) -> @location(0) vec4f {
                    let c = select(.3, .7, u32(v.position.x) % 2u == 0u);
                    return vec4f(vec3f(c), .25);
                }
            "#
                )
                .into(),
            ),
        });
        let stripes = pipeline(&device, &module, "stripes", WIDE.into());
        Self {
            device,
            queue,
            pipes,
            stripes,
        }
    }

    fn target(&self) -> Target {
        Target {
            output: image(&self.device, "post test output", [SIZE; 2], COLOR),
            cache: RefCell::new(None),
        }
    }

    fn read(&self, view: &TextureView) -> Vec<[u8; 4]> {
        let [width, height] = dimensions(view);
        let pitch = (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&BufferDescriptor {
            label: Some("post readback"),
            size: (pitch * height).into(),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            view.texture().as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(pitch),
                    ..Default::default()
                },
            },
            view.texture().size(),
        );
        self.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.device.poll(PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        let pixels = data
            .chunks_exact(pitch as usize)
            .flat_map(|row| row[..width as usize * 4].as_chunks::<4>().0.iter().copied())
            .collect();
        drop(data);
        buffer.unmap();
        pixels
    }

    fn paint(&self, encoder: &mut CommandEncoder, view: &TextureView, color: Option<Color>) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("post fixture scene"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(color.unwrap_or(Color::BLACK)),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        if color.is_none() {
            pass.set_pipeline(&self.stripes);
            pass.draw(0..3, 0..1);
        }
    }

    fn render(&self, target: &Target, frame: Frame<'_>, color: Option<Color>) -> Vec<[u8; 4]> {
        let mut cache = target.cache.borrow_mut();
        let chain = Chain::for_target(
            &mut cache,
            &self.device,
            &self.pipes,
            &target.output,
            frame,
            &self.queue,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.paint(
            &mut encoder,
            chain.map_or(&target.output, |c| &c.scene),
            color,
        );
        if let Some(chain) = chain {
            chain.encode(&mut encoder, &self.pipes);
        }
        self.queue.submit([encoder.finish()]);
        self.read(&target.output)
    }
}

fn fixture() -> Look {
    // Rotate the LUT axes. A grey image or a 2D slice would hide an upload
    // with transposed channels, omitted slices or an inverted vertical axis.
    let axis = |v| ((v * 255 + 15) / (TABLE_SIDE - 1)) as u8;
    let mut table = Vec::new();
    for b in 0..TABLE_SIDE {
        for g in 0..TABLE_SIDE {
            for r in 0..TABLE_SIDE {
                table.extend_from_slice(&[axis(b), axis(r), axis(g), 255]);
            }
        }
    }
    Look {
        from: "fixture".into(),
        mod_name: String::new(),
        not_drawn: vec![],
        game_bloom: false,
        scene_blur: true,
        bloom: None,
        occlusion: None,
        exposure: 1.,
        table,
        vignette: None,
        sharpen: None,
    }
}

fn settings(look: &Look) -> Settings {
    let mut facts = [0.; f::LEN];
    look.facts(&mut facts, 42);
    facts[f::HDR] = 1.;
    facts[f::HDR_FACTOR] = 2.;
    Settings::from_scene(true, 0.25, false, 0.25, &facts)
}

fn code(c: f64, exposure: f64) -> u8 {
    let linear = ((c.min(2.) + 0.055) / 1.055).powf(2.4) * exposure;
    ((0.244161 * (5.555556 * linear + 0.047996).log10() + 0.386036) * 255.).round() as u8
}

fn check(actual: [u8; 4], expected: [u8; 3]) {
    assert_eq!(actual[3], 255);
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(&a, b)| a.abs_diff(b) <= 2),
        "got {actual:?}, expected {expected:?}"
    );
}

fn stock(gpu: &Gpu) {
    let target = gpu.target();
    let mut facts = [0.; f::LEN];
    facts[f::HDR] = 1.;
    facts[f::HDR_THRESHOLD] = 0.5;
    facts[f::HDR_FACTOR] = 1.;
    facts[f::HDR_WEIGHT] = 1.;
    let render = |facts: &[f64]| {
        let settings = Settings::from_scene(true, 0.25, false, 1., facts);
        let color = Some(Color {
            r: 0.25,
            g: 1.5,
            b: 0.125,
            a: 1.,
        });
        gpu.render(&target, settings.for_view(None, View::default()), color)
    };
    // Green alone passes the threshold. Light Bloom adds every channel
    // of the half-lit texel. A high threshold then rejects the whole pixel.
    check(render(&facts)[CENTER], [96, 255, 48]);
    facts[f::HDR_THRESHOLD] = 0.8;
    facts[f::HDR_PASSES] = 5.;
    check(render(&facts)[CENTER], [64, 255, 32]);
    facts[f::HDR] = 0.;
    check(render(&facts)[CENTER], [71, 255, 36]);
    assert!(gpu.pipes.grading.get().is_none());
}

fn grading_and_bypass(gpu: &Gpu, table: &TextureView, mut look: Look) {
    let target = gpu.target();
    let color = Some(Color {
        r: 0.25,
        g: 0.5,
        b: 1.5,
        a: 1.,
    });
    let view = View::default();
    let bypass = Settings::default().for_view(Some(table), view);
    let plain = gpu.render(&target, bypass, color);
    check(plain[CENTER], [64, 128, 255]);
    assert!(target.cache.borrow().is_none() && gpu.pipes.grading.get().is_none());
    for exposure in [1., 0.25] {
        look.exposure = exposure;
        let pixels = gpu.render(&target, settings(&look).for_view(Some(table), view), color);
        check(pixels[CENTER], [1.5, 0.25, 0.5].map(|v| code(v, exposure)));
    }
    // Same dimensions and settings, new battle and table.
    let solid = [211, 67, 149, 255].repeat(TABLE_SIDE.pow(3));
    let next = upload_table(&gpu.device, &gpu.queue, &solid).unwrap();
    let recolored = gpu.render(&target, settings(&look).for_view(Some(&next), view), color);
    check(recolored[CENTER], [211, 67, 149]);
    // A second eye must never alter the first eye's scene or finish bindings.
    let right = gpu.target();
    gpu.render(&right, settings(&look).for_view(Some(table), view), color);
    assert_ne!(
        target.cache.borrow().as_ref().unwrap().scene,
        right.cache.borrow().as_ref().unwrap().scene
    );
    assert_eq!(gpu.read(&target.output), recolored);
}

fn levels(gpu: &Gpu, table: &TextureView, mut look: Look) {
    let target = gpu.target();
    let view = View {
        output: [255, 213],
        temporal: false,
    };
    let render = |look: &Look| {
        let color = Some(Color {
            r: 0.5,
            g: 0.5,
            b: 0.5,
            a: 1.,
        });
        gpu.render(&target, settings(look).for_view(Some(table), view), color)
    };
    let base = render(&look);
    let mut bloom = Bloom {
        threshold: Some(1.),
        blend: 1.,
        scale: [1., 0., 0.],
        levels: [[1.; 3]; 5],
    };
    look.bloom = Some(bloom.clone());
    assert_eq!(
        render(&look),
        base,
        "the luminance gate must reject the entire level"
    );
    bloom.threshold = Some(0.);
    bloom.levels[4] = [0.; 3];
    look.bloom = Some(bloom.clone());
    let four = render(&look);
    bloom.levels[4] = [3.; 3];
    look.bloom = Some(bloom.clone());
    let five = render(&look);
    // The fixture's red axis is stored in green.
    assert!(four[CENTER][1] > base[CENTER][1] + 25);
    assert!(five[CENTER][1] > four[CENTER][1] + 4);
    assert_eq!(five[CENTER][0], base[CENTER][0]);
    assert!(
        five[0][1] < five[CENTER][1],
        "the border must fade to black"
    );
    bloom.threshold = None;
    look.bloom = Some(bloom);
    let blend = render(&look);
    assert!(blend[CENTER][1] > base[CENTER][1]);
    assert!(blend[CENTER][0] < 20 && blend[CENTER][2] < 20);
}

fn focus_and_motion(gpu: &Gpu, table: &TextureView, look: &Look) {
    let target = gpu.target();
    let mut facts = [0.; f::LEN];
    look.facts(&mut facts, 0);
    facts[f::BLUR_ENABLED] = 1.;
    facts[f::BLUR_BLEND] = 1.;
    let render = |enabled, facts: &[f64]| {
        let settings = Settings::from_scene(false, 1., enabled, 0.25, facts);
        gpu.render(
            &target,
            settings.for_view(Some(table), View::default()),
            None,
        )
    };
    let sharp = render(false, &facts);
    let soft = render(true, &facts);
    assert!(sharp[CENTER][0] > sharp[CENTER + 1][0] + 25);
    check(soft[CENTER], [code(0.5, 1.); 3]);
    let scene = target.cache.borrow().as_ref().unwrap().scene.clone();
    facts[f::SPEED_ENABLED] = 1.;
    facts[f::SPEED_AMOUNT] = 1.;
    facts[f::SPEED_TURN] = 1.5;
    let moving = render(true, &facts);
    assert_eq!(scene, target.cache.borrow().as_ref().unwrap().scene);
    assert_eq!(soft[CENTER], moving[CENTER]);
    assert_ne!(soft[..64], moving[..64]);
}

fn temporal(gpu: &Gpu, table: &TextureView, mut look: Look) {
    let target = gpu.target();
    let view = View {
        output: [97, 71],
        temporal: true,
    };
    look.vignette = Some([0.2, 0.55]);
    let render =
        |look: &Look| gpu.render(&target, settings(look).for_view(Some(table), view), None);
    let raw = render(&look);
    assert!(deferred(&target.cache) && !authored_sharpen(&target.cache));
    assert!(raw[0][0] > 60, "vignette must not enter temporal history");
    let submit =
        |input, amount| finish_submitted(&target.cache, &gpu.device, &gpu.queue, input, amount);
    let fallback = submit(&target.output, None);
    let plain = gpu.read(&fallback);
    assert!(plain[0][0] <= 1);
    let temporal = gpu.read(&submit(&target.output, Some(1.)));
    assert!(temporal[CENTER][0] > plain[CENTER][0]);
    look.sharpen = Some(0.8);
    assert_eq!(raw, render(&look));
    assert!(authored_sharpen(&target.cache));
    let cas = gpu.read(&submit(&target.output, Some(0.)));
    assert!(cas[CENTER][0] > plain[CENTER][0]);
    assert_eq!(cas, gpu.read(&submit(&target.output, Some(1.))));
    assert_eq!(gpu.read(&target.output), raw);
    // Alternate output-sized history slots and verify depth in alpha survives.
    let history = [0.3, 0.7].map(|v| {
        let input = image(&gpu.device, "history fixture", view.output, COLOR);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        gpu.paint(
            &mut encoder,
            &input,
            Some(Color {
                r: v,
                g: v,
                b: v,
                a: 0.25,
            }),
        );
        gpu.queue.submit([encoder.finish()]);
        input
    });
    let finished = submit(&history[0], Some(1.));
    assert_eq!(dimensions(&finished), view.output);
    let first = gpu.read(&finished);
    assert_eq!(finished, submit(&history[1], Some(1.)));
    assert_ne!(first, gpu.read(&finished));
    assert_eq!(finished, submit(&history[0], Some(1.)));
    assert_eq!(first, gpu.read(&finished));
    assert_eq!(gpu.read(&history[0])[0][3], 64);
    let eye = settings(&look).for_view(Some(table), View::default());
    assert_eq!(gpu.render(&target, eye, None), cas);
    assert!(!deferred(&target.cache));
    assert_eq!(submit(&target.output, None), target.output);
}

#[test]
#[ignore = "requires a Metal or Vulkan adapter"]
fn prepared_look_pixels_and_history() {
    let gpu = Gpu::new();
    let mut look = fixture();
    assert!(upload_table(&gpu.device, &gpu.queue, &[0; 4]).is_none());
    let table = upload_table(&gpu.device, &gpu.queue, &std::mem::take(&mut look.table)).unwrap();
    stock(&gpu);
    grading_and_bypass(&gpu, &table, look.clone());
    levels(&gpu, &table, look.clone());
    focus_and_motion(&gpu, &table, &look);
    temporal(&gpu, &table, look);
}
