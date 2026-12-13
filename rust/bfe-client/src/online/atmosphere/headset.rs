use super::card_depth;
use crate::online::weather::{camera, headset::view, tracked_views};
use bfe_environment::{
    atmosphere::Atmosphere,
    common::Camera,
    layout::{
        atmosphere_config as ac, atmosphere_stats as st, dust_config as dc, square_batch as sb,
    },
};
use std::f64::consts::PI;

const STATS: usize = st::STRIDE + 2 * sb::STRIDE;

fn haze() -> Atmosphere {
    let mut config = [0.; ac::STRIDE + dc::STRIDE];
    config[ac::HAS_FOG] = 1.;
    config[ac::NEAR] = 4.;
    config[ac::FAR] = 46.;
    config[ac::CELL] = 22.;
    config[ac::SIZE] = 2.;
    config[ac::DENSITY] = 16.;
    config[ac::ALPHA] = 0.85;
    config[ac::VELOCITY] = 1.7;
    config[ac::ROTATION] = 0.1;
    config[ac::CLASSES] = 1.;
    let class = &mut config[ac::STRIDE..];
    class[dc::COUNT] = 1.;
    class[dc::MIN_SIZE] = 1.;
    class[dc::MAX_SIZE] = 1.;
    class[dc::MIN_LIFETIME] = 100.;
    class[dc::MAX_LIFETIME] = 100.;
    class[dc::MIN_VEL] = 0.5;
    class[dc::MAX_VEL] = 0.5;
    class[dc::ALPHA] = 0.9;
    class[dc::RADIUS] = 1.;
    class[dc::MAX_DISTANCE] = 300.;
    class[dc::HEIGHT_SCALE] = 3.;
    class[dc::SEED] = 21.;
    class[dc::INSTANCES] = 3.;
    // Seen by the right eye only, by both, and by the base camera only.
    Atmosphere::new(&config, &[-18., 0., 20., 0., 0., 24., 0., 0., -8.])
}

#[test]
fn fog_and_dust_use_the_turned_pair_once_and_can_return_to_mono() {
    let pair = [
        view([0.032, 0., 0.], PI, [-0.7, 0.4, 0.65, -0.45]),
        view([-0.032, 0., 0.], PI, [-0.3, 1.6, 0.4, -0.75]),
    ];
    let mut base = Camera::new();
    camera(
        &mut base,
        0.125,
        [0.; 3],
        &view([0.; 3], 0., [-1., 1., 1., -1.]).values,
    );
    let mut state = haze();
    let mut stats = [0.; STATS];
    state.advance(base.dt);
    let mut casts = 0;
    state.gather(
        &base,
        Some(&tracked_views(&pair)),
        &mut |_, _| {
            casts += 1;
            0.
        },
        &mut stats,
    );
    assert!(casts > 0);
    assert_eq!(stats[st::OBJECTS], 2.);
    assert_eq!(stats[st::DUST], 2.);
    let axes = &stats[st::STRIDE..];
    assert!((axes[sb::AXIS_U] + 1.).abs() < 1e-9);
    assert_eq!(axes[sb::AXIS_V + 1], 1.);
    assert_eq!(axes[sb::STRIDE + sb::AXIS_U + 1], -3.);
    assert!((axes[sb::STRIDE + sb::AXIS_V] + 1.).abs() < 1e-9);
    let dust = &state.batches[1];
    assert_eq!(dust.count, 2);
    assert_eq!(
        &dust.center[..8],
        &[0.0625, 0., 24., 1., -17.9375, 0., 20., 1.]
    );
    let fog = &state.batches[0];
    let cards = fog.center.as_chunks::<4>().0[..fog.count].to_vec();
    assert!(cards.len() > 10);
    assert!(cards.windows(2).all(|w| w[0][2] >= w[1][2]));
    assert!(cards.iter().all(|c| c[2] > 0.));
    let mut union = Vec::new();
    for eye in pair {
        state.gather(
            &base,
            Some(&tracked_views(&[eye; 2])),
            &mut |_, _| panic!("uncached ground"),
            &mut stats,
        );
        let fog = &state.batches[0];
        for card in &fog.center.as_chunks::<4>().0[..fog.count] {
            if !union.contains(card) {
                union.push(*card);
            }
        }
    }
    assert_eq!(cards.len(), union.len());
    assert!(cards.iter().all(|c| union.contains(c)));

    // A fallback is just another gather. No second cloud step, even at zero dt.
    state.gather(&base, None, &mut |_, _| 0., &mut stats);
    let mut original = haze();
    let mut mono = [0.; STATS];
    original.update(&base, &mut |_, _| 0., &mut mono);
    assert_eq!(stats, mono);
    assert_eq!(stats[st::OBJECTS], 1.);
    for (a, b) in state.batches.iter().zip(&original.batches) {
        assert_eq!(&a.center[..a.count * 4], &b.center[..b.count * 4]);
        assert_eq!(&a.spin[..a.count * 2], &b.spin[..b.count * 2]);
    }
}

#[test]
fn a_card_inside_one_tracked_fade_is_kept_when_the_base_depth_would_drop_it() {
    let pair = tracked_views(&[
        view([-0.032, 0., 0.], 0.30, [-1., 1., 1., -1.]),
        view([0.032, 0., 0.], 0.34, [-1., 1., 1., -1.]),
    ]);
    let center = [0., 0., -105., 1.];
    let base = three::Matrix4::default();
    assert_eq!(card_depth(&base.elements, None, &center), 105.);
    let p = three::Vector3::new(0., 0., -105.);
    assert!(pair.eyes[0].depth(&p) > 100.);
    assert!(pair.eyes[1].depth(&p) < 100.);
    assert!(card_depth(&base.elements, Some(&pair), &center) < 100.);
}
