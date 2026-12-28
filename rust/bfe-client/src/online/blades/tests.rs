use super::*;

const FIRST: usize = 3;
const DATA: usize = 11;
const MATRIX: usize = 7;
const PROJECTION: [f64; 16] = [4.; 16];

fn fixture() -> Blades {
    let fields = Fields::basic();
    let model = |id| Model {
        id,
        values: vec![1.; fields.length],
    };
    let blade = Blade {
        base: [0.; 3],
        core: model(8),
        glow: Some(model(9)),
    };
    Blades {
        blades: vec![None, Some(blade)],
        fields,
        data: DATA,
        matrices: MATRIX,
        strips: Vec::with_capacity(MATRICES),
    }
}

#[test]
fn only_submitted_hilts_light_their_strips_on_each_view() {
    let mut blades = fixture();
    let mut input = vec![0.; render::INPUT_LEN];
    let mut data = vec![-1.; blades.end() + 1];
    let mut matrices = vec![-1.; (MATRIX + MATRICES) * 16];
    input[render::IN_DRAWS] = FIRST as f64;
    for actor in [7, 15] {
        blades.reserve(&mut input, &mut data, actor, 1, &PROJECTION);
    }
    let fields = Fields::basic();
    let at = |n| DATA + n * fields.length;
    let row = |n| render::DRAW_AT + (FIRST + n) * render::DRAW_STRIDE;
    let opacity = |data: &[f32]| [0, 1, 2, 3].map(|n| data[at(n) + fields.opacity]);
    assert_eq!(opacity(&data), [0.; 4]);
    for i in 0..4 {
        assert_eq!(input[row(i)], render::KIND_MODEL as f64);
        assert_eq!(input[row(i) + 1], [8., 9.][i % 2]);
        assert_eq!(input[row(i) + 3], at(i) as f64);
        let projection = at(i) + fields.projection;
        assert_eq!(&data[projection..projection + 16], &[4.; 16]);
        let diffuse = at(i) + fields.diffuse;
        assert_eq!(&data[diffuse..diffuse + 3], &[1.; 3]);
    }

    let mut world = Matrix4::default();
    world.make_translation(8., -3., 5.);
    for fade in [0., 0.5, 0.94, 0.5, 0.] {
        blades.begin_view(&mut data);
        blades.write(15, &world, fade, &mut input, &mut data, &mut matrices);
        let alpha = 1. - fade;
        assert_eq!(
            opacity(&data),
            [0., 0., alpha as f32, (alpha * (100. / 255.)) as f32]
        );
        for i in [2, 3] {
            let key = row(i) + render::DRAW_KEY;
            assert_eq!(&input[key + 2..key + 5], &[8., -3., 5.]);
            let start = input[row(i) + 2] as usize;
            assert_eq!(start, (MATRIX + i) * 16);
            assert_eq!(&matrices[start..start + 16], &world.elements);
        }
    }

    // A culled or fully faded body never submits its held model. The other
    // actor can still submit the same weapon with no stale per-view opacity.
    blades.begin_view(&mut data);
    blades.write(7, &world, 0., &mut input, &mut data, &mut matrices);
    assert_eq!(opacity(&data), [1., 100. / 255., 0., 0.]);
    assert_eq!(input[render::IN_DRAWS], (FIRST + 4) as f64);
    assert_eq!(data[DATA - 1], -1.);
    assert_eq!(data[at(4)], -1.);
    assert_eq!(matrices[MATRIX * 16 - 1], -1.);
    assert_eq!(matrices[(MATRIX + 4) * 16], -1.);

    blades.begin_view(&mut data);
    assert_eq!(opacity(&data), [0.; 4]);
    blades.begin();
    blades.write(7, &world, 0., &mut input, &mut data, &mut matrices);
    assert_eq!(opacity(&data), [0.; 4]);
}

#[test]
fn captures_and_full_draw_lists_do_not_reopen_or_overwrite_effects() {
    let mut blades = fixture();
    let mut input = vec![0.; render::INPUT_LEN];
    let mut data = vec![0.; blades.end()];
    let mut matrices = vec![0.; (MATRIX + MATRICES) * 16];
    input[render::IN_DRAWS] = (render::MAX_DRAWS - 1) as f64;
    blades.reserve(&mut input, &mut data, 3, 1, &PROJECTION);
    blades.reserve(&mut input, &mut data, 4, 1, &PROJECTION);
    assert_eq!(blades.strips.len(), 1);
    assert_eq!(input[render::IN_DRAWS], render::MAX_DRAWS as f64);

    let last = render::DRAW_AT + (render::MAX_DRAWS - 1) * render::DRAW_STRIDE;
    let mut show = |input: &mut [f64]| {
        let saved = input.to_vec();
        blades.begin_view(&mut data);
        blades.write(3, &Matrix4::default(), 0., input, &mut data, &mut matrices);
        assert_eq!(input, saved);
        assert_eq!(data[DATA + blades.fields.opacity], 0.);
        assert!(matrices.iter().all(|&n| n == 0.));
    };
    input[render::IN_DRAWS] = 0.;
    show(&mut input);
    input[render::IN_DRAWS] = render::MAX_DRAWS as f64;
    input[last + 2] = 0.; // A different model now owns this row.
    show(&mut input);
}

#[test]
fn a_missing_glow_or_unregistered_weapon_never_borrows_a_neighbours_slot() {
    let mut blades = fixture();
    let mut input = vec![0.; render::INPUT_LEN];
    let mut data = vec![0.; blades.end()];
    blades.blades[1].as_mut().unwrap().glow = None;
    blades.reserve(&mut input, &mut data, 0, 0, &PROJECTION);
    blades.reserve(&mut input, &mut data, 0, 9, &PROJECTION);
    assert_eq!(input[render::IN_DRAWS], 0.);
    for actor in 0..MATRICES + 4 {
        blades.reserve(&mut input, &mut data, actor, 1, &PROJECTION);
    }
    assert_eq!(input[render::IN_DRAWS], MATRICES as f64);
    assert!(blades.strips.iter().all(|s| s.opacity == 1.));
}

/// Each texture lies along the blade: it is lit from the hilt to the tip and fades to
/// both sides. Laid across, a 0.94 m blade shows only its middle, off the hand.
#[test]
fn a_blade_is_lit_from_the_hilt_to_the_tip_and_fades_to_its_sides() {
    use bfe_render::actor_resources::{Geometry, Stream};
    let length = 0.89f64.sqrt();
    for side in [CORE_SIDE, GLOW_SIDE] {
        let (record, vertices, indices) = strip(side, length);
        let mesh = Geometry::new(&serde_json::from_str(&record).unwrap(), &vertices, &indices).unwrap();
        let Stream::Float(rows) = &mesh.streams[0] else { panic!("strip storage") };
        let corner = |i: u32| {
            let v = &rows[i as usize * 8..][..8];
            [v[0], v[1], v[6], v[7]].map(f64::from)
        };
        // The texture's place at a point of the strip.
        let at = |x: f64, y: f64| {
            mesh.index.as_chunks::<3>().0.iter().find_map(|t| {
                let [a, b, c] = t.map(corner);
                let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
                assert!(area > 0., "every triangle faces the eye");
                let q = ((x - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (y - a[1])) / area;
                let r = ((b[0] - a[0]) * (y - a[1]) - (x - a[0]) * (b[1] - a[1])) / area;
                (q >= -1e-6 && r >= -1e-6 && q + r <= 1. + 1e-6)
                    .then(|| [2, 3].map(|n| a[n] + q * (b[n] - a[n]) + r * (c[n] - a[n])))
            })
        };
        let close = |a: Option<[f64; 2]>, b: [f64; 2]| {
            let a = a.expect("the strip covers the blade");
            assert!((a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5, "{a:?} for {b:?}");
        };
        for step in 0..=8 {
            let t = f64::from(step) / 8.;
            // Down the middle from the hilt to the tip: the texture's own middle line.
            close(at(0., (t - 0.5) * length), [1. - 0.75 * t, 0.5]);
            // Across the blade: from one edge of the texture to the other.
            close(at((2. * t - 1.) * side, 0.), [0.625, t]);
        }
        close(at(0., length / 2. + side), [0., 0.5]);
        assert!(at(0., length / 2. + side * 1.01).is_none());
        assert!(at(0., -length * 0.51).is_none());
    }
}
