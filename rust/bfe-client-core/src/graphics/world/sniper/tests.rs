use super::*;

const HANDLES: Option<[u32; 2]> = Some([7, 16]);

fn draws(batches: &[[f64; 3]]) -> Vec<f64> {
    let mut input = vec![0.; fx::DRAW_AT + batches.len() * fx::DRAW_STRIDE];
    input[fx::IN_DRAWS] = batches.len() as f64;
    for (row, &[id, count, offset]) in input[fx::DRAW_AT..]
        .as_chunks_mut::<{ fx::DRAW_STRIDE }>()
        .0
        .iter_mut()
        .zip(batches)
    {
        row[..6].copy_from_slice(&[fx::KIND_BATCH as f64, id, count, 0., offset, count]);
    }
    input
}

#[test]
fn vertex_layouts_match_the_presentation_and_gl_attributes() {
    use bfe_render::effect_layout::{PRODUCERS, SNIPER_FLARES, SNIPER_STREAKS};
    let trace = [
        streak::HEAD,
        streak::TAIL,
        streak::COLOR,
        streak::SIZE,
        streak::MISC,
    ];
    let flash = [flare::CENTER, flare::AXIS, flare::COLOR, flare::PARAM];
    for (layout, kind, offsets) in [
        (&STREAKS[0], SNIPER_STREAKS, trace.as_slice()),
        (&FLARES[0], SNIPER_FLARES, flash.as_slice()),
    ] {
        let layout = layout.as_ref().unwrap();
        let (fields, _) = PRODUCERS[kind];
        assert_eq!(layout.step_mode, VertexStepMode::Instance);
        assert_eq!(layout.attributes.len(), fields.len());
        assert_eq!(offsets.len(), fields.len());
        let mut bytes = 0;
        for (i, attr) in layout.attributes.iter().enumerate() {
            assert_eq!(attr.shader_location, i as u32);
            assert_eq!(attr.offset, offsets[i] as BufferAddress * WORD);
            assert_eq!(attr.format.size(), fields[i].1 as BufferAddress * WORD);
            bytes += attr.format.size();
        }
        assert_eq!(layout.array_stride, bytes);
    }
    assert_eq!(PRODUCERS[SNIPER_STREAKS].1, &[("pixelAngle", 1)]);
    assert!(PRODUCERS[SNIPER_FLARES].1.is_empty());
    assert_eq!(
        STREAKS[1].as_ref().unwrap().step_mode,
        VertexStepMode::Vertex
    );
}

#[test]
fn a_live_trace_keeps_its_vapour_sparks_and_flares_in_owner_order() {
    use bfe_presentation::{
        sniper::Sniper,
        sniper_layout::{
            sniper_command as c, sniper_counts as h, sniper_frame as f, sniper_kind as k,
        },
    };
    let mut owner = Sniper::default();
    owner.input[f::COMMANDS] = 2.;
    let cmd = &mut owner.input[f::STRIDE..];
    cmd[c::KIND] = k::TOUCH as f64;
    cmd[c::SOURCE] = 1.;
    cmd[c::START..c::START + 3].copy_from_slice(&[0., 0., -4.]);
    cmd[c::HEAD..c::HEAD + 3].copy_from_slice(&[4., 0., -4.]);
    cmd[c::ORIGIN..c::ORIGIN + 3].copy_from_slice(&[0., 0., -4.]);
    cmd[c::DIRECTION] = 1.;
    cmd[c::COLOR] = 255.;
    cmd[c::ENDED] = 1.;
    cmd[c::STRIDE + c::KIND] = k::HEADSHOT as f64;
    cmd[c::STRIDE + c::POINT..c::STRIDE + c::POINT + 3].copy_from_slice(&[4., 0., -4.]);
    owner.collect(&mut || 0.5);
    owner.input[f::TIME] = 0.01;
    owner.frame(&mut || 0.5);

    let n = owner.counts[h::STREAKS] as usize;
    let m = owner.counts[h::FLARES] as usize;
    let streaks = &owner.streaks[..n * streak::STRIDE];
    let flares = &owner.flares[..m * flare::STRIDE];
    for kind in [0., 1., 2.] {
        assert!(streaks
            .as_chunks::<{ streak::STRIDE }>()
            .0
            .iter()
            .any(|row| row[streak::SIZE + 2] == kind));
    }
    assert!(m > 1 && owner.counts[h::SPARKS] > 0);
    let mut data = vec![-1.; 11];
    data.extend_from_slice(streaks);
    data.push(0.002);
    data.resize(11 + owner.streaks.len() + 1, -1.);
    let flare_at = data.len();
    data.extend_from_slice(flares);
    let input = draws(&[[16., m as f64, flare_at as f64], [7., n as f64, 11.]]);
    let mut frame = Frame::default();
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.counts, [n as u32, m as u32]);
    assert_eq!(&frame.words[..CORNERS], &[0.002; CORNERS]);
    let (lines, flashes) = frame.words[CORNERS..].split_at(streaks.len());
    assert_eq!(lines, streaks);
    assert_eq!(flashes, flares);
}

#[test]
fn only_live_complete_batches_are_admitted_and_expired_rows_are_cleared() {
    let mut input = draws(&[
        [7., 1., 0.],
        [16., 1., 0.],
        [9., 1., 0.],
        [7., 1.5, 0.],
        [7., 1., -1.],
        [16., 1., 0.25],
        [7., 1., f64::NAN],
        [16., f64::MAX, 0.],
        [7., 1., 0.],
        [16., 1., 19.],
    ]);
    input[fx::DRAW_AT] = fx::KIND_MESH as f64;
    input[fx::DRAW_AT + fx::DRAW_STRIDE + 3] = 1.;
    let mut data = [1.; 33];
    let mut frame = Frame::default();
    frame.publish(HANDLES, &input, &data[..18]);
    assert!(frame.words.is_empty() && frame.words.capacity() == 0);
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.counts, [1, 1]);
    data[18] = f32::NAN;
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.counts, [0, 1]);
    assert_eq!(frame.words.len(), CORNERS + flare::STRIDE);
    data[18] = 0.002;
    input[fx::IN_DRAWS] -= 1.;
    frame.publish(HANDLES, &input, &data);
    assert_eq!(frame.counts, [1, 0]);
    frame.publish(None, &input, &data);
    assert!(frame.words.is_empty());
    assert_eq!(frame.counts, [0; 2]);
    frame.publish(HANDLES, &input[..input.len() - fx::DRAW_STRIDE - 1], &data);
    assert!(frame.words.is_empty());
}

#[test]
fn a_single_flare_warms_the_full_bounded_publication() {
    let flare_at = lim::STREAKS * streak::STRIDE + 1;
    let data = vec![0.125; flare_at + lim::FLARES * flare::STRIDE];
    let input = draws(&[
        [7., lim::STREAKS as f64, 0.],
        [7., 1., 0.],
        [16., lim::FLARES as f64, flare_at as f64],
    ]);
    let mut frame = Frame::default();
    let too_many = draws(&[
        [7., (lim::STREAKS + 1) as f64, 0.],
        [16., (lim::FLARES + 1) as f64, 0.],
    ]);
    frame.publish(HANDLES, &too_many, &data);
    assert!(frame.words.is_empty());
    frame.publish(HANDLES, &draws(&[[16., 1., 0.]]), &data);
    assert_eq!(frame.counts, [0, 1]);
    let (_, activity) = bfe_test_alloc::measure_thread_activity(|| {
        frame.publish(HANDLES, &[], &[]);
        frame.publish(HANDLES, &input, &data);
    });
    assert_eq!(activity, 0);
    assert_eq!(frame.counts, [lim::STREAKS as u32, lim::FLARES as u32]);
    assert_eq!(frame.words.len(), FLOATS);
}
