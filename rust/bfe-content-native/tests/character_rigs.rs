use bfe_content::{actor::build_actor, json, zero_hash};
use bfe_content_native::animation2::{Archive, Character, Local, Mask};
use serde_json::json;

use bfe_test_alloc::Counting;
#[global_allocator]
static ALLOCATOR: Counting = Counting::new();

#[test]
fn package_precedence_and_an_animation_only_child() {
    let mesh=json::parse(r#"{"bones":[{"name":"tower","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#).unwrap();
    let actor = build_actor(&mesh, &[]).unwrap();
    let root = zero_hash::crc_hex("tower");
    let hand = zero_hash::crc_hex("lantern");
    let id = zero_hash::crc_hex("sweep");
    let data = json!({"fps":12,"banks":{"jade":{"clips":[{"crc":id,"tracks":[hand],"offset":0,"flags":0,"frames":2}]},
        "umber":{"clips":[{"crc":id,"tracks":[root],"offset":0,"flags":0,"frames":2}]}},
        "packages":{zero_hash::fnv1a_hex("spinner"):{"banks":["jade","umber"],"skeletons":["upright"]}},
        "skeletons":{"upright":{"joints":[{"boneCrc":hand,"parentCrc":root,"position":[1,2,3],"rotation":[0,0,0,1]}]}}});
    let side_meta = json::parse(&data.to_string()).unwrap();
    let bytes: Vec<_> = [0f32, 0., 0., 1., 2., 3., 4., 0., 0., 0., 1., 6., 5., 8.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let side = Archive::new(&side_meta, &bytes).unwrap();
    let meta = json::parse(r#"{"fps":17,"banks":{},"packages":{}}"#).unwrap();
    let common = Archive::new(&meta, &[]).unwrap();
    let def = json::parse(r#"{"AnimationName":"umber"}"#).unwrap();
    let c = Character::bind(
        "spinner",
        &def,
        &["jade".into(), "umber".into()],
        &actor,
        &side,
        &common,
    )
    .unwrap();
    assert_eq!(c.banks, ["umber", "jade"]);
    let binding = |bank: &str, frames: usize| {
        json::parse(
            &json!({"clipTiming":{"turn":{"bank":bank,"crc":id,"frames":frames,"fps":12}}})
                .to_string(),
        )
        .unwrap()
    };
    assert_eq!(
        c.weapon_clip(&binding("umber", 2), "turn").unwrap(),
        c.clip("umber", zero_hash::crc("sweep")).unwrap()
    );
    assert!(c.weapon_clip(&binding("elsewhere", 2), "turn").is_err());
    assert!(c.weapon_clip(&binding("jade", 3), "turn").is_err());
    assert!(c.weapon_clip(&binding("jade", 2), "another").is_err());
    let i = c.rig.joint("lantern").unwrap();
    assert_eq!(c.rig.joints[i].parent, c.rig.joint("tower"));
    let clip = c.clip("jade", zero_hash::crc("sweep")).unwrap();
    let mut out = vec![Local::default(); c.rig.joints.len()];
    c.clips[clip].apply(&c.rig, 1. / 24., false, Mask::All, &mut out);
    assert_eq!(
        [out[i].position.x, out[i].position.y, out[i].position.z],
        [4., 4., 6.]
    );
    let mut invalid = data.clone();
    invalid["banks"]["jade"]["clips"][0]["tracks"] = json!(["12345678"]);
    let invalid = json::parse(&invalid.to_string()).unwrap();
    let archive = Archive::new(&invalid, &bytes).unwrap();
    assert!(Character::bind(
        "spinner",
        &def,
        &["jade".into(), "umber".into()],
        &actor,
        &archive,
        &common
    )
    .err()
    .unwrap()
    .contains("unbound joint"));
}

#[test]
#[ignore]
fn prepared_character_bindings() {
    use bfe_content_native::{animation2, GameFamily, Loader};
    let root = std::env::var("BFE_SWBF2_CONTENT").unwrap();
    let missions = std::env::var("BFE_CHARACTER_MISSIONS").unwrap();
    let seat_clip = std::env::var("BFE_CHARACTER_SEAT_CLIP").ok();
    let mut seated_classes = 0;
    let mut coverage = Vec::new();
    for query in missions.split(';') {
        let map = bfe_content::mission::Query::parse(query);
        let mut loader = Loader::detect(&root);
        loader.compressed = false;
        let content = loader
            .load_for_family(GameFamily::Swbf2, map.get("map"), query)
            .unwrap();
        let classes = animation2::admit(&content).unwrap();
        assert!(!classes.is_empty());
        for c in classes {
            let key = format!("{}/{}", c.side, c.name);
            let (_, declared) = content
                .content
                .battle
                .swbf2
                .as_ref()
                .unwrap()
                .unit_anim_banks
                .iter()
                .find(|(k, _)| *k == key)
                .unwrap();
            assert!(c.animation.banks.iter().eq(declared.iter().rev()));
            assert!(!c.animation.clips.is_empty());
            let unit = content
                .content
                .battle
                .sides
                .iter()
                .find(|s| s.name == c.side)
                .unwrap()
                .units
                .get(&c.name)
                .unwrap();
            use animation2::state::{
                Action as Reaction, Direction as Bearing, State as DisplayState,
            };
            let sample = |state| c.tables.sample(&c.animation, &state, 0.);
            let describe = |row: Option<animation2::state::Row>| {
                row.and_then(|r| r.base.or(r.lower).or(r.upper)).map(|i| {
                    let clip = &c.animation.clips[i];
                    format!(
                        "{}/{:08x}/{}",
                        c.animation.banks[clip.bank], clip.crc, clip.frames
                    )
                })
            };
            let idle = sample(DisplayState::default()).motion;
            let roll = sample(DisplayState {
                roll: Some(Bearing::Forward),
                ..Default::default()
            })
            .motion;
            let hits = [
                Bearing::Forward,
                Bearing::Backward,
                Bearing::Left,
                Bearing::Right,
            ]
            .map(|d| {
                describe(
                    sample(DisplayState {
                        action: Reaction::Hit,
                        impact: Some(d),
                        ..Default::default()
                    })
                    .overlay
                    .map(|(row, ..)| row),
                )
            });
            let fall = describe(
                sample(DisplayState {
                    action: Reaction::Death,
                    ..Default::default()
                })
                .action,
            );
            assert_ne!(roll, idle, "{key} lacks an evasion");
            assert!(fall.is_some(), "{key} lacks a defeat");
            assert!(
                hits.iter().all(Option::is_some),
                "{key} lacks a directional reaction"
            );
            coverage.push(format!(
                "coverage {key} rig={} evasion={} death={fall:?} hits={hits:?}",
                c.animation.rig.joints.len(),
                if roll == idle {
                    "absent".into()
                } else {
                    describe(Some(roll)).unwrap_or_default()
                }
            ));
            for (weapon, record) in unit
                .get("weapons")
                .and_then(bfe_content::Value::as_array)
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                if record
                    .get("saberHilts")
                    .and_then(bfe_content::Value::as_array)
                    .is_some_and(|s| !s.is_empty())
                {
                    for action in [
                        animation2::state::Action::Fire,
                        animation2::state::Action::Reload,
                    ] {
                        let s = animation2::state::State {
                            weapon,
                            action,
                            ..Default::default()
                        };
                        assert!(
                            c.tables.sample(&c.animation, &s, 0.).action.is_none(),
                            "{key}: gun pose on a saber slot"
                        );
                    }
                }
            }
            let mut timings = 0;
            for weapon in unit
                .get("weapons")
                .and_then(bfe_content::Value::as_array)
                .unwrap_or(&[])
            {
                for b in weapon
                    .get("comboBindings")
                    .and_then(bfe_content::Value::as_array)
                    .unwrap_or(&[])
                {
                    for (action, t) in b
                        .get("clipTiming")
                        .and_then(bfe_content::Value::as_object)
                        .into_iter()
                        .flat_map(|o| o.entries())
                    {
                        let clip = &c.animation.clips[c.animation.weapon_clip(b, action).unwrap()];
                        assert_eq!(
                            clip.duration(),
                            (t.get("frames").unwrap().as_f64().unwrap() - 1.)
                                / t.get("fps").unwrap().as_f64().unwrap()
                        );
                        timings += 1;
                    }
                }
            }
            let all_upper = c.tables.check_upper_tracks(&c.animation).unwrap();
            let mut upper_rows = 0;
            for slot in 0..unit
                .get("weapons")
                .and_then(bfe_content::Value::as_array)
                .unwrap_or(&[])
                .len()
            {
                for combo in 0..c.tables.combo_states(slot) {
                    let s = animation2::state::State {
                        weapon: slot,
                        combo: Some(combo),
                        ..Default::default()
                    };
                    if let Some(row) = c.tables.sample(&c.animation, &s, 0.).action {
                        if let Some(upper) = row.upper {
                            let lower = row.lower.filter(|&i| i != upper);
                            let mask =
                                lower.map_or(Mask::All, |i| Mask::Over(&c.animation.clips[i]));
                            let count = c.animation.clips[upper].applied_tracks(mask);
                            assert!(
                                count > 0,
                                "{key}, weapon {slot}, combo state {combo}: empty upper layer"
                            );
                            upper_rows += 1;
                            println!(
                                "upper {key} slot={slot} state={combo} joints={count} shared={}",
                                row.lower == row.upper
                            );
                        }
                    }
                }
            }
            println!("upper audit {key} combo rows={upper_rows} all rows={all_upper}");
            println!("weapon timings {key} {timings}");
            let tracks: usize = c.animation.clips.iter().map(|c| c.tracks.len()).sum();
            use animation2::state::{Action, Air, Direction, State};
            if let Some(id) = seat_clip.as_deref().and_then(|s| c.animation.named_clip(s)) {
                use animation2::player::{Arena, Player};
                let joints = c.animation.rig.joints.len();
                let mut arena = Arena::new(2, joints).unwrap();
                for (slot, selected) in [None, Some(id)].into_iter().enumerate() {
                    let mut p = Player::default();
                    let mut pose = arena.slot(slot, joints);
                    let state = State {
                        seat: selected.map(|_| (1, 1, 0)),
                        seat_clip: selected,
                        ..State::default()
                    };
                    p.publish(&c, state, &mut pose);
                    p.place_at(&c, 0., false, &mut pose);
                }
                let standing = arena.slot(0, joints).world.to_vec();
                let changed = standing
                    .iter()
                    .zip(arena.slot(1, joints).world.iter())
                    .take(c.animation.rig.mesh_joints)
                    .filter(|(a, b)| {
                        a.elements
                            .iter()
                            .zip(b.elements)
                            .any(|(x, y)| (x - y).abs() > 1e-5)
                    })
                    .count();
                assert!(changed > 0, "{key} seated mesh matches standing pose");
                println!("seated {key} changed mesh joints={changed}");
                seated_classes += 1;
            }
            for (kind, state) in [
                ("idle", State::default()),
                (
                    "walk",
                    State {
                        velocity: [0., 0., 0.5],
                        ..Default::default()
                    },
                ),
                (
                    "run",
                    State {
                        velocity: [0., 0., 100.],
                        ..Default::default()
                    },
                ),
                (
                    "sprint",
                    State {
                        sprint: true,
                        velocity: [0., 0., 100.],
                        ..Default::default()
                    },
                ),
                (
                    "roll",
                    State {
                        roll: Some(Direction::Forward),
                        ..Default::default()
                    },
                ),
                (
                    "jump",
                    State {
                        air: Air::Jump,
                        ..Default::default()
                    },
                ),
                (
                    "fall",
                    State {
                        air: Air::Fall,
                        ..Default::default()
                    },
                ),
                (
                    "land",
                    State {
                        air: Air::Land,
                        ..Default::default()
                    },
                ),
                (
                    "crouch",
                    State {
                        crouch: true,
                        ..Default::default()
                    },
                ),
                (
                    "fire",
                    State {
                        action: Action::Fire,
                        ..Default::default()
                    },
                ),
                (
                    "reload",
                    State {
                        action: Action::Reload,
                        ..Default::default()
                    },
                ),
                (
                    "hit",
                    State {
                        action: Action::Hit,
                        ..Default::default()
                    },
                ),
                (
                    "death",
                    State {
                        action: Action::Death,
                        ..Default::default()
                    },
                ),
            ] {
                let sample = c.tables.sample(&c.animation, &state, 0.);
                let row = if state.action == Action::None {
                    Some(sample.motion)
                } else if state.action == Action::Hit {
                    sample.overlay.map(|(row, ..)| row)
                } else {
                    sample.action
                };
                let layers = row.map(|row| {
                    [row.base, row.lower, row.upper].map(|id| {
                        id.map(|i| {
                            let clip = &c.animation.clips[i];
                            format!("{}/{:08x}", c.animation.banks[clip.bank], clip.crc)
                        })
                    })
                });
                println!("state {} {} {:?}", c.name, kind, layers);
            }
            println!(
                "{}/{} mesh={} rig={} banks={} clips={} tracks={} unbound=0",
                c.side,
                c.name,
                c.animation.rig.mesh_joints,
                c.animation.rig.joints.len(),
                c.animation.banks.join(","),
                c.animation.clips.len(),
                tracks
            );
        }
    }
    for row in coverage {
        println!("{row}");
    }
    if let Some(name) = seat_clip {
        assert!(seated_classes > 0, "no opening class binds {name}");
    }
}

#[test]
fn published_clocks_interpolate_independently_of_draw_order() {
    use bfe_content_native::animation2::{
        player::{Arena, Player},
        state::{State, Tables},
        Class,
    };
    let id = zero_hash::crc_hex("umber_mosaic_stand_idle_emote_full");
    let joint = zero_hash::crc_hex("tower");
    let actor=build_actor(&json::parse(r#"{"bones":[{"name":"tower","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#).unwrap(),&[]).unwrap();
    let side=json::parse(&json!({"fps":15,"packages":{zero_hash::fnv1a_hex("beacon"):{"banks":["umber"]}},"banks":{"umber":{"clips":[{"crc":id,"flags":0,"offset":0,"frames":3,"tracks":[joint]}]}}}).to_string()).unwrap();
    let bytes: Vec<_> = [
        0f32, 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0., 4., 0., 0., 0., 0., 1., 0., 8., 0.,
    ]
    .into_iter()
    .flat_map(f32::to_le_bytes)
    .collect();
    let archive = Archive::new(&side, &bytes).unwrap();
    let def = json::parse(r#"{"weapons":[{"AnimationBank":"mosaic"}]}"#).unwrap();
    let anim = Character::bind(
        "beacon",
        &def,
        &["umber".into()],
        &actor,
        &archive,
        &archive,
    )
    .unwrap();
    let tables = Tables::new(
        &anim,
        &def,
        &bfe_content::Value::Null,
        &bfe_content::Value::Null,
    )
    .unwrap();
    let c = Class {
        side: String::new(),
        name: "beacon".into(),
        model: String::new(),
        animation: anim,
        tables,
    };
    let mut player = Player::default();
    let mut arena = Arena::new(1, 1).unwrap();
    let mut pose = arena.slot(0, 1);
    player.publish(&c, State::default(), &mut pose);
    player.publish(
        &c,
        State {
            tick: 1,
            position: [3., 0., 0.],
            ..State::default()
        },
        &mut pose,
    );
    for rate in [60., 144., 500., 144.] {
        let a = 60. / rate;
        player.place_at(&c, a, false, &mut pose);
        assert!((pose.world[0].elements[12] - 3. * a).abs() < 1e-12);
        assert!((pose.world[0].elements[13] - a).abs() < 1e-10);
    }
    let near_pi = std::f64::consts::PI - 0.02;
    player.reset();
    player.publish(
        &c,
        State {
            tick: 20,
            yaw: near_pi,
            ..State::default()
        },
        &mut pose,
    );
    player.publish(
        &c,
        State {
            tick: 21,
            yaw: -near_pi,
            ..State::default()
        },
        &mut pose,
    );
    let root = player.place_at(&c, 20.5, false, &mut pose);
    assert!((root.elements[0] + 1.).abs() < 1e-12);
    assert!(root.elements[8].abs() < 1e-12);
    let before = bfe_test_alloc::thread_allocations();
    for tick in 22..622 {
        player.publish(
            &c,
            State {
                tick,
                ..Default::default()
            },
            &mut pose,
        );
        for phase in [0., 0.12, 0.5, 0.96, 1.] {
            std::hint::black_box(player.place_at(
                &c,
                f64::from(tick - 1) + phase,
                tick % 4 == 0,
                &mut pose,
            ));
        }
    }
    let count = bfe_test_alloc::thread_allocations().wrapping_sub(before);
    assert_eq!(count, 0);
}

#[test]
fn split_clips_keep_stationary_upper_channels_off_moving_lower_joints() {
    let identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
    let mesh=json::parse(&json!({"bones":[{"name":"wheel","parent":-1,"local":identity},{"name":"hook","parent":0,"local":identity}],"parts":[]}).to_string()).unwrap();
    let actor = build_actor(&mesh, &[]).unwrap();
    let tracks = ["wheel", "hook"].map(zero_hash::crc_hex);
    let meta = json::parse(
        &json!({"fps":2,"banks":{"umber":{"clips":[
          {"crc":zero_hash::crc_hex("roll"),"offset":0,"frames":2,"flags":0,"tracks":tracks},
          {"crc":zero_hash::crc_hex("lift"),"offset":28,"frames":2,"flags":0,"tracks":tracks}
        ]}}})
        .to_string(),
    )
    .unwrap();
    let bytes: Vec<_> = [0f32, 2., 0., 0., 0., 0., 0., 3.]
        .into_iter()
        .flat_map(|v| [0., 0., 0., 1., 0., v, 0.])
        .flat_map(f32::to_le_bytes)
        .collect();
    let archive = Archive::new(&meta, &bytes).unwrap();
    let c = Character::bind(
        "cart",
        &bfe_content::Value::Null,
        &["umber".into()],
        &actor,
        &archive,
        &archive,
    )
    .unwrap();
    let lower = &c.clips[c.clip("umber", zero_hash::crc("roll")).unwrap()];
    let upper = &c.clips[c.clip("umber", zero_hash::crc("lift")).unwrap()];
    let mut pose = [Local::default(); 2];
    lower.apply(&c.rig, 0.5, false, Mask::All, &mut pose);
    upper.apply(&c.rig, 0.5, false, Mask::Over(lower), &mut pose);
    assert_eq!(upper.applied_tracks(Mask::Over(lower)), 1);
    assert_eq!([pose[0].position.y, pose[1].position.y], [2., 3.]);
}

#[test]
fn pitch_uses_the_weapon_and_head_branch_and_a_hard_touchdown_selects_its_clip() {
    use bfe_content_native::animation2::{
        player::{Arena, Player},
        state::{Air, State, Tables},
        Class,
    };
    let bone = |name: &str, parent: i32, z: i32| json!({"name":name,"parent":parent,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,z,1]});
    let mesh=json::parse(&json!({"attach":"grip","bones":[bone("base",-1,0),bone("chest",0,0),bone("bone_head",1,0),bone("grip",1,1),bone("foot",0,1)],"parts":[]}).to_string()).unwrap();
    let actor = build_actor(&mesh, &[]).unwrap();
    let names = ["amber_test_landsoft_full", "amber_test_landhard_full"];
    let clips=names.map(|n|json!({"crc":zero_hash::crc_hex(n),"flags":0,"frames":1,"offset":0,"tracks":[zero_hash::crc_hex("base")]}));
    let meta =
        json::parse(&json!({"fps":30,"banks":{"amber":{"clips":clips}}}).to_string()).unwrap();
    let data: Vec<_> = [0f32, 0., 0., 1., 0., 0., 0.]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let archive = Archive::new(&meta, &data).unwrap();
    let def = json::parse(r#"{"weapons":[{"AnimationBank":"test"}]}"#).unwrap();
    let anim = Character::bind(
        "traveler",
        &def,
        &["amber".into()],
        &actor,
        &archive,
        &archive,
    )
    .unwrap();
    let tables = Tables::new(
        &anim,
        &def,
        &bfe_content::Value::Null,
        &bfe_content::Value::Null,
    )
    .unwrap();
    let c = Class {
        animation: anim,
        tables,
        name: "traveler".into(),
        side: String::new(),
        model: String::new(),
    };
    for (hard, name) in [false, true].into_iter().zip(names) {
        let state = State {
            air: Air::Land,
            hard_landing: hard,
            ..State::default()
        };
        assert_eq!(
            c.tables.sample(&c.animation, &state, 0.).motion.base,
            c.animation.named_clip(name)
        );
    }
    let mut p = Player::default();
    let mut arena = Arena::new(1, 5).unwrap();
    let mut pose = arena.slot(0, 5);
    p.publish(
        &c,
        State {
            pitch: 0.5,
            ..State::default()
        },
        &mut pose,
    );
    p.place_at(&c, 0., false, &mut pose);
    assert!((pose.world[3].elements[13] - 0.5f64.sin()).abs() < 1e-9);
    assert_eq!(pose.world[4].elements[13], 0.);
}

#[test]
fn switching_back_to_a_gun_keeps_its_stance_through_a_jump() {
    use bfe_content_native::animation2::state::{Air, State, Tables};
    let mesh = json::parse(
        r#"{"bones":[{"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#,
    )
    .unwrap();
    let actor = build_actor(&mesh, &[]).unwrap();
    let clips = |stance: &str| {
        ["stand_idle", "stand_runforward", "jump", "fall", "landsoft"].map(|form| {
            json!({
                "crc": zero_hash::crc_hex(&format!("woven_{stance}_{form}")),
                "tracks": [zero_hash::crc_hex("root")], "flags": 1, "frames": 2, "offset": 0
            })
        })
    };
    let meta = json::parse(
        &json!({"fps": 10, "banks": {
            "woven_0": {"clips": clips("rifle")},
            "woven_sabre_1": {"clips": clips("sabre")}
        }})
        .to_string(),
    )
    .unwrap();
    let samples = [0f32, 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0., 0., 0.5];
    let bytes: Vec<_> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
    let archive = Archive::new(&meta, &bytes).unwrap();
    let def = json::parse(r#"{"weapons":[
        {"AnimationBank":"rifle"},
        {"comboBindings":[{"bank":"woven_sabre","mode":"melee","combo":"orbit"}]}
    ]}"#).unwrap();
    let banks = ["woven_0".into(), "woven_sabre_1".into()];
    let c = Character::bind("spinner", &def, &banks, &actor, &archive, &archive).unwrap();
    let machines = json::parse(r#"{"orbit":{"states":[]}}"#).unwrap();
    let tables = Tables::new(&c, &def, &bfe_content::Value::Null, &machines).unwrap();
    for (weapon, air, speed, expected) in [
        (0, Air::Ground, 0., "woven_rifle_stand_idle"),
        (1, Air::Ground, 6., "woven_sabre_stand_runforward"),
        (1, Air::Jump, 6., "woven_sabre_jump"),
        (0, Air::Ground, 6., "woven_rifle_stand_runforward"),
        (0, Air::Jump, 6., "woven_rifle_jump"),
        (0, Air::Fall, 6., "woven_rifle_fall"),
        (0, Air::Land, 6., "woven_rifle_landsoft"),
        (0, Air::Ground, 6., "woven_rifle_stand_runforward"),
    ] {
        let s = State { weapon, air, velocity: [0., 0., speed], ..Default::default() };
        let motion = tables.sample(&c, &s, 0.).motion;
        assert_eq!(motion.base.unwrap(), c.named_clip(expected).unwrap(), "{expected}");
    }
}

#[test]
fn impact_and_evasion_use_the_equipped_stance() {
    use bfe_content_native::animation2::state::{Action, Direction, State, Tables};
    let mesh=json::parse(r#"{"bones":[{"name":"hinge","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],"parts":[]}"#).unwrap();
    let actor = build_actor(&mesh, &[]).unwrap();
    let mut clips = Vec::new();
    let mut data = Vec::new();
    for (name, frames) in [
        ("woven_weft_stand_death_backward", 3),
        ("woven_weft_stand_death_forward", 4),
        ("woven_weft_stand_deadhero", 2),
        ("woven_weft_stand_hitfront", 2),
        ("woven_weft_stand_hitleft", 1),
        ("woven_weft_thrown_flyingleft", 2),
        ("woven_tool_diveforward", 6),
        ("woven_rifle_diveforward", 5),
        ("woven_rifle_stand_hitright", 8),
        ("woven_rifle_stand_death_backward", 3),
        ("woven_sabr_stand_idle", 2),
    ] {
        clips.push(json!({"crc":zero_hash::crc_hex(name),"tracks":[zero_hash::crc_hex("hinge")],"flags":0,"frames":frames,"offset":data.len()}));
        for i in 0..frames {
            data.extend([0f32, 0., 0., 1., 0., 0., i as f32]);
        }
    }
    let meta =
        json::parse(&json!({"fps":9,"banks":{"woven":{"clips":clips}}}).to_string()).unwrap();
    let bytes: Vec<_> = data.into_iter().flat_map(f32::to_le_bytes).collect();
    let archive = Archive::new(&meta, &bytes).unwrap();
    let def = json::parse(r#"{"weapons":[{"AnimationBank":"weft"},{"comboBindings":[{"bank":"woven_sabr","mode":"melee","combo":"orbit"}]},{}]}"#).unwrap();
    let c = Character::bind(
        "spinner",
        &def,
        &["woven".into()],
        &actor,
        &archive,
        &archive,
    )
    .unwrap();
    let machines = json::parse(r#"{"orbit":{"states":[]}}"#).unwrap();
    let table = Tables::new(&c, &def, &bfe_content::Value::Null, &machines).unwrap();
    let sample = |weapon, action, impact, roll| {
        table.sample(
            &c,
            &State {
                weapon,
                action,
                impact,
                roll,
                ..Default::default()
            },
            0.,
        )
    };
    for (incoming, ending) in [
        (Direction::Forward, "backward"),
        (Direction::Backward, "forward"),
    ] {
        assert_eq!(
            sample(0, Action::Death, Some(incoming), None)
                .action
                .unwrap()
                .base,
            c.named_clip(&format!("woven_weft_stand_death_{ending}"))
        );
    }
    // A shared bank can contain a defeat pose even for a regular soldier.
    // Missing lateral deaths fall back to a fall, never that pose.
    let hero = json::parse(r#"{"FleeLikeAHero":1,"weapons":[{"AnimationBank":"weft"}]}"#).unwrap();
    let hero_table = Tables::new(&c, &hero, &bfe_content::Value::Null, &machines).unwrap();
    for impact in [None, Some(Direction::Left), Some(Direction::Right)] {
        assert_eq!(
            sample(0, Action::Death, impact, None).action.unwrap().base,
            c.named_clip("woven_weft_stand_death_backward")
        );
        let mut state = State { action: Action::Death, impact, ..Default::default() };
        assert_eq!(
            hero_table.sample(&c, &state, 0.).action.unwrap().base,
            c.named_clip("woven_weft_stand_death_backward")
        );
        state.awarded_hero = true;
        assert_eq!(
            hero_table.sample(&c, &state, 0.).action.unwrap().base,
            c.named_clip("woven_weft_stand_deadhero")
        );
        assert_eq!(
            table.sample(&c, &state, 0.).action.unwrap().base,
            c.named_clip("woven_weft_stand_death_backward")
        );
    }
    assert!(sample(0, Action::Hit, Some(Direction::Forward), None)
        .overlay
        .is_some());
    assert!(sample(0, Action::Hit, Some(Direction::Left), None)
        .overlay
        .is_none());
    for slot in [1, 2] {
        assert_eq!(
            sample(slot, Action::Death, None, None).action.unwrap().base,
            c.named_clip("woven_rifle_stand_death_backward")
        );
        assert_eq!(
            sample(slot, Action::None, None, Some(Direction::Left))
                .motion
                .base,
            c.named_clip("woven_tool_diveforward")
        );
        assert_eq!(
            sample(slot, Action::Hit, Some(Direction::Right), None)
                .overlay
                .unwrap()
                .0
                .base,
            c.named_clip("woven_rifle_stand_hitright")
        );
    }
}

#[test]
fn excessive_joint_counts_fail_before_binding_or_pose_allocation() {
    use bfe_content_native::animation2::{player::Arena, MAX_JOINTS};
    let actor = build_actor(&json::parse(r#"{"bones":[],"parts":[]}"#).unwrap(), &[]).unwrap();
    for count in [MAX_JOINTS, 80_000] {
        let joints: Vec<_> = (1..=count)
            .rev()
            .map(|i| {
                json!({
                    "boneCrc":format!("{i:08x}"),"parentCrc":format!("{:08x}",i-1),
                    "position":[0,1,0],"rotation":[0,0,0,1]
                })
            })
            .collect();
        let meta = json::parse(
            &json!({"fps":8,"banks":{"loom":{"clips":[]}},"skeletons":{"loom":{"joints":joints}}})
                .to_string(),
        )
        .unwrap();
        let archive = Archive::new(&meta, &[]).unwrap();
        let t = std::time::Instant::now();
        let result = Character::bind(
            "lantern",
            &bfe_content::Value::Null,
            &["loom".into()],
            &actor,
            &archive,
            &archive,
        );
        if count == MAX_JOINTS {
            let rig = result.unwrap().rig;
            assert!(rig.order.into_iter().eq((0..MAX_JOINTS).rev()));
        } else {
            let error = result.err().unwrap();
            assert!(error.contains("80000 joints"));
            println!("{error}, rejected in {:?}", t.elapsed());
        }
    }
    assert!(Arena::new(1024, 80_000).is_err());
    assert!(Arena::new(1, MAX_JOINTS).is_ok());
}

mod body_links {
    use super::*;
    use bfe_content::actor::Actor;
    use bfe_content_native::animation2::{
        player::{Arena, Player},
        state::{Action, State, Tables, TumblePhase, TumblePose},
        Class,
    };
    use serde_json::Value;
    use three::Matrix4;

    fn bone(name: &str, parent: i32, x: f64, y: f64) -> Value {
        json!({"name":name, "parent":parent, "local":[1,0,0,0,0,1,0,0,0,0,1,0,x,y,0,1]})
    }

    fn body() -> Vec<Value> {
        vec![
            bone("DummyRoot", -1, 0., 0.),
            bone("bone_b_spine", 0, 0., 1.25),
            bone("bone_ribcage", 1, 0., 0.25),
            bone("bone_r_upperarm", 2, 0.5, 0.),
            bone("bone_r_hand", 3, 0.5, 0.),
            bone("hp_weapons", 4, 0.125, 0.),
            bone("bone_pelvis", 0, 0., 1.),
            bone("bone_l_thigh", 6, -0.125, -0.5),
            bone("bone_r_thigh", 6, 0.125, -0.5),
            bone("bone_head", 2, 0., 0.5),
            bone("bone_l_upperarm", 2, -0.5, 0.),
            bone("bone_l_hand", 10, -0.5, 0.),
        ]
    }

    fn fixture(bones: Vec<Value>, full: bool) -> Result<(Actor, Class), String> {
        let mesh = json!({"attach":"hp_weapons","bones":bones,"parts":[]});
        let actor = build_actor(&json::parse(&mesh.to_string()).unwrap(), &[])?;
        let joint = |name, parent, x: f64, y: f64| json!({
            "boneCrc":zero_hash::crc_hex(name), "parentCrc":zero_hash::crc_hex(parent),
            "position":[x,y,0], "rotation":[0,0,0,1]
        });
        let mut joints = vec![
            joint("bone_r_upperarm", "bone_r_clavicle", 1., 0.),
            joint("bone_l_upperarm", "bone_l_clavicle", -1., 0.),
            joint("bone_l_clavicle", "bone_ribcage", -0.25, 0.),
            joint("bone_r_clavicle", "bone_ribcage", 0.25, 0.),
            joint("bone_neck", "bone_ribcage", 0., 0.25),
            joint("bone_a_spine", "bone_root", 0., 0.125),
            joint("bone_l_thigh", "bone_pelvis", -0.125, -0.5),
            joint("bone_r_thigh", "bone_pelvis", 0.125, -0.5),
            joint("bone_pelvis", "bone_root", 0., 0.),
            joint("bone_root", "DummyRoot", 0., 1.),
        ];
        if full {
            joints.push(joint("bone_b_spine", "bone_a_spine", 0., 0.25));
            joints.push(joint("bone_head", "bone_neck", 0., 0.125));
        }
        let mut clips = Vec::new();
        let mut keys = Vec::new();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let turn = [0., 0., q, q, 0., 0., 0.];
        let mut add = |name, tracks: &[(&str, [f32; 7])]| {
            clips.push(json!({
                "crc":zero_hash::crc_hex(name), "frames":2, "offset":keys.len(), "flags":0,
                "tracks":tracks.iter().map(|(t,_)|zero_hash::crc_hex(t)).collect::<Vec<_>>()
            }));
            for (_, key) in tracks {
                keys.extend(*key);
                keys.extend(*key);
            }
        };
        add("rest", &[]);
        add("root", &[("bone_root", [0., 0., 0., 1., 0.25, 1., 0.])]);
        add("hips", &[("bone_pelvis", turn)]);
        add("shoulders", &[("bone_l_clavicle", turn), ("bone_r_clavicle", turn)]);
        add("swing", &[("bone_r_upperarm", turn)]);
        add("reed_test_standalert_runforward_full", &[("bone_l_thigh", turn)]);
        for action in ["reed_test_stand_shoot_full", "reed_test_stand_reload_full"] {
            add(action, &[
                ("bone_l_thigh", [0., 0., 0., 1., 0., 0., 0.]),
                (if full { "bone_a_spine" } else { "bone_b_spine" }, turn),
            ]);
        }
        let meta = json!({
            "fps":2, "banks":{"reed":{"clips":clips}},
            "packages":{zero_hash::fnv1a_hex("guard"):{"skeletons":["reduced"]}},
            "skeletons":{"full":{"joints":joints}, "reduced":{"joints":[
                joint("bone_r_upperarm", "bone_ribcage", 0.5, 0.),
                joint("bone_pelvis", "DummyRoot", 0., 1.)
            ]}}
        });
        let meta = json::parse(&meta.to_string()).unwrap();
        let bytes: Vec<_> = keys.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes)?;
        let def = json::parse(r#"{"SkeletonName":"FULL","weapons":[{"AnimationBank":"test"}]}"#).unwrap();
        let animation = Character::bind("guard", &def, &["reed".into()], &actor, &archive, &archive)?;
        let tables = Tables::new(&animation, &def, &bfe_content::Value::Null, &bfe_content::Value::Null)?;
        Ok((actor, Class {
            side: String::new(), name: "guard".into(), model: String::new(), animation, tables,
        }))
    }

    fn frame(class: &Class, state: State) -> (Vec<Matrix4>, Vec<f32>) {
        let n = class.animation.rig.joints.len();
        let mut arena = Arena::new(1, n).unwrap();
        let mut pose = arena.slot(0, n);
        let mut player = Player::default();
        player.publish(class, state, &mut pose);
        player.place_at(class, state.tick.into(), false, &mut pose);
        (pose.world.to_vec(), pose.palette.to_vec())
    }

    fn clip(class: &Class, name: &str) -> State {
        State { seat_clip: Some(class.animation.named_clip(name).unwrap()), ..State::default() }
    }

    fn check_bind(actor: &Actor, class: &Class) {
        let (worlds, palette) = frame(class, clip(class, "rest"));
        let rig = &class.animation.rig;
        assert_eq!(rig.mesh_joints, actor.bones.len());
        for (i, bone) in actor.bones.iter().enumerate() {
            assert_eq!(rig.joint(&bone.name), Some(i));
            assert_eq!(rig.joints[i].inverse.elements, bone.inverse.elements);
            for (a, b) in worlds[i].elements.iter().zip(bone.world.elements) {
                assert!((a - b).abs() < 1e-10, "{}", bone.name);
            }
            for (a, b) in palette[i * 16..].iter().zip(Matrix4::default().elements) {
                assert!((f64::from(*a) - b).abs() < 1e-6, "{}", bone.name);
            }
        }
    }

    #[test]
    fn a_thigh_attached_above_the_pelvis_follows_the_same_motion_as_a_complete_rig() {
        let (_, reference) = fixture(body(), true).unwrap();
        let mut bones = body();
        // Same rest pose, but the mesh hangs one thigh directly from the root.
        bones[8] = bone("bone_r_thigh", 0, 0.125, 0.5);
        let (actor, class) = fixture(bones, true).unwrap();
        check_bind(&actor, &class);
        for name in ["root", "hips"] {
            let (world, palette) = frame(&class, clip(&class, name));
            let (expected, skin) = frame(&reference, clip(&reference, name));
            assert_eq!(world[8], expected[8]);
            assert_eq!(palette, skin);
        }
    }

    // The mesh parents of a body whose skeleton files declare `links`, one file each.
    fn sibling_parents(bones: Vec<Value>, links: &[(&str, &str)]) -> Result<Vec<Option<usize>>, String> {
        let mesh = json!({"bones":bones, "parts":[]});
        let actor = build_actor(&json::parse(&mesh.to_string()).unwrap(), &[])?;
        let names: Vec<_> = (0..links.len()).map(|i| format!("part{i}")).collect();
        let files: serde_json::Map<_, _> = names.iter().zip(links).map(|(name, (joint, parent))| {
            (name.clone(), json!({"joints":[{
                "boneCrc":zero_hash::crc_hex(joint), "parentCrc":zero_hash::crc_hex(parent),
                "position":[0,0,0], "rotation":[0,0,0,1]
            }]}))
        }).collect();
        let meta = json!({"fps":30, "skeletons":files,
            "packages":{zero_hash::fnv1a_hex("guard"):{"skeletons":names}}});
        let meta = json::parse(&meta.to_string()).unwrap();
        let archive = Archive::new(&meta, &[])?;
        let body = Character::bind("guard", &bfe_content::Value::Null, &[], &actor, &archive, &archive)?;
        Ok(body.rig.joints.iter().map(|j| j.parent).collect())
    }

    #[test]
    fn siblings_that_cannot_be_linked_keep_their_mesh_parents() {
        let body = || vec![
            bone("DummyRoot", -1, 0., 0.),
            bone("bone_pelvis", 0, 0., 1.),
            bone("bone_l_thigh", 0, -0.125, 0.5),
            bone("bone_r_thigh", 0, 0.125, 0.5),
            bone("hp_belt", 0, 0., 1.),
        ];
        let kept = vec![None, Some(0), Some(0), Some(0), Some(0)];
        let link = ("bone_r_thigh", "bone_pelvis");
        assert_eq!(sibling_parents(body(), &[link]).unwrap()[3], Some(1));
        // Only body joints are linked, never a socket or to one.
        assert_eq!(sibling_parents(body(), &[("hp_belt", "bone_pelvis")]).unwrap(), kept);
        assert_eq!(sibling_parents(body(), &[("bone_pelvis", "hp_belt")]).unwrap(), kept);
        // Files that disagree must not tie the joints in a loop.
        assert_eq!(sibling_parents(body(), &[link, ("bone_pelvis", "bone_r_thigh")]).unwrap(), kept);
        let round = [link, ("bone_pelvis", "bone_l_thigh"), ("bone_l_thigh", "bone_r_thigh")];
        assert_eq!(sibling_parents(body(), &round).unwrap(), kept);
        // A stretched pelvis would shear a turned thigh.
        let mut stretched = body();
        stretched[1]["local"][5] = json!(2);
        stretched[3]["local"] = json!([0.8,0.6,0,0,-0.6,0.8,0,0,0,0,1,0,0.125,0.5,0,1]);
        assert_eq!(sibling_parents(stretched, &[link]).unwrap(), kept);
    }

    #[test]
    fn omitted_pivots_drive_their_mesh_subtrees_and_preserve_bind() {
        let (actor, class) = fixture(body(), true).unwrap();
        check_bind(&actor, &class);
        let rig = &class.animation.rig;
        assert_eq!(rig.joints[1].parent, rig.joint("bone_a_spine"));
        assert_eq!(rig.joints[9].parent, rig.joint("bone_neck"));
        let (shifted, _) = frame(&class, clip(&class, "root"));
        for (i, bone) in actor.bones.iter().enumerate().skip(1) {
            assert_eq!(shifted[i].elements[12], bone.world.elements[12] + 0.25);
        }
        let (raised, _) = frame(&class, clip(&class, "shoulders"));
        assert!((raised[4].elements[13] - 2.25).abs() < 1e-6);
        assert!((raised[11].elements[13] - 0.75).abs() < 1e-6);
        assert_eq!(raised[2].elements, actor.bones[2].world.elements);
        let (rolled, _) = frame(&class, State {
            tumble: Some(TumblePose {
                phase: TumblePhase::Thrown, angle: std::f64::consts::FRAC_PI_2,
                ..TumblePose::default()
            }),
            ..State::default()
        });
        assert!((rolled[9].elements[14] - 1.).abs() < 1e-6);
        assert!((rolled[7].elements[14] + 0.5).abs() < 1e-6);
    }

    #[test]
    fn matching_mesh_keeps_its_locals_and_drives_the_same_palette_as_inserted_pivots() {
        let mut bones = body();
        bones.extend([
            bone("bone_root", 0, 0., 1.),
            bone("bone_a_spine", 12, 0., 0.125),
            bone("bone_neck", 2, 0., 0.25),
            bone("bone_l_clavicle", 2, -0.25, 0.),
            bone("bone_r_clavicle", 2, 0.25, 0.),
        ]);
        bones[1] = bone("bone_b_spine", 13, 0., 0.125);
        bones[3] = bone("bone_r_upperarm", 16, 0.25, 0.);
        bones[6] = bone("bone_pelvis", 12, 0., 0.);
        bones[9] = bone("bone_head", 14, 0., 0.25);
        bones[10] = bone("bone_l_upperarm", 15, -0.25, 0.);
        let (actor, control) = fixture(bones, true).unwrap();
        check_bind(&actor, &control);
        for (bone, joint) in actor.bones.iter().zip(&control.animation.rig.joints) {
            assert_eq!(joint.parent.map_or(-1., |i| i as f64), bone.parent);
            let mut local = Matrix4::default();
            local.compose(&joint.bind.position, &joint.bind.rotation, &joint.scale);
            assert_eq!(local.elements, bone.local);
        }
        let (_, repaired) = fixture(body(), true).unwrap();
        let len = repaired.animation.rig.mesh_joints * 16;
        for name in ["root", "shoulders", "swing"] {
            let (_, expected) = frame(&control, clip(&control, name));
            let (_, actual) = frame(&repaired, clip(&repaired, name));
            assert_eq!(expected[..len], actual[..len]);
        }
    }

    #[test]
    fn running_actions_reach_the_socket_and_preserve_the_stride() {
        for full in [true, false] {
            let (_, class) = fixture(body(), full).unwrap();
            let rig = &class.animation.rig;
            let spine = if full { "bone_a_spine" } else { "bone_b_spine" };
            assert_eq!(rig.torso, rig.joint(spine));
            assert_eq!(rig.aim_share(rig.joint("bone_a_spine").unwrap()), if full { 0.125 } else { 0. });
            assert_eq!(rig.head_aim_share(9), if full { 0.375 } else { 0.625 });
            assert!(rig.upper[5] && rig.upper[9] && rig.upper[11]);
            assert!(!rig.upper[7] && !rig.upper[8]);
            let run = State { velocity: [0., 0., 7.], alert: true, ..State::default() };
            let (gait, _) = frame(&class, run);
            assert!((gait[7].elements[1] - 1.).abs() < 1e-6);
            for action in [Action::Fire, Action::Reload] {
                let (pose, _) = frame(&class, State { action, elapsed: 0.2, ..run });
                assert_eq!(pose[7], gait[7]);
                assert_eq!(pose[8], gait[8]);
                assert!((pose[5].elements[13] - gait[5].elements[13]).abs() > 0.5);
            }
        }
    }

    #[test]
    fn no_split_when_the_real_arm_and_head_only_share_the_lower_body() {
        let mut bones = body();
        bones[3]["parent"] = json!(6);
        let (_, class) = fixture(bones, true).unwrap();
        let rig = &class.animation.rig;
        assert!(rig.torso.is_none() && rig.aim.is_none());
        assert!(!rig.upper.iter().any(|&upper| upper));
    }

    #[test]
    fn rotated_helper_keeps_its_attachment_without_twisting_the_upper_arm() {
        let mut bones = body();
        bones.push(bone("bone_r_clavicle", 2, 0.25, 0.));
        bones[3] = bone("bone_r_upperarm", 12, 0.25, 0.);
        let (reference, control) = fixture(bones.clone(), true).unwrap();
        check_bind(&reference, &control);
        bones.push(bone("root_r_upperarm", 12, 0.125, 0.));
        bones[13]["local"] = json!([0,1,0,0,-1,0,0,0,0,0,1,0,0.125,0,0,1]);
        bones.push(bone("strap", 13, 0.25, 0.));
        bones[3]["parent"] = json!(13);
        bones[3]["local"] = json!([0,-1,0,0,1,0,0,0,0,0,1,0,0,-0.125,0,1]);
        let (actor, class) = fixture(bones, true).unwrap();
        check_bind(&actor, &class);
        let rig = &class.animation.rig;
        assert_eq!(rig.joints[3].parent, Some(12));
        assert_eq!(rig.joints[14].parent, Some(13));
        for name in ["swing", "shoulders"] {
            let (pose, _) = frame(&class, clip(&class, name));
            let (expected, _) = frame(&control, clip(&control, name));
            for (actual, target) in pose[3..=5].iter().zip(&expected[3..=5]) {
                for (a, b) in actual.elements.iter().zip(target.elements) {
                    assert!((a - b).abs() < 1e-10);
                }
            }
        }
    }

    #[test]
    fn ambiguous_joint_names_fail_binding() {
        let mut bones = body();
        bones.push(bone("BONE_HEAD", 2, 0., 0.));
        assert!(fixture(bones, true).err().unwrap().contains("duplicate"));
    }
}
