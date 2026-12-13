use super::{pipelines, publication::Steam, steam::half_size, Batches, Frame};
use crate::online::steam::{VOLUMES, VOLUME_VALUES, WISPS, WISP_SOURCES, WISP_VALUES};
use bfe_environment::layout::squares;
use bfe_render::{effect_layout as layout, effects as fx};

const OWNER: Batches = Batches {
    volume: 41,
    target: 73,
    composite: 42,
    wisps: Some((43, 7)),
};

fn input(rows: &[[f64; 6]]) -> Vec<f64> {
    let mut input = vec![0.; fx::DRAW_AT + fx::DRAW_STRIDE * rows.len()];
    input[fx::IN_DRAWS] = rows.len() as f64;
    for (row, packet) in input[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
        .iter_mut()
        .zip(rows)
    {
        row[..6].copy_from_slice(packet);
    }
    input
}

fn batch(id: u32, count: usize, at: usize) -> [f64; 6] {
    [
        fx::KIND_BATCH as f64,
        id as f64,
        count as f64,
        0.,
        at as f64,
        count as f64,
    ]
}

#[test]
fn rolling_dust_reads_each_clock_after_its_live_prefix() {
    let particle = [2., 3., 4., 1., 0., 0., 1., 2., 0.4, 2., 0.8, 0.1];
    let first = [1.1, 0., 1., 0.];
    let last = [1.3, 1., 0., 0.];
    let data = [
        &particle[..],
        &particle[..],
        &first[..],
        &particle[..],
        &last[..],
    ]
    .concat();
    let rows = input(&[batch(7, 2, 0), batch(8, 1, 0), batch(7, 1, 28)]);
    let mut frame = Frame::default();
    frame.trails(Some(7), &rows, &data);
    assert_eq!(frame.rolling_dust(), 3);
    for (item, expected) in frame.trails.iter().zip([first, first, last]) {
        assert_eq!(item[..12], particle);
        assert_eq!(item[12..], expected);
    }
    let storage = frame.trails.as_ptr();
    frame.trails(None, &rows, &data);
    assert_eq!(frame.rolling_dust(), 0);
    frame.trails(Some(7), &rows, &data[..data.len() - 1]);
    assert_eq!(frame.rolling_dust(), 2);
    assert_eq!(frame.trails.as_ptr(), storage);
}

#[test]
fn rolling_dust_rejects_invalid_packets_without_hiding_a_valid_neighbour() {
    use crate::online::trails::CAPACITY;
    let mut p = [1.; 16];
    let rows = input(&[batch(9, CAPACITY + 1, 0), batch(9, 1, 999), batch(9, 1, 0)]);
    let mut frame = Frame::default();
    frame.trails(Some(9), &rows, &p);
    assert_eq!(frame.rolling_dust(), 1);
    for (i, value) in [
        (7, 0.),
        (8, -1.),
        (10, 0.),
        (12, f32::NAN),
        (14, f32::INFINITY),
    ] {
        p[i] = value;
        frame.trails(Some(9), &rows, &p);
        assert_eq!(frame.rolling_dust(), 0);
        p[i] = 1.;
    }
}

#[test]
fn packets_use_the_native_shapes_and_aligned_uniform_rows() {
    use std::mem::{offset_of, size_of};
    let width = |fields: &[(&str, u32)]| fields.iter().map(|(_, n)| *n as usize).sum::<usize>();
    for (kind, stride, values) in [
        (layout::SQUARE, 6, 10),
        (layout::VOLUME, 10, VOLUME_VALUES),
        (layout::VOLUME_COMPOSITE, 0, 3),
        (layout::WISPS, 4, WISP_VALUES),
    ] {
        let (attributes, params) = layout::PRODUCERS[kind];
        assert_eq!(width(attributes), stride);
        assert_eq!(width(params), values);
    }
    let card = pipelines::CARDS;
    for (stream, stride) in card.iter().zip([16, 8, 40]) {
        let stream = stream.as_ref().unwrap();
        assert_eq!(stream.array_stride, stride);
        let mut end = 0;
        for attr in stream.attributes {
            assert_eq!(attr.offset, end);
            end += attr.format.size();
        }
        assert_eq!(end, stride);
    }
    assert_eq!(offset_of!(Steam, vents), 17 * 16);
    assert_eq!(offset_of!(Steam, sources), 113 * 16);
    assert_eq!(offset_of!(Steam, seeds), 147 * 16);
    assert_eq!(size_of::<Steam>(), 291 * 16);
    assert_eq!(half_size([1, 2]), [1, 1]);
    assert_eq!(half_size([1279, 721]), [640, 361]);
}

#[test]
fn shader_bindings_match_the_half_size_and_scene_passes() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        TypeInner,
    };
    let source = pipelines::SHADER;
    let module = wgsl::parse_str(source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .unwrap();
    for (i, entry) in module.entry_points.iter().enumerate() {
        let mut textures = 0u32;
        let mut uniform = false;
        for (handle, global) in module.global_variables.iter() {
            let Some(binding) = global.binding else {
                continue;
            };
            if info.get_entry_point(i)[handle].is_empty() {
                continue;
            }
            if binding.group == 2 {
                textures |= 1 << binding.binding;
            } else if binding.group == 3 {
                let TypeInner::Struct { span, .. } = &module.types[global.ty].inner else {
                    panic!("expected the steam uniform block");
                };
                assert_eq!(*span as usize, size_of::<Steam>());
                uniform = true;
            }
        }
        let expected = match entry.name.as_str() {
            "haze" => (0b110, false),
            "smoke" => (0b110, true),
            "volume" => (0b011, true),
            "composite" => (0b100, false),
            "wisp" | "vent" => (0, true),
            "square" | "screen" | "drift" | "dust" => (0, false),
            name => panic!("unexpected entry point {name}"),
        };
        assert_eq!((textures, uniform), expected, "{}", entry.name);
    }
}

#[test]
fn fog_and_dust_keep_sorted_planes_authored_fade_and_scaled_axes() {
    let mut frame = Frame::default();
    let mut data = vec![0.; 21]; // unrelated CPU sprite
    let fog = data.len();
    data.extend_from_slice(&[
        1., 2., -13., 8., 4., 5., -6., 9., // far, near
        -0.3, 0.125, 0.7, 0.65, // reduced owner alpha, second turn and alpha
        0.1, 0.5, 0.7, 0.8, 1., 0., 0., 0., 1., 0.,
    ]);
    let dust = data.len();
    data.extend_from_slice(&[
        2., 3., -9., 4., 0., 0.4, 1., 1., 1., 1., 0., -0.35, 0., 1., 0., 0.,
    ]);
    let mut rows = input(&[
        batch(8, 1, 0),
        [fx::KIND_MESH as f64, 14., 1., 0., 0., 1.],
        batch(15, 1, dust),
        batch(14, 2, fog),
    ]);
    let owners = [(14, 9), (15, 3)];
    frame.publish(owners, None, &rows, &data);
    let batches = &frame.batches;
    assert_eq!((batches[0].image, batches[0].count), (9, 2));
    assert_eq!((batches[1].image, batches[1].count), (3, 1));
    assert_eq!(&frame.cards[..12], &data[fog..fog + 12]);
    assert_eq!(batches[1].at, 12 + 4 * 10);
    for values in frame.cards[12..batches[1].at].as_chunks::<10>().0 {
        assert_eq!(values, &data[fog + 12..dust]);
    }
    for values in frame.cards[batches[1].at + 6..].as_chunks::<10>().0 {
        assert_eq!(values, &data[dust + 6..]);
    }

    rows[fx::IN_DRAWS] -= 1.;
    frame.publish(owners, None, &rows, &data);
    assert_eq!(frame.batches[0].count, 0);
    assert_eq!(frame.batches[1].at, 0);
    assert_eq!(&frame.cards[..6], &data[dust..dust + 6]);
    frame.publish(owners, None, &rows, &data[..data.len() - 1]);
    assert!(frame.cards.is_empty());
    frame.publish([], None, &rows, &data);
    assert!(frame.batches.is_empty());
}

#[test]
fn the_draw_limit_applies_to_visible_classes_and_rejects_partial_cards() {
    let id = fx::MAX_DRAWS as u32 + 1;
    let mut frame = Frame::default();
    let mut rows = input(&[batch(id, 1, 0)]);
    let mut data = [1.; 16];
    frame.publish((0..=id).map(|i| (i, 0)), None, &rows, &data);
    assert_eq!(frame.batches.last().unwrap().count, 1);
    assert_eq!(frame.cards.len(), 46);
    for (at, bad) in [(2, 0.), (2, 1.5), (2, 4097.), (3, 1.), (4, f64::MAX)] {
        let original = rows[fx::DRAW_AT + at];
        rows[fx::DRAW_AT + at] = bad;
        frame.publish([(id, 0)], None, &rows, &data);
        assert!(frame.cards.is_empty());
        rows[fx::DRAW_AT + at] = original;
    }
    data[7] = f32::NAN;
    frame.publish([(id, 0)], None, &rows, &data);
    assert!(frame.cards.is_empty());
}

// Mirrors Steam::frame, including different offsets for INTO and BATCH,
// a nonzero initial data offset and the tail before the optional wisp draw.
fn plume(n: usize) -> (Vec<f64>, Vec<f32>) {
    let mut data = vec![f32::NAN; 7];
    let at = data.len();
    for i in 0..n {
        data.extend_from_slice(&[i as f32, -1., -8.]);
    }
    for i in 0..n {
        data.extend_from_slice(if i == 0 { &[0., 1., 0.] } else { &[0., 0., 1.] });
    }
    for i in 0..n {
        data.extend_from_slice(if i == 0 {
            &[6., 5.5, 6.]
        } else {
            &[2.5, 4., 2.5]
        });
    }
    data.extend((0..n).map(|i| f32::from(i != 0)));
    let mut v = [0.; VOLUME_VALUES];
    v[..4].copy_from_slice(&[1.5, 32., 33., 1.]);
    v[32..36].copy_from_slice(&[1., 2., 3., 1.25]);
    v[64..68].copy_from_slice(&[4., 5., 6., 0.7]);
    data.extend_from_slice(&v);
    let composite = data.len();
    data.extend_from_slice(&[32., 33., 1.]);
    let wisps = data.len();
    for i in 0..WISPS {
        data.extend_from_slice(&[(i / 16) as f32, 0.21, 0.39, 0.61]);
    }
    let mut w = [0.; WISP_VALUES];
    w[0] = 1.5;
    w[1..5].copy_from_slice(&[0., -1., -8., 1.]);
    w[37..41].copy_from_slice(&[0., 1., 0., 0.]);
    w[73..137].copy_from_slice(&v[4..68]);
    w[137] = 1.;
    data.extend_from_slice(&w);
    let rows = input(&[
        [
            fx::KIND_INTO as f64,
            41.,
            n as f64,
            at as f64,
            73.,
            32. * 65536. + 33.,
        ],
        batch(42, 1, composite),
        batch(43, WISPS, wisps),
    ]);
    (rows, data)
}

#[test]
fn grate_pipe_last_wake_and_all_wisp_seeds_survive_a_single_publication() {
    let (rows, data) = plume(2);
    let mut frame = Frame::default();
    frame.publish([], Some(OWNER), &rows, &data);
    assert_eq!(frame.volumes, 2);
    assert_eq!(frame.wisps, Some((144, 7)));
    assert_eq!(frame.steam_bytes().unwrap().len(), size_of::<Steam>());
    let steam = frame.steam.as_ref().unwrap();
    assert_eq!(steam.clocks, [1.5, 1., 1.5, 1.]);
    assert_eq!(steam.vents[0].origin_kind, [0., -1., -8., 0.]);
    assert_eq!(steam.vents[0].extent, [6., 5.5, 6., 0.]);
    assert_eq!(steam.vents[1].origin_kind, [1., -1., -8., 1.]);
    assert_eq!(steam.vents[1].direction, [0., 0., 1., 0.]);
    assert_eq!(steam.vents[1].extent, [2.5, 4., 2.5, 0.]);
    assert_eq!(steam.wakes[7], [1., 2., 3., 1.25]);
    assert_eq!(steam.motion[7], [4., 5., 6., 0.7]);
    assert_eq!(steam.wisp_wakes, steam.wakes);
    assert_eq!(steam.wisp_motion, steam.motion);
    assert_eq!(steam.seeds[8][15], [8., 0.21, 0.39, 0.61]);
    assert_eq!(steam.sources[0], [0., -1., -8., 1.]);
    assert_eq!(steam.directions[0], [0., 1., 0., 0.]);

    // No smoke image or a fountain on this map. Steam still composites.
    frame.publish(
        [],
        Some(Batches {
            wisps: None,
            ..OWNER
        }),
        &rows,
        &data,
    );
    assert_eq!(frame.volumes, 2);
    assert!(frame.wisps.is_none());
    assert_eq!(frame.steam_bytes().unwrap().len(), (17 + 2 * 3) * 16);
    frame.publish([], None, &rows, &data);
    assert_eq!(frame.volumes, 0);
    assert!(frame.steam_bytes().is_none());
    assert!(frame.wisps.is_none());
}

#[test]
fn clipped_commands_and_invalid_offsets_never_replay_an_old_layer() {
    let (rows, mut data) = plume(1);
    let mut frame = Frame::default();
    frame.publish([], Some(OWNER), &rows, &data);
    assert_eq!(frame.volumes, 1);
    for (slot, value) in [
        (fx::IN_DRAWS, 1.),
        (fx::DRAW_AT, fx::KIND_BATCH as f64),
        (fx::DRAW_AT + 2, (VOLUMES + 1) as f64),
        (fx::DRAW_AT + 2, 0.5),
        (fx::DRAW_AT + 3, -1.),
        (fx::DRAW_AT + 3, f64::MAX),
        (fx::DRAW_AT + 4, 72.),
        (fx::DRAW_AT + fx::DRAW_STRIDE + 1, 15.),
        (fx::DRAW_AT + fx::DRAW_STRIDE + 3, 1.),
        (fx::DRAW_AT + fx::DRAW_STRIDE + 4, f64::NAN),
    ] {
        let mut bad = rows.clone();
        bad[slot] = value;
        frame.publish([], Some(OWNER), &bad, &data);
        assert_eq!(frame.volumes, 0);
        assert!(frame.wisps.is_none());
    }
    let seed = rows[fx::DRAW_AT + 2 * fx::DRAW_STRIDE + 4] as usize;
    data[seed] = WISP_SOURCES as f32;
    frame.publish([], Some(OWNER), &rows, &data);
    assert_eq!(frame.volumes, 1);
    assert!(frame.wisps.is_none());
    data[seed - 1] = 0.; // disabled composite
    frame.publish([], Some(OWNER), &rows, &data);
    assert_eq!(frame.volumes, 0);
    frame.publish([], Some(OWNER), &[], &[]);
    assert!(frame.wisps.is_none());
}

#[test]
fn a_warm_frame_handles_maximum_visibility_without_allocating() {
    let (initial, small) = plume(1);
    let (mut rows, mut data) = plume(VOLUMES);
    let cards = [(11, 0), (12, 1)];
    for (id, _) in cards {
        let mut row = [0.; fx::DRAW_STRIDE];
        row[..6].copy_from_slice(&batch(id, squares::CAPACITY, data.len()));
        rows.extend_from_slice(&row);
        rows[fx::IN_DRAWS] += 1.;
        data.resize(data.len() + squares::CAPACITY * 6 + 10, 0.25);
    }
    let mut frame = Frame::default();
    frame.publish(cards, Some(OWNER), &initial, &small);
    let (_, calls) = bfe_test_alloc::measure_thread_activity(|| {
        frame.publish([], None, &[], &[]);
        frame.publish(cards, Some(OWNER), &rows, &data);
    });
    assert_eq!(calls, 0);
    assert_eq!(frame.volumes, VOLUMES as u32);
    assert_eq!(frame.cards.len(), 2 * (squares::CAPACITY * 6 + 40));
    assert_eq!(frame.wisps, Some((WISPS as u32, 7)));
}
