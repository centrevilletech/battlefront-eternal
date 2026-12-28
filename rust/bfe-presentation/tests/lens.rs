//! Every camera of the phase draws through its lens: the released rule keeps
//! the horizontal angle on any window, the player's keeps the 4:3 height.
use bfe_presentation::{
    cameras::{
        lens::{Group, Lens},
        math::{DEG, V8},
        Cast, Content, Phase,
    },
    layout::{self, camera_frame as f, camera_output as o},
};
use three::Vector3;

struct Open;
impl Cast for Open {
    fn cast(&mut self, _: Vector3, _: Vector3, _: f64, _: bool) -> Option<f64> {
        None
    }
}

#[derive(Clone, Copy, Debug)]
enum View {
    Soldier,
    Zoomed,
    Vehicle,
    Flyer,
    Turret,
    Death,
    Remote,
}
const VIEWS: [View; 7] = [View::Soldier, View::Zoomed, View::Vehicle, View::Flyer, View::Turret, View::Death, View::Remote];

fn phase(view: View, aspect: f64, lens: Lens) -> Phase {
    let mut p = Phase::new(Content::default());
    p.set_lens(lens);
    let a = &mut p.input;
    a[f::VERSION] = layout::VERSION as f64;
    a[f::DT] = 1.0 / 60.0;
    a[f::ZOOM] = 1.0;
    a[f::CAMERA_QUATERNION + 3] = 1.0;
    a[f::CAMERA_UP + 1] = 1.0;
    // The view the phase eases from: one horizontal angle through the same lens.
    a[f::CAMERA_FOV] = lens.vertical::<V8>(1.0, aspect, aspect, Group::Foot);
    a[f::CAMERA_ASPECT] = aspect;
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
    a[f::SEAT_FIRST] = 1.1;
    a[f::SEAT_THIRD] = 0.9;
    a[f::SEAT_AIM] = 30.0;
    a[f::SEAT_RATES..f::SEAT_RATES + 6].fill(30.0);
    a[f::SEAT_UP + 1] = 1.0;
    a[f::CANONICAL_DIRECTION] = 1.0;
    a[f::TURRET_UP + 1] = 1.0;
    a[f::TURRET_CANONICAL_DIRECTION] = 1.0;
    a[f::TURRET_DIRECTION + 2] = 1.0;
    a[f::TURRET_OFFSET + 2] = 4.0;
    a[f::TURRET_FIRST] = 1.1;
    a[f::TURRET_THIRD] = 0.9;
    a[f::TURRET_RATES..f::TURRET_RATES + 6].fill(30.0);
    a[f::REMOTE_ZOOM] = 1.0;
    a[f::DEATH_HFOV] = 1.0;
    match view {
        View::Soldier => {}
        View::Zoomed => a[f::ZOOM] = 2.5,
        View::Vehicle => a[f::VEHICLE_ACTIVE] = 1.0,
        View::Flyer => {
            a[f::VEHICLE_ACTIVE] = 1.0;
            a[f::VEHICLE_FLYING] = 1.0;
        }
        View::Turret => a[f::TURRET_ACTIVE] = 1.0,
        View::Death => {
            a[f::DEATH_ACTIVE] = 1.0;
            a[f::DEATH_SERIAL] = 1.0;
        }
        View::Remote => a[f::REMOTE_ACTIVE] = 1.0,
    }
    p
}

fn drawn(view: View, aspect: f64, lens: Lens) -> f64 {
    let mut p = phase(view, aspect, lens);
    p.frame::<V8, _>(&mut Open);
    assert_eq!(p.output[o::STATUS], 0.0);
    p.output[o::FOV]
}

fn across(vertical: f64, aspect: f64) -> f64 {
    2.0 * ((vertical * DEG / 2.0).tan() * aspect).atan()
}

#[test]
fn the_released_lens_keeps_every_cameras_horizontal_angle() {
    for view in VIEWS {
        let narrow = drawn(view, 4.0 / 3.0, Lens::RELEASED);
        let wide = drawn(view, 16.0 / 9.0, Lens::RELEASED);
        assert!(wide < narrow, "{view:?}");
        assert!((across(narrow, 4.0 / 3.0) - across(wide, 16.0 / 9.0)).abs() < 1e-9, "{view:?}");
    }
}

#[test]
fn the_players_lens_keeps_every_cameras_four_by_three_height() {
    let lens = Lens::player(1.0, 1.0, 1.0);
    for view in VIEWS {
        let narrow = drawn(view, 4.0 / 3.0, lens);
        assert_eq!(narrow.to_bits(), drawn(view, 4.0 / 3.0, Lens::RELEASED).to_bits(), "{view:?}");
        for aspect in [16.0 / 10.0, 16.0 / 9.0, 64.0 / 27.0] {
            let wide = drawn(view, aspect, lens);
            assert!((wide - narrow).abs() < 1e-9, "{view:?} at {aspect}: {wide} against {narrow}");
        }
    }
}

#[test]
fn each_camera_takes_its_groups_scale() {
    let scale = |view: View, lens: Lens| {
        let base = drawn(view, 16.0 / 9.0, Lens::player(1.0, 1.0, 1.0));
        ((drawn(view, 16.0 / 9.0, lens) * DEG / 2.0).tan()) / ((base * DEG / 2.0).tan())
    };
    for (view, want) in [
        (View::Soldier, [1.2, 1.0, 1.0]),
        (View::Zoomed, [1.2, 1.0, 1.0]),
        (View::Remote, [1.2, 1.0, 1.0]),
        (View::Vehicle, [1.0, 0.8, 1.0]),
        (View::Turret, [1.0, 0.8, 1.0]),
        (View::Flyer, [1.0, 1.0, 1.4]),
    ] {
        for (k, lens) in [Lens::player(1.2, 1.0, 1.0), Lens::player(1.0, 0.8, 1.0), Lens::player(1.0, 1.0, 1.4)].into_iter().enumerate() {
            assert!((scale(view, lens) - want[k]).abs() < 1e-9, "{view:?} {k}");
        }
    }
}

#[test]
fn the_lens_survives_a_camera_reset_and_a_new_turret() {
    let lens = Lens::player(1.3, 1.0, 1.0);
    let mut p = phase(View::Soldier, 16.0 / 9.0, lens);
    p.reset_cameras();
    p.frame::<V8, _>(&mut Open);
    assert!((p.output[o::FOV] - drawn(View::Soldier, 16.0 / 9.0, lens)).abs() < 1e-12);
    assert_eq!(p.lens(), lens);
    let lens = Lens::player(1.0, 1.3, 1.0);
    let mut p = phase(View::Turret, 16.0 / 9.0, lens);
    p.input[f::TURRET_ID] = 7.0;
    p.frame::<V8, _>(&mut Open);
    assert!((p.output[o::FOV] - drawn(View::Turret, 16.0 / 9.0, lens)).abs() < 1e-12);
}

#[test]
fn turret_zoom_magnifies_both_views_without_losing_the_line_of_fire() {
    let lens = Lens::player(1.0, 1.2, 1.0);
    for first in [false, true] {
        let mut p = phase(View::Turret, 16. / 9., lens);
        p.input[f::FIRST_PERSON] = f64::from(first);
        p.input[f::TURRET_TILT] = 0.12;
        p.input[f::ZOOM] = 4.; // Even a zoomed soldier can't magnify a gun without a sight.
        p.frame::<V8, _>(&mut Open);
        let normal = p.output[o::PROJECTION + 5];
        let base = p.input[if first { f::TURRET_FIRST } else { f::TURRET_THIRD }];
        assert_ne!(p.input[f::TURRET_FIRST], p.input[f::TURRET_THIRD]);
        assert!((p.output[o::FOV] - lens.vertical::<V8>(base, 16. / 9., 16. / 9., Group::Vehicle)).abs() < 1e-10);
        let position = &p.output[o::POSITION..o::POSITION + 3];
        p.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(position);
        // Project the gun's +Z direction using the drawn view and projection.
        let line = |p: &Phase| -p.output[o::INVERSE + 9] * p.output[o::PROJECTION + 5] / p.output[o::INVERSE + 10];
        let aim = line(&p);
        assert!(aim.abs() < 1.);
        for factor in [2., 8., 1.] {
            p.set_turret_zoom(Some(factor), false);
            for _ in 0..90 {
                p.frame::<V8, _>(&mut Open);
                assert!((line(&p) - aim).abs() < 1e-10);
                assert_eq!(p.output[o::POSITION..o::POSITION + 3], p.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3]);
            }
            let measured = p.output[o::PROJECTION + 5] / normal;
            assert!((measured - factor).abs() < 1e-10, "first={first}, expected {factor}x, got {measured}x");
        }
        p.set_turret_zoom(Some(5.), false);
        p.frame::<V8, _>(&mut Open);
        assert!(p.output[o::PROJECTION + 5] > normal);
        p.set_turret_zoom(None, true);
        p.frame::<V8, _>(&mut Open);
        assert_eq!(p.output[o::PROJECTION + 5], normal, "no residual zoom on a replacement gun");
    }
}

#[test]
fn a_turret_taken_up_again_starts_its_camera_afresh() {
    let place = |p: &mut Phase| {
        p.input[f::TURRET_ID] = 7.0;
        p.input[f::TURRET_ACTIVE] = 1.0;
        p.input[f::CAMERA_POSITION] = 20.0;
        p.frame::<V8, _>(&mut Open);
        std::array::from_fn::<f64, 3, _>(|i| p.output[o::POSITION + i])
    };
    let mut again = phase(View::Turret, 16.0 / 9.0, Lens::RELEASED);
    let first = place(&mut again);
    again.input[f::TURRET_ACTIVE] = 0.0;
    again.frame::<V8, _>(&mut Open);
    assert_eq!(place(&mut again), first);
}
