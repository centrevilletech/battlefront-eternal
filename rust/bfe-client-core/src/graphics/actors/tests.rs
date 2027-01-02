use super::*;
use bfe_content_native::geometry::{Attribute, Scalar};

mod readback;

const IDENTITY: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

pub(super) fn triangle(skinned: bool) -> Geometry {
    let mut mesh = Geometry {
        buffers: Vec::new(),
        attributes: Vec::new(),
        vertices: 3,
        indices: vec![0, 1, 2],
        groups: Vec::new(),
    };
    let mut stream = |name: &str, scalar, size, data| {
        mesh.attributes.push(Attribute {
            name: name.into(),
            buffer: mesh.buffers.len(),
            size,
            scalar,
            normalized: false,
            offset: 0,
            stride: 0,
        });
        mesh.buffers.push(data);
    };
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect();
    stream(
        "position",
        Scalar::Float,
        3,
        floats(&[0., 0., 0., 1., 0., 0., 0., 1., 0.]),
    );
    stream("normal", Scalar::Float, 3, floats(&[1., 1., 0.].repeat(3)));
    if skinned {
        stream(
            "skinIndex",
            Scalar::U16,
            4,
            [0, 1, u16::MAX, u16::MAX]
                .repeat(3)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
        );
        stream(
            "skinWeight",
            Scalar::Float,
            4,
            floats(&[0.75, 0.25, 0., 0.].repeat(3)),
        );
    }
    mesh
}

pub(super) fn row(id: u32) -> Row {
    let mut row = [0.; draw::REC_STRIDE];
    row[draw::REC_KIND] = 2.;
    row[draw::REC_GEOMETRY] = id.into();
    row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].fill(-1.);
    row[draw::REC_SPHERE + 3] = 4.;
    row[draw::REC_LOOK + 3] = 1.;
    for at in [draw::REC_WORLD, draw::REC_BIND, draw::REC_BIND_INVERSE] {
        row[at..at + 16].copy_from_slice(&IDENTITY);
    }
    row
}

pub(super) fn input(rows: &[Row]) -> Vec<f64> {
    let mut bank = vec![0.; draw::IN_RECORDS];
    bank[..16].copy_from_slice(&IDENTITY);
    bank[16..32].copy_from_slice(&IDENTITY);
    bank[frame::TIME] = 2.;
    bank.extend_from_slice(rows.as_flattened());
    bank
}

#[test]
fn late_flag_images_share_aliases_without_displacing_existing_samplers() {
    let image = bfe_content_native::textures::Image {
        path: "banner.png".into(),
        width: 1,
        height: 1,
        format: bfe_render::texture_format::Format::Rgba,
        premultiplied: false,
        data: vec![12, 34, 56, 255],
        mips: Vec::new(),
    };
    let mut actors = Actors::default();
    actors.content_image(4, 0, &image).unwrap();
    assert!(!actors.enabled());
    actors.enable(&[4]);
    let mut images = vec![map::Image::read(&image).unwrap()];
    actors.generated_image(88, 1, 1, &[255; 4]);
    actors.content_image(90, 7, &image).unwrap();
    actors.content_image(91, 0, &image).unwrap();
    actors.content_image(92, 7, &image).unwrap();
    actors.finish_images(&mut images).unwrap();
    assert_eq!(images.len(), 3);
    assert_eq!(images[2].base, image.data);
    let catalog = &actors.catalog.as_ref().unwrap().images;
    assert_eq!([4, 88, 90, 91, 92].map(|id| catalog[&id]), [0, 1, 2, 0, 2]);
}

#[test]
fn model_uv_actor_rows_keep_distinct_detail_handles_and_leave_wrapped_coordinates_intact() {
    use bfe_content_native::loader::{material_swbf2, MaterialKind};
    let textures = [17, 31, 0];
    let mut actors = Actors::default();
    actors.enable(&textures);
    let mut mesh = triangle(false);
    mesh.attributes.push(Attribute {
        name: "uv".into(), buffer: mesh.buffers.len(), size: 2, scalar: Scalar::Float,
        normalized: false, offset: 0, stride: 0,
    });
    mesh.buffers.push([-1.25f32, 2.5].repeat(3).into_iter().flat_map(f32::to_le_bytes).collect());
    actors.admit(4, &mesh, Surface::default());
    let rows = [
        (serde_json::json!({"detail":"first","detailScale":[4,6]}), Some(1)),
        (serde_json::json!({"detail":"second","detailScale":[8,4]}), Some(2)),
        (serde_json::json!({"atlas":[64,7]}), None),
        (serde_json::json!({"detail":"first","scroll":[0.25,0.5]}), Some(1)),
    ].map(|(record, detail)| {
        let mat = material_swbf2(serde_json::json!({"material":record}), MaterialKind::Dynamic, 1, Some(0), None)
            .with_detail(detail);
        let mut r = row(4);
        r[draw::REC_TEXTURES] = 17.;
        if mat.record["material"]["scroll"].is_array() {
            r[draw::REC_EXTRA..draw::REC_EXTRA + 2].copy_from_slice(&[0.25, 0.5]);
        }
        crate::static_scene::model_uv_row(&mut r, &mat, &textures);
        r
    });
    actors.pose(&input(&rows), &[], 0..rows.len());
    assert_eq!(actors.draws.len(), 4);
    for (draw, (detail, transform)) in actors.draws.iter().zip([
        (Some(1), [4., 6., 0.]), (Some(2), [8., 4., 0.]), (None, [0., 8., 7.]), (Some(1), [1., 1., 0.]),
    ]) {
        assert_eq!(draw.texture, Some(0));
        assert_eq!(draw.finish.detail, detail);
        assert_eq!(draw.finish.model_uv.map(f32::from_bits), transform);
    }
    let mut data = [0.; 8];
    actors.draws[3].finish.write(&mut data);
    assert_eq!(data[4..6], [0.25, 0.5]);
    assert!(actors.vertices.iter().all(|v| v.uv == [-1.25, 2.5]));
}

#[test]
fn missing_actor_handles_resolve_to_empty_and_keep_their_original_cutout() {
    let mut actors = Actors::default();
    actors.enable(&[17]);
    actors.fallbacks(20, 21, Some(22));
    actors.admit(4, &triangle(false), Surface::default());
    let rows = [-1., 1_000., 17., 20., 21., 22.].map(|id| {
        let mut r = row(4);
        r[draw::REC_TEXTURES] = id;
        r[draw::REC_FLAGS] = 6.;
        r
    });
    actors.pose(&input(&rows), &[], 0..rows.len());
    let mut images = vec![map::Image::rgba(1, 1, vec![255, 10, 20, 255])];
    actors.finish_images(&mut images).unwrap();
    assert_eq!(actors.missing_textures, 1);
    assert_eq!(actors.unknown_samplers, 1);
    assert_eq!(actors.draws.len(), rows.len());
    for (draw, image) in actors.draws.iter().zip([1, 1, 0, 1, 2, 3]) {
        assert_eq!(draw.texture, Some(image));
        assert_eq!(draw.blend, Blend::Cutout);
    }
    assert_eq!(images[1].base, [0; 4]);
    assert_eq!(images[2].base, [128, 128, 128, 255]);
    assert_eq!(images[3].base, [255; 4]);
    actors.pose(&input(&rows[2..]), &[], 0..4);
    assert_eq!((actors.missing_textures, actors.unknown_samplers), (0, 0));
}

#[test]
fn opengl_never_captures_geometry_or_allocates_at_submission() {
    let mut actors = Actors::default();
    let mesh = triangle(false);
    let input = input(&[row(0)]);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        actors.admit_fade(0, 14);
        actors.admit(0, &mesh, Surface::default());
        actors.admit_stream(1, &mesh, Surface::default());
        actors.stream_indices(1, &[0, 2, 1]);
        actors.stream_vertices(1, &[[0.; 8]; 3], [255; 4]);
        actors.pose(&input, &[], 0..1);
    });
    assert_eq!(allocations, 0);
    assert!(actors.catalog.is_none() && actors.vertices.is_empty() && actors.draws.is_empty());
}

#[test]
fn a_first_person_flash_uses_view_offsets_and_does_not_leak_into_the_world() {
    use bfe_render::{actor_layout::kind, view};
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit_effect(7, &triangle(false), None, false, [0, 3]);
    let mut records = vec![0.; view::IN_FIRST_DRAW + 2 * view::DRAW];
    records[view::IN_DRAWS] = 2.;
    let first = view::IN_FIRST_DRAW;
    records[first + view::D_PROGRAM] = view::VIEW_BATCH;
    records[first + view::D_GEOMETRY] = 7.;
    let flash = &mut records[first + view::DRAW..];
    flash[view::D_PROGRAM] = kind::VIEW_MODEL as f64;
    flash[view::D_GEOMETRY] = 7.;
    flash[view::D_RANGE] = 16.;
    flash[view::D_RANGE + 1] = 1.;
    let mut matrices = [IDENTITY; 2];
    matrices[1][12] = 0.25;
    actors.append_view_effects(&records, &[0., 3., 2., 1., 0.6], matrices.as_flattened());
    assert_eq!(actors.draws.len(), 1);
    assert!(actors.draws[0].view);
    assert_eq!(actors.vertices[0].position, [0.25, 0., 0.]);
    assert_eq!(actors.vertices[0].color, [3., 2., 1., 0.6]);
}

#[test]
fn pooled_cloth_keeps_live_topology_motion_tint_and_shadows_without_allocating() {
    let mut actors = Actors::default();
    actors.enable(&[17]);
    let mut pool = triangle(false);
    pool.vertices = 4;
    pool.indices = vec![0; 6];
    actors.admit_stream(8, &pool, Surface::default());
    let mut cloth = row(8);
    cloth[draw::REC_MOTION_ID] = 37.;
    cloth[draw::REC_TEXTURES] = 17.;
    cloth[draw::REC_FLAGS] = 2.;
    cloth[draw::REC_WORLD + 12] = 0.5;
    let bank = input(&[cloth]);
    let mut mesh = [[0., 0., 0., 0., 0., 1., 0.5, 0.2]; 4];
    actors.pose(&bank, &[], 0..1);
    assert!(actors.draws.is_empty());
    actors.stream_indices(8, &[0, 2, 1, 2, 1, 3]);
    actors.stream_vertices(8, &mesh, [255; 4]);
    actors.pose_with_shadows(&bank, &[], 1, 1);
    assert_eq!(actors.indices, [0, 2, 1, 2, 1, 3]);
    mesh[2][0] = 0.25;
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        actors.stream_vertices(8, &mesh, [0, 255, 255, 255]);
        actors.pose_with_shadows(&bank, &[], 1, 1);
    });
    assert_eq!(allocations, 0);
    assert_eq!(actors.previous[2], [0.5, 0., 0.]);
    assert_eq!(actors.vertices[2].position, [0.75, 0., 0.]);
    assert_eq!(actors.vertices[2].color, [0., 1., 1., 1.]);
    assert_eq!(actors.vertices[2].uv, [0.5, 0.2]);
    assert_eq!(actors.draws[0].side, 2);
    assert_eq!(actors.draws[0].caster_blend, Some(Blend::Opaque));
    assert_eq!(actors.draws[0].texture, Some(0));
    actors.stream_indices(8, &[2, 0, 1]);
    actors.stream_vertices(8, &mesh[..3], [255; 4]);
    actors.pose(&bank, &[], 0..1);
    assert_eq!(actors.indices, [2, 0, 1]);
    assert_eq!(actors.vertices.len(), 3);
    actors.stream_indices(8, &[3, 0, 1]);
    actors.stream_vertices(8, &mesh[..3], [255; 4]);
    actors.pose(&bank, &[], 0..1);
    assert!(actors.draws.is_empty());
}

#[test]
fn attached_skin_uses_the_live_palette_and_skin_texture_without_per_frame_allocation() {
    let mut actors = Actors::default();
    actors.enable(&[13, u32::MAX, 19]);
    actors.admit(7, &triangle(true), Surface::default());
    let mut soldier = row(7);
    soldier[draw::REC_MOTION_ID] = 8_589_934_600.;
    soldier[draw::REC_KIND] = 1.;
    soldier[draw::REC_TEXTURES] = 19.;
    soldier[draw::REC_WORLD + 12] = 2.;
    soldier[draw::REC_BIND_INVERSE + 12] = -2.;
    soldier[draw::REC_BIND + 12] = 0.5;
    soldier[draw::REC_BONE_AT] = 1.;
    soldier[draw::REC_BONES] = 2.;
    let mut bones = [IDENTITY.map(|x| x as f32); 3];
    bones[0][12] = 100.;
    bones[1][12] = 2.;
    bones[2][12] = 6.;
    let mut bank = input(&[row(3), soldier]);
    actors.pose(&bank, bones.as_flattened(), 1..2);
    assert_eq!(actors.vertices[0].position, [3.5, 0., 0.]);
    assert_eq!(actors.previous[0], [3.5, 0., 0.]);
    assert_eq!(actors.draws[0].texture, Some(2));
    assert_eq!(actors.indices, [0, 1, 2]);
    bones[2][12] = 10.;
    bank[draw::IN_RECORDS + draw::REC_STRIDE + draw::REC_TEXTURES] = 13.;
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        actors.pose(&bank, bones.as_flattened(), 1..2);
    });
    assert_eq!(allocations, 0);
    assert_eq!(actors.vertices[0].position, [4.5, 0., 0.]);
    assert_eq!(actors.previous[0], [3.5, 0., 0.]);
    assert_eq!(actors.draws[0].texture, Some(0));
    actors.pose(&bank, bones.as_flattened(), 1..1);
    assert!(actors.draws.is_empty() && actors.vertices.is_empty() && actors.indices.is_empty());
    assert!(actors.previous.is_empty());
}

#[test]
fn switching_single_frame_and_temporal_modes_discards_unrelated_poses() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(4, &triangle(false), Surface::default());
    let mut record = row(4);
    record[draw::REC_WORLD + 14] = -1.;
    record[draw::REC_MOTION_ID] = 12.;
    let mut show = |active: bool, x: f64, expected: f32| {
        record[draw::REC_WORLD + 12] = x;
        let bank = input(&[record]);
        actors.track_motion(active);
        actors.pose(&bank, &[], 0..1);
        actors.append_view(&bank, &[], 1, Arms::OWN);
        assert_eq!(actors.vertices.len(), 6);
        if active {
            assert_eq!(actors.previous.len(), 6);
            for at in [0, 3] {
                assert_eq!(actors.previous[at][0], expected);
            }
        } else {
            actors.reset_motion();
            assert!(actors.previous.is_empty());
            assert_eq!(actors.motion_counts(), ([0; 7], 0));
        }
    };
    show(true, 0., 0.);
    show(true, 0.25, 0.);
    show(false, 0.5, 0.);
    show(false, 0.75, 0.);
    show(true, -0.5, -0.5);
    show(true, -0.25, -0.5);
}

#[test]
fn motion_follows_entity_part_geometry_and_view_across_compaction() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(4, &triangle(false), Surface::default());
    actors.admit(5, &triangle(false), Surface::default());
    let pose = |id: u32, part: u32, geometry: u32, x: f64| {
        let mut row = row(geometry);
        row[draw::REC_MOTION_ID] = 8_589_934_592. + f64::from(id);
        row[draw::REC_MOTION_PART] = f64::from(part);
        row[draw::REC_WORLD + 12] = x;
        row[draw::REC_WORLD + 14] = -1.;
        row
    };
    let bank = input(&[
        pose(1, 0, 4, -1.),
        pose(2, 0, 4, 0.),
        pose(1, 1, 4, 1.),
        pose(1, 0, 5, 2.),
    ]);
    let view = input(&[pose(1, 0, 4, 3.)]);
    actors.pose(&bank, &[], 0..4);
    actors.append_view(&view, &[], 1, Arms::OWN);
    let mut next = input(&[
        pose(1, 0, 5, 0.1),
        pose(1, 1, 4, 0.2),
        pose(2, 0, 4, 0.3),
        pose(1, 0, 4, 0.4),
    ]);
    let view = input(&[pose(1, 0, 4, 0.5)]);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        actors.pose(&next, &[], 0..4);
        actors.append_view(&view, &[], 1, Arms::OWN);
    });
    assert_eq!(allocations, 0);
    assert_eq!(actors.previous.len(), actors.vertices.len());
    for (i, x) in [2., 1., 0., -1., 3.].into_iter().enumerate() {
        assert_eq!(actors.previous[i * 3], [x, 0., -1.]);
        assert_eq!(actors.previous[i * 3 + 1], [x + 1., 0., -1.]);
    }
    next[draw::IN_RECORDS + draw::REC_WORLD + 12] = 100.;
    actors.pose(&next, &[], 0..4);
    assert_eq!(actors.previous.len(), 9);
    assert_eq!(actors.previous[0], [0.2, 0., -1.]);
    next[draw::IN_RECORDS + draw::REC_WORLD + 12] = -2.;
    next[draw::IN_RECORDS + draw::REC_STRIDE + draw::REC_MOTION_GENERATION] = 1.;
    next[draw::IN_RECORDS + draw::REC_STRIDE + draw::REC_WORLD + 12] = -3.;
    actors.pose(&next, &[], 0..4);
    // The first object returned after culling, the second has respawned.
    assert_eq!(actors.previous[0], [-2., 0., -1.]);
    assert_eq!(actors.previous[3], [-3., 0., -1.]);
    actors.pose(&bank, &[], 0..4);
    actors.reset_motion();
    for (old, vertex) in actors.previous.iter().zip(&actors.vertices) {
        assert_eq!(*old, vertex.position);
    }
    actors.pose(&next, &[], 0..4);
    assert_eq!(actors.previous[0], [-2., 0., -1.]);
}

#[test]
fn anonymous_or_duplicate_records_never_steal_motion_from_a_different_actor() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(4, &triangle(false), Surface::default());
    let mut tracked = row(4);
    tracked[draw::REC_MOTION_ID] = 17.;
    actors.pose(&input(&[tracked, row(4)]), &[], 0..2);
    tracked[draw::REC_WORLD + 12] = 1.;
    let mut duplicate = tracked;
    duplicate[draw::REC_WORLD + 12] = 2.;
    let mut anonymous = row(4);
    anonymous[draw::REC_WORLD + 12] = 3.;
    actors.pose(&input(&[tracked, duplicate, anonymous]), &[], 0..3);
    assert_eq!(actors.previous[0], [1., 0., 0.]);
    assert_eq!(actors.previous[3], [2., 0., 0.]);
    assert_eq!(actors.previous[6], [3., 0., 0.]);
    tracked[draw::REC_WORLD + 12] = -1.;
    actors.pose(&input(&[tracked]), &[], 0..1);
    assert_eq!(actors.previous[0], [-1., 0., 0.]);
}

#[test]
fn openxr_uses_the_union_of_the_submitted_eyes_and_forward_fog_depth() {
    let mut bank = input(&[]);
    bank[frame::FADE + 1] = 5.;
    bank[frame::PROJECTION + 10] = 0.1;
    let eyes = [-2.5, 2.5].map(|x| {
        let mut eye = bank.clone();
        eye[frame::PROJECTION] = 0.2;
        eye[frame::VIEW + 12] = -x;
        pose::Lens::read(&eye)
    });
    let desktop = pose::Culling::new(&bank, None, None, None);
    let vr = pose::Culling::new(&bank, None, Some(&eyes), None);
    for x in [-6., 6.] {
        assert_eq!(desktop.depth([x, 0., -4.], 0.1), None);
        assert_eq!(vr.depth([x, 0., -4.], 0.1), Some(4.));
    }
    assert_eq!(vr.depth([0., 0., -6.], 1.), Some(6.));
    assert_eq!(vr.depth([0., 0., -6.], 0.9), None);
    assert_eq!(vr.depth([8., 0., -2.], 0.1), None);
}

#[test]
fn short_scenery_keeps_the_longer_actor_range_in_both_camera_modes() {
    let mut bank = input(&[]);
    bank[frame::PROJECTION + 10] = 0.005;
    bank[frame::FADE..][..2].copy_from_slice(&[30., 40.]);
    let eyes = [pose::Lens::read(&bank), pose::Lens::read(&bank)];
    for stereo in [None, Some(&eyes)] {
        let near = pose::Culling::new(&bank, None, stereo, None);
        let actors = pose::Culling::new(&bank, None, stereo, Some([80., 100.]));
        assert_eq!(near.depth([0., 0., -65.], 1.), None);
        assert_eq!(actors.depth([0., 0., -65.], 1.), Some(65.));
        assert_eq!(actors.depth([0., 0., -101.], 1.), Some(101.));
        assert_eq!(actors.depth([0., 0., -102.], 1.), None);
    }
}

#[test]
fn four_joint_blend_rotates_normals_without_translating_them() {
    let mut bones = [IDENTITY.map(|x| x as f32); 4];
    for (i, bone) in bones.iter_mut().enumerate() {
        bone[0] = 0.;
        bone[1] = 1.;
        bone[4] = -1.;
        bone[5] = 0.;
        bone[12] = i as f32;
    }
    let (position, normal) =
        skin([1., 0., 0.], [0., 1., 0.], [0, 1, 2, 3], [0.25; 4], &bones).unwrap();
    assert_eq!(position, [1.5, 1., 0.]);
    assert_eq!(normal, [-1., 0., 0.]);
}

#[test]
fn the_view_bank_reuses_offset_zero_without_reusing_the_world_pose() {
    let mut actors = Actors::default();
    actors.enable(&[5]);
    actors.admit(7, &triangle(true), Surface::default());
    let mut record = row(7);
    record[draw::REC_KIND] = 1.;
    record[draw::REC_BONES] = 2.;
    record[draw::REC_WORLD + 14] = -1.;
    let mut bones = [IDENTITY.map(|x| x as f32); 2];
    let bank = input(&[record]);
    actors.pose(&bank, bones.as_flattened(), 0..1);
    bones[0][12] = 1.;
    actors.append_view(&bank, bones.as_flattened(), 1, Arms { scale: 1.25, ..Arms::OWN });
    assert_eq!(actors.vertices[0].position, [0., 0., -1.]);
    assert_eq!(actors.vertices[3].position, [0.75, 0., -1.]);
    assert_eq!(actors.draws.len(), 2);
    assert!(!actors.draws[0].view);
    assert!(actors.draws[1].view);
    assert_eq!(actors.draws[1].indices, 3..6);
    assert_eq!(actors.arms.scale, 1.25);
    actors.pose(&bank, bones.as_flattened(), 0..1);
    actors.append_view(&bank, &[], 0, Arms { scale: 1.25, ..Arms::OWN });
    assert_eq!(actors.draws.len(), 1);
    assert_eq!(actors.arms, Arms::OWN);
}

#[test]
fn the_arms_lens_preserves_eye_offsets_and_maps_its_own_depth_interval() {
    let mut projection = IDENTITY;
    projection[0] = 0.75;
    projection[8] = -0.17;
    projection[9] = 0.23;
    let arms = ViewLens::Desktop(Arms { scale: 1.5, ..Arms::OWN }).projection(&projection);
    assert_eq!(arms[0], 1.125);
    assert_eq!(arms[5], 1.5);
    assert_eq!(arms[8..10], projection[8..10]);
    for (z, ndc) in [(-0.3, -1.), (-10., 1.)] {
        let clip = math::transform4(&arms, [0., 0., z, 1.]);
        assert!((clip[2] / clip[3] - ndc).abs() < 1e-12);
    }
}

#[test]
fn headset_forearms_stay_visible_inside_the_desktop_near_plane() {
    let mut bank = input(&[]);
    bank[frame::PROJECTION + 8] = 0.21;
    bank[frame::PROJECTION + 9] = -0.16;
    let projection = &bank[frame::PROJECTION..];
    let arms = ViewLens::Headset.projection(projection);
    assert_eq!(arms[..10], projection[..10]);
    for (z, ndc) in [(-0.03, -1.), (-10., 1.)] {
        let clip = math::transform4(&arms, [0., 0., z, 1.]);
        assert!((clip[2] / clip[3] - ndc).abs() < 1e-12);
    }

    let eyes = [pose::Lens::read(&bank), pose::Lens::read(&bank)];
    let headset = pose::Culling::new(&bank, Some(Arms { scale: 3., ..Arms::OWN }), Some(&eyes), None);
    let desktop = pose::Culling::new(&bank, Some(Arms { scale: 3., ..Arms::OWN }), None, None);
    for depth in [0.04, 0.12, 0.24] {
        let center = [0., 0., -depth];
        assert_eq!(desktop.depth(center, 0.001), None);
        assert_eq!(headset.depth(center, 0.001), Some(depth));
    }
    for z in [-10.02, -0.02, 0.12] {
        assert_eq!(headset.depth([0., 0., z], 0.001), None);
    }
}

#[test]
fn character_batches_preserve_material_order_and_empty_slots() {
    let mut actors = Actors::default();
    actors.enable(&[1, 2, 5]);
    let mut mesh = triangle(false);
    mesh.indices.extend([2, 0, 1]);
    let groups = [
        Group {
            first: 3,
            count: 3,
            material: 17,
        },
        Group {
            first: 0,
            count: 0,
            material: 1,
        },
        Group {
            first: 0,
            count: 3,
            material: 8,
        },
    ];
    actors.admit_groups(8, &mesh, Surface::default(), groups.into_iter());
    let mut body = row(8);
    body[draw::REC_GROUPS] = 3.;
    body[draw::REC_TEXTURES..draw::REC_TEXTURES + 3].copy_from_slice(&[5., 2., 1.]);
    body[draw::REC_FLAGS] = 4.;
    actors.pose(&input(&[body]), &[], 0..1);
    assert_eq!(actors.vertices.len(), 3);
    assert_eq!(actors.vertices[0].position, [0., 1., 0.]);
    assert_eq!(actors.indices, [0, 1, 2, 1, 2, 0]);
    assert_eq!(actors.draws.len(), 2);
    assert_eq!(actors.draws[0].indices, 0..3);
    assert_eq!(actors.draws[0].texture, Some(2));
    assert_eq!(actors.draws[1].indices, 3..6);
    assert_eq!(actors.draws[1].texture, Some(0));
    assert_eq!(actors.draws[1].blend, Blend::Cutout);

    // All nonempty slots share one sorted record when the body fades.
    actors.admit_fade(0, 4);
    body[draw::REC_KIND] = draw::KIND_BLENDED_RIGID;
    body[draw::REC_FLAGS] = 0.;
    body[draw::REC_FADE] = 0.6;
    actors.pose_with_shadows(&input(&[body]), &[], 1, 1);
    assert_eq!(actors.draws.len(), 2);
    for (draw, image) in actors.draws.iter().zip([2, 0]) {
        assert_eq!(draw.order, Some(0));
        assert_eq!(draw.texture, Some(image));
        assert_eq!(draw.blend, Blend::Cutout);
        assert_eq!(draw.caster_blend, Some(Blend::Cutout));
    }

    // An unfaded view row can reuse slot zero without inheriting the mask.
    body[draw::REC_FADE] = 0.;
    actors.append_view(&input(&[body]), &[], 1, Arms::OWN);
    assert_eq!(actors.draws.len(), 4);
    for draw in &actors.draws[2..] {
        assert!(draw.view);
        assert_eq!(draw.order, Some(1));
        assert_eq!(draw.blend, Blend::Alpha);
        assert_eq!(draw.caster_blend, None);
    }
}

#[test]
fn rigid_surfaces_keep_their_stream_order_through_inverse_transpose_scroll_and_fade() {
    let mut actors = Actors::default();
    actors.enable(&[3]);
    actors.admit(
        4,
        &triangle(false),
        Surface {
            lighting: crate::graphics::map::Lighting::Unlit,
            additive: false,
            ..Surface::default()
        },
    );
    actors.admit(
        5,
        &triangle(false),
        Surface {
            lighting: crate::graphics::map::Lighting::Unlit,
            additive: true,
            ..Surface::default()
        },
    );
    let mut near = row(4);
    near[draw::REC_KIND] = draw::KIND_BLENDED_RIGID;
    near[draw::REC_WORLD] = 2.;
    near[draw::REC_EXTRA] = 0.25;
    near[draw::REC_FADE] = 0.25;
    let mut far = near;
    far[draw::REC_WORLD + 14] = -2.;
    let mut additive = near;
    additive[draw::REC_GEOMETRY] = 5.;
    actors.pose(&input(&[near, far, additive]), &[], 0..3);
    assert_eq!(actors.draws[0].indices, 0..3);
    assert_eq!(actors.draws[1].indices, 3..6);
    assert_eq!(actors.draws[0].order, Some(0));
    assert_eq!(actors.draws[1].order, Some(1));
    assert_eq!(actors.draws[1].blend, Blend::Alpha);
    assert_eq!(
        actors.draws[1].lighting,
        crate::graphics::map::Lighting::Unlit
    );
    assert_eq!(actors.draws[2].blend, Blend::Add);
    assert_eq!(actors.indices, [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    let vertex = actors.vertices[0];
    assert!((vertex.normal[0] - 1. / 5_f32.sqrt()).abs() < 1e-6);
    assert_eq!(vertex.uv, [-0.5, 0.]);
    assert_eq!(vertex.color[3], 0.75);
    assert_eq!(actors.draws[0].texture, None);
}

#[test]
fn invalid_joints_invisible_records_and_unknown_geometry_do_not_leak_draws() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(0, &triangle(true), Surface::default());
    actors.admit(1, &triangle(false), Surface::default());
    let mut missing = row(0);
    missing[draw::REC_KIND] = 1.;
    missing[draw::REC_BONES] = 1.;
    let mut outside = row(1);
    outside[draw::REC_WORLD + 12] = 100.;
    let mut gone = row(1);
    gone[draw::REC_FADE] = 1.;
    let records = [missing, outside, row(8), gone, row(1)];
    let bones = [IDENTITY.map(|x| x as f32); 2];
    actors.pose(&input(&records), bones.as_flattened(), 0..records.len());
    assert_eq!(actors.draws.len(), 1);
    assert_eq!(actors.vertices.len(), 3);
    assert_eq!(actors.indices, [0, 1, 2]);
}

#[test]
fn live_buildings_do_not_apply_directional_light_twice() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    let mut mesh = triangle(false);
    mesh.attributes.push(Attribute {
        name: "bakedLight".into(),
        buffer: mesh.buffers.len(),
        scalar: Scalar::U8,
        size: 4,
        normalized: true,
        offset: 0,
        stride: 0,
    });
    mesh.buffers.push([153, 102, 51, 255].repeat(3));
    actors.admit(7, &mesh, Surface::default());
    actors.pose(&input(&[row(7)]), &[], 0..1);
    assert_eq!(actors.draws[0].lighting, map::Lighting::Baked);
    assert_eq!(actors.vertices[0].color, [0.6, 0.4, 0.2, 1.]);
}

#[test]
fn a_lit_actor_can_walk_out_of_the_cascades_without_changing_material() {
    let mut actors = Actors::default();
    actors.enable(&[]);
    actors.admit(7, &triangle(false), Surface::default());
    let mut record = row(7);
    for (receive, lighting) in [
        (1., map::Lighting::Lit),
        (0., map::Lighting::LitWithoutShadow),
    ] {
        record[draw::REC_RECEIVE_SHADOW] = receive;
        actors.pose(&input(&[record]), &[], 0..1);
        assert_eq!(actors.draws[0].lighting, lighting);
    }
}

#[test]
fn model_particles_take_the_published_transform_tint_and_opacity() {
    use bfe_render::effects as fx;
    let mut actors = Actors::default();
    actors.enable(&[12]);
    actors.admit_effect(3, &triangle(false), Some(0), false, [1, 4]);
    let mut input = [0.; fx::INPUT_LEN];
    input[fx::IN_DRAWS] = 1.;
    input[fx::DRAW_AT..fx::DRAW_AT + 4].copy_from_slice(&[fx::KIND_MODEL as f64, 3., 0., 0.]);
    let mut matrix = IDENTITY;
    matrix[12] = 2.;
    actors.append_effects(&input, &[0., 1., 0.5, 0.3, 0.6], &matrix);
    assert_eq!(actors.draws[0].texture, Some(0));
    assert_eq!(actors.draws[0].blend, Blend::Add);
    assert_eq!(actors.vertices[1].position, [3., 0., 0.]);
    assert_eq!(actors.vertices[1].color, [1., 0.5, 0.3, 0.6]);
    assert_eq!(actors.previous[1], actors.vertices[1].position);
}
