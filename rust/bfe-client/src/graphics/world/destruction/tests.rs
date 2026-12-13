use super::*;
use bfe_environment::{solver::Hit, Destruction, Fx};
use three::Vector3;

const HANDLES: Option<[u32; 3]> = Some([3, 5, 3]); // hot and arcs overlap
const BATCH: f64 = fx::KIND_BATCH as f64;
const MESH: f64 = fx::KIND_MESH as f64;

fn packets(draws: &[[f64; 5]]) -> Vec<f64> {
    let mut input = vec![0.; fx::DRAW_AT + fx::DRAW_STRIDE * draws.len()];
    input[fx::IN_DRAWS] = draws.len() as f64;
    for (row, draw) in input[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
        .iter_mut()
        .zip(draws)
    {
        row[..5].copy_from_slice(draw);
        if row[0] == BATCH {
            row[5] = if row[1] == 3. {
                owner::HOT
            } else {
                owner::SMOKE
            } as f64;
        }
    }
    input
}

#[test]
fn electric_blast_keeps_the_live_planes_wind_and_ribbon_topology() {
    let mut phase = Destruction::new(Fx::new(owner::HOT, owner::SMOKE, owner::ARCS), 7);
    phase.blast(&Vector3::new(0., 1., -4.), 1., None, 1., &mut |_, _, _| {
        Some(Hit {
            point: Vector3::new(0., 0., -4.),
            normal: Vector3::new(0., 1., 0.),
        })
    });
    let fx = &mut phase.fx;
    fx.update(0.03, &mut phase.fx_result);
    let (h, s, a) = (&fx.hot, &fx.smoke, &fx.arcs);
    assert!(h.count > 1 && s.count > 1 && a.index > 6);
    let mut data = vec![-1.; 13];
    let hot = data.len();
    for plane in &h.attributes {
        data.extend_from_slice(&plane[..h.count * 4]);
    }
    data.push(fx.time as f32);
    let smoke = data.len();
    for plane in &s.attributes {
        data.extend_from_slice(&plane[..s.count * 4]);
    }
    data.extend_from_slice(&[fx.time as f32, 0.55, 0., 0.32]);
    let arcs = data.len();
    data.extend_from_slice(&a.positions[..a.vertex * 3]);
    data.extend_from_slice(&a.tangents[..a.vertex * 3]);
    data.extend_from_slice(&a.meta[..a.vertex * 4]);
    data.extend(
        a.indices[..a.index]
            .iter()
            .map(|&i| f32::from_bits(i.into())),
    );
    let input = packets(&[
        [BATCH, 3., h.count as f64, 0., hot as f64],
        [BATCH, 5., s.count as f64, 0., smoke as f64],
        [MESH, 3., a.vertex as f64, a.index as f64, arcs as f64],
    ]);
    let mut frame = Frame::default();
    frame.publish(HANDLES, &input, &data);
    let [cloud, flame, arc] = frame.draws;
    assert_eq!(
        frame.counts(),
        [h.count as u32, s.count as u32, a.index as u32 / 3]
    );
    assert_eq!(
        &frame.words[..HEADER],
        &[0.03, 0.55, 0., 0.32, 0.03, 0., 0., 0.]
    );
    assert_eq!(
        (flame.count, cloud.count, arc.count, arc.indices),
        (h.count, s.count, a.vertex, a.index as u32)
    );
    assert_eq!(
        &frame.words[flame.first..cloud.first],
        &data[hot..smoke - 1]
    );
    assert_eq!(&frame.words[cloud.first..arc.first], &data[smoke..arcs - 4]);
    assert_eq!(&frame.words[arc.first..], &data[arcs..]);

    // Only the scorch remains after 25 seconds. It can render on its own.
    fx.update(25., &mut phase.fx_result);
    assert_eq!((fx.hot.count, fx.smoke.count, fx.arcs.live), (0, 1, 0));
    let mut scorch = [0.; SMOKE_WORDS + 4];
    for (dst, plane) in scorch
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&fx.smoke.attributes)
    {
        dst.copy_from_slice(&plane[..4]);
    }
    scorch[SMOKE_WORDS] = fx.time as f32;
    let one = packets(&[[BATCH, 5., 1., 0., 0.]]);
    frame.publish(HANDLES, &one, &scorch);
    assert_eq!(frame.words[0], fx.time as f32);
    assert_eq!(frame.words[HEADER + 12], 2.);
    assert_eq!(frame.draws[Layer::Smoke as usize].count, 1);
    assert_eq!(frame.draws[Layer::Hot as usize], Draw::default());
    assert_eq!(frame.draws[Layer::Arcs as usize], Draw::default());
    fx.update(1., &mut phase.fx_result);
    assert_eq!(fx.smoke.count, 0);
    frame.publish(HANDLES, &packets(&[]), &scorch);
    assert!(frame.words.is_empty());
}

#[test]
fn invalid_foreign_or_uncounted_rows_cannot_reuse_a_previous_frame() {
    let mut frame = Frame::default();
    let mut input = packets(&[
        [fx::KIND_MODEL as f64, 3., 1., 0., 0.],
        [BATCH, 8., 1., 0., 0.],
        [BATCH, 3., 1., 1., 0.],
        [BATCH, 3., 0., 0., 0.],
        [BATCH, 3., 1.5, 0., 0.],
        [BATCH, 5., 1., 0., -1.],
        [BATCH, 3., f64::MAX, 0., 0.],
        [BATCH, 5., 1., 0., f64::NAN],
        [MESH, 5., 4., 6., 0.],
        [MESH, 3., 2., 3., 0.],
        [MESH, 3., 3., 12., 0.],
        [MESH, 3., 4., 7., 0.],
        [MESH, 3., 4., 6., 1.],
        [BATCH, 3., 1., 0., 30.],
        [BATCH, 5., 1., 0., 23.],
        [BATCH, 3., 1., 0., 0.],
    ]);
    let data = [0.; 46];
    input[fx::IN_DRAWS] -= 1.;
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.words.capacity(), 0);
    input[fx::IN_DRAWS] += 1.;
    frame.publish(Some([3, 3, 3]), &input, &data);
    assert!(frame.words.is_empty());
    let mut bad_time = data;
    bad_time[HOT_WORDS] = f32::NAN;
    frame.publish(HANDLES, &input, &bad_time);
    assert!(frame.words.is_empty());
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.words.len(), HEADER + HOT_WORDS);
    frame.publish(None, &input, &data);
    assert!(frame.words.is_empty());
    assert_eq!(frame.draws, [Draw::default(); 3]);
    frame.publish(HANDLES, &input[..input.len() - 1], &data);
    assert!(frame.words.is_empty());
}

#[test]
fn one_birth_reserves_a_full_frame_and_indices_are_clamped_as_bits() {
    let mut frame = Frame::default();
    let mut data = vec![0.; CAPACITY];
    let warm = packets(&[[BATCH, 3., 1., 0., 0.]]);
    frame.publish(HANDLES, &warm, &data);
    let mesh = Fx::new(0, 0, owner::ARCS).arcs;
    let vertices = mesh.positions.len() / 3;
    let indices = mesh.indices.len();
    let index_at = vertices * ARC_WORDS;
    data[index_at] = f32::from_bits(u32::MAX);
    data[index_at + 1] = f32::from_bits(17);
    let smoke = index_at + indices;
    let hot = smoke + SMOKE_WORDS * owner::SMOKE + 4;
    data[hot - 4..hot].copy_from_slice(&[0.5, 1., 2., 3.]);
    data[hot + HOT_WORDS * owner::HOT] = 0.75;
    let input = packets(&[
        [MESH, 3., vertices as f64, indices as f64, 0.],
        [BATCH, 5., owner::SMOKE as f64, 0., smoke as f64],
        [BATCH, 3., owner::HOT as f64, 0., hot as f64],
        [BATCH, 3., 1., 0., 0.],
    ]);
    let (_, calls) = bfe_test_alloc::measure_thread(|| {
        frame.publish(HANDLES, &[], &[]);
        frame.publish(HANDLES, &input, &data);
    });
    assert_eq!(calls, 0);
    assert_eq!(
        frame.words.len(),
        HEADER + smoke + SMOKE_WORDS * owner::SMOKE + HOT_WORDS * owner::HOT
    );
    assert_eq!(&frame.words[..5], &[0.5, 1., 2., 3., 0.75]);
    assert_eq!(
        frame.words[HEADER + index_at].to_bits(),
        vertices as u32 - 1
    );
    assert_eq!(frame.words[HEADER + index_at + 1].to_bits(), 17);
    let too_many = packets(&[
        [BATCH, 3., (owner::HOT + 1) as f64, 0., 0.],
        [BATCH, 5., (owner::SMOKE + 1) as f64, 0., 0.],
        [MESH, 3., (vertices + 1) as f64, 3., 0.],
    ]);
    frame.publish(HANDLES, &too_many, &data);
    assert!(frame.words.is_empty());
}

#[test]
fn only_soft_layers_request_an_opaque_depth_copy() {
    let mut frame = Frame::default();
    let mut resident = Resident::default();
    let data = [0.; 46];
    for (row, expected) in [
        ([MESH, 3., 4., 6., 0.], false),
        ([BATCH, 3., 1., 0., 0.], true),
        ([BATCH, 5., 1., 0., 0.], true),
        ([BATCH, 3., 0., 0., 0.], false),
    ] {
        frame.publish(HANDLES, &packets(&[row]), &data);
        resident.draws = frame.draws;
        assert_eq!(resident.needs_depth(), expected);
    }
}
