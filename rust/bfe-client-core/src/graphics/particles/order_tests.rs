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

fn runs(order: &Order) -> Vec<usize> {
    let (before, after) = order.split();
    [before, after]
        .into_iter()
        .flat_map(|rows| rows.chunk_by(|a, b| a.draw == b.draw))
        .flat_map(ranges)
        .map(|r| r.len())
        .collect()
}

fn orthographic() -> [f64; 16] {
    let mut m = [0.; 16];
    m[0] = 0.1;
    m[5] = 0.1;
    m[10] = 0.01;
    m[15] = 1.;
    m
}

fn perspective(eye_z: f64) -> [f64; 16] {
    let mut m = [0.; 16];
    m[5] = 1. / 35_f64.to_radians().tan();
    m[0] = m[5] * 9. / 16.;
    m[10] = -100.1 / 99.9;
    m[11] = -1.;
    m[14] = -20. / 99.9 - eye_z * m[10];
    m[15] = eye_z;
    m
}

#[test]
fn temporal_jitter_keeps_the_packed_particle_projection_but_another_eye_changes_it() {
    let mut view = crate::scene::View { values: [0.; bfe_render::shader::FRAME_FLOATS] };
    view.values[..16].copy_from_slice(&perspective(0.));
    for i in [0, 5, 10, 15] {
        view.values[16 + i] = 1.;
    }
    view.values[67] = 540.;
    let mut camera = [0_f32; 244];
    for (dst, src) in camera.iter_mut().zip(view.values) {
        *dst = src as f32;
    }
    let packed = particle_clip(&camera);
    let mut frame = Frame::new(true, &[]);
    frame.register(0, recipe(false, false));
    frame.register(1, recipe(true, false));
    let mut input = [0.; fx::INPUT_LEN];
    batch(&mut input, 0, 0, 1, 0);
    batch(&mut input, 1, 21, 1, 1);
    let mut data = [[0.; 21]; 2];
    for (row, z) in data.iter_mut().zip([-10., -20.]) {
        row[2] = z;
        row[6] = 1.;
        row[7] = 0.1;
    }
    frame.publish(&input, data.as_flattened());
    frame.pack_view(&view);
    let expected = sequence(&frame.order);
    assert_eq!(expected, [(1, 0), (0, 0)]);
    for offset in [[0.0005, -0.0003], [-0.0004, 0.0007]] {
        camera[236..238].copy_from_slice(&offset);
        assert_eq!(particle_clip(&camera), packed);
        sort_camera(&mut frame.order, &camera);
        assert_eq!(sequence(&frame.order), expected);
    }
    camera[28] = 0.064;
    assert_ne!(particle_clip(&camera), packed);
}

#[test]
fn only_visible_puffs_touching_the_streak_can_put_it_under_farther_smoke() {
    // A translated eye looks down -Z. Both streaks cross the centre at
    // 20 m. Smoke at 30 m must stay underneath unless the first puff
    // really covers the streak. All coordinates below are eye-relative.
    let clip = perspective(3.);
    let pixel_angle = 2. / (540. * clip[5] as f32);
    for swbf2 in [false, true] {
        for enhanced in [false, true] {
            let mut frame = Frame::new(swbf2, &[]);
            frame.register(0, recipe(false, false));
            let mut data = [0.; 63];
            data[23] = -27.;
            data[27] = 1.;
            data[28] = 1.;
            let shot = &mut data[42..];
            shot[..3].copy_from_slice(&[2., 2., -17.]);
            if enhanced {
                frame.register_tracers(1);
                shot[3..6].copy_from_slice(&[-2., -2., -17.]);
                shot[6..10].fill(1.);
                shot[10..15].copy_from_slice(&[0.02, 0.04, 0., 1., pixel_angle]);
            } else {
                frame.register(1, recipe(true, false));
                shot[3..7].fill(1.);
                shot[7] = 0.04;
                shot[9] = 4. * std::f32::consts::SQRT_2;
                shot[10..13].copy_from_slice(&[1., 1., 1.]);
                shot[14] = 1.;
            }
            let mut input = [0.; fx::INPUT_LEN];
            batch(&mut input, 0, 0, 2, 2);
            batch(&mut input, 1, 42, 1, 1);
            for (case, [x, y, z, size], covered) in [
                ("behind eye", [0., 0., 0.6, 1.7], false),
                ("off screen", [3., 0., -1., 1.7], false),
                ("same tile", [0.47, 0., -10., 0.04], false),
                ("empty corner", [0.9, -0.9, -10., 0.1], false),
                ("near fade", [0., 0., -1., 0.2], !swbf2),
                ("crossing", [0.5, 0.5, -10., 0.1], true),
            ] {
                data[..3].copy_from_slice(&[x, y, z + 3.]);
                data[6] = 1.;
                data[7] = size;
                frame.publish(&input, &data);
                frame.order.sort_view([0., 0., 1.], -3., &clip, pixel_angle);
                let (sprites, front) = frame.order.split();
                let draws: Vec<_> = sprites.iter().chain(front).map(|r| r.draw).collect();
                assert_eq!(
                    draws,
                    if covered { [1, 0, 0] } else { [0, 0, 1] },
                    "{case}, swbf2={swbf2}, enhanced={enhanced}"
                );
                assert_eq!(front.len(), usize::from(enhanced && !covered));
            }
        }
    }
}

#[test]
fn an_alpha_core_crosses_only_the_materials_needed_to_clear_smoke() {
    let mut frame = Frame::new(false, &[]);
    let mut data = [[0.; 21]; 4];
    // Bolt, nearer fire, farther smoke, another flash.
    for (i, z) in [-20., -10., -30., -9.].into_iter().enumerate() {
        frame.register(i as u32, recipe(i == 0, i == 1 || i == 3));
        data[i][2] = z;
        data[i][6] = 1.;
        data[i][7] = 0.1;
    }
    for (x, order, expected) in [
        // Sharing a tile cannot flip the core above the fire.
        (1., [0, 1, 2, 3], [0, 1, 2, 3]),
        // A real crossing must clear the smoke, but stop before the last flash.
        (0., [0, 1, 2, 3], [1, 2, 0, 3]),
        // With smoke first, the core need not cross either flash.
        (0., [0, 2, 1, 3], [2, 0, 1, 3]),
        (0., [1, 2, 0, 3], [2, 0, 1, 3]),
    ] {
        let mut input = [0.; fx::INPUT_LEN];
        for (i, key) in order.into_iter().enumerate() {
            batch(&mut input, i, i * 21, 1, key);
        }
        data[2][0] = x;
        frame.publish(&input, data.as_flattened());
        frame
            .order
            .sort_view([0., 0., 1.], 0., &perspective(0.), 0.);
        assert_eq!(submitted(&frame, &frame.order), expected.map(|d| (d, 0)));
    }
}

// Walk the actual material ranges, including the no-crossing fallback.
fn submitted(frame: &Frame, order: &Order) -> Vec<(u16, u16)> {
    let mut result = Vec::new();
    for draw in &frame.draws {
        if order.includes(draw.record) {
            for row in order.for_draw(draw.record) {
                result.push((row.draw, row.index));
            }
        } else {
            for i in 0..draw.instances.len() {
                result.push((draw.record as u16, i as u16));
            }
        }
    }
    result
}

#[test]
fn passing_bolts_never_change_the_order_of_other_particles() {
    for swbf2 in [false, true] {
        let mut frame = Frame::new(swbf2, &[0.; 256]);
        let mut input = [0.; fx::INPUT_LEN];
        input[fx::IN_OWNERS] = 1.;
        input[fx::OWNER_AT + 2] = 1.;
        // First use differs from packet order. The flash precedes the
        // nearer puff, which itself precedes a farther puff and a decal.
        let mut data = vec![0.; 12];
        for (i, (order, depths)) in [
            (4, &[-4., -8., -3.][..]), // smoke and a ground effect
            (2, &[-2., -9.][..]),      // fire
            (6, &[-7., -3.][..]),      // analytic smoke
            (5, &[-6., -1.][..]),      // another flash material
            (1, &[-5.][..]),           // glow
            (3, &[-5.][..]),           // core
        ]
        .into_iter()
        .enumerate()
        {
            let mut material = recipe(i >= 4, matches!(i, 1 | 3 | 4) || (i == 5 && swbf2));
            material.analytic = i == 2;
            frame.register(i as u32, material);
            batch(&mut input, i, data.len(), depths.len(), order);
            for (j, &z) in depths.iter().enumerate() {
                let mut row = [0.; 21];
                row[2] = z;
                row[7] = 0.2;
                if i == 0 && j == 2 {
                    row[10] = 2.;
                }
                data.extend_from_slice(&row[..if i == 2 { 18 } else { 21 }]);
            }
        }
        input[fx::IN_DRAWS] = 4.;
        frame.publish(&input, &data);
        let baseline = submitted(&frame, &frame.order);
        assert_eq!(baseline.len(), 9);
        let mut mirror = Order::new(&[], 11);
        input[fx::IN_DRAWS] = 6.;
        for (x, z) in [(6., -5.), (0., -5.), (0., -9.), (0., -1.), (6., -5.)] {
            let at = data.len() - 42;
            for strip in data[at..].as_chunks_mut::<21>().0 {
                strip[0] = x;
                strip[2] = z;
            }
            frame.publish(&input, &data);
            frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
            frame.pack_sorted();
            mirror.copy_frame(&frame.order);
            // Look back from the other side, keeping smoke in front of both eyes.
            mirror.sort_view([0., 0., -1.], -20., &orthographic(), 0.);
            for view in [&frame.order, &mirror] {
                let mut rows = submitted(&frame, view);
                assert_eq!(view.includes(0), x == 0.);
                if x == 0. {
                    assert_eq!(rows, sequence(view));
                    assert!(rows.windows(2).any(|w| w == [(4, 0), (5, 0)]));
                }
                rows.retain(|&(draw, _)| draw < 4);
                assert_eq!(rows, baseline);
            }
        }
    }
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
            assert_eq!(frame.sprites[2].position[2], -5.); // original publication

            // The near puff was born first. Both shots must precede it,
            // even though one is in front of the second puff.
            assert_eq!(
                sequence(&frame.order),
                [(1, 0), (1, 1), (2, 0), (2, 1), (0, 0), (0, 1)]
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
    assert_eq!(frame.sprites[frame.tracers.start as usize].position[0], -4.);
    assert_eq!(frame.order.split().1[0].index, 0);
    data[0] = -1.; // same births, cloud now at -3
    frame.publish(&input, &data);
    frame.pack([1., 0., 0.]);
    assert_eq!(sequence(&frame.order), [(1, 0), (1, 1), (0, 0)]);
    assert!(frame.order.split().1.is_empty());
    input[fx::IN_DRAWS] = 1.;
    frame.publish(&input, &data);
    frame.pack([1., 0., 0.]);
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
        .zip([-7., -1., -4., -9., -2., -6., -5., -8.])
    {
        row[2] = z;
    }
    frame.publish(&input, data.as_flattened());
    frame.pack([0., 0., 1.]);
    assert_eq!(runs(&frame.order), [1, 1, 1, 5]);
    let depths: Vec<_> = frame.sprites.iter().map(|s| s.position[2]).collect();
    assert_eq!(depths, [-7., -1., -4., -9., -2., -6., -5., -8.]);
    assert_eq!(frame.counts(), [8, 0]);
    assert!(frame.order.includes(2)); // flash retains its place before smoke

    // All smoke now clears the bolt. Both views use the same original slots.
    data[6][0] = 1.;
    frame.publish(&input, data.as_flattened());
    frame.pack([0., 0., 1.]);
    frame.order.sort([1., 0., 0.]);
    assert_eq!(runs(&frame.order), [1, 6, 1]);
    // A third view has no crossing at all. Its fallback draw must see
    // the birth order, even after the first view has been packed.
    frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
    assert!(!frame.order.includes(0));
    let original = frame
        .draws
        .iter()
        .find(|d| d.record == 0)
        .unwrap()
        .instances
        .clone();
    for (i, slot) in original.enumerate() {
        assert_eq!(frame.sprites[slot as usize].position[2], data[i][2]);
    }
    for row in &mut data[..6] {
        row[10] = 2.; // flat shadows only
    }
    frame.publish(&input, data.as_flattened());
    frame.pack([0., 0., 1.]);
    assert!(!frame.order.includes(1));
}

#[test]
fn a_bolt_preserves_dust_flash_smoke_order_and_additive_alone_does_not_group() {
    let mut frame = Frame::new(false, &[0.; 256]);
    frame.register(0, recipe(false, false));
    frame.register(
        1,
        Recipe {
            analytic: true,
            ..recipe(false, true)
        },
    );
    frame.register(2, recipe(false, false));
    frame.register(3, recipe(true, true));
    let mut input = [0.; fx::INPUT_LEN];
    input[fx::IN_OWNERS] = 1.;
    input[fx::OWNER_AT + 2] = 1.;
    batch(&mut input, 0, 12, 1, 1);
    batch(&mut input, 1, 33, 1, 2);
    batch(&mut input, 2, 51, 1, 3);
    batch(&mut input, 3, 72, 1, 4);
    let mut data = [0.; 93];
    data[14] = -4.;
    data[35] = -5.;
    data[53] = -6.;
    for z in [-2., -9.] {
        data[74] = z;
        frame.publish(&input, &data);
        frame.pack([0., 0., 1.]);
        assert_eq!(frame.order.for_draw(0).last().unwrap().draw, 0);
        let expected = [(0, 0), (1, 0), (2, 0)];
        let start = usize::from(z < -6.);
        assert_eq!(&sequence(&frame.order)[start..start + 3], &expected);
    }
    // The shot is visible, between the flash and smoke in depth, but on
    // the other side of the screen. A later flat shockwave stays later.
    data[72] = 6.;
    for (z, expected) in [(-5.5, [0, 1, 2, 3]), (-9., [1, 2, 3, 0])] {
        data[74] = z;
        frame.publish(&input, &data);
        frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
        assert!(sequence(&frame.order).is_empty());
        assert_eq!(
            frame.draws.iter().map(|d| d.record).collect::<Vec<_>>(),
            expected
        );
        data[12 + 10] = 2.;
        input[fx::DRAW_AT + fx::DRAW_KEY + 5] = 5.;
    }
    frame.register(0, recipe(false, true));
    frame.register(2, recipe(false, true));
    frame.publish(&input, &data);
    frame.pack([0., 0., 1.]);
    assert!(sequence(&frame.order).is_empty());
}

#[test]
fn only_airborne_analytic_tracks_can_occlude_a_bolt() {
    let mut tracks = [0.; 512];
    tracks[4] = 2.; // ground decal, even though row[13] is zero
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
    batch(&mut input, 0, 12, 2, 1);
    batch(&mut input, 1, 48, 1, 2);
    let mut data = [0.; 63];
    data[14] = -1.;
    data[32] = -2.;
    data[50] = -3.;
    frame.publish(&input, &data);
    frame.pack([0., 0., 1.]);
    assert!(!frame.order.includes(1));
    data[30 + 17] = 1.; // second row now uses the smoke track
    frame.publish(&input, &data);
    frame.pack([0., 0., 1.]);
    assert_eq!(sequence(&frame.order), [(0, 0), (1, 0), (0, 1)]);
    data[30 + 13] = 4.; // sky layer
    frame.publish(&input, &data);
    frame.pack([0., 0., 1.]);
    assert!(!frame.order.includes(1));
}

#[test]
fn sniper_bolts_and_lines_cross_smoke_without_moving_vapour_or_sparks() {
    let mut frame = Frame::new(true, &[]);
    frame.register(0, recipe(false, false));
    frame.register_sniper(1);
    frame.register_tracers(2);
    let mut input = [0.; fx::INPUT_LEN];
    batch(&mut input, 0, 0, 1, 1);
    batch(&mut input, 1, 21, 5, 2);
    batch(&mut input, 2, 112, 1, 3);
    let mut data = [0.; 127];
    data[2] = -5.;
    data[114] = -4.;
    let (rows, _) = data[21..111].as_chunks_mut::<18>();
    for (row, (z, kind, fade)) in rows.iter_mut().zip([
        (-8., 2., 0.5), // head
        (-8., 0., 0.5), // line
        (-8., 1., 0.5), // vapour
        (-3., 2., 1.2), // near head
        (-8., 2., 0.),  // spark
    ]) {
        row[2] = z;
        row[12] = kind;
        row[15] = fade;
    }
    // With and without the separate Enhanced blaster batch.
    for count in [3., 2.] {
        input[fx::IN_DRAWS] = count;
        frame.publish(&input, &data);
        frame.pack([0., 0., 1.]);
        assert!(frame.order.includes_sniper());
        assert_eq!(sequence(&frame.order), [(1, 0), (1, 1), (0, 0)]);
        let front = frame.order.split().1;
        assert_eq!(front.len(), if count == 3. { 4 } else { 3 });
        // GL keeps separate transparent entries for the two front materials.
        assert_eq!(frame.order.for_draw(0).len(), 3);
        assert_eq!(frame.order.for_draw(1).len(), 3);
        assert_eq!(frame.order.for_draw(2).len(), usize::from(count == 3.));
        assert_eq!(
            front[..3].iter().map(|r| r.slot).collect::<Vec<_>>(),
            [2, 3, 4]
        );
        frame.order.sort([0., 0., -1.]);
        assert_eq!(sequence(&frame.order)[0], (1, 3));
        assert_eq!(
            frame
                .order
                .split()
                .1
                .iter()
                .map(|r| r.slot)
                .collect::<Vec<_>>(),
            [0, 1, 2, 4]
        );
    }
    for row in data[21..111].as_chunks_mut::<18>().0 {
        row[12] = 1.;
    }
    frame.publish(&input, &data);
    frame.pack([0., 0., 1.]);
    assert!(!frame.order.includes_sniper());
}

#[test]
fn offscreen_bolts_do_not_split_smoke_but_remain_available_to_another_view() {
    let mut frame = Frame::new(true, &[]);
    frame.register(0, recipe(false, false));
    frame.register(1, recipe(true, true));
    let mut input = [0.; fx::INPUT_LEN];
    batch(&mut input, 0, 0, 3, 1);
    batch(&mut input, 1, 63, 2, 2);
    let mut data = [[0.; 21]; 5];
    for (row, z) in data.iter_mut().zip([-6., -4., -2., -3., -5.]) {
        row[2] = z;
    }
    data[3][0] = 20.;
    data[4][0] = 20.;
    let clip = orthographic();
    frame.publish(&input, data.as_flattened());
    frame.order.sort_view([0., 0., 1.], 0., &clip, 0.);
    assert!(!frame.order.includes(0));
    let mut eye = Order::new(&[], 5);
    eye.copy_frame(&frame.order);
    eye.sort([0., 0., 1.]);
    assert_eq!(sequence(&eye), [(0, 0), (1, 1), (0, 1), (1, 0), (0, 2)]);
    // A head beyond the plane can still have an in-view tail.
    data[4][7] = 0.01;
    data[4][9] = 20.;
    data[4][10] = 1.;
    data[4][11] = 1.;
    frame.publish(&input, data.as_flattened());
    frame.order.sort_view([0., 0., 1.], 0., &clip, 0.);
    assert_eq!(sequence(&frame.order), [(0, 0), (1, 1), (0, 1), (0, 2)]);
}

#[test]
fn a_crossing_in_one_cloud_keeps_other_puffs_flash_and_decal_in_order() {
    let mut frame = Frame::new(false, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = [[0.; 21]; 7];
    // The flash and differently coloured puffs on the left straddle the
    // shot's depth. Only the cloud on the right intersects the shot.
    for (i, (count, start)) in [(1, 0), (4, 1), (1, 5), (1, 6)].into_iter().enumerate() {
        frame.register(i as u32, recipe(i == 3, i == 0 || i == 3));
        batch(&mut input, i, start * 21, count, i);
    }
    for (i, (x, z)) in [
        (-5., -5.),
        (-5., -4.),
        (-5., -6.),
        (5., -4.),
        (5., -6.),
        (-5., -2.),
        (5., -5.5),
    ]
    .into_iter()
    .enumerate()
    {
        data[i][0] = x;
        data[i][2] = z;
        data[i][7] = 0.5;
    }
    data[5][10] = 2.;
    frame.publish(&input, data.as_flattened());
    frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
    assert_eq!(
        sequence(&frame.order),
        [(0, 0), (1, 0), (1, 1), (3, 0), (1, 2), (1, 3), (2, 0)]
    );
}

#[test]
fn a_bolt_in_front_of_all_smoke_does_not_raise_a_flash_above_it() {
    let mut frame = Frame::new(false, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = [[0.; 21]; 3];
    for (i, z) in [-5., -6., -5.5].into_iter().enumerate() {
        frame.register(i as u32, recipe(i == 2, i != 1));
        batch(&mut input, i, 21 * i, 1, i);
        data[i][2] = z;
        data[i][7] = 0.5;
    }
    frame.publish(&input, data.as_flattened());
    frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
    assert_eq!(sequence(&frame.order), [(0, 0), (1, 0), (2, 0)]);
}

#[test]
fn a_crossing_keeps_nearer_flashes_and_overlapping_puffs_above_the_cloud() {
    for flash in [true, false] {
        let mut frame = Frame::new(false, &[]);
        let mut input = [0.; fx::INPUT_LEN];
        let mut data = [[0.; 21]; 4];
        let puffs = if flash { 2 } else { 3 };
        frame.register(0, recipe(false, false));
        batch(&mut input, 0, 0, puffs, 0);
        if flash {
            frame.register(1, recipe(false, true));
            batch(&mut input, 1, 42, 1, 1);
        }
        let bolt = if flash { 2 } else { 1 };
        frame.register(bolt, recipe(true, true));
        batch(&mut input, bolt as usize, 63, 1, 2);
        for (row, z) in data.iter_mut().zip([-6., -4., -3., -5.]) {
            row[0] = 5.;
            row[2] = z;
            row[7] = 0.5;
        }
        data[3][7] = 0.05;
        if !flash {
            // This puff overlaps the near cloud but misses the bolt itself.
            data[1][7] = 2.;
            data[2][0] = 2.8;
            data[2][7] = 0.2;
        }
        frame.publish(&input, data.as_flattened());
        frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
        let near = if flash { (1, 0) } else { (0, 2) };
        assert_eq!(
            sequence(&frame.order),
            [(0, 0), (bolt as u16, 0), (0, 1), near]
        );
    }
}

#[test]
fn a_long_glow_crossing_keeps_its_short_core_in_the_same_layer() {
    let mut frame = Frame::new(false, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = [[0.; 21]; 3];
    for i in 0..3 {
        frame.register(i as u32, recipe(i != 0, i == 1));
        batch(&mut input, i, i * 21, 1, i);
    }
    data[0][2] = -4.;
    data[0][7] = 0.2;
    for (row, length) in data[1..].iter_mut().zip([5., 1.]) {
        row[0] = 5.;
        row[2] = -8.;
        row[7] = 0.05;
        row[9] = length;
        row[10] = 1.;
        row[11] = 1.;
    }
    let mut clip = [0.; 16];
    clip[0] = 1.;
    clip[5] = 1.;
    clip[11] = -1.; // perspective divide by distance
    frame.publish(&input, data.as_flattened());
    frame.order.sort_view([0., 0., 1.], 0., &clip, 0.);
    assert_eq!(sequence(&frame.order), [(1, 0), (2, 0), (0, 0)]);
}

#[test]
fn analytic_size_keys_and_emitter_scale_expand_coverage_as_smoke_grows() {
    let mut tracks = [0.; 256];
    tracks[1] = 1.;
    tracks[80] = 2.;
    tracks[81] = 2.;
    tracks[84] = 0.75;
    let mut frame = Frame::new(true, &tracks);
    frame.register(
        0,
        Recipe {
            analytic: true,
            ..recipe(false, false)
        },
    );
    frame.register(1, recipe(true, true));
    let mut input = [0.; fx::INPUT_LEN];
    input[fx::IN_OWNERS] = 1.;
    input[fx::OWNER_AT + 2] = 1.;
    batch(&mut input, 0, 12, 1, 1);
    batch(&mut input, 1, 30, 1, 2);
    let mut data = [0.; 51];
    data[9] = 2.;
    data[12] = 1.75; // inside the grown half-size of 1.9
    data[14] = -4.;
    data[22] = 0.2;
    data[32] = -6.;
    for age in [0., 2.] {
        data[8] = age;
        frame.publish(&input, &data);
        frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
        assert_eq!(frame.order.includes(1), age > 0.);
    }
}

fn check_sprite_ranges(frame: &Frame, view: &Order) {
    for run in view.split().0.chunk_by(|a, b| a.draw == b.draw) {
        let base = frame
            .draws
            .iter()
            .find(|d| d.record == run[0].draw as usize)
            .unwrap()
            .instances
            .start as usize;
        let mut slots = ranges(run).flatten();
        for r in run {
            let actual = frame.sprites[base + slots.next().unwrap() as usize].position;
            assert_eq!(actual, frame.sprites[base + r.index as usize].position);
        }
        assert_eq!(slots.next(), None);
    }
}

#[test]
fn sparse_crossings_keep_runs_local_in_two_views() {
    const CLOUDS: usize = 1000;
    const SHOTS: usize = 40;
    const N: usize = CLOUDS + 2 * SHOTS;
    let mut frame = Frame::new(true, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    for i in 0..10 {
        frame.register(i as u32, recipe(i >= 8, i >= 8));
        let (at, count) = if i < 8 {
            (125 * i, 125)
        } else {
            (CLOUDS + (i - 8) * SHOTS, SHOTS)
        };
        batch(&mut input, i, 21 * at, count, i);
    }
    let mut data = vec![[0.; 21]; N];
    for (i, row) in data[..CLOUDS].iter_mut().enumerate() {
        row[0] = -7. + (i * 31 % 97) as f32 * 0.07;
        row[1] = -4. + (i * 13 % 89) as f32 * 0.09;
        row[2] = -32. + (i * 53 % 113) as f32 * 0.14;
        row[7] = 0.24;
    }
    let mut eye = Order::new(&[], N);
    let mut rotated = orthographic();
    rotated[0] *= 0.998;
    rotated[8] = 0.0063;
    rotated[12] = 24. * rotated[8];
    rotated[2] = -0.00063;
    rotated[10] *= 0.998;
    for hits in [0, 4] {
        for (k, row) in data[CLOUDS..].iter_mut().enumerate() {
            let i = k % SHOTS;
            if i < hits {
                row[0] = -6. + (i % 3) as f32 * 2.2;
                row[1] = -3.5 + i as f32 * 0.93;
            } else {
                row[0] = 5. + (i % 6) as f32 * 0.5;
                row[1] = -4. + (i * 7 % 17) as f32 * 0.5;
            }
            row[2] = -31. + i as f32 * 0.37;
            row[7] = if k < SHOTS { 0.09 } else { 0.04 };
        }
        let mut render = || {
            frame.publish(&input, data.as_flattened());
            frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
            frame.pack_sorted();
            eye.copy_frame(&frame.order);
            eye.sort_view([-0.063, 0., 0.998], 0., &rotated, 0.);
        };
        render();
        let (_, allocations) = bfe_test_alloc::measure_thread(render);
        assert_eq!(allocations, 0);
        assert_eq!(frame.counts(), [N, 0]);
        if hits == 0 {
            assert_eq!(frame.draws.len(), 10);
            assert!(frame.order.split().0.is_empty() && eye.split().0.is_empty());
            assert_eq!(frame.sprites.len(), N);
            continue;
        }
        assert_ne!(sequence(&frame.order), sequence(&eye));
        for view in [&frame.order, &eye] {
            let rows = view.split().0;
            assert_eq!(rows.len(), N);
            let groups = rows.chunk_by(|a, b| a.draw == b.draw).count();
            let draws = runs(view).len();
            eprintln!("four crossings: {groups} material runs, {draws} wgpu ranges");
            assert!((11..=30).contains(&groups));
            assert!(draws <= 30);
            check_sprite_ranges(&frame, view);
        }
    }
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
        // In this worst case every row has a separate run. Only the
        // first run of each packed material starts an OpenGL upload.
        eye.copy_frame(&frame.order);
        frame.order.pack(|_, _| true);
        let mut uploads = [0; 2];
        for run in frame.order.split().0.chunk_by(|a, b| a.draw == b.draw) {
            uploads[run[0].draw as usize] += usize::from(run[0].slot == 0);
        }
        assert_eq!(uploads, [1, 1]);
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

// Dense fixture shared by the draw budget regression and the optional
// CPU benchmark. Each of 60 overlapping blasts emits eight instances of
// each of eight smoke and fire materials. Forty bolts have two strips each.
fn dense_scene(iterations: usize) {
    const BLASTS: usize = 60;
    const MATERIALS: usize = 8;
    const PER_BATCH: usize = BLASTS * 8;
    const SHOTS: usize = 40;
    const SPRITES: usize = MATERIALS * PER_BATCH;
    const N: usize = SPRITES + 2 * SHOTS;
    let mut frame = Frame::new(true, &[]);
    let mut input = [0.; fx::INPUT_LEN];
    let mut data = vec![[0.; 21]; N];
    for i in 0..MATERIALS {
        frame.register(i as u32, recipe(false, i % 3 == 0));
        batch(&mut input, i, i * PER_BATCH * 21, PER_BATCH, i);
    }
    for (i, row) in data[..SPRITES].iter_mut().enumerate() {
        let origin = i / 8 % BLASTS;
        row[0] = (origin % 10) as f32 - 4.5 + (i % 7) as f32 * 0.08;
        row[1] = (origin / 10) as f32 - 2.5 + (i % 5) as f32 * 0.09;
        row[2] = -32. + (i * 53 % 113) as f32 * 0.16;
        row[7] = 1.2;
    }
    for layer in 0..2 {
        let start = SPRITES + layer * SHOTS;
        frame.register((MATERIALS + layer) as u32, recipe(true, true));
        batch(
            &mut input,
            MATERIALS + layer,
            start * 21,
            SHOTS,
            MATERIALS + layer,
        );
        for (i, row) in data[start..start + SHOTS].iter_mut().enumerate() {
            row[0] = (i % 8) as f32 - 3.5;
            row[1] = (i / 8) as f32 - 2.;
            row[2] = -34. + i as f32 * 0.6;
            row[7] = if layer == 0 { 0.12 } else { 0.04 };
        }
    }
    let mut eye = Order::new(&[], N);
    let mut rotated = orthographic();
    rotated[0] *= 0.98;
    rotated[8] = 0.02;
    rotated[12] = 23. * rotated[8];
    rotated[2] = -0.002;
    rotated[10] *= 0.98;
    let mut render = || {
        frame.publish(&input, data.as_flattened());
        frame.order.sort_view([0., 0., 1.], 0., &orthographic(), 0.);
        frame.pack_sorted();
        eye.copy_frame(&frame.order);
        eye.sort_view([-0.2, 0., 0.98], 0., &rotated, 0.);
    };
    render();
    let start = std::time::Instant::now();
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        for _ in 0..iterations {
            render();
        }
    });
    let elapsed = start.elapsed();
    assert_eq!(allocations, 0);
    eprintln!(
        "{iterations} dense publications, main view packs and secondary view sorts in {elapsed:?}"
    );
    for view in [&frame.order, &eye] {
        let rows = view.split().0;
        assert_eq!(rows.len(), N);
        let groups = rows.chunk_by(|a, b| a.draw == b.draw).count();
        let draws = runs(view).len();
        eprintln!("60 blasts, 40 paired bolts: {groups} material runs, {draws} wgpu ranges");
        // At worst each shot splits one original run and adds two strips.
        assert!(groups <= MATERIALS + 3 * SHOTS);
        assert!(draws <= MATERIALS + 3 * SHOTS);
        check_sprite_ranges(&frame, view);
        let mut sprites = rows.iter().filter(|r| (r.draw as usize) < MATERIALS);
        for i in 0..SPRITES {
            let row = sprites.next().unwrap();
            assert_eq!(
                (row.draw as usize, row.index as usize),
                (i / PER_BATCH, i % PER_BATCH)
            );
            assert_eq!(row.slot, u32::from(row.index));
        }
        assert!(sprites.next().is_none());
    }
    assert!(frame.sprites.len() <= N + 2 * SHOTS);
}

#[test]
fn dense_crossings_split_only_the_runs_that_receive_bolts() {
    dense_scene(1);
}

#[test]
#[ignore = "CPU particle preparation benchmark, use --release --nocapture"]
fn benchmark_dense_bolt_order() {
    dense_scene(500);
}
