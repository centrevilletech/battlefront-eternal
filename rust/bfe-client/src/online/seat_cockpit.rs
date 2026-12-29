//! What a vehicle's or a turret's seat shows in first person: the cockpit, gun sight or camera
//! frame its `FirstPerson` names, drawn over the view in the view's own frame. Both games place
//! it the same way; each has its own models (first_person/cockpits.rs, first_person2/cockpits.rs).
use crate::render_bridge::Bridge;
use bfe_render::view;
use std::collections::HashMap;
use three::{Matrix4, Quaternion, Vector3};

/// A vehicle or turret class (its name's hash) and which of its seats.
pub(crate) type Seat = (u32, usize);

/// Where a model stands from the eye: both games draw it lower and further ahead than its own origin,
/// so its frame meets the edges of the seat's view.
pub(crate) const PLACE: [f64; 3] = [0., -1.5, -1.5];
/// A 2005 flyer's stands a little further ahead.
pub(crate) const FLYER_PLACE: [f64; 3] = [0., -1.5, -1.7];

/// How a seat carries its model: how quickly it follows the view's turn (`CockpitTension`, a second;
/// 0 is at once) and where it stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    pub(crate) tension: f64,
    pub(crate) place: [f64; 3],
}

impl Default for Fit {
    fn default() -> Self {
        Self { tension: 0., place: PLACE }
    }
}

/// A 2004 walker as this frame draws it: which one, and where its body bone (`bone_root`) stands on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Body {
    pub walker: (u32, u32),
    pub at: [f64; 3],
    pub blend: f64,
}

struct Step {
    seat: Seat,
    walker: (u32, u32),
    rest: [f64; 3],
    offset: [f64; 3],
}

/// The share of the body's travel in its steps that the walker's cockpit takes.
const STEP_SHARE: f64 = 0.2;

/// Half the width and height of the picture both games drew, for each metre ahead: 4:3 at 48 degrees across.
const DRAWN_FOR: [f64; 2] = [0.445, 0.334];
/// How far past the window's edge a view that lags the camera's turn must reach.
const LAG: f64 = 0.06;

/// How far to the side, for each metre ahead, a model placed at `place` covers the whole height of the view: none
/// unless it closes all four corners of the picture the games drew (a gun sight's or a walker's frame).
fn frame_reach(points: &[[f64; 3]], place: [f64; 3]) -> Option<f64> {
    let (mut corners, mut sides) = ([false; 4], [0_f64; 2]);
    for point in points {
        let ahead = -(point[2] + place[2]);
        if ahead < 0.1 { continue; }
        let (x, y) = ((point[0] + place[0]) / ahead, (point[1] + place[1]) / ahead);
        if x.abs() < DRAWN_FOR[0] || y.abs() < DRAWN_FOR[1] { continue; }
        corners[usize::from(x > 0.) * 2 + usize::from(y > 0.)] = true;
        let side = &mut sides[usize::from(x > 0.)];
        *side = side.max(x.abs());
    }
    corners.iter().all(|closed| *closed).then(|| sides[0].min(sides[1]))
}

/// The positions of a model part's vertices.
pub(crate) fn points(geometry: &bfe_content_native::geometry::Geometry) -> Vec<[f64; 3]> {
    let Some(at) = geometry.attributes.iter().find(|a| a.name == "position") else { return Vec::new() };
    let Some(bytes) = geometry.buffers.get(at.buffer) else { return Vec::new() };
    let float = |from: usize| bytes.get(from..from + 4).map_or(0., |b| f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
    (0..geometry.vertices).map(|i| std::array::from_fn(|axis| float(i * at.stride + at.offset + axis * 4))).collect()
}

struct Bound {
    model: usize,
    fit: Fit,
    reach: Option<f64>,
}

pub(crate) struct Cockpits<T> {
    seats: HashMap<Seat, Bound>,
    pub(crate) models: Vec<T>,
    seat: Option<Seat>,
    turn: Quaternion,
    step: Option<Step>,
    pub(crate) world: Matrix4,
}

impl<T> Default for Cockpits<T> {
    fn default() -> Self {
        Self { seats: HashMap::new(), models: Vec::new(), seat: None, turn: Quaternion::default(), step: None, world: Matrix4::default() }
    }
}

pub(crate) fn canonical(source: &str) -> String {
    source.trim().replace('\\', "/").to_ascii_lowercase()
}

impl<T> Cockpits<T> {
    /// Gives `seats` the model whose vertices are `points`.
    pub(crate) fn bind(&mut self, seats: &[(Seat, Fit)], points: &[[f64; 3]], model: T) {
        for &(seat, fit) in seats {
            self.seats.insert(seat, Bound { model: self.models.len(), fit, reach: frame_reach(points, fit.place) });
        }
        self.models.push(model);
    }

    /// The same seats with their models made ready to draw, in the same order.
    pub(crate) fn with_models<U>(self, models: Vec<U>) -> Cockpits<U> {
        Cockpits { seats: self.seats, models, seat: None, turn: self.turn, step: None, world: self.world }
    }

    pub(crate) fn has(&self, seat: Seat) -> bool {
        self.seats.contains_key(&seat)
    }

    /// The seat looked out of this frame, none outside first person, and the camera's place. `wide` is half the
    /// window's width for each metre ahead: a frame made to fill a 4:3 picture is widened to fill a wider one.
    pub(crate) fn select(&mut self, seat: Option<Seat>, camera: &Matrix4, wide: f64, dt: f64) {
        let seat = seat.filter(|seat| self.has(*seat));
        let boarded = seat != self.seat;
        self.seat = seat;
        let Some(Bound { fit, reach, .. }) = seat.and_then(|seat| self.seats.get(&seat)) else { return };
        let (mut position, mut turn, mut scale) = (Vector3::default(), Quaternion::default(), Vector3::default());
        camera.decompose(&mut position, &mut turn, &mut scale);
        if !boarded && fit.tension > 0. {
            turn.slerp(&self.turn, (-fit.tension * dt.max(0.)).exp());
        }
        self.turn = turn;
        let edge = wide + if fit.tension > 0. { LAG } else { 0. };
        let widened = reach.filter(|reach| wide.is_finite() && wide > DRAWN_FOR[0] + 0.01 && *reach < edge).map_or(1., |reach| edge / reach);
        self.world.compose(&position, &turn, &Vector3::new(widened, 1., 1.));
        let mut place = Matrix4::default();
        place.make_translation(fit.place[0], fit.place[1], fit.place[2]);
        self.world.multiply(&place);
    }

    /// Only move the cockpit frame. The camera and its aim stay put.
    pub(crate) fn step(&mut self, body: Option<Body>, paused: bool) {
        let Some(Body { walker, at, blend }) = body else {
            self.step = None;
            return;
        };
        let Some(seat) = self.seat else { return };
        if self.step.as_ref().is_none_or(|s| s.seat != seat || s.walker != walker) {
            self.step = Some(Step { seat, walker, rest: at, offset: [0.; 3] });
        }
        let step = self.step.as_mut().unwrap();
        if !paused {
            // The idle clip moves too. Track it at rest and ease back to centre as the walk fades.
            if blend <= 0.0001 {
                step.rest = at;
            }
            step.offset = std::array::from_fn(|i| (at[i] - step.rest[i]) * STEP_SHARE * blend);
        }
        // The 2004 game takes this travel along the map's axes, whichever way the walker faces.
        for (axis, offset) in step.offset.iter().enumerate() {
            self.world.elements[12 + axis] += offset;
        }
    }

    pub(crate) fn current(&self) -> Option<&T> {
        self.models.get(self.seats.get(&self.seat?)?.model)
    }
}

/// Starts the view's list of see-through parts, taking out those an earlier draw of the same frame left.
pub(crate) fn begin_parts(bridge: &mut Bridge) {
    let input = &mut bridge.r.view.input;
    let mut draws = (input[view::IN_DRAWS] as usize).min(view::MAX_DRAWS);
    while draws > 0 && input[view::IN_FIRST_DRAW + (draws - 1) * view::DRAW + view::D_PROGRAM] == -1. {
        draws -= 1;
    }
    input[view::IN_DRAWS] = draws as f64;
}

/// Puts the frame's `index`th see-through record on the view's list.
pub(crate) fn blended_part(bridge: &mut Bridge, index: usize) {
    let input = &mut bridge.r.view.input;
    let draws = input[view::IN_DRAWS] as usize;
    if draws < view::MAX_DRAWS {
        let row = &mut input[view::IN_FIRST_DRAW + draws * view::DRAW..][..view::DRAW];
        row.fill(0.);
        row[view::D_PROGRAM] = -1.;
        row[view::D_GEOMETRY] = index as f64;
        input[view::IN_DRAWS] = (draws + 1) as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cockpits() -> Cockpits<i32> {
        let mut cockpits = Cockpits::default();
        cockpits.bind(&[((10, 0), Fit::default())], &[], 1);
        cockpits.bind(&[((10, 1), Fit { tension: 20., place: FLYER_PLACE })], &[], 2);
        cockpits
    }

    fn turned(yaw: f64) -> Matrix4 {
        let mut camera = Matrix4::default();
        camera.make_rotation_y(yaw);
        camera.set_position(5., 6., 7.);
        camera
    }

    #[test]
    fn a_view_is_drawn_only_from_its_own_seat() {
        let mut views = cockpits();
        for (seat, shown) in [(Some((10, 0)), Some(1)), (None, None), (Some((10, 1)), Some(2)), (Some((10, 2)), None), (Some((11, 0)), None)] {
            views.select(seat, &Matrix4::default(), 0.59, 0.1);
            assert_eq!(views.current().copied(), shown);
        }
    }

    #[test]
    fn it_stands_below_and_ahead_of_the_eye_in_the_views_own_frame() {
        let mut views = cockpits();
        views.select(Some((10, 0)), &turned(0.), 0.59, 0.1);
        assert_eq!(views.world.elements[12..15], [5., 4.5, 5.5]);
        views.select(Some((10, 0)), &turned(std::f64::consts::FRAC_PI_2), 0.59, 0.1);
        let at = &views.world.elements[12..15];
        assert!((at[0] - 3.5).abs() < 1e-9 && (at[1] - 4.5).abs() < 1e-9 && (at[2] - 7.).abs() < 1e-9, "{at:?}");
    }

    #[test]
    fn a_tense_cockpit_follows_a_turn_and_a_new_seat_starts_level() {
        let mut views = cockpits();
        views.select(Some((10, 1)), &turned(1.), 0.59, 1. / 60.);
        let yaw = |world: &Matrix4| world.elements[8].atan2(world.elements[10]);
        assert!((yaw(&views.world) - 1.).abs() < 1e-9, "boarding shows it in place");
        views.select(Some((10, 1)), &turned(1.2), 0.59, 1. / 60.);
        let behind = 1.2 - yaw(&views.world);
        assert!((behind - 0.2 * (-20_f64 / 60.).exp()).abs() < 1e-6, "{behind}");
        for _ in 0..60 {
            views.select(Some((10, 1)), &turned(1.2), 0.59, 1. / 60.);
        }
        assert!((yaw(&views.world) - 1.2).abs() < 1e-6);
    }

    #[test]
    fn a_walkers_cockpit_moves_by_a_fifth_of_its_bodys_travel_and_rests_where_it_was_boarded() {
        let mut views = cockpits();
        let mut shown = |seat, walker, at: [f64; 3]| {
            views.select(seat, &turned(0.), 0.59, 0.1);
            views.step(Some(Body { walker: (walker, 1), at, blend: 1. }), false);
            [0, 1, 2].map(|axis| views.world.elements[12 + axis] - [5., 4.5, 5.5][axis])
        };
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
        let seat = Some((10, 0));
        assert!(near(shown(seat, 7, [0.1, 5., 0.5]), [0.; 3]), "standing as boarded");
        assert!(near(shown(seat, 7, [0.6, 5.5, 0.25]), [0.1, 0.1, -0.05]), "a step to one side");
        assert!(near(shown(seat, 7, [-0.4, 5., 0.5]), [-0.1, 0., 0.]), "and to the other");
        shown(None, 7, [0.6, 5., 0.5]);
        assert!(near(shown(seat, 7, [0.6, 5., 0.5]), [0.1, 0., 0.]), "a look from outside keeps its rest");
        assert!(near(shown(seat, 8, [0.6, 5., 0.5]), [0.; 3]), "another walker has its own");
    }

    #[test]
    fn steps_follow_the_drawn_stride_at_any_frame_rate_and_stop_at_rest_or_pause() {
        for hz in [15, 60, 144] {
            let mut views = cockpits();
            let mut shown = |x: f64, blend, yaw, paused| {
                views.select(Some((10, 0)), &turned(yaw), 0.59, 1. / f64::from(hz));
                let base = views.world.elements;
                views.step(Some(Body { walker: (7, 1), at: [x, 5., 0.], blend }), paused);
                assert_eq!(&views.world.elements[..12], &base[..12]);
                views.world.elements[12] - base[12]
            };
            for frame in 0..=hz {
                let t = f64::from(frame) / f64::from(hz);
                assert_eq!(shown(0.1 * t, 0., t, false), 0., "idle while turning");
            }
            for frame in 0..=hz {
                let t = f64::from(frame) / f64::from(hz);
                let x = 0.6 * (t * std::f64::consts::TAU).sin();
                let offset = shown(0.1 + x, 1., t, false);
                assert!((offset - 0.2 * x).abs() < 1e-9);
                assert_eq!(shown(0., 0., t, true), offset, "paused");
            }
            assert_eq!(shown(0.2, 0., 0., false), 0.);
            views.select(None, &turned(0.), 0.59, 0.1);
            views.step(None, false);
            views.select(Some((10, 0)), &turned(0.), 0.59, 0.1);
            views.step(Some(Body { walker: (7, 1), at: [-0.6, 5., 0.], blend: 1. }), false);
            assert_eq!(views.world.elements[12], 5., "reboarding mid-stride");
        }
    }

    #[test]
    fn a_frame_that_fills_a_4_3_picture_is_widened_to_fill_the_window_and_an_open_seat_is_not() {
        let frame: Vec<[f64; 3]> = [-2.55, 2.55].into_iter().flat_map(|x| [-0.2, 3.2].map(|y| [x, y, -3.])).collect();
        let handlebars = [[-2.55, -0.2, -3.], [2.55, -0.2, -3.]];
        let mut views = Cockpits::default();
        views.bind(&[((10, 0), Fit::default())], &frame, 1);
        views.bind(&[((10, 1), Fit::default())], &handlebars, 2);
        let mut width = |seat, wide| {
            views.select(Some((10, seat)), &Matrix4::default(), wide, 0.1);
            views.world.elements[0]
        };
        assert_eq!(width(0, 0.445), 1., "as the games drew it");
        let wide = 0.5937;
        assert!((width(0, wide) * 2.55 / 4.5 - wide).abs() < 1e-9, "it ends at the window's edge");
        assert_eq!(width(1, wide), 1.);
    }
}
