//! The labels on the stage's own camera, with the labels' own face.
use super::*;
use bfe_battle_ui::spawn::{map_labels::LABEL_PAD, spawn_map_metrics};
use bfe_shell::page::SpawnFacts;

/// Windows from 1280x720 to 2560x1440 and the 4:3 shapes, each with the
/// interface scale the client gives it.
const WINDOWS: [([f64; 2], f64); 7] = [
    ([1280., 720.], 1.),
    ([1920., 1080.], 1.),
    ([2560., 1440.], 4. / 3.),
    ([2560., 1440.], 1.),
    ([1024., 768.], 1.),
    ([1440., 1080.], 1.),
    ([1600., 1200.], 10. / 9.),
];

struct Stage {
    rig: Rig,
    layout: SpawnLayout,
    metrics: SpawnMapMetrics,
    look: usize,
}

fn stage(window: [f64; 2], scale: f64, look: usize) -> Stage {
    let size = [window[0] / scale, window[1] / scale];
    let facts = SpawnFacts { look, goals: 2, switchable: true, classes: 6, scale, ..SpawnFacts::default() };
    let layout = SpawnLayout::new(size[0], size[1], facts);
    let mut rig = Rig::new();
    rig.frame(layout, look == 1);
    let metrics = spawn_map_metrics(window, scale, layout.map);
    Stage { rig, layout, metrics, look }
}

fn posts(at: &[(&str, f64, f64)]) -> Vec<SpawnPostEntry> {
    at.iter()
        .enumerate()
        .map(|(i, &(name, x, y))| SpawnPostEntry {
            name: format!("cp{i}"),
            display_name: name.into(),
            // `on_disc` of the default projection gives back x and y.
            position: [x * 256., 0., -y * 256.],
            owner: 1,
            eligible: true,
            vehicles: Vec::new(),
        })
        .collect()
}

const MAP: [(&str, f64, f64); 6] = [
    ("Stone Gate", -0.47, 0.42),
    ("Granary", 0.13, 0.55),
    ("Northern Watch", 0.46, 0.14),
    ("Market Square", 0.0, -0.32),
    ("Ferry Dock", -0.38, -0.38),
    ("Causeway", 0.45, -0.46),
];

fn update(labels: &mut Labels, stage: &Stage, posts: &[SpawnPostEntry], picked: Option<&str>) {
    labels.update(&stage.rig, stage.layout, stage.look, stage.metrics, MapProjection::default(), posts, picked, 1. / 60.);
}

/// The name stands whole in its box in the face the screen sets it in.
fn whole(label: &LiveLabel) {
    let face = fontdue::Font::from_bytes(
        include_bytes!("../../../../assets/fonts/saira-500.ttf").as_slice(),
        fontdue::FontSettings::default(),
    )
    .unwrap();
    for line in &label.lines {
        let width: f64 = line
            .chars()
            .map(|c| f64::from(face.metrics(c, 100.).advance_width) / 100. + TRACKING)
            .sum::<f64>()
            * label.font;
        let room = label.rect[2] - label.rect[0] - 2. * LABEL_PAD[0] * label.font;
        assert!(width <= room + 1e-4, "{line}: {width} in {room}");
    }
}

#[test]
fn every_label_stands_whole_and_clear_in_every_window_and_look() {
    let long = [
        ("Northern Landing Complex", -0.47, 0.42),
        ("Southern Landing Complex", -0.38, -0.38),
        ("Abandoned Power Station X", 0.13, 0.55),
        ("Donaukraftwerkstattwache", 0.0, -0.32),
        ("Eastern Hangar Approach 2", 0.46, 0.14),
        ("Reactor Control Terrace 3", 0.45, -0.46),
    ];
    for names in [&MAP, &long] {
        let posts = posts(names);
        for (window, scale) in WINDOWS {
            for look in 0..3 {
                let stage = stage(window, scale, look);
                let mut labels = Labels::default();
                update(&mut labels, &stage, &posts, None);
                assert_eq!(labels.placed.overlaps, 0, "{window:?} look {look}: {:?}", labels.placed);
                for i in 0..posts.len() {
                    let label = labels.live(&stage.rig, stage.rig.rest(), i).expect("a label");
                    whole(&label);
                    let r = label.rect;
                    assert!(r[0] >= 0. && r[1] >= 0. && r[2] <= stage.layout.width && r[3] <= stage.layout.height);
                }
                if std::ptr::eq(names, &MAP) {
                    // The largest text on the disc (2560x1440 with the interface held at
                    // 100%) and the smallest disc (1024x768) leave a box touching another
                    // post's picked ring.
                    let ringed = usize::from(window[0] == 1024. || (window[0] == 2560. && scale == 1.));
                    assert!(
                        labels.placed.outside == 0 && labels.placed.ringed <= ringed,
                        "{window:?}@{scale} look {look}: {:?}",
                        labels.placed
                    );
                }
            }
        }
    }
}

/// While the screen opens, the camera sways, the pointer pulls it and the
/// picked post changes, no label changes its place, and none moves farther in
/// a frame than the disc does.
#[test]
fn labels_ride_the_disc_and_never_change_places() {
    let posts = posts(&MAP);
    let mut stage = stage([1920., 1080.], 1., 2);
    let mut labels = Labels::default();
    stage.rig.open();
    update(&mut labels, &stage, &posts, Some("cp0"));
    let placed = labels.placed.clone();
    // Points of the disc to measure its own motion by.
    let rim: Vec<[f64; 2]> = (0..16)
        .map(|i| {
            let turn = f64::from(i) * std::f64::consts::TAU / 16.;
            [turn.cos(), turn.sin()]
        })
        .collect();
    let mut strength = 0.;
    let mut before: Option<(Vec<[f64; 2]>, Vec<LiveLabel>)> = None;
    for frame in 0..900 {
        let dt = 1. / 60.;
        if frame == 300 {
            stage.rig.changed(true);
        }
        if frame == 480 {
            stage.rig.changed(false);
        }
        let swing = f64::from(frame) / 90.;
        stage.rig.pointer(swing.sin(), swing.cos());
        strength += (1. - strength) * (dt * 3.5f64).min(1.);
        stage.rig.update(dt, 16. / 9.);
        let picked = format!("cp{}", frame / 120 % 6);
        update(&mut labels, &stage, &posts, Some(&picked));
        assert_eq!(labels.placed, placed, "frame {frame}");
        let pose = stage.rig.now(strength);
        let disc: Vec<[f64; 2]> = rim.iter().map(|p| stage.rig.point(pose, p[0], p[1], stage.layout)).collect();
        let live: Vec<LiveLabel> = (0..posts.len()).map(|i| labels.live(&stage.rig, pose, i).unwrap()).collect();
        if let Some((disc_was, live_was)) = &before {
            let step = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
            let most = disc.iter().zip(disc_was).map(|(&a, &b)| step(a, b)).fold(0., f64::max);
            for (now, was) in live.iter().zip(live_was) {
                let middle = |l: &LiveLabel| [(l.rect[0] + l.rect[2]) * 0.5, (l.rect[1] + l.rect[3]) * 0.5];
                let moved = step(middle(now), middle(was));
                // A label stands off its post, so the disc growing carries it a
                // little farther than the rim alone moves.
                assert!(moved <= most * 1.5 + 0.05, "frame {frame}: a label moved {moved}, the disc {most}");
                assert!((now.scale - was.scale).abs() < 0.05, "frame {frame}: {} to {}", was.scale, now.scale);
                assert_eq!((now.lines.clone(), now.font), (was.lines.clone(), was.font));
                let width = |l: &LiveLabel| l.rect[2] - l.rect[0];
                assert!((width(now) - width(was)).abs() < 1e-6, "a box keeps its size");
            }
        }
        before = Some((disc, live));
    }
}

#[test]
fn the_picked_label_grows_over_several_frames() {
    let posts = posts(&MAP);
    let stage = stage([1280., 720.], 1., 1);
    let mut labels = Labels::default();
    update(&mut labels, &stage, &posts, Some("cp0"));
    let at = |labels: &Labels| labels.live(&stage.rig, stage.rig.rest(), 1).unwrap();
    assert_eq!(at(&labels).emphasis, 0.);
    update(&mut labels, &stage, &posts, Some("cp1"));
    let first = at(&labels);
    assert!(first.emphasis > 0. && first.emphasis < 0.5 && first.scale > 1. && first.scale < EMPHASIS);
    for _ in 0..60 {
        update(&mut labels, &stage, &posts, Some("cp1"));
    }
    assert!((at(&labels).scale - EMPHASIS).abs() < 1e-3);
}

#[test]
fn a_new_name_or_window_places_the_labels_again() {
    let mut all = posts(&MAP);
    let first = stage([1920., 1080.], 1., 2);
    let mut labels = Labels::default();
    update(&mut labels, &first, &all, None);
    let was = labels.placed.clone();
    all[0].owner = 2;
    update(&mut labels, &first, &all, None);
    assert_eq!(labels.placed, was, "a captured post keeps the labels' places");
    all[0].display_name = "Northern Landing Complex".into();
    update(&mut labels, &first, &all, None);
    assert_ne!(labels.placed, was);
    let was = labels.placed.clone();
    update(&mut labels, &stage([1280., 720.], 1., 2), &all, None);
    assert_ne!(labels.placed, was);
}

/// The labels of recorded maps: `BFE_SPAWN_LABEL_CASES` names a file with one
/// map a line, `map<TAB>NAME@x,y;NAME@x,y` (the client's own log line of a
/// view gives the second part). The names are the games' own, so the file is
/// not part of the source.
#[test]
#[ignore = "requires a recorded cases file in BFE_SPAWN_LABEL_CASES"]
fn recorded_maps_show_every_name_whole_and_clear() {
    let path = std::env::var_os("BFE_SPAWN_LABEL_CASES").expect("set BFE_SPAWN_LABEL_CASES to run this test");
    let text = std::fs::read_to_string(path).expect("the cases file");
    let (mut cases, mut given_up) = (0, 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (map, list) = line.split_once('\t').expect("map<TAB>posts");
        let entries: Vec<(&str, f64, f64)> = list
            .split(';')
            .map(|post| {
                let (name, at) = post.rsplit_once('@').expect("NAME@x,y");
                let (x, y) = at.split_once(',').expect("x,y");
                (name, x.parse().unwrap(), y.parse().unwrap())
            })
            .collect();
        let posts = posts(&entries);
        for (window, scale) in WINDOWS {
            for look in 0..3 {
                let stage = stage(window, scale, look);
                let mut labels = Labels::default();
                update(&mut labels, &stage, &posts, None);
                let placed = &labels.placed;
                assert_eq!(placed.overlaps, 0, "{map} {window:?} look {look}: {placed:?}");
                for i in 0..posts.len() {
                    if let Some(label) = labels.live(&stage.rig, stage.rig.rest(), i) {
                        whole(&label);
                    }
                }
                cases += 1;
                if placed.outside + placed.ringed + placed.style > 0 {
                    given_up += 1;
                    println!(
                        "{map} {window:?}@{scale:.2} look {look}: style {}, {} past the disc, {} over a ring",
                        placed.style, placed.outside, placed.ringed
                    );
                }
            }
        }
    }
    println!("{cases} views, {given_up} gave something up");
    assert!(cases > 0);
}

/// Walker posts move and appear while the screen is open.
#[test]
fn a_moving_post_carries_its_label_and_a_new_one_moves_no_other() {
    let mut all = posts(&MAP);
    let stage = stage([1920., 1080.], 1., 2);
    let mut labels = Labels::default();
    update(&mut labels, &stage, &all, None);
    let was = labels.placed.clone();
    let before = labels.live(&stage.rig, stage.rig.rest(), 5).unwrap();
    all[5].position[0] -= 0.2 * 256.;
    update(&mut labels, &stage, &all, None);
    assert_eq!(labels.placed, was, "a post that walks keeps every label's place");
    let after = labels.live(&stage.rig, stage.rig.rest(), 5).unwrap();
    assert!(after.rect[0] < before.rect[0] - 20., "its label walks with it");
    all.push(posts(&[("Crawler", -0.05, 0.1)]).remove(0));
    all[6].name = "transport-1".into();
    update(&mut labels, &stage, &all, None);
    assert_eq!(labels.placed.labels[..6], was.labels[..]);
    assert!(labels.placed.labels[6].is_some());
}

#[test]
fn a_post_off_the_map_is_held_at_the_rim() {
    let projection = MapProjection::default();
    let inside = on_disc([128., 0., -64.], projection);
    assert_eq!(inside, [0.5, 0.25]);
    let [x, y] = on_disc([314., 0., 123.], projection);
    assert!((x.hypot(y) - 0.92).abs() < 1e-9 && x > 0. && y < 0.);
}

/// The class windows and the other team's longer objectives change the screen's
/// layout without changing which side of its post a label stands on.
#[test]
fn switching_class_and_team_keeps_every_label_on_its_side() {
    let all = posts(&MAP);
    let mut stage = stage([1920., 1080.], 1., 2);
    let mut labels = Labels::default();
    update(&mut labels, &stage, &all, None);
    let was = labels.placed.clone();
    let facts = |goals, picked| SpawnFacts { look: 2, goals, switchable: true, classes: 6, picked, ..SpawnFacts::default() };
    // Another class unfolded: the disc does not move, so nothing is placed again.
    stage.layout = SpawnLayout::new(1920., 1080., facts(2, 4));
    update(&mut labels, &stage, &all, None);
    assert_eq!(labels.placed, was);
    // One more objective line moves the disc down and shrinks it a little.
    stage.layout = SpawnLayout::new(1920., 1080., facts(3, 4));
    stage.rig.frame(stage.layout, false);
    update(&mut labels, &stage, &all, None);
    for (now, before) in labels.placed.labels.iter().zip(&was.labels) {
        let (now, before) = (now.as_ref().unwrap(), before.as_ref().unwrap());
        assert_eq!(now.lines, before.lines);
        for axis in 0..2 {
            assert!((now.offset[axis] - before.offset[axis]).abs() < 12., "{now:?} was {before:?}");
        }
    }
}
