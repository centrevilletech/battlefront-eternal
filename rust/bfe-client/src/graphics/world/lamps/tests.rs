use super::*;
use crate::graphics::map::{Blend, Map, Vertex};
use std::mem::{offset_of, size_of};

const SOURCE: Emitter = [1., 1., 0., 2., 0.8, 0.2, 0.1, 0.];
const FIRST: [f32; 5] = [0., -1., -1., -1., 1.];
const NONE: [f32; 5] = [-1., -1., -1., -1., 0.];

fn mesh() -> Mesh {
    Mesh {
        vertices: vec![Vertex::default(); 3],
        indices: vec![0, 1, 2],
        transforms: vec![super::super::IDENTITY],
        texture: None,
        bump: None,
        finish: Default::default(),
        terrain: None,
        blend: Blend::Opaque,
        sky: false,
        double_sided: false,
        far: false,
        lighting: Lighting::Lit,
    }
}

fn record() -> [f64; draw::REC_STRIDE] {
    let mut row = [0.; draw::REC_STRIDE];
    row[draw::REC_KIND] = 1.;
    row[draw::REC_EXTRA + 13] = 3.;
    row[draw::REC_EXTRA + 16..][..4].copy_from_slice(&[0., 257., 4., 1.]);
    row
}

#[test]
fn storage_layout_and_limits_include_both_banks_and_the_zero_slot() {
    assert_eq!(size_of::<Emitter>(), 32);
    assert_eq!(size_of::<Selection>(), 32);
    assert_eq!(offset_of!(Selection, ids), 0);
    assert_eq!(offset_of!(Selection, brightness), 16);
    assert_eq!(offset_of!(Selection, world), 20);
    assert_eq!(offset_of!(Selection, padding), 24);
    let mut limits = wgpu::Limits::default();
    assert!(gpu::fits(&limits, 256, 65_536));
    limits.max_storage_buffer_binding_size = 32 * STATIC as wgpu::BufferAddress;
    assert!(gpu::fits(&limits, STATIC, 0));
    assert!(!gpu::fits(&limits, STATIC + 1, 0));
    assert!(!gpu::fits(&limits, 1, 1));
    limits.max_buffer_size = 32 * STATIC as wgpu::BufferAddress - 1;
    assert!(!gpu::fits(&limits, 1, 0));
    assert!(!gpu::fits(&limits, usize::MAX, usize::MAX));
}

#[test]
fn selection_keeps_gl_order_zero_based_ids_and_the_count_boundary() {
    let mut rows = Rows::default();
    let row = record();
    // A reused record may still carry the preceding frame's indices.
    assert_eq!(rows.append(&row, Lighting::Lit, 1.), [0; 4]);
    rows.enable(300);
    assert_eq!(rows.append(&row, Lighting::Lit, 0.), 1u32.to_le_bytes());
    assert_eq!(rows.selected[0].ids, [1, 258, 5, 0]);
    assert_eq!(rows.selected[0].brightness, 0.);
    let mut arms = row;
    arms[draw::REC_KIND] = draw::KIND_BLENDED_RIGID;
    arms[draw::REC_EXTRA + 13] = 1.;
    arms[draw::REC_EXTRA + 16] = 17.;
    let second = rows.append(&arms, Lighting::LitWithoutShadow, 1.75);
    assert_eq!(u32::from_le_bytes(second), 2);
    assert_eq!(rows.selected[1].ids, [18, 0, 0, 0]);
    assert_eq!(rows.selected[1].brightness, 1.75);
    assert_eq!(rows.selected[0].ids, [1, 258, 5, 0]);
    rows.clear();
    rows.enable(0);
    assert_eq!(rows.append(&arms, Lighting::Lit, 1.), [0; 4]);
    assert!(rows.selected.is_empty());
}

#[test]
fn bad_slots_and_non_receivers_cannot_borrow_source_zero() {
    let mut rows = Rows::default();
    let mut row = record();
    rows.enable(5);
    for lighting in [
        Lighting::Baked,
        Lighting::Effect,
        Lighting::MaskedGlow,
        Lighting::Glow,
        Lighting::Stars,
        Lighting::Unlit,
    ] {
        assert_eq!(rows.append(&row, lighting, 1.), [0; 4]);
    }
    for count in [0., -1., 0.5, 4.5, 5., f64::INFINITY, f64::NAN] {
        row[draw::REC_EXTRA + 13] = count;
        assert_eq!(rows.append(&row, Lighting::Lit, 1.), [0; 4]);
    }
    row[draw::REC_EXTRA + 13] = 4.;
    row[draw::REC_EXTRA + 16..][..4].copy_from_slice(&[f64::NAN, -1., 5., 1.25]);
    assert_eq!(rows.append(&row, Lighting::Lit, 1.), [0; 4]);
    row[draw::REC_EXTRA + 18] = 2.;
    assert_eq!(u32::from_le_bytes(rows.append(&row, Lighting::Lit, 1.)), 1);
    assert_eq!(rows.selected[0].ids, [3, 0, 0, 0]);
}

#[test]
fn world_buckets_obey_the_resolved_program_and_share_the_origin() {
    let mut frame = Frame::default();
    let mut plain = mesh();
    for v in &mut plain.vertices {
        v.weights1 = [255; 4];
    }
    frame.world_mesh(&mut plain, 0, MaterialKind::Lit, 1);
    assert!(plain.vertices.iter().all(|v| v.weights1 == [0; 4]));
    frame.world_mesh(&mut plain, 1, MaterialKind::Dynamic, 0);
    plain.far = true;
    frame.world_mesh(&mut plain, 2, MaterialKind::Dynamic, 1);
    assert!(frame.worlds.is_empty());

    for index in [3, 7, 9] {
        let mut target = mesh();
        frame.world_mesh(&mut target, index, MaterialKind::Dynamic, 1);
        let slot = STATIC + frame.worlds.len() - 1;
        for v in &target.vertices {
            assert_eq!(u32::from_le_bytes(v.weights1) as usize, slot);
        }
    }
    frame.bind(3, 51);
    frame.bind(7, 64); // A mod's actual program dropped the lamp variant.
    frame.bind(9, 88);
    frame.load([SOURCE].into_iter());
    let mut calls = 0;
    frame.select_static(&[51, 88], |key, position| {
        calls += 1;
        assert_eq!((key, position), (WORLD_KEY, [0.; 3]));
        FIRST
    });
    assert_eq!(calls, 1);
    assert_eq!(frame.selected[0].world, 1);
    assert_eq!(frame.selected[0].ids, [1, 0, 0, 0]);
    assert_eq!(frame.selected[1], Selection::default());
    assert_eq!(frame.selected[0], frame.selected[2]);
    assert_eq!(frame.dirty.take(), Some(0..3));
    // If a reused handle changes admission order, the same set stays live.
    frame.select_static(&[88, 51], |_, _| FIRST);
    assert!(frame.dirty.is_none());
    frame.select_static(&[], |_, _| panic!("no eligible program"));
    assert_eq!(frame.selected, [Selection::default(); 3]);
    assert_eq!(frame.dirty, Some(0..3));
}

#[test]
fn placed_rows_preserve_instance_offsets_and_recheck_a_closed_room() {
    let mut frame = Frame::default();
    let mut target = mesh();
    target.transforms = [-100., -2., 2., f32::NAN]
        .map(|x| {
            let mut m = super::super::IDENTITY;
            m[12] = x;
            m
        })
        .to_vec();
    let mut baked = mesh();
    baked.lighting = Lighting::Baked;
    let mut props = [target, baked, mesh()];
    frame.placed(&mut props);
    let base = |i: usize| u32::from_le_bytes(props[i].vertices[0].weights1) as usize;
    assert_eq!([base(0), base(1), base(2)], [STATIC, 0, STATIC + 4]);
    let mut source = SOURCE;
    source[3] = 6.;
    frame.load([source].into_iter());
    frame.select_static(&[], |key, p| {
        assert!(p[0].is_finite() && key >= placement_key(0));
        match p[0] {
            -100. => panic!("distant prop reached the visibility cache"),
            -2. => NONE, // A candidate was rejected by the wall.
            _ => FIRST,
        }
    });
    assert_eq!(frame.placed.len(), 3);
    assert_eq!(frame.selected[1].ids, [0; 4]);
    assert_eq!(frame.selected[2].ids, [1, 0, 0, 0]);
    assert_eq!(frame.selected[2].world, 0);
    assert_eq!(frame.dirty.take(), Some(2..5));
    frame.select_static(&[], |_, p| {
        assert!(p[0] >= -2.);
        FIRST
    });
    assert_eq!(frame.dirty.take(), Some(1..2));
    // A cached occlusion result must not erase the prop.
    frame.select_static(&[], |_, _| NONE);
    assert_eq!(frame.placed.len(), 3);
    assert!(frame.selected.iter().all(|x| x.ids == [0; 4]));
}

#[test]
fn cold_pruning_preserves_gl_boundary_candidates_and_rejects_distant_floors() {
    let mut frame = Frame::default();
    let mut prop = mesh();
    prop.transforms = [
        [-8., 0., 0.],      // Negative cell, exactly on a rounded boundary.
        [-8., 50., 0.],     // A different floor at the same map coordinates.
        [900_008., 0., 0.], // A source rounded down at large coordinates.
        [-40., 0., 0.],     // Outside all X intervals.
        [11., 2., -6.],     // A different radius and Z.
    ]
    .map(|p| {
        let mut matrix = super::super::IDENTITY;
        matrix[12..15].copy_from_slice(&p);
        matrix
    })
    .to_vec();
    frame.placed(&mut [prop]);
    frame.load(
        [
            [900_000., 0., 0., 8., 1., 1., 1., 0.],
            [11., 2., -7., 2., 1., 1., 1., 0.],
            [-2., 0., 0., 6., 1., 1., 1., 0.],
        ]
        .into_iter(),
    );
    assert_eq!(frame.selected.len(), 5);
    let kept: Vec<_> = frame.placed.iter().map(|p| p.slot).collect();
    assert_eq!(kept, [0, 2, 4]);
}

#[test]
fn actor_and_placement_publication_reuses_storage_at_full_capacity() {
    let mut rows = Rows::default();
    let row = record();
    rows.enable(300);
    let mut frame = Frame::default();
    frame.placed(&mut [mesh()]);
    frame.load([SOURCE].into_iter());
    frame.select_static(&[], |_, _| FIRST);
    let (_, allocations) = bfe_test_alloc::measure_thread(|| {
        for _ in 0..2 {
            rows.clear();
            for i in 1..=ACTORS {
                let slot = rows.append(&row, Lighting::Lit, 0.7);
                assert_eq!(u32::from_le_bytes(slot) as usize, i);
            }
            assert_eq!(rows.append(&row, Lighting::Lit, 1.), [0; 4]);
            frame.select_static(&[], |_, _| FIRST);
        }
    });
    assert_eq!(allocations, 0);
}

#[test]
fn bad_emitters_keep_their_slot_and_live_toggles_keep_the_table() {
    let mut frame = Frame::default();
    let mut invalid = SOURCE;
    invalid[0] = f32::NAN;
    frame.load([invalid, [0.; 8], SOURCE].into_iter());
    assert_eq!(frame.sources, [[0.; 8], [0.; 8], SOURCE]);
    let mut world = World::new(Map::default());
    let mut actors = Actors::default();
    world.test_lamps(&mut actors, &[SOURCE], NONE, &[]);
    let table = world.lamps.sources.as_ptr();
    world.test_lamps(&mut actors, &[], NONE, &[]);
    assert!(!world.lamps.enabled);
    assert_eq!(actors.lamps.sources, 0);
    world.test_lamps(&mut actors, &[SOURCE], NONE, &[]);
    assert!(world.lamps.enabled);
    assert_eq!(actors.lamps.sources, 1);
    assert_eq!(world.lamps.sources.as_ptr(), table);
}
