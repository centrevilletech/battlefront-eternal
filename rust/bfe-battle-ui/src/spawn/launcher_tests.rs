//! The launcher's rules for a roster whose classes open and close, a personal
//! countdown, and a mission that places a player who names no post. Every name
//! and number here is invented.
use super::controller::SpawnScreenController;
use super::model::*;

struct Port {
    human: HumanSpawnFacts,
    rosters: [Vec<SpawnClassEntry>; 2],
    posts: Vec<SpawnPostEntry>,
    inspect_locked: bool,
    wait: Option<f64>,
    places: bool,
    requested: Vec<SpawnRequest>,
}

fn class(name: &str, open: bool) -> SpawnClassEntry {
    SpawnClassEntry {
        class_name: name.into(),
        display_name: name.to_uppercase(),
        weapons: vec!["PEBBLE".into()],
        eligible: open,
    }
}

impl Port {
    fn new() -> Self {
        Self {
            human: HumanSpawnFacts::default(),
            rosters: [
                ["wren", "lark", "kite", "rook"].map(|n| class(n, true)).to_vec(),
                ["moth", "gnat", "flea"].map(|n| class(n, true)).to_vec(),
            ],
            posts: vec![SpawnPostEntry {
                name: "ford".into(),
                display_name: "FORD".into(),
                position: [3.0, 0.0, -9.0],
                owner: 1,
                eligible: true,
                vehicles: Vec::new(),
            }],
            inspect_locked: false,
            wait: None,
            places: false,
            requested: Vec::new(),
        }
    }
    fn close(&mut self, team: u8, index: usize, open: bool) {
        self.rosters[usize::from(team == 2)][index].eligible = open;
    }
}

impl SpawnPort for Port {
    fn human_state(&self) -> HumanSpawnFacts {
        self.human.clone()
    }
    fn team_facts(&self, _team: u8) -> Option<SpawnTeamFacts> {
        Some(SpawnTeamFacts::default())
    }
    fn roster(&self, team: u8) -> Vec<SpawnClassEntry> {
        self.rosters[usize::from(team == 2)].clone()
    }
    fn posts(&self, team: u8) -> Vec<SpawnPostEntry> {
        self.posts
            .iter()
            .map(|p| SpawnPostEntry {
                eligible: p.eligible && p.owner == team,
                ..p.clone()
            })
            .collect()
    }
    fn request(&mut self, choice: &SpawnRequest) {
        self.requested.push(choice.clone());
    }
    fn suicide(&mut self) {}
    fn cancel(&mut self) {}
    fn camera_shots(&self) -> Vec<CameraShot> {
        Vec::new()
    }
    fn set_view_shot(&mut self, _shot: Option<CameraShot>) {}
    fn class_open(&self, team: u8, index: usize) -> bool {
        self.rosters[usize::from(team == 2)]
            .get(index)
            .is_some_and(|c| c.eligible)
    }
    fn class_inspectable(&self, team: u8, index: usize) -> bool {
        self.inspect_locked || self.class_open(team, index)
    }
    fn deploy_wait(&self) -> Option<f64> {
        self.wait
    }
    fn post_required(&self) -> bool {
        !self.places
    }
}

fn opened(port: &Port) -> SpawnModel {
    let mut model = SpawnModel::new();
    model.open(port, OpenReason::Start);
    model
}

#[test]
fn a_missions_first_tab_advances_from_the_highlighted_post() {
    let mut port = Port::new();
    port.posts.push(SpawnPostEntry { name: "ridge".into(), ..port.posts[0].clone() });
    let mut controller = SpawnScreenController::for_mission(600.);
    let model = &mut controller.model;
    model.open(&port, OpenReason::Start);
    assert_eq!(model.post.as_deref(), Some("ford"));
    assert!(model.cycle_post(&port));
    assert_eq!(model.post.as_deref(), Some("ridge"));
    assert!(model.cycle_post(&port));
    assert_eq!(model.post.as_deref(), Some("ford"));
}

// A pad's shoulders on the spawn screen: right steps to the next post ("Tab"), left back
// ("TabBack"), and the two follow on from each other.
#[test]
fn the_shoulders_step_the_posts_both_ways() {
    use super::input::{SpawnInput, SpawnInputAction};
    let mut port = Port::new();
    for name in ["ridge", "weir"] {
        port.posts.push(SpawnPostEntry { name: name.into(), ..port.posts[0].clone() });
    }
    let mut model = opened(&port);
    let mut input = SpawnInput::default();
    let mut step = |model: &mut SpawnModel, code| {
        input.key(model, code, true, false, true, |_, _| None);
        let action = input.update(0.016, model, &port, 0.5, |_, _, _| None);
        input.key(model, code, false, false, true, |_, _| None);
        assert_eq!(action, SpawnInputAction::None);
        model.post.clone().unwrap()
    };
    let first = model.post.clone().unwrap();
    let back = step(&mut model, "TabBack");
    assert_ne!(back, first);
    assert_eq!(step(&mut model, "Tab"), first);
    assert_eq!(step(&mut model, "TabBack"), back);
    let mut seen = vec![step(&mut model, "TabBack")];
    seen.push(step(&mut model, "TabBack"));
    seen.push(step(&mut model, "TabBack"));
    seen.sort();
    assert_eq!(seen, ["ford", "ridge", "weir"]);
}

// The deploy key's release must reach the screen: a press that deploys and is never let go
// here leaves the key held, and the next opening deploys at once (a pad press closed the
// screen and its release went to the soldier). Let go, the next opening waits for the player.
#[test]
fn a_deploy_key_never_let_go_deploys_the_next_life_at_once() {
    use super::input::{SpawnInput, SpawnInputAction};
    let port = Port::new();
    for released in [false, true] {
        let mut model = opened(&port);
        let mut input = SpawnInput::default();
        input.key(&model, "Space", true, false, true, |_, _| None);
        assert_eq!(input.update(0.016, &mut model, &port, 0.5, |_, _, _| None), SpawnInputAction::Spawn);
        if released {
            input.key(&model, "Space", false, false, false, |_, _| None);
        }
        let mut next = opened(&port);
        input.reset(768.);
        let action = input.update(0.016, &mut next, &port, 0.5, |_, _, _| None);
        assert_eq!(action == SpawnInputAction::Spawn, !released);
    }
}

#[test]
fn a_locked_specialist_can_be_inspected_without_committing_a_spawn() {
    let mut port = Port::new();
    port.inspect_locked = true;
    port.close(1, 1, false);
    let mut model = opened(&port);
    assert!(model.next_class(&port));
    assert_eq!(model.class_index, 1);
    assert!(!model.check_class(&port));
    assert_eq!(model.class_name(&port).as_deref(), Some("lark"));
    assert!(model.commit(&port).is_none());
    assert!(model.previous_class(&port));
    assert!(model.select_class(&port, 1));
    port.close(1, 1, true);
    assert_eq!(model.commit(&port).unwrap().class_name, "lark");
}

#[test]
fn keys_and_clicks_pass_over_a_closed_class() {
    let mut port = Port::new();
    port.close(1, 1, false);
    let mut model = opened(&port);
    assert!(!model.select_class(&port, 1));
    assert!(model.next_class(&port));
    assert_eq!(model.class_index, 2);
    assert!(model.previous_class(&port));
    assert_eq!(model.class_index, 0);
    assert!(model.previous_class(&port));
    assert_eq!(model.class_index, 3);
}

#[test]
fn the_screen_opens_and_switches_team_onto_an_open_class() {
    let mut port = Port::new();
    port.close(1, 0, false);
    port.close(2, 0, false);
    port.close(2, 1, false);
    let mut model = opened(&port);
    assert_eq!(model.class_index, 1);
    assert!(model.switch_team(&port, TeamSwitchSource::Key, 0.0));
    assert_eq!((model.team, model.class_index), (2, 2));
    assert!(model.drain_events().any(|e| e
        == SpawnEvent::Class {
            index: 2,
            class_name: "flea".into()
        }));
}

#[test]
fn the_selection_leaves_a_class_that_fills_and_waits_when_none_is_open() {
    let mut port = Port::new();
    let mut model = opened(&port);
    assert!(model.select_class(&port, 3));
    assert!(!model.check_class(&port));
    port.close(1, 3, false);
    assert!(model.check_class(&port));
    assert_eq!(model.class_index, 0);
    for i in 0..4 {
        port.close(1, i, false);
    }
    assert!(!model.check_class(&port));
    assert!(model.commit(&port).is_none());
    port.close(1, 2, true);
    assert!(model.check_class(&port));
    assert_eq!(model.class_index, 2);
    assert_eq!(model.commit(&port).map(|r| r.class_name), Some("kite".into()));
}

#[test]
fn a_countdown_holds_the_deployment_until_it_ends() {
    let mut port = Port::new();
    port.wait = Some(1.75);
    let mut ctrl = SpawnScreenController::new(600.0);
    ctrl.open(&mut port, OpenReason::Death, 600.0);
    assert!(ctrl.spawn(&mut port).is_none());
    assert!(port.requested.is_empty());
    port.wait = Some(0.0);
    assert_eq!(ctrl.spawn(&mut port).map(|r| r.post), Some("ford".into()));
}

#[test]
fn a_mission_that_places_the_player_deploys_without_a_post() {
    let mut port = Port::new();
    port.posts.clear();
    let mut model = opened(&port);
    assert_eq!(model.post, None);
    assert!(model.commit(&port).is_none());
    port.places = true;
    let request = model.commit(&port).expect("a placed deployment");
    assert_eq!((request.class_name.as_str(), request.post.as_str()), ("wren", ""));
}

#[test]
fn the_controller_moves_off_a_class_that_fills_while_it_is_open() {
    let mut port = Port::new();
    let mut ctrl = SpawnScreenController::new(600.0);
    ctrl.open(&mut port, OpenReason::Start, 600.0);
    ctrl.update(1.0 / 60.0, &mut port, 600.0, 18.0, false, 0.5);
    port.close(1, 0, false);
    ctrl.sounds.clear();
    ctrl.update(1.0 / 60.0, &mut port, 600.0, 18.0, false, 0.5);
    assert_eq!(ctrl.model.class_index, 1);
    assert_eq!(ctrl.sounds, [super::view::SpawnSound::SpawnPointChange]);
}

// Enter deploys, as the SPAWN button's key badge says (preview 390 and before: Enter only clicked
// at the pointer, so with the pointer where the screen puts it, or over nothing, it did nothing);
// with the pointer on another control Enter presses that control, as a click does.
#[test]
fn enter_deploys_unless_the_pointer_is_on_another_control() {
    use super::input::{SpawnHitTarget, SpawnInput, SpawnInputAction};
    let port = Port::new();
    let mut model = opened(&port);
    let mut input = SpawnInput::new(768.0);
    let nothing = |_: &SpawnModel, _: f64, _: f64| None;
    assert_eq!(input.key(&model, "Enter", true, false, true, |_, _| None), (true, SpawnInputAction::None));
    assert_eq!(input.update(0.016, &mut model, &port, 0.5, nothing), SpawnInputAction::Spawn, "the pointer where the screen put it");
    input.move_cursor(100.0, 200.0, 768.0);
    input.key(&model, "NumpadEnter", true, false, true, |_, _| None);
    assert_eq!(input.update(0.016, &mut model, &port, 0.5, nothing), SpawnInputAction::Spawn, "the pointer over nothing");
    input.key(&model, "Enter", true, false, true, |_, _| None);
    let on_lark = |_: &SpawnModel, _: f64, _: f64| Some(SpawnHitTarget::Class(1));
    assert_eq!(input.update(0.016, &mut model, &port, 0.5, on_lark), SpawnInputAction::None);
    assert_eq!(model.class_index, 1, "Enter on a class picks it, as a click does");
    // A held Enter repeats nothing: one press, one action.
    input.key(&model, "Enter", true, true, true, |_, _| None);
    assert_eq!(input.update(0.016, &mut model, &port, 0.5, nothing), SpawnInputAction::None);
}

#[test]
fn after_a_hero_dies_the_screen_opens_on_the_first_class_not_a_locked_one() {
    let mut port = Port::new();
    port.inspect_locked = true;
    port.close(1, 3, false);
    let mut model = opened(&port);
    model.close();
    // The hero's row sat below the four classes; it went with the hero.
    port.human.class_index = 4;
    model.open(&port, OpenReason::Death);
    assert_eq!(model.class_index, 0);
    // The class last played, when it is still open, is kept.
    model.close();
    port.human.class_index = 2;
    model.open(&port, OpenReason::Death);
    assert_eq!(model.class_index, 2);
    // A class the player cannot take now is never the one the screen opens on.
    model.close();
    port.human.class_index = 3;
    model.open(&port, OpenReason::Death);
    assert_eq!(model.class_index, 0);
}
