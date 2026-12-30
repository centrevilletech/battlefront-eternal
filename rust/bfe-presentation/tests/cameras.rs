use bfe_presentation::{
    cameras::{math::V8, Cast, Content, Phase},
    layout::{
        self, camera_command as c, camera_command_kind as k, camera_frame as f,
        camera_limits as limits, camera_output as o,
    },
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use three::Vector3;
struct Count;
// Per thread: tests run in parallel, and only the tracked frame counts.
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}
fn tracking() -> bool {
    TRACK.try_with(Cell::get).unwrap_or(false)
}
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if tracking() {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if tracking() {
            ALLOCS.with(|n| n.set(n.get() + 1));
        }
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static ALLOCATOR: Count = Count;

struct World {
    casts: usize,
    random: usize,
    wall: bool,
}
impl Cast for World {
    fn cast(&mut self, _p: Vector3, _d: Vector3, far: f64, _static_only: bool) -> Option<f64> {
        self.casts += 1;
        if self.wall {
            Some(far * 0.5)
        } else {
            None
        }
    }
    fn random(&mut self) -> f64 {
        self.random += 1;
        0.25
    }
}
fn fixture() -> Phase {
    let mut p = Phase::new(Content::default());
    let a = &mut p.input;
    a[f::VERSION] = layout::VERSION as f64;
    a[f::DT] = 1.0 / 60.0;
    a[f::ZOOM] = 1.0;
    a[f::RESPONSIVE] = 1.0;
    a[f::CAMERA_QUATERNION + 3] = 1.0;
    a[f::CAMERA_UP + 1] = 1.0;
    a[f::CAMERA_FOV] = 65.0;
    a[f::CAMERA_ASPECT] = 16.0 / 9.0;
    a[f::CAMERA_NEAR] = 0.1;
    a[f::CAMERA_FAR] = 1000.0;
    a[f::VEHICLE_ID] = 1.0;
    a[f::VEHICLE_HEALTH] = 100.0;
    a[f::VEHICLE_DRAWN + 3] = 1.0;
    a[f::VEHICLE_FLIGHT_FRAME + 3] = 1.0;
    a[f::VEHICLE_DIRECTION + 2] = 1.0;
    a[f::VEHICLE_MAX_SPEED] = 20.0;
    for i in 0..4 {
        a[f::VEHICLE_FRAME + i * 5] = 1.0;
        a[f::VEHICLE_HULL + i * 5] = 1.0;
        a[f::TURRET_ROOT + i * 5] = 1.0;
    }
    a[f::SEAT_OFFSET + 2] = 4.0;
    a[f::SEAT_FIRST] = 1.0;
    a[f::SEAT_THIRD] = 1.0;
    a[f::SEAT_AIM] = 30.0;
    a[f::SEAT_RATES..f::SEAT_RATES + 6].fill(30.0);
    a[f::TURRET_UP + 1] = 1.0;
    a[f::SEAT_UP + 1] = 1.0;
    a[f::TURRET_CANONICAL_DIRECTION] = 1.0;
    a[f::CANONICAL_DIRECTION] = 1.0;
    a[f::TURRET_DIRECTION + 2] = 1.0;
    a[f::TURRET_OFFSET + 2] = 4.0;
    a[f::TURRET_FIRST] = 1.0;
    a[f::TURRET_THIRD] = 1.0;
    a[f::TURRET_RATES..f::TURRET_RATES + 6].fill(30.0);
    a[f::REMOTE_ZOOM] = 1.0;
    a[f::DEATH_HFOV] = 1.0;
    p
}
#[test]
fn camera_priority_is_exclusive_and_spawn_overrides_after_the_pre_shake_record() {
    let mut p = fixture();
    let mut world = World {
        casts: 0,
        random: 0,
        wall: false,
    };
    p.input[f::VEHICLE_ACTIVE] = 1.0;
    p.input[f::TURRET_ACTIVE] = 1.0;
    p.frame::<V8, _>(&mut world);
    assert_eq!(p.output[o::MODE], 3.0);
    p.input[f::REMOTE_ACTIVE] = 1.0;
    p.frame::<V8, _>(&mut world);
    assert_eq!(p.output[o::MODE], 2.0);
    p.input[f::DEATH_ACTIVE] = 1.0;
    p.frame::<V8, _>(&mut world);
    assert_eq!(p.output[o::MODE], 1.0);
    p.input[f::HAS_SHOT] = 1.0;
    p.input[f::SHOT_POSITION] = 99.0;
    p.input[f::SHOT_QUATERNION + 3] = 1.0;
    p.frame::<V8, _>(&mut world);
    assert_eq!(p.output[o::POSITION], 99.0);
    assert_ne!(p.output[o::PRE_POSITION], 99.0);
    // A death still decays shakes, but never asks the cosmetic stream for
    // turns. A spawn shot also leaves the underlying camera handoff intact.
    p.input[f::COMMANDS] = 1.0;
    p.commands[c::KIND] = k::ADD_SHAKE as f64;
    p.commands[c::AMOUNT] = 1.0;
    p.commands[c::LENGTH] = 0.5;
    p.frame::<V8, _>(&mut world);
    assert_eq!(world.random, 0);
    assert_eq!(p.output[o::SHAKE_TOTAL], 1.0);
}

#[test]
fn a_moving_bike_keeps_its_chase_distance_across_uneven_frames() {
    let mut p = fixture();
    let mut world = World { casts: 0, random: 0, wall: false };
    p.set_authored_pilot_chase(true);
    p.input[f::VEHICLE_ACTIVE] = 1.;
    p.input[f::VEHICLE_BIKE] = 1.;
    p.input[f::VEHICLE_HUMAN] = 1.;
    // The pilot's camera rides behind the hull at TrackCenter, with no extra offset.
    p.input[f::SEAT_CENTER + 1] = 2.;
    p.input[f::SEAT_CENTER + 2] = -5.5;
    p.input[f::SEAT_OFFSET + 2] = 0.;
    let speed = 36.;
    p.input[f::VEHICLE_MAX_SPEED] = speed;
    p.input[f::VEHICLE_VELOCITY + 2] = speed;
    let mut z = 0.;
    let mut ride = |dt: f64| {
        p.input[f::DT] = dt;
        z += speed * dt;
        p.input[f::VEHICLE_POSITION + 2] = z;
        p.input[f::SEAT_POSITION + 2] = z;
        p.input[f::VEHICLE_HULL + 14] = z;
        p.frame::<V8, _>(&mut world);
        p.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&p.output[o::POSITION..o::POSITION + 3]);
        p.input[f::CAMERA_QUATERNION..f::CAMERA_QUATERNION + 4].copy_from_slice(&p.output[o::QUATERNION..o::QUATERNION + 4]);
        z - p.output[o::POSITION + 2]
    };

    // Let the camera settle at 60 Hz, then vary only the time between pictures.
    assert_eq!(ride(0.), 5.5);
    for _ in 0..60 {
        ride(1. / 60.);
    }
    let steady = ride(1. / 60.);
    assert!(steady > 5.5);
    for dt in [1. / 120., 1. / 40., 1. / 144., 1. / 30.] {
        let gap = ride(dt);
        assert!((gap - steady).abs() < 1e-6, "frame {dt} s changed chase distance from {steady} to {gap} m");
    }
}

#[test]
fn recon_chase_turns_about_the_drawn_droid_even_across_sideways_corrections() {
    use bfe_presentation::cameras::soldier::{Def, Section};
    let mut p = fixture();
    let mut world = World { casts: 0, random: 0, wall: false };
    let section = Section { center: [0., 0.5, 0.], offset: [0., -0.25, 1.5], tilt: 0., ..Default::default() };
    let id = p.add_definition(Def { sections: [section; 6], ..Default::default() }).unwrap();
    p.set_responsive_remote(true);
    p.input[f::REMOTE_ACTIVE] = 1.;
    p.input[f::REMOTE_DEF] = id as f64;
    p.input[f::REMOTE_RESET] = 1.;
    p.frame::<V8, _>(&mut world);
    p.input[f::REMOTE_RESET] = 0.;
    // The previous picture feeds the next camera. A second filter on the
    // boom or on yaw would leave the pivot to one side after these turns.
    for (x, yaw, pitch, wall) in [(1., 1.5, 0.35, false), (-1., -3.1, -0.25, true), (0.5, 3.1, 0., false)] {
        p.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&p.output[o::POSITION..o::POSITION + 3]);
        p.input[f::CAMERA_QUATERNION..f::CAMERA_QUATERNION + 4].copy_from_slice(&p.output[o::QUATERNION..o::QUATERNION + 4]);
        p.input[f::REMOTE_FEET] = x;
        p.input[f::REMOTE_YAW] = yaw;
        p.input[f::REMOTE_PITCH] = pitch;
        world.wall = wall;
        ALLOCS.with(|n| n.set(0));
        TRACK.with(|b| b.set(true));
        p.frame::<V8, _>(&mut world);
        TRACK.with(|b| b.set(false));
        assert_eq!(ALLOCS.with(Cell::get), 0);
        let view = &p.output[o::INVERSE..o::INVERSE + 16];
        let side = view[0] * x + view[4] * 0.5 + view[12];
        let depth = -(view[2] * x + view[6] * 0.5 + view[14]);
        assert!(side.abs() < 1e-10, "droid drifted sideways by {side}");
        assert!(depth > 0. && depth <= 1.500001);
        assert!((view[2] + yaw.sin() * pitch.cos()).abs() < 1e-10);
        assert!((view[6] + pitch.sin()).abs() < 1e-10);
        if wall { assert!(depth < 1.); }
    }
    p.input[f::REMOTE_FIRST] = 1.;
    p.input[f::REMOTE_HAS_EYE] = 1.;
    p.input[f::REMOTE_EYE..f::REMOTE_EYE + 3].copy_from_slice(&[0.5, 1., 0.]);
    p.input[f::REMOTE_ZOOM] = 3.;
    p.frame::<V8, _>(&mut world);
    assert_eq!(&p.output[o::POSITION..o::POSITION + 3], &[0.5, 1., 0.]);
    assert_eq!(p.output[o::REMOTE_FRESH], 1.);
    p.input[f::REMOTE_ACTIVE] = 0.;
    p.input[f::SOLDIER_RESET] = 1.;
    p.frame::<V8, _>(&mut world);
    assert_ne!(p.output[o::MODE], 2.);
}

#[test]
fn excessive_cold_tables_preserve_admitted_ids_and_a_usable_frame() {
    use bfe_presentation::cameras::{soldier, spawn};
    let content = Content {
        definitions: (0..limits::DEFINITIONS + 64)
            .map(|_| soldier::Def::default())
            .collect(),
        spawn_shots: (0..limits::SPAWN_SHOTS + 64)
            .map(|_| spawn::Shot {
                position: [0.0; 3],
                quaternion: [0.0, 0.0, 0.0, 1.0],
            })
            .collect(),
        ..Content::default()
    };
    let mut p = Phase::new(content);
    assert!(p.add_definition(soldier::Def::default()).is_none());
    let index = p.show_shot(1e30);
    assert!(index >= 0 && (index as usize) < limits::SPAWN_SHOTS);
    let revision = p.director.revision();
    assert_eq!(p.show_shot(f64::NAN), -1);
    let initial = fixture();
    p.input.copy_from_slice(&initial.input);
    p.input[f::SOLDIER_DEF] = -1.0;
    p.input[f::HAS_SHOT] = 1.0;
    p.input[f::DIRECTOR] = 1.0;
    p.input[f::DIRECTOR_REVISION] = revision as f64;
    let mut world = World {
        casts: 0,
        random: 0,
        wall: false,
    };
    p.frame::<V8, _>(&mut world);
    assert_eq!(p.output[o::STATUS], 0.0);
    assert!(p.output[o::SKIPPED] >= 129.0);
    assert!(p.output[o::MATRIX..o::MATRIX + 16]
        .iter()
        .all(|x| x.is_finite()));
}

#[test]
fn death_radius_keeps_the_original_hypot_argument_count() {
    use bfe_presentation::cameras::math::Math;
    // DeathShot.begin's distant incoming view exposes the compensation left
    // by the second squared component. A third zero changes the last bit.
    let x = -5.69339564426776;
    let z = 119.59428479214932;
    assert_eq!(V8::hypot2(x, z).to_bits(), 119.7297277575953f64.to_bits());
    assert_ne!(V8::hypot2(x, z).to_bits(), V8::hypot(x, z, 0.0).to_bits());
}

// A droideka's chase camera trails its place behind a ball rolling at 13 m/s
// and, when the ball stops dead (it unfolds), glides to rest over a few
// frames instead of stopping with it; sideways it never trails.
#[test]
fn a_droideka_camera_glides_to_rest_when_its_ball_stops_dead() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};
    let (def, motion) = (soldier::Def::default(), Motion::default());
    let mut world = World { casts: 0, random: 0, wall: false };
    let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 1.5, near: 0.3, far: 1000. };
    let mut camera = soldier::Soldier::new();
    let input = |z: f64| soldier::Input {
        feet: Vector3::new(0., 0., z), yaw: 0., pitch: 0., posture: 0, zoom: 1., first: false, responsive: true, eye: None, crouch: 0., follow: 27., rise: 0., tension: 0.,
    };
    let dt = 1. / 60.;
    let mut z = 0.;
    for _ in 0..120 {
        z += 13. * dt;
        camera.frame::<V8, _>(dt, &input(z), &def, &motion, &mut cam, &mut world);
    }
    let rest = |cam: &Camera| cam.p.z - z;
    let mut gaps = vec![rest(&cam)];
    for _ in 0..12 {
        camera.frame::<V8, _>(dt, &input(z), &def, &motion, &mut cam, &mut world);
        gaps.push(rest(&cam));
        assert!(cam.p.x.abs() < 1e-9, "sideways {}", cam.p.x);
    }
    for _ in 0..60 {
        camera.frame::<V8, _>(dt, &input(z), &def, &motion, &mut cam, &mut world);
    }
    let settled = rest(&cam);
    // Over a third of a metre further back while rolling; then every frame closes part of the gap, less each time.
    assert!(gaps[0] < settled - 0.3, "it trails while rolling: {gaps:?}, settled {settled}");
    let steps: Vec<f64> = gaps.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(steps.iter().all(|step| *step > 0.0) && steps.windows(2).all(|pair| pair[1] < pair[0]), "{steps:?}");
    assert!((gaps[12] - settled).abs() < 0.01, "at rest behind the body within 12 frames: {gaps:?}, settled {settled}");
}

// A 2004 soldier's jump, Enhanced: the camera's height climbs after him on the way up,
// so he rises up the screen, and closes on him as he comes back down; it never
// hangs above him, so he lands on his place with no dip. Across and along the
// ground (a dive, a run that turns) it keeps up at once; turning is never trailed.
#[test]
fn the_enhanced_2004_soldier_camera_trails_his_jump_only_and_never_hangs_above_him() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};
    let (def, motion) = (soldier::Def::default(), Motion::default());
    let mut world = World { casts: 0, random: 0, wall: false };
    let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 1.5, near: 0.3, far: 1000. };
    let mut camera = soldier::Soldier::new();
    let input = |x: f64, y: f64, yaw: f64| soldier::Input {
        feet: Vector3::new(x, y, 0.), yaw, pitch: 0., posture: 0, zoom: 1., first: false, responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension: 0.,
    };
    let dt = 1. / 60.;
    camera.frame::<V8, _>(dt, &input(0., 0., 0.), &def, &motion, &mut cam, &mut world);
    let rest = cam.p;
    // Take-off at 8 m/s under 18 m/s/s.
    let (mut gaps, mut t) = (Vec::new(), 0.0);
    loop {
        t += dt;
        let y: f64 = (8. * t - 9. * t * t).max(0.);
        camera.frame::<V8, _>(dt, &input(0., y, 0.), &def, &motion, &mut cam, &mut world);
        assert!(cam.p.x.abs() < 1e-9 && (cam.p.z - rest.z).abs() < 1e-9, "no trail where he does not move");
        gaps.push(cam.p.y - (rest.y + y));
        if y == 0. {
            break;
        }
    }
    let low = gaps.iter().cloned().fold(0., f64::min);
    assert!(low < -0.3, "the camera trails him on the way up: {low}");
    assert!(gaps.iter().all(|gap| *gap <= 1e-12), "never above him: {gaps:?}");
    assert!(gaps.last().unwrap().abs() < 1e-12, "lands on his place: {gaps:?}");
    // A side dive at 7.65 m/s for 0.85 s, then a run that turns as it goes:
    // across and along the ground the camera keeps up at once, so the body
    // never slides across the view (it did by up to a metre, online too).
    let mut x = 0.;
    for _ in 0..51 {
        x += 7.65 * dt;
        camera.frame::<V8, _>(dt, &input(x, 0., 0.), &def, &motion, &mut cam, &mut world);
        assert!(((rest.x + x) - cam.p.x).abs() < 1e-9 && (cam.p.z - rest.z).abs() < 1e-9, "no trail across the ground");
    }
    let (mut z, mut yaw) = (0_f64, 0_f64);
    let at = |x: f64, z: f64, yaw: f64| soldier::Input { feet: Vector3::new(x, 0., z), ..input(0., 0., yaw) };
    for _ in 0..120 {
        yaw += 0.02;
        x += 6. * dt * yaw.sin();
        z += 6. * dt * yaw.cos();
        camera.frame::<V8, _>(dt, &at(x, z, yaw), &def, &motion, &mut cam, &mut world);
        // Where a camera with no history puts the eye for the same soldier.
        let (mut untrailed, mut fresh) = (cam, soldier::Soldier::new());
        fresh.frame::<V8, _>(dt, &at(x, z, yaw), &def, &motion, &mut untrailed, &mut world);
        assert!(untrailed.p.distance_to(&cam.p) < 1e-9, "running and turning, the eye keeps to the body: {}", untrailed.p.distance_to(&cam.p));
    }
    // Turning on the spot moves the camera round him at once.
    for _ in 0..300 {
        camera.frame::<V8, _>(dt, &input(x, 0., 0.), &def, &motion, &mut cam, &mut world);
    }
    camera.frame::<V8, _>(dt, &input(x, 0., 1.0), &def, &motion, &mut cam, &mut world);
    let at_once = cam.p;
    camera.frame::<V8, _>(dt, &input(x, 0., 1.0), &def, &motion, &mut cam, &mut world);
    assert!(at_once.distance_to(&cam.p) < 1e-9, "turning is not trailed");
}

// The 2004 soldier's tether, Classic: the camera's place eases to where the soldier and
// his aim put it, so running and turning both show a short lag that closes.
// The view eases to the aim too, faster; a zoomed camera keeps up at once.
#[test]
fn a_2004_soldier_camera_is_tethered_in_movement_and_turning() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};
    let (def, motion) = (soldier::Def::default(), Motion::default());
    let mut world = World { casts: 0, random: 0, wall: false };
    let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 1.5, near: 0.3, far: 1000. };
    let mut camera = soldier::Soldier::new();
    camera.chase = Some(1.);
    let input = |x: f64, yaw: f64, zoom: f64| soldier::Input {
        feet: Vector3::new(x, 0., 0.), yaw, pitch: 0., posture: 0, zoom, first: false, responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension: 15.,
    };
    let dt = 1. / 60.;
    camera.frame::<V8, _>(dt, &input(0., 0., 1.), &def, &motion, &mut cam, &mut world);
    let rest = cam.p;
    // A side run at 6 m/s settles to a steady trail, then closes once he stops.
    let mut x = 0.;
    for _ in 0..90 {
        x += 6. * dt;
        camera.frame::<V8, _>(dt, &input(x, 0., 1.), &def, &motion, &mut cam, &mut world);
    }
    let trail = rest.x + x - cam.p.x;
    assert!(trail > 0.3 && trail < 0.4, "running trail {trail}");
    for _ in 0..60 {
        camera.frame::<V8, _>(dt, &input(x, 0., 1.), &def, &motion, &mut cam, &mut world);
    }
    assert!((rest.x + x - cam.p.x).abs() < 0.001, "closes after stopping");
    // A turn: the view and the place both take a few frames.
    let before = cam;
    camera.frame::<V8, _>(dt, &input(x, 1., 1.), &def, &motion, &mut cam, &mut world);
    let (mut wanted, mut fresh) = (cam, soldier::Soldier::new());
    fresh.chase = Some(1.);
    fresh.frame::<V8, _>(dt, &input(x, 1., 1.), &def, &motion, &mut wanted, &mut world);
    // At 30 a second a sixtieth closes 1 - e^-0.5 of the turn.
    let angle = |a: three::Quaternion, b: three::Quaternion| 2. * (a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w).abs().min(1.).acos();
    let share = angle(before.q, cam.q) / angle(before.q, wanted.q);
    assert!((share - (1. - (-0.5_f64).exp())).abs() < 0.01, "the view eases: {share}");
    let (moved, left) = (before.p.distance_to(&cam.p), cam.p.distance_to(&wanted.p));
    assert!(moved > 0.1 && left > moved, "moved {moved}, left {left}");
    // Zooming takes the place at once.
    camera.frame::<V8, _>(dt, &input(x, 1., 2.), &def, &motion, &mut cam, &mut world);
    fresh.reset(&def);
    fresh.frame::<V8, _>(dt, &input(x, 1., 2.), &def, &motion, &mut wanted, &mut world);
    assert!(cam.p.distance_to(&wanted.p) < 1e-9, "no trail when zoomed");
}

// The tether works both ways: he climbs up the screen as he leaves the ground,
// and lands below his place before the camera comes down to him. What is left
// to close does not depend on the frame rate, and closes half as fast prone.
#[test]
fn a_2004_soldier_camera_trails_a_jump_up_and_down_at_any_frame_rate() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};
    let (def, motion) = (soldier::Def::default(), Motion::default());
    let mut world = World { casts: 0, random: 0, wall: false };
    let input = |x: f64, y: f64, posture: usize| soldier::Input {
        feet: Vector3::new(x, y, 0.), yaw: 0., pitch: 0., posture, zoom: 1., first: false, responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension: 15.,
    };
    for hz in [30., 60., 144.] {
        let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 1.5, near: 0.3, far: 1000. };
        let mut camera = soldier::Soldier::new();
        camera.chase = Some(1.);
        camera.frame::<V8, _>(1. / hz, &input(0., 0., 0), &def, &motion, &mut cam, &mut world);
        let rest = cam.p;
        // Take-off at 8 m/s under 18 m/s/s.
        let (mut low, mut high, mut t, mut y) = (0_f64, 0_f64, 0., 1.);
        while y > 0. {
            t += 1. / hz;
            y = (8. * t - 9. * t * t).max(0.);
            camera.frame::<V8, _>(1. / hz, &input(0., y, 0), &def, &motion, &mut cam, &mut world);
            let gap = cam.p.y - rest.y - y;
            (low, high) = (low.min(gap), high.max(gap));
        }
        assert!((-0.4..-0.25).contains(&low), "{hz} Hz: behind him on the way up: {low}");
        assert!((0.25..0.45).contains(&high), "{hz} Hz: above him on the way down: {high}");
        for (posture, rate) in [(0, 15.), (2, 7.5)] {
            camera.reset(&def);
            camera.frame::<V8, _>(1. / hz, &input(0., 0., posture), &def, &motion, &mut cam, &mut world);
            for _ in 0..(hz / 6.) as usize {
                camera.frame::<V8, _>(1. / hz, &input(1., 0., posture), &def, &motion, &mut cam, &mut world);
            }
            let left = 1. - cam.p.x;
            assert!((left - (-rate / 6_f64).exp()).abs() < 1e-9, "{hz} Hz posture {posture}: {left} left");
        }
    }
}

/// The 2004 soldier through the whole camera phase, as the client drives it.
struct Walk {
    phase: Phase,
    world: World,
    time: f64,
}
impl Walk {
    fn new(classic: bool) -> Self {
        let mut phase = fixture();
        phase.add_definition(soldier::Def::default());
        phase.set_chase_scale(0, 1.);
        phase.input[f::HAS_EYE] = 1.;
        phase.input[f::SOLDIER_CLASSIC] = classic as u8 as f64;
        Self { phase, world: World { casts: 0, random: 0, wall: false }, time: 0. }
    }
    /// One frame of a run that turns, looks up and down and jumps.
    fn step(&mut self) -> [f64; o::STRIDE] {
        let dt = 1. / 60.;
        self.time += dt;
        let (t, x) = (self.time, &mut self.phase.input);
        x[f::DT] = dt;
        x[f::FEET..f::FEET + 3].copy_from_slice(&[6. * t, (8. * (t % 1.2) - 9. * (t % 1.2).powi(2)).max(0.), 3. * (2. * t).sin()]);
        x[f::YAW] = 3. * (2. * t).sin();
        x[f::PITCH] = 0.3 * (3. * t).sin();
        self.phase.frame::<V8, _>(&mut self.world);
        let out: [f64; o::STRIDE] = std::array::from_fn(|i| self.phase.output[i]);
        self.phase.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&out[o::POSITION..o::POSITION + 3]);
        self.phase.input[f::CAMERA_QUATERNION..f::CAMERA_QUATERNION + 4].copy_from_slice(&out[o::QUATERNION..o::QUATERNION + 4]);
        self.phase.input[f::CAMERA_FOV] = out[o::FOV];
        out
    }
}
use bfe_presentation::cameras::soldier;
fn eye(out: &[f64; o::STRIDE]) -> Vector3 {
    Vector3::new(out[o::POSITION], out[o::POSITION + 1], out[o::POSITION + 2])
}
fn turned(a: &[f64; o::STRIDE], b: &[f64; o::STRIDE]) -> f64 {
    2. * (0..4).map(|i| a[o::QUATERNION + i] * b[o::QUATERNION + i]).sum::<f64>().abs().min(1.).acos()
}

// The setting changes in mid-run, mid-turn and mid-jump: each way the picture
// goes on from where it was, and then follows the chosen camera exactly.
#[test]
fn switching_the_foot_camera_in_battle_never_jumps() {
    for at in [41, 55, 70, 97, 130] {
        for to_classic in [true, false] {
            let (mut switched, mut stays, mut chosen) = (Walk::new(!to_classic), Walk::new(!to_classic), Walk::new(to_classic));
            let mut last = switched.step();
            stays.step();
            chosen.step();
            for frame in 1..240 {
                if frame == at {
                    switched.phase.input[f::SOLDIER_CLASSIC] = to_classic as u8 as f64;
                }
                let (now, was, target) = (switched.step(), stays.step(), chosen.step());
                if frame < at {
                    assert_eq!(now, was, "the other camera until the switch");
                } else if frame < at + 30 {
                    // A frame goes no farther than the two cameras' own steps and a share of the way between them.
                    let gap = eye(&was).distance_to(&eye(&target));
                    let step = eye(&now).distance_to(&eye(&last));
                    assert!(step < 0.45 + 0.4 * gap, "frame {frame} from {at}: the eye went {step} m, the cameras are {gap} m apart");
                    assert!(turned(&now, &last) < 0.17, "frame {frame} from {at}: the view turned {}", turned(&now, &last));
                    if frame == at {
                        let left = eye(&now).distance_to(&eye(&target));
                        assert!(gap < 0.2 || left > 0.4 * gap, "not at once: {left} of {gap} m left");
                    }
                } else if frame > at + 90 {
                    assert!(eye(&now).distance_to(&eye(&target)) < 1e-3 && turned(&now, &target) < 1e-3, "frame {frame} from {at}: not on the chosen camera");
                    if !to_classic {
                        assert_eq!(now, target, "Enhanced is exactly Enhanced again");
                    }
                }
                last = now;
            }
        }
    }
}

// The setting is only for a 2004 soldier seen from behind: every other view
// draws the same picture with it on or off.
#[test]
fn the_foot_camera_setting_leaves_every_other_view_alone() {
    type Select = fn(&mut Phase);
    let views: [(&str, Select); 8] = [
        ("first person", |p| p.input[f::OWN_EYES] = 1.),
        ("droideka", |p| p.input[f::EYE_KIND] = bfe_presentation::layout::camera_eye::DROIDEKA as f64),
        ("2005 soldier", |p| p.set_near_clearance(true)),
        ("recon droid", |p| p.input[f::REMOTE_ACTIVE] = 1.),
        ("vehicle", |p| p.input[f::VEHICLE_ACTIVE] = 1.),
        ("turret", |p| p.input[f::TURRET_ACTIVE] = 1.),
        ("death", |p| p.input[f::DEATH_ACTIVE] = 1.),
        ("spawn screen", |p| {
            p.input[f::HAS_SHOT] = 1.;
            p.input[f::SHOT_QUATERNION + 3] = 1.;
        }),
    ];
    for (name, select) in views {
        let (mut enhanced, mut classic) = (Walk::new(false), Walk::new(true));
        select(&mut enhanced.phase);
        select(&mut classic.phase);
        for frame in 0..120 {
            let (a, b) = (enhanced.step(), classic.step());
            // The spawn screen covers the soldier's camera, which goes on behind it.
            let drawn = if name == "spawn screen" { o::POSITION..o::PRE_POSITION } else { 0..o::STRIDE };
            assert_eq!(a[drawn.clone()], b[drawn], "{name}, frame {frame}");
        }
    }
    // And seen from behind, on foot, it does change it.
    let (mut enhanced, mut classic) = (Walk::new(false), Walk::new(true));
    assert!((0..60).any(|_| enhanced.step() != classic.step()));
}

struct BoxWorld {
    boxes: Vec<([f64; 3], [f64; 3])>,
}
impl BoxWorld {
    fn segment_hits_before(&self, a: Vector3, b: Vector3, eps: f64) -> bool {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let dz = b.z - a.z;
        let len = (dx * dx + dy * dy + dz * dz).sqrt();
        if len <= eps {
            return false;
        }
        let d = Vector3::new(dx / len, dy / len, dz / len);
        self.cast_const(a, d, len - eps).is_some()
    }
    fn cast_const(&self, o: Vector3, d: Vector3, far: f64) -> Option<f64> {
        let mut best: Option<f64> = None;
        for (lo, hi) in &self.boxes {
            let mut tmin = 0.0_f64;
            let mut tmax = far;
            let orig = [o.x, o.y, o.z];
            let dir = [d.x, d.y, d.z];
            let mut hit = true;
            for axis in 0..3 {
                if dir[axis].abs() < 1e-12 {
                    if orig[axis] < lo[axis] || orig[axis] > hi[axis] {
                        hit = false;
                        break;
                    }
                } else {
                    let inv = 1.0 / dir[axis];
                    let mut t1 = (lo[axis] - orig[axis]) * inv;
                    let mut t2 = (hi[axis] - orig[axis]) * inv;
                    if t1 > t2 {
                        std::mem::swap(&mut t1, &mut t2);
                    }
                    tmin = tmin.max(t1);
                    tmax = tmax.min(t2);
                    if tmin > tmax {
                        hit = false;
                        break;
                    }
                }
            }
            if hit && tmax >= 1e-6 && tmin <= far {
                let t = if tmin > 1e-6 { tmin } else { tmax };
                if t <= far && best.is_none_or(|b| t < b) {
                    best = Some(t);
                }
            }
        }
        best
    }
}
impl Cast for BoxWorld {
    fn cast(&mut self, p: Vector3, d: Vector3, far: f64, _static_only: bool) -> Option<f64> {
        self.cast_const(p, d, far)
    }
}

#[test]
fn swbf2_soldier_camera_round_robin_rays_and_frame_filter() {
    use bfe_presentation::cameras::{
        math::{rotate, DEG},
        motion::Motion,
        soldier, Camera,
    };

    struct ScriptedCast {
        calls: Vec<(Vector3, Vector3, f64)>,
        reply: Option<f64>,
    }
    impl Cast for ScriptedCast {
        fn cast(&mut self, origin: Vector3, direction: Vector3, far: f64, _static_only: bool) -> Option<f64> {
            self.calls.push((origin, direction, far));
            self.reply
        }
    }

    let mut def = soldier::Def::default();
    def.sections[0] = soldier::Section {
        eye: [0.0, 2.0, 0.0],
        center: [0.0, 1.55, 0.0],
        offset: [0.0, 0.0, 4.6],
        tilt: 8.0 * DEG,
    };
    let motion = Motion::default();
    let mut cam = Camera {
        p: Vector3::new(0.0, 0.0, 0.0),
        q: three::Quaternion::default(),
        up: Vector3::new(0.0, 1.0, 0.0),
        fov: 65.0,
        aspect: 16.0 / 9.0,
        near: 0.3,
        far: 1000.0,
    };
    let mut camera = soldier::Soldier::new();
    camera.near_clearance = true;
    let input = soldier::Input {
        feet: Vector3::new(0.0, 0.0, 0.0),
        yaw: 0.0,
        pitch: 0.0,
        posture: 0,
        zoom: 1.0,
        first: false,
        responsive: true,
        eye: None,
        crouch: 0.0,
        follow: 0.0,
        rise: 0.0,
        tension: 0.0,
    };
    let dt = 1.0 / 60.0;
    let pivot = Vector3::new(0.0, 1.55, 0.0);
    let boom_len = 4.6;
    let seg = boom_len - cam.near;
    let mut world = ScriptedCast {
        calls: Vec::new(),
        reply: None,
    };

    // Five frames cast exactly one parallel ray per frame in round-robin order
    // over (0, 0), (+0.4, +0.4), (-0.4, +0.4), (+0.4, -0.4), (-0.4, -0.4),
    // each of length L - near.
    let expected_offsets = [
        (0.0, 0.0),
        (0.4, 0.4),
        (-0.4, 0.4),
        (0.4, -0.4),
        (-0.4, -0.4),
    ];
    for (frame, (ex, ey)) in expected_offsets.iter().enumerate() {
        world.calls.clear();
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
        assert_eq!(world.calls.len(), 1, "frame {frame}: expected 1 ray per frame");
        let (orig, _dir, far) = world.calls[0];
        assert!((far - seg).abs() < 1e-9, "frame {frame}: cast length {far} != {seg}");
        let right = rotate(Vector3::new(1.0, 0.0, 0.0), cam.q);
        let up = rotate(Vector3::new(0.0, 1.0, 0.0), cam.q);
        let dx = (orig.x - pivot.x) * right.x + (orig.y - pivot.y) * right.y + (orig.z - pivot.z) * right.z;
        let dy = (orig.x - pivot.x) * up.x + (orig.y - pivot.y) * up.y + (orig.z - pivot.z) * up.z;
        assert!(
            (dx - ex).abs() < 1e-9 && (dy - ey).abs() < 1e-9,
            "frame {frame}: offset ({dx:.3}, {dy:.3}) != ({ex}, {ey})"
        );
    }

    // Instant pull-in: a hit at fraction 0.20 pulls s straight to 0.20 and
    // places the eye at near + 0.20 * (L - near) from TrackCenter.
    world.reply = Some(0.20 * seg);
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    let d_pull = cam.p.distance_to(&pivot);
    assert!(
        (d_pull - (cam.near + 0.20 * seg)).abs() < 1e-9,
        "instant pull-in distance {d_pull} != {}",
        cam.near + 0.20 * seg
    );

    // Zero-distance hit (wall touching TrackCenter) keeps the eye at cam.near.
    world.reply = Some(0.0);
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    let d_min = cam.p.distance_to(&pivot);
    assert!(
        (d_min - cam.near).abs() < 1e-9,
        "minimum eye distance from TrackCenter {d_min} != near {}",
        cam.near
    );

    // Fill all 5 slots with 0.30 so min_frac rises to 0.30 (> s=0.0 + 0.15):
    // must ease out at 0.75/s (not snap), then hold once within 0.15 of s.
    world.reply = Some(0.30 * seg);
    // First 4 frames still have a 0.0 slot in the ring, so min_frac stays 0.0.
    for _ in 0..4 {
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
        assert!((cam.p.distance_to(&pivot) - cam.near).abs() < 1e-9);
    }
    // 5th frame replaces the last 0.0 slot -> min_frac = 0.30 > 0.0 + 0.15 -> eases by 0.75 * dt.
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    let s1 = (cam.p.distance_to(&pivot) - cam.near) / seg;
    assert!(
        (s1 - 0.75 * dt).abs() < 1e-9,
        "ease-out step {s1} != {}",
        0.75 * dt
    );

    // Advance until s reaches >= 0.15 (within 0.15 of min_frac=0.30): hold must freeze s.
    let mut prev_s = s1;
    for _ in 0..30 {
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
        prev_s = (cam.p.distance_to(&pivot) - cam.near) / seg;
    }
    assert!(
        prev_s >= 0.15 - 1e-9 && prev_s <= 0.15 + 0.75 * dt + 1e-9,
        "0.15 hold band should stop ease-out near 0.15, got s={prev_s}"
    );
    let held_s = prev_s;
    for _ in 0..10 {
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
        let s = (cam.p.distance_to(&pivot) - cam.near) / seg;
        assert!(
            (s - held_s).abs() < 1e-12,
            "hold band must keep s={held_s}, moved to {s}"
        );
    }

    // Clear all 5 slots to 1.0 (unobstructed): eases out at 0.75/s all the way
    // to 1.0 even once 1.0 - s <= 0.15.
    world.reply = None;
    for _ in 0..4 {
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    }
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    let s_clear_step = (cam.p.distance_to(&pivot) - cam.near) / seg;
    assert!(
        (s_clear_step - (held_s + 0.75 * dt)).abs() < 1e-9,
        "unobstructed recovery should resume at 0.75/s: {s_clear_step}"
    );
    for _ in 0..100 {
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    }
    assert!(
        (cam.p.distance_to(&pivot) - boom_len).abs() < 1e-9,
        "unobstructed camera must ease all the way back to full boom"
    );

    // Fresh reset discards stale obstructed slots and restores full reach.
    world.reply = Some(0.10 * seg);
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    assert!(cam.p.distance_to(&pivot) < 1.0);
    camera.reset(&def);
    world.reply = None;
    camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut world);
    assert!((cam.p.distance_to(&pivot) - boom_len).abs() < 1e-9);
}

#[test]
fn swbf2_soldier_camera_keeps_near_plane_in_front_of_hit_and_body_visible() {
    use bfe_presentation::cameras::{
        math::{add, plus, rotate, DEG},
        motion::Motion,
        soldier, Camera,
    };
    let mut def = soldier::Def::default();
    def.sections[0] = soldier::Section {
        eye: [0.0, 2.0, 0.0],
        center: [0.0, 1.55, 0.0],
        offset: [0.0, 0.0, 4.6],
        tilt: 8.0 * DEG,
    };
    let motion = Motion::default();
    let assert_game_properties = |world: &BoxWorld, feet: Vector3, cam: &Camera, check_near_center: bool, label: &str| {
        let pivot = add(feet, Vector3::new(0.0, 1.55, 0.0));
        let torso = add(feet, Vector3::new(0.0, 1.4, 0.0));
        let dpiv = cam.p.distance_to(&pivot);
        assert!(
            dpiv >= cam.near - 1e-9,
            "{label}: eye closer than near to TrackCenter: dpiv={dpiv:.4} < near={:.3}",
            cam.near
        );
        let fwd = rotate(Vector3::new(0.0, 0.0, -1.0), cam.q);
        let depth = (torso.x - cam.p.x) * fwd.x
            + (torso.y - cam.p.y) * fwd.y
            + (torso.z - cam.p.z) * fwd.z;
        assert!(
            depth >= cam.near - 1e-6,
            "{label}: standing body culled by near plane: depth={depth:.4} < near={:.3}",
            cam.near
        );
        if check_near_center {
            let near_center = plus(cam.p, fwd, cam.near);
            assert!(
                !world.segment_hits_before(pivot, near_center, 1e-6),
                "{label}: near-plane center lies behind wall hit (pivot={:.3},{:.3},{:.3}, near_center={:.3},{:.3},{:.3})",
                pivot.x, pivot.y, pivot.z, near_center.x, near_center.y, near_center.z
            );
        }
    };

    // Case 1: strafe-jump into a street wall at x <= 0 (with a protruding street pillar),
    // land beside it at x=0.36, sweep grazing angles 5..90 deg and back against wall.
    let mut street = BoxWorld {
        boxes: vec![
            ([-2.0, 0.0, -12.0], [0.0, 6.0, 12.0]),
            ([-0.2, 0.0, -3.2], [0.15, 6.0, -2.4]),
        ],
    };
    let mut cam = Camera {
        p: Vector3::new(0.0, 0.0, 0.0),
        q: three::Quaternion::default(),
        up: Vector3::new(0.0, 1.0, 0.0),
        fov: 65.0,
        aspect: 16.0 / 9.0,
        near: 0.3,
        far: 1000.0,
    };
    let mut camera = soldier::Soldier::new();
    camera.near_clearance = true;
    let dt = 1.0 / 60.0;
    for step in 0..210 {
        let t = step as f64 / 60.0;
        let x = if step < 45 {
            1.4 - (step as f64 / 45.0) * 1.04
        } else {
            0.36
        };
        let y = if step < 60 {
            let u = step as f64 / 60.0;
            4.0 * u * (1.0 - u) * 3.0
        } else {
            0.0
        };
        let yaw_deg = if step < 90 {
            5.0 + (step as f64 / 90.0) * 15.0
        } else {
            20.0 + ((step - 90) as f64 / 120.0) * 70.0
        };
        let z = if step < 90 { -t * 1.2 } else { -1.8 };
        let feet = Vector3::new(x, y, z);
        let input = soldier::Input {
            feet,
            yaw: yaw_deg * DEG,
            pitch: 0.0,
            posture: 0,
            zoom: 1.0,
            first: false,
            responsive: true,
            eye: None,
            crouch: 0.0,
            follow: 0.0,
            rise: 0.0,
            tension: 0.0,
        };
        TRACK.with(|f| f.set(true));
        let before = ALLOCS.with(Cell::get);
        camera.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut street);
        let after = ALLOCS.with(Cell::get);
        TRACK.with(|f| f.set(false));
        assert_eq!(after, before, "2005 chase camera frame must not allocate");
        // On every center-ray frame (step % 5 == 0), the center ray has just
        // sampled the current view, so near_center is strictly in front of the
        // first wall hit along the boom.
        assert_game_properties(
            &street,
            feet,
            &cam,
            step % 5 == 0,
            &format!("street step={step} yaw={yaw_deg:.1}"),
        );
    }

    // 2004 boundary: with no body scale and near_clearance=false (a droideka's
    // path) the released 5-ray fanned 0.08 m skin solver is unchanged.
    let mut wall_only = BoxWorld {
        boxes: vec![([-2.0, 0.0, -12.0], [0.0, 6.0, 12.0])],
    };
    let mut cam_2004 = Camera {
        p: Vector3::new(0.0, 0.0, 0.0),
        q: three::Quaternion::default(),
        up: Vector3::new(0.0, 1.0, 0.0),
        fov: 65.0,
        aspect: 16.0 / 9.0,
        near: 0.3,
        far: 1000.0,
    };
    let mut soldier_2004 = soldier::Soldier::new();
    let back_input = soldier::Input {
        feet: Vector3::new(0.42, 0.0, 0.0),
        yaw: 90.0 * DEG,
        pitch: 0.0,
        posture: 0,
        zoom: 1.0,
        first: false,
        responsive: true,
        eye: None,
        crouch: 0.0,
        follow: 0.0,
        rise: 0.0,
        tension: 0.0,
    };
    soldier_2004.frame::<V8, _>(dt, &back_input, &def, &motion, &mut cam_2004, &mut wall_only);
    assert!(
        cam_2004.p.x < 0.10,
        "2004 default keeps original 0.08 m skin, got x={:.3}",
        cam_2004.p.x
    );

    // Case 2: narrow doorway and corner with 360-degree pan.
    let mut doorway = BoxWorld {
        boxes: vec![
            ([-4.0, 0.0, -0.5], [-0.65, 4.0, 0.5]),
            ([0.65, 0.0, -0.5], [4.0, 4.0, 0.5]),
            ([-4.0, 2.10, -0.5], [4.0, 4.0, 0.5]),
        ],
    };
    let mut door_cam = soldier::Soldier::new();
    door_cam.near_clearance = true;
    for step in 0..120 {
        let z = if step < 40 {
            -1.5 + (step as f64 / 40.0) * 1.5
        } else {
            0.0
        };
        let yaw_deg = if step < 40 {
            0.0
        } else {
            ((step - 40) as f64 / 80.0) * 360.0
        };
        let feet = Vector3::new(0.0, 0.0, z);
        let input = soldier::Input {
            feet,
            yaw: yaw_deg * DEG,
            pitch: 0.0,
            posture: 0,
            zoom: 1.0,
            first: false,
            responsive: true,
            eye: None,
            crouch: 0.0,
            follow: 0.0,
            rise: 0.0,
            tension: 0.0,
        };
        door_cam.frame::<V8, _>(dt, &input, &def, &motion, &mut cam, &mut doorway);
        assert_game_properties(
            &doorway,
            feet,
            &cam,
            step % 5 == 0,
            &format!("doorway step={step} z={z:.2} yaw={yaw_deg:.1}"),
        );
    }

    // Case 3: soldier standing 0.50 m from a street wall facing 45 deg away
    // (back to angled wall). Even across a full 5-frame round-robin sweep,
    // adding cam.near back keeps the eye >= near from TrackCenter and the
    // standing body visible (never culled).
    let mut angled_cam = soldier::Soldier::new();
    angled_cam.near_clearance = true;
    let angled_input = soldier::Input {
        feet: Vector3::new(0.50, 0.0, 0.0),
        yaw: 45.0 * DEG,
        pitch: 0.0,
        posture: 0,
        zoom: 1.0,
        first: false,
        responsive: true,
        eye: None,
        crouch: 0.0,
        follow: 0.0,
        rise: 0.0,
        tension: 0.0,
    };
    for step in 0..10 {
        angled_cam.frame::<V8, _>(dt, &angled_input, &def, &motion, &mut cam, &mut wall_only);
        assert_game_properties(
            &wall_only,
            angled_input.feet,
            &cam,
            true,
            &format!("angled-wall step={step}"),
        );
    }
}

#[test]
fn swbf2_soldier_camera_boom_shorter_than_near_casts_back_past_track_center() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};

    struct OneHit {
        calls: Vec<(Vector3, f64)>,
        reply: Option<f64>,
    }
    impl Cast for OneHit {
        fn cast(&mut self, _origin: Vector3, direction: Vector3, far: f64, _static_only: bool) -> Option<f64> {
            self.calls.push((direction, far));
            self.reply
        }
    }
    let mut def = soldier::Def::default();
    def.sections[0] = soldier::Section { eye: [0.0, 1.1, 0.0], center: [0.0, 0.9, 0.0], offset: [0.0, 0.0, 0.25], tilt: 0.0 };
    let mut cam = Camera {
        p: Vector3::new(0.0, 0.0, 0.0),
        q: three::Quaternion::default(),
        up: Vector3::new(0.0, 1.0, 0.0),
        fov: 60.0,
        aspect: 1.5,
        near: 0.4,
        far: 500.0,
    };
    let input = soldier::Input {
        feet: Vector3::new(2.0, 0.0, -3.0),
        yaw: 0.0,
        pitch: 0.0,
        posture: 0,
        zoom: 1.0,
        first: false,
        responsive: true,
        eye: None,
        crouch: 0.0,
        follow: 0.0,
        rise: 0.0,
        tension: 0.0,
    };
    let mut camera = soldier::Soldier::new();
    camera.near_clearance = true;
    let mut world = OneHit { calls: Vec::new(), reply: Some(0.06) };
    camera.frame::<V8, _>(1.0 / 60.0, &input, &def, &Motion::default(), &mut cam, &mut world);
    // The boom is 0.25 m and the near distance 0.4 m: the ray runs 0.15 m the
    // other way, and a hit 0.06 m along it (fraction 0.4) puts the eye at
    // 0.4 - 0.4 * 0.15 = 0.34 m from TrackCenter.
    assert_eq!(world.calls.len(), 1);
    let (direction, far) = world.calls[0];
    assert!((far - 0.15).abs() < 1e-12, "ray length {far}");
    let pivot = Vector3::new(2.0, 0.9, -3.0);
    let boom = Vector3::new(cam.p.x - pivot.x, cam.p.y - pivot.y, cam.p.z - pivot.z);
    assert!(direction.dot(&boom) < 0.0, "the ray runs back past TrackCenter");
    assert!((cam.p.distance_to(&pivot) - 0.34).abs() < 1e-9, "eye {}", cam.p.distance_to(&pivot));
}

// A soldier thrown backward against a wall at his back: the 2005 chase camera keeps its eye in front of the wall, deeper into it than the
// near distance only for the frames the round-robin sweep takes to see the wall again. The game casts one ray a frame over five offsets
// and keeps the last result of each, so a result is at most four frames old: the eye can stand behind a face by the near distance plus
// what the pivot travels toward it in four frames, at any frame rate. Once the soldier lies still it is the near distance and no more.
#[test]
fn a_thrown_soldiers_chase_camera_stays_in_front_of_a_wall_within_the_sweeps_bound() {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};
    // A wall 0.4 m thick across the boom, 2 m behind the soldier's start (the camera looks along +z, the wall is at -z).
    let wall = || BoxWorld { boxes: vec![([-6.0, -1.0, -2.4], [6.0, 5.0, -2.0])] };
    let def = soldier::Def::default();
    let near = 0.3;
    let (toward_wall, rise, gravity) = (8.5_f64, 6.0_f64, 20.0_f64);
    let top_speed = (toward_wall * toward_wall + rise * rise).sqrt();
    for hz in [60.0_f64, 144.0] {
        let dt = 1.0 / hz;
        let mut world = wall();
        let mut cam = Camera {
            p: Vector3::new(0.0, 0.0, 0.0),
            q: three::Quaternion::default(),
            up: Vector3::new(0.0, 1.0, 0.0),
            fov: 65.0,
            aspect: 16.0 / 9.0,
            near,
            far: 1000.0,
        };
        let mut camera = soldier::Soldier::new();
        camera.near_clearance = true;
        let (mut z, mut y, mut vz, mut vy) = (0.5_f64, 0.0_f64, -toward_wall, rise);
        let mut deepest: f64 = 0.0;
        let mut still_since = None;
        let frames = (5.0 * hz) as usize;
        for frame in 0..frames {
            let time = frame as f64 * dt;
            // At rest for 1 s, then thrown; the body stops at the wall face (radius 0.3) and on the floor.
            if time >= 1.0 {
                vy -= gravity * dt;
                z += vz * dt;
                y += vy * dt;
                if z <= -1.7 {
                    z = -1.7;
                    vz = 0.0;
                }
                if y <= 0.0 {
                    y = 0.0;
                    vy = 0.0;
                    if vz == 0.0 && still_since.is_none() {
                        still_since = Some(time);
                    }
                }
            }
            let input = soldier::Input {
                feet: Vector3::new(0.0, y, z),
                yaw: 0.0,
                pitch: 0.0,
                posture: 0,
                zoom: 1.0,
                first: false,
                responsive: true,
                eye: None,
                crouch: 0.0,
                follow: 0.0,
                rise: 0.0,
                tension: 0.0,
            };
            camera.frame::<V8, _>(dt, &input, &def, &Motion::default(), &mut cam, &mut world);
            let section = def.sections[0];
            let pivot = soldier::pivot::<V8>(input.feet, 0.0, soldier::v(section.center));
            let boom = Vector3::new(cam.p.x - pivot.x, cam.p.y - pivot.y, cam.p.z - pivot.z);
            let length = boom.length();
            let direction = Vector3::new(boom.x / length, boom.y / length, boom.z / length);
            let depth = world.cast(pivot, direction, length, false).map_or(0.0, |hit| length - hit);
            deepest = deepest.max(depth);
            if still_since.is_some_and(|since| time > since + 1.0) {
                assert!(depth <= near + 1e-6, "{hz} Hz, at rest, frame {frame}: the eye is {depth} m behind a wall face");
            }
        }
        let bound = near + 4.0 * top_speed * dt;
        assert!(deepest <= bound, "{hz} Hz: the eye went {deepest} m behind a wall face, bound {bound}");
        assert!(still_since.is_some(), "the soldier lands");
    }
}

#[test]
fn a_2005_soldiers_chase_camera_eases_its_place_at_thirty_a_second_and_never_trails_behind_a_wall() {
    use bfe_presentation::cameras::{math::rotate, motion::Motion, soldier, Camera};
    let def = soldier::Def::default();
    let section = def.sections[0];
    let dt = 1.0 / 60.0;
    let mut cam = Camera {
        p: Vector3::new(0.0, 0.0, 0.0),
        q: three::Quaternion::default(),
        up: Vector3::new(0.0, 1.0, 0.0),
        fov: 65.0,
        aspect: 4.0 / 3.0,
        near: 0.3,
        far: 1000.0,
    };
    let mut camera = soldier::Soldier::new();
    camera.near_clearance = true;
    let input = |x: f64| soldier::Input {
        feet: Vector3::new(x, 0.0, 0.0),
        yaw: 0.0,
        pitch: 0.0,
        posture: 0,
        zoom: 1.0,
        first: false,
        responsive: true,
        eye: None,
        crouch: 0.0,
        follow: 0.0,
        rise: 0.0,
        tension: 0.0,
    };
    let target = |x: f64, cam: &Camera| {
        let pivot = soldier::pivot::<V8>(Vector3::new(x, 0.0, 0.0), 0.0, soldier::v(section.center));
        let boom = rotate(soldier::v(section.offset), cam.q);
        Vector3::new(pivot.x + boom.x, pivot.y + boom.y, pivot.z + boom.z)
    };
    let mut open = BoxWorld { boxes: vec![] };
    // A fresh camera takes its target at once.
    camera.frame::<V8, _>(dt, &input(0.0), &def, &Motion::default(), &mut cam, &mut open);
    assert!(cam.p.distance_to(&target(0.0, &cam)) < 1e-9);
    // The soldier steps 1 m sideways within a frame: the place follows by 1 - exp(-30 dt) of it on the camera's axis.
    camera.frame::<V8, _>(dt, &input(1.0), &def, &Motion::default(), &mut cam, &mut open);
    let followed = cam.p.x - target(0.0, &cam).x;
    let expected = 1.0 - (-30.0 * dt).exp();
    assert!((followed - expected).abs() < 1e-9, "followed {followed} m, expected {expected}");
    assert!((cam.p.y - target(1.0, &cam).y).abs() < 1e-9 && (cam.p.z - target(1.0, &cam).z).abs() < 1e-9);
    // A fifth of a second later it is there to within a centimetre.
    for _ in 0..12 {
        camera.frame::<V8, _>(dt, &input(1.0), &def, &Motion::default(), &mut cam, &mut open);
    }
    assert!(cam.p.distance_to(&target(1.0, &cam)) < 0.01);
    // A wall across the boom pulls the target in at once; the eased place is never left behind it.
    let mut walled = BoxWorld { boxes: vec![([-6.0, -1.0, -2.4], [6.0, 5.0, -2.0])] };
    for frame in 0..10 {
        camera.frame::<V8, _>(dt, &input(1.0), &def, &Motion::default(), &mut cam, &mut walled);
        let pivot = soldier::pivot::<V8>(Vector3::new(1.0, 0.0, 0.0), 0.0, soldier::v(section.center));
        let allowed = camera.reach * soldier::v(section.offset).length();
        let at = cam.p.distance_to(&pivot);
        // To within what is left of the 1 m step's trail (exp(-30 x 13 / 60), under 2 mm).
        assert!(at <= allowed + 2e-3, "frame {frame}: the place is {at} m from the pivot, the target {allowed}");
    }
    assert!(camera.reach < 0.9, "the wall pulled the camera in");
}

#[test]
fn the_chase_camera_pulls_in_from_inside_a_body_of_the_class_size() {
    use bfe_presentation::cameras::soldier::chase_pivots;
    let close = |a: [[f64; 3]; 3], b: [[f64; 3]; 3]| a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-9);
    for swbf2 in [false, true] {
        let human = chase_pivots(1.0, swbf2);
        assert!(close(human, [[0., 1.48, 0.15], [0., 1.18, 0.15], [0., 0.3465, 0.6075]]), "{human:?}");
        let tall = chase_pivots(1.15, swbf2);
        assert!(close(tall, [[0., 1.765, 0.15], [0., 1.42, 0.15], [0., 0.3465, 0.7275]]), "{tall:?}");
    }
    // A very small soldier: the 2004 game scales on, the 2005 game keeps a floor.
    assert!(close(chase_pivots(0.6, false), [[0., 0.72, 0.15], [0., 0.54, 0.15], [0., 0.3465, 0.2875]]));
    assert!(close(chase_pivots(0.6, true), [[0., 0.627, 0.15], [0., 0.627, 0.15], [0., 0.3465, 0.2875]]));
}

// Terrain triangles can be hit from either side.
struct Slope(f64, f64);
impl Cast for Slope {
    fn cast(&mut self, p: Vector3, d: Vector3, far: f64, _: bool) -> Option<f64> {
        let height = |v: Vector3| v.y - self.0 * v.x - self.1 * v.z;
        let t = -height(p) / height(d);
        (0.0..=far).contains(&t).then_some(t)
    }
}

#[test]
fn prone_chase_clears_the_floor_but_still_sees_low_cover() {
    // Enhanced, then Classic.
    for tension in [0., 15.] {
        prone_chase_clears_the_floor_but_still_sees_low_cover_at(tension);
    }
}
fn prone_chase_clears_the_floor_but_still_sees_low_cover_at(tension: f64) {
    use bfe_presentation::cameras::{motion::Motion, soldier, Camera};

    let mut def = soldier::Def::default();
    def.sections[1].center[1] = 1.2;
    def.sections[2] = soldier::Section {
        center: [0., 0.54, 0.],
        offset: [0., 0., 3.2],
        tilt: 0.1,
        ..Default::default()
    };
    let mut camera = soldier::Soldier::new();
    camera.chase = Some(1.);
    let mut cam = Camera {
        p: Vector3::default(), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.),
        fov: 65., aspect: 16. / 9., near: 0.3, far: 1000.,
    };
    let mut input = soldier::Input {
        feet: Vector3::default(), yaw: 0., pitch: -0.06, posture: 0, zoom: 1., first: false,
        responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension,
    };
    let motion = Motion::default();
    let mut world = BoxWorld { boxes: vec![([-20., -1., -20.], [20., 0., 20.])] };
    // With only a floor, the whole boom stays clear through both stance changes,
    // including a full turn and a crawl. A ray exiting the floor counts as a hit.
    for frame in 0..420 {
        input.posture = match frame {
            0..60 | 360.. => 0,
            60..120 => 1,
            _ => 2,
        };
        if (180..360).contains(&frame) {
            input.yaw += std::f64::consts::TAU / 180.;
            input.feet.x += 0.01 * input.yaw.sin();
            input.feet.z += 0.01 * input.yaw.cos();
        }
        TRACK.with(|f| f.set(true));
        let before = ALLOCS.with(Cell::get);
        camera.frame::<V8, _>(1. / 60., &input, &def, &motion, &mut cam, &mut world);
        TRACK.with(|f| f.set(false));
        assert_eq!(ALLOCS.with(Cell::get), before);
        let behind = (input.feet.x - cam.p.x) * input.yaw.sin() + (input.feet.z - cam.p.z) * input.yaw.cos();
        // A tethered eye cuts a little inside the circle he crawls.
        assert!(behind > if tension > 0. { 2.9 } else { 3. }, "frame {frame}: eye only {behind} m behind the soldier");
    }

    input.feet = Vector3::default();
    input.yaw = 0.;
    // On a cross-slope even a ray starting beside the pivot at the same
    // height can be underground.
    for (x, z, hz) in [(0.52, 0.24, 60.), (0., 0.15, 144.), (0., 0., 360.)] {
        let mut slope = Slope(x, z);
        camera.reset(&def);
        // Start fully prone. The pivot takes several frames to rise after the
        // posture switches, especially at high frame rates.
        for frame in 0..60 {
            input.posture = if frame == 0 { 2 } else { 0 };
            camera.frame::<V8, _>(1. / hz, &input, &def, &motion, &mut cam, &mut slope);
            assert!(cam.p.z < -3., "{hz} Hz frame {frame}: eye z={}", cam.p.z);
        }
    }

    // The displayed feet are still supported across the incline when the
    // mouse turns uphill. The forward head point would enter the ground.
    input.posture = 2;
    input.feet.y = 0.08;
    let mut hill = Slope(0.8, 0.);
    camera.reset(&def);
    for yaw in [0., std::f64::consts::FRAC_PI_2] {
        input.yaw = yaw;
        camera.frame::<V8, _>(1. / 144., &input, &def, &motion, &mut cam, &mut hill);
        assert!(cam.p.distance_to(&input.feet) > 3., "turn uphill: eye at {:?}", cam.p);
    }

    // Looking up retracts the eye towards the slope. The rendered near
    // plane keeps its full width and height even on a shortened boom.
    use bfe_presentation::cameras::{lens::Lens, math::{add, rotate, DEG}};
    input.yaw = 0.;
    for (x, z, feet_y, lens) in [
        (0.52, -0.24, 0.243, Lens::RELEASED),
        (-0.52, -0.24, 0.243, Lens::player(1., 1., 1.)),
        // At maximum pitch the uphill corner cannot fit anywhere along the rail.
        (0.8, 0., 0.08, Lens::player(1., 1., 1.)),
    ] {
        input.feet.y = feet_y;
        camera.lens = lens;
        let mut ground = Slope(x, z);
        camera.reset(&def);
        // At once, then tethered: the eye trails the pitch, keeps clear of the
        // ground on every frame of it, and settles on the same near plane.
        for (tension, pitch) in [0., 15.].into_iter().flat_map(|t| [0.4, 0.25, 0.05, 0., -0.4].map(|p| (t, p))) {
            (input.pitch, input.tension) = (pitch, tension);
            let frames = if tension == 0. { 1 } else { 90 };
            for frame in 1..=frames {
                camera.frame::<V8, _>(1. / 60., &input, &def, &motion, &mut cam, &mut ground);
                let top = cam.near * v8math::tan(cam.fov * DEG * 0.5);
                let height = |p: Vector3| p.y - x * p.x - z * p.z;
                assert!(cam.near > 0.);
                if frame == frames && (z != 0. || pitch == -0.4) {
                    assert_eq!(cam.near, soldier::CHASE_NEAR);
                } else if frame == frames && pitch == 0.4 {
                    assert!(cam.near < soldier::CHASE_NEAR);
                }
                assert!(cam.p.z < -0.5, "pitch {pitch}: pulled into the soldier");
                assert!(height(cam.p) >= -1e-8, "pitch {pitch}: eye {} m above ground", height(cam.p));
                for dx in [-top * cam.aspect, top * cam.aspect] {
                    let corner = add(cam.p, rotate(Vector3::new(dx, -top, -cam.near), cam.q));
                    assert!(height(corner) >= -1e-8, "pitch {pitch}: corner {} m above ground", height(corner));
                }
            }
        }
    }

    input.tension = tension;
    // Only the bottom corners meet the lip, only the top corners meet the roof.
    camera.lens = Lens::RELEASED;
    input.feet = Vector3::default();
    input.pitch = -0.06;
    input.yaw = 0.;
    world.boxes.push(([-2., 0., -1.7], [-0.5, 2., -1.5]));
    world.boxes.push(([0.5, 0., -1.7], [2., 2., -1.5]));
    camera.reset(&def);
    camera.frame::<V8, _>(1. / 60., &input, &def, &motion, &mut cam, &mut world);
    assert!(cam.p.z < -3., "clear doorway: eye at {:?}", cam.p);
    for obstacle in [
        ([-1., 0., -1.6], [1., 0.55, -1.5]),
        ([-1., 1., -3.], [1., 2., -0.1]),
    ] {
        world.boxes.push(obstacle);
        camera.reset(&def);
        camera.frame::<V8, _>(1. / 60., &input, &def, &motion, &mut cam, &mut world);
        assert!(camera.reach < 1., "missed {obstacle:?}");
        assert!(cam.p.z < -0.5 && cam.p.y < 1., "eye at {:?}", cam.p);
        world.boxes.pop();
    }
}

#[test]
fn prone_chase_clears_a_slope_when_the_other_corner_hits_cover() {
    // Enhanced, then Classic.
    for tension in [0., 15.] {
        prone_chase_clears_a_slope_when_the_other_corner_hits_cover_at(tension);
    }
}
fn prone_chase_clears_a_slope_when_the_other_corner_hits_cover_at(tension: f64) {
    use bfe_presentation::cameras::{lens::Lens, math::{add, rotate, DEG}, motion::Motion, soldier, Camera};
    struct Covered(Slope, BoxWorld);
    impl Cast for Covered {
        fn cast(&mut self, p: Vector3, d: Vector3, far: f64, s: bool) -> Option<f64> {
            let wall = self.1.cast(p, d, far, s);
            self.0.cast(p, d, wall.unwrap_or(far), s).or(wall)
        }
    }
    let mut def = soldier::Def::default();
    def.sections[2] = soldier::Section {
        center: [0., 0.54, 0.], offset: [0., 0., 3.2], tilt: 0.1, ..Default::default()
    };
    let mut camera = soldier::Soldier::new();
    camera.chase = Some(1.);
    camera.lens = Lens::player(1., 1., 1.);
    let mut cam = Camera {
        p: Vector3::default(), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.),
        fov: 65., aspect: 16. / 9., near: 0.3, far: 1000.,
    };
    let input = soldier::Input {
        feet: Vector3::new(0., 0.08, 0.), yaw: 0., pitch: 0.08, posture: 2, zoom: 1., first: false,
        responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension,
    };
    for (x, left, right) in [(0.8, -2., -0.3), (-0.8, 0.3, 2.)] {
        let boxes = vec![([left, -1., -2.5], [right, 0.6, -1.1])];
        let mut world = Covered(Slope(x, 0.), BoxWorld { boxes });
        camera.reset(&def);
        camera.frame::<V8, _>(1. / 60., &input, &def, &Motion::default(), &mut cam, &mut world);
        let top = cam.near * v8math::tan(cam.fov * DEG * 0.5);
        for dx in [-top * cam.aspect, top * cam.aspect] {
            let corner = add(cam.p, rotate(Vector3::new(dx, -top, -cam.near), cam.q));
            let height = corner.y - x * corner.x;
            assert!(height >= -1e-8, "covered slope: corner {height} m above ground");
            assert!(corner.x <= left + 1e-8 || corner.x >= right - 1e-8 || corner.y >= 0.6 - 1e-8 || corner.z >= -1.1 - 1e-8,
                "corner inside cover at {corner:?}");
        }
    }
}

#[test]
fn prone_chase_stays_back_when_zoomed_and_above_ground_against_a_wall() {
    // Enhanced, then Classic.
    for tension in [0., 15.] {
        prone_chase_stays_back_when_zoomed_and_above_ground_against_a_wall_at(tension);
    }
}
fn prone_chase_stays_back_when_zoomed_and_above_ground_against_a_wall_at(tension: f64) {
    use bfe_presentation::cameras::{lens::Lens, math::{add, rotate, DEG}, motion::Motion, soldier, Camera};
    struct Backed(Slope, BoxWorld);
    impl Cast for Backed {
        fn cast(&mut self, p: Vector3, d: Vector3, far: f64, s: bool) -> Option<f64> {
            let wall = self.1.cast(p, d, far, s);
            self.0.cast(p, d, wall.unwrap_or(far), s).or(wall)
        }
    }
    let prone = soldier::Section { center: [0., 0.54, 0.], offset: [0., 0., 3.2], tilt: 0.1, ..Default::default() };
    let mut def = soldier::Def::default();
    (def.sections[2], def.sections[5]) = (prone, prone);
    let mut cam = Camera {
        p: Vector3::default(), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.),
        fov: 65., aspect: 16. / 9., near: 0.3, far: 1000.,
    };
    let mut input = soldier::Input {
        feet: Vector3::default(), yaw: 0., pitch: -0.06, posture: 2, zoom: 1., first: false,
        responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension,
    };
    // A weapon that zooms in third person keeps the camera behind him, in and out of its zoom.
    let mut camera = soldier::Soldier::new();
    camera.chase = Some(1.);
    let mut floor = BoxWorld { boxes: vec![([-20., -1., -20.], [20., 0., 20.])] };
    for frame in 0..180 {
        input.zoom = if (60..120).contains(&frame) { 2. } else { 1. };
        camera.frame::<V8, _>(1. / 60., &input, &def, &Motion::default(), &mut cam, &mut floor);
        assert!(cam.p.z < -3., "zoom {}, frame {frame}: eye at {:?}", input.zoom, cam.p);
    }
    // Backed against a wall on a cross-slope the boom has no room left, and the lens still stays above the ground.
    (input.zoom, input.pitch, input.feet) = (1., 0.08, Vector3::new(0., 0.08, 0.));
    camera.lens = Lens::player(1., 1., 1.);
    for x in [0.8, -0.8] {
        let mut world = Backed(Slope(x, 0.), BoxWorld { boxes: vec![([-8., -8., -3.], [8., 8., -0.42])] });
        camera.reset(&def);
        for _ in 0..30 {
            camera.frame::<V8, _>(1. / 60., &input, &def, &Motion::default(), &mut cam, &mut world);
            let top = cam.near * v8math::tan(cam.fov * DEG * 0.5);
            assert!(cam.near >= 0.03);
            for dx in [-top * cam.aspect, top * cam.aspect] {
                let corner = add(cam.p, rotate(Vector3::new(dx, -top, -cam.near), cam.q));
                assert!(corner.y - x * corner.x >= -1e-8, "corner {} m above ground", corner.y - x * corner.x);
            }
        }
    }
}

#[test]
fn rising_from_prone_at_a_wall_keeps_the_eye_continuous() {
    // Enhanced, then Classic.
    for tension in [0., 15.] {
        rising_from_prone_at_a_wall_keeps_the_eye_continuous_at(tension);
    }
}
fn rising_from_prone_at_a_wall_keeps_the_eye_continuous_at(tension: f64) {
    use bfe_presentation::cameras::{math::DEG, motion::Motion, soldier, Camera};
    let mut def = soldier::Def::default();
    def.sections[2] = soldier::Section {
        center: [0., 0.5, 0.], offset: [0., 0., 3.], tilt: 5. * DEG, ..Default::default()
    };
    let mut camera = soldier::Soldier::new();
    camera.chase = Some(1.);
    let mut cam = Camera {
        p: Vector3::default(), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.),
        fov: 65., aspect: 16. / 9., near: 0.3, far: 1000.,
    };
    let mut input = soldier::Input {
        feet: Vector3::default(), yaw: 0., pitch: 5. * DEG, posture: 2, zoom: 1., first: false,
        responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension,
    };
    let mut world = BoxWorld { boxes: vec![([-8., -1., -2.], [8., 6., -1.05])] };
    for frame in 0..60 {
        input.posture = if frame == 0 { 2 } else { 0 };
        let last = cam.p.z;
        camera.frame::<V8, _>(1. / 144., &input, &def, &Motion::default(), &mut cam, &mut world);
        if frame > 0 {
            assert!((last - cam.p.z).abs() < 0.04, "wall jump frame {frame}: {last} to {}", cam.p.z);
        }
    }
}

// A low tunnel (a 2.3 m roof, walls 0.9 m either side) whose mouth is a couple of metres behind the soldier: the
// camera's rays start inside his chest, so the roof stops them and the eye stays under it, between the walls. The old
// rays started at the point above his head, where the corner rays already lay above a roof this low and missed it,
// and the eye ended at the roof's height beside the open mouth, looking down on a tunnel drawn one-sided.
#[test]
fn the_chase_camera_stays_inside_a_low_tunnel() {
    use bfe_presentation::cameras::{math::DEG, motion::Motion, soldier, Camera};
    let mut def = soldier::Def::default();
    def.sections[0] = soldier::Section { eye: [0., 1.8, 0.], center: [0., 1.8, 0.], offset: [0., 0., 3.5], tilt: 5. * DEG };
    def.sections[1] = soldier::Section { eye: [0., 1.3, 0.], center: [0., 1.3, 0.], offset: [0., 0.15, 3.5], tilt: 5. * DEG };
    let roof = 2.3;
    for (swbf2, tension) in [(false, 0.), (false, 15.), (true, 0.)] {
        for posture in [0, 1] {
            for yaw in [0.0, 0.3, -0.3] {
                // The tunnel runs along z from the mouth at z = -2; the soldier at the origin faces +z.
                let mut world = BoxWorld {
                    boxes: vec![
                        ([-4., -1., -2.], [-0.9, roof + 1., 30.]),
                        ([0.9, -1., -2.], [4., roof + 1., 30.]),
                        ([-0.9, roof, -2.], [0.9, roof + 1., 30.]),
                        ([-4., -1., -2.], [4., 0., 30.]),
                    ],
                };
                let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 16. / 9., near: 0.3, far: 1000. };
                let mut camera = soldier::Soldier::new();
                camera.near_clearance = swbf2;
                camera.chase = Some(1.0);
                for _ in 0..240 {
                    let input = soldier::Input { feet: Vector3::new(0., 0., 0.), yaw, pitch: -0.05, posture, zoom: 1., first: false, responsive: true, eye: None, crouch: 0., follow: 0., rise: 8., tension };
                    camera.frame::<V8, _>(1. / 60., &input, &def, &Motion::default(), &mut cam, &mut world);
                }
                let what = format!("swbf2={swbf2} posture {posture} yaw {yaw}: the eye is at {:?}", cam.p);
                assert!(cam.p.y < roof - 0.1, "under the roof, {what}");
                assert!(cam.p.x.abs() < 0.9, "between the walls, {what}");
            }
        }
    }
}

// Both games' own soldier with his back to a wall, crouching, turning and looking up and down: the eye comes no nearer
// the point inside his chest than the near distance (0.5 m), the rays start there, and the near plane's middle never
// passes the wall. Pulled right in, his torso is nearer than the near plane (so the near rule does not draw him).
#[test]
fn a_soldier_backed_against_a_wall_is_never_seen_from_inside() {
    use bfe_presentation::cameras::{math::{plus, rotate, DEG}, motion::Motion, soldier, Camera};
    struct Counting<'a> {
        world: &'a mut BoxWorld,
        casts: usize,
    }
    impl Cast for Counting<'_> {
        fn cast(&mut self, p: Vector3, d: Vector3, far: f64, s: bool) -> Option<f64> {
            self.casts += 1;
            self.world.cast(p, d, far, s)
        }
    }
    let mut def = soldier::Def::default();
    def.sections[0] = soldier::Section { eye: [0., 1.8, 0.], center: [0., 1.8, 0.], offset: [0., 0., 3.5], tilt: 5. * DEG };
    def.sections[1] = soldier::Section { eye: [0., 1.3, 0.], center: [0., 1.3, 0.], offset: [0., 0.15, 3.5], tilt: 5. * DEG };
    def.sections[2] = soldier::Section { eye: [0., 0.5, 0.], center: [0., 0.5, 0.], offset: [0., 0., 3.0], tilt: 5. * DEG };
    for (swbf2, tension) in [(false, 0.), (false, 15.), (true, 0.)] {
        // A wall at z <= -0.5: the soldier stands 0.5 m in front of it, facing away.
        let mut walls = BoxWorld { boxes: vec![([-8., -1., -2.], [8., 6., -0.5])] };
        let mut cam = Camera { p: Vector3::new(0., 0., 0.), q: three::Quaternion::default(), up: Vector3::new(0., 1., 0.), fov: 65., aspect: 16. / 9., near: 0.3, far: 1000. };
        let mut camera = soldier::Soldier::new();
        camera.near_clearance = swbf2;
        camera.chase = Some(1.0);
        let pivots = soldier::chase_pivots(1.0, swbf2);
        let dt = 1. / 60.;
        let mut hidden = 0;
        for frame in 0..900 {
            let posture = [0, 1, 2][(frame / 300) % 3];
            let phase = (frame % 300) as f64 / 300.;
            let input = soldier::Input {
                feet: Vector3::new(0., 0., 0.),
                yaw: (phase * 4. * std::f64::consts::PI).sin() * 0.9,
                pitch: (phase * 6. * std::f64::consts::PI).sin() * 0.7,
                posture,
                zoom: 1.,
                first: false,
                responsive: true,
                eye: None,
                crouch: 0.,
                follow: 0.,
                rise: 8.,
                tension,
            };
            let mut world = Counting { world: &mut walls, casts: 0 };
            camera.frame::<V8, _>(dt, &input, &def, &Motion::default(), &mut cam, &mut world);
            if !swbf2 && posture == 2 {
                // Five main rays and at most three checks per lower corner.
                assert!((5..=11).contains(&world.casts), "prone rays: {}", world.casts);
            } else {
                assert_eq!(world.casts, if swbf2 { 1 } else { 5 }, "rays a frame");
            }
            assert_eq!(cam.near, soldier::CHASE_NEAR);
            // A stance change eases the camera over a few frames; judge a settled one.
            if frame % 300 < 45 {
                continue;
            }
            let inner = soldier::pivot::<V8>(input.feet, input.yaw, soldier::v(pivots[posture]));
            let far = cam.p.distance_to(&inner);
            assert!(far >= cam.near - 1e-6, "swbf2={swbf2} frame {frame}: the eye is {far} m from the chest point");
            let forward = rotate(Vector3::new(0., 0., -1.), cam.q);
            let near_middle = plus(cam.p, forward, cam.near);
            // The round robin sees a turn up to four frames late.
            let slack = if swbf2 { 0.12 } else { 1e-6 };
            assert!(near_middle.z >= -0.5 - slack, "swbf2={swbf2} frame {frame}: the near plane passed the wall: {}", near_middle.z);
            let torso = Vector3::new(0., [1.4, 0.6, 0.2][posture], 0.);
            let depth = (torso.x - cam.p.x) * forward.x + (torso.y - cam.p.y) * forward.y + (torso.z - cam.p.z) * forward.z;
            if depth < cam.near {
                hidden += 1;
            }
        }
        assert!(hidden > 0, "swbf2={swbf2}: pulled right in, the soldier is not drawn");
    }
}
