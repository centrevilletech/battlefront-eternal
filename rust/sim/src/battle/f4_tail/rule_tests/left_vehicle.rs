//! A vehicle left empty breaks down after a while, by the same rule in both games: these stand one of team 2's pad in
//! a field with its post's ground around the origin, and count the seconds until it takes its first damage.
use super::vehicle_side::{field, Field};
use super::*;
use crate::vehicles::module::f2::abandoned::{pad_for_test, pads_for_test, restarts_for_test, step_for_test};
use bfe_family::GameFamily::{Swbf1, Swbf2};

const HOME: [f64; 3] = [0.; 3];
const AWAY: [f64; 3] = [60., 0., 0.];
const OUTSIDE: [f64; 3] = [500., 0., 0.];
/// Both sides' pads make the same tank, or each its own.
const SAME: &[(f64, &str)] = &[(1., "tank"), (2., "tank")];
const OWN: &[(f64, &str)] = &[(1., "crawler"), (2., "tank")];

struct Left { f: Field, post: Ref<Post> }

/// The field with everybody but the vehicle 300 m off, on a map 400 m to each side.
fn left(family: GameFamily, neutral_empty: bool, linked: bool, classes: &[(f64, &str)], at: [f64; 3]) -> Left {
    let mut f = field(neutral_empty, false);
    let w = &mut f.w;
    w.movement = Default::default();
    w.movement.select_family(family).unwrap();
    let name = w.sim.strings.intern_str("CP1");
    let ground = Built { r#type: RegionType::Sphere, radius: 40., ..Default::default() };
    let post = w.sim.store.post.insert(Post { name, active: true, team: 2., control: Some(ground), ..Default::default() });
    w.sim.store.command_posts.posts.push(post);
    pad_for_test(w, f.hull, linked.then_some("cp1"), classes, 4.);
    let p = |x: f64, z: f64| crate::ai::nav::math::Vec3 { x, y: 0., z };
    crate::battle::f4_tail::battlefield_mut_for_test(w).unwrap().boundary =
        crate::ai::nav::boundary::Boundary::new(&[vec![p(-400., -400.), p(-400., 400.), p(400., 400.), p(400., -400.)]]);
    assert!(!crate::battle::f4_tail::outside_in(&w.battle, &AWAY) && crate::battle::f4_tail::outside_in(&w.battle, &OUTSIDE));
    let mut l = Left { f, post };
    for unit in [l.f.owner, l.f.enemy, l.f.driver, l.f.thief, l.f.gunner] { l.stand(unit, -300.); }
    l.park(at);
    l
}

impl Left {
    fn stand(&mut self, unit: Ref<Unit>, x: f64) {
        let UnitBody::Soldier(s) = &mut self.f.w.sim.store.unit.get_mut(unit).unwrap().soldier else { unreachable!() };
        s.position = [x, 0., 0.];
    }
    fn park(&mut self, at: [f64; 3]) {
        let v = self.f.w.sim.store.vehicle.get_mut(self.f.hull).unwrap();
        v.position = at;
        v.matrix[12..15].copy_from_slice(&at);
    }
    fn vehicle(&self) -> &Vehicle { self.f.w.sim.store.vehicle.get(self.f.hull).unwrap() }
    fn post(&mut self) -> &mut Post { self.f.w.sim.store.post.get_mut(self.post).unwrap() }
    fn wait(&mut self, seconds: u32) { for _ in 0..seconds * 4 { step_for_test(&mut self.f.w, 0.25); } }
    /// The second in which it takes its first damage, within two minutes.
    fn breaks(&mut self) -> Option<u32> {
        let full = self.vehicle().max_health;
        (0..120).find(|_| { self.wait(1); self.vehicle().health < full })
    }
}

#[test]
fn an_empty_vehicle_breaks_down_away_from_its_posts_ground_and_never_in_it() {
    for family in [Swbf1, Swbf2] {
        assert_eq!(left(family, true, true, OWN, HOME).breaks(), None, "{family:?} at home");
        let mut l = left(family, true, true, OWN, AWAY);
        assert_eq!(l.breaks(), Some(20), "{family:?} away");
        // A quarter of it a second, its pad's DecayTime being four, and nobody is credited.
        assert_eq!(l.vehicle().health, 750., "{family:?}");
        l.wait(2);
        assert!(l.vehicle().alive);
        l.wait(1);
        assert!(!l.vehicle().alive, "{family:?}");
        assert_eq!(l.vehicle().last_attacker, OrdnanceOwner::Null);
    }
}

#[test]
fn a_post_that_makes_another_vehicle_or_none_gives_it_ten_seconds() {
    for family in [Swbf1, Swbf2] {
        let taken = |classes, team, active| {
            let mut l = left(family, true, true, classes, HOME);
            (l.post().team, l.post().active) = (team, active);
            l.breaks()
        };
        assert_eq!(taken(OWN, 1., true), Some(10), "{family:?} the other side's makes another");
        assert_eq!(taken(OWN, 0., true), Some(10), "{family:?} nobody's makes none");
        assert_eq!(taken(SAME, 1., true), None, "{family:?} the other side's makes the same");
        assert_eq!(taken(SAME, 2., false), Some(20), "{family:?} destroyed");
    }
}

#[test]
fn a_person_who_could_board_near_it_holds_the_count_and_nobody_else_does() {
    let near = |who: fn(&Field) -> Ref<Unit>, x: f64, walker: bool| {
        let mut l = left(Swbf2, true, true, OWN, AWAY);
        let who = who(&l.f);
        l.stand(who, 60. + x);
        l.f.w.sim.store.unit.get_mut(who).unwrap().walker = walker;
        l.breaks()
    };
    assert_eq!(near(|f| f.driver, 8., false), None, "a person of its pad's side");
    assert_eq!(near(|f| f.thief, 8., false), None, "a person of the other side");
    assert_eq!(near(|f| f.driver, 40., false), Some(20), "too far off");
    assert_eq!(near(|f| f.owner, 8., false), Some(20), "a bot");
    assert_eq!(near(|f| f.driver, 8., true), Some(20), "a droideka");
}

#[test]
fn approaching_a_damaged_vehicle_stops_decay_and_a_gunner_alone_resets_it() {
    for family in [Swbf1, Swbf2] {
        let mut l = left(family, true, true, OWN, AWAY);
        l.wait(21);
        let gunner = l.f.gunner;
        l.stand(gunner, 65.);
        l.wait(30);
        assert_eq!(l.vehicle().health, 750.);
        l.f.board(gunner, 1.);
        l.wait(30);
        assert_eq!(l.vehicle().health, 750.);
        l.f.leave(gunner);
        l.stand(gunner, -300.);
        l.wait(20);
        assert_eq!(l.vehicle().health, 750.);
        l.wait(1);
        assert_eq!(l.vehicle().health, 500.);
    }
}

#[test]
fn a_crew_starts_the_count_afresh() {
    let mut l = left(Swbf1, true, true, OWN, AWAY);
    l.wait(15);
    let driver = l.f.driver;
    l.f.board(driver, 0.);
    l.wait(60);
    assert_eq!(l.vehicle().health, 1000.);
    l.f.leave(driver);
    l.stand(driver, -300.);
    assert_eq!(l.breaks(), Some(20));
}

#[test]
fn a_mobile_command_post_and_a_vehicle_without_a_post_are_left_only_outside_the_map() {
    for family in [Swbf1, Swbf2] {
        for (neutral_empty, linked) in [(false, true), (true, false)] {
            let mut l = left(family, neutral_empty, linked, OWN, AWAY);
            assert_eq!(l.breaks(), None, "{family:?} {neutral_empty} {linked}");
            l.park(OUTSIDE);
            assert_eq!(l.breaks(), Some(20), "{family:?} {neutral_empty} {linked} outside");
        }
    }
}

/// The 2004 count is the pad's and outlasts the vehicle; the 2005 one is each vehicle's own. A 2005 vehicle at a post
/// another side took, which makes the same, is that side's from then on; a 2004 one stays its first side's.
#[test]
fn the_games_differ_in_whose_the_count_is_and_in_who_gets_a_captured_posts_vehicle() {
    for (family, next, side) in [(Swbf1, 5, 2.), (Swbf2, 20, 1.)] {
        let mut l = left(family, true, true, SAME, AWAY);
        l.wait(15);
        l.f.w.sim.store.vehicle.get_mut(l.f.hull).unwrap().target_generation += 1.;
        assert_eq!(l.breaks(), Some(next), "{family:?}");
        let mut l = left(family, true, true, SAME, HOME);
        l.post().team = 1.;
        l.wait(1);
        assert_eq!((l.vehicle().pad_team, l.vehicle().team), (Some(side), Some(0.)), "{family:?}");
    }
}

#[test]
fn a_pads_next_vehicle_takes_its_whole_time_after_its_post_changes_hands() {
    let mut l = left(Swbf2, true, true, OWN, HOME);
    let mut look = |team: f64, active: bool| {
        (l.post().team, l.post().active) = (team, active);
        restarts_for_test(&mut l.f.w)
    };
    assert_eq!([look(2., true), look(2., true)], [false; 2], "as the battle starts");
    assert_eq!([look(0., true), look(0., true), look(1., true), look(1., false)], [true, false, true, true]);
}

/// A 2005 mission's script gives the posts to their sides after the pads' first turn: what they did before would go by
/// the map's own sides, and so did admission, which put the first vehicles out.
#[test]
fn no_pad_acts_before_the_missions_script_has_set_the_battle_up() {
    use crate::battle::script::{ScriptChain, ScriptChunk, ScriptRules, ScriptRulesConfig};
    let chunk = |name: &str, bytes: &[u8]| ScriptChunk { name: name.to_string(), bytes: bytes.into() };
    let mission = |at| {
        let mut l = left(Swbf2, true, true, OWN, at);
        let chain = ScriptChain::new("01_arena_match", vec![
            chunk("01_arena_match", include_bytes!("../../../../tests/lua/01_arena_match.luac")),
            chunk("01_arena_roster", include_bytes!("../../../../tests/lua/01_arena_roster.luac")),
        ]);
        let script = ScriptRules::new(chain, ScriptRulesConfig::default()).unwrap();
        l.f.w.battle.tail.as_mut().unwrap().owner.tail.rules = RuleSet::EventDriven(EventDriven::new(script, 64, 8));
        l
    };
    let set_up = |l: &mut Left| l.f.w.event_rules_mut().unwrap().mission_mut().unwrap().host_mut().tick = 2;
    let seconds = |l: &mut Left, n: u32| for _ in 0..n * 4 { pads_for_test(&mut l.f.w, 0.25); };
    let mut l = mission(AWAY);
    seconds(&mut l, 40);
    assert_eq!(l.vehicle().health, 1000.);
    set_up(&mut l);
    seconds(&mut l, 21);
    assert_eq!(l.vehicle().health, 750.);
    // The script gave the post to nobody: the vehicle the map put there is gone, not broken down.
    let mut l = mission(HOME);
    l.post().team = 0.;
    seconds(&mut l, 1);
    assert!(l.vehicle().alive);
    set_up(&mut l);
    seconds(&mut l, 1);
    assert_eq!((l.vehicle().alive, l.vehicle().visible, l.vehicle().health), (false, false, 1000.));
}
