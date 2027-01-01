//! Whose a vehicle is: its crew's from the moment anyone takes a seat, nobody's once the last of them is out. Every
//! reader gives the same answer. The seats are taken and left through the commands the game itself uses.
use super::*;
use crate::battle::rules::events::ObjectProperty;
use crate::vehicles::module::f2::live_seats;

pub(super) struct Field {
    pub(super) w: Box<Root>,
    pub(super) hull: Ref<Vehicle>,
    /// One of the pad's side and one of the other side, neither of whom ever boards.
    pub(super) owner: Ref<Unit>,
    pub(super) enemy: Ref<Unit>,
    /// Those who board: a person of the pad's side and two of the other.
    pub(super) driver: Ref<Unit>,
    pub(super) thief: Ref<Unit>,
    pub(super) gunner: Ref<Unit>,
}

/// Team 2's empty two-seat vehicle, team 1 and team 2 enemies.
pub(super) fn field(neutral_empty: bool, friendly_fire: bool) -> Field {
    let mut w = world();
    let [owner, enemy, driver, thief, gunner] = [2., 1., 2., 1., 1.].map(|team| soldier(&mut w, team).0);
    for person in [owner, enemy, driver, thief, gunner] {
        // They stand in the blasts below.
        let combat = &mut w.sim.store.unit.get_mut(person).unwrap().combat;
        (combat.health, combat.max_health) = (1e6, 1e6);
    }
    for person in [driver, thief, gunner] { w.sim.store.unit.get_mut(person).unwrap().network_human = Some(true); }
    let hull = bare_hull(&mut w, false, 2);
    let v = w.sim.store.vehicle.get_mut(hull).unwrap();
    (v.neutral_empty, v.health, v.max_health) = (neutral_empty, 1000., 1000.);
    v.team = crate::vehicles::hull::left_team(neutral_empty, v.pad_team);
    v.matrix = three::Matrix4::default().elements;
    w.sim.store.vehicles.vehicles.push(hull);
    crate::vehicles::module::f2::mark_changed_in(&mut w.fleet, hull);
    w.sim.calls.result(F3ImpactRules::WORDS, |r, h| F3ImpactRules { friendly_fire }.put(r, h));
    f3::f3_impact_rules_in(&mut w);
    prepare_blast(&mut w);
    let guns = FfBirth { hull, life: 1., seats: vec![FfSeatBirth::default(); 2], ..Default::default() };
    w.sim.calls.result(FfBirth::WORDS, |r, h| guns.put(r, h));
    crate::vehicles::module::f2::firing::live::f2_firing_adopt_in(&mut w);
    prepare_tail(&mut w);
    Field { w, hull, owner, enemy, driver, thief, gunner }
}

impl Field {
    fn command(&mut self, op: F2SeatOp, unit: Ref<Unit>, index: f64) -> bool {
        let store = &self.w.sim.store;
        let (unit_life, hull_life) = (store.unit.get(unit).unwrap().generation, store.vehicle.get(self.hull).unwrap().target_generation);
        live_seats::command_in(&mut self.w, F2SeatCommand {
            op, unit: Some(unit), unit_life, hull: Some(self.hull), hull_life, index, force: true, promote: Some(false), ..Default::default()
        }).accepted
    }
    pub(super) fn board(&mut self, unit: Ref<Unit>, seat: f64) { assert!(self.command(F2SeatOp::Board, unit, seat), "he boards"); }
    pub(super) fn leave(&mut self, unit: Ref<Unit>) { assert!(self.command(F2SeatOp::Unboard, unit, 0.), "he gets out"); }

    /// What a round and a blast of each side's shooter take off it: the pad's side first.
    fn hurt(&mut self) -> [[bool; 2]; 2] {
        [self.owner, self.enemy].map(|shooter| {
            let (hull, w) = (self.hull, &mut self.w);
            [false, true].map(|blast| {
                w.sim.store.vehicle.get_mut(hull).unwrap().health = 1000.;
                w.tick.running = true;
                f3::with_services_in(w, |w, services| {
                    let owner = OrdnanceOwner::Unit(shooter);
                    if blast { return crate::combat::live::blast_in(w, crate::store::DefId(0), [0.; 3], owner, services); }
                    let packet = crate::combat::impacts::HitPacket { damage: 10., scales: [1.; 5], shield: 1. };
                    let body = w.sim.store.vehicle.get(hull).unwrap().body;
                    crate::units::f3_hulls::struck_in(w, body, packet, owner, None, services.unwrap());
                });
                w.sim.store.vehicle.get(hull).unwrap().health < 1000.
            })
        })
    }
    /// The side every reader gives: a script's getter, the target facts and the stored side the records are made of.
    fn side(&mut self) -> f64 {
        let v = self.w.sim.store.vehicle.get(self.hull).unwrap();
        let (team, life) = (v.team.unwrap(), v.target_generation);
        let object = ObjectHandle::Vehicle { vehicle: self.hull, life };
        let told = Rc::new(RefCell::new(None));
        let heard = told.clone();
        callback(&mut self.w, 1, move |_, a| { heard.borrow_mut().get_or_insert(a.object_team(&object).unwrap()); });
        tick(&mut self.w, 1. / 60.);
        assert_eq!(told.take(), Some(team), "a script's getter");
        let id = crate::units::registry::target_id(crate::units::f3_hulls::member_in(&self.w.units, self.hull));
        assert_eq!(f3::target_in(&mut self.w, id).unwrap().team, team, "a target's facts");
        // The hit marker's: the same relation for both lookers as the side they shoot at.
        for (looker, own) in [(self.owner, 2.), (self.enemy, 1.)] {
            let source = self.w.sim.store.unit.get(looker).map(|u| crate::units::infantry::contact::identity(looker, u)).unwrap();
            assert_eq!(self.w.screen_hull_relation(source, self.hull), f3::relation_in(&self.w.units, own, team), "the hit marker");
        }
        team
    }
}

/// Friendly fire off: the side that holds the vehicle cannot hurt it, everybody else can, and an empty one is anyone's to
/// shoot at, its pad's side included.
#[test]
fn a_vehicle_is_its_crews_and_nobodys_when_empty() {
    let mut f = field(true, false);
    let (thief, gunner, owner) = (f.thief, f.gunner, f.driver);
    let all = [[true; 2]; 2];
    let (stolen, own) = ([[true; 2], [false; 2]], [[false; 2], [true; 2]]);
    assert_eq!((f.side(), f.hurt()), (0., all), "never boarded");
    f.board(thief, 0.);
    assert_eq!((f.side(), f.hurt()), (1., stolen), "an enemy drives it");
    assert!(!f.command(F2SeatOp::Board, owner, 1.), "its pad's side stays out while an enemy crew holds it");
    f.board(gunner, 1.);
    f.leave(thief);
    assert_eq!((f.side(), f.hurt()), (1., stolen), "only the gunner is left");
    f.leave(gunner);
    assert_eq!((f.side(), f.hurt()), (0., all), "the last one is out");
    f.board(owner, 1.);
    assert_eq!((f.side(), f.hurt()), (2., own), "its pad's side took it back, from the gunner's seat");
    f.leave(owner);
    assert_eq!((f.side(), f.hurt()), (0., all), "empty again");
}

#[test]
fn friendly_fire_hurts_a_crews_own_vehicle() {
    let mut f = field(true, true);
    let thief = f.thief;
    f.board(thief, 0.);
    assert_eq!((f.side(), f.hurt()), (1., [[true; 2]; 2]));
}

/// A mobile command post is somebody's with or without a crew.
#[test]
fn a_mobile_command_post_keeps_its_side_when_its_crew_leaves() {
    let mut f = field(false, false);
    let own = [[false; 2], [true; 2]];
    assert_eq!((f.side(), f.hurt()), (2., own));
    let driver = f.driver;
    f.board(driver, 0.);
    f.leave(driver);
    assert_eq!((f.side(), f.hurt()), (2., own));
}

/// A side a mission script gives an empty vehicle holds until somebody boards it.
#[test]
fn a_scripts_side_holds_until_somebody_boards() {
    let mut f = field(true, false);
    let vehicle = ObjectHandle::Vehicle { vehicle: f.hull, life: 1. };
    let mut done = false;
    callback(&mut f.w, 1, move |_, a| {
        if !std::mem::replace(&mut done, true) { a.set_property(&vehicle, ObjectProperty::Team(1.)).unwrap(); }
    });
    tick(&mut f.w, 1. / 60.);
    live_seats::latch_in(&mut f.w, 1., None);
    assert_eq!(f.side(), 1.);
    let (owner, friend) = (f.driver, f.thief);
    assert!(!f.command(F2SeatOp::Board, owner, 0.), "it is the other side's now");
    f.board(friend, 0.);
    assert_eq!(f.side(), 1.);
    f.leave(friend);
    assert_eq!(f.side(), 0.);
}

/// A person takes any vehicle that is nobody's, but not the other side's empty command post.
#[test]
fn a_person_may_not_take_the_enemys_empty_command_post() {
    for (neutral, seats) in [(true, [0, 0]), (false, [-1, 0])] {
        let mut f = field(neutral, false);
        assert_eq!([1., 2.].map(|team| seat(&mut f, team, true)), seats, "neutral: {neutral}");
    }
}

/// The seat somebody of `team` would get.
fn seat(f: &mut Field, team: f64, person: bool) -> i32 {
    let hulls = &f.w.fleet.seats_owner().hulls.hulls;
    let side = hulls.iter().find(|h| h.vehicle == f.hull).unwrap();
    let store = &f.w.sim.store;
    crate::seats::boarding::boarding_seat_with(&mut crate::seats::boarding::team_relation, store, store.vehicle.get(f.hull).unwrap(), side, team, person, -1)
}

/// Bots go by the pad's side while it stands empty, and by its crew's while somebody is in it.
#[test]
fn bots_take_an_empty_vehicle_of_their_own_pad_only() {
    let mut f = field(true, false);
    assert_eq!([1., 2.].map(|team| seat(&mut f, team, false)), [-1, 0]);
    let thief = f.thief;
    f.board(thief, 0.);
    assert_eq!([1., 2.].map(|team| seat(&mut f, team, false)), [1, -1]);
    f.leave(thief);
    assert_eq!([1., 2.].map(|team| seat(&mut f, team, false)), [-1, 0]);
}
