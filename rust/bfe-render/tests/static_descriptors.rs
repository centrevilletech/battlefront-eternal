//! Blended world surfaces (barriers, lamp skirts, reflective floors) take the
//! transparent catalog and keep cutout precedence.
use bfe_render::static_world::{ExtendedBlend, ExtendedRecord, ExtendedSurface, Geometry, Material, Record};

#[test]
fn blended_world_uses_transparent_catalog_and_preserves_cutout_precedence() {
    let mut record = Record { texture: "bes2_prop_lamp_skirt".into(), flags: 4,
        scroll: Some([0.171875, 0.09375]), vertex_count: 3, stride: 8,
        attributes: vec!["position".into(), "normal".into(), "uv".into()], ..Record::default() };
    let vertices = [0.,0.,0., 0.,1.,0., 0.,0., 1.,0.,0., 0.,1.,0., 1.,0., 0.,0.,1., 0.,1.,0., 0.,1.];
    let geometry = Geometry::new(&record, &vertices, &[0,1,2]).unwrap();
    let material = Material::new(&record, &geometry, &[], &[7,-1], &[4,14,1,0]).unwrap();
    assert_eq!(material.blend.unwrap()[3..], [glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA]);
    assert_eq!(material.flags & 3, 2);
    assert_eq!(material.values["scroll"], [0.171875, 0.09375]);
    assert!(bfe_render::programs::spec(&material.key).unwrap().fragment_prefix.contains("#define BLENDED"));
    record.flags = 7;
    record.scroll = None;
    let cutout = Material::new(&record, &geometry, &[], &[7,-1], &[4,14,1,0]).unwrap();
    assert!(cutout.blend.is_none());
    assert_ne!(cutout.flags & 4, 0);
}

#[test]
fn a_custom_post_count_keeps_tinted_cutouts_at_every_shadow_setting() {
    // An unlit two-sided plant can have the same material on maps with
    // different numbers of command posts. Its shader never reads pointLights.
    let mut record = Record {
        flags: 6, color_kind: Some("tint".into()), vertex_count: 3, stride: 12,
        attributes: ["position", "normal", "uv", "color"].map(String::from).to_vec(),
        ..Record::default()
    };
    let geometry = Geometry::new(&record, &[1.; 36], &[0, 1, 2]).unwrap();
    for (shadows, csm) in [(0, 0), (2, 1), (3, 1), (4, 1)] {
        for points in [8, 10, 11, 13, 14, 15, 19] {
            let draw = Material::new(&record, &geometry, &[], &[7, -1], &[shadows, points, csm, 0]).unwrap();
            let spec = bfe_render::programs::spec(&draw.key).unwrap();
            for feature in ["ALPHA_TEST", "HAS_COLOR", "TINT", "UNLIT", "NO_POINT"] {
                let directive = format!("#define {feature}");
                assert!(spec.fragment_prefix.lines().any(|line| line.trim() == directive), "{feature} at {shadows}/{points}");
            }
            assert!(!spec.fragment_prefix.contains("EXTENDED_LIGHT"));
            assert!(draw.stand_in.is_none(), "{:?}", draw.stand_in);
            assert_eq!(draw.flags & 7, 6);
            assert!(draw.blend.is_none());
            assert_eq!(draw.samplers, [("map", 0, 7)]);
        }
    }

    // A genuinely new combination may use a substitute. It must not request
    // tangents the geometry lacks or turn cut-out leaves into solid rectangles.
    record.scroll = Some([0.25, 0.]);
    let draw = Material::new(&record, &geometry, &[], &[7, 8], &[4, 14, 1, 0]).unwrap();
    let spec = bfe_render::programs::spec(&draw.key).unwrap();
    assert!(spec.fragment_prefix.lines().any(|line| line.trim() == "#define ALPHA_TEST"));
    assert!(!spec.fragment_prefix.lines().any(|line| line.trim() == "#define BUMP"));
    assert!(!draw.samplers.iter().any(|(name, _, _)| *name == "bumpMap"));
    assert!(draw.stand_in.unwrap().given_up.contains(&"BUMP".to_string()));
}

#[test]
fn compatible_ground_programs_never_bind_missing_paint_layers_as_texture_ids() {
    use bfe_render::static_layout as layout;
    let mut record = Record {
        terrain: true, vertex_count: 3, stride: 12,
        attributes: ["position", "normal", "uv", "color"].map(String::from).to_vec(),
        ..Record::default()
    };
    // Nonuniform baked lighting. The 2004 catalog has no two-layer version
    // of this surface, so even a two-layer map can request a third sampler.
    let mut vertices = [1.; 36];
    vertices[8] = 0.;
    let geometry = Geometry::new(&record, &vertices, &[0, 1, 2]).unwrap();
    for count in 1..=8 {
        record.layers = (0..count).map(|i| format!("ground{i}")).collect();
        let mut weights = [0; 8];
        weights[count - 1] = 255;
        let mut samplers = [-1; layout::SAMPLERS_LENGTH];
        samplers[layout::SAMPLERS_MAP] = 1;
        samplers[layout::SAMPLERS_DETAIL] = 2;
        samplers[layout::SAMPLERS_LAYER1] = 3;
        samplers[layout::SAMPLERS_EMPTY] = 4;
        samplers[layout::SAMPLERS_LAYERS..layout::SAMPLERS_LAYERS + count].fill(5);
        for (shadows, csm) in [(0, 0), (2, 1), (3, 1), (4, 1)] {
            let draw = Material::new(&record, &geometry, &weights.repeat(3), &samplers, &[shadows, 19, csm, 0]).unwrap();
            assert!(draw.samplers.iter().all(|(_, _, id)| (1..=5).contains(id)));
            let spec = bfe_render::programs::spec(&draw.key).unwrap();
            assert!(!spec.fragment_prefix.contains("EXTENDED_LIGHT"));
            if count == 2 {
                assert!(spec.fragment_prefix.contains("#define TERRAIN_LAYERS 3"));
                assert!(draw.samplers.contains(&("layerMap2", 8, 4)));
            }
            if count > 6 {
                assert!(draw.stand_in.unwrap().given_up.contains(&"painted layers past 6".to_owned()));
            }
        }
    }
}

#[test]
fn untextured_far_props_keep_the_far_pass_fallback_and_render_state() {
    use bfe_render::static_layout as layout;
    let mut samplers = [-1; layout::SAMPLERS_LENGTH];
    samplers[layout::SAMPLERS_EMPTY] = 9;
    for flags in [0, 1, 2, 4, 0x80, 0x81] {
        let record = Record {
            flags, far: true, vertex_count: 3, stride: 8,
            attributes: ["position", "normal", "uv"].map(String::from).to_vec(),
            ..Record::default()
        };
        let geometry = Geometry::new(&record, &[1.; 24], &[0, 1, 2]).unwrap();
        let draw = Material::new(&record, &geometry, &[], &samplers, &[0; 4]).unwrap();
        let spec = bfe_render::programs::spec(&draw.key).unwrap();
        assert!(spec.fragment_prefix.lines().any(|line| line.trim() == "#define FAR"));
        assert!(!spec.fragment_prefix.contains("EXTENDED_LIGHT"));
        assert_eq!(draw.samplers, [("map", 0, 9)]);
        assert_eq!(draw.blend.is_some(), flags & 0x84 != 0);
    }
}

#[test]
fn three_layer_painted_terrain_uses_its_own_catalog_variant() {
    let record = Record {
        terrain: true, vertex_count: 3, stride: 7,
        attributes: vec!["position".into(), "color".into()],
        layers: vec!["a".into(), "b".into(), "c".into()], ..Record::default()
    };
    let vertices = [0.,0.,0.,1.,1.,1.,1., 1.,0.,0.,1.,1.,1.,1., 0.,0.,1.,1.,1.,1.,1.];
    let geometry = Geometry::new(&record, &vertices, &[0,1,2]).unwrap();
    let weights = [64, 64, 127, 0, 0, 0, 0, 0].repeat(3);
    let samplers = [0; bfe_render::static_layout::SAMPLERS_LENGTH];
    // A 2004 stand-in still needs its vertex inputs (normal and UV here).
    assert!(Material::new(&record, &geometry, &weights, &samplers, &[4, 8, 1, 0]).is_err());
    let ext = ExtendedRecord { base: record, ..ExtendedRecord::default() };
    let surface = ExtendedSurface::resolve(&ext).unwrap();
    for (shadows, csm) in [(0, 0), (2, 1), (3, 1), (4, 1)] {
        let material = Material::new_swbf2(&ext.base, &surface, &geometry, &weights, &samplers, &[shadows, 8, csm, 0]).unwrap();
        let spec = bfe_render::programs::spec(&material.key).unwrap();
        assert!(spec.fragment_prefix.contains("#define EXTENDED_LIGHT"));
        assert!(spec.fragment_prefix.contains("TERRAIN_LAYERS 3"));
    }
}

#[test]
fn painted_terrain_binds_local_axes_and_the_whole_map_overview() {
    let ext: ExtendedRecord = serde_json::from_value(serde_json::json!({
        "terrain": true, "vertexCount": 3, "stride": 10, "attributes": ["position", "normal", "color"],
        "layers": ["road", "road", "cliff", "rock"], "scales": [16, 16, 8, 4],
        "axes": [0, 3, 5, 1], "rotations": [0., 0., 0., 1.],
        "terrainBounds": [-16., -32., 16., 32.], "overviewRepeat": 2.
    })).unwrap();
    let geometry = Geometry::new(&ext.base, &[
        0.,0.,0., 0.,1.,0., 1.,1.,1.,1.,
        1.,0.,0., 0.,1.,0., 1.,1.,1.,1.,
        0.,0.,1., 0.,1.,0., 1.,1.,1.,1.
    ], &[0,1,2]).unwrap();
    let surface = ExtendedSurface::resolve(&ext).unwrap();
    let weights = [17, 63, 20, 155, 0, 0, 0, 0].repeat(3);
    let samplers = [0; bfe_render::static_layout::SAMPLERS_LENGTH];
    let material = Material::new_swbf2(&ext.base, &surface, &geometry, &weights, &samplers, &[0, 8, 0, 0]).unwrap();
    assert_eq!(material.values["layerUV0"], [0., 2., 1./16., 0.]);
    assert_eq!(material.values["layerUV1"], [2., 0., 1./16., 0.]);
    assert_eq!(material.values["layerUV2"], [2., 1., 1./8., 0.]);
    assert_eq!(material.values["layerUV3"], [0., 1., 1f32.cos()/4., 1f32.sin()/4.]);
    assert_eq!(material.values["terrainOverview"], [-16., -32., 1./16., 1./32.]);
    let spec = bfe_render::programs::spec(&material.key).unwrap();
    assert!(spec.uniforms.contains(&("layerUV3", 4)));
    assert!(spec.uniforms.contains(&("layer1Map", 32)));
    for spec in bfe_render::programs::specs().iter().filter(|s| s.fragment_prefix.contains("#define TERRAIN_LAYERS ")) {
        let (_, fragment) = bfe_render::programs::sources(spec);
        assert!(fragment.contains("vec4 paintedGround(vec3 p,"), "{}", spec.key);
        // Both games pass the Enhanced switch and depth separately. Distance
        // blends patch colours, never the gradients used to select a mip.
        assert!(fragment.contains("paintedGround(vWorld, terrainShade, vDepth)"), "{}", spec.key);
        assert!(fragment.contains("if (variation <= 0.0) return textureGrad(layer, uv, du, dv);"), "{}", spec.key);
        assert!(spec.uniforms.contains(&("terrainOverview", 4)), "{}", spec.key);
    }
}

#[test]
fn world_reflections_need_a_cube_and_the_environment_flag() {
    let surface = |flags, cube, image, far| {
        let ext: ExtendedRecord = serde_json::from_value(serde_json::json!({
            "texture":"metal", "flags":33, "vertexCount":3, "stride":8, "far":far,
            "attributes":["position","normal","uv"],
            "material":{"swbf2Flags":flags,"environment":cube,"environmentAtlas":"env-1.png",
                        "detail":"grain","specular":[64.,1.,1.,1.]}
        })).unwrap();
        let state = ExtendedSurface::resolve(&ext).unwrap();
        let geo = Geometry::new(&ext.base, &[0.; 24], &[0, 1, 2]).unwrap();
        let features = if far { [0; 4] } else { [0, 8, 0, 0] };
        let draw = Material::new_swbf2(&ext.base, &state, &geo, &[], &[7, -1, image, 12], &features).unwrap();
        (state, draw)
    };
    let (first, draw) = surface(0x189, "chrome", 5, false);
    assert_eq!(draw.values["bfeReflection"], [1., 0.]);
    assert!(draw.samplers.contains(&("environmentMap", 4, 5)));
    assert!(draw.samplers.contains(&("detailMap", 5, 12)));
    let spec = bfe_render::programs::spec(&draw.key).unwrap();
    assert!(spec.uniforms.contains(&("environmentMap", 32)));
    assert_ne!(first, surface(0x189, "other", 5, false).0);
    assert_eq!(surface(0x181, "chrome", 5, false).1.values["bfeReflection"], [1., 1.]);
    for (_, fallback) in [surface(0x89, "chrome", 5, false), surface(0x189, "chrome", -1, false)] {
        assert_eq!(fallback.values["bfeReflection"], [0., 0.]);
        // Its program still reads the unit: the surface's own image, never what was left there.
        assert!(fallback.samplers.contains(&("environmentMap", 4, 7)));
    }
    let (_, far) = surface(0x189, "chrome", -1, true);
    assert_eq!(far.values["bfeReflection"], [0., 0.]);
    assert!(far.samplers.contains(&("environmentMap", 4, 7)));
}

#[test]
fn model_uv_layers_keep_independent_names_scales_and_frame_rates() {
    let surface = |material| {
        let ext: ExtendedRecord = serde_json::from_value(serde_json::json!({
            "texture": "wall", "flags": 1, "vertexCount": 3, "stride": 8,
            "attributes": ["position", "normal", "uv"], "material": material,
        })).unwrap();
        let state = ExtendedSurface::resolve(&ext).unwrap();
        let geo = Geometry::new(&ext.base, &[0.; 24], &[0, 1, 2]).unwrap();
        let detail = if state.model_uv.detail.is_some() { 12 } else { -1 };
        let draw = Material::new_swbf2(&ext.base, &state, &geo, &[], &[7, -1, -1, detail], &[4, 8, 1, 0]).unwrap();
        (state, draw)
    };
    let (first, draw) = surface(serde_json::json!({"detail":"dark","detailScale":[4,6]}));
    assert_eq!(draw.values["bfeModelUv"], [4., 6., 0.]);
    assert!(draw.samplers.contains(&("detailMap", 5, 12)));
    assert_ne!(first, surface(serde_json::json!({"detail":"prison","detailScale":[4,6]})).0);
    assert_ne!(first, surface(serde_json::json!({"detail":"dark","detailScale":[8,4]})).0);
    let (_, zero) = surface(serde_json::json!({"detail":"dark","detailScale":[0,0]}));
    assert_eq!(zero.values["bfeModelUv"], [1., 1., 0.]);
    let (_, missing) = surface(serde_json::json!({"missingDetail":"lost","detailScale":[4,6]}));
    assert_eq!(missing.values["bfeModelUv"], [0.; 3]);
    assert!(missing.samplers.contains(&("detailMap", 5, 7)));
    for (frames, fps, values) in [(16, 10, [0., 4., 10.]), (64, 10, [0., 8., 10.]),
                                  (16, 7, [0., 4., 7.]), (15, 10, [0.; 3]), (16, 0, [0.; 3])] {
        let (_, animated) = surface(serde_json::json!({"atlas":[frames,fps]}));
        assert_eq!(animated.values["bfeModelUv"], values);
    }
}

#[test]
fn released_2004_admission_ignores_unknown_extended_fields() {
    let vertices = [0.,0.,0., 0.,1.,0., 0.,0., 1.,0.,0., 0.,1.,0., 1.,0., 0.,0.,1., 0.,1.,0., 0.,1.];
    let baseline_json = r#"{"texture":"stone_wall","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"]}"#;
    let baseline_rec: Record = serde_json::from_str(baseline_json).unwrap();
    let baseline_geo = Geometry::new(&baseline_rec, &vertices, &[0, 1, 2]).unwrap();
    let baseline_mat = Material::new(&baseline_rec, &baseline_geo, &[], &[7, -1], &[4, 14, 1, 0]).unwrap();

    // All five extra JSON shapes that older 2004 maps or tools may carry must
    // still parse and compile identically to the baseline 2004 record.
    for extra in [
        r#","material":"annotated""#,
        r#","glow":{"version":1}"#,
        r#","glow":true"#,
        r#","material":{"scroll":[0.27,0.19]}"#,
        r#","extendedLight":true"#,
    ] {
        let json = format!(
            r#"{{"texture":"stone_wall","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"]{extra}}}"#
        );
        let rec: Record = serde_json::from_str(&json).expect(&json);
        let geo = Geometry::new(&rec, &vertices, &[0, 1, 2]).unwrap();
        let mat = Material::new(&rec, &geo, &[], &[7, -1], &[4, 14, 1, 0]).unwrap();
        assert_eq!(mat.key, baseline_mat.key, "extra field changed 2004 program: {extra}");
        assert_eq!(mat.flags, baseline_mat.flags, "extra field changed 2004 flags: {extra}");
        assert_eq!(mat.blend, baseline_mat.blend, "extra field changed 2004 blend: {extra}");
        assert_eq!(mat.values, baseline_mat.values, "extra field changed 2004 values: {extra}");
    }
}

#[test]
fn extended_2005_cutout_without_legacy_flag_bit_resolves_consistently_and_rejects_contradictions() {
    let vertices = [0.,0.,0., 0.,1.,0., 0.,0., 1.,0.,0., 0.,1.,0., 1.,0., 0.,0.,1., 0.,1.,0., 0.,1.];
    // Cutout defined via structured material without legacy bit 2 (and doubleSided):
    // must resolve as opaque alpha-test, never blended, and produce blend == None.
    let cutout_json = r#"{
        "texture":"market_awning","flags":1,"vertexCount":3,"stride":8,
        "attributes":["position","normal","uv"],
        "material":{"blendMode":"opaque","alphaCutout":0.5,"doubleSided":true}
    }"#;
    let ext: ExtendedRecord = serde_json::from_str(cutout_json).unwrap();
    let surface = ExtendedSurface::resolve(&ext).unwrap();
    assert!(surface.cutout);
    assert!(surface.double_sided);
    assert_eq!(surface.blend_mode, ExtendedBlend::Opaque);
    assert!(!surface.is_blended());
    assert_ne!(surface.flags & 2, 0);
    assert_eq!(surface.flags & 4, 0);
    let geo = Geometry::new(&ext.base, &vertices, &[0, 1, 2]).unwrap();
    let mat = Material::new_swbf2(&ext.base, &surface, &geo, &[], &[7, -1], &[4, 8, 1, 0]).unwrap();
    assert!(mat.blend.is_none());
    assert_ne!(mat.flags & 4, 0);

    // Contradictory records return admission errors instead of panicking.
    for bad in [
        r#"{"texture":"bad","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"alpha","alphaCutout":0.5}}"#,
        r#"{"texture":"bad","flags":129,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"opaque"}}"#,
        r#"{"texture":"bad","flags":5,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"opaque"}}"#,
        r#"{"texture":"bad","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"multiply"}}"#,
        r#"{"texture":"bad","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"opaque","alphaCutout":-0.25}}"#,
    ] {
        let ext: ExtendedRecord = serde_json::from_str(bad).unwrap();
        assert!(ExtendedSurface::resolve(&ext).is_err(), "contradictory record should fail admission: {bad}");
    }

    // An opaque, two-sided panel keeps its depth writes and its own culling.
    let ds_opaque: ExtendedRecord = serde_json::from_str(
        r#"{"texture":"panel","flags":1,"vertexCount":3,"stride":8,"attributes":["position","normal","uv"],"material":{"blendMode":"opaque","doubleSided":true}}"#,
    ).unwrap();
    let ds_surface = ExtendedSurface::resolve(&ds_opaque).unwrap();
    assert!(!ds_surface.is_blended());
    let panel = Material::new_swbf2(&ds_opaque.base, &ds_surface, &geo, &[], &[7, -1], &[4, 8, 1, 0]).unwrap();
    assert!(panel.blend.is_none());
    assert_eq!(panel.flags & 3, 2);
}

#[test]
fn placed_baked_programs_link_the_vertex_attributes_to_instance_light_rows() {
    use bfe_render::{actor_resources, programs, shader};
    for kind in ["rigid", "skinned"] {
        let s = programs::specs().iter().find(|s| s.key.starts_with(&format!("actors/{kind}-"))
            && s.key.ends_with("-baked") && !s.vertex_prefix.contains("NO_POINT")
            && !s.vertex_prefix.contains("ALPHA_TEST")).unwrap();
        assert!(s.attributes.contains(&("bakedLight", 5)));
        assert!(s.attributes.contains(&("vertexTint", 6)));
        let (vs, fs) = programs::sources(s);
        let vs = shader::rewrite(&vs, shader::Stage::Vertex, s.kind).unwrap();
        let fs = shader::rewrite(&fs, shader::Stage::Fragment, s.kind).unwrap();
        assert!(vs.contains("bfeLightColor( i ).rgb") && vs.contains("bfeLightSphere( i )"));
        assert!(fs.contains("clamp(baked, 0.0, 1.0) * tint"));
        for cascades in [0, 2, 3, 4] {
            for lamps in [false, true] {
                assert_eq!(actor_resources::variant(s.key, cascades, lamps).as_deref(), Some(s.key));
            }
        }
    }
}

// A 2005 surface of each kind the battlefields beyond the two opening battles
// name: baked colour with a bump map, a scrolling glow, painted ground of four
// and of eight layers, far baked scenery, a surface without a texture, a
// dynamically lit one with the lamps on, and a cloth-named one. Each has its
// program at every shadow setting, so no such map stops at the display admission.
#[test]
fn every_2005_world_surface_kind_of_the_battlefields_has_its_program_at_every_shadow_setting() {
    fn geometry(record: &Record) -> Geometry {
        let size = |n: &str| match n { "position" | "normal" | "tangent" | "binormal" => 3, "uv" => 2, _ => 4 };
        let mut vertices = vec![];
        for (v, corner) in [[0., 0., 0.], [2., 0., 0.], [0., 0., 2.]].iter().enumerate() {
            for name in &record.attributes {
                match name.as_str() {
                    "position" => vertices.extend(corner.map(|c| c as f32)),
                    "normal" => vertices.extend([0., 1., 0.]),
                    "uv" => vertices.extend([v as f32 * 0.5, 0.25]),
                    // Unevenly lit corners: painted ground that is not one flat colour.
                    "color" => vertices.extend([0.2 + 0.3 * v as f32, 0.3, 0.25 + 0.2 * v as f32, 1.]),
                    _ => vertices.extend(std::iter::repeat_n(0.5, size(name))),
                }
            }
        }
        Geometry::new(record, &vertices, &[0, 1, 2]).unwrap()
    }
    let lit = |attributes: &[&str]| Record {
        texture: "made_up_wall".into(), flags: 1, vertex_count: 3,
        stride: attributes.iter().map(|n| match *n { "position" | "normal" | "tangent" | "binormal" => 3, "uv" => 2, _ => 4 }).sum(),
        attributes: attributes.iter().map(|n| n.to_string()).collect(), ..Record::default()
    };
    let painted = |layers: usize| Record {
        terrain: true, vertex_count: 3, stride: 7, attributes: vec!["position".into(), "color".into()],
        layers: (0..layers).map(|i| format!("ground{i}")).collect(), ..Record::default()
    };
    let mut baked_bump = lit(&["position", "normal", "uv", "color", "tangent", "binormal"]);
    baked_bump.color_kind = Some("lit".into());
    let mut glow_scroll = lit(&["position", "normal", "uv"]);
    glow_scroll.flags = 0;
    glow_scroll.scroll = Some([0.5, 0.]);
    let mut far_baked = lit(&["position", "normal", "uv", "color"]);
    far_baked.color_kind = Some("lit".into());
    far_baked.far = true;
    let bare = lit(&["position", "normal"]);
    let mut dynamic = lit(&["position", "normal", "uv"]);
    dynamic.dynamic = true;
    // A cloth-named surface: the shared geometry rule gives it the sway attribute.
    let mut cloth = lit(&["position", "normal", "uv"]);
    cloth.texture = "made_up_banner".into();
    let full = bfe_render::static_layout::SAMPLERS_LENGTH;
    let textured = |bump: bool| { let mut s = vec![-1; full]; s[0] = 3; if bump { s[1] = 4; } s };
    let cases: [(&str, Record, bool, Vec<i32>, Vec<u8>, &[&str]); 8] = [
        ("baked bump", baked_bump, false, textured(true), vec![], &["BAKED", "BUMP", "HAS_COLOR"]),
        ("scrolling glow", glow_scroll, true, textured(false), vec![], &["GLOW", "SCROLL", "UNLIT"]),
        ("four layers", painted(4), false, vec![0; full], [30, 30, 30, 127, 0, 0, 0, 0].repeat(3), &["TERRAIN_LAYERS 4"]),
        ("eight layers", painted(8), false, vec![0; full], [16; 8].repeat(3), &["TERRAIN_LAYERS 8"]),
        ("far baked", far_baked, false, textured(false), vec![], &["BAKED", "FAR", "HAS_COLOR"]),
        ("no texture", bare, false, vec![-1; full], vec![], &["WORLD_SPACE"]),
        ("dynamic", dynamic, false, textured(false), vec![], &["DYNAMIC"]),
        ("cloth", cloth, false, textured(false), vec![], &["WORLD_SPACE"]),
    ];
    for (label, record, glow, samplers, weights, defines) in cases {
        let geometry = geometry(&record);
        assert_eq!(geometry.attributes.iter().any(|a| a.name == "fabricAnchor"), label == "cloth", "{label}");
        let ext = ExtendedRecord { base: record, glow, ..ExtendedRecord::default() };
        let surface = ExtendedSurface::resolve(&ext).unwrap();
        let settings: &[[u32; 4]] = if ext.base.far { &[[0, 0, 0, 0]] } else { &[[0, 8, 0, 0], [2, 8, 1, 0], [3, 8, 1, 0], [4, 8, 1, 0], [0, 8, 0, 1], [4, 8, 1, 1]] };
        for features in settings {
            let material = Material::new_swbf2(&ext.base, &surface, &geometry, &weights, &samplers, features)
                .unwrap_or_else(|e| panic!("{label} at {features:?}: {e}"));
            let spec = bfe_render::programs::spec(&material.key).unwrap();
            assert!(spec.fragment_prefix.contains("#define EXTENDED_LIGHT\n"), "{label}");
            for define in defines {
                assert!(spec.fragment_prefix.contains(&format!("#define {define}\n")), "{label}: {define} in {}", material.key);
            }
            assert_eq!(spec.fragment_prefix.contains(&format!("NUM_DIR_LIGHT_SHADOWS {}\n", features[0])), features[0] > 0, "{label}");
            assert_eq!(spec.lamps, label == "dynamic" && features[3] != 0, "{label}");
            if ext.base.far {
                assert_eq!(material.values["bfeModelUv"], [0.; 3]);
                assert!(material.samplers.contains(&("detailMap", 5, 3)));
            }
            assert!(material.stand_in.is_none(), "{label} at {features:?} drawn by a stand-in: {:?}", material.stand_in);
        }
    }
}

// A surface kind no program owns (a future version of a mod pairing every feature at once) is
// drawn by the nearest owned program at every shadow setting: one that names no feature the
// surface lacks, keeps its cutout, binds no bump texture its program does not read, and says
// what it gives up in the order it gives them up.
#[test]
fn a_2005_surface_kind_no_program_owns_is_drawn_by_the_nearest_one() {
    let record = r#"{
        "texture":"made_up_hull","flags":35,"vertexCount":3,"stride":18,"dynamic":true,"colorKind":"tint",
        "scroll":[0.5,0.0],"specular":[40.0,1.0,1.0,1.0],
        "attributes":["position","normal","uv","color","tangent","binormal"]
    }"#;
    let ext: ExtendedRecord = serde_json::from_str(record).unwrap();
    let surface = ExtendedSurface::resolve(&ext).unwrap();
    assert!(surface.cutout);
    let vertices: Vec<f32> = (0..3 * 18).map(|i| (i % 7) as f32 * 0.25).collect();
    let geometry = Geometry::new(&ext.base, &vertices, &[0, 1, 2]).unwrap();
    let mut samplers = vec![-1; bfe_render::static_layout::SAMPLERS_LENGTH];
    samplers[0] = 3;
    samplers[1] = 4;
    for features in [[0, 8, 0, 0], [2, 8, 1, 0], [3, 8, 1, 0], [4, 8, 1, 0], [0, 8, 0, 1], [4, 8, 1, 1]] {
        let material = Material::new_swbf2(&ext.base, &surface, &geometry, &[], &samplers, &features)
            .unwrap_or_else(|e| panic!("refused at {features:?}: {e}"));
        let stand_in = material.stand_in.as_ref().unwrap_or_else(|| panic!("owned at {features:?}: {}", material.key));
        assert_eq!(stand_in.program, material.key);
        let spec = bfe_render::programs::spec(&material.key).unwrap();
        let named = ["ALPHA_TEST", "BUMP", "DYNAMIC", "HAS_COLOR", "SCROLL", "SPECULAR", "TINT"];
        for line in spec.fragment_prefix.lines() {
            let Some(name) = line.strip_prefix("#define ").and_then(|d| d.split(' ').next()) else { continue };
            let shared = ["EXTENDED_LIGHT", "WORLD_SPACE", "ZERO_LIGHTS", "USE_MAP", "USE_SHADOWMAP", "SHADOWMAP_TYPE_PCF_SOFT", "NUM_DIR_LIGHT_SHADOWS", "DOUBLE_SIDED"];
            assert!(named.contains(&name) || shared.contains(&name), "{} names {name}, which the surface does not", material.key);
        }
        // Cutout is given up only after the light kind, and is owned at every shadow setting.
        assert!(spec.fragment_prefix.contains("#define ALPHA_TEST\n"), "cutout given up at {features:?}: {stand_in:?}");
        // Named in the order given up: highlight first, the light kind late.
        let order = ["SPECULAR", "BUMP", "SCROLL", "TINT", "lamps", "HAS_COLOR", "DYNAMIC"];
        let at = |gone: &String| order.iter().position(|o| o == gone).unwrap_or_else(|| panic!("{gone} given up: {stand_in:?}"));
        assert!(!stand_in.given_up.is_empty(), "{stand_in:?}");
        assert!(stand_in.given_up.windows(2).all(|w| at(&w[0]) < at(&w[1])), "{stand_in:?}");
        for gone in &stand_in.given_up {
            assert!(!spec.fragment_prefix.contains(&format!("#define {gone}\n")), "{gone} both kept and given up");
        }
        let bump = spec.fragment_prefix.contains("#define BUMP\n");
        assert_eq!(material.samplers.iter().any(|(n, _, _)| *n == "bumpMap"), bump, "{}", material.key);
        assert_eq!(spec.fragment_prefix.contains(&format!("NUM_DIR_LIGHT_SHADOWS {}\n", features[0])), features[0] > 0);
    }
}
