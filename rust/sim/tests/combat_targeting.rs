use bfe_sim::combat::targeting::{self, BoxVolume, Facts, Lock, MeleeScratch, MeleeTargets, Targets, Volume};
use three::{Matrix4, Vector3};

struct World {
    positions: Vec<Vector3>,
    alive: Vec<bool>,
    seated: Vec<bool>,
    exposed: Vec<bool>,
    volumes: usize,
    los: bool,
    order: Vec<(usize, &'static str)>,
}
impl World {
    fn new(n: usize) -> Self {
        Self {
            positions: vec![Vector3::new(0.0, 0.0, 1.0); n],
            alive: vec![true; n],
            seated: vec![false; n],
            exposed: vec![false; n],
            volumes: 0,
            los: true,
            order: Vec::with_capacity(100),
        }
    }
}
impl Targets for World {
    type Key = usize;
    fn count(&self) -> usize {
        self.positions.len()
    }
    fn key(&self, i: usize) -> usize {
        i
    }
    fn facts(&mut self, key: usize) -> Facts {
        Facts {
            alive: self.alive[key],
            seated: self.seated[key],
            exposed: self.exposed[key],
            health: 100.0,
            team: if key == 0 { 1.0 } else { 2.0 },
            category: 0,
            kind: 0.0,
            position: self.positions[key],
        }
    }
    fn volume(&mut self, key: usize) -> Volume {
        self.volumes += 1;
        Volume {
            center: self.positions[key],
            radius: 0.2,
            hull: None,
        }
    }
    fn relation(&self, a: f64, b: f64) -> f64 {
        if a == b {
            1.0
        } else {
            -1.0
        }
    }
    fn sight(&mut self, _: &Vector3, _: &Vector3, _: usize) -> bool {
        self.los
    }
}
fn rule() -> Lock {
    Lock {
        range: 100.0,
        on_angle: 3.0,
        off_angle: 15.0,
        relation_mask: 1,
        category_mask: 1,
    }
}
#[test]
fn locks_keep_a_completed_target_before_acquiring_a_better_one() {
    let mut w = World::new(3);
    w.positions[1] = Vector3::new(0.0, 0.0, 10.0);
    w.positions[2] = Vector3::new(2.0, 0.0, 10.0);
    let from = Vector3::default();
    let dir = Vector3::new(0.0, 0.0, 1.0);
    assert_eq!(
        targeting::lock_pick(&mut w, &rule(), &from, &dir, 0, 1.0, Some(2), true, None),
        Some(2)
    );
    assert_eq!(
        targeting::lock_pick(&mut w, &rule(), &from, &dir, 0, 1.0, None, false, None),
        Some(1)
    );
    w.positions[2] = w.positions[1];
    assert_eq!(
        targeting::lock_pick(&mut w, &rule(), &from, &dir, 0, 1.0, None, false, None),
        Some(1)
    );
}
#[test]
fn bot_targets_bypass_view_and_los_but_still_use_the_weapon_masks() {
    let mut w = World::new(2);
    w.los = false;
    w.positions[1] = Vector3::new(1000.0, 0.0, -1000.0);
    let from = Vector3::default();
    let dir = Vector3::new(0.0, 0.0, 1.0);
    assert_eq!(
        targeting::lock_pick(&mut w, &rule(), &from, &dir, 0, 1.0, None, false, Some(Some(1))),
        Some(1)
    );
    assert_eq!(w.volumes, 0);
    let mut forbidden = rule();
    forbidden.category_mask = 0;
    assert_eq!(
        targeting::lock_pick(&mut w, &forbidden, &from, &dir, 0, 1.0, None, false, Some(Some(1))),
        None
    );
}
#[test]
fn a_hulls_box_rejects_a_lock_its_large_sphere_would_admit() {
    let p = Vector3::new(5.0, 0.0, 10.0);
    let mut matrix = Matrix4::default();
    matrix.set_position_v3(&p);
    let mut volume = Volume {
        center: p,
        radius: 8.0,
        hull: None,
    };
    let from = Vector3::default();
    let dir = Vector3::new(0.0, 0.0, 1.0);
    assert_eq!(targeting::span(&from, &dir, &volume).angle, 0.0);
    volume.hull = Some(BoxVolume {
        min: Vector3::new(-1.0, -1.0, -1.0),
        max: Vector3::new(1.0, 1.0, 1.0),
        matrix,
    });
    let span = targeting::span(&from, &dir, &volume);
    assert!(span.angle > 0.3);
    assert_eq!(span.distance, (4.0f64 * 4.0 + 9.0 * 9.0).sqrt());
}
impl MeleeTargets for World {
    fn strike_distance(&mut self, key: usize, _: &Vector3, _: &Vector3, far: f64) -> Option<f64> {
        assert_eq!(far, 2.0);
        Some(if key == 9 { 2.0 } else { 1.0 })
    }
    fn strike_effect(&mut self, _: &Vector3) {
        self.order.push((0, "effect"));
    }
    fn block(&mut self, key: usize, _: &Vector3, _: &Vector3) -> bool {
        if key == 4 {
            self.order.push((key, "block"));
            true
        } else {
            false
        }
    }
    fn strike(&mut self, key: usize, _: &Vector3, _: &Vector3) {
        self.order.push((key, "hit"));
    }
}
#[test]
fn hero_melee_caps_then_visits_backwards_and_effect_precedes_deflection() {
    let mut w = World::new(15);
    let mut scratch = MeleeScratch::new(15);
    let count = targeting::melee(
        &mut w,
        &mut scratch,
        0,
        &Vector3::default(),
        &Vector3::new(0.0, 0.0, 1.0),
        &Vector3::default(),
    );
    assert_eq!(count, 8);
    let hits: Vec<_> = w
        .order
        .iter()
        .filter(|(_, kind)| *kind == "hit")
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(hits, [10, 8, 7, 6, 5, 3, 2, 1]);
    let blocked = w.order.iter().position(|event| *event == (4, "block")).unwrap();
    assert_eq!(w.order[blocked - 1], (0, "effect"));
    assert!(w.order.iter().all(|(id, _)| *id <= 10));
}
#[test]
fn hero_melee_skips_corpses_and_hidden_riders_before_observing_shapes() {
    let mut w = World::new(4);
    w.alive[1] = false;
    w.seated[2] = true;
    w.seated[3] = true;
    w.exposed[3] = true;
    let mut scratch = MeleeScratch::new(4);
    assert_eq!(
        targeting::melee(
            &mut w,
            &mut scratch,
            0,
            &Vector3::default(),
            &Vector3::new(0.0, 0.0, 1.0),
            &Vector3::default()
        ),
        1
    );
    assert_eq!(w.volumes, 1);
    assert_eq!(w.order, [(0, "effect"), (3, "hit")]);
}

/// One target of the 2004 search: where, how big, whose side, what kind, and whether seen.
struct Thing {
    at: Vector3,
    radius: f64,
    team: f64,
    category: u32,
    seen: bool,
}
struct Field(Vec<Thing>);
const PERSON: u32 = 0;
const VEHICLE: u32 = 3;
fn thing(x: f64, z: f64, radius: f64, team: f64, category: u32) -> Thing {
    Thing { at: Vector3::new(x, 0.0, z), radius, team, category, seen: true }
}
impl Targets for Field {
    type Key = usize;
    fn count(&self) -> usize {
        self.0.len()
    }
    fn key(&self, i: usize) -> usize {
        i
    }
    fn facts(&mut self, key: usize) -> Facts {
        assert_ne!(key, 0, "combat has taken the viewer out of the unit store");
        let t = &self.0[key];
        Facts { alive: true, seated: false, exposed: false, health: 100.0, team: t.team, category: t.category, kind: 0.0, position: t.at }
    }
    fn volume(&mut self, key: usize) -> Volume {
        Volume { center: self.0[key].at, radius: self.0[key].radius, hull: None }
    }
    fn relation(&self, a: f64, b: f64) -> f64 {
        if a == b { 1.0 } else { -1.0 }
    }
    fn sight(&mut self, _: &Vector3, _: &Vector3, key: usize) -> bool {
        self.0[key].seen
    }
    fn large(&self, key: usize) -> bool {
        self.0[key].category == VEHICLE
    }
}
/// The viewer (team 1, key 0) looks along z with a launcher that locks enemy vehicles.
fn launcher(things: Vec<Thing>, current: Option<usize>, complete: bool, held: bool) -> Option<usize> {
    launcher_to(175.0, things, current, complete, held)
}
/// The same with rounds that reach `reach`.
fn launcher_to(reach: f64, things: Vec<Thing>, current: Option<usize>, complete: bool, held: bool) -> Option<usize> {
    let mut field = Field(vec![thing(0.0, 0.0, 0.5, 1.0, PERSON)]);
    field.0.extend(things);
    let rule = Lock { range: 175.0, on_angle: 6.0, off_angle: 10.0, relation_mask: 1, category_mask: 1 << VEHICLE };
    targeting::lock_pick_swbf1(&mut field, &rule, reach, &Vector3::default(), &Vector3::new(0.0, 0.0, 1.0), 0, 1.0, current, complete, held)
}
fn tank(x: f64, z: f64) -> Thing {
    thing(x, z, 6.0, 2.0, VEHICLE)
}
#[test]
fn the_2004_launcher_never_reads_the_firing_unit() {
    assert_eq!(launcher(vec![], None, false, false), None);
    assert_eq!(launcher(vec![tank(0.0, 15.0)], None, false, false), Some(1));
    assert_eq!(launcher(vec![tank(0.0, 15.0)], Some(0), true, true), Some(1));
}
#[test]
fn the_2004_cone_takes_a_hull_by_the_ball_about_it() {
    // 15 m out the cone is 1.57 m wide: with the hull's 6 m, 7.57 m.
    assert_eq!(launcher(vec![tank(7.5, 15.0)], None, false, false), Some(1));
    assert_eq!(launcher(vec![tank(7.7, 15.0)], None, false, false), None);
    assert_eq!(launcher(vec![tank(0.0, -1.0)], None, false, false), None, "behind");
    // The range too is to the hull's ball.
    assert_eq!(launcher(vec![tank(0.0, 180.9)], None, false, false), Some(1));
    assert_eq!(launcher(vec![tank(0.0, 181.1)], None, false, false), None);
}
#[test]
fn a_2004_hulls_ball_is_half_its_boxs_diagonal_about_the_boxs_middle() {
    struct Hull(BoxVolume);
    impl Targets for Hull {
        type Key = usize;
        fn count(&self) -> usize {
            2
        }
        fn key(&self, i: usize) -> usize {
            i
        }
        fn facts(&mut self, key: usize) -> Facts {
            Facts { alive: true, seated: false, exposed: false, health: 1.0, team: key as f64, category: VEHICLE, kind: 0.0, position: Vector3::default() }
        }
        // The broad sphere is far larger than the box's own ball.
        fn volume(&mut self, _: usize) -> Volume {
            Volume { center: Vector3::default(), radius: 50.0, hull: Some(self.0) }
        }
        fn relation(&self, _: f64, _: f64) -> f64 {
            -1.0
        }
        fn sight(&mut self, _: &Vector3, _: &Vector3, _: usize) -> bool {
            true
        }
    }
    // A box 2 by 2 by 1, its middle 1 m above its root: a ball of 1.5 m.
    let pick = |x: f64| {
        let mut matrix = Matrix4::default();
        matrix.set_position_v3(&Vector3::new(x, -1.0, 10.0));
        let mut world = Hull(BoxVolume { min: Vector3::new(-1.0, 0.0, -0.5), max: Vector3::new(1.0, 2.0, 0.5), matrix });
        let rule = Lock { range: 100.0, on_angle: 0.0, off_angle: 10.0, relation_mask: 1, category_mask: 1 << VEHICLE };
        targeting::lock_pick_swbf1(&mut world, &rule, rule.range, &Vector3::default(), &Vector3::new(0.0, 0.0, 1.0), 0, 0.0, None, false, false)
    };
    assert_eq!(pick(1.45), Some(1));
    assert_eq!(pick(1.55), None);
}
#[test]
fn a_2004_lock_goes_to_the_lowest_score_and_a_soldier_in_front_stops_it() {
    assert_eq!(launcher(vec![tank(3.0, 40.0), tank(0.5, 60.0)], None, false, false), Some(2), "nearer the line");
    assert_eq!(launcher(vec![tank(0.0, 60.0), tank(0.0, 40.0)], None, false, false), Some(2), "nearer");
    // A soldier of either side nearer the line of aim than the hull behind.
    for team in [1.0, 2.0] {
        let man = || thing(0.0, 10.0, 0.9, team, PERSON);
        assert_eq!(launcher(vec![tank(0.0, 40.0), man()], None, false, false), None);
        // Behind cover he is no rival, nor off to the side.
        assert_eq!(launcher(vec![tank(0.0, 40.0), Thing { seen: false, ..man() }], None, false, false), Some(1));
        assert_eq!(launcher(vec![tank(0.0, 40.0), thing(1.8, 10.0, 0.9, team, PERSON)], None, false, false), Some(1));
        // A lock in progress is not lost to him, and a finished one neither.
        assert_eq!(launcher(vec![tank(0.0, 40.0), man()], Some(1), false, false), Some(1));
        assert_eq!(launcher(vec![tank(0.0, 40.0), man()], Some(1), true, false), Some(1));
    }
    // A friendly hull in front stops it too: it is met among the large things, in their order.
    assert_eq!(launcher(vec![thing(0.0, 20.0, 6.0, 1.0, VEHICLE), tank(0.0, 40.0)], None, false, false), None);
}
#[test]
fn a_2004_target_past_the_lock_range_still_competes_as_far_as_the_rounds_reach() {
    let far = |reach: f64, x: f64| launcher_to(reach, vec![tank(x, 170.0), tank(0.0, 200.0)], None, false, false);
    assert_eq!(far(175.0, 4.0), Some(1), "the rounds go no further");
    assert_eq!(far(440.0, 4.0), None, "the farther one is nearer the line and cannot be locked");
    assert_eq!(far(440.0, 0.5), Some(1), "as near the line, the nearer one leads");
    assert_eq!(launcher_to(440.0, vec![tank(4.0, 170.0), tank(0.0, 450.0)], None, false, false), Some(1), "out of reach");
    // A finished lock is let go past the lock range, before another is looked for.
    let left = |current| launcher_to(440.0, vec![tank(0.0, 190.0), tank(0.0, 100.0)], current, true, false);
    assert_eq!((left(Some(1)), left(None)), (None, Some(2)));
}
#[test]
fn a_2004_lock_holds_in_its_release_cone_and_an_unfinished_one_with_the_trigger_held() {
    // 40 m out: 4.19 + 6 m to begin a lock, 6.98 + 6 m to keep a finished one.
    let aside = || vec![tank(12.0, 40.0), tank(0.0, 100.0)];
    assert_eq!(launcher(aside(), None, false, false), Some(2));
    assert_eq!(launcher(aside(), Some(1), true, false), Some(1), "finished, whatever else is there");
    assert_eq!(launcher(aside(), Some(1), false, false), Some(2));
    // Held, the unfinished lock's cone opens, but a better target still takes it.
    let alone = |x: f64, held: bool| launcher(vec![tank(x, 40.0)], Some(1), false, held);
    assert_eq!((alone(12.0, false), alone(12.0, true)), (None, Some(1)));
    assert_eq!((alone(41.0, true), alone(42.0, true)), (Some(1), None));
    assert_eq!(launcher(aside(), Some(1), false, true), Some(2));
    // Nothing keeps a target that went out of sight.
    let hidden = || vec![Thing { seen: false, ..tank(0.0, 40.0) }];
    assert_eq!(launcher(hidden(), Some(1), true, false), None);
}
