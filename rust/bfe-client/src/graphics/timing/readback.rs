//! Offscreen regressions for the real wgpu submission and mapping path.
use super::*;

fn adapter() -> Adapter {
    let instance = Instance::new(InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            Backends::METAL
        } else {
            Backends::VULKAN
        },
        ..InstanceDescriptor::new_without_display_handle()
    });
    pollster::block_on(instance.request_adapter(&Default::default())).unwrap()
}

// The test drives the event loop to inspect one exact submission. Production
// performs only the single nonblocking poll in Timing::begin.
fn complete(device: &Device) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !device.poll(PollType::Poll).unwrap().is_queue_empty() {
        assert!(
            Instant::now() < deadline,
            "GPU test submission did not complete"
        );
        std::thread::yield_now();
    }
}

fn buffer(device: &Device, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("timing regression"),
        size: BufferAddress::from(QUERY_SIZE),
        usage,
        mapped_at_creation: false,
    })
}

#[test]
#[ignore = "requires a Vulkan or Metal adapter, including software Vulkan"]
fn completion_and_disabled_timing_preserve_the_display_submission() {
    let (device, queue) =
        pollster::block_on(adapter().request_device(&Default::default())).unwrap();
    let mut timer = Timing::new(&device);
    assert!(timer.queries.is_none());
    let read = buffer(&device, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    for enabled in [false, true] {
        timer.reset();
        let first = timer.begin(&device, &queue, enabled);
        assert!(first.gpu_ms.is_nan() && first.behind.is_nan());
        assert!(timer.scene_pass(true, true).is_none());
        timer.end(&device, &queue, None, None);
        assert!(timer.display_pass().is_none());
        queue.write_buffer(&read, 0, &[255; 8]);
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&read, 0, None);
        timer.submit(&queue, encoder);
        read.map_async(MapMode::Read, .., |result| result.unwrap());
        complete(&device);
        assert_eq!(&*read.get_mapped_range(..).unwrap(), &[0; 8]);
        read.unmap();
        let e = timer.begin(&device, &queue, true);
        assert!(e.gpu_ms.is_nan() && e.scene_ms.is_nan());
        if enabled {
            assert_eq!(e.behind, 0.);
            assert!(e.latency_ms.is_finite());
        } else {
            assert!(e.behind.is_nan() && e.latency_ms.is_nan());
        }
    }
}

const DRAW_SHADER: &str = "
    @vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
        let corners = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
        return vec4f(corners[i], 0, 1);
    }
    @fragment fn fragment() -> @location(0) vec4f { return vec4f(0, 1, 0, 1); }
";

#[test]
fn pass_only_marker_and_readback_draw_validate_offline() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    for source in [MARKER_SHADER, DRAW_SHADER] {
        let module =
            wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
        Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap();
    }
}

fn draw_pipeline(device: &Device) -> RenderPipeline {
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("timing regression"),
        source: ShaderSource::Wgsl(DRAW_SHADER.into()),
    });
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("timing regression"),
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(TextureFormat::Rgba8Unorm.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn ticks<const N: usize>(buffer: &Buffer) -> [BufferAddress; N] {
    let data = buffer.get_mapped_range(..).unwrap();
    data.as_chunks::<8>()
        .0
        .first_chunk::<N>()
        .unwrap()
        .map(BufferAddress::from_ne_bytes)
}

fn timed_frames(adapter: Adapter, required_features: Features) {
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features,
        ..Default::default()
    }))
    .unwrap();
    let mut timer = Timing::new(&device);
    let pipeline = draw_pipeline(&device);
    let target = device
        .create_texture(&TextureDescriptor {
            label: Some("timing regression"),
            size: Extent3d {
                width: 128,
                height: 128,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let draw = |encoder: &mut CommandEncoder,
                timestamp_writes: Option<RenderPassTimestampWrites<'_>>| {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("timing regression"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes,
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    };
    let probe = device.create_query_set(&QuerySetDescriptor {
        label: Some("end of second command buffer"),
        ty: QueryType::Timestamp,
        count: 1,
    });
    let resolved = buffer(
        &device,
        BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
    );
    let read = buffer(&device, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    for (split, reset) in [(false, false), (true, true), (true, false)] {
        timer.reset();
        let first = timer.begin(&device, &queue, true);
        assert!(first.gpu_ms.is_nan() && first.behind.is_nan());
        assert!(timer.scene_pass(false, false).is_none());
        let mut scene = device.create_command_encoder(&Default::default());
        draw(&mut scene, timer.scene_pass(true, !split));
        if split {
            draw(&mut scene, timer.scene_pass(false, true));
        }
        // Model the SDK's second command buffer on the same queue. Take an
        // independent timestamp there so ordering is checked on the GPU.
        let mut native = device.create_command_encoder(&Default::default());
        draw(
            &mut native,
            Some(RenderPassTimestampWrites {
                query_set: &probe,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(0),
            }),
        );
        queue.submit([scene.finish(), native.finish()]);
        timer.end(&device, &queue, Some(&target), None);
        let mut display = device.create_command_encoder(&Default::default());
        draw(&mut display, timer.display_pass());
        timer.submit(&queue, display);
        assert!(!timer.queries.as_ref().unwrap().available());
        if reset {
            timer.reset();
        }
        complete(&device);
        let q = timer.queries.as_mut().unwrap();
        if DEFER_RESOLVE {
            assert_eq!(q.status.load(Ordering::Acquire), RESOLVE);
            q.service(&device, &queue);
        }
        let mut probe_read = device.create_command_encoder(&Default::default());
        probe_read.resolve_query_set(&probe, 0..1, &resolved, 0);
        probe_read.copy_buffer_to_buffer(&resolved, 0, &read, 0, read.size());
        queue.submit([probe_read.finish()]);
        read.map_async(MapMode::Read, .., |result| result.unwrap());
        complete(&device);
        let [native_end] = ticks(&read);
        read.unmap();
        let q = timer.queries.as_ref().unwrap();
        assert_eq!(q.status.load(Ordering::Acquire), READY);
        let [start, scene_end, work, display, end] = ticks(&q.read);
        assert!(start > 0 && start < scene_end);
        assert!(scene_end <= native_end && native_end <= work);
        assert!(start <= display && display <= end && work <= end);
        let e = timer.begin(&device, &queue, true);
        if reset {
            assert!(e.gpu_ms.is_nan() && e.behind.is_nan());
            assert!(timer.scene_pass(true, true).is_some());
        } else {
            let ms = f64::from(queue.get_timestamp_period()) / 1e6;
            assert_eq!(e.scene_ms, (scene_end - start) as f64 * ms);
            assert_eq!(
                e.gpu_ms,
                ((work - start) as f64 + (end - display.max(work)) as f64) * ms
            );
            assert_eq!(e.behind, 0.);
            assert!(timer.scene_pass(true, true).is_none());
        }
        assert!(timer.queries.as_ref().unwrap().available());
    }
    timer.reset();
    timer.begin(&device, &queue, true);
    for eye in 0..2 {
        if eye == 1 {
            timer.second_eye();
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let writes = timer.scene_pass(true, true).unwrap();
        assert_eq!(writes.beginning_of_pass_write_index, Some(eye * 2));
        assert_eq!(writes.end_of_pass_write_index, Some(eye * 2 + 1));
        draw(&mut encoder, Some(writes));
        draw(&mut encoder, None);
        queue.submit([encoder.finish()]);
    }
    timer.end(&device, &queue, Some(&target), Some(&target));
    assert!(timer.display_pass().is_none());
    let mut mirror = device.create_command_encoder(&Default::default());
    draw(&mut mirror, None);
    timer.submit(&queue, mirror);
    complete(&device);
    let q = timer.queries.as_mut().unwrap();
    if DEFER_RESOLVE {
        q.service(&device, &queue);
        complete(&device);
    }
    let [a, b, c, d, work] = ticks(&q.read);
    let e = timer.begin(&device, &queue, true);
    let ms = f64::from(queue.get_timestamp_period()) / 1e6;
    assert!(
        a < b && c < d && d <= work,
        "invalid eye timestamps {a} {b} {c} {d} {work}"
    );
    assert_eq!(e.scene_ms, ((b - a) + d - c.max(b)) as f64 * ms);
    assert_eq!(e.gpu_ms, (work - a) as f64 * ms);
}

#[test]
#[ignore = "requires timestamp queries on Vulkan or Metal, including software Vulkan"]
fn timestamps_bracket_split_scene_native_tail_and_desktop_composition() {
    let gpu = adapter();
    let available = features(gpu.features());
    assert!(available.contains(Features::TIMESTAMP_QUERY));
    // Exercise the Apple-style pass-only marker even on an encoder-capable GPU.
    timed_frames(gpu, Features::TIMESTAMP_QUERY);
    if available.contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS) {
        timed_frames(adapter(), available);
    }
}
