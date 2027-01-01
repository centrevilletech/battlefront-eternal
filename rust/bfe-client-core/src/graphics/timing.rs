//! Dynamic resolution observes the queue that drew the battle. Poll once before
//! the next frame's first submission. A busy queue is still useful evidence on
//! devices without timestamps and while an asynchronous readback is in flight.
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use wgpu::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod readback;

/// Apple GPUs can timestamp pass boundaries without allowing encoder writes.
pub(super) fn features(available: Features) -> Features {
    if available.contains(Features::TIMESTAMP_QUERY) {
        available & (Features::TIMESTAMP_QUERY | Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
    } else {
        Features::empty()
    }
}

/// Inputs to the existing controller. It prefers durations over fence evidence.
/// Latency is an upper bound measured at the next poll, never a GPU duration.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Evidence {
    pub gpu_ms: f64,
    pub scene_ms: f64,
    pub behind: f64,
    pub latency_ms: f64,
}

impl Default for Evidence {
    fn default() -> Self {
        Self {
            gpu_ms: f64::NAN,
            scene_ms: f64::NAN,
            behind: f64::NAN,
            latency_ms: f64::NAN,
        }
    }
}

// One outstanding readback. Sample every fourth desktop draw, bounding both
// reuse and callback traffic. The controller resets across gaps over 250 ms.
const STRIDE: u32 = 4;
// A submitted frame can take a couple of draws to reach the CPU. Keep the
// previous split briefly so a slow fixed-cost pass cannot look like an
// unexplained busy queue each time we start a new readback.
const MAX_HOLD: u32 = STRIDE + 2;
const MAX_AGE: Duration = Duration::from_millis(250);
const COUNT: u32 = 5;
const BYTES: BufferAddress = (COUNT * QUERY_SIZE) as BufferAddress;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Cost {
    scene_ms: f64,
    gpu_ms: f64,
}

fn decode(bytes: &[u8], period_ns: f32) -> Option<Cost> {
    let ticks = bytes.as_chunks::<{ QUERY_SIZE as usize }>().0;
    let [start, scene, work, display, end] = ticks
        .first_chunk::<{ COUNT as usize }>()?
        .map(BufferAddress::from_ne_bytes);
    if start == 0
        || start >= scene
        || scene > work
        || display < start
        || work > end
        || display > end
        || end == BufferAddress::MAX
    {
        return None;
    }
    // Subtract ticks before conversion to preserve small differences on a
    // long-running device. Exclude the gap for UI readback and swapchain acquire.
    // A tile GPU can begin the next vertex stage while earlier work finishes.
    // Count overlapping stages only once.
    let ms = f64::from(period_ns) / 1e6;
    let scene_ms = (scene - start) as f64 * ms;
    let gpu_ms = ((work - start) as f64 + (end - display.max(work)) as f64) * ms;
    (scene_ms > 0. && gpu_ms <= 250.).then_some(Cost { scene_ms, gpu_ms })
}

// Stereo writes two scene pairs followed by one tail marker. Exclude the
// reconstruction between the eyes from scalable work, but charge it in
// the total. Waiting on the runtime's swapchain is outside this interval.
fn decode_eyes(bytes: &[u8], period_ns: f32) -> Option<Cost> {
    let ticks = bytes.as_chunks::<{ QUERY_SIZE as usize }>().0;
    let [a, b, c, d, work] = ticks
        .first_chunk::<{ COUNT as usize }>()?
        .map(BufferAddress::from_ne_bytes);
    if a == 0 || a >= b || c < a || c >= d || b > d || d > work || work == BufferAddress::MAX {
        return None;
    }
    let ms = f64::from(period_ns) / 1e6;
    let scene_ms = ((b - a) + (d - c.max(b))) as f64 * ms;
    let gpu_ms = (work - a) as f64 * ms;
    (scene_ms > 0. && gpu_ms <= 250.).then_some(Cost { scene_ms, gpu_ms })
}

#[derive(Clone, Copy)]
struct Stamp {
    at: Instant,
    frame: u32,
}

#[derive(Default)]
struct History {
    submitted: Option<Instant>,
    frame: u32,
    sampled: Option<Stamp>,
    cost: Option<(Stamp, Cost)>,
}

impl History {
    fn submit(&mut self, now: Instant, sampled: bool) {
        self.submitted = Some(now);
        self.frame = self.frame.wrapping_add(1);
        if sampled {
            self.sampled = Some(Stamp {
                at: now,
                frame: self.frame,
            });
        }
    }

    fn observe(&mut self, now: Instant, queue_empty: Option<bool>, cost: Option<Cost>) -> Evidence {
        let Some(sent) = self.submitted.take() else {
            return Evidence::default();
        };
        let elapsed = now.duration_since(sent);
        if elapsed > MAX_AGE {
            *self = Self::default();
            return Evidence::default();
        }
        let mut evidence = Evidence::default();
        if let Some(empty) = queue_empty {
            evidence.behind = f64::from(!empty);
            evidence.latency_ms = elapsed.as_secs_f64() * 1000.;
        }
        // A reset invalidates even a map callback which arrives after it.
        let fresh = |stamp: Stamp, limit| {
            self.frame.wrapping_sub(stamp.frame) < limit && now.duration_since(stamp.at) <= MAX_AGE
        };
        self.sampled = self.sampled.filter(|s| fresh(*s, STRIDE));
        if let Some(sample) = self.sampled.zip(cost) {
            self.cost = Some(sample);
        }
        self.cost = self.cost.filter(|(s, _)| fresh(*s, MAX_HOLD));
        if let Some((_, cost)) = self.cost {
            evidence.gpu_ms = cost.gpu_ms;
            evidence.scene_ms = cost.scene_ms;
        }
        evidence
    }

    fn due(&self) -> bool {
        self.sampled
            .is_none_or(|s| self.frame.wrapping_sub(s.frame) >= STRIDE - 1)
    }
}

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Off,
    Completion,
    Scene,
    RightEye,
    Display,
    Stereo,
}

pub(super) struct Timing {
    queries: Option<Queries>,
    history: History,
    phase: Phase,
}

impl Timing {
    pub(super) fn new(device: &Device) -> Self {
        let enabled = device.features();
        Self {
            queries: enabled.contains(Features::TIMESTAMP_QUERY).then(|| {
                Queries::new(
                    device,
                    enabled.contains(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS),
                )
            }),
            history: History::default(),
            phase: Phase::Off,
        }
    }

    /// Cancel observation without racing, waiting for or reusing a pending map.
    pub(super) fn reset(&mut self) {
        self.history = History::default();
        self.phase = Phase::Off;
    }

    /// Call before any new queue work, including world preparation. If an
    /// earlier surface was unavailable, its missing submit cancels that frame.
    pub(super) fn begin(&mut self, device: &Device, queue: &Queue, enabled: bool) -> Evidence {
        if !enabled || self.phase != Phase::Off {
            self.reset();
        }
        if !enabled {
            return Evidence::default();
        }
        let empty = device.poll(PollType::Poll).ok().map(|s| s.is_queue_empty());
        let cost = self.queries.as_mut().and_then(|q| {
            q.service(device, queue);
            q.collect(queue)
        });
        let evidence = self.history.observe(Instant::now(), empty, cost);
        self.phase = if self.history.due() && self.queries.as_ref().is_some_and(Queries::available)
        {
            Phase::Scene
        } else {
            Phase::Completion
        };
        evidence
    }

    /// Attach only to the first and last scalable passes (possibly the same).
    pub(super) fn scene_pass(
        &self,
        first: bool,
        last: bool,
    ) -> Option<RenderPassTimestampWrites<'_>> {
        if !(first || last) {
            return None;
        }
        let first_index = match self.phase {
            Phase::Scene => 0,
            Phase::RightEye => 2,
            _ => return None,
        };
        Some(RenderPassTimestampWrites {
            query_set: &self.queries.as_ref()?.set,
            beginning_of_pass_write_index: first.then_some(first_index),
            end_of_pass_write_index: last.then_some(first_index + 1),
        })
    }

    #[cfg(any(test, windows, target_os = "linux"))]
    pub(super) fn second_eye(&mut self) {
        if self.phase == Phase::Scene {
            self.phase = Phase::RightEye;
        }
    }

    /// The renderer submits the scene encoder followed by any raw SDK buffer.
    /// Mark the tail only after that entire submission, post effects and HUD.
    pub(super) fn end(
        &mut self,
        device: &Device,
        queue: &Queue,
        color: Option<&TextureView>,
        hud: Option<&TextureView>,
    ) {
        if matches!(self.phase, Phase::Scene | Phase::RightEye) {
            let Some(color) = color else {
                self.phase = Phase::Completion;
                return;
            };
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("end of battle GPU work"),
            });
            let index = if self.phase == Phase::RightEye { 4 } else { 2 };
            self.queries.as_ref().unwrap().mark(
                device,
                &mut encoder,
                index,
                color,
                hud.unwrap_or(color),
            );
            queue.submit([encoder.finish()]);
            self.phase = if self.phase == Phase::RightEye {
                Phase::Stereo
            } else {
                Phase::Display
            };
        }
    }

    pub(super) fn display_pass(&self) -> Option<RenderPassTimestampWrites<'_>> {
        if self.phase != Phase::Display {
            return None;
        }
        Some(RenderPassTimestampWrites {
            query_set: &self.queries.as_ref()?.set,
            beginning_of_pass_write_index: Some(3),
            end_of_pass_write_index: Some(4),
        })
    }

    /// Submit the existing desktop composition exactly once. Keep this after
    /// its render pass and before presenting the surface.
    pub(super) fn submit(&mut self, queue: &Queue, mut encoder: CommandEncoder) {
        let phase = std::mem::take(&mut self.phase);
        let sample = self
            .queries
            .as_mut()
            .filter(|_| matches!(phase, Phase::Display | Phase::Stereo))
            .map(|q| {
                q.stereo = phase == Phase::Stereo;
                &*q
            });
        if let Some(q) = sample.filter(|_| !DEFER_RESOLVE) {
            q.resolve(&mut encoder);
        }
        queue.submit([encoder.finish()]);
        if phase == Phase::Off {
            self.history = History::default();
        } else {
            self.history.submit(Instant::now(), sample.is_some());
        }
        if let Some(q) = sample {
            if DEFER_RESOLVE {
                q.status.store(DRAWING, Ordering::Release);
                let status = Arc::clone(&q.status);
                queue.on_submitted_work_done(move || status.store(RESOLVE, Ordering::Release));
            } else {
                q.map();
            }
        }
    }
}

const IDLE: u8 = 0;
const MAPPING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;
const DRAWING: u8 = 4;
const RESOLVE: u8 = 5;

// Apple silicon GPUs can report the previous fragment-end counter from a blit immediately
// after the render pass, even in a second command buffer. Wait for the GPU's
// completion callback before encoding that blit. The render thread only polls.
const DEFER_RESOLVE: bool = cfg!(target_os = "macos");

fn map_callback(
    status: &Arc<AtomicU8>,
) -> impl FnOnce(Result<(), BufferAsyncError>) + Send + 'static {
    debug_assert_eq!(status.load(Ordering::Relaxed), IDLE);
    status.store(MAPPING, Ordering::Release);
    let status = Arc::clone(status);
    move |result| {
        // A failed map retires the slot for the life of the device.
        // Completion observations continue independently.
        status.store(
            if result.is_ok() { READY } else { FAILED },
            Ordering::Release,
        );
    }
}

struct Queries {
    set: QuerySet,
    results: Buffer,
    read: Buffer,
    marker: Option<ComputePipeline>,
    status: Arc<AtomicU8>,
    period_ns: Option<f32>,
    stereo: bool,
}

impl Queries {
    fn new(device: &Device, encoder_writes: bool) -> Self {
        let set = device.create_query_set(&QuerySetDescriptor {
            label: Some("battle GPU timestamps"),
            ty: QueryType::Timestamp,
            count: COUNT,
        });
        let buffer = |label, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                usage,
                size: BYTES,
                mapped_at_creation: false,
            })
        };
        let mut usage = BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC;
        if cfg!(target_os = "macos") && encoder_writes {
            usage |= BufferUsages::COPY_DST;
        }
        if !encoder_writes {
            usage |= BufferUsages::STORAGE;
        }
        let results = buffer("battle GPU ticks", usage);
        let read = buffer(
            "battle timing readback",
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let marker = (!encoder_writes).then(|| marker(device));
        Self {
            set,
            results,
            read,
            marker,
            status: Arc::new(AtomicU8::new(IDLE)),
            period_ns: None,
            stereo: false,
        }
    }

    fn available(&self) -> bool {
        self.period_ns.is_some_and(|ns| ns.is_finite() && ns > 0.)
            && self.status.load(Ordering::Acquire) == IDLE
    }

    fn mark(
        &self,
        device: &Device,
        encoder: &mut CommandEncoder,
        index: u32,
        color: &TextureView,
        hud: &TextureView,
    ) {
        if let Some(pipeline) = &self.marker {
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("battle timing boundary"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: self.results.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(color),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(hud),
                    },
                ],
            });
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("battle timing boundary"),
                timestamp_writes: Some(ComputePassTimestampWrites {
                    query_set: &self.set,
                    beginning_of_pass_write_index: None,
                    end_of_pass_write_index: Some(index),
                }),
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        } else {
            // On Intel/AMD Metal a standalone timestamp can become an empty
            // blit encoder. Give it an actual blit before sampling its counter.
            #[cfg(target_os = "macos")]
            encoder.clear_buffer(&self.results, 0, None);
            encoder.write_timestamp(&self.set, index);
        }
    }

    fn resolve(&self, encoder: &mut CommandEncoder) {
        encoder.resolve_query_set(&self.set, 0..COUNT, &self.results, 0);
        encoder.copy_buffer_to_buffer(&self.results, 0, &self.read, 0, BYTES);
    }

    fn map(&self) {
        self.read
            .map_async(MapMode::Read, .., map_callback(&self.status));
    }

    fn service(&mut self, device: &Device, queue: &Queue) {
        if DEFER_RESOLVE && self.status.load(Ordering::Acquire) == RESOLVE {
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("completed battle GPU timestamps"),
            });
            self.resolve(&mut encoder);
            queue.submit([encoder.finish()]);
            self.status.store(IDLE, Ordering::Release);
            self.map();
        }
    }

    fn collect(&mut self, queue: &Queue) -> Option<Cost> {
        let period = *self
            .period_ns
            .get_or_insert_with(|| queue.get_timestamp_period());
        if self.status.load(Ordering::Acquire) != READY {
            return None;
        }
        let cost = self.read.get_mapped_range(..).ok().and_then(|bytes| {
            if self.stereo {
                decode_eyes(&bytes, period)
            } else {
                decode(&bytes, period)
            }
        });
        self.read.unmap();
        self.status.store(IDLE, Ordering::Release);
        cost
    }
}

// Tile GPUs may run independent compute before the previous render pass
// finishes. Read one texel from each final image to establish a GPU dependency.
// The scratch word is overwritten by the query results. No pixel reaches the CPU.
const MARKER_SHADER: &str = "
    @group(0) @binding(0) var<storage, read_write> scratch: u32;
    @group(0) @binding(1) var color: texture_2d<f32>;
    @group(0) @binding(2) var hud: texture_2d<f32>;
    @compute @workgroup_size(1) fn mark() {
        let pixel = textureLoad(color, vec2i(0), 0) + textureLoad(hud, vec2i(0), 0);
        scratch = bitcast<u32>(pixel.x);
    }
";

fn marker(device: &Device) -> ComputePipeline {
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("battle timing marker"),
        source: ShaderSource::Wgsl(MARKER_SHADER.into()),
    });
    device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("battle timing marker"),
        layout: None,
        module: &shader,
        entry_point: Some("mark"),
        compilation_options: Default::default(),
        cache: None,
    })
}
