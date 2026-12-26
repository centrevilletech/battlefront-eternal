//! lockPick's view search. Hulls and stationary turrets
//! differ in their foreign query and sight contracts, but retain/acquire order,
//! volume scoring and first-equal selection are shared.
use super::*;
use crate::combat::weapons::LockTarget;
use crate::gen::Vehicle;
use crate::store::Ref;

pub struct LockFacts {
    pub id: f64, pub generation: f64, pub alive: bool, pub eligible: bool,
    pub relation: f64, pub category: u32, pub hull: Option<Ref<Vehicle>>,
    pub body: Option<u32>, pub center: Vector3, pub radius: f64, pub aim: Vector3,
}
pub trait LockQuery {
    fn count(&mut self) -> usize;
    fn identity(&mut self, index: usize) -> (f64, f64);
    fn hull_bounds(&mut self, hull: Ref<Vehicle>) -> Option<(Matrix4, Vector3, Vector3)>;
    fn facts(&mut self, index: usize, shapes: bool, aim: bool) -> LockFacts;
    fn clear(&mut self, origin: &Vector3, sight: &mut Vector3, length: f64, body: Option<u32>) -> bool;
}
pub struct LockView {
    pub range: f64, pub on: f64, pub off: f64, pub relations: u32, pub categories: u32,
    pub complete: bool, pub id: f64, pub generation: f64,
}
pub fn allowed(relations: u32, categories: u32, relation: f64, category: u32) -> bool {
    relations & (1 << (relation as i32 + 1)) != 0 && categories & (1 << category) != 0
}
/// Human lock selection only; bot hints bypass the cone in each caller, as
/// seatLockTarget does. Direction has been normalized at the caller's slot.
pub fn pick_view(query: &mut impl LockQuery, view: LockView, origin: &Vector3, direction: &Vector3) -> Option<LockTarget> {
    if view.range <= 0.0 || direction.length_sq() == 0.0 { return None; }
    let n = query.count();
    for pass in 0..2 {
        if pass == 0 && !view.complete { continue; }
        let cone = v8math::max(0.0, if pass == 0 { view.off } else { view.on }) * std::f64::consts::PI / 180.0;
        let mut best = None; let mut best_angle = f64::INFINITY; let mut best_distance = f64::INFINITY;
        for i in 0..n {
            if pass == 0 {
                let (id, generation) = query.identity(i);
                if id != view.id || generation != view.generation { continue; }
            }
            let mut f = query.facts(i,false,false);
            if !f.eligible || !allowed(view.relations,view.categories,f.relation,f.category) { continue; }
            let hull = f.hull.and_then(|r| query.hull_bounds(r));
            let (angle,distance) = if let Some((matrix, min, max)) = hull {
                box_span(origin,direction,&matrix,&min,&max)
            } else {
                f = query.facts(i,true,false); sphere_span(origin,direction,&f.center,f.radius)
            };
            if angle > cone || distance > view.range { continue; }
            if best.is_some() && (best_angle < angle || best_angle == angle && best_distance <= distance) { continue; }
            f = query.facts(i,false,true);
            let mut sight = f.aim; sight.sub(origin); let length = sight.length();
            if !query.clear(origin,&mut sight,length,f.body) { continue; }
            best = Some(LockTarget { id: f.id, generation: f.generation, alive: f.alive });
            best_angle = angle; best_distance = distance;
        }
        if best.is_some() { return best; }
    }
    None
}

/// A 2004 search's sight line: it ends `radius` short of the target's sight point, and only
/// the ground, scenery and buildings stop it. Hulls hide nothing.
pub trait BallQuery: LockQuery {
    fn clear_ball(&mut self, origin: &Vector3, aim: &Vector3, radius: f64, body: Option<u32>) -> bool;
}
#[derive(Clone, Copy)]
pub struct BallView {
    /// How far the search looks: the round's reach, or the lock's range where that is longer.
    pub reach: f64,
    /// Whether the weapon's trigger is down.
    pub held: bool,
}
/// How near a ball is to the line of aim, lowest first, or none outside the cone.
fn ball_score(origin: &Vector3, direction: &Vector3, center: &Vector3, radius: f64, cone: f64, reach: f64) -> Option<f64> {
    let mut off = *center;
    off.sub(origin);
    let along = off.dot(direction);
    if !(along >= 0.0 && along <= reach + radius) { return None; }
    off.add_scaled_vector(direction, -along);
    let wide = along * cone + radius;
    (off.length_sq() <= wide * wide).then_some(16.0 * off.length_sq() + along)
}
/// What a person's mounted weapon is on in the 2004 game, by the one search its soldiers share.
/// Every target is a ball about the middle of its box, half the box's diagonal across the
/// radius. A finished lock holds inside the release cone. Otherwise all compete on the score,
/// soldiers first: a target the weapon cannot lock still wins when it is nearer the line, and
/// then there is no lock. Only a lockable best shuts the others out. With the trigger held,
/// the current target's own cone opens by 45 degrees.
pub fn pick_ball(query: &mut impl BallQuery, view: LockView, ball: BallView, origin: &Vector3, direction: &Vector3) -> Option<LockTarget> {
    if view.range <= 0.0 || direction.length_sq() == 0.0 { return None; }
    let on = v8math::max(0.0, view.on) * std::f64::consts::PI / 180.0;
    let finished = view.complete && view.off > 0.0;
    let mut best: Option<(LockTarget, f64, bool)> = None;
    // The current target, then the soldiers, then hulls and buildings.
    for pass in 0..3 {
        for i in 0..query.count() {
            let (id, generation) = query.identity(i);
            if (pass == 0) != (id == view.id && generation == view.generation) { continue; }
            let f = query.facts(i, false, false);
            if !f.eligible || pass > 0 && (pass == 2) != (f.hull.is_some() || f.category > 2) { continue; }
            let allowed = allowed(view.relations, view.categories, f.relation, f.category);
            if !allowed && best.as_ref().is_some_and(|b| b.2) { continue; }
            let (center, radius) = if let Some((matrix, min, max)) = f.hull.and_then(|r| query.hull_bounds(r)) {
                let mut center = min;
                center.add(&max).multiply_scalar(0.5).apply_matrix4(&matrix);
                (center, min.distance_to(&max) * 0.5)
            } else {
                let f = query.facts(i, true, false); (f.center, f.radius)
            };
            let cone = match pass {
                0 if finished => view.off * std::f64::consts::PI / 180.0,
                0 if ball.held => on + std::f64::consts::FRAC_PI_4,
                _ => on,
            };
            let Some(score) = ball_score(origin, direction, &center, radius, cone, ball.reach) else { continue };
            if best.as_ref().is_some_and(|b| b.1 <= score) { continue; }
            let f = query.facts(i, false, true);
            if !query.clear_ball(origin, &f.aim, radius, f.body) { continue; }
            let lockable = allowed && center.distance_to(origin) <= view.range + radius;
            let target = LockTarget { id: f.id, generation: f.generation, alive: f.alive };
            if pass == 0 && finished { return lockable.then_some(target); }
            best = Some((target, score, lockable));
        }
    }
    best.and_then(|(target, _, lockable)| lockable.then_some(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Row { id: f64, category: u32, relation: f64, at: Vector3, radius: f64, hidden: bool }
    struct Field(Vec<Row>);
    impl LockQuery for Field {
        fn count(&mut self) -> usize { self.0.len() }
        fn identity(&mut self, i: usize) -> (f64, f64) { (self.0[i].id, 0.0) }
        fn hull_bounds(&mut self, _: Ref<Vehicle>) -> Option<(Matrix4, Vector3, Vector3)> { None }
        fn facts(&mut self, i: usize, _: bool, _: bool) -> LockFacts {
            let r = self.0[i];
            LockFacts { id: r.id, generation: 0.0, alive: true, eligible: true, relation: r.relation, category: r.category,
                hull: None, body: None, center: r.at, radius: r.radius, aim: r.at }
        }
        fn clear(&mut self, _: &Vector3, _: &mut Vector3, _: f64, _: Option<u32>) -> bool { true }
    }
    impl BallQuery for Field {
        fn clear_ball(&mut self, _: &Vector3, aim: &Vector3, _: f64, _: Option<u32>) -> bool {
            !self.0.iter().any(|r| r.at == *aim && r.hidden)
        }
    }
    /// A tank (category 3) `x` metres off a line running down z.
    fn tank(id: f64, x: f64, z: f64) -> Row {
        Row { id, category: 3, relation: -1.0, at: Vector3::new(x, 0.0, z), radius: 5.0, hidden: false }
    }
    /// A launcher for enemy vehicles: 150 m, 6 degrees on, 10 off, a round that reaches 400 m.
    fn pick(rows: &[Row], current: f64, complete: bool, held: bool) -> f64 {
        let view = LockView { range: 150.0, on: 6.0, off: 10.0, relations: 1, categories: 8, complete, id: current, generation: 0.0 };
        pick_ball(&mut Field(rows.to_vec()), view, BallView { reach: 400.0, held }, &Vector3::default(), &Vector3::new(0.0, 0.0, 1.0))
            .map_or(-1.0, |t| t.id)
    }

    #[test]
    fn a_target_counts_by_its_whole_size() {
        // At 100 m the cone is 10.5 m wide, and the tank adds its own 5.
        assert_eq!(pick(&[tank(1.0, 15.0, 100.0)], -1.0, false, false), 1.0);
        assert_eq!(pick(&[tank(1.0, 16.0, 100.0)], -1.0, false, false), -1.0);
        assert_eq!(pick(&[tank(1.0, 0.0, 154.0)], -1.0, false, false), 1.0);
        assert_eq!(pick(&[tank(1.0, 0.0, 156.0)], -1.0, false, false), -1.0);
        assert_eq!(pick(&[Row { hidden: true, ..tank(1.0, 0.0, 100.0) }], -1.0, false, false), -1.0);
    }

    #[test]
    fn a_finished_lock_holds_and_an_unfinished_one_is_stolen() {
        let rows = [tank(1.0, 20.0, 100.0), tank(2.0, 0.0, 100.0)];
        assert_eq!(pick(&rows, 1.0, true, false), 1.0);
        assert_eq!(pick(&rows, 1.0, false, true), 2.0);
        // Alone, it is kept past the cone only while the trigger is down.
        assert_eq!(pick(&rows[..1], 1.0, false, false), -1.0);
        assert_eq!(pick(&rows[..1], 1.0, false, true), 1.0);
    }

    #[test]
    fn a_soldier_nearer_the_line_leaves_a_tank_unlocked() {
        let soldier = Row { category: 0, radius: 1.0, ..tank(3.0, 0.0, 60.0) };
        assert_eq!(pick(&[tank(1.0, 8.0, 100.0), soldier], -1.0, false, false), -1.0);
        // The tank wins when it is the nearer one.
        assert_eq!(pick(&[tank(1.0, 0.0, 100.0), Row { at: Vector3::new(4.0, 0.0, 60.0), ..soldier }], -1.0, false, false), 1.0);
        // A tank out of the lock's range spoils it the same way.
        assert_eq!(pick(&[tank(1.0, 8.0, 100.0), tank(2.0, 0.0, 200.0)], -1.0, false, false), -1.0);
    }
}
