use super::*;

fn batch(input: &mut [f64], handle: usize, at: usize, count: usize, order: usize) {
    let start = fx::DRAW_AT + handle * fx::DRAW_STRIDE;
    input[start..start + 6].copy_from_slice(&[
        fx::KIND_BATCH as f64,
        handle as f64,
        count as f64,
        0.,
        at as f64,
        count as f64,
    ]);
    input[start + fx::DRAW_KEY + 5] = order as f64;
    input[fx::IN_DRAWS] += 1.;
}

fn recipe(bolt: bool, additive: bool) -> Recipe {
    Recipe {
        image: 0,
        analytic: false,
        bolt,
        additive,
    }
}

fn sequence(order: &Order) -> Vec<(u16, u16)> {
    order.split().0.iter().map(|r| (r.draw, r.index)).collect()
}

#[test]
fn both_games_interleave_classic_bolts_and_smoke_in_either_first_use_order() {
    for swbf2 in [false, true] {
        let mut frame = Frame::new(swbf2, &[]);
        frame.register(0, recipe(false, false));
        frame.register(1, recipe(true, true));
        frame.register(2, recipe(true, swbf2));
        let mut data = [[0.; 21]; 6];
        // Two clouds surround the near bolt. The far bolt is behind
        // both. Each glow and core share a head but have unequal lengths.
        for (r, z) in data.iter_mut().zip([-2., -8., -5., -12., -5., -12.]) {
            r[2] = z;
        }
        data[2][9] = 9.;
        data[4][9] = 1.;
        for [smoke, glow, core] in [[1, 2, 3], [3, 1, 2]] {
            let mut input = [0.; fx::INPUT_LEN];
            batch(&mut input, 0, 0, 2, smoke);
            batch(&mut input, 1, 42, 2, glow);
            batch(&mut input, 2, 84, 2, core);
            frame.publish(&input, data.as_flattened());
            frame.pack([0., 0., 1.]);
            assert_eq!(frame.sprites[2].position[2], -12.);
            assert_eq!(
                sequence(&frame.order),
                [(1, 1), (2, 1), (0, 1), (1, 0), (2, 0), (0, 0)]
            );
            // Same upload, opposite camera. The two glows still precede
            // their cores and every instance is drawn exactly once.
            frame.order.sort([0., 0., -1.]);
            assert_eq!(
                sequence(&frame.order),
                [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]
            );
        }
    }
}

#[test]
fn moving_analytic_smoke_splits_enhanced_capsules_before_and_after_distortion() {
    let mut tracks = [0.; 256];
    tracks[0] = 1.;
    tracks[5] = 1.; // attached
    tracks[7] = 1.; // emitter rotation
    tracks[16] = 2.;
    tracks[17] = 1.; // accelerate along local X
    tracks[20] = 2.;
    let mut frame = Frame::new(true, &tracks);
    frame.register(
        0,
        Recipe {
            analytic: true,
            ..recipe(false, false)
        },
    );
    frame.register_tracers(1);
    let mut input = [0.; fx::INPUT_LEN];
    input[fx::IN_OWNERS] = 1.;
    input[fx::OWNER_AT + 2] = 1.;
    batch(&mut input, 0, 12, 1, 1);
    batch(&mut input, 1, 30, 2, 2);
    let mut data = [0.; 59];
    data[0] = -3.;
    data[5] = 1.; // half turn about Y
    data[8] = 1.;
    data[12 + 14] = -1.; // two seconds across a clock rebase
    data[30] = -4.;
    data[33] = -6.;
    frame.publish(&input, &data);
    frame.pack([1., 0., 0.]);
    assert_eq!(sequence(&frame.order), [(1, 1), (0, 0)]);
    assert_eq!(frame.sprites[frame.tracers.start as usize].position[0], -6.);
    assert_eq!(frame.order.split().1[0].index, 0);
    data[0] = -1.; // same births, cloud now at -3
    frame.publish(&input, &data);
    frame.pack([1., 0., 0.]);
    assert_eq!(sequence(&frame.order), [(1, 0), (1, 1), (0, 0)]);
    assert!(frame.order.split().1.is_empty());
    input[fx::IN_DRAWS] = 1.;
    frame.publish(&input, &data);
    assert!(!frame.order.includes(0));
}

#[test]
fn scattered_smoke_still_draws_in_two_runs_around_one_bolt() {
    let mut frame = Frame::new(false, &[]);
    frame.register(0, recipe(false, false));
    frame.register(1, recipe(true, true));
    frame.register(2, recipe(false, true));
    let mut input = [0.; fx::INPUT_LEN];
    batch(&mut input, 0, 0, 6, 3);
    batch(&mut input, 1, 126, 1, 1);
    batch(&mut input, 2, 147, 1, 2);
    let mut data = [[0.; 21]; 8];
    for (row, z) in data
        .iter_mut()
        .zip([-1., -7., -4., -9., -2., -6., -5., -8.])
    {
        row[2] = z;
    }
    frame.publish(&input, data.as_flattened());
    frame.pack([0., 0., 1.]);
    let runs = frame
        .order
        .split()
        .0
        .chunk_by(|a, b| a.draw == b.draw && a.slot + 1 == b.slot);
    assert_eq!(runs.map(<[_]>::len).collect::<Vec<_>>(), [3, 1, 3]);
    let depths: Vec<_> = frame.sprites.iter().map(|s| s.position[2]).collect();
    assert_eq!(depths, [-7., -9., -6., -1., -4., -2., -5., -8.]);
    assert!(!frame.order.includes(2)); // unrelated additive flash
    for row in &mut data[..6] {
        row[10] = 2.; // flat shadows only
    }
    frame.publish(&input, data.as_flattened());
    assert!(!frame.order.includes(1));
}

#[test]
fn full_mission_pool_keeps_material_runs_without_allocating_or_spending_draw_records() {
    const N: usize = 4096;
    let mut frame = Frame::new(true, &[]);
    frame.register(0, recipe(false, false));
    frame.register(1, recipe(true, true));
    let mut input = [0.; fx::INPUT_LEN];
    batch(&mut input, 0, 0, N, 1);
    batch(&mut input, 1, 21 * N, N, 2);
    let mut data = vec![[0.; 21]; 2 * N];
    for (i, row) in data.iter_mut().enumerate() {
        row[2] = -((i % N) as f32);
    }
    let mut eye = Order::new(&[], 2 * N);
    let mut draw = || {
        frame.publish(&input, data.as_flattened());
        frame.pack([0., 0., 1.]);
        eye.copy_frame(&frame.order);
        eye.sort([0., 0., -1.]);
        let (rows, front) = eye.split();
        assert_eq!(rows.len(), 2 * N);
        assert!(front.is_empty());
        assert_eq!(frame.draws.len(), 2);
        assert!(rows
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| pair[0].draw == 0 && pair[1].draw == 1));
    };
    draw();
    let (_, allocations) = bfe_test_alloc::measure_thread(draw);
    assert_eq!(allocations, 0);
}
