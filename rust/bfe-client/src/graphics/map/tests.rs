use super::*;
use bfe_content_native::{
    geometry::{Attribute, Geometry, Scalar},
    GameFamily, Loader,
};
use serde_json::json;
use std::fs;

const OPAQUE: &[u8] = include_bytes!("../../../../../tests/fixtures/renderer-textures/opaque.ktx2");
const ALPHA: &[u8] =
    include_bytes!("../../../../../tests/fixtures/renderer-textures/alpha-odd.ktx2");

#[test]
fn vertex_layout_and_separate_color_streams() {
    assert_eq!(std::mem::size_of::<Vertex>(), 56);
    assert_eq!(std::mem::offset_of!(Vertex, weights0), 48);
    assert_eq!(std::mem::offset_of!(Vertex, weights1), 52);
    let row: [f32; 8] = [0.25, 0.75, 2., 3., 4., 0., 0., 1.];
    let mut geometry = Geometry::world(
        &json!({"stride":8,"attributes":["uv","position","normal"],
                "vertexCount":3,"vertexOffset":0,"indexCount":3,"indexOffset":0}),
        &row.repeat(3)
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>(),
        &[2u32, 0, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    geometry
        .buffers
        .push([255, 255, 255, 255, 128, 0, 255, 255, 64, 128, 255, 255].to_vec());
    geometry.attributes.push(Attribute {
        name: "vertexTint".into(),
        buffer: 1,
        size: 4,
        scalar: Scalar::U8,
        normalized: true,
        stride: 0,
        offset: 0,
    });
    let v = vertices(&geometry).unwrap();
    assert_eq!(v[1].position, [2., 3., 4.]);
    assert_eq!(v[1].uv, [0.25, 0.75]);
    assert_eq!(v[1].normal, [0., 0., 1.]);
    assert_eq!(v[1].color, [128. / 255., 0., 1., 1.]);
    geometry.buffers[1].pop();
    assert!(vertices(&geometry).is_err());
}

const SHIFTED: [f32; 16] = {
    let mut shifted = IDENTITY;
    shifted[12] = 22.;
    shifted
};

fn probe() -> (BattleContent, placed::Placements, [usize; 3]) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("maps/probe");
    fs::create_dir_all(&path).unwrap();
    let map = json!({
        "textures": {"loam":"loam.ktx2", "leaf":"leaf.ktx2"},
        "distance":{"lowRes":{"texture":"loam","scale":1}},
        "meshes":[{
            "terrain":true,"layers":["loam","leaf"],"scales":[8.,13.],"weights":"weights.bin",
            "vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,
            "stride":10,"attributes":["position","normal","color"]
        }],
        "water":{"height":-1.5,"cell":4.,"cells":[[0,0,0]],"offset":[1.,2.],
                 "look":{"Tile":[2.],"RefractionColor":[51,102,153,204]}}
    });
    let props = json!({
        "models":{"fern":[{"texture":"leaf","flags":3,"vertexOffset":0,
            "vertexCount":3,"indexOffset":0,"indexCount":3}]},
        "instances":[{"model":"fern","matrix":IDENTITY},{"model":"fern","matrix":SHIFTED}]
    });
    let terrain: [f32; 10] = [8., 1., 16., 0., 1., 0., 0.8, 0.7, 0.6, 0.25];
    let prop: [f32; 8] = [1., 2., 3., 0., 0., 1., 0.25, 0.75];
    fs::write(path.join("map.json"), map.to_string()).unwrap();
    fs::write(path.join("props.json"), props.to_string()).unwrap();
    for (name, data) in [
        ("geom.bin", terrain.repeat(3)),
        ("props.bin", prop.repeat(3)),
    ] {
        fs::write(
            path.join(name),
            data.into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    for name in ["index.bin", "props_index.bin"] {
        fs::write(
            path.join(name),
            [2u32, 0, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    for name in [
        "terrain_collision.bin",
        "terrain_collision_index.bin",
        "collision.bin",
        "collision_index.bin",
        "collision_poly.bin",
    ] {
        fs::write(path.join(name), []).unwrap();
    }
    fs::write(
        path.join("weights.bin"),
        [64, 191, 0, 0, 0, 0, 0, 0].repeat(3),
    )
    .unwrap();
    fs::write(path.join("loam.ktx2"), OPAQUE).unwrap();
    fs::write(path.join("leaf.ktx2"), ALPHA).unwrap();
    fs::write(path.join("unused.ktx2"), OPAQUE).unwrap();
    let loader = Loader::from_resolved_root(dir.path(), GameFamily::Swbf2);
    let mut content = loader.inspect("probe", None).unwrap();
    let placed = placed::admit_bind_poses(&content).unwrap();
    let soil = content.textures.load("maps/probe/loam.ktx2").unwrap();
    let leaf = content.textures.load("maps/probe/leaf.ktx2").unwrap();
    let other = content.textures.load("maps/probe/unused.ktx2").unwrap();
    // Extraction uses admitted bytes even after the original files go away.
    drop(dir);
    (content, placed, [soil, leaf, other])
}

#[test]
fn actor_reflection_world_and_placed_props_share_a_scoped_cube_across_draw_paths() {
    use bfe_render::instances as draw;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("maps/probe");
    fs::create_dir_all(path.join("reflections")).unwrap();
    let name = format!("env-{}.png", "a".repeat(64));
    let file = fs::File::create(path.join("reflections").join(&name)).unwrap();
    let mut encoder = png::Encoder::new(file, 3, 2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header().unwrap().write_image_data(&[255; 24]).unwrap();
    let mesh = json!({
        "texture":"metal", "flags":33, "vertexOffset":0, "vertexCount":3, "indexOffset":0, "indexCount":3,
        "stride":8, "attributes":["position","normal","uv"],
        "material":{"flags":33, "swbf2Flags":393, "environment":"chrome", "environmentAtlas":name,
                    "detail":"overlay", "detailScale":[4,6], "specular":[75., 1., 1., 1.]}
    });
    let map = json!({
        "textures":{"metal":"metal.ktx2","overlay":"overlay.ktx2",(name.clone()):format!("reflections/{name}")},
        "meshes":[mesh]
    });
    let props = json!({"models":{"hull":[mesh]}, "instances":[{"model":"hull","matrix":IDENTITY}]});
    fs::write(path.join("map.json"), map.to_string()).unwrap();
    fs::write(path.join("props.json"), props.to_string()).unwrap();
    fs::write(path.join("metal.ktx2"), OPAQUE).unwrap();
    fs::write(path.join("overlay.ktx2"), ALPHA).unwrap();
    let vertices = [0f32,0.,0., 0.,1.,0., 0.,0., 1.,0.,0., 0.,1.,0., 1.,0., 0.,0.,1., 0.,1.,0., 0.,1.];
    for file in ["geom.bin", "props.bin"] {
        fs::write(path.join(file), vertices.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    }
    for file in ["index.bin", "props_index.bin"] {
        fs::write(path.join(file), [0u32,1,2].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    }
    for file in ["terrain_collision.bin", "terrain_collision_index.bin", "collision.bin", "collision_index.bin", "collision_poly.bin"] {
        fs::write(path.join(file), []).unwrap();
    }
    let loader = Loader::from_resolved_root(dir.path(), GameFamily::Swbf2);
    let content = loader.inspect("probe", None).unwrap();
    let placed = placed::admit_bind_poses(&content).unwrap();
    let prop = &content.placed_mesh("hull", 0).unwrap().material;
    let cube = content.world[0].material.environment().unwrap();
    let detail = content.world[0].material.detail.unwrap();
    assert_eq!(prop.environment(), Some(cube));
    assert_eq!(prop.detail, Some(detail));
    assert_ne!(cube, detail);
    let handles = [11, 15, 21];
    let mut row = [0.; draw::REC_STRIDE];
    crate::static_scene::model_uv_row(&mut row, prop, &handles);
    assert_eq!(row[draw::REC_ENVIRONMENT], f64::from(handles[cube]) + 2.);
    assert_eq!(row[draw::REC_DETAIL], f64::from(handles[detail]) + 1.);
    assert_eq!(row[draw::REC_MODEL_UV..][..3], [4., 6., 0.]);
    let map = extract(&content, (&[], &[]), (&[], &[]), &placed, (&[], &[], None), &Default::default(), false).unwrap();
    assert_eq!(map.meshes.len(), 2);
    assert_eq!(map.textures.len(), 3);
    for mesh in map.meshes {
        assert_eq!(mesh.texture, Some(0));
        assert_eq!(mesh.finish.detail, Some(1));
        assert_eq!(mesh.finish.environment, Some(2));
        assert_eq!(mesh.finish.model_uv.map(f32::from_bits), [4., 6., 0.]);
    }
}

#[test]
fn baked_world_cutouts_keep_texture_coverage_independent_of_vertex_tint() {
    let (mut content, placed, [_, leaf, _]) = probe();
    content.world.truncate(1);
    let material = &mut content.world[0].material;
    material.kind = loader::MaterialKind::Baked;
    material.texture = Some(leaf);
    material.blend = loader::Blend::Opaque;
    material.cutout = true;
    let map = extract(
        &content,
        (&[], &[]),
        (&[], &[]),
        &placed,
        (&[], &[], None),
        &Default::default(),
        false,
    )
    .unwrap();
    assert_eq!(map.meshes[0].blend, Blend::Cutout);
    assert_eq!(map.meshes[0].vertices[0].color, [0.8, 0.7, 0.6, 1.]);
}

#[test]
fn only_the_classified_dome_draws_stars() {
    let (mut content, placed, [texture, ..]) = probe();
    // Reuse the two probe meshes as domes in reverse draw order, sharing one image.
    for (mesh, layer) in content.world.iter_mut().zip([1, 0]) {
        mesh.material.kind = loader::MaterialKind::Sky;
        mesh.material.record["skyLayer"] = json!(layer);
        mesh.material.record["skyFollow"] = json!([0.75, 3.]);
        mesh.material.record["scroll"] = json!([0.25, -0.5]);
        mesh.material.texture = Some(texture);
        mesh.material.cutout = true;
    }
    let modes = [SkyMode::AlphaTest, SkyMode::Stars];
    let mut seams = vec![false; content.textures.images.len()];
    seams[texture] = true;
    let map = extract(
        &content,
        (&[], &[]),
        (&modes, &seams),
        &placed,
        (&[], &[], None),
        &Default::default(),
        false,
    )
    .unwrap();
    let (stars, mask) = (&map.meshes[0], &map.meshes[1]);
    assert!(stars.sky && mask.sky);
    assert_eq!(map.seamed_skies, [stars.texture.unwrap()]);
    assert_eq!(stars.lighting, Lighting::Stars);
    assert_eq!(stars.blend, Blend::Opaque);
    assert_eq!(mask.lighting, Lighting::Unlit);
    assert_eq!(mask.blend, Blend::Cutout);
    assert!(stars.double_sided && mask.double_sided);
    assert_eq!(mask.vertices[0].color, [0.75, 3., 0., 0.]);

    // Only the enhanced blended layer uses the authored scroll.
    content.family = GameFamily::Swbf2;
    let map = extract(
        &content,
        (&[], &[]),
        (&[SkyMode::Blended, SkyMode::Opaque], &[]),
        &placed,
        (&[], &[], None),
        &Default::default(),
        false,
    )
    .unwrap();
    assert!(!map.meshes[0].double_sided);
    assert_eq!(map.meshes[0].vertices[0].color, [0.75, 3., 0., 0.]);
    assert!(map.meshes[1].double_sided);
    assert_eq!(map.meshes[1].vertices[0].color, [0.75, 3., 0.25, -0.5]);
}

#[test]
fn a_sky_mesh_keeps_its_vertex_color_beside_its_motion() {
    let (mut content, placed, _) = probe();
    let vertices = content.world[0].geometry.vertices;
    content.world.truncate(1);
    let dome = &mut content.world[0];
    dome.material.kind = loader::MaterialKind::Sky;
    dome.geometry.attributes.retain(|a| !a.name.starts_with("weights") && a.name != "color");
    let draw = |content: &BattleContent| {
        extract(content, (&[], &[]), (&[SkyMode::Blended], &[]), &placed, (&[], &[], None), &Default::default(), false)
            .unwrap()
    };
    assert_eq!(draw(&content).meshes[0].vertices[0].weights0, [255; 4], "no colour of its own: white");

    let dome = &mut content.world[0];
    dome.geometry.attributes.push(Attribute {
        name: "color".into(),
        buffer: dome.geometry.buffers.len(),
        size: 4,
        scalar: Scalar::U8,
        normalized: true,
        stride: 4,
        offset: 0,
    });
    dome.geometry.buffers.push([200, 100, 50, 25].repeat(vertices));
    let vertex = draw(&content).meshes[0].vertices[0];
    assert_eq!(vertex.weights0, [200, 100, 50, 25]);
    assert_eq!(vertex.color, [1., 0., 0., 0.], "the layer's height rule and scroll");
    content.family = GameFamily::Swbf1;
    assert_eq!(draw(&content).meshes[0].vertices[0].weights0, [255; 4], "2004 skies keep their texture alone");
}

#[test]
fn admitted_terrain_and_props_share_transcoded_textures() {
    let (mut content, placed, [soil, leaf, other]) = probe();
    let layers = [vec![soil, leaf], Vec::new()];
    let map = extract(
        &content,
        (&layers, &[Some(leaf)]),
        (&[], &[]),
        &placed,
        (&[], &[], None),
        &crate::water_host::Images {
            main: Some(soil),
            normals: vec![leaf, soil],
            ..Default::default()
        },
        false,
    )
    .unwrap();
    assert_eq!(map.meshes.len(), 2);
    assert_eq!(map.textures.len(), 2);
    let ground = &map.meshes[0];
    assert_eq!(ground.terrain.as_ref().unwrap().layers, [(0, 8.), (1, 13.)]);
    assert_eq!(ground.terrain.as_ref().unwrap().detail, Some(1));
    assert!(ground.terrain.as_ref().unwrap().painted);
    assert_eq!(ground.indices, [2, 0, 1]);
    assert_eq!(ground.vertices[0].weights0, [64, 191, 0, 0]);
    assert_eq!(ground.vertices[0].color, [0.8, 0.7, 0.6, 1.]);
    let fern = &map.meshes[1];
    assert_eq!(fern.texture, Some(1));
    assert_eq!(fern.blend, Blend::Cutout);
    assert_eq!(fern.transforms, [IDENTITY, SHIFTED]);
    assert_eq!(fern.vertices[0].position, [1., 2., 3.]);
    let water = map.water.as_ref().unwrap();
    assert_eq!(water.main, Some(0));
    assert_eq!(water.frames[0], [1, 0]);
    assert_eq!(water.look.tile_velocity, [2., 2., 0., 0.]);
    assert_eq!(water.surface.vertices[15..20], [3., -1.5, 2., 1., 1.]);
    assert_eq!(water.look.tint, [0.2, 0.4, 0.6, 0.8]);
    let image = &map.textures[1];
    assert_eq!(image.base.len(), (image.width * image.height * 4) as usize);
    assert_eq!(
        image.base,
        content.textures.images[leaf].data[..image.base.len()]
    );
    let source = &content.textures.images[leaf];
    // 13x7 -> 6x3 -> 3x1 -> 1x1. Keep the authored filters through upload.
    assert_eq!(
        image.mips.iter().map(Vec::len).collect::<Vec<_>>(),
        [72, 12, 4]
    );
    for (bytes, level) in image.mips.iter().zip(&source.mips[1..]) {
        assert_eq!(
            bytes,
            &source.data[level.offset..level.offset + level.length]
        );
    }

    content.world[0]
        .geometry
        .attributes
        .retain(|a| !a.name.starts_with("weights"));
    let live = extract(
        &content,
        (&layers, &[]),
        (&[], &[]),
        &placed,
        (&[], &[], None),
        &Default::default(),
        true,
    )
    .unwrap();
    assert!(!live.meshes[0].terrain.as_ref().unwrap().painted);
    assert_eq!(live.meshes[0].terrain.as_ref().unwrap().detail, None);
    assert_eq!(live.meshes[0].vertices[1].weights0, [191, 64, 0, 0]);
    assert_eq!(live.textures.len(), content.textures.images.len());
    assert_eq!(live.textures[other].base, live.textures[soil].base);
    assert_eq!(live.meshes[1].texture, Some(leaf));
}

#[test]
fn classic_terrain_relights_only_flat_baked_colors() {
    let (mut content, placed, [soil, leaf, detail]) = probe();
    content.family = GameFamily::Swbf1;
    let layers = [vec![soil, leaf]];
    let ground = |content: &BattleContent| {
        let map = extract(
            content,
            (&layers, &[Some(detail)]),
            (&[], &[]),
            &placed,
            (&[], &[], None),
            &Default::default(),
            false,
        )
        .unwrap();
        map.meshes.into_iter().next().unwrap().terrain.unwrap()
    };
    let flat = ground(&content);
    assert_eq!(flat.detail, Some(2));
    assert!(flat.relight);
    assert_eq!(flat.baked, [0.8, 0.7, 0.6]);
    // Shade one vertex without changing the peak.
    content.world[0].geometry.buffers[0][24..28].copy_from_slice(&0.4f32.to_le_bytes());
    let shaded = ground(&content);
    assert!(!shaded.relight);
    assert_eq!(shaded.baked, flat.baked);
}

#[test]
fn a_missing_painted_row_does_not_enable_vertex_alpha() {
    let (mut content, placed, [soil, leaf, bump]) = probe();
    content.world[0].geometry.buffers[1][..8].fill(0);
    content.world[0].material.bump = Some(bump);
    let map = extract(
        &content,
        (&[vec![soil, leaf]], &[]),
        (&[], &[]),
        &placed,
        (&[], &[], None),
        &Default::default(),
        false,
    )
    .unwrap();
    let ground = &map.meshes[0];
    assert!(ground.terrain.as_ref().unwrap().painted);
    assert_eq!(ground.vertices[0].weights0, [0; 4]);
    assert_eq!(ground.vertices[1].weights0, [64, 191, 0, 0]);
    assert_eq!(ground.bump, None);
    assert_eq!(map.textures.len(), 2);
}

#[test]
fn overview_uses_the_horizontal_extent_and_map_repeat() {
    let mut corners = [[-20., 3., 4.], [10., -1., 8.], [40., 2., 20.]].map(|position| Vertex {
        position,
        ..Default::default()
    });
    assert!(world::overview_uv(&mut corners, 2., None));
    assert_eq!(corners.map(|v| v.uv), [[0., 0.], [1., 0.5], [2., 2.]]);
    assert!(world::overview_uv(&mut corners, f32::NAN, None));
    assert_eq!(corners[2].uv, [1., 1.]);
    let mut flat = [corners[1]; 3];
    assert!(!world::overview_uv(&mut flat, 1., None));
    assert_eq!(flat[0].uv, corners[1].uv);
    // Different palettes cover different parts of one overview.
    let bounds = Some([-20., 4., 40., 20.]);
    assert!(world::overview_uv(&mut flat, 2., bounds));
    assert_eq!(flat[0].uv, [1., 0.5]);
}
