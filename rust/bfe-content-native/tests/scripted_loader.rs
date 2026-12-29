//! A scripted mission's display content is the ordinary 2005 load with the mission's own object:
//! on an invented map the placed objects keep the vertex light and tint their parts carry.
use bfe_content::GameFamily;
use bfe_content_native::{placed, Loader};
use serde_json::json;
use std::{fs, path::PathBuf};

struct Yard(PathBuf);

impl Drop for Yard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A prepared 2005 folder: one map with one door of three parts, a mission with one soldier class.
fn yard(name: &str) -> Yard {
    let root = std::env::temp_dir().join(format!("bfe-scripted-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let map = root.join("maps/yard");
    for dir in ["maps/yard", "common", "sides/alpha/actors", "sides/beta"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let write = |path: &str, value: serde_json::Value| fs::write(root.join(path), value.to_string()).unwrap();
    write("maps/yard/map.json", json!({
        "meshes": [], "textures": {}, "family": "swbf2",
        "bounds": {"min": [-2, -2, -2], "max": [2, 2, 2]},
        "missions": {"yard_duel": {"sides": {"alpha": ["alpha_soldier"], "beta": []}}},
        "spawnPoints": []
    }));
    let pose = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 2, 4, 6, 1];
    let parts: Vec<_> = (0..3)
        .map(|i| {
            let mut part = json!({"flags": 1, "vertexOffset": i * 96, "indexOffset": i * 12,
                "vertexCount": 3, "indexCount": 3, "material": {"swbf2Flags": 512}});
            if i != 2 {
                part["vertexStreams"] = json!({"lit": 100 - 96 * i, "tint": 148 - 96 * i});
            }
            part
        })
        .collect();
    write("maps/yard/props.json", json!({"attributesFile": "colours.bin",
        "models": {"tile": {"bones": [], "parts": parts}},
        "instances": [{"model": "tile", "base": "door", "matrix": pose}]}));
    write("common/anims.json", json!({"sets": {}, "clips": {}}));
    for dir in ["common", "sides/alpha", "sides/beta"] {
        write(&format!("{dir}/anim_banks.json"), json!({"fps": 30, "banks": {}}));
    }
    write("common/common.json", json!({"textures": {}}));
    write("common/effects.json", json!({"effects": {}, "models": {}}));
    for (side, units) in [("alpha", json!({"alpha_soldier": {"base": "soldier", "model": "alpha_body",
        "actor": "actors/alpha_body.json", "weapons": []}})), ("beta", json!({}))] {
        write(&format!("sides/{side}/units.json"), json!({"units": units, "textures": {}}));
        write(&format!("sides/{side}/weapons.json"), json!({"weapons": {}, "models": {}, "firePoints": {}}));
    }
    write("sides/alpha/actors/alpha_body.json", json!({"bones": [], "parts": []}));
    for bin in ["maps/yard/geom.bin", "maps/yard/index.bin", "maps/yard/collision.bin",
        "maps/yard/collision_index.bin", "maps/yard/collision_poly.bin", "maps/yard/terrain_collision.bin",
        "maps/yard/terrain_collision_index.bin", "common/anims.bin", "common/fxmodels.bin",
        "common/fxmodels_index.bin", "sides/alpha/weapons.bin", "sides/alpha/weapons_index.bin",
        "sides/alpha/actors/alpha_body.bin", "sides/alpha/actors/alpha_body_index.bin",
        "sides/beta/weapons.bin", "sides/beta/weapons_index.bin"] {
        fs::write(root.join(bin), []).unwrap();
    }
    let positions: Vec<u8> = (0..72).flat_map(|i| (i as f32 / 9.).to_le_bytes()).collect();
    fs::write(map.join("props.bin"), positions).unwrap();
    fs::write(map.join("props_index.bin"), (0u32..9).flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let colours: Vec<u8> = (0..49).flat_map(|i| (i as f32 / 64.).to_le_bytes()).collect();
    fs::write(map.join("colours.bin"), colours).unwrap();
    Yard(root)
}

#[test]
fn a_class_reskins_only_the_marked_parts_of_its_body_in_both_loaders() {
    let yard = yard("skins");
    let side = yard.0.join("sides/alpha");
    let actor = side.join("actors/alpha_body");
    let parts: Vec<_> = ["shared", "shared", "shared", "trim"]
        .iter()
        .enumerate()
        .map(|(i, name)| json!({"texture": name, "vertexOffset": i * 108, "vertexCount": 3,
            "indexOffset": i * 12, "indexCount": 3}))
        .collect();
    fs::write(actor.with_extension("json"), json!({
        "bones": [{"name": "DummyRoot", "parent": -1, "local": [1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],
        "parts": parts
    }).to_string()).unwrap();
    fs::write(actor.with_extension("bin"), vec![0; 12 * 36]).unwrap();
    fs::write(side.join("actors/alpha_body_index.bin"), (0u32..12).flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    fs::write(side.join("units.json"), json!({
        "units": {"alpha_soldier": {"base": "soldier", "model": "alpha_body", "actor": "actors/alpha_body.json",
            "properties": [["OverrideTexture", "coat"], ["OverrideTexture2", "face"]], "weapons": []}},
        "textures": {"shared": "shared.png", "trim": "trim.png", "coat": "coat.png", "face": "face.png"}
    }).to_string()).unwrap();
    for (i, name) in ["shared", "trim", "coat", "face"].iter().enumerate() {
        let file = fs::File::create(side.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&[i as u8, 0, 0, 255]).unwrap();
    }
    let loader = Loader::from_resolved_root(&yard.0, GameFamily::Swbf2);
    let query = "?mission=yard_duel&side=alpha&unit=alpha_soldier";
    let mission = json!({"sides": ["alpha", "beta"], "teams": {"1": {"name": "alpha", "classes": [["alpha_soldier", 1]]}}});
    for (channels, expected) in [
        (&[2, 0, 1, 1][..], [3, 0, 2, 2]),
        (&[0; 4], [0, 0, 0, 1]),
        // Invalid metadata cannot turn a fixed sheet into an override.
        (&[0, 1, 3, 0], [0, 0, 0, 1]),
        (&[0, 0], [0, 0, 0, 1]),
    ] {
        fs::write(actor.with_extension("skin"), channels).unwrap();
        let ordinary = loader.load_for_family(GameFamily::Swbf2, "yard", query).unwrap();
        let scripted = loader.load_scripted_mission("yard", query, &mission.to_string()).unwrap();
        for content in [ordinary, scripted] {
            let mesh = &content.actors[0];
            let textures = content.skins.iter().find(|(name, _)| name == "alpha/alpha_soldier")
                .map_or(&mesh.textures, |(_, skin)| skin);
            let pixels = |ids: &[Option<usize>]| mesh.geometry.groups.iter()
                .map(|group| content.textures.images[ids[group.material].unwrap()].data[0])
                .collect::<Vec<_>>();
            assert_eq!(pixels(&mesh.textures), [0, 0, 0, 1]);
            assert_eq!(pixels(textures), expected);
        }
    }

    // A replay may name the same body and override as the side, but resolve both
    // to another archive. The real stem also selects the channel and cloth files.
    let pack = yard.0.join("skins/pack");
    fs::create_dir_all(pack.join("actors")).unwrap();
    for ext in [".json", ".bin", "_index.bin"] {
        fs::copy(side.join(format!("actors/alpha_body{ext}")), pack.join(format!("actors/variant{ext}"))).unwrap();
    }
    fs::write(pack.join("actors/variant.skin"), [0, 1, 2, 1]).unwrap();
    fs::write(pack.join("actors/variant.cloth"), r#"{"alpha_body":[]}"#).unwrap();
    fs::write(yard.0.join("mod-options.json"), r#"{"mods":{"pack":{"choices":{}}}}"#).unwrap();
    fs::copy(side.join("face.png"), pack.join("coat.png")).unwrap();
    fs::copy(side.join("coat.png"), pack.join("fixed.png")).unwrap();
    fs::write(pack.join("rules.json"), json!({
        "schema": 1, "groups": {}, "sets": [[0,1,2]],
        "missions": {"yard_duel": {"base": 0, "skinRequests": ["Winter", "Scout"]}},
        "rules": [["alpha/alpha_soldier", "geometryname", "alpha_body", "look", "outfit"],
                  ["alpha/alpha_soldier", "overridetexture", "coat", "look", "fabric"],
                  ["alpha/alpha_soldier", "overridetexture2", "missing", "look", "bad"]],
        "actors": {"outfit": "actors/variant.json"},
        "textures": {"shared": "fixed.png", "fabric": "coat.png", "bad": "missing.png"}
    }).to_string()).unwrap();
    let content = loader.load_for_family(GameFamily::Swbf2, "yard", query).unwrap();
    let look = content.looks.class("alpha", "alpha_soldier").unwrap();
    let key = look.body.as_deref().unwrap();
    let check_colors = |content: &bfe_content_native::BattleContent| {
        let mesh = content.actors.iter().find(|m| m.name == key).unwrap();
        let skin = &content.skins.iter().find(|(u, _)| u == "alpha/alpha_soldier").unwrap().1;
        let colors: Vec<_> = mesh.geometry.groups.iter()
            .map(|g| content.textures.images[skin[g.material].unwrap()].data[0]).collect();
        assert_eq!(colors, [2, 3, 2, 3]);
    };
    check_colors(&content);

    // The local authority supplies its display JSON. A joined scene replays the
    // setup from the verified mission and forwards just the ordered requests.
    let mut joined = Loader::from_resolved_root(&yard.0, GameFamily::Swbf2);
    for (names, expected) in [(vec!["Winter", "Scout"], true), (vec!["Scout"], false), (vec![], false)] {
        let mut local = mission.clone();
        local["skinRequests"] = json!(names);
        joined.skin_requests = Some(names.iter().map(|name| name.to_string()).collect());
        let online = joined.load_for_family(GameFamily::Swbf2, "yard", query).unwrap();
        let offline = loader.load_scripted_mission("yard", query, &local.to_string()).unwrap();
        for scene in [online, offline] {
            let body = scene.looks.class("alpha", "alpha_soldier").and_then(|look| look.body.as_deref());
            assert_eq!(body, expected.then_some(key));
            assert_eq!(scene.actors.iter().any(|actor| actor.name == key), expected);
            if expected {
                check_colors(&scene);
            }
        }
    }
    joined.skin_requests = Some(vec!["Winter".into(), "Scout".into()]);
    let unrequested = joined.load_scripted_mission("yard", query, &mission.to_string()).unwrap();
    assert!(unrequested.looks.classes.is_empty());
    let mut malformed = mission.clone();
    malformed["skinRequests"] = json!(["Winter", 0, "Scout"]);
    assert!(loader.load_scripted_mission("yard", query, &malformed.to_string()).is_err());
}

/// BFE_SKIN_MISSION is a query with map, era, mode and side. BFE_SKIN_REQUESTS
/// and BFE_SKIN_CLASSES are comma-separated names and side/class pairs. An empty
/// class list expects no active looks, e.g. for the same mod with its script off.
#[test]
#[ignore = "requires a prepared 2005 mod with a skin helper guarded by an archive probe"]
fn prepared_change_skin_matches_the_authority_and_joined_scene() {
    use bfe_content::files::{DirFiles, Files, MemFiles, PinnedFiles, Recorder};
    use bfe_sim::world::{admit::{mission::*, Options}, owner::World};
    let root = std::env::var_os("BFE_SWBF2_CONTENT").unwrap();
    let query = std::env::var("BFE_SKIN_MISSION").unwrap();
    let fields = bfe_content::mission::Query::parse(&query);
    let requests = std::env::var("BFE_SKIN_REQUESTS").unwrap();
    let classes = std::env::var("BFE_SKIN_CLASSES").unwrap();
    let selection = MissionSelection {
        family: GameFamily::Swbf2, map: fields.get("map").into(), era: fields.get("era").into(),
        mode: fields.get("mode").into(), seed: 7,
    };
    let options = Options {
        family: selection.family, map: selection.map.clone(), mode: selection.mode.clone(),
        side: fields.get("side").into(), seed: selection.seed, ..Default::default()
    };
    let files = DirFiles::from_resolved_root(&root, selection.family);
    let mut world = World::new();
    let (_, journal, _) = admit_developer_mission(
        &mut world, &files, &options, &selection, MissionPreferences::default(),
    ).unwrap();
    let rules = world.mission_state().unwrap().0;
    let host = rules.host();
    assert_eq!(host.diagnostics.not_implemented_total, 0);
    assert_eq!(host.diagnostics.refused_writes, 0);
    println!("skin check {} {:016x}", journal.resources.admission_digest, rules.authoritative_digest());
    let joined = scene_setup(&files, &selection).unwrap();
    let display: serde_json::Value = serde_json::from_str(&journal.resources.mission_json).unwrap();
    assert_eq!(joined.skin_requests, requests.split(',').collect::<Vec<_>>());
    assert_eq!(display["skinRequests"], json!(joined.skin_requests));

    // Re-run the same mission with the positive file probes absent, in memory.
    let path = format!("maps/{}/scripts/{}-{}.json", selection.map, selection.era, selection.mode);
    let mut manifest: serde_json::Value = serde_json::from_slice(&files.read(&path).unwrap()).unwrap();
    manifest["presentFiles"] = json!([]);
    let mut absent = MemFiles::default();
    absent.insert(&path, serde_json::to_vec(&manifest).unwrap());
    let probe = Recorder::new(&absent);
    probe.read(&path).unwrap();
    let pinned = probe.pinned();
    let absent = PinnedFiles::new(Some(&pinned), &files);
    assert!(scene_setup(&absent, &selection).unwrap().skin_requests.is_empty());

    let mut loader = Loader::from_resolved_root(&root, selection.family);
    loader.compressed = false;
    let local = loader.load_scripted_mission(
        &selection.map, &journal.resources.query, &journal.resources.mission_json,
    ).unwrap();
    loader.skin_requests = Some(joined.skin_requests);
    loader.vehicle_teams = Some(bfe_content::vehicle_swbf2::TeamSetup { factions: joined.factions });
    let online = loader.load_for_family(selection.family, &selection.map, &journal.resources.query).unwrap();
    if classes.is_empty() {
        assert!(local.looks.classes.is_empty() && online.looks.classes.is_empty());
        return;
    }
    for unit in classes.split(',') {
        let (side, class) = unit.split_once('/').unwrap();
        let look = local.looks.class(side, class).unwrap_or_else(|| panic!("missing local look for {unit}"));
        let remote = online.looks.class(side, class).unwrap_or_else(|| panic!("missing joined look for {unit}"));
        assert_eq!(remote.body, look.body);
        let texture = look.def.get("OverrideTexture").and_then(bfe_content::Value::as_str);
        assert_eq!(remote.def.get("OverrideTexture").and_then(bfe_content::Value::as_str), texture);
        for scene in [&local, &online] {
            let sheet = texture.and_then(|name| scene.looks.texture(&look.dir, name));
            assert!(look.body.is_some() || sheet.is_some());
            if let Some(body) = &look.body {
                assert!(scene.actors.iter().any(|actor| &actor.name == body));
            }
            if let Some(path) = sheet {
                let skin = &scene.skins.iter().find(|(name, _)| name == unit)
                    .unwrap_or_else(|| panic!("missing texture override for {unit}")).1;
                assert!(skin.iter().flatten().any(|&id| &scene.textures.images[id].path == path));
            }
        }
        eprintln!("{unit} body {:?}, texture {texture:?}", look.body);
    }
}

#[test]
fn a_scripted_mission_keeps_the_placed_colours_of_the_ordinary_load() {
    let yard = yard("colours");
    let loader = Loader::from_resolved_root(&yard.0, GameFamily::Swbf2);
    let query = "?mission=yard_duel&side=alpha&unit=alpha_soldier";
    let mission = json!({"sides": ["alpha", "beta"], "teams": {"1": {"name": "alpha", "classes": [["alpha_soldier", 1]]}}});
    let ordinary = loader.load_for_family(GameFamily::Swbf2, "yard", query).unwrap();
    let scripted = loader.load_scripted_mission("yard", query, &mission.to_string()).unwrap();
    assert!(scripted.content.battle.world.get("mission").and_then(|m| m.get("sides")).is_some());
    let placed = |content| placed::admit(content).unwrap().parts;
    let (a, b) = (placed(&ordinary), placed(&scripted));
    assert_eq!(a.len(), b.len());
    let colours = |parts: &[placed::Part]| {
        parts.iter().map(|p| p.colours.as_ref().map(|c| (c.light.clone(), c.tint.clone()))).collect::<Vec<_>>()
    };
    let seen = colours(&b);
    assert!(seen.iter().any(|c| c.as_ref().is_some_and(|(light, tint)| !light.is_empty() && !tint.is_empty())),
        "the placed parts carry their own light and tint");
    assert_eq!(colours(&a), seen);
    // A mission for another class is refused: the scene must match the authority's soldier.
    let other = json!({"sides": ["alpha", "beta"], "teams": {"1": {"name": "alpha", "classes": [["beta_soldier", 1]]}}});
    let refused = loader.load_scripted_mission("yard", "?mission=yard_duel&side=alpha", &other.to_string());
    assert!(refused.is_err());
}

#[test]
fn bird_flock_only_moves_its_own_parts_and_keeps_even_the_wing_tips_above_the_floor() {
    use bfe_content_native::placed::birds::Flock;
    use bfe_render::instances as draw;
    let yard = yard("flock");
    let loader = Loader::from_resolved_root(&yard.0, GameFamily::Swbf2);
    let query = "?mission=yard_duel&side=alpha&unit=alpha_soldier";
    let mut mission = json!({"sides": ["alpha", "beta"], "teams": {"1": {"name": "alpha", "classes": [["alpha_soldier", 1]]}}});
    let mut plain = loader.load_scripted_mission("yard", query, &mission.to_string()).unwrap();
    let mut placed = placed::admit(&plain).unwrap();
    let first = placed.parts.len();
    assert!(Flock::admit(&mut plain, &mut placed).unwrap().is_none());
    assert_eq!(placed.parts.len(), first);
    for (floor, roof) in [(-28., None), (55., None), (-28., Some(72.))] {
        mission["birdFlock"] = json!({"minHeight":floor,"types":[{"name":"bird","scale":1},{"name":"bird2","scale":4}]});
        let mut content = loader.load_scripted_mission("yard", query, &mission.to_string()).unwrap();
        let mut placed = placed::admit(&content).unwrap();
        let before = content.models.len();
        content.family = GameFamily::Swbf1;
        assert!(Flock::admit(&mut content, &mut placed).unwrap().is_none());
        content.family = GameFamily::Swbf2;
        if let Some(roof) = roof {
            // A tower crossing the orbit and a much taller one well outside it.
            content.content.collision.tri_bounds = vec![16., 0., 0., 20., roof, 3., 100., 0., 0., 103., 200., 3.];
        }
        let clearance = roof.map_or(floor, f64::from);
        let flock = Flock::admit(&mut content, &mut placed).unwrap().unwrap();
        assert_eq!(placed.parts.len(), first + 24);
        assert_eq!(content.models.len(), before + 2);
        for part in &placed.parts[first..] {
            // The modern renderer uses the first bone as its rigid bind pose.
            assert_eq!(part.bones, part.matrix.map(|v| v as f32));
        }
        for mesh in &content.models[before..] {
            mesh.geometry.validate().unwrap();
            assert!(mesh.material.double_sided && mesh.material.extended.is_some());
        }
        let mut rows = vec![[0.; draw::REC_STRIDE]; placed.parts.len()];
        for row in &mut rows { row[draw::REC_FLAGS] = 10.; }
        let start = draw::REC_WORLD;
        flock.apply(&mut rows, 0.);
        assert!(rows[..first].iter().all(|r| r[draw::REC_FLAGS] == 10.));
        assert!(rows[first..].iter().all(|r| r[draw::REC_FLAGS] == f64::from(10 | draw::NO_SHADOW)));
        let original = rows.clone();
        for frame in 1..=120 {
            flock.apply(&mut rows, f64::from(frame) * 0.25);
            assert_eq!(rows[..first], original[..first]);
            assert_ne!(rows[first], original[first]);
            for (part, row) in placed.parts[first..].iter().zip(&rows[first..]) {
                let m = &row[start..start+16];
                for p in part.positions.as_chunks::<3>().0 {
                    let y = m[1]*f64::from(p[0]) + m[5]*f64::from(p[1]) + m[9]*f64::from(p[2]) + m[13];
                    assert!(y >= clearance && y < clearance + 15.);
                }
            }
        }
        flock.apply(&mut rows, 0.);
        assert_eq!(rows, original);
    }
}

#[test]
fn sky_colors_reach_both_battle_loaders_without_changing_the_join_fingerprint() {
    use bfe_content::files::DirFiles;
    use bfe_content_native::fingerprint;
    let yard = yard("sky");
    // The join check reads the soldier's bind positions for navigation clearance.
    let actor = yard.0.join("sides/alpha/actors/alpha_body");
    fs::write(actor.with_extension("json"), json!({
        "bones": [{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],
        "parts": [{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}]
    }).to_string()).unwrap();
    fs::write(actor.with_extension("bin"), [0; 108]).unwrap();
    fs::write(actor.with_file_name("alpha_body_index.bin"), (0u32..3).flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let map = yard.0.join("maps/yard");
    let path = map.join("map.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["meshes"] = json!([{"sky":true,"vertexOffset":0,"vertexCount":3,"stride":8,
        "attributes":["position","normal","uv"],"indexOffset":0,"indexCount":3}]);
    fs::write(path, record.to_string()).unwrap();
    fs::write(map.join("geom.bin"), [0; 96]).unwrap();
    fs::write(map.join("index.bin"), (0u32..3).flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
    let loader = Loader::from_resolved_root(&yard.0, GameFamily::Swbf2);
    let query = "?map=yard&mission=yard_duel&side=alpha&unit=alpha_soldier";
    let mission = json!({"sides":["alpha","beta"],"teams":{"1":{"name":"alpha","classes":[["alpha_soldier",1]]}}});
    let hash = || {
        let files = DirFiles::from_resolved_root(&yard.0, GameFamily::Swbf2);
        fingerprint::hash_for_family(&files, GameFamily::Swbf2, query).unwrap()
    };
    let original = hash();
    let load = || loader.load_for_family(GameFamily::Swbf2, "yard", query).unwrap();
    let plain = || !load().world[0].geometry.attributes.iter().any(|a| a.name == "color");
    assert!(plain());
    let pack = yard.0.join("domes/yard/colors.json");
    fs::create_dir_all(pack.parent().unwrap()).unwrap();
    let colors = [64u8, 128, 192, 0].repeat(3);
    let valid = json!({"meshes":[colors]}).to_string();
    fs::write(&pack, &valid).unwrap();
    assert_eq!(hash(), original);
    for content in [load(), loader.load_scripted_mission("yard", query, &mission.to_string()).unwrap()] {
        let mesh = &content.world[0].geometry;
        let color = mesh.attributes.iter().find(|a| a.name == "color").expect("battle sky color");
        assert_eq!(mesh.buffers[color.buffer], colors);
    }
    fs::write(&pack, "{").unwrap();
    assert!(plain());
    fs::write(&pack, format!("{valid}{}", " ".repeat(4096))).unwrap();
    assert!(plain(), "a pack larger than the sky's data is ignored");
}
