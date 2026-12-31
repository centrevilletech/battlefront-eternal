use super::*;
use bfe_presentation::cameras::lens::Arms;
use crate::graphics::actors::{
    draw, pose,
    source::Influences,
    tests::{input, row, triangle},
    Surface,
};

fn rig() -> [String; 8] {
    [
        "bone_pelvis",
        "bone_ribcage",
        "bone_l_upperarm",
        "bone_r_upperarm",
        "bone_head",
        "bone_r_hand",
        "bone_l_foot",
        "hp_pack",
    ]
    .map(String::from)
}

fn anchor(joint: usize) -> Option<Point> {
    match joint {
        0 => Some([0., -0.72, 0.]),
        2 => Some([-0.2, -0.25, 0.]),
        3 => Some([0.2, -0.25, 0.]),
        _ => None,
    }
}

#[test]
fn require_both_shoulders_near_the_body_camera() {
    let mut names = rig();
    let pose = |p| Body::from_pose(&names, anchor, p, [1., 0.]);
    let body = pose([0.; 3]).unwrap();
    assert!(body.shoulders[0][0] < 0. && body.shoulders[1][0] > 0.);
    assert!(body.shoulders.iter().all(|s| s[2] > 0.2 && s[1] < 0.));
    for p in [[0., 0., 1.], [f64::NAN, 0., 0.], [0., f64::INFINITY, 0.]] {
        assert!(pose(p).is_none());
    }
    for b in [None, anchor(2), Some([1., 0., 0.]), Some([f64::NAN; 3])] {
        assert!(Body::from_pose(
            &names,
            |i| if i == 3 { b } else { anchor(i) },
            [0.; 3],
            [1., 0.]
        )
        .is_none());
    }
    for i in 0..4 {
        let old = std::mem::take(&mut names[i]);
        assert!(Body::from_pose(&names, anchor, [0.; 3], [1., 0.]).is_none());
        names[i] = old;
    }
}

#[test]
fn costume_removes_whole_head_arm_and_gear_triangles_even_in_a_shared_material() {
    let body = Body::from_pose(&rig(), anchor, [0.; 3], [1., 0.]).unwrap();
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(2, &triangle(true), Surface::default());
    let mesh = actors
        .catalog
        .as_mut()
        .unwrap()
        .geometry
        .get_mut(&2)
        .unwrap();
    mesh.skin[1] = Influences {
        joints: [6, 1, 4, 0],
        weights: [0.25, 0.35, 0.4, 0.],
    };
    let mut out = Vec::new();
    let mut scratch = Scratch::default();
    for joint in [2, 3, 5, 7, u16::MAX] {
        mesh.skin[2] = Influences {
            joints: [joint, 1, 0, 0],
            weights: [0.51, 0.49, 0., 0.],
        };
        scratch.fit(&body, mesh, &mut mesh.vertices.clone());
        scratch.append(&mut out, 9, &[0, 1, 2, 2, 1, 0, 1, 0, 1]);
        assert_eq!(out, [10, 9, 10]);
        out.clear();
    }
    mesh.skin[2].joints[0] = 4;
    let mut v = mesh.vertices.clone();
    scratch.fit(&body, mesh, &mut v);
    assert_eq!(v[2].position[0], 0.);
    assert!(v[2].position[2] > 0.2);
    assert_eq!(scratch.append(&mut out, 0, &[2, 2, 2, 0, 1, 2, 0, 0, 0]), 3);
    assert_eq!(out, [0, 0, 0, 0, 1, 2]);
}

#[test]
fn local_costume_is_stereo_only_and_does_not_use_the_world_or_hand_palette() {
    let mut actors = Actors::default();
    actors.enable(&[13, 17]);
    actors.admit(7, &triangle(true), Surface::default());
    let mut body = row(7);
    body[draw::REC_KIND] = 1.;
    body[draw::REC_BONES] = 2.;
    body[draw::REC_TEXTURES] = 17.;
    let names = rig();
    let bank = input(&[body]);
    actors
        .catalog
        .as_mut()
        .unwrap()
        .geometry
        .get_mut(&7)
        .unwrap()
        .skin[1]
        .weights = [0.2, 0.8, 0., 0.];
    let palette = |x: f32| {
        let mut m = [0.; 16];
        for i in [0, 5, 10, 15] {
            m[i] = 1.;
        }
        m[12] = x;
        m[13] = -1.28;
        [m; 2]
    };
    let torso = palette(0.25);
    let publish = |actors: &mut Actors| {
        actors.append_avatar(&bank, torso.as_flattened(), 1, &names, anchor);
    };
    publish(&mut actors);
    assert!(actors.vertices.is_empty() && actors.shoulders.is_none());
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    let sample = |actors: &mut Actors| {
        actors.pose_with_shadows(&bank, palette(-0.5).as_flattened(), 1, 1);
        assert!(actors.shoulders.is_none());
        publish(actors);
        assert!(actors.shoulders.is_some());
        actors.append_view(&bank, palette(0.5).as_flattened(), 1, Arms::OWN);
        assert_eq!(actors.draws.len(), 3);
        assert_eq!(actors.vertices.len(), 9);
        assert_eq!(actors.indices, [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            [0, 3, 6].map(|i| actors.vertices[i].position[0]),
            [-0.5, 0.25, 0.5]
        );
        let draw = &actors.draws[1];
        assert_eq!(draw.texture, Some(1));
        assert!(draw.near && !draw.far && draw.view && !draw.shadow_only);
        assert!(draw.caster_blend.is_none());
        assert_eq!(actors.previous.len(), actors.vertices.len());
    };
    sample(&mut actors);
    sample(&mut actors);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| sample(&mut actors));
    assert_eq!(allocations, 0);
    actors.pose(&bank, &[], 0..0);
    assert!(actors.shoulders.is_none());
    assert!(actors.indices.is_empty());
}

#[test]
fn boots_keep_world_depth_when_chest_and_legs_share_the_draw() {
    let mut actors = Actors::default();
    actors.enable(&[2]);
    let mut mesh = triangle(true);
    mesh.indices.extend_from_slice(&[0, 2, 0]);
    actors.admit(2, &mesh, Surface::default());
    let mut r = row(2);
    r[draw::REC_KIND] = 1.;
    r[draw::REC_BONES] = 2.;
    r[draw::REC_TEXTURES] = 2.;
    actors
        .catalog
        .as_mut()
        .unwrap()
        .geometry
        .get_mut(&2)
        .unwrap()
        .skin[1]
        .weights = [0., 1., 0., 0.];
    let bank = input(&[r]);
    let mut palette = [0.; 16];
    for i in [0, 5, 10, 15] {
        palette[i] = 1.;
    }
    palette[13] = -1.28;
    let bones = [palette; 2];
    actors.eyes = Some([pose::Lens::read(&bank), pose::Lens::read(&bank)]);
    actors.append_avatar(&bank, bones.as_flattened(), 1, &rig(), anchor);
    assert_eq!(actors.draws.len(), 2);
    assert_eq!(actors.vertices.len(), 3);
    assert_eq!(actors.indices, [0, 2, 0, 0, 1, 2]);
    let [boots, vest] = actors.draws.first_chunk().unwrap();
    assert!(!boots.view && vest.view);
    assert_eq!(boots.indices, 0..3);
    assert_eq!(vest.indices, 3..6);
    assert_eq!(boots.texture, vest.texture);
    assert_eq!(actors.vertices[0].position, [0., -1.28, 0.]);
    assert!(actors.vertices[2].position[2] > 0.1);
    actors.pose(&bank, &[], 0..0);
    actors.append_avatar(&bank, &[], 1, &rig(), anchor);
    assert_eq!(actors.bad_palette, 1);
    assert!(actors.draws.is_empty() && actors.shoulders.is_none());
}

#[test]
fn turning_and_crouching_do_not_move_boots_or_twist_a_reversed_rig() {
    let names = rig();
    for angle in [0., 1., -2., std::f64::consts::PI] {
        let (sin, cos) = angle.sin_cos();
        let axis = [cos, sin];
        for height in [1.62, 1.12] {
            let eye = [40., height, -27.];
            let at = |joint| {
                let [x, y, z] = anchor(joint)?;
                Some([
                    eye[0] + cos * x - sin * z,
                    height + y,
                    eye[2] + cos * z + sin * x,
                ])
            };
            let body = Body::from_pose(&names, at, eye, axis).unwrap();
            let mut boot = triangle_vertex();
            boot.position = [40., 0., -27.];
            body.fit(&mut boot);
            assert_eq!(boot.position, [40., 0., -27.]);
            assert!(Body::from_pose(&names, at, eye, [-cos, -sin]).is_none());
        }
    }
}

fn triangle_vertex() -> Vertex {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(2, &triangle(false), Surface::default());
    actors.catalog.as_ref().unwrap().geometry[&2].vertices[0]
}
