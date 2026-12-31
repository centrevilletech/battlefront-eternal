use super::*;
use bfe_presentation::cameras::lens::Arms;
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
    actors.append_view(&bank, &[], 1, Arms::OWN);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    actors.pose(&bank, &[], 0..1);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
    actors.append_view(&bank, &[], 1, Arms::OWN);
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
    actors.append_view(&bank, &[], 1, Arms::OWN);
    assert_eq!(old, actors.previous[16..]);
    assert!(actors.vertices[16..]
        .iter()
        .zip(old)
        .all(|(v, p)| v.position == p));
    actors.eyes = None;
    actors.pose(&bank, &[], 0..0);
    actors.append_view(&bank, &[], 1, Arms::OWN);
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
    let span = |s: &Source| Sleeve::measure(s, -1., false).unwrap().uv_span;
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
    actors.append_view(&bank, &[], 1, Arms::OWN);
    assert_eq!((actors.vertices.len(), actors.indices.len()), (16, 24));
}

/// Skin the sleeve's own mesh with one frame's rings, as either renderer does.
fn drawn(mesh: &Geometry, rings: &[[f32; 16]], part: &[f64; 16]) -> Vec<[f64; 3]> {
    let read = |at: usize| f32::from_le_bytes(mesh.buffers[0][at..at + 4].try_into().unwrap());
    (0..mesh.vertices)
        .map(|v| {
            let joint = usize::from(u16::from_le_bytes([mesh.buffers[1][v * 8], mesh.buffers[1][v * 8 + 1]]));
            let m = three::Matrix4 { elements: rings[joint].map(f64::from) };
            let mut p = Vector3::new(f64::from(read(v * 32)), f64::from(read(v * 32 + 4)), f64::from(read(v * 32 + 8)));
            p.apply_matrix4(&m).apply_matrix4(&three::Matrix4 { elements: *part });
            [p.x, p.y, p.z]
        })
        .collect()
}

#[test]
fn a_desktop_sleeve_is_the_headsets_with_rings_for_joints() {
    let mut actors = Actors::default();
    let mut r = row(4);
    r[draw::REC_WORLD + 14] = -0.52;
    let bank = input(&[r]);
    actors.enable(&[]);
    actors.admit(4, &tube(), Surface::default());
    actors.admit_arm("bone_l_forearm", &r);
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    actors.append_view(&bank, &[], 1, Arms::OWN);
    let headset = &actors.vertices[16..];

    let part: [f64; 16] = r[draw::REC_WORLD..draw::REC_WORLD + 16].try_into().unwrap();
    let view: [f64; 16] = bank[frame::VIEW..frame::VIEW + 16].try_into().unwrap();
    let (cuff, mesh) = Cuff::admit(&tube(), "bone_l_forearm").unwrap();
    let points = drawn(&mesh, &cuff.pose(&part, &view), &part);
    assert_eq!(points.len(), headset.len());
    for (i, (point, vertex)) in points.iter().zip(headset).enumerate() {
        for k in 0..3 {
            assert!((point[k] - f64::from(vertex.position[k])).abs() < 0.001, "vertex {i}: {point:?} {:?}", vertex.position);
        }
        let uv: [f32; 2] = std::array::from_fn(|k| f32::from_le_bytes(mesh.buffers[0][i * 32 + 24 + 4 * k..][..4].try_into().unwrap()));
        assert_eq!(uv, vertex.uv);
    }
}

#[test]
fn a_desktop_sleeve_leaves_the_picture_below_whichever_way_the_player_looks() {
    let (cuff, mesh) = Cuff::admit(&tube(), "bone_r_forearm").unwrap();
    let mut first = None;
    for pitch in [-1.2_f64, 0., 1.2] {
        let mut camera = three::Matrix4::default();
        camera.make_rotation_x(pitch);
        camera.elements[12] = 300.;
        camera.elements[13] = -40.;
        let mut place = three::Matrix4::default();
        place.make_translation(0.2, -0.3, -0.52);
        let mut part = camera;
        part.multiply(&place);
        let mut view = camera;
        view.invert();
        let mut points = drawn(&mesh, &cuff.pose(&part.elements, &view.elements), &part.elements);
        for p in &mut points {
            let mut v = Vector3::new(p[0], p[1], p[2]);
            v.apply_matrix4(&view);
            *p = [v.x, v.y, v.z];
        }
        // It ends behind the eye, under any supported picture.
        let [x, y, z] = *points.last().unwrap();
        assert!((x - 0.2).abs() < 0.001 && (y + 0.205).abs() < 0.001 && z > 0.03, "{x} {y} {z}");
        // Turning the view turns the sleeve with it.
        let before = first.get_or_insert_with(|| points.clone());
        assert!(before.iter().flatten().zip(points.iter().flatten()).all(|(a, b)| (a - b).abs() < 0.0001));
    }
}

#[test]
fn only_plain_openings_on_every_forearm_let_the_arms_widen() {
    assert!(Cuff::admit(&tube(), "bone_r_wrist").is_none());
    assert!(Cuff::admit(&triangle(false), "bone_r_forearm").is_none());
    let closes = |parts: &[(&'static str, bool)]| closes(parts.iter().copied());
    assert!(closes(&[("bone_l_forearm", true), ("bone_l_forearm", false), ("bone_r_forearm", true), ("bone_r_wrist", false)]));
    assert!(closes(&[("bone_r_forearm", true)]));
    assert!(!closes(&[("bone_l_forearm", false), ("bone_r_forearm", true)]));
    assert!(!closes(&[("dummyroot", false)]));
}

#[test]
fn a_place_too_near_the_shoulder_draws_nothing() {
    let (cuff, _) = Cuff::admit(&tube(), "bone_l_forearm").unwrap();
    let identity = three::Matrix4::default();
    let mut part = identity;
    part.make_translation(-0.2, -0.205, 0.06);
    assert_eq!(cuff.pose(&part.elements, &identity.elements), [[0.; 16]; Cuff::JOINTS]);
}

#[test]
fn a_sleeve_open_along_its_far_side_is_closed_with_one_straight_edge() {
    let mut mesh = tube();
    // Without its last wall the end is a chain of three edges.
    mesh.indices.truncate(18);
    let (cuff, slit) = Cuff::admit(&mesh, "bone_l_forearm").unwrap();
    let (whole, ring) = Cuff::admit(&tube(), "bone_l_forearm").unwrap();
    assert_eq!((slit.vertices, slit.indices.len()), (ring.vertices, ring.indices.len()));
    assert!(cuff.center.distance_to(&whole.center) < 1e-9);
    // Two openings are no plain sleeve, and a headset takes whole ones only.
    mesh.indices.drain(6..12);
    assert!(Cuff::admit(&mesh, "bone_l_forearm").is_none());
    let mut actors = Actors::default();
    actors.enable(&[]);
    let r = row(4);
    mesh.indices = tube().indices[..18].to_vec();
    actors.admit(4, &mesh, Surface::default());
    actors.admit_arm("bone_l_forearm", &r);
    assert!(actors.catalog.as_ref().unwrap().geometry[&4].sleeve.is_none());
}
