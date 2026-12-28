use super::*;

/// A pond: water within `radius` of the middle, over a bed that shelves up toward the edge.
struct Pond { radius: f64, depth: f64, shelf: f64 }

impl Water for Pond {
    fn level(&self) -> f64 { -5. }
    fn bed(&mut self, x: f64, z: f64) -> Option<f64> {
        let r = hypot(x, z);
        (r < self.radius).then_some(-5. - self.depth + self.shelf * r / self.radius)
    }
}

fn shoal() -> Shoal {
    Shoal::new(vec![Kind { size: 0.8, texture: 0 }], [0.6, 0.8])
}

fn swimmers(shoal: &Shoal) -> usize {
    shoal.fish.iter().flatten().filter(|f| f.state == State::Swims).count()
}

const EYE: [f64; 3] = [0., 0., -35.];

#[test]
fn ten_fish_join_ahead_of_the_camera_and_leave_five_seconds_out_of_view() {
    let (mut shoal, mut pond) = (shoal(), Pond { radius: 400., depth: 6., shelf: 0. });
    shoal.frame(STEP * 1.5, EYE, [0., 1.], &mut pond, |_, _| true);
    let first = shoal.fish[0].unwrap();
    assert!(hypot(first.at[0], first.at[2]) <= 10. && first.at[1] == -8.);
    for _ in 0..600 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    assert_eq!(swimmers(&shoal), 10);
    // Looking away over dry land none join, and those there go once five seconds have passed.
    for _ in 0..290 { shoal.frame(STEP, [0., 0., -900.], [0., -1.], &mut pond, |_, _| false); }
    assert_eq!(swimmers(&shoal), 10);
    for _ in 0..20 { shoal.frame(STEP, [0., 0., -900.], [0., -1.], &mut pond, |_, _| false); }
    assert_eq!(swimmers(&shoal), 0);
}

#[test]
fn fish_turn_back_from_the_shore_and_stay_under_the_water() {
    for shelf in [0., 5.9] {
        let (mut shoal, mut pond) = (shoal(), Pond { radius: 30., depth: 6., shelf });
        for _ in 0..3600 {
            shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true);
            for fish in shoal.fish.iter().flatten() {
                // One that skims the edge swings a little over it on its way round.
                assert!(hypot(fish.at[0], fish.at[2]) < 30.4 && fish.at[1] < -5., "{fish:?}");
            }
        }
        assert_eq!(swimmers(&shoal), 10);
    }
}

#[test]
fn a_blast_in_the_water_adds_dead_fish_that_float_off_and_spares_the_living() {
    let (mut shoal, mut pond) = (shoal(), Pond { radius: 30., depth: 6., shelf: 0. });
    for _ in 0..60 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    let dead = |shoal: &Shoal| shoal.fish.iter().flatten().count() - swimmers(shoal);
    // In the air, on dry land and without a radius: nothing.
    for (at, radius) in [([0., -4., 0.], 7.), ([40., -5., 0.], 7.), ([0., -6., 0.], 0.)] { shoal.blast(at, radius, &mut pond); }
    assert_eq!(dead(&shoal), 0);
    shoal.blast([0., -6., 0.], 7., &mut pond);
    assert_eq!((swimmers(&shoal), dead(&shoal)), (10, 4));
    assert!(shoal.fish.iter().flatten().filter(|f| f.state != State::Swims).all(|f| hypot(f.at[0], f.at[2]) <= 3.5));
    // A wide one fills only the places left.
    shoal.blast([0., -6., 0.], 40., &mut pond);
    assert_eq!((swimmers(&shoal), dead(&shoal)), (10, 10));
    // Up within seven seconds at the slowest, then a metre a second down the water's own way.
    for _ in 0..420 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    let before = shoal.fish;
    assert!(before.iter().flatten().all(|f| !matches!(f.state, State::Rises(_))));
    for _ in 0..60 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    let floated = before.iter().zip(&shoal.fish).filter_map(|(a, b)| Some((a.as_ref()?, b.as_ref()?))).filter(|(a, _)| a.state != State::Swims);
    for (a, b) in floated.clone() {
        assert!((b.at[0] - a.at[0] - 0.6).abs() < 1e-6 && (b.at[2] - a.at[2] - 0.8).abs() < 1e-6 && (b.at[1] + 5.).abs() < 0.01);
    }
    assert!(floated.count() > 0);
    for _ in 0..2400 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    assert_eq!(dead(&shoal), 0);
}

#[test]
fn the_tail_starts_where_the_body_ends_and_places_without_a_fish_are_hidden() {
    let (mut shoal, mut pond) = (shoal(), Pond { radius: 400., depth: 6., shelf: 0. });
    for _ in 0..400 { shoal.frame(STEP, EYE, [0., 1.], &mut pond, |_, _| true); }
    shoal.blast([0., -6., 0.], 2., &mut pond);
    let mut rows = vec![[0.; draw::REC_STRIDE]; COUNT * PARTS + 3];
    shoal.apply(&mut rows);
    assert!(rows[..3].iter().flatten().all(|v| *v == 0.));
    let point = |row: &[f64; draw::REC_STRIDE], p: [f64; 3]| -> [f64; 3] {
        let m = &row[draw::REC_WORLD..];
        std::array::from_fn(|k| m[k] * p[0] + m[4 + k] * p[1] + m[8 + k] * p[2] + m[12 + k])
    };
    let far = |a: [f64; 3], b: [f64; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt();
    let mut drawn = 0;
    for ([body, tail], fish) in rows[3..].as_chunks::<PARTS>().0.iter().zip(&shoal.fish) {
        assert!(body.iter().chain(tail).all(|v| v.is_finite()));
        assert_eq!(body[draw::REC_LOOK + 3], 0.8);
        let Some(fish) = fish else {
            assert_eq!(point(body, [0.05, 0.25, 0.5]), [0., AWAY, 0.]);
            continue;
        };
        drawn += 1;
        for p in [[0., 0.25], [0.05, 0.], [0., -0.25]] {
            assert!(far(point(body, [p[0], p[1], REAR]), point(tail, [p[0], p[1], 0.])) < 1e-9);
        }
        // About its own length from nose to tail, half that from back to belly.
        let long = far(point(body, [0., 0., 0.5]), point(tail, [0., 0., 1.]));
        assert!((0.76..0.8001).contains(&long), "{long}");
        let (back, belly) = (point(body, [0., 0.25, 0.]), point(body, [0., -0.25, 0.]));
        assert!((far(back, belly) - 0.4).abs() < 1e-9);
        // A living one is upright and a dead one on its side.
        assert_eq!(back[1] - belly[1] > 0.39, fish.state == State::Swims);
    }
    assert_eq!(drawn, 12);
}

#[test]
fn blasts_need_water_above_the_bed_at_the_impact_and_each_fish() {
    let (mut shoal, mut pond) = (shoal(), Pond { radius: 10., depth: 2., shelf: 4. });
    for at in [[0., -8., 0.], [8., -5., 0.]] {
        shoal.blast(at, 8., &mut pond);
        assert!(shoal.fish.iter().all(Option::is_none));
    }
    shoal.blast([4., -5.1, 0.], 8., &mut pond);
    assert!(shoal.fish.iter().any(Option::is_some));
    for fish in shoal.fish.iter().flatten() {
        let [x, y, z] = fish.at;
        assert!(pond.bed(x, z).is_some_and(|bed| bed < pond.level() && bed <= y));
    }
}

#[test]
fn a_rematch_clears_fish_and_restarts_only_their_random_sequence() {
    let (mut shoal, mut pond) = (shoal(), Pond { radius: 80., depth: 3., shelf: 0. });
    for epoch in [1., 2.] {
        shoal.sync_epoch(epoch);
        assert!(shoal.fish.iter().all(Option::is_none));
        assert_eq!(shoal.owed, 0.);
        assert_eq!(shoal.seed, 0x9e37_79b9);
        shoal.frame(STEP * 1.5, EYE, [0., 1.], &mut pond, |_, _| true);
        shoal.blast([0., -6., 0.], 6., &mut pond);
        shoal.sync_epoch(epoch);
        assert_eq!(shoal.fish.iter().flatten().count(), 5);
    }
}
