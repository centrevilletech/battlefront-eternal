use super::*;

const HIT: ShockOverlay = ShockOverlay {
    time: 0.75,
    intensity: 0.7,
    seed: 91.,
    color: [0.2, 0.5, 1.],
};

fn add(frame: &mut Publication, record: usize, fade: f64) {
    let mut mesh = [Vertex::default(); 3];
    mesh[0].position = [1., 2., 3.];
    frame.append(record, fade, &mesh, 7, 12..15, [7., 8., 9.], true);
}

#[test]
fn only_live_body_ranges_publish_and_they_expire_after_one_pose() {
    let mut frame = Publication::default();
    frame.body(0..1, || panic!("unrelated renderer evaluated the owner"));
    frame.begin();
    frame.body(0..0, || panic!("no room in record bank"));
    frame.body(1..2, || None);
    frame.body(3..5, || Some(HIT));
    frame.body(9..10, || Some(HIT));
    frame.prepare();
    for i in 0..12 {
        add(&mut frame, i, if i == 4 { 1. } else { 0.25 });
    }
    assert_eq!(frame.parts.len(), 2);
    assert_eq!(frame.parts[0].indices, 12..15);
    assert_eq!(frame.parts[0].base, 7);
    assert_eq!(frame.parts[1].bind, 3);
    assert!(frame.parts[1].mirrored);
    assert_eq!(frame.bind.len(), 6);
    assert_eq!(frame.bind[3], [1., 2., 3.]);
    assert_eq!(frame.parameters[0][0], [0.75, 0.7 * 0.75, 91., 0.012]);
    assert_eq!(frame.parameters[1][1], [0.2, 0.5, 1., 0.]);
    frame.body(3..4, || panic!("foreground pass consulted the world owner"));
    frame.prepare();
    add(&mut frame, 3, 0.);
    assert!(frame.bind.is_empty() && frame.parts.is_empty() && frame.parameters.is_empty());
}

#[test]
fn one_invalid_range_cannot_poison_other_parts_or_force_new_allocations() {
    let mut frame = Publication::default();
    let mut capacity = None;
    for _ in 0..3 {
        frame.begin();
        frame.body(0..1, || {
            Some(ShockOverlay {
                seed: f64::MAX,
                ..HIT
            })
        });
        frame.body(1..6, || Some(HIT));
        frame.prepare();
        add(&mut frame, 0, 0.);
        add(&mut frame, 1, f64::NAN);
        frame.append(2, 0., &[Vertex::default()], 0, 0..0, [0.; 3], false);
        frame.append(3, 0., &[], 0, 0..3, [0.; 3], false);
        frame.append(
            4,
            0.,
            &[Vertex::default()],
            usize::MAX,
            0..3,
            [0.; 3],
            false,
        );
        add(&mut frame, 5, -1.);
        assert_eq!(frame.parts.len(), 1);
        assert_eq!(frame.parameters[0][0][1], 0.7);
        let now = [
            frame.bodies.capacity(),
            frame.parts.capacity(),
            frame.bind.capacity(),
            frame.parameters.capacity(),
        ];
        assert_eq!(*capacity.get_or_insert(now), now);
    }
}
