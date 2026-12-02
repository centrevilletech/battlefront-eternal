//! The placement rule over invented maps and names.
use super::*;

/// A wide proportional face: no real glyph run of the labels' font is wider.
fn measure(text: &str) -> f64 {
    text.chars()
        .map(|c| match c {
            ' ' => 0.3,
            'I' | '1' => 0.4,
            'M' | 'W' => 1.0,
            _ => 0.72,
        } + TRACKING)
        .sum()
}

/// A tilted disc `width` across, its posts given in the disc's own `-1..1`.
fn view(width: f64, font: f64, posts: &[(&str, f64, f64)]) -> MapView {
    let center = [width * 0.5 + 40., width * 0.4 + 40.];
    let (rx, ry) = (width * 0.5, width * 0.4);
    let point = |x: f64, y: f64| [center[0] + x * rx, center[1] - y * ry];
    MapView {
        posts: posts
            .iter()
            .map(|&(caption, x, y)| MapPost {
                caption: caption.to_string(),
                anchor: point(x, y),
                icon: [width * 0.03, width * 0.024],
                ring: [width * 0.065, width * 0.05],
                kept: None,
            })
            .collect(),
        disc: (0..48)
            .map(|i| {
                let turn = f64::from(i) * std::f64::consts::TAU / 48.;
                point(0.97 * turn.cos(), 0.97 * turn.sin())
            })
            .collect(),
        bounds: [16., 16., width + 64., width * 0.8 + 64.],
        font,
        min_font: 10.,
    }
}

fn boxes(view: &MapView, placed: &MapLabels) -> Vec<(usize, [f64; 4])> {
    placed
        .labels
        .iter()
        .enumerate()
        .filter_map(|(i, label)| {
            let label = label.as_ref()?;
            let a = view.posts[i].anchor;
            let middle = [a[0] + label.offset[0], a[1] + label.offset[1]];
            Some((i, around(middle, [label.size[0] * 0.5 * EMPHASIS, label.size[1] * 0.5 * EMPHASIS])))
        })
        .collect()
}

/// Every name stands whole in a box of its own, clear of the other boxes and
/// of every post's icon, with its own ring uncovered.
fn check(view: &MapView, placed: &MapLabels) {
    assert_eq!(placed.labels.len(), view.posts.len());
    assert_eq!(placed.overlaps, 0, "{placed:?}");
    for (post, label) in view.posts.iter().zip(&placed.labels) {
        let Some(label) = label else {
            assert!(post.caption.trim().is_empty(), "{} has no label", post.caption);
            continue;
        };
        let shown = format!("{}{}", label.lines[0], label.lines[1]);
        let kept = |s: &str| s.chars().filter(|c| *c != ' ').collect::<String>();
        assert_eq!(kept(&shown), kept(&post.caption), "a name loses none of its letters");
        for line in &label.lines {
            assert!(
                measure(line) * label.font <= label.size[0] - 2. * LABEL_PAD[0] * label.font + 1e-6,
                "{line} is wider than its box"
            );
        }
        assert!(label.font >= view.min_font - 1e-9);
    }
    let boxes = boxes(view, placed);
    for (n, &(i, rect)) in boxes.iter().enumerate() {
        let b = view.bounds;
        assert!(rect[0] >= b[0] && rect[1] >= b[1] && rect[2] <= b[2] && rect[3] <= b[3]);
        assert!(!meets_ellipse(rect, view.posts[i].anchor, view.posts[i].ring), "{} covers its ring", view.posts[i].caption);
        for (j, post) in view.posts.iter().enumerate() {
            assert!(j == i || !meets_ellipse(rect, post.anchor, post.icon), "{} covers {}", view.posts[i].caption, post.caption);
        }
        for &(j, other) in &boxes[n + 1..] {
            assert_eq!(overlap(rect, other), 0., "{} over {}", view.posts[i].caption, view.posts[j].caption);
        }
    }
}

const SIX: [(&str, f64, f64); 6] = [
    ("Stone Gate", -0.52, 0.38),
    ("Granary", 0.14, 0.55),
    ("Northern Watch", 0.52, 0.18),
    ("Market Square", 0.02, -0.36),
    ("Ferry Dock", -0.4, -0.4),
    ("Causeway", 0.5, -0.5),
];

const LONG: [(&str, f64, f64); 8] = [
    ("Northern Landing Complex", -0.55, 0.45),
    ("Southern Landing Complex", -0.5, -0.45),
    ("Abandoned Power Station", 0.0, 0.62),
    ("Donaukraftwerkstattwache", 0.02, -0.62),
    ("Eastern Hangar Approach", 0.58, 0.35),
    ("Western Hangar Approach", -0.68, 0.02),
    ("Reactor Control Terrace", 0.62, -0.3),
    ("Central Plaza Fountains", 0.03, 0.02),
];

/// Disc widths and font sizes as windows from 640x480 to 2560x1440 give them.
const SIZES: [(f64, f64); 5] = [(190., 12.), (300., 12.), (420., 13.5), (560., 16.2), (760., 18.)];

#[test]
fn every_name_stands_whole_and_clear_at_every_size() {
    for (width, font) in SIZES.into_iter().skip(1) {
        let view = view(width, font, &SIX);
        let placed = place_map_labels(&view, &measure);
        check(&view, &placed);
        assert_eq!((placed.outside, placed.ringed), (0, 0), "{width}: {placed:?}");
        assert!(width < 400. || placed.style == 0, "{width}: a map with room keeps the full size");
    }
}

#[test]
fn names_of_24_characters_wrap_or_shrink_and_are_never_cut() {
    assert!(LONG.iter().all(|(name, _, _)| name.chars().count() >= 23));
    for (width, font) in SIZES.into_iter().skip(2) {
        let view = view(width, font, &LONG);
        let placed = place_map_labels(&view, &measure);
        check(&view, &placed);
    }
}

#[test]
fn a_crowd_of_posts_still_covers_nothing() {
    let names: Vec<String> = (1..=10).map(|n| format!("Command Post {n}")).collect();
    let posts: Vec<(&str, f64, f64)> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let turn = i as f64 * 0.628;
            (name.as_str(), 0.28 * turn.cos(), 0.28 * turn.sin())
        })
        .collect();
    for (width, font) in SIZES.into_iter().skip(1) {
        let view = view(width, font, &posts);
        check(&view, &place_map_labels(&view, &measure));
    }
}

#[test]
fn posts_at_the_rim_keep_their_labels_on_the_disc() {
    let view = view(
        560.,
        16.,
        &[("North Rim", 0., 0.9), ("South Rim", 0., -0.9), ("East Rim", 0.9, 0.), ("West Rim", -0.9, 0.)],
    );
    let placed = place_map_labels(&view, &measure);
    check(&view, &placed);
    assert_eq!(placed.outside, 0, "{placed:?}");
}

#[test]
fn a_free_post_is_labelled_under_its_ring_without_a_line() {
    let view = view(560., 16., &[("Alone", 0.1, 0.2)]);
    let placed = place_map_labels(&view, &measure);
    let label = placed.labels[0].as_ref().unwrap();
    assert_eq!(label.offset[0], 0.);
    assert!(label.offset[1] > view.posts[0].ring[1]);
    assert_eq!(label.leader, None);
}

#[test]
fn a_label_sent_away_from_its_ring_is_tied_to_it_by_a_line() {
    let post = MapPost { caption: "Far".into(), anchor: [100., 100.], icon: [8., 6.], ring: [20., 15.], kept: None };
    let mut label = MapLabel { size: [60., 24.], font: 14., offset: [0., 90.], ..MapLabel::default() };
    let line = leader(&post, &label, label.offset).expect("a far label has a line");
    assert!((line[1] - 15.).abs() < 1e-9, "it starts on the ring: {line:?}");
    assert!((line[3] - 78.).abs() < 1e-9, "it ends on the box: {line:?}");
    label.offset = [0., 29.];
    assert_eq!(leader(&post, &label, label.offset), None);
}

#[test]
fn the_same_view_gives_the_same_places_whatever_the_posts_order() {
    let view = view(420., 13.5, &LONG);
    let first = place_map_labels(&view, &measure);
    assert_eq!(first, place_map_labels(&view, &measure));
    let mut reversed = view.clone();
    reversed.posts.reverse();
    let mut again = place_map_labels(&reversed, &measure);
    again.labels.reverse();
    assert_eq!(first.labels, again.labels);
}

#[test]
fn a_post_without_a_name_gets_no_label() {
    let view = view(560., 16., &[("", 0., 0.), ("Named", 0.4, 0.)]);
    let placed = place_map_labels(&view, &measure);
    assert!(placed.labels[0].is_none() && placed.labels[1].is_some());
    check(&view, &placed);
}

#[test]
fn a_long_name_breaks_where_its_lines_come_out_even() {
    assert_eq!(wrap_name("Ferry Dock", 40., &measure), ["Ferry Dock".to_string(), String::new()]);
    assert_eq!(wrap_name("Northern Landing Complex", 8., &measure), ["Northern".to_string(), "Landing Complex".to_string()]);
    assert_eq!(wrap_name("Twin-Towers", 5., &measure), ["Twin-".to_string(), "Towers".to_string()]);
    assert_eq!(wrap_name("Unbreakable", 2., &measure), ["Unbreakable".to_string(), String::new()]);
}

#[test]
fn a_name_no_break_can_narrow_takes_a_smaller_size() {
    let view = view(300., 16., &[("Donaukraftwerkstattwache", 0., 0.)]);
    let placed = place_map_labels(&view, &measure);
    let label = placed.labels[0].as_ref().unwrap();
    assert!(label.font < 16. && label.lines[1].is_empty());
    check(&view, &placed);
}

#[test]
fn a_map_with_no_room_still_shows_every_name() {
    let (width, font) = (90., 12.);
    let view = view(width, font, &LONG);
    let placed = place_map_labels(&view, &measure);
    assert!(placed.labels.iter().all(Option::is_some));
}

#[test]
fn labels_kept_stay_while_a_new_post_takes_a_free_place() {
    let mut view = view(560., 16., &SIX);
    let first = place_map_labels(&view, &measure);
    for (post, label) in view.posts.iter_mut().zip(&first.labels) {
        post.kept.clone_from(label);
    }
    // A walker comes up beside the square.
    let mut walker = view.posts[3].clone();
    walker.caption = "Walker".into();
    walker.anchor[0] += 60.;
    walker.kept = None;
    view.posts.push(walker);
    let then = place_map_labels(&view, &measure);
    // Every label that did not stand over the walker stayed.
    let moved = then.labels[..6].iter().zip(&first.labels).filter(|(a, b)| a != b).count();
    assert!(moved <= 1, "{moved} labels moved");
    assert!(then.labels[6].is_some());
    check(&view, &then);
}
