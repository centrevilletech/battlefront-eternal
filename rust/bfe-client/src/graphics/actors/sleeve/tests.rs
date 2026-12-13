use super::*;
use crate::graphics::actors::{
    pose,
    tests::{row, input, triangle},
    Surface,
};
use bfe_content_native::geometry::{Attribute, Geometry, Scalar};

fn tube() -> Geometry {
    // Each wall owns a separate UV island with coincident position twins.
    let mut mesh = triangle(false);
    let mut position = Vec::<f32>::new();
    let mut uv = Vec::<f32>::new();
    mesh.indices.clear();
    let corners = [[-0.04, -0.04], [0.04, -0.04], [0.04, 0.04], [-0.04, 0.04]];
    for i in 0..4 {
        let start = 4 * i as u32;
        for z in [-0.02, 0.25] {
            for j in 0..2 {
                let [x, y] = corners[(i + j) % 4];
                position.extend([x, y, z]);
                uv.extend([i as f32 / 4., j as f32]);
            }
        }
        mesh.indices.extend([0, 1, 2, 1, 3, 2].map(|k| k + start));
    }
    mesh.vertices = 16;
    let bytes = |v: Vec<f32>| {
        v.into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<u8>>()
    };
    mesh.buffers = vec![bytes(position), bytes([0., 1., 0.].repeat(16)), bytes(uv)];
    mesh.attributes.push(Attribute {
        name: "uv".into(),
        buffer: 2,
        size: 2,
        scalar: Scalar::Float,
        normalized: false,
        offset: 0,
        stride: 0,
    });
    mesh
}

#[test]
fn closure_is_bound_to_the_pose_and_texture_not_the_eye() {
    let mut actors = Actors::default();
    let mut r = row(4);
    r[draw::REC_TEXTURES] = 42.;
    r[draw::REC_WORLD + 14] = -0.52;
    r[draw::REC_MOTION_ID] = 14.;
    let bank = input(&[r]);
    actors.admit_arm("bone_l_forearm", &r);
    actors.enable(&[42]);
    actors.admit(4, &tube(), Surface::default());
    actors.admit_arm("BONE_L_ForeArm", &r);
    actors.append_view(&bank, &[], 1, 1.);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    actors.pose(&bank, &[], 0..1);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
    actors.append_view(&bank, &[], 1, 1.);
    assert_eq!(actors.draws.len(), 2);
    assert_eq!(actors.draws[1].texture, Some(0));
    assert_eq!(actors.draws[1].indices, 24..actors.indices.len() as u32);
    assert_eq!(actors.vertices.len(), 32 + 8 * RINGS.len());
    assert_eq!(actors.previous.len(), actors.vertices.len());
    assert!(actors.indices[48..]
        .iter()
        .all(|&i| (32..actors.vertices.len()).contains(&(i as usize))));
    for slice in actors.vertices[32..].as_chunks::<8>().0 {
        for [a, b] in slice.as_chunks::<2>().0 {
            assert_eq!(a.uv[0], b.uv[0]);
            assert_ne!(a.uv[1], b.uv[1]);
            assert!(a.position.iter().chain(&a.normal).all(|c| c.is_finite()));
        }
    }
    let tip = actors.vertices.last().unwrap().position;
    assert_eq!(tip, [-0.20, -0.205, 0.04]);
    let old: Vec<_> = actors.vertices[32..].iter().map(|v| v.position).collect();
    let mut turned = bank.clone();
    turned[frame::VIEW + 12] = 0.2;
    actors.eyes = Some([pose::Lens::read(&turned), pose::Lens::read(&turned)]);
    actors.pose(&bank, &[], 0..0);
    actors.append_view(&bank, &[], 1, 1.);
    assert_eq!(old, actors.previous[16..]);
    assert!(actors.vertices[16..]
        .iter()
        .zip(old)
        .all(|(v, p)| v.position == p));
    actors.eyes = None;
    actors.pose(&bank, &[], 0..0);
    actors.append_view(&bank, &[], 1, 1.);
    assert_eq!(
        (
            actors.vertices.len(),
            actors.indices.len(),
            actors.previous.len()
        ),
        (16, 24, 16)
    );
}

#[test]
fn texture_follows_a_continuous_strip_in_either_direction_only() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(7, &tube(), Surface::default());
    let source = actors
        .catalog
        .as_mut()
        .unwrap()
        .geometry
        .get_mut(&7)
        .unwrap();
    let span = |s: &Source| Sleeve::measure(s, -1.).unwrap().uv_span;
    assert_eq!(span(source), [[0., 0.]; 4]);
    for vertex in &mut source.vertices {
        vertex.uv[0] = if vertex.position[2] < 0. {
            0.125
        } else {
            0.875
        };
    }
    assert_eq!(span(source), [[0.6, 0.]; 4]);
    for vertex in &mut source.vertices {
        vertex.uv = [vertex.uv[1], 1. - vertex.uv[0]];
    }
    assert_eq!(span(source), [[0., -0.6]; 4]);
    // Separate strips abut vertical and horizontal cuff edges. Neither
    // may cross the empty interval between them.
    for (i, v) in source.vertices.iter_mut().enumerate() {
        let along = if v.position[2] < 0. { 0. } else { 0.25 };
        v.uv = if i < 8 {
            [along, v.uv[0] * 0.25]
        } else {
            [0.5 + v.uv[0] * 0.25, 0.5 - along]
        };
    }
    let mixed = span(source);
    assert_eq!(mixed.iter().filter(|&&v| v == [0.2, 0.]).count(), 2);
    assert_eq!(mixed.iter().filter(|&&v| v == [0., -0.2]).count(), 2);
}

#[test]
fn missing_faces_closed_caps_other_bones_and_out_of_range_anchors_are_untouched() {
    let mut actors = Actors::default();
    let mut r = row(7);
    let mut open = tube();
    open.indices.truncate(18);
    let mut closed = tube();
    closed.indices.extend([0, 8, 4, 0, 12, 8]);
    actors.enable(&[]);
    for (mesh, bone) in [
        (closed, "bone_l_forearm"),
        (open, "bone_l_forearm"),
        (tube(), "bone_l_hand"),
    ] {
        actors.admit(7, &mesh, Surface::default());
        actors.admit_arm(bone, &r);
        assert!(actors.catalog.as_ref().unwrap().geometry[&7]
            .sleeve
            .is_none());
    }
    actors.admit_arm("bone_r_forearm", &r);
    assert!(actors.catalog.as_ref().unwrap().geometry[&7]
        .sleeve
        .is_some());
    r[draw::REC_WORLD + 14] = -1.5;
    let bank = input(&[r]);
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    actors.append_view(&bank, &[], 1, 1.);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
}
