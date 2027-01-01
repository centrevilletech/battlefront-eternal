use super::*;

fn costs(ticks: [BufferAddress; 5], period: f32) -> Option<Cost> {
    decode(ticks.map(BufferAddress::to_ne_bytes).as_flattened(), period)
}

#[test]
fn the_two_eye_draws_exclude_reconstruction_and_do_not_double_count_overlap() {
    let pair = |ticks: [BufferAddress; 5]| {
        decode_eyes(ticks.map(BufferAddress::to_ne_bytes).as_flattened(), 1e6)
    };
    assert_eq!(
        pair([10, 14, 16, 21, 23]),
        Some(Cost {
            scene_ms: 9.,
            gpu_ms: 13.
        })
    );
    assert_eq!(
        pair([10, 14, 13, 21, 23]),
        Some(Cost {
            scene_ms: 11.,
            gpu_ms: 13.
        })
    );
    for stale in [
        [0, 4, 6, 11, 13],
        [10, 14, 0, 0, 23],
        [10, 14, 16, 21, 19],
        [11, 12, 12, 11, 14],
    ] {
        assert_eq!(pair(stale), None);
    }
}

fn unknown(e: Evidence) {
    assert!(e.gpu_ms.is_nan() && e.scene_ms.is_nan());
    assert!(e.behind.is_nan() && e.latency_ms.is_nan());
}

#[test]
fn timestamp_features_are_optional_and_preserve_pass_only_support() {
    let base = Features::TIMESTAMP_QUERY;
    let encoder = Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    let unrelated = Features::TIMESTAMP_QUERY_INSIDE_PASSES;
    assert!(features(Features::empty()).is_empty());
    assert!(features(encoder | unrelated).is_empty());
    assert_eq!(features(base | unrelated), base);
    assert_eq!(features(base | encoder | unrelated), base | encoder);
}

#[test]
fn difference_precedes_conversion_and_surface_wait_is_excluded() {
    let base = BufferAddress::MAX - 100_000_000;
    let ticks = [0, 2_000_000, 2_400_000, 92_400_000, 92_800_000].map(|v| base + v);
    let cost = costs(ticks, 2.5).unwrap();
    assert!((cost.scene_ms - 5.).abs() < 1e-10);
    assert!((cost.gpu_ms - 7.).abs() < 1e-10);
    // A single tick is still visible when the device clock is large.
    let cost = costs([base, base + 1, base + 2, base + 3, base + 4], 0.5).unwrap();
    assert_eq!(cost.scene_ms, 0.0000005);
    assert_eq!(cost.gpu_ms, 0.0000015);
    // A compositor beginning before the preceding marker completes shares
    // those ticks with the world. It must not charge that interval twice.
    let overlapped = costs([1, 3, 6, 5, 8], 1_000_000.).unwrap();
    assert_eq!((overlapped.scene_ms, overlapped.gpu_ms), (2., 7.));
}

#[test]
fn bad_readbacks_never_become_gpu_pressure() {
    for period in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(costs([1, 2, 3, 4, 5], period).is_none());
    }
    for ticks in [
        [0, 2, 3, 4, 5],
        [2, 2, 3, 4, 5],
        [3, 2, 3, 4, 5],
        [1, 3, 2, 4, 5],
        [1, 2, 6, 3, 5],
        [2, 3, 4, 1, 5],
        [1, 2, 3, 5, 4],
        [1, 2, 3, 4, BufferAddress::MAX],
        [1, 2, 3, 4, 251_000_000],
    ] {
        assert_eq!(costs(ticks, 1.), None, "{ticks:?}");
    }
    assert!(decode(&[1; 39], 1.).is_none());
}

#[test]
fn readback_callbacks_reuse_storage_and_distinguish_a_failed_map() {
    let status = Arc::new(AtomicU8::new(IDLE));
    let (_, activity) = bfe_test_alloc::measure_thread_activity(|| {
        for (result, expected) in [(Ok(()), READY), (Err(BufferAsyncError), FAILED)] {
            let callback = map_callback(&status);
            assert_eq!(status.load(Ordering::Acquire), MAPPING);
            callback(result);
            assert_eq!(status.load(Ordering::Acquire), expected);
            assert_eq!(Arc::strong_count(&status), 1);
            if expected == READY {
                status.store(IDLE, Ordering::Release);
            }
        }
    });
    assert_eq!(activity, 0);
}

#[test]
fn busy_and_idle_are_queue_observations_only() {
    let mut history = History::default();
    let start = Instant::now();
    unknown(history.observe(start, Some(false), None));
    for (empty, busy) in [(false, 1.), (true, 0.)] {
        history.submit(start, false);
        let e = history.observe(start + Duration::from_millis(23), Some(empty), None);
        assert_eq!((e.behind, e.latency_ms), (busy, 23.));
        assert!(e.gpu_ms.is_nan() && e.scene_ms.is_nan());
        unknown(history.observe(start, Some(false), None));
    }
    history.submit(start, false);
    unknown(history.observe(start, None, None));
}

#[test]
fn delayed_results_expire_and_cannot_cross_reset_or_resume() {
    let mut history = History::default();
    let start = Instant::now();
    let cost = Cost {
        scene_ms: 17.,
        gpu_ms: 21.,
    };
    let at = |frame| start + Duration::from_millis(20) * frame;
    history.submit(start, true);
    let e = history.observe(at(1), Some(false), None);
    assert!(e.gpu_ms.is_nan());
    assert_eq!(e.behind, 1.);
    assert!(!history.due());
    for frame in 2..=STRIDE {
        history.submit(at(frame - 1), false);
        let e = history.observe(at(frame), Some(true), (frame == 2).then_some(cost));
        assert_eq!((e.gpu_ms, e.scene_ms), (21., 17.));
    }
    assert!(history.due());
    // A fresh split covers a couple of draws while the next map is pending.
    for frame in STRIDE + 1..=MAX_HOLD {
        history.submit(at(frame - 1), frame == STRIDE + 1);
        let e = history.observe(at(frame), Some(false), None);
        assert_eq!((e.gpu_ms, e.scene_ms), (21., 17.));
    }
    // A slow map cannot be kept alive indefinitely by intervening submits.
    history.submit(at(MAX_HOLD), false);
    let e = history.observe(at(MAX_HOLD + 1), Some(false), None);
    assert!(e.gpu_ms.is_nan());
    assert_eq!(e.behind, 1.);
    history.submit(at(MAX_HOLD + 1), false);
    unknown(history.observe(at(20), Some(false), Some(cost)));
    assert!(history.due());
    history.submit(at(20), false);
    let e = history.observe(at(21), Some(true), Some(cost));
    assert!(e.gpu_ms.is_nan() && e.scene_ms.is_nan());
}

#[test]
fn sampled_timing_and_completion_drive_the_existing_controller_without_allocating() {
    use bfe_sim::client::timing::Timing as Controller;
    let start = Instant::now();
    let mut controller = Controller::new();
    let mut window = |cpu, gpu: Option<Cost>, empty| {
        let mut history = History::default();
        let mut scale = 1.;
        controller.run(15, 60., 0., 0., 0., 0.);
        for frame in 0..80 {
            let now = start + Duration::from_millis(25) * frame;
            let sample = gpu.is_some() && history.due();
            history.submit(now, sample);
            let e = history.observe(
                now + Duration::from_millis(25),
                Some(empty),
                gpu.filter(|_| sample),
            );
            scale = controller.run(17, 25., cpu, e.gpu_ms, e.behind, e.latency_ms);
        }
        scale
    };
    let slow = costs([1, 18_000_001, 21_000_001, 25_000_000, 26_000_000], 1.);
    let fast = costs([1, 2_000_001, 3_000_001, 25_000_000, 26_000_000], 1.);
    let (_, allocations) = bfe_test_alloc::measure_thread_activity(|| {
        assert_eq!(window(4., slow, true), 0.875);
        assert_eq!(window(4., fast, false), 1.);
        assert_eq!(window(4., None, false), 0.875);
        assert_eq!(window(4., None, true), 1.);
        assert_eq!(window(23., None, false), 1.);
    });
    assert_eq!(allocations, 0);
}

#[test]
fn two_frames_of_readback_lag_still_allow_eight_seconds_of_recovery() {
    use bfe_sim::client::timing::Timing as Controller;
    let mut controller = Controller::new();
    controller.run(15, 60., 0., 0., 0., 0.);
    let mut scale = 1.;
    for _ in 0..80 {
        scale = controller.run(17, 25., 4., 22., 1., 25.);
    }
    assert_eq!(scale, 0.875);
    let mut history = History {
        frame: u32::MAX - 2,
        ..Default::default()
    };
    let quick = Cost {
        scene_ms: 2.,
        gpu_ms: 4.,
    };
    let start = Instant::now();
    for frame in 0..800u32 {
        let now = start + Duration::from_millis(10) * frame;
        assert_eq!(history.due(), frame.is_multiple_of(STRIDE));
        history.submit(now, history.due());
        let just_mapped = (frame % STRIDE == 2).then_some(quick);
        let e = history.observe(now + Duration::from_millis(10), Some(false), just_mapped);
        if frame >= 2 {
            assert_eq!((e.gpu_ms, e.scene_ms), (4., 2.));
        }
        scale = controller.run(17, 10., 4., e.gpu_ms, e.behind, e.latency_ms);
    }
    assert_eq!(scale, 0.9375);
}
