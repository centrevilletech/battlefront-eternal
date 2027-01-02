use super::{Instance, MapEffects, Sight, Spawner, Wakes};
use crate::online::{
    fountains::Fountain,
    steam::Volume,
    weather::{
        headset::{turned, view},
        tracked_views,
    },
};
use bfe_presentation::{layout::frame, Content, Limits, Presentation};
use std::f64::consts::PI;

fn source(position: [f64; 3]) -> Instance {
    Instance {
        source: 0,
        sky: false,
        group: 0,
        position,
        turn: [0., 0., 0., 1.],
        center: [position[0], position[1] + 8., position[2]],
        handle: None,
        warmup: 0.25,
        volume: None,
        fountain: None,
        repeat: 0.,
        rested: 0.,
    }
}

fn map() -> MapEffects {
    let mut vent = source([-32., 0., 30.]);
    vent.volume = Some(Volume {
        position: vent.position,
        direction: [0., 1., 0.],
        extent: [6., 5.5, 6.],
        kind: 0.,
    });
    let mut jet = source([-35., 0., 30.]);
    jet.fountain = Some(Fountain {
        slot: 0,
        position: jet.position,
        level: 0.,
        low: -1.,
    });
    MapEffects {
        instances: vec![source([0., 0., 30.]), vent, jet],
        attachments: Vec::new(),
        reach: 120.,
        camera: None,
        tracked: None,
        enhanced: true,
        jets: true,
        volumes: Vec::with_capacity(1),
        fountains: Vec::with_capacity(1),
        started: 0,
        visible: 0,
        show: Vec::new(),
        show_next: 0,
        show_clock: 0.,
        show_handle: None,
        blasts: Vec::new(),
        wakes: Wakes::new(),
        report: None,
    }
}

fn spawner() -> Spawner {
    let content = Content {
        definitions: vec![],
        groups: vec![vec![]],
        swbf2_particle_axes: false,
    };
    let limits = Limits {
        effects: 8,
        emitters: 8,
        particles: 8,
        commands: 16,
        events: 8,
    };
    let mut owner = Presentation::new(content, limits);
    owner.input[frame::VERSION] = bfe_presentation::layout::VERSION as f64;
    owner.input[frame::PRESENT] = 1.;
    Spawner::new(owner)
}

#[test]
fn a_turn_publishes_each_source_once_and_returning_to_mono_kills_the_stock_handle() {
    let mut effects = spawner();
    let mut map = map();
    let base = view([0.; 3], 0., [-1., 1., 1., -1.]);
    map.view(&base.values, [0.; 3]);
    map.update(&mut effects, 0.01);
    assert_eq!(map.visible, 0);
    map.tracked = Some(turned());
    map.update(&mut effects, 0.01);
    let handle = map.instances[0].handle.unwrap();
    assert_eq!(map.visible, 3);
    assert_eq!(map.started, 1);
    assert_eq!(map.volumes.len(), 1);
    assert_eq!(map.fountains.len(), 1);
    assert_eq!(effects.owner.input[frame::COMMANDS], 2.); // start and prewarm
    map.update(&mut effects, 0.01);
    assert_eq!(map.instances[0].handle, Some(handle));
    assert_eq!(map.started, 1);
    assert_eq!(effects.owner.input[frame::COMMANDS], 2.);
    map.view(&base.values, [0.; 3]);
    map.update(&mut effects, 0.01);
    assert!(map.tracked.is_none());
    assert!(map.instances[0].handle.is_none());
    assert!(map.volumes.is_empty() && map.fountains.is_empty());
    assert_eq!(map.visible, 0);
    assert_eq!(effects.owner.input[frame::COMMANDS], 3.);
}

#[test]
fn range_and_frustum_must_pass_in_the_same_eye() {
    let pair = tracked_views(&[
        view([0.; 3], 0., [-1., 1., 1., -1.]),
        view([0., 0., -0.065], PI, [-1., 1., 1., -1.]),
    ]);
    let sight = Sight::Tracked(&pair);
    for radius in [7., 9., 16.] {
        let outside = [0., 0., 89.98];
        assert!(!sight.sees(outside, outside, radius, 90. * 90.));
        let inside = [0., 0., 89.90];
        assert!(sight.sees(inside, inside, radius, 90. * 90.));
    }
}

#[test]
fn even_a_map_without_emitters_clears_the_cached_pose_views() {
    let mut map = map();
    map.instances.clear();
    map.tracked = Some(turned());
    map.view(&[0.; 32], [0.; 3]);
    assert!(map.tracked.is_none());
}

#[test]
fn looking_away_does_not_replay_a_burst_or_skip_its_rest() {
    let base = view([0.; 3], 0., [-1., 1., 1., -1.]);
    let mut map = map();
    map.instances.truncate(1);
    map.instances[0].repeat = 5.;
    map.view(&base.values, [0.; 3]);
    let mut effects = spawner();
    map.tracked = Some(turned());
    map.update(&mut effects, 0.01);
    let handle = map.instances[0].handle.unwrap();
    map.view(&base.values, [0.; 3]);
    map.update(&mut effects, 0.01);
    assert_eq!(map.visible, 0);
    assert_eq!(map.instances[0].handle, Some(handle));
    assert_eq!(effects.owner.input[frame::COMMANDS], 2.);
    // The empty group finishes immediately. Time out of view counts
    // toward the next burst, even if the player looks back partway.
    effects.frame();
    assert!(!effects.playing(handle));
    effects.owner.input[frame::COMMANDS] = 0.;
    map.update(&mut effects, 3.);
    map.tracked = Some(turned());
    map.update(&mut effects, 1.);
    assert_eq!(map.started, 1);
    map.update(&mut effects, 1.);
    assert_eq!(map.started, 2);
    assert_ne!(map.instances[0].handle, Some(handle));
    effects.frame();
    map.view(&base.values, [0.; 3]);
    map.update(&mut effects, 6.);
    assert_eq!(map.started, 2);
    map.reset(&mut effects);
    assert_eq!(map.instances[0].rested, 0.);
}

#[test]
fn a_distant_dome_plays_in_its_own_space_and_ignores_near_scene_reach() {
    let mut effects = spawner();
    let mut map = map();
    let mut sky = source([0., 30., 6000.]);
    sky.sky = true;
    map.instances = vec![sky, source([0., 30., 6000.])];
    let base = view([0.; 3], 0., [-1., 1., 1., -1.]);
    map.view(&base.values, [100., 10., -100.]);
    map.update(&mut effects, 0.01);
    assert_eq!(map.visible, 1);
    let handle = map.instances[0].handle.unwrap();
    map.tracked = Some(turned());
    map.update(&mut effects, 0.01);
    assert_eq!(map.instances[0].handle, Some(handle));
    assert!(map.instances[1].handle.is_none());
    assert_eq!(map.started, 1);
}
