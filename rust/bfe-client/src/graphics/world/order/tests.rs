//! Compare the submitted ranges and source order. These tests also run on
//! machines without a graphics adapter.
use super::list::{Draw, Effect, Key, List, Tie};
use bfe_render::{effects as fx, instances};

fn camera() -> [f32; 244] {
    let mut camera = [0.; 244];
    for i in [0, 5, 10, 15] {
        camera[i] = 1.;
        camera[16 + i] = 1.;
    }
    camera
}

fn mesh(slot: u32) -> Draw {
    Draw::Mesh {
        bank: 1,
        phase: 2,
        mesh: 1,
        slot,
    }
}

fn collect(list: &mut List) -> Vec<Draw> {
    list.sort();
    let mut runs = list.runs();
    std::iter::from_fn(|| runs.next(|_| false).map(|(draw, _)| draw)).collect()
}

#[test]
fn oblique_eyes_reorder_both_blend_modes_around_live_geometry_without_republication() {
    let mut list = List::default();
    let mut view = camera();
    let mut row = [0.; fx::DRAW_STRIDE];
    row[fx::DRAW_KEY + 2] = -1.;
    let glow = Effect::new(&row, 3);
    let panel = Key::at([1., 0., 0.], 7);
    for x in [0.01, -0.01, 0.01] {
        view[16 + 2] = x;
        view[236] = -x;
        list.begin(&view, false);
        list.push(panel, Tie::Placed(7), mesh(4));
        list.effect(glow, Draw::Model(1));
        list.push(Key::at([0.; 3], 9), Tie::Actor(2), Draw::Model(2));
        let order = collect(&mut list);
        if x > 0. {
            assert_eq!(order, [mesh(4), Draw::Model(2), Draw::Model(1)]);
        } else {
            assert_eq!(order, [Draw::Model(1), Draw::Model(2), mesh(4)]);
        }
    }
}

#[test]
fn world_and_far_depth_use_their_respective_projection_conventions() {
    let mut view = camera();
    // Oblique projection with clip Z = z and W = 1 + x. The two centers
    // exchange order only after projection onto the distant image.
    view[3] = 1.;
    let mut list = List::default();
    for far in [false, true] {
        list.begin(&view, far);
        for (slot, p) in [[3., 0., 0.8], [0., 0., 0.4], [-1., 0., 0.]]
            .into_iter()
            .enumerate()
        {
            list.push(
                Key::at(p, slot),
                Tie::Actor(slot as u32),
                Draw::Model(slot as u32),
            );
        }
        let order = collect(&mut list);
        let expected = if far { [1, 0, 2] } else { [0, 1, 2] };
        assert_eq!(order, expected.map(Draw::Model));
    }
}

#[test]
fn group_then_render_then_reverse_depth_then_id_then_source_order() {
    let mut list = List::default();
    list.begin(&camera(), false);
    let mut actor = [0.; instances::REC_STRIDE];
    let mut push = |group: f64, render: f64, z: f64, id: f64, tie: Tie, slot: u32| {
        actor[instances::REC_BLEND + 1..].copy_from_slice(&[group, render, id]);
        let key = Key::instance(&actor, [0., 0., z]);
        list.push(key, tie, Draw::Model(slot));
    };
    for (slot, tie) in [
        (7, Tie::Actor(3)),
        (6, Tie::Actor(1)),
        (5, Tie::Placed(7)),
        (4, Tie::Effect(9)),
        (3, Tie::Bucket(0)),
    ] {
        push(0., 0., 0., 3., tie, slot);
    }
    push(0., 0., 0., 2., Tie::Actor(1), 2);
    push(0., 0., 9., 12., Tie::Actor(2), 1);
    push(0., -1., -99., 1., Tie::Actor(3), 0);
    push(1., -1., 99., 1., Tie::Actor(4), 9);
    push(0., 1., 99., 1., Tie::Actor(5), 8);
    assert_eq!(
        collect(&mut list),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map(Draw::Model)
    );
}

#[test]
fn only_adjacent_ascending_single_pass_placements_share_the_original_instance_range() {
    let mut list = List::default();
    list.begin(&camera(), false);
    let sequence = [mesh(1), mesh(2), Draw::Model(0), mesh(3), mesh(5), mesh(4)];
    for (index, draw) in sequence.into_iter().enumerate() {
        list.push(Key::view(index), Tie::Bucket(0), draw);
    }
    list.sort();
    let mut runs = list.runs();
    assert_eq!(runs.next(|_| true), Some((mesh(1), 1..3)));
    assert_eq!(runs.next(|_| true), Some((Draw::Model(0), 0..1)));
    for slot in [3, 5, 4] {
        assert_eq!(runs.next(|_| true), Some((mesh(slot), slot..slot + 1)));
    }
    assert!(runs.next(|_| true).is_none());
    assert_eq!(collect(&mut list), sequence);
}

#[test]
fn moving_shields_and_order_five_beams_interleave_with_authored_actor_layers() {
    let mut list = List::default();
    list.begin(&camera(), false);
    let mut words = [0.; fx::DRAW_STRIDE];
    for (ordinal, render, z, draw) in [
        (0, 5., 20., Draw::Shaft),
        (1, 4., 0.1, Draw::Model(1)),
        (2, 3., -9., Draw::Model(2)),
    ] {
        words[fx::DRAW_KEY + 1] = render;
        words[fx::DRAW_KEY + 4] = z;
        list.effect(Effect::new(&words, ordinal), draw);
    }
    list.shell([0., 0., 0.2], 0, true);
    list.shell([0., 0., 0.2], 1, false);
    list.shell([0., 0., 0.2], 0, false);
    assert_eq!(
        collect(&mut list),
        [
            Draw::Model(2),
            Draw::Shell {
                slot: 0,
                aura: false
            },
            Draw::Shell {
                slot: 1,
                aura: false
            },
            Draw::Shell {
                slot: 0,
                aura: true
            },
            Draw::Model(1),
            Draw::Shaft,
        ]
    );
}

#[test]
fn warmed_per_eye_gather_sort_and_coalesce_allocate_nothing() {
    let mut list = List::default();
    let mut cycle = |x: f32| {
        let mut view = camera();
        view[18] = x;
        list.begin(&view, false);
        for i in 0..4096 {
            let pos = [f64::from((i * 101) % 91), 0., f64::from(i % 37)];
            list.push(Key::at(pos, i as usize), Tie::Placed(i), mesh(i));
        }
        list.sort();
        let mut runs = list.runs();
        let mut count = 0;
        while let Some((_, range)) = runs.next(|_| true) {
            count += range.len();
        }
        count
    };
    assert_eq!(cycle(1.), 4096);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        for x in [-1., 1., -1., 1.] {
            assert_eq!(cycle(x), 4096);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn tied_effect_keys_and_nonfinite_inputs_stay_in_source_order_after_an_in_place_sort() {
    let mut list = List::default();
    list.begin(&camera(), false);
    let mut row = [0.; fx::DRAW_STRIDE];
    row[fx::DRAW_KEY] = f64::NAN;
    row[fx::DRAW_KEY + 4] = f64::INFINITY;
    for slot in 0..160 {
        // Force equal keys and equal source ordinals while alternating
        // with valid projected depths. The invalid rows should tie at zero.
        if slot % 2 == 0 {
            list.effect(Effect::new(&row, 7), Draw::Model(slot));
        } else {
            list.push(Key::at([0., 0., 1.], 0), Tie::Effect(7), Draw::Model(slot));
        }
    }
    let expected = (1..160)
        .step_by(2)
        .chain((0..160).step_by(2))
        .map(Draw::Model)
        .collect::<Vec<_>>();
    assert_eq!(collect(&mut list), expected);
}
