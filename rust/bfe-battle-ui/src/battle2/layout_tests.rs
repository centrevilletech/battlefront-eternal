use super::*;
use crate::OwnedUiSurface;
use bfe_render::hud_model2::{catalog::Catalog, Layout};

fn radar() -> (Screens, OwnedUiSurface, BattleView<'static>) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[
          {"name":"position","values":[230,170]},
          {"name":"PositionLarge","values":[0.3125,0.5,0,"Viewport"]},
          {"name":"BackdropLarge","values":["BackdropLarge"],"children":[{"name":"MASK","values":["disc"]}]},
          {"name":"NorthLarge","values":["NorthLarge"],"children":[{"name":"position","values":[0,-240]},{"name":"Bitmap","values":["north"]}]},
          {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0.12,0.14,0.62,0.64]}]},
          {"name":"PlayerFOVSmall","values":["PlayerFOVSmall"],"children":[{"name":"Mesh","values":["beam"]}]},
          {"name":"PlayerDirectionSmall","values":["PlayerDirectionSmall"],"children":[{"name":"Mesh","values":["pointer"]},{"name":"alpha","values":[0.23]}]},
          {"name":"NorthSmall","values":["NorthSmall"],"children":[{"name":"position","values":[0,-83]},{"name":"Bitmap","values":["north"]}]}
        ]},{"name":"group","values":["player1spaceassaultgroup"],"children":[
          {"name":"position","values":[170,90]},{"name":"Rect","values":[150,110]}
        ]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    let mut surface = OwnedUiSurface::default();
    for (id, key) in ["paper", "disc", "beam", "pointer", "north", "contact"]
        .iter()
        .enumerate()
    {
        surface.textures.insert((*key).into(), 800 + id as u32);
    }
    let mut view = super::screens_tests::view();
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    (Screens::new(catalog), surface, view)
}

#[test]
fn hero_drain_between_health_corrections_does_not_refresh_the_damage_rim() {
    let (mut screens, mut surface, mut view) = radar();
    surface.textures.insert("scope".into(), 907);
    view.aim.visible = false;
    view.aim.scope = Some("scope");
    // Online the hero can have the trooper role. Acknowledgements advance the
    // battle every tick, health arrives every third tick, and one packet is lost.
    let mut draw = |tick: u32, hit, loss| {
        let correction = match tick / 3 * 3 {
            6 => 3,
            at => at,
        };
        view.tick = tick;
        view.health_tick = Some(correction);
        view.hurt_at = hit;
        let health = &mut view.body.as_mut().unwrap().health;
        health.maximum = 1200.;
        health.value = Sample::steady(1200. - correction as f32 / 6. - loss);
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1920., 1080.], 0.);
        let rim = &surface.batch.draws[1];
        if rim.texture != surface.solid || rim.mask != 0 {
            return 0.;
        }
        surface.batch.tint[(rim.first / 6 + 1) * 16 + 3]
    };
    for tick in 0..=12 {
        assert_eq!(draw(tick, None, 0.), 0., "tick {tick}");
    }
    // A confirmed hit can precede the next correction, even when a kill heals the loss.
    assert_eq!(draw(13, Some(13), 0.), 0.38);
    assert_eq!(draw(32, Some(13), 0.), 0.19);
    assert_eq!(draw(43, Some(13), 0.), 0.);
    assert_eq!(draw(45, None, 1100.), 0.38, "unreported damage at low health");
}

#[test]
fn incoming_hits_hold_one_fading_rim_above_the_scope_and_below_instruments() {
    let (mut screens, mut surface, mut view) = radar();
    surface.textures.insert("scope".into(), 907);
    view.aim.visible = false;
    view.aim.scope = Some("scope");
    // The health samples are unchanged. A received hit suffices even at the
    // first draw, and another refreshes it regardless of the reticle setting.
    let mut draw = |tick, at, enhanced| {
        view.tick = tick;
        view.hurt_at = Some(at);
        screens.reticle.enhanced = enhanced;
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1920., 1080.], 0.);
        let batch = &surface.batch;
        assert_eq!(batch.draws[0].texture, 907);
        let rim = &batch.draws[1];
        if rim.texture != surface.solid || rim.mask != 0 {
            return 0.;
        }
        assert_eq!(rim.count, 5 * 6, "one faint wash and four adjoining edges");
        let first = rim.first / 6;
        assert!(batch.tint[first * 16 + 3] <= 0.08);
        assert_eq!(plane_corner(&surface, first + 1, 0), [0., 0.]);
        assert_eq!(plane_corner(&surface, first + 1, 2), [1024., 0.]);
        for q in first + 1..first + 5 {
            assert_eq!(batch.tint[q * 16 + 7], 0., "clear towards the aim");
        }
        assert!(first + 4 < quad(&surface, 802));
        batch.tint[(first + 1) * 16 + 3]
    };
    assert_eq!(draw(10, 10, false), 0.38);
    assert_eq!(draw(17, 10, false), 0.38);
    assert_eq!(draw(18, 18, true), 0.38);
    assert_eq!(draw(25, 18, true), 0.38);
    assert_eq!(draw(37, 18, true), 0.19);
    assert_eq!(draw(48, 18, true), 0.);
}

#[test]
fn neutral_fighter_icons_stay_grey_on_the_radar_and_chart() {
    let (mut screens, mut surface, base) = radar();
    let contacts = [Contact {
        yaw: Some(Sample::steady(0.)), post_number: None, subject: Subject::default(),
        post_attacker: None,
        team: 0, map: [Sample::steady(0.51); 2], icon: "contact", icon_scale: 1.,
    }];
    let view = BattleView { contacts: &contacts, ..base };
    for _ in 0..2 {
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let start = quad(&surface, 805) * 16;
        assert_eq!(&surface.batch.tint[start..start + 3], &[192. / 255.; 3]);
        screens.toggle_map();
    }
}

#[test]
fn radar_preserves_class_icon_size_with_bounded_fallbacks() {
    let (mut screens, mut surface, base) = radar();
    for (icon_scale, width) in [(1.5, 15.), (0., 10.), (f32::NAN, 10.), (500., 40.)] {
        let contacts = [Contact {
            yaw: None,
            post_number: None, subject: Subject::default(), team: base.team,
            post_attacker: None,
            map: [Sample::steady(0.51); 2], icon: "contact", icon_scale,
        }];
        let view = BattleView { contacts: &contacts, ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let q = quad(&surface, 805);
        let actual = (plane_corner(&surface, q, 3)[0] - plane_corner(&surface, q, 0)[0]).abs();
        assert!((actual - width).abs() < 0.001, "{icon_scale} produced {actual}");
    }
}

#[test]
fn the_contact_limit_applies_inside_the_visible_circle() {
    let (mut screens, mut surface, base) = radar();
    let near = Contact {
        yaw: None,
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: 12,
        map: [Sample::steady(0.51); 2],
        icon: "contact",
    };
    let far = Contact {
        map: [Sample::steady(0.9); 2],
        ..near
    };
    for (a, b) in [(far, near), (near, far)] {
        let contacts = [vec![a; 150], vec![b; 150]].concat();
        let view = BattleView {
            contacts: &contacts,
            ..base
        };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let count: usize = surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == 805)
            .map(|d| d.count / 6)
            .sum();
        assert_eq!(count, 128);
    }
}

fn quad(surface: &OwnedUiSurface, texture: u32) -> usize {
    surface
        .batch
        .draws
        .iter()
        .find(|d| d.texture == texture)
        .unwrap_or_else(|| panic!("missing texture {texture}"))
        .first
        / 6
}

fn plane_corner(surface: &OwnedUiSurface, q: usize, corner: usize) -> [f32; 2] {
    let i = (q * 4 + corner) * 3;
    [
        512. + surface.batch.position[i],
        384. - surface.batch.position[i + 1],
    ]
}

fn contact_forward(surface: &OwnedUiSurface) -> [f32; 2] {
    let q = quad(surface, 805);
    let top = plane_corner(surface, q, 0);
    let bottom = plane_corner(surface, q, 1);
    std::array::from_fn(|i| (top[i] - bottom[i]) / 10.)
}

#[test]
fn the_map_contacts_and_north_turn_under_the_upright_cone() {
    use std::f32::consts::{FRAC_PI_2, PI};
    let (mut screens, mut surface, mut view) = radar();
    let contact = Contact {
        yaw: Some(Sample::steady(FRAC_PI_2)),
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: 12,
        map: [0.625, 0.5].map(Sample::steady),
        icon: "contact",
    };
    view.contacts = std::slice::from_ref(&contact);
    let mut cone = None;
    // The contact lies east (+X) of the viewer, half way to the disc's rim.
    // Engine yaw has forward (sin yaw, cos yaw): PI faces north (-Z), +PI/2
    // faces east (+X), 0 faces south (+Z), and -PI/2 faces west (-X).
    let half = (0.25 * super::playing::MAP_ACROSS) as f32;
    for (yaw, dot, north) in [
        (
            Sample {
                previous: PI - 0.1,
                current: -PI + 0.1,
            },
            [230. + half, 170.],
            [230., 87.],
        ),
        (Sample::steady(FRAC_PI_2), [230., 170. - half], [147., 170.]),
        (Sample::steady(0.), [230. - half, 170.], [230., 253.]),
        (Sample::steady(-FRAC_PI_2), [230., 170. + half], [313., 170.]),
    ] {
        view.body.as_mut().unwrap().yaw = yaw;
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.5);
        let beam = quad(&surface, 802);
        let geometry = [
            plane_corner(&surface, beam, 0),
            plane_corner(&surface, beam, 3),
        ];
        assert_eq!(cone.get_or_insert(geometry), &geometry);
        assert_eq!(&surface.batch.tint[beam * 16..beam * 16 + 4], &[1.; 4]);
        let direction = quad(&surface, 803);
        assert!((surface.batch.tint[direction * 16 + 3] - 0.23).abs() < 1e-5);
        // The contact faces east, so its arrow points directly away from us.
        let forward = contact_forward(&surface);
        assert!((forward[0] - (dot[0] - 230.) / half).abs() < 0.001);
        assert!((forward[1] - (dot[1] - 170.) / half).abs() < 0.001);
        for (texture, xy) in [(805, dot), (804, north)] {
            let q = quad(&surface, texture);
            let a = plane_corner(&surface, q, 0);
            let b = plane_corner(&surface, q, 3);
            for axis in 0..2 {
                assert!(
                    ((a[axis] + b[axis]) / 2. - xy[axis]).abs() < 0.02,
                    "texture {texture}"
                );
            }
        }
        let map = quad(&surface, 800);
        // Locate the east contact by its published coordinates in the textured quad.
        let uv = &surface.batch.uv[map * 8..map * 8 + 8];
        let corners = [0, 1, 2].map(|i| plane_corner(&surface, map, i));
        let du = [uv[4] - uv[0], uv[5] - uv[1]];
        let dv = [uv[2] - uv[0], uv[3] - uv[1]];
        let delta = [0.625 - uv[0], 0.5 - uv[1]];
        let det = du[0] * dv[1] - du[1] * dv[0];
        let u = (delta[0] * dv[1] - delta[1] * dv[0]) / det;
        let v = (du[0] * delta[1] - du[1] * delta[0]) / det;
        for axis in 0..2 {
            let pos = corners[0][axis]
                + u * (corners[2][axis] - corners[0][axis])
                + v * (corners[1][axis] - corners[0][axis]);
            assert!((pos - dot[axis]).abs() < 0.02, "map/contact registration");
        }
    }
    view.body.as_mut().unwrap().map = [0.01, 0.03].map(Sample::steady);
    view.body.as_mut().unwrap().yaw = Sample::steady(0.71);
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let map = quad(&surface, 800);
    for corner in 0..4 {
        let xy = plane_corner(&surface, map, corner);
        for (axis, center) in [230., 170.].iter().enumerate() {
            let i = map * 8 + corner * 2 + axis;
            assert!((0.0..=1.).contains(&surface.batch.uv[i]));
            let diameter = super::playing::MAP_ACROSS as f32;
            assert!((surface.batch.mask_uv[i] - (0.5 + (xy[axis] - center) / diameter)).abs() < 1e-4);
        }
    }
}

#[test]
fn moving_ally_turns_through_north_on_the_radar_and_chart() {
    use std::f32::consts::{FRAC_1_SQRT_2 as D, FRAC_PI_2, FRAC_PI_4};
    let (mut screens, mut surface, mut view) = radar();
    view.body.as_mut().unwrap().yaw = Sample::steady(FRAC_PI_2);
    let contact = Contact {
        yaw: Some(Sample { previous: 3. * FRAC_PI_4, current: -3. * FRAC_PI_4 }),
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: view.team,
        map: [Sample { previous: 0.5, current: 0.6 }, Sample::steady(0.5)],
        icon: "contact",
    };
    view.contacts = std::slice::from_ref(&contact);
    for (fraction, expected) in [(0., [-D, -D]), (0.5, [-1., 0.]), (1., [-D, D])] {
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], fraction);
        let [x, y] = contact_forward(&surface);
        assert!((x - expected[0]).abs() < 0.001 && (y - expected[1]).abs() < 0.001);
        let q = quad(&surface, 805);
        let center = (plane_corner(&surface, q, 0)[1] + plane_corner(&surface, q, 3)[1]) / 2.;
        let distance = fraction * 0.2 * super::playing::MAP_ACROSS as f32;
        assert!((center - (170. - distance)).abs() < 0.001);
    }
    screens.toggle_map();
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 1.);
    let [x, y] = contact_forward(&surface);
    assert!((x + D).abs() < 0.001 && (y + D).abs() < 0.001);
}

#[test]
fn the_cone_stays_inside_the_radar_and_contacts_keep_their_color() {
    let (mut screens, mut surface, base) = radar();
    let contacts = [Contact {
        yaw: None,
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: 12,
        map: [Sample::steady(0.51); 2],
        icon: "contact",
    }];
    let view = BattleView {
        contacts: &contacts,
        ..base
    };
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let contact = quad(&surface, 805);
    for mesh in [802, 803] {
        let draw = surface
            .batch
            .draws
            .iter()
            .find(|draw| draw.texture == mesh)
            .unwrap();
        assert_eq!(draw.mask, 801, "field of view must be clipped to the chart");
        assert!(
            draw.first / 6 < contact,
            "mesh must not darken a contact's team tint"
        );
    }
}

#[test]
fn projected_reticle_moves_with_aim_colors_by_relation_and_shows_hit_and_scope() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"group","values":["player1reticule"],"children":[
                {"name":"position","values":[0.5,0.5,0.0,"Viewport"]},
                {"name":"Scale","values":[0.75,0.75,0.75]},
                {"name":"Model3D","values":["player1reticule_shape"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.44]}
                ]},
                {"name":"Model3D","values":["player1reticule_outline"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule_outline"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.40]},
                    {"name":"color","values":[0.0,0.0,0.0]}
                ]},
                {"name":"Model3D","values":["player1reticule_hit"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule_hit"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.82]},
                    {"name":"color","values":[20.0,110.0,230.0]},
                    {"name":"FadeHoldTime","values":[0.25]}
                ]},
                {"name":"Model3D","values":["player1reticule_criticalhit"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule_criticalhit"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.88]},
                    {"name":"color","values":[20.0,110.0,230.0]},
                    {"name":"FadeHoldTime","values":[0.45]},
                    {"name":"FadeSustainTime","values":[0.35]},
                    {"name":"fadeouttime","values":[0.05]}
                ]},
                {"name":"BarSegmented","values":["clipring"],"children":[
                    {"name":"AngleStart","values":[-120.0]},
                    {"name":"AngleEnd","values":[120.0]},
                    {"name":"NumSegments","values":[4.0]},
                    {"name":"EventValue","values":["player1.weapon1.totalClipFraction"]},
                    {"name":"Rect","values":[80.0,80.0,"Center","Center"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["clipseg"]},
                        {"name":"BitmapRect","values":[8.0,8.0,"Center","Center"]}
                    ]}
                ]}
            ]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    catalog.meshes.extend([
        ("hud_main_reticule".into(), "mesh.ret".into()),
        ("hud_main_reticule_outline".into(), "mesh.out".into()),
        ("hud_main_reticule_bullseye".into(), "mesh.dot".into()),
        ("hud_main_reticule_hit".into(), "mesh.hit".into()),
        ("hud_main_reticule_criticalhit".into(), "mesh.crit".into()),
    ]);
    for key in ["mesh.ret", "mesh.out", "mesh.hit", "mesh.crit"] {
        catalog.bounds.insert(key.into(), [-1.25, -1.25, 1.25, 1.25]);
    }
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([
        ("mesh.ret".into(), 901),
        ("mesh.out".into(), 902),
        ("mesh.dot".into(), 903),
        ("mesh.hit".into(), 904),
        ("mesh.crit".into(), 905),
        ("clipseg".into(), 906),
        ("optic_quad".into(), 907),
    ]);
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.tick = 100;
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [
            Some(Slot {
                kind: SlotKind::Weapon,
                name: Caption::Literal("Carbine"),
                icon: "",
                changed_at: Some(1),
                rounds: Some(12),
                reserve: Some(48),
                charge: None,
                ready_at: None,
                clip: Some(Gauge { value: Sample::steady(0.75), maximum: 1. }),
                heat: None,
                overheated: false,
                refire: None,
            }),
            None,
        ],
        reticle: "",
    });
    // Projected above center (y=0.30 -> plane y=230.4), enemy relation, normal hit.
    view.aim = Aim {
        position: Some([0.5, 0.30]),
        visible: true,
        relation: AimRelation::Enemy,
        hit: Some(HitMarker { relation: AimRelation::Enemy, tick: 95, critical: false }),
        scope: None,
    };
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let ret_q = quad(&surface, 901);
    let ret_c0 = plane_corner(&surface, ret_q, 0);
    let ret_c3 = plane_corner(&surface, ret_q, 3);
    let ret_cy = (ret_c0[1] + ret_c3[1]) * 0.5;
    assert!((ret_cy - 0.30 * 768.).abs() < 0.5, "reticle y={ret_cy}");
    // A model is as large as its extent: 2.5 units at a scale of 0.75 x 0.30.
    let side = f64::from(ret_c3[0] - ret_c0[0]);
    let want = 2.5 * 0.75 * 0.30 * super::paint::MODEL_UNIT;
    assert!((side - want).abs() < 0.01, "reticle side {side}, want {want}");
    let enemy = super::playing::team_color(false).map(|c| c as f32);
    assert_eq!(&surface.batch.tint[ret_q * 16..ret_q * 16 + 3], &enemy[..3]);
    assert!((surface.batch.tint[ret_q * 16 + 3] - 0.44).abs() < 1e-4, "shape alpha comes from layout");
    let hit_q = quad(&surface, 904);
    assert!((surface.batch.tint[hit_q * 16 + 3] - 0.82).abs() < 1e-4, "hit alpha comes from layout");
    // Clip ring moves upward with the projected reticle.
    let seg_q = quad(&surface, 906);
    let seg_cy = (plane_corner(&surface, seg_q, 0)[1] + plane_corner(&surface, seg_q, 3)[1]) * 0.5;
    assert!(seg_cy < 300., "clip ring must orbit projected reticle, got y={seg_cy}");
    // Hit marker draws within its window, and the normalized bullseye mesh is never stretched across the reticle.
    assert!(surface.batch.draws.iter().any(|d| d.texture == 904));
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 903));

    // Moving off the enemy, even onto a friend, cannot recolor the previous hit.
    view.aim.relation = AimRelation::Friendly;
    for enhanced in [false, true] {
        screens.reticle.enhanced = enhanced;
        // Both imported widgets default to blue. Check the actual vertices for
        // each kind of damage independently of the aim and team palette helpers.
        for (critical, texture, alpha) in [(false, 904, 0.82), (true, 905, 0.88)] {
            for (relation, rgb) in [
                (AimRelation::Enemy, [223., 32., 32.]),
                (AimRelation::Neutral, [255.; 3]),
                (AimRelation::Friendly, [1., 86., 213.]),
            ] {
                view.aim.hit = Some(HitMarker { relation, tick: 95, critical });
                surface.batch.begin();
                screens.draw(&mut surface, &view, [1024., 768.], 0.);
                let start = quad(&surface, texture) * 16;
                for vertex in surface.batch.tint[start..start + 16].as_chunks::<4>().0 {
                    assert_eq!(&vertex[..3], &rgb.map(|c| c / 255.0_f32));
                    assert!((vertex[3] - alpha).abs() < 1e-4);
                }
            }
        }
    }
    view.aim.hit = Some(HitMarker { relation: AimRelation::Enemy, tick: 95, critical: false });
    screens.reticle.enhanced = false;
    view.aim.relation = AimRelation::Enemy;
    // Past the authored hit FadeHoldTime (0.25 s = 15 ticks), the hit marker disappears.
    view.tick = 115;
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 904));

    // Sniper scope renders four 4:3 mirrored quadrants plus widescreen side strips and critical hit flash.
    view.tick = 100;
    view.aim.scope = Some("optic_quad");
    view.aim.hit = Some(HitMarker { relation: AimRelation::Friendly, tick: 60, critical: true }); // age = 40/60 = 0.667 s (inside 0.45 + 0.35 sustain)
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1280., 720.], 0.);
    let scope_quads: usize = surface
        .batch
        .draws
        .iter()
        .filter(|d| d.texture == 907)
        .map(|d| d.count / 6)
        .sum();
    // 4 quadrants + 2 widescreen side strips = 6 quads.
    assert_eq!(scope_quads, 6);
    // The four mirrored quadrants span the 4:3 plane (512x384 each).
    let scope_first = surface
        .batch
        .draws
        .iter()
        .find(|d| d.texture == 907)
        .unwrap()
        .first
        / 6;
    let q0 = plane_corner(&surface, scope_first + 2, 0);
    let q3 = plane_corner(&surface, scope_first + 2, 3);
    let screen_w = (q3[0] - q0[0]).abs() * (1280. / 1024.);
    let screen_h = (q3[1] - q0[1]).abs() * (720. / 768.);
    assert!(
        ((screen_w / screen_h) - (4. / 3.)).abs() < 1e-3,
        "scope quadrant screen aspect {screen_w}x{screen_h}"
    );
    let start = quad(&surface, 905) * 16;
    assert_eq!(&surface.batch.tint[start..start + 3], &super::playing::team_color(true).map(|x| x as f32)[..3]);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 901));
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 903));

    // A picture the game does not have leaves the plain scope, and without that one the reticle.
    view.aim.scope = Some("absent_sight");
    surface.textures.insert(super::PLAIN_SCOPE.into(), 908);
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1280., 720.], 0.);
    assert_eq!(surface.batch.draws.iter().filter(|d| d.texture == 908).map(|d| d.count / 6).sum::<usize>(), 6);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 901));
    surface.textures.remove(super::PLAIN_SCOPE);
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1280., 720.], 0.);
    assert!(surface.batch.draws.iter().any(|d| d.texture == 901));
}

// The Enhanced reticle asks for each piece's sharp picture at the piece's own screen size and draws
// it in place of the HUD's picture, its corner on a whole pixel at rest; the rings' segments too.
// Classic asks for none. A lock on an enemy pops the reticle larger for a moment.
#[test]
fn the_enhanced_reticle_draws_sharp_pictures_at_their_screen_size_and_moves_on_a_lock() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"group","values":["player1reticule"],"children":[
                {"name":"position","values":[0.5,0.5,0.0,"Viewport"]},
                {"name":"Scale","values":[0.75,0.75,0.75]},
                {"name":"Model3D","values":["player1reticule_shape"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.44]}
                ]},
                {"name":"Model3D","values":["player1reticule_outline"],"children":[
                    {"name":"Mesh","values":["hud_main_reticule_outline"]},
                    {"name":"Scale","values":[0.30,0.30,0.30]},
                    {"name":"alpha","values":[0.40]},
                    {"name":"color","values":[0.0,0.0,0.0]}
                ]},
                {"name":"BarSegmented","values":["clipring"],"children":[
                    {"name":"AngleStart","values":[-120.0]},
                    {"name":"AngleEnd","values":[120.0]},
                    {"name":"NumSegments","values":[4.0]},
                    {"name":"EventValue","values":["player1.weapon1.totalClipFraction"]},
                    {"name":"Rect","values":[80.0,80.0,"Center","Center"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["clipseg"]},
                        {"name":"BitmapRect","values":[8.0,8.0,"Center","Center"]}
                    ]}
                ]}
            ]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    catalog.meshes.extend([
        ("hud_main_reticule".into(), "mesh.ret".into()),
        ("hud_main_reticule_outline".into(), "mesh.out".into()),
    ]);
    for key in ["mesh.ret", "mesh.out"] {
        catalog.bounds.insert(key.into(), [-1.25, -1.25, 1.25, 1.25]);
    }
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("mesh.ret".into(), 901), ("mesh.out".into(), 902), ("clipseg".into(), 906)]);
    surface.sharp.extend([("mesh.ret".into(), 991), ("mesh.out".into(), 992), ("clipseg".into(), 996)]);
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.tick = 100;
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [
            Some(Slot {
                kind: SlotKind::Weapon,
                name: Caption::Literal("Carbine"),
                icon: "carbine",
                changed_at: Some(1),
                rounds: Some(12),
                reserve: Some(48),
                charge: None,
                ready_at: None,
                clip: Some(Gauge { value: Sample::steady(0.75), maximum: 1. }),
                heat: None,
                overheated: false,
                refire: None,
            }),
            None,
        ],
        reticle: "",
    });
    view.aim = Aim { position: Some([0.5, 0.5]), visible: true, relation: AimRelation::None, hit: None, scope: None };
    // Classic: the HUD's own pictures, no sharp picture asked for.
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(surface.asked.is_empty());
    assert!(surface.batch.draws.iter().any(|d| d.texture == 901));
    // Enhanced at rest: the shape is 2.5 units at a scale of 0.75 x 0.30, one screen pixel a unit here.
    screens.reticle.enhanced = true;
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let side = 2.5 * 0.75 * 0.30 * super::paint::MODEL_UNIT;
    let px = side.round() as u32;
    assert!(surface.asked.contains(&("mesh.ret".into(), [px, px])), "{:?}", surface.asked);
    assert!(surface.asked.contains(&("mesh.out".into(), [px, px])));
    assert!(surface.asked.iter().any(|(name, _)| name == "clipseg"));
    assert!(!surface.batch.draws.iter().any(|d| matches!(d.texture, 901 | 902 | 906)));
    let q = quad(&surface, 991);
    let corner = plane_corner(&surface, q, 0);
    assert!(corner.iter().all(|v| (v - v.round()).abs() < 1e-3), "a whole pixel: {corner:?}");
    let rest = f64::from(plane_corner(&surface, q, 3)[0] - corner[0]);
    assert!((rest - side).abs() < 0.01, "{rest} {side}");
    assert!(surface.batch.draws.iter().any(|d| d.texture == 996));
    // With motion: aimed at an enemy, the reticle pops larger, then settles back to rest.
    screens.reticle.look.motion = Some(bfe_render::hud_model::LIVELY);
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    view.tick = 101;
    view.aim.relation = AimRelation::Enemy;
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    // (It also turns into place: measured along the quad's diagonal.)
    let q = quad(&surface, 991);
    let [a, b] = [plane_corner(&surface, q, 0), plane_corner(&surface, q, 3)];
    let popped = f64::from(b[0] - a[0]).hypot(f64::from(b[1] - a[1])) / std::f64::consts::SQRT_2;
    assert!(popped > rest * 1.02, "pops on a lock: {popped} vs {rest}");
    assert!(f64::from(b[0] - a[0]).abs() < popped, "turned");
    view.tick = 160;
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let q = quad(&surface, 991);
    let settled = f64::from(plane_corner(&surface, q, 3)[0] - plane_corner(&surface, q, 0)[0]);
    assert!((settled - side).abs() < 0.01, "settled: {settled}");
    // Without sharp pictures (a library without the reticle pack, or with one cut off half way: the
    // client makes none), Enhanced draws the HUD's own pictures, as Classic does.
    surface.sharp.clear();
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    for texture in [901, 902, 906] {
        assert!(surface.batch.draws.iter().any(|d| d.texture == texture), "{texture} drawn");
    }
}

/// Every drawn quad as `[left, top, right, bottom]` in window pixels.
fn window_quads(surface: &OwnedUiSurface, size: [f64; 2]) -> Vec<[f64; 4]> {
    surface.batch.position[..surface.batch.count * 12]
        .chunks(12)
        .map(|q| {
            let xs = [q[0], q[3], q[6], q[9]].map(|x| (f64::from(x) + 512.) / 1024. * size[0]);
            let ys = [q[1], q[4], q[7], q[10]].map(|y| (384. - f64::from(y)) / 768. * size[1]);
            [
                xs.iter().copied().fold(f64::MAX, f64::min),
                ys.iter().copied().fold(f64::MAX, f64::min),
                xs.iter().copied().fold(f64::MIN, f64::max),
                ys.iter().copied().fold(f64::MIN, f64::max),
            ]
        })
        .collect()
}

#[test]
fn single_and_wrapped_glyphs_land_on_pixels_at_every_pin() {
    use super::paint::{Painter, Rows, Setting, TEXT_SPACING, WHITE};
    let catalog = Catalog::default();
    let mut surface = OwnedUiSurface::default();
    let setting = Setting {
        font: "gamefont_tiny", align: 2, valign: 0, shadow: true, scale: 1., spacing: TEXT_SPACING,
    };
    for size in [[1999., 787.], [1001., 1127.], [3840., 2160.]] {
        for pin in [[0., 1.], [0.5, 0.], [1., 0.5]] {
            surface.batch.begin();
            let mut p = Painter::new(&mut surface, &catalog, size);
            p.place(pin);
            p.set_line(setting, [512.3, 10.2], [0.; 2], WHITE, format_args!("333"));
            let rows = Rows { at: [502.3, 670.2], width: 20., step: 14.1, count: 2 };
            assert_eq!(p.set_wrapped(setting, rows, WHITE, format_args!("A A")), 2);
            let quads = window_quads(&surface, size);
            assert_eq!(quads.len(), 10);
            let unit = plane_unit(size);
            let near = |a: f64, b: f64| assert!((a - b).abs() < 0.001, "{size:?} {pin:?}: {a} != {b}");
            for q in &quads {
                for &edge in q {
                    near(edge, edge.round());
                }
                near(q[2] - q[0], (7. * unit).round());
                near(q[3] - q[1], (13. * unit).round());
            }
            for (shadow, ink) in [(0, 3), (1, 4), (2, 5), (6, 7), (8, 9)] {
                for (a, b) in quads[shadow][..2].iter().zip(quads[ink]) {
                    near(a - b, unit.round().max(1.));
                }
            }
        }
    }
}

#[test]
fn groups_keep_their_size_and_follow_their_screen_edge_at_any_aspect() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
        {"name":"group","values":["port"],"children":[{"name":"position","values":[0.02,0.9,0,"Viewport"]},
            {"name":"BarBitmap","values":["a"],"children":[{"name":"BitmapRect","values":[100,10]},{"name":"EventValue","values":["player1.healthFraction"]}]}]},
        {"name":"group","values":["mast"],"children":[{"name":"position","values":[0.45,0.1,0,"Viewport"]},
            {"name":"BarBitmap","values":["b"],"children":[{"name":"BitmapRect","values":[100,10]},{"name":"EventValue","values":["player1.weapon1.target.healthFraction"]}]}]},
        {"name":"group","values":["starboard"],"children":[{"name":"position","values":[0.8,0.9,0,"Viewport"]},
            {"name":"BarBitmap","values":["c"],"children":[{"name":"BitmapRect","values":[100,10]},{"name":"EventValue","values":["player1.energyFraction"]}]}]}
        ]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    let full = Gauge {
        value: Sample::steady(1.),
        maximum: 1.,
    };
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: full,
        stamina: full,
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    let target = Target {
        subject: Subject::default(),
        team: 12,
        name: Caption::Literal(""),
        health: Some(full),
        lock: Lock::None,
        progress: full,
        shielded: false,
        fading: None,
        ..Target::default()
    };
    view.target = Some(target);
    view.aim.visible = false;
    // Left, centre and right bars as [left, right] in window pixels and the distance of the
    // right bar from the window's right edge.
    let measure = |screens: &mut Screens, size: [f64; 2]| {
        let mut surface = OwnedUiSurface::default();
        screens.draw(&mut surface, &view, size, 0.);
        let quads = window_quads(&surface, size);
        let low: Vec<_> = quads.iter().filter(|q| q[1] > size[1] / 2.).collect();
        let high: Vec<_> = quads.iter().filter(|q| q[3] < size[1] / 2.).collect();
        let span = |set: &[&[f64; 4]]| {
            [
                set.iter().map(|q| q[0]).fold(f64::MAX, f64::min),
                set.iter().map(|q| q[2]).fold(f64::MIN, f64::max),
            ]
        };
        let (port, starboard): (Vec<_>, Vec<_>) =
            low.into_iter().partition(|q| q[2] < size[0] / 2.);
        let [a, b, c] = [span(&port), span(&high), span(&starboard)];
        (a, [b[0] - size[0] / 2., b[1] - size[0] / 2.], size[0] - c[1], c[1] - c[0])
    };
    let classic = measure(&mut screens, [1200., 900.]);
    for size in [[1440., 900.], [1600., 900.], [2100., 900.], [3200., 900.]] {
        let wide = measure(&mut screens, size);
        for (got, want) in [
            (wide.0[0], classic.0[0]),
            (wide.0[1], classic.0[1]),
            (wide.1[0], classic.1[0]),
            (wide.1[1], classic.1[1]),
            (wide.2, classic.2),
            (wide.3, classic.3),
        ] {
            assert!((got - want).abs() < 0.01, "{size:?}: {got} != {want}");
        }
    }
}

#[test]
fn space_assault_leaves_the_map_corner_to_its_critical_systems() {
    let (mut screens, mut surface, mut view) = radar();
    let mut seen = |view: &BattleView<'_>| {
        surface.batch.begin();
        screens.draw(&mut surface, view, [1024., 768.], 0.);
        surface.batch.draws.iter().any(|d| d.texture == 800)
    };
    assert!(seen(&view));
    view.mode = Mode::SpaceAssault;
    assert!(!seen(&view));
}

#[test]
fn a_bar_draws_its_backing_and_takes_the_team_colour_through_its_group_tint() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["gauge"],"children":[
            {"name":"position","values":[400,40]},{"name":"color","values":[128,255,51]},{"name":"alpha","values":[0.5]},
            {"name":"BarBitmap","values":["back"],"children":[{"name":"Bitmap","values":["slab"]},{"name":"BitmapRect","values":[120,12]},
                {"name":"color","values":[30,30,30]},{"name":"ZOrder","values":[90]}]},
            {"name":"BarBitmap","values":["fill"],"children":[{"name":"Bitmap","values":["slab"]},{"name":"BitmapRect","values":[100,6]},
                {"name":"position","values":[10,3]},{"name":"EventValue","values":["player1.weapon1.target.healthFraction"]}]},
            {"name":"Bitmap","values":["badge"],"children":[{"name":"Bitmap","values":["pin"]},{"name":"BitmapRect","values":[8,8]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("slab".into(), 941), ("pin".into(), 942)]);
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.target = Some(Target {
        subject: Subject::default(),
        team: 12,
        name: Caption::Literal(""),
        health: Some(Gauge {
            value: Sample::steady(3.),
            maximum: 4.,
        }),
        lock: Lock::None,
        progress: Gauge::default(),
        bracket: None,
        range: 0.,
        bearing: None,
        shielded: false,
        fading: None,
        ..Target::default()
    });
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let slabs: Vec<_> = surface.batch.draws.iter().filter(|d| d.texture == 941).collect();
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 942));
    let quads: Vec<usize> = slabs
        .iter()
        .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
        .collect();
    assert_eq!(quads.len(), 2);
    let width = |q: usize| surface.batch.position[q * 12 + 6] - surface.batch.position[q * 12];
    let tint = |q: usize| &surface.batch.tint[q * 16..q * 16 + 4];
    // The backing first, whole; then the fill, three quarters long.
    assert!((width(quads[0]) - 120.).abs() < 1e-3);
    assert!((width(quads[1]) - 75.).abs() < 1e-3);
    let backing = tint(quads[0]);
    assert!((backing[0] - 30. / 255. * 128. / 255.).abs() < 1e-3 && (backing[3] - 0.5).abs() < 1e-6);
    // The other team's colour, tinted by the group, at the group's alpha.
    let fill = tint(quads[1]);
    let enemy = super::playing::team_color(false).map(|c| c as f32);
    assert!((fill[0] - enemy[0] * 128. / 255.).abs() < 1e-3);
    assert!((fill[1] - enemy[1]).abs() < 1e-3);
    assert!((fill[2] - enemy[2] * 0.2).abs() < 1e-3);
    assert!((fill[3] - 0.5).abs() < 1e-6);
    let flat = surface.batch.tint[..surface.batch.count * 16].to_vec();
    surface.batch.begin();
    surface.batch.track_anchors = true;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert_eq!(surface.batch.count * 16, flat.len());
    let at = quads[0] * 16;
    assert_eq!(surface.batch.tint[at..at + 16], flat[at..at + 16]);
    let at = quads[1] * 16;
    assert_eq!(surface.batch.tint[at..at + 3], flat[at..at + 3]);
    assert_eq!(surface.batch.tint[at + 3], 0.75);

    // The bar frame stays on the output grid. A partial fill crops both the
    // snapped width and the original UV range by the observed fraction.
    let size = [1999., 787.];
    surface.batch.begin();
    screens.draw(&mut surface, &view, size, 0.);
    let boxes = window_quads(&surface, size);
    let [l, t, r, b] = boxes[quads[1]];
    for edge in [l, t, b].into_iter().chain(boxes[quads[0]]) {
        assert!((edge.round() - edge).abs() < 0.001, "edge at {edge}");
    }
    let full = ((size[0] / 2. - 2. * plane_unit(size)).round()
        - (size[0] / 2. - 102. * plane_unit(size)).round()).abs();
    assert!((r - l - full * 0.75).abs() < 0.001);
    assert_eq!(surface.batch.uv[quads[1] * 8 + 6], 0.75);
}

// A target of no team, and a target the reticle has left, take the neutral colour; the left
// one fades with every piece of its bar; a shielded one adds the line under the bar.
#[test]
fn a_lost_or_neutral_target_bar_is_neutral_and_a_lost_one_fades_and_a_shield_adds_its_line() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["panel"],"children":[
            {"name":"position","values":[300,30]},
            {"name":"BarBitmap","values":["back"],"children":[{"name":"Bitmap","values":["slab"]},{"name":"BitmapRect","values":[90,10]},
                {"name":"ZOrder","values":[80]}]},
            {"name":"BarBitmap","values":["fill"],"children":[{"name":"Bitmap","values":["slab"]},{"name":"BitmapRect","values":[80,4]},
                {"name":"EventValue","values":["player1.weapon1.target.healthFraction"]}]},
            {"name":"text","values":["below"],"children":[{"name":"EventText","values":["player1.weapon1.target.shieldName"]},
                {"name":"TextFont","values":["gamefont_tiny"]},{"name":"position","values":[0,20]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    let other = view.team.wrapping_add(1);
    let target = |team: u8, shielded: bool, fading: Option<f32>| Target {
        subject: Subject::default(),
        team,
        name: Caption::Literal(""),
        health: Some(Gauge { value: Sample::steady(1.), maximum: 2. }),
        lock: Lock::None,
        shielded,
        fading,
        ..Target::default()
    };
    let mut draw = |t: Target<'static>| {
        let mut surface = OwnedUiSurface::default();
        surface.textures.extend([("slab".into(), 941)]);
        for glyph in surface.fonts[0].glyphs.values_mut() {
            glyph.page = 961;
            glyph.advance = 6.;
        }
        view.target = Some(t);
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let slabs: Vec<usize> = surface.batch.draws.iter().filter(|d| d.texture == 941)
            .flat_map(|d| d.first / 6..(d.first + d.count) / 6).collect();
        let tints: Vec<[f32; 4]> = slabs.iter().map(|&q| std::array::from_fn(|i| surface.batch.tint[q * 16 + i])).collect();
        let others = surface.batch.draws.iter().filter(|d| d.texture != 941).map(|d| d.count).sum::<usize>();
        (tints, others)
    };
    let neutral = [192. / 255., 224. / 255., 224. / 255.];
    let enemy = super::playing::team_color(false).map(|c| c as f32);
    let (held, plain) = draw(target(other, false, None));
    assert!((held[1][0] - enemy[0]).abs() < 1e-3 && (held[1][3] - 1.).abs() < 1e-6);
    let (lost, _) = draw(target(other, false, Some(0.25)));
    assert!((lost[1][0] - neutral[0]).abs() < 1e-3 && (lost[1][1] - neutral[1]).abs() < 1e-3);
    assert!((lost[0][3] - 0.25 * held[0][3]).abs() < 1e-6 && (lost[1][3] - 0.25).abs() < 1e-6);
    let (none, _) = draw(target(0, false, None));
    assert!((none[1][2] - neutral[2]).abs() < 1e-3 && (none[1][3] - 1.).abs() < 1e-6);
    let (_, shielded) = draw(target(other, true, None));
    assert!(shielded > plain, "the shield line adds its glyphs");
    let (gone, _) = draw(target(other, false, Some(0.)));
    assert!(gone.is_empty());
    // A locals team allied to the player's takes the friendly colour though its number
    // differs; a hostile locals team stays red and a neutral one takes the neutral colour.
    let friendly = super::playing::team_color(true).map(|c| c as f32);
    let allied = Target { relation: AimRelation::Friendly, ..target(3, false, None) };
    let (allied_tints, _) = draw(allied);
    assert!((allied_tints[1][0] - friendly[0]).abs() < 1e-3 && (allied_tints[1][2] - friendly[2]).abs() < 1e-3, "allied locals bar {allied_tints:?}");
    let hostile = Target { relation: AimRelation::Enemy, ..target(3, false, None) };
    let (hostile_tints, _) = draw(hostile);
    assert!((hostile_tints[1][0] - enemy[0]).abs() < 1e-3, "hostile locals bar {hostile_tints:?}");
    let neutral_locals = Target { relation: AimRelation::Neutral, ..target(3, false, None) };
    let (neutral_tints, _) = draw(neutral_locals);
    assert!((neutral_tints[1][0] - neutral[0]).abs() < 1e-3, "neutral locals bar {neutral_tints:?}");
}

#[test]
fn hud_text_uses_its_own_font_at_the_games_size_and_counters_read_points_over_target() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["tally"],"children":[
            {"name":"position","values":[0.5,0.1,0,"Viewport"]},
            {"name":"text","values":["ours"],"children":[{"name":"position","values":[-150,0]},{"name":"TextFont","values":["gamefont_large"]},
                {"name":"TextAlignment","values":["Center","Top"]},{"name":"color","values":[20,40,60]},{"name":"EventText","values":["player1.team1.pointsText"]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'1', 951), (b'/', 952), (b'8', 953)] {
        let glyph = surface.fonts[3].glyphs.get_mut(&u16::from(ch)).unwrap();
        glyph.page = page;
        glyph.advance = 7.;
    }
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.teams[0].score = 1;
    view.teams[0].target = Some(8);
    view.teams[1].show_score = false;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let x = |tex: u32| {
        let d = surface.batch.draws.iter().find(|d| d.texture == tex).unwrap();
        (surface.batch.position[d.first / 6 * 12], &surface.batch.tint[d.first / 6 * 16..d.first / 6 * 16 + 4])
    };
    let (one, tint) = x(951);
    let (slash, _) = x(952);
    let (eight, _) = x(953);
    // "1/8": no spaces, each advance at the game's size plus its spacing.
    let step = ((7. * super::paint::TEXT_SCALE + 0.5).floor() + super::paint::TEXT_SPACING) as f32;
    // The pen stays fractional right up to the final pixel alignment of each glyph.
    for (i, x) in [one, slash, eight].into_iter().enumerate() {
        let pen = -150. + (i as f32 - 1.5) * step;
        assert_eq!(x, pen.round());
    }
    assert!((tint[0] - 20. / 255.).abs() < 1e-4 && (tint[2] - 60. / 255.).abs() < 1e-4);
    let position = surface.batch.position[..surface.batch.count * 12].to_vec();
    let flat = surface.batch.tint[..surface.batch.count * 16].to_vec();
    surface.batch.begin();
    surface.batch.track_anchors = true;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert_eq!(surface.batch.position[..surface.batch.count * 12], position);
    for d in surface.batch.draws.iter().filter(|d| matches!(d.texture, 951..=953)) {
        let at = d.first / 6 * 16;
        let ink = &surface.batch.tint[at..at + 3];
        assert!(ink[2] > ink[1] && ink[1] > ink[0] && ink[0] > flat[at]);
    }
}

/// The 2005 definition's jetpack bar: a group turned 270 degrees at the left edge, a grey fill
/// whose colour follows the warning, and a red strip as long as the class's least fuel, pulsing.
fn jetpack_screens() -> Screens {
    jetpack_screens_after("")
}

/// The same with the elements `before` (each with its comma) ahead of the bar.
pub(super) fn jetpack_screens_after(before: &str) -> Screens {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        [r#"{"file":"1playerhud","entries":["#, before, r#"{"name":"group","values":["player1jetpackbar"],"children":[
            {"name":"position","values":[-0.0092,0.4755,0,"Viewport"]},{"name":"rotation","values":[359.99,359.97,270.005]},
            {"name":"Scale","values":[0.146,0.146,0.146]},{"name":"FadeInTime","values":[0.1]},{"name":"FadeHoldTime","values":[2]},
            {"name":"fadeouttime","values":[1]},{"name":"EventEnable","values":["player1.jetFuelFraction"]},
            {"name":"Model3D","values":["player1jetpack_interiorfield"],"children":[{"name":"Mesh","values":["fieldmesh"]},
                {"name":"alpha","values":[0.75]},{"name":"color","values":[49,66,53]}]},
            {"name":"Model3D","values":["player1jetpack_whiteoutsideborder"],"children":[{"name":"Mesh","values":["platemesh"]},
                {"name":"alpha","values":[0.5]},{"name":"color","values":[205,236,234]}]},
            {"name":"BarBitmap","values":["player1jetpack_fill"],"children":[{"name":"EventValue","values":["player1.jetFuelFraction"]},
                {"name":"Bitmap","values":["fillpic"]},{"name":"BitmapRect","values":[1.189,0.182,"Left","Top","Viewport"]},
                {"name":"position","values":[-0.657,0.117,0,"Viewport"]},{"name":"Scale","values":[1.0477,0.7404,1]},{"name":"ZOrder","values":[38]},
                {"name":"color","values":[200,200,200]},{"name":"EventColor","values":["player1.jetFuelColor"]}]},
            {"name":"BarBitmap","values":["player1jetpack_threshold"],"children":[{"name":"EventValue","values":["player1.jetFuelThreshold"]},
                {"name":"Bitmap","values":["strippic"]},{"name":"BitmapRect","values":[1.189,0.182,"Left","Top","Viewport"]},
                {"name":"position","values":[-0.657,0.117,0,"Viewport"]},{"name":"Scale","values":[1.0477,0.7404,1]},{"name":"ZOrder","values":[252]},
                {"name":"color","values":[132,0,0]},{"name":"ColorPulseRate","values":[0]},{"name":"EventPulseRate","values":["player1.jetFuelWarning"]}]}
        ]}]}"#]
        .concat()
        .as_bytes(),
        br#"{"file":"hudtransforms","entries":[{"name":"TransformNumberColor","values":["player1jetfuelcolor"],"children":[
            {"name":"NumberColor","values":[0,200,200,200]},{"name":"NumberColor","values":[1,2,0,0]},
            {"name":"EventInput","values":["player1.jetFuelWarning"]},{"name":"EventOutput","values":["player1.jetFuelColor"]}]}]}"#
            .as_slice(),
    )
    .unwrap();
    // The field is the smaller model, the plate behind it the larger.
    catalog.meshes.extend([("fieldmesh".into(), "mesh.field".into()), ("platemesh".into(), "mesh.plate".into())]);
    catalog.bounds.insert("mesh.field".into(), [-0.5, -0.05, 0.5, 0.05]);
    catalog.bounds.insert("mesh.plate".into(), [-0.55, -0.07, 0.55, 0.07]);
    Screens::new(catalog)
}

/// The jetpack bar's pictures (fill 941, strip 942, field 943, plate 944) in the order drawn.
fn jet_draw_order(screens: &mut Screens, tick: u32) -> Vec<u32> {
    let mut view = soldier_view();
    view.tick = tick;
    view.jet = Some(JetFuel { fuel: 0.5, threshold: 0.25 });
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("fillpic".into(), 941), ("strippic".into(), 942), ("mesh.field".into(), 943), ("mesh.plate".into(), 944)]);
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    surface.batch.draws.iter().map(|d| d.texture).filter(|t| (941..=944).contains(t)).collect()
}

/// The test view with the player on foot.
pub(super) fn soldier_view() -> BattleView<'static> {
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    view
}

/// Each quad drawn with `texture` at `tick` and the jetpack's `fuel`: its corners' x and y
/// extents and its tint.
fn jet_quads(screens: &mut Screens, fuel: f32, tick: u32, texture: u32) -> Vec<([f32; 4], [f32; 4])> {
    let mut view = soldier_view();
    view.tick = tick;
    view.jet = Some(JetFuel { fuel, threshold: 0.25 });
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("fillpic".into(), 941), ("strippic".into(), 942)]);
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let b = &surface.batch;
    b.draws
        .iter()
        .filter(|d| d.texture == texture)
        .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
        .map(|q| {
            let xs = (0..4).map(|k| b.position[q * 12 + k * 3]);
            let ys = (0..4).map(|k| b.position[q * 12 + k * 3 + 1]);
            let span = |v: Vec<f32>| [v.iter().copied().fold(f32::MAX, f32::min), v.iter().copied().fold(f32::MIN, f32::max), 0., 0.];
            let (x, y) = (span(xs.collect()), span(ys.collect()));
            ([x[0], x[1], y[0], y[1]], <[f32; 4]>::try_from(&b.tint[q * 16..q * 16 + 4]).unwrap())
        })
        .collect()
}

#[test]
fn the_jetpack_bar_stands_at_the_left_edge_fills_upward_and_warns_below_its_border() {
    // The group's turn turns where its elements sit and how they draw.
    let screens = jetpack_screens();
    let fill = screens.catalog.layout.named("player1jetpack_fill").unwrap();
    assert!((fill.turn.rem_euclid(std::f64::consts::TAU) - 1.5 * std::f64::consts::PI).abs() < 1e-3, "{}", fill.turn);
    let mut screens = screens;
    // The fuel's first value brings the bar up over 0.1 s: a sixth of the way on its first frame.
    let first = jet_quads(&mut screens, 1., 100, 941);
    assert_eq!(first.len(), 1);
    assert!((first[0].1[3] - 1. / 6.).abs() < 1e-3, "{:?}", first[0].1);
    // Full and up: an upright bar about 186 units tall and 15 wide at the left edge; the strip
    // behind it pulses every frame (0 s) and so is white.
    // (The drawn batch runs y up the screen.)
    let full = jet_quads(&mut screens, 1., 106, 941);
    let ([left, right, foot, head], tint) = full[0];
    assert!((right - left - 15.1).abs() < 0.3 && (head - foot - 186.2).abs() < 1., "{left} {right} {foot} {head}");
    assert!((tint[0] - 200. / 255.).abs() < 1e-3 && tint[3] == 1., "{tint:?}");
    let strip = jet_quads(&mut screens, 1., 106, 942);
    assert!(strip[0].1.iter().all(|c| (c - 1.).abs() < 1e-6), "{:?}", strip[0].1);
    // Half the fuel: the same foot, half as tall (it fills upward).
    let ([half_left, _, half_foot, half_head], _) = jet_quads(&mut screens, 0.5, 107, 941)[0];
    assert!((half_foot - foot).abs() < 1e-3 && (half_head - half_foot - 93.1).abs() < 1., "{half_foot} {half_head}");
    assert!((half_left - left).abs() < 1e-3);
    // Under the border (0.1 of 0.25): the warning 0.6 greys the fill toward black; the strip's
    // count starts again at 0.6 s, after the pulse of that frame.
    let low = jet_quads(&mut screens, 0.1, 108, 941)[0].1;
    let grey = (200. + (2. - 200.) * 0.6) / 255.;
    assert!((low[0] - grey).abs() < 2e-3, "{low:?}");
    // Still at 0.1 (no new value): 18 frames after that pulse (17/18)^18 of the white is left.
    let red = jet_quads(&mut screens, 0.1, 126, 942)[0].1;
    let left_over = (17f32 / 18.).powi(18);
    assert!((red[1] - left_over).abs() < 1e-3 && (red[0] - (132. / 255. + (1. - 132. / 255.) * left_over)).abs() < 1e-3, "{red:?}");
    // 2 s after the fuel last changed the bar fades over 1 s, then it is gone.
    let fading = jet_quads(&mut screens, 0.1, 108 + 120 + 30, 941)[0].1;
    assert!((fading[3] - 0.5).abs() < 1e-3, "{fading:?}");
    assert!(jet_quads(&mut screens, 0.1, 108 + 180, 941).is_empty());
    // Back to front: the strip, the border plate, the field inside it, the fill.
    let mut screens = jetpack_screens();
    assert_eq!(jet_draw_order(&mut screens, 400), [942, 944, 943, 941]);
    // No jetpack: nothing.
    let view = soldier_view();
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("fillpic".into(), 941), ("strippic".into(), 942)]);
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 941 || d.texture == 942));
}

/// The tint of the first `7` drawn on a team counter at `tick`.
fn counter_tint(screens: &mut Screens, view: &mut BattleView<'static>, tick: u32) -> [f32; 3] {
    view.tick = tick;
    let mut surface = OwnedUiSurface::default();
    let glyph = surface.fonts[3].glyphs.get_mut(&u16::from(b'7')).unwrap();
    glyph.page = 967;
    glyph.advance = 7.;
    screens.draw(&mut surface, view, [1024., 768.], 0.);
    let d = surface.batch.draws.iter().find(|d| d.texture == 967).unwrap();
    let quad = d.first / 6;
    <[f32; 3]>::try_from(&surface.batch.tint[quad * 16..quad * 16 + 3]).unwrap()
}

#[test]
fn a_bleeding_teams_counter_turns_white_once_per_bled_reinforcement_and_eases_back() {
    let mut catalog = Catalog::default();
    // The 2005 definition's counter: blue, pulsing with the team's bleed rate, no change colour or rate of its own.
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1teams"],"children":[
            {"name":"position","values":[0.5,0.1,0,"Viewport"]},
            {"name":"text","values":["ours"],"children":[{"name":"position","values":[-150,0]},{"name":"TextFont","values":["gamefont_large"]},
                {"name":"TextAlignment","values":["Center","Top"]},{"name":"color","values":[1,86,213]},
                {"name":"EventNumber","values":["player1.team1.reinforcements"]},{"name":"EventPulseRate","values":["player1.team1.bleedRate"]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.team = view.teams[0].id;
    view.teams[0].show_score = false;
    view.teams[0].reinforcements = Some(7);
    let blue = [1. / 255., 86. / 255., 213. / 255.];
    let near = |a: [f32; 3], b: [f64; 3]| a.iter().zip(b).all(|(x, y)| (f64::from(*x) - y).abs() < 1e-3);
    // Not bleeding: its own colour, whenever.
    for tick in [10, 100, 1000] {
        assert!(near(counter_tint(&mut screens, &mut view, tick), blue));
    }
    // A reinforcement every 4 s from tick 1000 on: the count starts there, a pulse every 240 frames.
    view.teams[0].bleed = 0.25;
    assert!(near(counter_tint(&mut screens, &mut view, 1000), blue));
    assert!(near(counter_tint(&mut screens, &mut view, 1239), blue), "no pulse before 4 s");
    assert!(near(counter_tint(&mut screens, &mut view, 1240), [1.; 3]), "the pulse turns it white");
    // Each frame after, 1/60 / 0.3 of the way back: after 18 frames (17/18)^18 of the white is left.
    let left = (17f64 / 18.).powi(18);
    let eased = std::array::from_fn(|i| blue[i] + (1. - blue[i]) * left);
    assert!(near(counter_tint(&mut screens, &mut view, 1258), eased));
    assert!(near(counter_tint(&mut screens, &mut view, 1480), [1.; 3]), "the next pulse 240 frames later");
    // The bleeding stops at 2000: no more pulses; the last one (1960) eases out.
    view.teams[0].bleed = 0.;
    counter_tint(&mut screens, &mut view, 2000);
    assert!(near(counter_tint(&mut screens, &mut view, 2400), blue));
    assert!(near(counter_tint(&mut screens, &mut view, 2401), blue));
}

#[test]
fn the_players_own_reinforcements_count_on_the_left_in_blue_whatever_the_team_number() {
    let mut catalog = Catalog::default();
    // The 2005 definition's counters: `player1.team1` left of centre in blue, `player1.team2` right in red.
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1teams"],"children":[
            {"name":"position","values":[0.5,0.1,0,"Viewport"]},
            {"name":"text","values":["ours"],"children":[{"name":"position","values":[-150,0]},{"name":"TextFont","values":["gamefont_large"]},
                {"name":"TextAlignment","values":["Center","Top"]},{"name":"color","values":[1,86,213]},{"name":"EventNumber","values":["player1.team1.reinforcements"]}]},
            {"name":"text","values":["theirs"],"children":[{"name":"position","values":[150,0]},{"name":"TextFont","values":["gamefont_large"]},
                {"name":"TextAlignment","values":["Center","Top"]},{"name":"color","values":[150,30,30]},{"name":"EventNumber","values":["player1.team2.reinforcements"]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    // The mission's first team has 7 left, its second 3.
    for (team, count) in view.teams.iter_mut().zip([7, 3]) {
        team.show_score = false;
        team.reinforcements = Some(count);
    }
    let blue = [1. / 255., 86. / 255., 213. / 255.];
    let red = [150. / 255., 30. / 255., 30. / 255.];
    for (own, left, right) in [(view.teams[0].id, '7', '3'), (view.teams[1].id, '3', '7')] {
        view.team = own;
        let mut surface = OwnedUiSurface::default();
        for (ch, page) in [(b'3', 963), (b'7', 967)] {
            let glyph = surface.fonts[3].glyphs.get_mut(&u16::from(ch)).unwrap();
            glyph.page = page;
            glyph.advance = 7.;
        }
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let drawn = |ch: char| {
            let page = if ch == '3' { 963 } else { 967 };
            let d = surface.batch.draws.iter().find(|d| d.texture == page).unwrap();
            let quad = d.first / 6;
            (surface.batch.position[quad * 12], <[f32; 3]>::try_from(&surface.batch.tint[quad * 16..quad * 16 + 3]).unwrap())
        };
        let ((left_x, left_tint), (right_x, right_tint)) = (drawn(left), drawn(right));
        assert!(left_x < right_x, "team {own}: its own count {left} shows left of the other's");
        for (tint, colour) in [(left_tint, blue), (right_tint, red)] {
            assert!(tint.iter().zip(colour).all(|(a, b)| (a - b).abs() < 1e-4), "team {own}: {tint:?}");
        }
        let position = surface.batch.position[..surface.batch.count * 12].to_vec();
        surface.batch.begin();
        surface.batch.track_anchors = true;
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert_eq!(surface.batch.position[..surface.batch.count * 12], position);
        for (ch, peak) in [(left, 2), (right, 0)] {
            let page = if ch == '3' { 963 } else { 967 };
            let d = surface.batch.draws.iter().find(|d| d.texture == page).unwrap();
            let ink = &surface.batch.tint[d.first / 6 * 16..][..3];
            assert_eq!(ink[peak], 1.);
            assert!(ink.iter().all(|v| *v >= 0.34));
        }
    }
}

#[test]
fn a_bar_takes_the_ramp_its_own_value_feeds() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["vigour"],"children":[
            {"name":"BarBitmap","values":["fill"],"children":[{"name":"BitmapRect","values":[50,4]},
                {"name":"EventValue","values":["player1.energyFraction"]},{"name":"EventColor","values":["player1.energyColor"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[
            {"name":"TransformNumberColor","values":["steady"],"children":[{"name":"EventInput","values":["player1.energyFraction"]},
                {"name":"EventOutput","values":["player1.energyColor"]},{"name":"NumberColor","values":[0,0,0,255]},{"name":"NumberColor","values":[1,0,255,0]}]},
            {"name":"TransformNumberColor","values":["spent"],"children":[{"name":"EventInput","values":["player1.energySpent"]},
                {"name":"EventOutput","values":["player1.energyColor"]},{"name":"NumberColor","values":[0,255,0,0]},{"name":"NumberColor","values":[1,90,90,90]}]}]}"#
            .as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    let full = Gauge {
        value: Sample::steady(1.),
        maximum: 1.,
    };
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: full,
        stamina: full,
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert_eq!(surface.batch.count, 1);
    assert_eq!(&surface.batch.tint[..3], &[0., 1., 0.]);
}

#[test]
fn an_overdrawn_energy_bar_takes_the_overburn_ramp_and_shows_the_debt_at_its_length() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["vigour"],"children":[
            {"name":"BarBitmap","values":["fill"],"children":[{"name":"BitmapRect","values":[50,4]},
                {"name":"EventValue","values":["player1.energyFraction"]},{"name":"EventColor","values":["player1.energyColor"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[
            {"name":"TransformNumberColor","values":["fraction"],"children":[{"name":"EventInput","values":["player1.energyFraction"]},
                {"name":"EventOutput","values":["player1.energyColor"]},{"name":"NumberColor","values":[0,0,0,255]},{"name":"NumberColor","values":[1,0,0,255]}]},
            {"name":"TransformNumberColor","values":["overburn"],"children":[{"name":"EventInput","values":["player1.energyOverburn"]},
                {"name":"EventOutput","values":["player1.energyColor"]},{"name":"NumberColor","values":[0,255,0,0]},
                {"name":"NumberColor","values":[0.99,128,128,128]},{"name":"NumberColor","values":[1,128,128,128]}]}]}"#
            .as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    let mut draw = |energy: f32, exhausted: bool| {
        let mut surface = OwnedUiSurface::default();
        let full = Gauge { value: Sample::steady(1.), maximum: 1. };
        view.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: full,
            stamina: Gauge { value: Sample::steady(energy), maximum: 100. },
            exhausted,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw: Sample::default(),
            slots: [None; 2],
            reticle: "",
        });
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert_eq!(surface.batch.count, 1);
        let [x0, _, x1, _] = window_quads(&surface, [1024., 768.])[0];
        ([surface.batch.tint[0], surface.batch.tint[1], surface.batch.tint[2]], x1 - x0)
    };
    let (fraction, whole) = draw(100., false);
    assert_eq!(fraction, [0., 0., 1.]);
    // Latched: red from nought until the latch clears, and a debt below nought grey at its own length.
    assert_eq!(draw(10., true).0, [1., 0., 0.]);
    let (grey, debt) = draw(-25., true);
    assert!(grey.iter().all(|c| (f64::from(*c) - 128. / 255.).abs() < 1e-6), "{grey:?}");
    assert!((debt - whole / 4.).abs() < 1e-3, "{debt} of {whole}");
}

#[test]
fn own_points_and_kills_show_when_they_change_and_fade_after_the_hold() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1stats"],"children":[
            {"name":"position","values":[30,300]},{"name":"FadeHoldTime","values":[2]},{"name":"fadeouttime","values":[0.5]},
            {"name":"Bitmap","values":["player1statskills.icon"],"children":[{"name":"Bitmap","values":["tally"]},{"name":"BitmapRect","values":[20,20]}]},
            {"name":"text","values":["kills"],"children":[{"name":"position","values":[30,0]},{"name":"EventNumber","values":["player1.statistic.kills"]}]},
            {"name":"text","values":["more"],"children":[{"name":"position","values":[60,0]},{"name":"EventText","values":["player1.statistic.killsDelta"]}]}
        ]}]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("tally".into(), 961);
    // Give each glyph its own texture so we can read both signed numbers back.
    for ch in *b"01+-" {
        surface.fonts[1].glyphs.get_mut(&u16::from(ch)).unwrap().page = 1000 + u32::from(ch);
    }
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    let mut row = ScoreRow {
        player: view.player,
        team: view.team,
        name: "Wren",
        score: 0,
        kills: 0,
        deaths: 0,
        assists: 0,
        ping: None,
    };
    let mut seen = |screens: &mut Screens, view: &BattleView<'_>| {
        surface.batch.begin();
        screens.draw(&mut surface, view, [1024., 768.], 0.);
        let draws = &surface.batch.draws;
        let text: String = draws.iter().filter_map(|d| char::from_u32(d.texture.checked_sub(1000)?)).collect();
        (draws.iter().any(|d| d.texture == 961), text)
    };
    let rows = [row];
    view.scores = &rows;
    view.tick = 100;
    assert_eq!(seen(&mut screens, &view), (true, "0".into()));
    // Past the hold and the fade the group is gone.
    view.tick = 100 + 151;
    assert_eq!(seen(&mut screens, &view), (false, String::new()));
    // The first kill is friendly. Both the total and its change go negative.
    row.kills = -1;
    let rows = [row];
    view.scores = &rows;
    assert_eq!(seen(&mut screens, &view), (true, "-1-1".into()));
    // An enemy kill takes the total back to zero.
    view.tick += 1;
    row.kills = 0;
    let rows = [row];
    view.scores = &rows;
    assert_eq!(seen(&mut screens, &view), (true, "0+1".into()));
}

#[test]
fn command_posts_show_on_the_small_map_and_far_ones_rest_on_its_rim() {
    let (_, mut surface, mut view) = radar();
    view.body.as_mut().unwrap().yaw = Sample::steady(std::f32::consts::PI);
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[
          {"name":"position","values":[230,170]},
          {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0.12,0.14,0.62,0.64]}]}]},
          {"name":"Bitmap","values":["player1mapkey_CPIcon"],"children":[{"name":"Bitmap","values":["ring"]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    surface.textures.insert("ring".into(), 971);
    let post = |team, x| Contact {
        yaw: None,
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team,
        map: [Sample::steady(x), Sample::steady(0.5)],
        icon: super::playing::POST_CONTACT,
    };
    let points = [post(7, 0.6), post(12, 0.99), post(0, 0.5)];
    view.contacts = &points;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let marks: Vec<usize> = surface
        .batch
        .draws
        .iter()
        .filter(|d| d.texture == 971)
        .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
        .collect();
    assert_eq!(marks.len(), 3);
    let r = 0.5 * super::playing::MAP_ACROSS;
    let centre = |q| {
        let a = plane_corner(&surface, q, 0);
        let b = plane_corner(&surface, q, 3);
        [f64::from(a[0] + b[0]) / 2., f64::from(a[1] + b[1]) / 2.]
    };
    // The window spans half the image: 0.6 lies 0.4 of the radius east, 0.99 beyond the rim.
    let [near, far] = [centre(marks[0]), centre(marks[1])];
    assert!((near[0] - (230. + 0.4 * r)).abs() < 0.01 && (near[1] - 170.).abs() < 0.01);
    assert!((far[0] - (230. + r)).abs() < 0.01 && (far[1] - 170.).abs() < 0.01);
    let tint = |q: usize| surface.batch.tint[q * 16..q * 16 + 3].to_vec();
    let own = super::playing::team_color(true).map(|c| c as f32);
    let other = super::playing::team_color(false).map(|c| c as f32);
    assert_eq!(tint(marks[0]), own[..3]);
    assert_eq!(tint(marks[1]), other[..3]);
    // Nobody holds the third.
    assert_eq!(tint(marks[2]), [1., 1., 1.]);

    // The same warning on the local and expanded maps. The first post is
    // being neutralised, the second is quiet, the third is being captured.
    let changing = [
        Contact { post_attacker: Some(12), ..points[0] },
        points[1],
        Contact { post_attacker: Some(7), ..points[2] },
    ];
    for large in [false, true] {
        if large { screens.toggle_map(); }
        for (tick, fraction, contacts, peak) in [
            (60, 0., &changing, false),
            (67, 0.5, &changing, true),
            (75, 0., &changing, false),
            (127, 0.5, &points, false),
        ] {
            view.tick = tick;
            view.contacts = contacts;
            surface.batch.begin();
            screens.draw(&mut surface, &view, [1024., 768.], fraction);
            let colours: Vec<_> = surface.batch.draws.iter().filter(|d| d.texture == 971)
                .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
                .map(|q| &surface.batch.tint[q * 16..q * 16 + 3]).collect();
            assert_eq!(colours.len(), 3);
            assert_eq!(colours[0], if peak { &other[..3] } else { &own[..3] });
            assert_eq!(colours[1], &other[..3]);
            assert_eq!(colours[2], if peak { &own[..3] } else { &[1., 1., 1.] });
        }
    }
}

#[test]
fn message_lines_stack_from_the_top_of_the_list_oldest_first() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[40,60]},{"name":"Rect","values":[400,100]},{"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[{"name":"TextBox","values":[0.5,0.3]},
                {"name":"TextAlignment","values":["Left","Center"]},{"name":"TextFont","values":["gamefont_small"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'O', 981), (b'N', 982)] {
        surface.fonts[1].glyphs.get_mut(&u16::from(ch)).unwrap().page = page;
    }
    let kill = |sequence, killer| Event {
        sequence,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer,
            victim: "x",
            weapon: "",
            weapon_name: None,
        },
    };
    let events = [kill(1, "Oak"), kill(2, "Nettle")];
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.events = &events;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let top = |tex| {
        let d = surface.batch.draws.iter().find(|d| d.texture == tex).unwrap();
        plane_corner(&surface, d.first / 6, 0)[1].min(plane_corner(&surface, d.first / 6, 3)[1])
    };
    let line = (surface.fonts[1].height * super::paint::TEXT_SCALE) as f32;
    let (older, newer) = (top(981), top(982));
    assert!(older >= 60. && older < 60. + line, "{older}");
    assert!((newer - older - line).abs() < 1.01, "{older} {newer}");
}

#[test]
fn headset_feed_preserves_event_audience_and_hue_with_a_single_fading_panel() {
    use bfe_render::interface::{Anchor, Instrument};
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[40,60]},{"name":"Rect","values":[420,160]},
            {"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[
                {"name":"TextAlignment","values":["Left","Center"]},{"name":"TextFont","values":["gamefont_small"]},
                {"name":"color","values":[180,20,20]}]}]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    surface.fonts[1].glyphs.get_mut(&u16::from(b'O')).unwrap().page = 981;
    surface.fonts[1].glyphs.get_mut(&u16::from(b'X')).unwrap().page = 982;
    surface.solid = 983;
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    let make = |sequence, audience| Event {
        sequence, audience, until_tick: 400,
        message: Message::Kill { killer: "Oak", victim: "Nettle", weapon: "", weapon_name: None },
    };
    let other = Event {
        message: Message::Chat { sender: None, text: "XXX" },
        ..make(3, Audience::Player(view.player.wrapping_add(1)))
    };
    let events = [make(1, Audience::All), make(2, Audience::All), other];
    view.events = &events;
    let draw = |s: &mut Screens, surface: &mut OwnedUiSurface, tracked| {
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        s.draw(surface, &view, [1024., 768.], 0.);
        let first = surface.batch.draws.iter().find(|d| d.texture == 981).unwrap().first / 6;
        let i = first * 16;
        surface.batch.tint[i..i + 4].to_vec()
    };
    let flat = draw(&mut screens, &mut surface, false);
    let ink = draw(&mut screens, &mut surface, true);
    let batch = &surface.batch;
    let (span, _) = batch.anchors.iter().find(|(_, a)| matches!(a, Anchor::Instrument(Instrument::Messages, _))).unwrap();
    let panel = batch.draws.iter().find(|d| d.first / 6 == span.start).unwrap();
    assert_eq!(panel.texture, surface.solid);
    assert_eq!(panel.count, 6);
    assert!(!batch.draws.iter().any(|d| d.texture == 982));
    assert!(batch.tint[span.start * 16 + 3] > 0.7);
    assert!(ink[0] > ink[1] && ink[1] > flat[1]);
    assert_eq!(ink[3], flat[3]);
    assert_eq!(draw(&mut screens, &mut surface, false), flat);
    surface.batch.begin();
    surface.batch.track_anchors = true;
    view.tick = 900;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(!surface.batch.anchors.iter().any(|(_, a)| matches!(a, Anchor::Instrument(Instrument::Messages, _))));
}

#[test]
fn space_assault_group_puts_own_ship_right_marks_where_the_mission_says_and_colours_by_health() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1spaceassaultgroup"],"children":[
            {"name":"position","values":[700,20]},{"name":"Rect","values":[200,120]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for (name, id) in [("hull_a", 991), ("hull_b", 992), ("ward_a", 993), ("ward_b", 994), ("gem", 995)] {
        surface.textures.insert(name.into(), id);
    }
    let gauge = |previous: f32, current: f32| Gauge {
        value: Sample { previous, current },
        maximum: 4.,
    };
    let system = |id, team, ship, ward, hud, hull, shield| System {
        subject: Subject { id, generation: 1 },
        team,
        name: Caption::Literal(""),
        icon: "gem",
        hull,
        shield,
        destroyed: false,
        hud,
        marker: true,
        ship,
        shield_art: ward,
    };
    let systems = [
        // The player's team (7): full health, half shield.
        system(1, 7, "hull_a", "ward_a", [0.25, 0.5], gauge(4., 4.), Some(gauge(2., 2.))),
        // The other team (12): a quarter of its health, its shield just hit.
        system(2, 12, "hull_b", "ward_b", [0.5, 0.75], gauge(1., 1.), Some(gauge(4., 3.))),
        System { destroyed: true, ..system(3, 12, "hull_b", "ward_b", [1., 0.], gauge(0., 0.), None) },
    ];
    let mut view = super::screens_tests::view();
    view.mode = Mode::SpaceAssault;
    view.aim.visible = false;
    view.systems = &systems;
    view.tick = 600;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let rect = |surface: &OwnedUiSurface, tex: u32, nth: usize| {
        let q: Vec<usize> = surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == tex)
            .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
            .collect();
        let q = q[nth];
        let a = plane_corner(surface, q, 0);
        let b = plane_corner(surface, q, 3);
        let tint = surface.batch.tint[q * 16..q * 16 + 4].to_vec();
        ([a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()], tint)
    };
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
    // Own ship on the right half, the other's on the left, each the half's size, each in its
    // team's colour.
    let own_ship = rect(&surface, 991, 0);
    let other_ship = rect(&surface, 992, 0);
    assert!(near(&own_ship.0, &[800., 20., 100., 120.]));
    assert!(near(&other_ship.0, &[700., 20., 100., 120.]));
    let as_f32 = |c: bfe_render::interface::Color| c.map(|v| v as f32);
    assert!(near(&own_ship.1, &as_f32(super::playing::team_color(true))));
    assert!(near(&other_ship.1, &as_f32(super::playing::team_color(false))));
    // Shields over them: half left is half cyan; a fresh hit shows white.
    let (_, own_ward) = rect(&surface, 993, 0);
    assert!(near(&own_ward, &[0.5, 0.5 * 200. / 255., 0.5 * 150. / 255., 0.5]));
    let (_, hit_ward) = rect(&surface, 994, 0);
    assert!(near(&hit_ward[..3], &[1., 1., 1.]));
    // Marks at the mission's place in their team's half, 0.15 of the group in size.
    let (own_mark, own_tint) = rect(&surface, 995, 0);
    assert!(near(&own_mark, &[800. + 25. - 15., 20. + 60. - 9., 30., 18.]));
    assert!(near(&own_tint, &[32. / 255., 223. / 255., 32. / 255., 1.]));
    let (other_mark, other_tint) = rect(&surface, 995, 1);
    assert!(near(&other_mark, &[700. + 50. - 15., 20. + 90. - 9., 30., 18.]));
    // A quarter of its health: half way from red to yellow.
    assert!(near(&other_tint, &[223. / 255., 127.5 / 255., 32. / 255., 1.]));
    // Destroyed: black.
    assert!(near(&rect(&surface, 995, 2).1, &[0., 0., 0., 1.]));
    // A second later the hit's white has gone.
    view.tick = 661;
    let calm = [Some(gauge(3., 3.)), None];
    let systems2 = [systems[0], System { shield: calm[0], ..systems[1] }, systems[2]];
    view.systems = &systems2;
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let (_, ward) = rect(&surface, 994, 0);
    assert!(near(&ward, &[0.25, 0.75 * 200. / 255., 0.75 * 150. / 255., 0.75]));
}

#[test]
fn the_tooltip_strip_draws_its_box_background_in_nine_pieces_grown_by_the_border() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"BorderedBox","values":["strip"],"children":[
            {"name":"background","values":["band"]},{"name":"Border","values":[4,5]},
            {"name":"Rect","values":[0.25,0.1,"Center","Center","Viewport"]},
            {"name":"position","values":[0.5,0.9,0,"Viewport"]},{"name":"color","values":[100,200,250]},
            {"name":"text","values":["tip"],"children":[
                {"name":"position","values":[10,8]},{"name":"TextBox","values":[0.2,0.05]},
                {"name":"EventText","values":["player1.tooltips"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("band".into(), 40);
    surface.assets[40] = bfe_render::interface::Asset {
        texture: 0,
        width: 80.,
        height: 50.,
        ready: true,
    };
    let view = BattleView {
        vehicle: Some(Vehicle {
            subject: Subject::default(),
            seat: Seat::Pilot,
            map_pose: None,
            hull: Gauge::default(),
            speed: Gauge::default(),
            boost: None,
            slots: [None; 2],
            landing: Some(Caption::Literal("Zone")),
            flight: Flight::None,
            ground: None,
        }),
        tooltip: Some((super::tips::slot::TAKE_OFF, 1.)),
        ..super::screens_tests::view()
    };
    screens.draw(&mut surface, &view, [1024., 768.], 1.);
    let pieces: Vec<usize> = surface
        .batch
        .draws
        .iter()
        .filter(|d| d.texture == 40)
        .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
        .collect();
    assert_eq!(pieces.len(), 9);
    // The rect (256 x 76.8 centred on 512, 691.2) grown by 4 and 5 on each side; its edges
    // take 4 of the picture's 80 columns and 5 of its 50 rows.
    let xs = [380., 384., 640., 644.];
    let ys = [647.8, 652.8, 729.6, 734.6];
    let us = [0., 0.05, 0.95, 1.];
    let vs = [0., 0.1, 0.9, 1.];
    let near = |a: f32, b: f64| (f64::from(a) - b).abs() < 1e-3;
    for (n, &q) in pieces.iter().enumerate() {
        let (i, j) = (n % 3, n / 3);
        let (a, b) = (plane_corner(&surface, q, 0), plane_corner(&surface, q, 3));
        assert!(near(a[0], xs[i]) && near(a[1], ys[j]), "piece {n} at {a:?}");
        assert!(near(b[0], xs[i + 1]) && near(b[1], ys[j + 1]), "piece {n} to {b:?}");
        let uv = &surface.batch.uv[q * 8..q * 8 + 8];
        assert!(near(uv[0], us[i]) && near(uv[1], vs[j]), "piece {n} uv {uv:?}");
        assert!(near(uv[6], us[i + 1]) && near(uv[7], vs[j + 1]), "piece {n} uv {uv:?}");
        let tint = &surface.batch.tint[q * 16..q * 16 + 4];
        assert!(near(tint[0], 100. / 255.) && near(tint[1], 200. / 255.) && near(tint[2], 250. / 255.));
    }
    // Behind the hint's text.
    let text = surface.batch.draws.iter().position(|d| d.texture == 1).unwrap();
    let strip = surface.batch.draws.iter().position(|d| d.texture == 40).unwrap();
    assert!(strip < text);

    // A tracked HUD reflows the words onto the visible strip. Restoring
    // desktop mode must bring back the entire nine-piece background.
    screens.catalog.tooltip_rows = Some([0.3, 0.7]);
    for tracked in [true, false] {
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        screens.draw(&mut surface, &view, [1024., 768.], 1.);
        let band = surface.batch.draws.iter().find(|d| d.texture == 40).unwrap();
        assert_eq!(band.count / 6, if tracked { 1 } else { 9 });
        let q = band.first / 6 + if tracked { 0 } else { 4 };
        let corner = |n| plane_corner(&surface, q, n);
        let uv = &surface.batch.uv[q * 8..q * 8 + 8];
        if tracked {
            assert!(near(corner(0)[0], 224.));
            assert!(near(corner(3)[0], 800.));
            assert!(near(corner(0)[1] + corner(3)[1], 768.));
            assert!(corner(3)[1] - corner(0)[1] >= 33.99);
        } else {
            assert!(near(corner(0)[1], ys[1]));
            assert!(near(corner(3)[1], ys[2]));
        }
        assert!(near(uv[1], if tracked { 0.3 } else { 0.1 }));
        assert!(near(uv[7], if tracked { 0.7 } else { 0.9 }));
    }
}

#[test]
fn leaving_the_battlefield_shows_the_red_warning_at_the_centre_and_pulses_while_outside() {
    use super::playing::{LEAVING_KEY, LEAVING_REST, LEAVING_START, LEAVING_STIFFNESS, WARNING_RED};
    let mut catalog = Catalog::default();
    catalog.push_language([(LEAVING_KEY, "Go back")]);
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    let mut view = super::screens_tests::view();
    view.aim.visible = false;
    view.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    let glyphs = |surface: &OwnedUiSurface| -> Vec<usize> {
        surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == 1)
            .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
            .collect()
    };
    let draw = |screens: &mut Screens, surface: &mut OwnedUiSurface, view: &BattleView<'_>, f: f32| {
        surface.batch.begin();
        screens.draw(surface, view, [1024., 768.], f);
    };
    // Inside: nothing.
    view.tick = 600;
    draw(&mut screens, &mut surface, &view, 0.);
    assert!(glyphs(&surface).is_empty());
    // Outside: the text ("Go back", 7 glyphs) centred on the screen centre, in the warning red,
    // nearly opaque on its first frame.
    view.leaving = true;
    draw(&mut screens, &mut surface, &view, 0.);
    let quads = glyphs(&surface);
    assert_eq!(quads.len(), 7);
    let corners: Vec<[f32; 2]> = quads
        .iter()
        .flat_map(|&q| [plane_corner(&surface, q, 0), plane_corner(&surface, q, 3)])
        .collect();
    let (left, right) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), c| (a.min(c[0]), b.max(c[0])));
    let (top, bottom) = corners.iter().fold((f32::MAX, f32::MIN), |(a, b), c| (a.min(c[1]), b.max(c[1])));
    assert!(((left + right) * 0.5 - 512.).abs() < 2., "centred across: {left}..{right}");
    assert!(((top + bottom) * 0.5 - 384.).abs() < 2., "centred down: {top}..{bottom}");
    let tint = |surface: &OwnedUiSurface, q: usize| surface.batch.tint[q * 16..q * 16 + 4].to_vec();
    let first = tint(&surface, quads[0]);
    for (have, want) in first.iter().zip(WARNING_RED) {
        assert!((f64::from(*have) - want).abs() < 1e-3);
    }
    assert!((f64::from(first[3]) - LEAVING_START.trunc() / 255.).abs() < 1e-3);
    // Half a swing of the spring later it is at its floor, a whole swing later full again.
    let half = std::f64::consts::PI / LEAVING_STIFFNESS.sqrt() * 60.;
    let at = |ticks: f64| (600 + ticks.floor() as u32, (ticks - ticks.floor()) as f32);
    let (tick, f) = at(half);
    view.tick = tick;
    draw(&mut screens, &mut surface, &view, f);
    let low = tint(&surface, glyphs(&surface)[0])[3];
    let floor = (LEAVING_REST - (LEAVING_START - LEAVING_REST)).trunc().max(2.) / 255.;
    assert!((f64::from(low) - floor).abs() < 1e-2, "floor {low}");
    let (tick, f) = at(2. * half);
    view.tick = tick;
    draw(&mut screens, &mut surface, &view, f);
    assert!(tint(&surface, glyphs(&surface)[0])[3] > 0.95);
    // Back inside it goes, and the next stint starts from the top again.
    view.leaving = false;
    draw(&mut screens, &mut surface, &view, 0.);
    assert!(glyphs(&surface).is_empty());
    view.leaving = true;
    view.tick += 3;
    draw(&mut screens, &mut surface, &view, 0.);
    assert!(f64::from(tint(&surface, glyphs(&surface)[0])[3]) > 0.98);
    // Nothing without a body or a seat (waiting to spawn).
    view.body = None;
    draw(&mut screens, &mut surface, &view, 0.);
    assert!(glyphs(&surface).is_empty());
}

#[test]
fn a_message_wider_than_its_box_breaks_at_a_space_and_the_list_keeps_its_line_count() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[40,60]},{"name":"Rect","values":[400,300]},{"name":"NumLines","values":[3]},
            {"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[{"name":"TextBox","values":[0.12,0.3]},
                {"name":"TextAlignment","values":["Left","Center"]},{"name":"TextFont","values":["gamefont_small"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    catalog.push_language([("game.infomsg.killed", "%s got %s")]);
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'O', 981), (b'N', 982), (b'W', 983), (b'P', 984)] {
        surface.fonts[1].glyphs.get_mut(&u16::from(ch)).unwrap().page = page;
    }
    let kill = |sequence, killer, victim| Event {
        sequence,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer,
            victim,
            weapon: "",
            weapon_name: None,
        },
    };
    // Each line is wider than the box (0.12 of the plane): it breaks after "got". Three rows:
    // the older message has lost its first row and keeps its last, the newer takes two.
    let events = [kill(1, "Oak", "Wren"), kill(2, "Nettle", "Pine")];
    let mut view = super::screens_tests::view();
    view.mode = Mode::Other;
    view.aim.visible = false;
    view.events = &events;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let top = |surface: &OwnedUiSurface, tex| {
        surface.batch.draws.iter().find(|d| d.texture == tex).map(|d| {
            plane_corner(surface, d.first / 6, 0)[1].min(plane_corner(surface, d.first / 6, 3)[1])
        })
    };
    let line = (surface.fonts[1].height * super::paint::TEXT_SCALE) as f32;
    let row = |y: f32| ((y - 60.) / line).floor() as i32;
    assert_eq!(top(&surface, 981), None, "Oak got has left the list");
    assert_eq!(top(&surface, 983).map(row), Some(0), "Wren");
    assert_eq!(top(&surface, 982).map(row), Some(1), "Nettle got");
    assert_eq!(top(&surface, 984).map(row), Some(2), "Pine");
    // In a box wide enough, two names at the longest a player may choose are drawn whole on
    // one row (the line's glyphs, its two spaces included).
    let mut wide = Catalog::default();
    wide.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[10,60]},{"name":"Rect","values":[1000,300]},{"name":"NumLines","values":[3]},
            {"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[{"name":"TextBox","values":[0.98,0.3]},
                {"name":"TextFont","values":["gamefont_small"]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    wide.push_language([("game.infomsg.killed", "%s got %s")]);
    let mut screens = Screens::new(wide);
    let mut surface = OwnedUiSurface::default();
    let (killer, victim) = ("Q".repeat(32), "R".repeat(32));
    let events = [kill(3, &killer, &victim)];
    view.events = &events;
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert_eq!(screens.omitted_quads, 0);
    let glyphs = surface.batch.draws.iter().filter(|d| d.texture == 1).map(|d| d.count / 6).sum::<usize>();
    assert_eq!(glyphs, 32 + " got ".len() + 32);
}

/// A flag group and a small map on invented ground, with each picture its own texture.
fn flag_hud() -> (Catalog, OwnedUiSurface) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[
          {"name":"position","values":[230,170]},
          {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0.12,0.14,0.62,0.64]}]}
        ]},{"name":"group","values":["player1flags"],"children":[
          {"name":"position","values":[900,180]},
          {"name":"Bitmap","values":["player1_1stperson_hastheflag"],"children":[{"name":"Bitmap","values":["pennant_mine"]},{"name":"BitmapRect","values":[40,40]},{"name":"position","values":[0,90]}]},
          {"name":"Bitmap","values":["player1.flag.friend.carried"],"children":[{"name":"Bitmap","values":["pennant_taken"]},{"name":"BitmapRect","values":[30,30]}]},
          {"name":"Bitmap","values":["player1.flag.friend.team.carried"],"children":[{"name":"Bitmap","values":["pennant_band"]},{"name":"BitmapRect","values":[20,20]}]},
          {"name":"Bitmap","values":["player1.flag.friend.dropped"],"children":[{"name":"Bitmap","values":["pennant_fallen"]},{"name":"BitmapRect","values":[30,30]},{"name":"position","values":[0,40]}]},
          {"name":"Bitmap","values":["player1.flag.enemy.carried"],"children":[{"name":"Bitmap","values":["pennant_won"]},{"name":"BitmapRect","values":[30,30]},{"name":"position","values":[0,60]}]},
          {"name":"Bitmap","values":["player1.flag.enemy.dropped"],"children":[{"name":"Bitmap","values":["pennant_loose"]},{"name":"BitmapRect","values":[30,30]},{"name":"position","values":[0,80]}]}
        ]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    let mut surface = OwnedUiSurface::default();
    for (id, key) in ["paper", "disc", "pennant_mine", "pennant_taken", "pennant_band", "pennant_fallen", "pennant_won", "pennant_loose", "pennant_map"]
        .iter()
        .enumerate()
    {
        surface.textures.insert((*key).into(), 900 + id as u32);
    }
    (catalog, surface)
}

#[test]
fn the_flag_marks_show_each_flag_state_for_the_players_team() {
    let drawn = |surface: &OwnedUiSurface, texture: u32| surface.batch.draws.iter().any(|d| d.texture == texture && d.count > 0);
    let flag = |team, carrier_team, dropped| Flag {
        team,
        map: [Sample::steady(0.5); 2],
        carrier_team,
        carried_by_player: false,
        dropped,
        icon: "pennant_map",
        icon_scale: 0.8,
        ..Flag::default()
    };
    {
        let (catalog, mut surface) = flag_hud();
        let mut screens = Screens::new(catalog);
        let mut base = super::screens_tests::view();
        base.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: Gauge::default(),
            stamina: Gauge::default(),
            exhausted: false,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw: Sample::default(),
            slots: [None; 2],
            reticle: "",
        });
        // The player's own flag carried off by the other team, and the other team's lying out.
        let flags = [flag(base.team, Some(base.team + 1), false), flag(base.team + 1, None, true)];
        let view = BattleView { flags: &flags, ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let shown = [902, 903, 904, 905, 906, 907, 908].map(|t| drawn(&surface, t));
        assert_eq!(shown, [false, true, true, false, false, true, true], "carried own flag, lying enemy flag, both on the small map");
        // The player carries the other team's flag home.
        let flags = [Flag { carried_by_player: true, ..flag(base.team + 1, Some(base.team), false) }];
        let view = BattleView { flags: &flags, ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let shown = [902, 903, 904, 905, 906, 907].map(|t| drawn(&surface, t));
        assert_eq!(shown, [true, false, false, false, true, false], "the player's own carried flag");
        // Without flags nothing of the group is drawn.
        surface.batch.begin();
        screens.draw(&mut surface, &base, [1024., 768.], 0.);
        assert!(!(902..=908).any(|t| drawn(&surface, t)), "no flags, no marks");
    }
}

#[test]
fn on_screen_flag_marker_draws_over_other_carrier_and_countdown_over_dropped_flag() {
    let drawn = |surface: &OwnedUiSurface, texture: u32| {
        surface.batch.draws.iter().any(|d| d.texture == texture && d.count > 0)
    };
    let glyphs = |surface: &OwnedUiSurface| {
        surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == 1)
            .map(|d| d.count / 6)
            .sum::<usize>()
    };
    let (catalog, mut surface) = flag_hud();
    surface.textures.insert("hud_target_flag_onscreen".into(), 950);
    let mut screens = Screens::new(catalog);
    let mut base = super::screens_tests::view();
    base.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });

    // Enemy carrier in view draws the on-screen flag marker; local carrier does not.
    let enemy_carried = [Flag {
        team: base.team,
        carrier_team: Some(base.team + 1),
        carried_by_player: false,
        screen: Some([0.5, 0.4]),
        screen_distance: 20.0,
        ..Flag::default()
    }];
    let view = BattleView { flags: &enemy_carried, ..base };
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(drawn(&surface, 950), "enemy carrier draws hud_target_flag_onscreen");

    let self_carried = [Flag {
        carried_by_player: true,
        carrier_team: Some(base.team),
        ..enemy_carried[0]
    }];
    let view = BattleView { flags: &self_carried, ..base };
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(!drawn(&surface, 950), "own carrier hides over-head marker");

    // Dropped flag with countdown draws digits in view.
    surface.batch.begin();
    screens.draw(&mut surface, &base, [1024., 768.], 0.);
    let base_glyphs = glyphs(&surface);
    let dropped = [Flag {
        team: base.team,
        dropped: true,
        screen: Some([0.5, 0.5]),
        screen_distance: 12.0,
        home_in: Some(14.2),
        ..Flag::default()
    }];
    let view = BattleView { flags: &dropped, ..base };
    surface.batch.begin();
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    assert!(glyphs(&surface) >= base_glyphs + 2, "dropped flag draws 2-digit countdown");
}

#[test]
fn the_hero_offer_shows_the_games_two_lines_and_its_seconds() {
    let glyphs = |s: &OwnedUiSurface| s.batch.draws.iter().filter(|d| d.texture == 1).map(|d| d.count / 6).sum::<usize>();
    {
        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(
            br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1.heroSelect"],"children":[
              {"name":"position","values":[530,602]},
              {"name":"text","values":["player1.heroSelectMessage"],"children":[{"name":"TextFont","values":["gamefont_small"]},
                {"name":"EventText","values":["player1.heroSelect.message"]},{"name":"color","values":[90,175,240]}]},
              {"name":"text","values":["player1.heroSelectTimer"],"children":[{"name":"TextFont","values":["gamefont_large"]},
                {"name":"EventNumber","values":["player1.heroSelect.timer"]},{"name":"position","values":[0,32]},{"name":"color","values":[214,13,23]}]}
            ]}]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
        ).unwrap();
        catalog.push_language([(super::playing::HERO_OFFER_KEY, "You may weave as %s\r\nPress [W] or [X]")]);
        let mut screens = Screens::new(catalog);
        let mut surface = OwnedUiSurface::default();
        let mut base = super::screens_tests::view();
        base.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: Gauge::default(),
            stamina: Gauge::default(),
            exhausted: false,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw: Sample::default(),
            slots: [None; 2],
            reticle: "",
        });
        surface.batch.begin();
        screens.draw(&mut surface, &base, [1024., 768.], 0.);
        let without = glyphs(&surface);
        // Offered an invented hero with 26.4 seconds left: the two lines of the offer (no glyph for the line
        // break) and the whole seconds, rounded up.
        let view = BattleView { hero_offer: Some(HeroOffer { hero: "Linden", seconds: 26.4 }), ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert_eq!(glyphs(&surface) - without, "You may weave as Linden".len() + "Press [W] or [X]".len() + "27".len());
    }
}

// The game's end timer groups: the words beside the clock, the group of the player's own side only,
// whole seconds rounded down.
#[test]
fn the_end_timer_shows_the_words_and_clock_of_the_players_side() {
    let glyphs = |s: &OwnedUiSurface| s.batch.draws.iter().filter(|d| d.texture == 1).map(|d| d.count / 6).sum::<usize>();
    let group = |name: &str, words: &str, color: &str| format!(r#"{{"name":"group","values":["{name}Group"],"children":[
        {{"name":"position","values":[580,90]}},
        {{"name":"text","values":["{name}words"],"children":[{{"name":"text","values":["{words}"]}},{{"name":"EventEnable","values":["{name}"]}}]}},
        {{"name":"text","values":["{name}"],"children":[{{"name":"EventNumber","values":["{name}"]}},{{"name":"EventEnable","values":["{name}"]}},
            {{"name":"position","values":[0,20]}},{{"name":"color","values":[{color}]}}]}}]}}"#);
    let hud = format!(r#"{{"file":"1playerhud","entries":[{},{},{}]}}"#, group("victorytimer", "loom.winning", "0,0,255"), group("defeattimer", "loom.losing", "255,0,0"),
        group("objectivetimer", "", "255,255,255"));
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(hud.as_bytes(), br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    catalog.push_language([("loom.winning", "Woven in"), ("loom.losing", "Unravels in")]);
    let (mut screens, mut surface) = (Screens::new(catalog), OwnedUiSurface::default());
    let base = super::screens_tests::view();
    let mut draw = |end_timer| {
        surface.batch.begin();
        screens.draw(&mut surface, &BattleView { end_timer, ..base }, [1024., 768.], 0.);
        let last = surface.batch.count.saturating_sub(1) * 16;
        (glyphs(&surface), [surface.batch.tint[last], surface.batch.tint[last + 2]])
    };
    let (without, _) = draw(None);
    let letters = |words: &str| words.chars().filter(|c| *c != ' ').count();
    for (victory, words, color) in [(true, "Woven in", [0., 1.]), (false, "Unravels in", [1., 0.])] {
        for (left, clock) in [(1_199, "0:19"), (30, "0:00"), (0, "0:00")] {
            let (drawn, tint) = draw(Some(EndTimer { victory, due: base.tick + left }));
            let more = drawn - without;
            assert!(more == words.len() + clock.len() || more == letters(words) + clock.len(), "{words} {clock}: {more} glyphs");
            assert_eq!(tint, color, "{words}: the clock in its group's colour");
        }
    }

    // A second clock at the same location needs its own row, but only for its audience.
    let at = |screens: &mut Screens, surface: &mut OwnedUiSurface, audience| {
        let timers = [Timer { audience, name: Caption::Literal("Time"), due: 600 }];
        let view = BattleView { timers: &timers, end_timer: Some(EndTimer { victory: true, due: 300 }), ..base };
        surface.batch.begin();
        screens.draw(surface, &view, [1024., 768.], 0.);
        plane_corner(surface, surface.batch.count - 1, 0)[1]
    };
    let alone = at(&mut screens, &mut surface, Audience::Team(2));
    assert!(at(&mut screens, &mut surface, Audience::All) > alone);
}

// Show Player Names: a player's name over the player's soldier, with the game's
// fade (whole to 20 m, then 335 - 4 x the whole metres in 255ths, gone from 84 m) and a drop shadow;
// a name faded out draws nothing.
#[test]
fn a_players_name_shows_over_the_soldier_and_fades_with_distance() {
    assert_eq!([5., 20., 20.9].map(|d| name_alpha(d, 20.)), [1.; 3]);
    assert_eq!(name_alpha(21., 20.), 251. / 255.);
    assert_eq!(name_alpha(83.5, 20.), 3. / 255.);
    assert_eq!([84., 500.].map(|d| name_alpha(d, 20.)), [0.; 2]);
    assert_eq!(name_alpha(300., 350.), 1.);
    let glyphs = |s: &OwnedUiSurface| s.batch.draws.iter().filter(|d| d.texture == 1).map(|d| d.count / 6).sum::<usize>();
    {
        let mut screens = Screens::new(Catalog::default());
        let mut surface = OwnedUiSurface::default();
        let base = super::screens_tests::view();
        surface.batch.begin();
        screens.draw(&mut surface, &base, [1024., 768.], 0.);
        let without = glyphs(&surface);
        let tags = [
            NameTag { name: "Kestrel", pinned: false, at: [0.5, 0.4], friendly: true, alpha: 1. },
            NameTag { name: "Wren", pinned: false, at: [0.3, 0.45], friendly: false, alpha: 0.4 },
            NameTag { name: "Faded", pinned: false, at: [0.6, 0.45], friendly: true, alpha: 0. },
        ];
        let view = BattleView { names: &tags, ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert_eq!(glyphs(&surface) - without, 2 * ("Kestrel".len() + "Wren".len()), "each name and its shadow");
    }
}

#[test]
fn player_tags_share_their_anchors_with_each_emblem_and_yield_to_the_chart() {
    use bfe_render::interface::Anchor;
    let (mut screens, mut surface, base) = radar();
    let normal = NameTag { name: "A", at: [0.2, 0.4], friendly: true, pinned: false, alpha: 1. };
    let tags = [
        NameTag { pinned: true, ..normal },
        normal, // The same hull, covered by the pinned occupant.
        NameTag { at: [0.5, 0.4], ..normal },
        NameTag { at: [0.8, 0.4], friendly: false, alpha: 0.5, ..normal },
    ];
    let v = BattleView { names: &tags, ..base };
    surface.batch.track_anchors = true;
    let labels = |s: &OwnedUiSurface| s.batch.anchors.iter().filter_map(|(span, anchor)| {
        let Anchor::Name(i, _) = anchor else { return None };
        Some((*i, span.len(), s.batch.tint[(span.end - 1) * 16 + 3]))
    }).collect::<Vec<_>>();
    for enhanced in [false, true] {
        screens.reticle.enhanced = enhanced;
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        assert_eq!(labels(&surface), [(0, 16, 1.), (2, 9, 1.), (3, 7, 0.75)]);
        assert_eq!(surface.batch.tint[4 * 16..4 * 16 + 4], [1., 0.83, 0.27, 1.]);
        assert_eq!(surface.batch.tint[8 * 16..8 * 16 + 4], [1., 1., 0.88, 1.]);
    }
    screens.toggle_map();
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(labels(&surface).is_empty());
}

#[test]
fn companion_fonts_keep_their_authored_roles() {
    use super::paint::font_role;
    assert_eq!(["gamefont_tiny", "gamefont_small_rema", "GameFont_Medium_REMA", "gamefont_large_rema"]
        .map(font_role), [0, 1, 2, 3]);
    assert_eq!(font_role("gamefont_large_other"), 1);
}

// The hero offer names the player's own Accept and Decline keys: of the game's two bracketed keys, the earlier is
// Accept's, the later Decline's; with none known the text stays the game's.
#[test]
fn the_hero_offer_names_the_players_own_keys() {
    let mut catalog = Catalog::default();
    catalog.push_language([("ifs.controls.accept", "Accepter"), ("ifs.controls.decline", "Refuser")]);
    let with_keys = |pattern: &str, keys: &[String; 2]| super::playing::with_keys(pattern, keys, &catalog);
    let text = "A seat for %s\nBoard with [F1] or wait with [F2].";
    let keys = |a: &str, d: &str| [a.to_string(), d.to_string()];
    assert_eq!(with_keys(text, &keys("F1", "F2")), text);
    assert_eq!(with_keys(text, &keys("K", "PAGE DOWN")), "A seat for %s\nBoard with [K] or wait with [PAGE DOWN].");
    assert_eq!(with_keys(text, &keys("", "")), text);
    assert_eq!(with_keys("Jouer avec %s ?", &keys("K", "L")), "Jouer avec %s ?\nAccepter [K]  Refuser [L]");
    assert_eq!(with_keys("%s [F1]", &keys("K", "L")), "%s [K]\nRefuser [L]");
    // Drawn: the substituted line's glyphs, on screen.
    let glyphs = |s: &OwnedUiSurface| s.batch.draws.iter().filter(|d| d.texture == 1).map(|d| d.count / 6).sum::<usize>();
    {
        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(
            br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1.heroSelect"],"children":[
              {"name":"position","values":[530,602]},
              {"name":"text","values":["player1.heroSelectMessage"],"children":[{"name":"TextFont","values":["gamefont_small"]},
                {"name":"EventText","values":["player1.heroSelect.message"]},{"name":"color","values":[90,175,240]}]}
            ]}]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
        ).unwrap();
        catalog.push_language([(super::playing::HERO_OFFER_KEY, "Take %s\nPress [F1] or [F2]")]);
        let mut screens = Screens::new(catalog);
        let mut surface = OwnedUiSurface::default();
        let base = super::screens_tests::view();
        let view = BattleView { hero_offer: Some(HeroOffer { hero: "Linden", seconds: 12. }), ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let game_keys = glyphs(&surface);
        screens.hero_keys = keys("PAGE UP", "PAGE DOWN");
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert_eq!(glyphs(&surface) - game_keys, "PAGE UP".len() + "PAGE DOWN".len() - 4);
        // Both lines of the supplied message contribute their full glyph counts.
        let mut screens = Screens::new(catalog_with(text));
        surface.batch.begin();
        screens.draw(&mut surface, &super::screens_tests::view(), [1024., 768.], 0.);
        let none = glyphs(&surface);
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let shown = text.replace("%s", "Linden").replace('\n', "").len() + "12".len();
        assert_eq!(glyphs(&surface) - none, shown, "the whole offer");
    }
}

// A catalog whose HUD has the hero offer's message and timer, and whose offer text is `text`.
fn catalog_with(text: &str) -> Catalog {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1.heroSelect"],"children":[
          {"name":"position","values":[530,602]},
          {"name":"text","values":["player1.heroSelectMessage"],"children":[{"name":"TextFont","values":["gamefont_small"]},
            {"name":"EventText","values":["player1.heroSelect.message"]},{"name":"color","values":[90,175,240]}]},
          {"name":"text","values":["player1.heroSelectTimer"],"children":[{"name":"TextFont","values":["gamefont_large"]},
            {"name":"EventNumber","values":["player1.heroSelect.timer"]},{"name":"position","values":[0,32]},{"name":"color","values":[214,13,23]}]}
        ]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    catalog.push_language([(super::playing::HERO_OFFER_KEY, text)]);
    catalog
}

// A two-seat layout with a chart, a timed fade and a seat-change hint.
fn seated() -> (Screens, OwnedUiSurface, BattleView<'static>) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
          {"name":"group","values":["player1vehicleseatinggroup"],"children":[
            {"name":"position","values":[64,520]},
            {"name":"FadeInTime","values":[0.4]},
            {"name":"FadeHoldTime","values":[3.0]},
            {"name":"fadeouttime","values":[0.75]},
            {"name":"VehicleSeating","values":["player1vehicleseating"],"children":[
              {"name":"Backdrop","values":["Backdrop"]},
              {"name":"Empty","values":["Empty"],"children":[
                {"name":"Mesh","values":["seat_empty_mesh"]},
                {"name":"position","values":[-16,0]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.65]}]},
              {"name":"EmptyText","values":["EmptyText"],"children":[
                {"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]},
              {"name":"self","values":["Self"],"children":[
                {"name":"Mesh","values":["seat_player_mesh"]},
                {"name":"position","values":[-16,0]},{"name":"Scale","values":[0.42,0.42,0.42]}]},
              {"name":"SelfText","values":["SelfText"],"children":[{"name":"TextFont","values":["gamefont_small"]}]},
              {"name":"Player","values":["Player"],"children":[
                {"name":"Mesh","values":["seat_player_mesh"]},
                {"name":"position","values":[-16,0]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.65]}]},
              {"name":"PlayerText","values":["PlayerText"],"children":[
                {"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]},
              {"name":"AI","values":["AI"],"children":[
                {"name":"Mesh","values":["seat_cpu_mesh"]},
                {"name":"position","values":[-16,0]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.85]}]},
              {"name":"AIText","values":["AIText"],"children":[
                {"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]}
            ]}
          ]},
          {"name":"BorderedBox","values":["player1tooltipsGroup"],"children":[
            {"name":"position","values":[500,710]},{"name":"Rect","values":[490,36,"Center","Center"]},
            {"name":"text","values":["player1tooltipsTEXT"],"children":[
              {"name":"TextFont","values":["gamefont_tiny"]},{"name":"EventText","values":["player1.tooltips"]}]}
          ]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    catalog.meshes.extend([
        ("seat_empty_mesh".into(), "mesh.empty".into()),
        ("seat_player_mesh".into(), "mesh.self".into()),
        ("seat_cpu_mesh".into(), "mesh.ai".into()),
    ]);
    for key in ["mesh.empty", "mesh.self", "mesh.ai"] {
        catalog.bounds.insert(key.into(), [-0.2, -0.2, 0.2, 0.2]);
    }
    catalog.push_language([("47ea53d7", "Switch"), ("common.vehiclepositions.gunner", "Gunner")]);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("mesh.empty".into(), 931), ("mesh.self".into(), 932), ("mesh.ai".into(), 933)]);
    let mut view = super::screens_tests::view();
    view.tick = 600;
    (Screens::new(catalog), surface, view)
}

fn seat_view<'a>(seats: &'a [SeatRow<'a>], seat: Seat, seated_at: u32, boarded_at: u32) -> Vehicle<'a> {
    Vehicle {
        subject: Subject::default(),
        seat,
        map_pose: None,
        hull: Gauge { value: Sample::steady(1.), maximum: 1. },
        speed: Gauge::default(),
        boost: None,
        slots: [None; 2],
        landing: None,
        flight: Flight::None,
        ground: Some(GroundSeat { seats, seated_at, boarded_at, reticle: "" }),
    }
}

/// Plane-space centre and alpha of each quad drawn with `texture`, in drawing order.
fn quads_of(surface: &OwnedUiSurface, texture: u32) -> Vec<([f32; 2], f32)> {
    let mut out = Vec::new();
    for d in surface.batch.draws.iter().filter(|d| d.texture == texture) {
        // A draw's `first` and `count` are in indices, six per quad.
        for q in d.first / 6..(d.first + d.count) / 6 {
            let a = plane_corner(surface, q, 0);
            let b = plane_corner(surface, q, 3);
            out.push(([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5], surface.batch.tint[q * 16 + 3]));
        }
    }
    out
}

const GUNNER_POSITION: Caption<'static> = Caption::Key("common.vehiclepositions.gunner");
const PILOT_POSITION: Caption<'static> = Caption::Key("common.vehiclepositions.pilot");

#[test]
fn a_pilot_sees_his_seat_lowest_and_the_empty_gunner_seat_above_it() {
    let (mut screens, mut surface, mut view) = seated();
    let seats = [
        SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") },
        SeatRow { position: GUNNER_POSITION, occupant: Occupant::Empty, name: Caption::Literal("") },
    ];
    view.vehicle = Some(seat_view(&seats, Seat::Pilot, 540, 540));
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let own = quads_of(&surface, 932);
    let empty = quads_of(&surface, 931);
    assert_eq!((own.len(), empty.len()), (1, 1));
    // Seat 0 at the widget's place; the next seat one line of the own row's small font higher.
    let small = surface.fonts[1].height * super::paint::TEXT_SCALE;
    assert!((f64::from(own[0].0[1]) - 520.0).abs() < 0.01, "own row y {}", own[0].0[1]);
    assert!((f64::from(empty[0].0[1]) - (520.0 - small)).abs() < 0.01, "empty row y {}", empty[0].0[1]);
    // Icons stand at the definition's x (48.0), the empty one at its own alpha.
    assert!((own[0].0[0] - 48.0).abs() < 0.01 && (empty[0].0[0] - 48.0).abs() < 0.01);
    assert!((own[0].1 - 1.).abs() < 1e-4 && (empty[0].1 - 0.65).abs() < 1e-4);
}

#[test]
fn a_gunner_sees_the_empty_pilot_seat_lowest_and_his_own_above_it_by_the_tiny_line() {
    let (mut screens, mut surface, mut view) = seated();
    let seats = [
        SeatRow { position: PILOT_POSITION, occupant: Occupant::Empty, name: Caption::Literal("") },
        SeatRow { position: GUNNER_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") },
    ];
    view.vehicle = Some(seat_view(&seats, Seat::Gunner, 540, 300));
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let own = quads_of(&surface, 932);
    let empty = quads_of(&surface, 931);
    let tiny = surface.fonts[0].height * super::paint::TEXT_SCALE;
    assert!((f64::from(empty[0].0[1]) - 520.0).abs() < 0.01);
    assert!((f64::from(own[0].0[1]) - (520.0 - tiny)).abs() < 0.01);
}

#[test]
fn a_gunners_sight_covers_his_view() {
    let (mut screens, mut surface, mut view) = seated();
    surface.textures.insert("gun_sight".into(), 934);
    let seats = [SeatRow { position: GUNNER_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") }];
    view.vehicle = Some(seat_view(&seats, Seat::Gunner, 540, 540));
    view.aim.scope = Some("gun_sight");
    for (size, count) in [([800., 600.], 4), ([3440., 1440.], 6)] {
        surface.batch.begin();
        screens.draw(&mut surface, &view, size, 0.);
        assert_eq!(quads_of(&surface, 934).len(), count);
    }
}

#[test]
fn a_bot_in_the_other_seat_is_drawn_in_the_bots_look() {
    let (mut screens, mut surface, mut view) = seated();
    let seats = [
        SeatRow { position: PILOT_POSITION, occupant: Occupant::Ai, name: Caption::Literal("Unit 12") },
        SeatRow { position: GUNNER_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") },
    ];
    view.vehicle = Some(seat_view(&seats, Seat::Gunner, 540, 540));
    screens.draw(&mut surface, &view, [1024., 768.], 0.);
    let ai = quads_of(&surface, 933);
    assert_eq!(ai.len(), 1);
    assert!((ai[0].1 - 0.85).abs() < 1e-4, "the bot icon keeps its alpha");
    assert!(quads_of(&surface, 931).is_empty(), "no seat is empty");
}

#[test]
fn the_chart_uses_its_fade_and_hold_times_from_taking_the_seat() {
    let (mut screens, _, mut view) = seated();
    let seats = [SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") }];
    // At 60 ticks per second the chart fades in for 0.4 seconds, holds for three and fades out for three quarters.
    for (tick, alpha) in [(552.0_f64, Some(0.5_f32)), (660., Some(1.)), (766.5, Some(0.5)), (800., None)] {
        let mut surface = OwnedUiSurface::default();
        surface.textures.insert("mesh.self".into(), 932);
        view.tick = tick.floor() as u32;
        view.vehicle = Some(seat_view(&seats, Seat::Pilot, 540, 540));
        screens.draw(&mut surface, &view, [1024., 768.], tick.fract() as f32);
        let own = quads_of(&surface, 932);
        match alpha {
            Some(a) => assert!((own[0].1 - a).abs() < 1e-3, "tick {tick}: alpha {}", own[0].1),
            None => assert!(own.is_empty(), "tick {tick}: still drawn"),
        }
    }
}

#[test]
fn craft_entry_hint_ends_on_boarding_even_during_its_delay() {
    use super::tips::{slot, wanted, Hints, Tips};
    for seat in [Seat::Pilot, Seat::Gunner] {
        let mut view = super::screens_tests::view();
        view.vehicle = Some(Vehicle { ground: None, flight: Flight::Landed, ..seat_view(&[], seat, 0, 0) });
        for ticks in [50, 90] {
            let mut tips = Tips::default();
            let mut approach = Hints::default();
            approach.want(slot::ENTER_VEHICLE);
            tips.advance(true, approach, ticks);
            assert_eq!(tips.strip().is_some(), ticks == 90);
            let aboard = wanted(&view, false);
            tips.advance(true, aboard, 40);
            assert_ne!(tips.strip().map(|v| v.0), Some(slot::ENTER_VEHICLE));
            // Staying aboard must not keep restarting the gap and starving takeoff.
            tips.advance(true, aboard, 300);
            assert_eq!(tips.strip().map(|v| v.0), (seat == Seat::Pilot).then_some(slot::TAKE_OFF));
        }
    }
}

#[test]
fn the_seat_change_hint_is_wanted_in_a_hull_with_two_seats_not_a_one_seat_speeder() {
    let wanted = |seats: &[SeatRow<'_>], seat: Seat| {
        let (_, _, mut view) = seated();
        view.vehicle = Some(seat_view(seats, seat, 590, 590));
        super::tips::wanted(&view, false).wanted & (1 << super::tips::slot::SWITCH_SEATS) != 0
    };
    let own = SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") };
    let empty = SeatRow { position: GUNNER_POSITION, occupant: Occupant::Empty, name: Caption::Literal("") };
    assert!(!wanted(&[own], Seat::Pilot), "a one-seat speeder");
    assert!(wanted(&[own, empty], Seat::Pilot) && wanted(&[own, empty], Seat::Gunner));
    // On its pad a craft's pilot wants the take-off hint, its gunner none; flying, the flight hints.
    let (_, _, mut view) = seated();
    let one = [own];
    let craft = Vehicle { ground: None, flight: Flight::Landed, landing: Some(Caption::Literal("")), ..seat_view(&one, Seat::Pilot, 0, 0) };
    view.vehicle = Some(craft);
    assert_eq!(super::tips::wanted(&view, false).wanted, 1 << super::tips::slot::TAKE_OFF);
    view.vehicle = Some(Vehicle { seat: Seat::Gunner, ..craft });
    assert_eq!(super::tips::wanted(&view, false).wanted, 0);
    view.vehicle = Some(Vehicle { flight: Flight::Flying, landing: None, ..craft });
    let flying = super::tips::wanted(&view, false).wanted;
    assert!(flying & (1 << super::tips::slot::STEER) != 0 && flying & (1 << super::tips::slot::LAND) == 0);
    // Coming into a landing zone asks for the landing hint once.
    view.vehicle = Some(Vehicle { flight: Flight::Flying, ..craft });
    assert!(super::tips::wanted(&view, false).wanted & (1 << super::tips::slot::LAND) != 0);
    assert!(super::tips::wanted(&view, true).wanted & (1 << super::tips::slot::LAND) == 0);
}

fn full_seated_catalog() -> (Catalog, OwnedUiSurface) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
          {"name":"group","values":["player1vehiclehealthbar"],"children":[
            {"name":"position","values":[0.027,0.925,0,"Viewport"]},
            {"name":"BarBitmap","values":["hull_bg"],"children":[
              {"name":"Bitmap","values":["bar_fill"]},{"name":"BitmapRect","values":[0.21,0.02,"Left","Top","Viewport"]},
              {"name":"color","values":[0,0,0]},{"name":"ZOrder","values":[255]}]},
            {"name":"BarBitmap","values":["hull_fill"],"children":[
              {"name":"Bitmap","values":["bar_fill"]},{"name":"BitmapRect","values":[0.20,0.015,"Left","Top","Viewport"]},
              {"name":"EventValue","values":["player1.vehicle.healthFraction"]},
              {"name":"EventColor","values":["player1.vehicle.healthColor"]},{"name":"ZOrder","values":[253]}]}
          ]},
          {"name":"group","values":["player1energybar"],"children":[
            {"name":"position","values":[0.038,0.951,0,"Viewport"]},
            {"name":"BarBitmap","values":["energy_fill"],"children":[
              {"name":"Bitmap","values":["energy_fill"]},{"name":"BitmapRect","values":[0.20,0.008,"Left","Top","Viewport"]},
              {"name":"EventValue","values":["player1.energyFraction"]},
              {"name":"color","values":[209,168,41]},{"name":"ZOrder","values":[253]}]}
          ]},
          {"name":"group","values":["player1weaponinformation"],"children":[
            {"name":"position","values":[0.01,0.94,0,"Viewport"]},
            {"name":"Model3D","values":["player1weapon1backdrop"],"children":[
              {"name":"Mesh","values":["test_plate_a"]},{"name":"position","values":[0.15,-0.10,0,"Viewport"]},{"name":"Scale","values":[0.36,0.36,0.36]}]},
            {"name":"Model3D","values":["player1weapon1mesh"],"children":[
              {"name":"MeshInfo","values":["test_prong"],"children":[{"name":"position","values":[0.14,-0.10,0,"Viewport"]},{"name":"Scale","values":[1,1,1]}]}]},
            {"name":"Model3D","values":["player1weapon1ammoInfinite"],"children":[
              {"name":"Mesh","values":["test_unlimited"]},{"name":"EventEnable","values":["player1.weapon1.ammoInfinite"]},
              {"name":"position","values":[0.03,-0.10,0,"Viewport"]},{"name":"Scale","values":[0.45,0.45,0.45]}]},
            {"name":"Model3D","values":["player1weapon2backdrop"],"children":[
              {"name":"Mesh","values":["test_plate_b"]},{"name":"position","values":[0.15,-0.17,0,"Viewport"]},{"name":"Scale","values":[0.36,0.36,0.36]}]},
            {"name":"Model3D","values":["player1weapon2mesh"],"children":[
              {"name":"MeshInfo","values":["test_spindle"],"children":[{"name":"position","values":[0.14,-0.17,0,"Viewport"]},{"name":"Scale","values":[1,1,1]}]}]},
            {"name":"Model3D","values":["player1weapon2ammoInfinite"],"children":[
              {"name":"Mesh","values":["test_unlimited"]},{"name":"EventEnable","values":["player1.weapon2.ammoInfinite"]},
              {"name":"position","values":[0.03,-0.17,0,"Viewport"]},{"name":"Scale","values":[0.45,0.45,0.45]}]}
          ]},
          {"name":"group","values":["player1reticule"],"children":[
            {"name":"position","values":[0.48,0.52,0,"Viewport"]},
            {"name":"Model3D","values":["player1reticule_shape"],"children":[{"name":"Mesh","values":["test_cross"]},{"name":"Scale","values":[0.32,0.32,0.32]}]},
            {"name":"BarSegmented","values":["player1weapon1heatbar"],"children":[
              {"name":"Rect","values":[0.09,0.12,"Center","Center","Viewport"]},{"name":"NumSegments","values":[10]},
              {"name":"AngleStart","values":[-150]},{"name":"AngleEnd","values":[150]},
              {"name":"EventValue","values":["player1.weapon1.heat"]},{"name":"EventColor","values":["player1.weapon1.heatcolor"]},
              {"name":"Segment","values":["Segment"],"children":[{"name":"Bitmap","values":["heat_seg"]},{"name":"BitmapRect","values":[0.01,0.01,"Center","Center","Viewport"]}]}]},
            {"name":"BarSegmented","values":["player1weapon1refire_leftbit"],"children":[
              {"name":"Rect","values":[0.09,0.12,"Center","Center","Viewport"]},{"name":"NumSegments","values":[5]},
              {"name":"AngleStart","values":[-180]},{"name":"AngleEnd","values":[-140]},
              {"name":"EventValue","values":["player1.weapon1.refire"]},{"name":"color","values":[214,13,23]},
              {"name":"Segment","values":["Segment"],"children":[{"name":"Bitmap","values":["refire1_seg"]},{"name":"BitmapRect","values":[0.01,0.01,"Center","Center","Viewport"]}]}]},
            {"name":"BarSegmented","values":["player1weapon2refirebar"],"children":[
              {"name":"Rect","values":[0.09,0.12,"Center","Center","Viewport"]},{"name":"NumSegments","values":[5]},
              {"name":"AngleStart","values":[-95]},{"name":"AngleEnd","values":[240]},
              {"name":"EventValue","values":["player1.weapon2.refire"]},{"name":"color","values":[132,42,18]},
              {"name":"Segment","values":["Segment"],"children":[{"name":"Bitmap","values":["refire2_seg"]},{"name":"BitmapRect","values":[0.01,0.01,"Center","Center","Viewport"]}]}]}
          ]},
          {"name":"group","values":["player1vehicleseatinggroup"],"children":[
            {"name":"position","values":[0.055,0.66,0,"Viewport"]},
            {"name":"FadeInTime","values":[0.4]},{"name":"FadeHoldTime","values":[3.0]},{"name":"fadeouttime","values":[0.75]},
            {"name":"VehicleSeating","values":["player1vehicleseating"],"children":[
              {"name":"Empty","values":["Empty"],"children":[{"name":"Mesh","values":["seat_empty_mesh"]},{"name":"position","values":[-0.023,0,0,"Viewport"]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.65]}]},
              {"name":"EmptyText","values":["EmptyText"],"children":[{"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]},
              {"name":"self","values":["Self"],"children":[{"name":"Mesh","values":["seat_player_mesh"]},{"name":"position","values":[-0.023,0,0,"Viewport"]},{"name":"Scale","values":[0.42,0.42,0.42]}]},
              {"name":"SelfText","values":["SelfText"],"children":[{"name":"TextFont","values":["gamefont_small"]}]},
              {"name":"Player","values":["Player"],"children":[{"name":"Mesh","values":["seat_player_mesh"]},{"name":"position","values":[-0.023,0,0,"Viewport"]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.65]}]},
              {"name":"PlayerText","values":["PlayerText"],"children":[{"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]},
              {"name":"AI","values":["AI"],"children":[{"name":"Mesh","values":["seat_cpu_mesh"]},{"name":"position","values":[-0.023,0,0,"Viewport"]},{"name":"Scale","values":[0.42,0.42,0.42]},{"name":"alpha","values":[0.85]}]},
              {"name":"AIText","values":["AIText"],"children":[{"name":"TextFont","values":["gamefont_tiny"]},{"name":"alpha","values":[0.65]}]}
            ]}
          ]},
          {"name":"BorderedBox","values":["player1tooltipsGroup"],"children":[
            {"name":"background","values":["test_border"]},{"name":"Border","values":[1,1]},
            {"name":"position","values":[0.5,0.96,0,"Viewport"]},{"name":"Rect","values":[0.57,0.05,"Center","Center","Viewport"]},
            {"name":"text","values":["player1tooltipsTEXT"],"children":[
              {"name":"TextFont","values":["gamefont_tiny"]},{"name":"EventText","values":["player1.tooltips"]}]}
          ]},
          {"name":"map","values":["player1map"],"children":[
            {"name":"position","values":[0.90,0.12,0,"Viewport"]},
            {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0,0,0.5,0.5]}]}
          ]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[
          {"name":"TransformNumberColor","values":["player1vehiclehealthcolor"],"children":[
            {"name":"EventInput","values":["player1.vehicle.healthFraction"]},
            {"name":"EventOutput","values":["player1.vehicle.healthColor"]},
            {"name":"NumberColor","values":[0.0,225,14,20]},
            {"name":"NumberColor","values":[0.24,225,14,20]},
            {"name":"NumberColor","values":[0.60,17,234,10]},
            {"name":"NumberColor","values":[1.0,17,234,10]}
          ]},
          {"name":"TransformNumberColor","values":["player1weapon1heatcolor"],"children":[
            {"name":"EventInput","values":["player1.weapon1.heat"]},
            {"name":"EventOutput","values":["player1.weapon1.heatcolor"]},
            {"name":"NumberColor","values":[0.0,72,155,59]},
            {"name":"NumberColor","values":[1.0,81,15,173]}
          ]}
        ]}"#.as_slice(),
    ).unwrap();
    let meshes = [
        ("test_plate_a", "mesh.backdrop1", 10),
        ("test_plate_b", "mesh.backdrop2", 11),
        ("test_prong", "mesh.lasers", 12),
        ("test_spindle", "mesh.missile", 13),
        ("test_unlimited", "mesh.inf", 14),
        ("test_cross", "mesh.ret", 15),
        ("seat_empty_mesh", "mesh.empty", 16),
        ("seat_player_mesh", "mesh.self", 17),
        ("seat_cpu_mesh", "mesh.ai", 18),
    ];
    let mut surface = OwnedUiSurface::default();
    for (mesh, key, tex) in meshes {
        catalog.meshes.insert(mesh.into(), key.into());
        catalog.bounds.insert(key.into(), [-0.2, -0.2, 0.2, 0.2]);
        surface.textures.insert(key.into(), tex);
        surface.assets[tex as usize] = bfe_render::interface::Asset {
            texture: 0,
            width: 64.,
            height: 64.,
            ready: true,
        };
    }
    for (key, tex) in [
        ("bar_fill", 20),
        ("energy_fill", 21),
        ("heat_seg", 22),
        ("refire1_seg", 23),
        ("refire2_seg", 24),
        ("test_border", 25),
        ("disc", 26),
        ("paper", 27),
    ] {
        surface.textures.insert(key.into(), tex);
        surface.assets[tex as usize] = bfe_render::interface::Asset {
            texture: 0,
            width: 80.,
            height: 50.,
            ready: true,
        };
    }
    catalog.push_language([
        (super::SWITCH_SEATS, "Switch seats"),
        (super::ENTER_VEHICLE, "Board cart [B]"),
        (super::ENTER_TURRET, "Use stand [T]"),
        ("ifs.controls.General.Land_Takeoff", "Take Off"),
        ("common.vehiclepositions.pilot", "Pilot"),
        ("common.vehiclepositions.gunner", "Port station"),
        ("common.vehiclepositions.copilot", "Second seat"),
    ]);
    (catalog, surface)
}

#[test]
fn every_seat_kind_and_on_foot_board_prompt_renders_across_all_three_themes() {
    let drawn = |s: &OwnedUiSurface, tex: u32| s.batch.draws.iter().filter(|d| d.texture == tex).map(|d| d.count / 6).sum::<usize>();
    let last_tint = |s: &OwnedUiSurface, tex: u32| -> [f32; 4] {
        let d = s.batch.draws.iter().rev().find(|d| d.texture == tex).expect("texture drawn");
        let q = (d.first + d.count) / 6 - 1;
        [s.batch.tint[q * 16], s.batch.tint[q * 16 + 1], s.batch.tint[q * 16 + 2], s.batch.tint[q * 16 + 3]]
    };
    let slot = |icon: &'static str, heat: Option<f32>, refire: Option<f32>| Slot {
        kind: SlotKind::Weapon,
        name: Caption::Literal("Cannon"),
        icon,
        changed_at: Some(590),
        rounds: None,
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: heat.map(|h| Gauge { value: Sample::steady(h), maximum: 1. }),
        overheated: false,
        refire: refire.map(|r| Gauge { value: Sample::steady(r), maximum: 1. }),
    };

    {
        let (catalog, mut surface) = full_seated_catalog();
        let mut screens = Screens::new(catalog);
        screens.takeoff_key = "SPACE".into();
        let mut base = super::screens_tests::view();
        base.tick = 600;
        base.mode = Mode::Other;

        // 1. Hover tank pilot: 2 seats, green hull bar, yellow energy bar, both weapon slots + heat + secondary refire + switch hint.
        let seats = [
            SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") },
            SeatRow { position: GUNNER_POSITION, occupant: Occupant::Empty, name: Caption::Literal("") },
        ];
        let mut v = base;
        v.vehicle = Some(Vehicle {
            hull: Gauge { value: Sample::steady(0.8), maximum: 1. },
            boost: Some(Gauge { value: Sample::steady(1.), maximum: 1. }),
            slots: [Some(slot("test_prong", Some(0.5), None)), Some(slot("test_spindle", None, Some(0.8)))],
            map_pose: Some(MapPose { map: [Sample::steady(0.5); 2], yaw: Sample::steady(0.), reach: None }),
            ..seat_view(&seats, Seat::Pilot, 590, 590)
        });
        surface.batch.begin();
        v.tooltip = Some((super::tips::slot::SWITCH_SEATS, 1.));
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        assert_eq!(drawn(&surface, 12), 1, "primary vehicle weapon");
        assert_eq!(drawn(&surface, 13), 1, "secondary vehicle weapon");
        assert_eq!(drawn(&surface, 14), 2, "both infinity discs");
        assert!(drawn(&surface, 22) >= 5, "heat segments");
        assert_eq!(drawn(&surface, 23), 0, "no primary refire");
        assert!(drawn(&surface, 24) >= 2, "secondary refire marks");
        assert_eq!(drawn(&surface, 21), 1, "energy bar");
        assert!(last_tint(&surface, 20)[1] > 0.7 && last_tint(&surface, 20)[0] < 0.1, "green healthy hull bar");
        assert_eq!(drawn(&surface, 25), 9, "switch-seats tooltip strip");

        // 2. Low-health hull turns red per player1vehiclehealthcolor ramp; gunner seat shows primary refire & AI pilot.
        let atte_seats = [
            SeatRow { position: PILOT_POSITION, occupant: Occupant::Ai, name: Caption::Literal("Trooper") },
            SeatRow { position: GUNNER_POSITION, occupant: Occupant::Player, name: Caption::Literal("Ally") },
            SeatRow { position: Caption::Key("common.vehiclepositions.copilot"), occupant: Occupant::Own, name: Caption::Literal("ref") },
        ];
        v.vehicle = Some(Vehicle {
            hull: Gauge { value: Sample::steady(0.2), maximum: 1. },
            boost: None,
            slots: [Some(slot("test_prong", None, Some(0.7))), None],
            ..seat_view(&atte_seats, Seat::Gunner, 590, 500)
        });
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        assert!(last_tint(&surface, 20)[0] > 0.7 && last_tint(&surface, 20)[1] < 0.1, "red damaged hull bar");
        assert_eq!(drawn(&surface, 21), 0, "no energy bar when hull has none");
        assert_eq!(drawn(&surface, 12), 1, "gunner primary weapon");
        assert_eq!(drawn(&surface, 13), 0, "no secondary weapon");
        assert!(drawn(&surface, 23) >= 2, "gunner primary refire bar");
        assert_eq!(drawn(&surface, 18), 1, "AI seat icon");
        assert_eq!(drawn(&surface, 17), 2, "player + own seat icons");

        // 3. Weaponless mount (tauntaun): hull + energy + seating chart, 0 weapon boxes, no switch hint.
        let mount = [SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") }];
        v.vehicle = Some(Vehicle {
            hull: Gauge { value: Sample::steady(1.), maximum: 1. },
            boost: Some(Gauge { value: Sample::steady(1.), maximum: 1. }),
            slots: [None, None],
            ..seat_view(&mount, Seat::Pilot, 590, 590)
        });
        surface.batch.begin();
        v.tooltip = None;
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        assert_eq!(drawn(&surface, 10), 0, "mount draws no weapon backdrop");
        assert_eq!(drawn(&surface, 25), 0, "single-seat mount shows no switch hint");

        // 4. Ground-map flyer (snowspeeder): takeoff prompt wins tooltip strip without overlapping switch-seats hint.
        v.vehicle = Some(Vehicle {
            hull: Gauge { value: Sample::steady(1.), maximum: 1. },
            boost: Some(Gauge { value: Sample::steady(0.6), maximum: 1. }),
            slots: [Some(slot("test_prong", None, None)), None],
            landing: Some(Caption::Key("ifs.controls.General.Land_Takeoff")),
            flight: Flight::None,
            ..seat_view(&seats, Seat::Pilot, 590, 590)
        });
        surface.batch.begin();
        v.tooltip = Some((super::tips::slot::TAKE_OFF, 1.));
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        assert_eq!(drawn(&surface, 25), 9, "single tooltip strip, no overlap");

        // 5. On-foot player near a vehicle sees Enter/Exit vehicle prompt in tooltip strip.
        let mut foot = base;
        foot.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: Gauge::default(),
            stamina: Gauge::default(),
            exhausted: false,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw: Sample::default(),
            slots: [None; 2],
            reticle: "",
        });
        foot.enter_prompt = Some(Caption::Key(super::ENTER_VEHICLE));
        foot.tooltip = Some((super::tips::slot::ENTER_VEHICLE, 1.));
        surface.batch.begin();
        screens.draw(&mut surface, &foot, [1024., 768.], 0.);
        assert_eq!(drawn(&surface, 25), 9, "on-foot board prompt border");
    }
}

#[test]
fn seated_hud_pins_edges_on_wide_screens_like_the_soldier_hud() {
    let (catalog, mut surface) = full_seated_catalog();
    let mut screens = Screens::new(catalog);
    let seats = [
        SeatRow { position: PILOT_POSITION, occupant: Occupant::Own, name: Caption::Literal("ref") },
        SeatRow { position: GUNNER_POSITION, occupant: Occupant::Empty, name: Caption::Literal("") },
    ];
    let mut v = super::screens_tests::view();
    v.tick = 600;
    v.mode = Mode::Other;
    v.vehicle = Some(Vehicle {
        hull: Gauge { value: Sample::steady(1.), maximum: 1. },
        boost: Some(Gauge { value: Sample::steady(1.), maximum: 1. }),
        slots: [None, None],
        map_pose: Some(MapPose { map: [Sample::steady(0.5); 2], yaw: Sample::steady(0.), reach: None }),
        ..seat_view(&seats, Seat::Pilot, 590, 590)
    });
    v.tooltip = Some((super::tips::slot::SWITCH_SEATS, 1.));
    let first_ndc_x = |s: &OwnedUiSurface, tex: u32| -> f32 {
        let d = s.batch.draws.iter().find(|d| d.texture == tex).expect("drawn");
        let q = d.first / 6;
        s.batch.position[q * 12]
    };
    let center_ndc_x = |s: &OwnedUiSurface, tex: u32| -> f32 {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for d in s.batch.draws.iter().filter(|d| d.texture == tex) {
            for q in d.first / 6..(d.first + d.count) / 6 {
                lo = lo.min(s.batch.position[q * 12]);
                hi = hi.max(s.batch.position[q * 12 + 6]);
            }
        }
        (lo + hi) * 0.5
    };

    for size in [[1280., 720.], [1920., 1080.], [2560., 1080.]] {
        surface.batch.begin();
        screens.draw(&mut surface, &v, size, 0.);
        // Bottom-left groups (hull bar 20, energy bar 21, seating chart 17) pin to left screen edge (ndc_x near -1).
        let edge_px = 0.05 * 1024. * (size[1] / 768.) / (size[0] * 0.5);
        for (name, tex) in [("hull", 20), ("energy", 21), ("seating", 17)] {
            let x = first_ndc_x(&surface, tex);
            assert!(x < -1. + edge_px as f32 * 2., "{size:?} {name} not left-pinned: ndc_x={x}");
        }
        // Bottom-center tooltip strip stays centered (ndc_x near 0).
        let tip_cx = center_ndc_x(&surface, 25);
        assert!(tip_cx.abs() < 0.02, "{size:?} tooltip not centered: {tip_cx}");
    }
}

fn on_foot() -> Body<'static> {
    Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    }
}

/// The neutral flag in the player's own hands, his scoring zone at `at` from the view.
fn flag_to_deliver(team: u8, at: [f32; 2], facing: f32) -> Flag<'static> {
    Flag {
        carrier_team: Some(team),
        carried_by_player: true,
        goal: true,
        bearing: Some(Bearing { at, facing, rise: 0., covered: false }),
        screen_distance: 15.,
        ..Flag::default()
    }
}

// The carrier of a one-flag battle's flag sees where he scores: over the zone while it is in view,
// else at the edge of the screen on its side, whichever team he is on. The other team's flag in his
// hands in a two-flag battle has no such mark.
#[test]
fn a_neutral_flags_carrier_is_shown_his_scoring_zone_in_view_and_at_the_edge() {
    let (catalog, mut surface) = flag_hud();
    surface.textures.insert("hud_target_flag_onscreen".into(), 950);
    let mut screens = Screens::new(catalog);
    let mut mark = |team: u8, flag: Flag<'static>| {
        let flags = [flag];
        let view = BattleView { team, mode: Mode::OneFlag, body: Some(on_foot()), flags: &flags, ..super::screens_tests::view() };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let quads: Vec<usize> = surface.batch.draws.iter().filter(|d| d.texture == 950).flat_map(|d| d.first / 6..(d.first + d.count) / 6).collect();
        assert!(quads.len() <= 1, "one mark at most");
        quads.first().map(|&q| {
            let corners: [[f32; 2]; 4] = std::array::from_fn(|corner| plane_corner(&surface, q, corner));
            let tint: [f32; 3] = std::array::from_fn(|i| surface.batch.tint[q * 16 + i]);
            ([0, 1].map(|axis| corners.iter().map(|c| c[axis]).sum::<f32>() / 4.), tint)
        })
    };
    for team in [7, 12] {
        let (at, tint) = mark(team, flag_to_deliver(team, [0.5, 0.], 0.9)).expect("the zone in view");
        assert!((at[0] - 768.).abs() < 1. && (at[1] - 364.).abs() < 1., "the triangle stands on the zone: {at:?}");
        assert_eq!(tint, [1., 0.85, 0.25], "gold for either team");
        let (right, _) = mark(team, flag_to_deliver(team, [4., 0.], 0.3)).expect("out of view to the right");
        assert!((right[0] - 972.8).abs() < 1. && (right[1] - 384.).abs() < 1., "{right:?}");
        let (left, _) = mark(team, flag_to_deliver(team, [-0.4, 0.], -0.8)).expect("behind on the left");
        assert!((left[0] - 51.2).abs() < 1., "{left:?}");
        let theirs = Flag { team: 19 - team, goal: false, bearing: None, screen: Some([0.5; 2]), ..flag_to_deliver(team, [0.; 2], 1.) };
        assert_eq!(mark(team, theirs), None, "a two-flag carrier");
        // The headset draws it at each eye's own point, and nothing while the zone is out of its view.
        let worn = Flag { bearing: None, screen: Some([0.75, 0.5]), ..flag_to_deliver(team, [0.; 2], 1.) };
        assert!((mark(team, worn).expect("in the headset's view").0[0] - 768.).abs() < 1.);
        assert_eq!(mark(team, Flag { screen: None, ..worn }), None);
    }
}

// The strip quads of one frame with the instruction, the hints and the prompts of a player on foot.
fn strip_quads(screens: &mut Screens, surface: &mut OwnedUiSurface, view: &BattleView<'_>) -> usize {
    surface.batch.begin();
    screens.draw(surface, view, [1024., 768.], 0.);
    surface.batch.draws.iter().filter(|d| d.texture == 25).map(|d| d.count / 6).sum()
}

// The instruction comes with the flag, goes after a while, and comes again with the next flag. It
// shows with the control hints switched off.
#[test]
fn a_neutral_flags_carrier_is_told_once_where_to_take_it() {
    let (catalog, mut surface) = full_seated_catalog();
    let mut screens = Screens::new(catalog);
    screens.tooltips = false;
    // Every sixth tick of a stretch is drawn; the strip as its last frame has it.
    let mut told = |ticks: std::ops::RangeInclusive<u32>, flags: &[Flag<'static>]| {
        ticks.step_by(6).fold(0, |_, tick| {
            let view = BattleView { tick, mode: Mode::OneFlag, body: Some(on_foot()), flags, ..super::screens_tests::view() };
            strip_quads(&mut screens, &mut surface, &view)
        })
    };
    let mine = [flag_to_deliver(7, [0.; 2], 1.)];
    let mate = [Flag { carrier_team: Some(7), ..Flag::default() }];
    let fallen = [Flag { dropped: true, ..Flag::default() }];
    let theirs = [Flag { team: 12, goal: false, bearing: None, ..mine[0] }];
    assert_eq!(told(600..=660, &theirs), 0, "a two-flag carrier is told nothing");
    assert_eq!(told(1_002..=1_062, &mine), 9, "the strip a second after he took it");
    assert_eq!(told(1_068..=1_440, &mine), 9, "still there seven seconds after");
    assert_eq!(told(1_446..=1_500, &mine), 0, "gone after eight");
    // A team mate has it, then it lies on the ground: he is not told.
    assert_eq!(told(1_506..=1_560, &mate), 0);
    assert_eq!(told(1_566..=1_620, &fallen), 0);
    assert_eq!(told(1_626..=1_686, &mine), 9, "told again when he takes it up again");
    // Scored: the flag is home and nobody has it.
    assert_eq!(told(1_692..=1_692, &[Flag::default()]), 0, "gone at once with the flag");
}

// The instruction and a control hint never pass each other by: the hint keeps its time while the
// instruction shows, and the instruction keeps its own while a prompt has the strip.
#[test]
fn a_flag_carriers_instruction_and_a_control_hint_are_each_shown_in_full() {
    use super::tips::{slot::TAKE_OFF, Hints, Tips};
    let (catalog, mut surface) = full_seated_catalog();
    let mut screens = Screens::new(catalog);
    let mut tips = Tips::default();
    let mut wanted = Hints::default();
    wanted.want(TAKE_OFF);
    let mine = [flag_to_deliver(7, [0.; 2], 1.)];
    // Ticks of a hint shown in full with the flag taken two seconds after it came.
    let mut hint = 0;
    let mut told = 0;
    for tick in 1_000..3_000 {
        let flags: &[Flag<'static>] = if tick < 1_120 { &[] } else { &mine };
        let bare = BattleView { tick, mode: Mode::OneFlag, body: Some(on_foot()), flags, ..super::screens_tests::view() };
        let waits = screens.hint_steps(&bare, 1) == 0;
        tips.advance(true, wanted, screens.hint_steps(&bare, 1));
        let view = BattleView { tooltip: tips.strip(), ..bare };
        let quads = strip_quads(&mut screens, &mut surface, &view);
        assert!(quads <= 9, "one text on the strip on tick {tick}");
        if waits { told += 1; } else if view.tooltip.is_some_and(|(_, opacity)| opacity >= 1.) { hint += 1; }
    }
    assert!((478..=483).contains(&told), "eight seconds of the instruction: {told}");
    // Eight seconds of the hint less its quarter second fade.
    assert!((460..=482).contains(&hint), "the hint's own time: {hint}");

    // A prompt he must answer holds the strip first; so does boarding with the full map open.
    for (prompt, map) in [(super::CHANGE_UNIT, false), (super::ENTER_VEHICLE, true)] {
        let mut screens = Screens::new(full_seated_catalog().0);
        if map { screens.toggle_map(); }
        let view = |tick, enter_prompt| BattleView { tick, mode: Mode::OneFlag, body: Some(on_foot()), flags: &mine, enter_prompt, ..super::screens_tests::view() };
        for tick in 100..1_000 { strip_quads(&mut screens, &mut surface, &view(tick, Some(Caption::Key(prompt)))); }
        assert_eq!(screens.hint_steps(&view(1_000, None), 1), 0, "not a tick of it has passed behind {prompt}");
        let shown = (1_000..2_000).filter(|&tick| {
            strip_quads(&mut screens, &mut surface, &view(tick, None));
            screens.hint_steps(&view(tick, None), 1) == 0
        }).count();
        assert!((478..=483).contains(&shown), "all of it after {prompt}: {shown}");
    }
}

// The time a scoreboard or a menu hides the battle's screen is not taken from the instruction, and a
// flag dropped and taken again behind one brings it afresh.
#[test]
fn a_flag_carriers_instruction_keeps_its_time_behind_a_scoreboard() {
    let (catalog, mut surface) = full_seated_catalog();
    let mut screens = Screens::new(catalog);
    let mine = [flag_to_deliver(7, [0.; 2], 1.)];
    // One frame: observed always, drawn unless hidden. Whether the instruction still has time left.
    let mut frame = |tick: u32, carrying: bool, hidden: bool| {
        let flags: &[Flag<'static>] = if carrying { &mine } else { &[] };
        let view = BattleView { tick, mode: Mode::OneFlag, body: Some(on_foot()), flags, ..super::screens_tests::view() };
        screens.observe_flag_goal(carrying);
        let quads = if hidden { 0 } else { strip_quads(&mut screens, &mut surface, &view) };
        (screens.hint_steps(&view, 1) == 0, quads)
    };
    // The board is up for half of every two seconds.
    let hidden = |tick: u32| tick % 120 >= 60;
    let shown = (1_200..4_800).filter(|&tick| frame(tick, true, hidden(tick)).0 && !hidden(tick)).count();
    // Eight seconds, and a frame each time the board goes.
    assert!((478..=492).contains(&shown), "eight seconds in sight: {shown}");
    assert_eq!(frame(4_800, true, false), (false, 0), "all of it told");

    // Behind the board he keeps the flag: nothing new to tell.
    for tick in 4_801..5_000 { frame(tick, true, true); }
    assert_eq!(frame(5_000, true, false), (false, 0));
    // Behind the board he drops it and takes it up again.
    for tick in 5_001..5_200 { frame(tick, !(5_050..5_060).contains(&tick), true); }
    let again = (5_200..6_000).filter(|&tick| frame(tick, true, false).0).count();
    assert!((478..=483).contains(&again), "told in full: {again}");
    for tick in 6_000..6_010 { frame(tick, tick != 6_005, true); }
    for tick in 6_010..6_070 { frame(tick, true, false); }
    assert_eq!(frame(6_070, true, false), (true, 9), "on the strip a second after the board goes");
}

// A locked target's own mark at the edge of the screen does not cover the pointer to the scoring
// zone: where the two would meet, the pointer stands further in on the same line.
#[test]
fn a_lock_and_the_small_map_leave_the_pointer_to_the_scoring_zone_in_sight() {
    let (mut catalog, mut surface) = flag_hud();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[
          {"name":"position","values":[940,85]}
        ]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    surface.textures.insert("hud_target_flag_onscreen".into(), 950);
    let mut screens = Screens::new(catalog);
    let mut pointer = |zone: [f32; 2], lock: Option<Target<'static>>| {
        let flags = [flag_to_deliver(7, zone, 0.3)];
        let view = BattleView { mode: Mode::OneFlag, body: Some(on_foot()), flags: &flags, locked: lock, ..super::screens_tests::view() };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let q = quad(&surface, 950);
        let corners: [[f32; 2]; 4] = std::array::from_fn(|corner| plane_corner(&surface, q, corner));
        [0, 1].map(|axis| corners.iter().map(|c| c[axis]).sum::<f32>() / 4.)
    };
    let lock = |at: [f32; 2]| Some(Target { bearing: Some(Bearing { at, facing: 0.3, rise: 0., covered: false }), ..Target::default() });
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1. && (a[1] - b[1]).abs() < 1.;
    assert!(close(pointer([4., 0.], None), [972.8, 384.]), "alone");
    let [x, y] = pointer([4., -4.], None);
    assert!((x - 940.).hypot(y - 85.) > 107., "clear of the small map");
    assert!(x > 512. && ((x - 512.) * 0.75 - (384. - y)).abs() < 1., "same bearing");
    assert!(close(pointer([4., 0.], lock([4., 0.])), [870.4, 384.]), "the same way");
    assert!(close(pointer([0., -4.], lock([0., -4.])), [512., 115.2]), "both above");
    assert!(close(pointer([4., 0.], lock([-4., 0.])), [972.8, 384.]), "the other side");
    assert!(close(pointer([4., 0.], lock([0.2, 0.1])), [972.8, 384.]), "a lock in view");
    let far = lock([4., 0.]).map(|t| Target { person: true, range: 600., ..t });
    assert!(close(pointer([4., 0.], far), [972.8, 384.]), "a lock too far to be marked");
}

// Out of the small map's range the script's markers are not shown, but the zone the player takes a
// flag to rests on the rim.
#[test]
fn the_carriers_scoring_zone_rests_on_the_small_maps_rim() {
    let (catalog, mut surface) = flag_hud();
    let mut screens = Screens::new(catalog);
    let mut place = |at: f32, goal: bool| {
        let markers = [Marker { map: [Sample::steady(at), Sample::steady(0.5)], icon: "pennant_map", size: 0.5, color: [1., 1., 0., 1.], goal }];
        let view = BattleView { mode: Mode::OneFlag, body: Some(on_foot()), markers: &markers, ..super::screens_tests::view() };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        let quad = surface.batch.draws.iter().find(|d| d.texture == 908 && d.count > 0).map(|d| d.first / 6);
        quad.map(|q| { let [a, b] = [0, 3].map(|corner| plane_corner(&surface, q, corner)); [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.] })
    };
    assert_eq!(place(0.98, false), None, "another marker");
    let near = place(0.98, true).expect("on the rim");
    let far = place(8., true).expect("on the rim");
    assert!((near[0] - far[0]).abs() < 0.1 && (near[1] - far[1]).abs() < 0.1, "the rim, however far: {near:?} {far:?}");
    assert_eq!(place(0.5, true), place(0.5, false), "in range, where it lies");
    assert_ne!(place(0.5, true), Some(far));
}

// A zone keeps its bearing on every diagonal, even with an uneven chart and crop.
#[test]
fn the_small_map_of_a_chart_that_is_not_square_keeps_the_pilots_ahead_and_sides() {
    let (_, mut surface) = flag_hud();
    let half = [1_000_f32, 500.];
    // Degrees to the right of straight up at which a zone stands, `at` metres from the pilot.
    let mut shown = |cut: &str, reach: Option<[f32; 2]>, yaw: f32, at: [f32; 2]| {
        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(
            format!(r#"{{"file":"1playerhud","entries":[{{"name":"map","values":["player1map"],"children":[
                {{"name":"position","values":[230,170]}},
                {{"name":"BackdropSmall","values":["BackdropSmall"],"children":[{{"name":"MASK","values":["disc"]}},{{"name":"texcoords","values":[{cut}]}}]}}]}}]}}"#).as_bytes(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
        ).unwrap();
        let mut screens = Screens::new(catalog);
        let mut mark = |at: [f32; 2]| {
            let map = std::array::from_fn(|i| Sample::steady(0.5 + at[i] / (2. * half[i])));
            let markers = [Marker { map, icon: "pennant_map", size: 0.5, color: [1.; 4], goal: true }];
            let pose = MapPose { map: [Sample::steady(0.5); 2], yaw: Sample::steady(yaw), reach };
            let vehicle = Vehicle { map_pose: Some(pose), ground: None, ..seat_view(&[], Seat::Pilot, 0, 0) };
            let view = BattleView { mode: Mode::OneFlag, vehicle: Some(vehicle), markers: &markers, ..super::screens_tests::view() };
            surface.batch.begin();
            screens.draw(&mut surface, &view, [1024., 768.], 0.);
            quads_of(&surface, 908)[0].0
        };
        let (own, zone) = (mark([0.; 2]), mark(at));
        (zone[0] - own[0]).atan2(own[1] - zone[1]).to_degrees()
    };
    let even = "0.1,0.1,0.6,0.6";
    // Turned by the bare heading, as a two-flag battle's map is: a zone dead ahead on the diagonal
    // stands 18.4 degrees to the right, and one 5.2 degrees to the left stands 14 to the right.
    let diagonal = std::f32::consts::FRAC_PI_4;
    assert!((shown(even, None, diagonal, [100., 100.]) - 18.435).abs() < 0.1);
    assert!((shown(even, None, diagonal, [120., 100.]) - 14.036).abs() < 0.1);
    assert!(shown(even, Some(half), diagonal, [100., 100.]).abs() < 0.1);
    assert!(shown(even, Some(half), diagonal, [120., 100.]) < -1., "to the left");
    assert!(shown(even, Some(half), diagonal, [100., 120.]) > 1., "to the right");
    for cut in [even, "0.1,0.1,0.6,0.35", "0.1,0.1,0.35,0.6"] {
        for quarter in 0..8 {
            let yaw = quarter as f32 * diagonal;
            // A greater yaw lies to the left.
            let toward = |left: f32| { let (sin, cos) = (yaw + left).sin_cos(); [60. * sin, 60. * cos] };
            let ahead = shown(cut, Some(half), yaw, toward(0.));
            assert!(ahead.abs() < 0.1, "{cut}, heading {quarter}: {ahead}");
            for side in [0.09, 1., 1.4, 1.7, 2., 3.] {
                let (left, right) = (shown(cut, Some(half), yaw, toward(side)), shown(cut, Some(half), yaw, toward(-side)));
                let degrees = side.to_degrees();
                assert!((left + degrees).abs() < 0.1 && (right - degrees).abs() < 0.1,
                    "{cut}, heading {quarter}, {degrees} degrees to a side: {left} {right}");
            }
        }
    }
    // Where both axes have one scale the heading is the bare one.
    for quarter in 0..8 {
        let yaw = quarter as f32 * diagonal + 0.3;
        let (plain, same) = (shown(even, None, yaw, [60., 20.]), shown(even, Some([800.; 2]), yaw, [60., 20.]));
        assert!((plain - same).abs() < 0.1, "{plain} {same}");
    }
}

// The full map keeps north up, and the pilot's pointer on it its own heading.
#[test]
fn a_chart_that_is_not_square_leaves_the_full_map_as_it_was() {
    let (catalog, mut surface) = flag_hud();
    let mut screens = Screens::new(catalog);
    screens.toggle_map();
    let mut drawn = |reach| {
        let pose = MapPose { map: [Sample::steady(0.6); 2], yaw: Sample::steady(0.8), reach };
        let vehicle = Vehicle { map_pose: Some(pose), ground: None, ..seat_view(&[], Seat::Pilot, 0, 0) };
        let view = BattleView { mode: Mode::OneFlag, vehicle: Some(vehicle), ..super::screens_tests::view() };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        surface.batch.position[..surface.batch.count * 12].to_vec()
    };
    assert_eq!(drawn(None), drawn(Some([1_000., 500.])));
}

#[test]
fn the_scripts_markers_draw_on_the_small_map_in_their_colour() {
    {
        let (catalog, mut surface) = flag_hud();
        let mut screens = Screens::new(catalog);
        let mut base = super::screens_tests::view();
        base.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: Gauge::default(),
            stamina: Gauge::default(),
            exhausted: false,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw: Sample::default(),
            slots: [None; 2],
            reticle: "",
        });
        let markers = [Marker { map: [Sample::steady(0.52); 2], icon: "pennant_map", size: 0.9, color: [1., 1., 0., 1.], goal: false }];
        let view = BattleView { markers: &markers, ..base };
        surface.batch.begin();
        screens.draw(&mut surface, &view, [1024., 768.], 0.);
        assert!(surface.batch.draws.iter().any(|d| d.texture == 908 && d.count > 0), "the marker's picture");
        surface.batch.begin();
        screens.draw(&mut surface, &base, [1024., 768.], 0.);
        assert!(!surface.batch.draws.iter().any(|d| d.texture == 908 && d.count > 0), "no marker, no picture");
    }
}

#[test]
fn the_capture_icon_drains_the_owner_and_flashes_a_contesting_team_at_the_right_edge() {
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("hud_flag_timer".into(), 900);
    let mut screens = Screens::new(Catalog::default());
    let mut v = super::screens_tests::view();
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None; 2],
        reticle: "",
    });
    let quads = |s: &OwnedUiSurface| -> Vec<usize> {
        s.batch.draws.iter().filter(|d| d.texture == 900).flat_map(|d| d.first / 6..(d.first + d.count) / 6).collect()
    };
    let tint = |s: &OwnedUiSurface, q: usize| -> [f32; 3] { std::array::from_fn(|i| s.batch.tint[q * 16 + i]) };
    let uv = |s: &OwnedUiSurface, q: usize| -> [f32; 4] {
        let u = &s.batch.uv[q * 8..q * 8 + 8];
        [u[0], u[1], u[6], u[7]]
    };
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01;
    let red = [223. / 255., 32. / 255., 32. / 255.];
    let blue = [1. / 255., 86. / 255., 213. / 255.];
    let grey = [192. / 255.; 3];

    // No post held against him: nothing.
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(quads(&surface).is_empty());

    // An enemy post (team 12) a quarter neutralised: grey over the top quarter, red below.
    v.capture = Some(Capture { share: 0.25, team: 12, contested: None });
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    let q = quads(&surface);
    assert_eq!(q.len(), 2);
    assert!(close(plane_corner(&surface, q[0], 0), [896.75, 350.75]), "{:?}", plane_corner(&surface, q[0], 0));
    assert!(close(plane_corner(&surface, q[0], 3), [969.25, 368.875]), "{:?}", plane_corner(&surface, q[0], 3));
    assert!(close(plane_corner(&surface, q[1], 3), [969.25, 423.25]), "{:?}", plane_corner(&surface, q[1], 3));
    assert_eq!(uv(&surface, q[0]), [0., 0., 1., 0.25]);
    assert_eq!(uv(&surface, q[1]), [0., 0.25, 1., 1.]);
    assert_eq!(tint(&surface, q[0]), grey.map(|c| c as f32));
    assert_eq!(tint(&surface, q[1]), red.map(|c| c as f32));

    // A neutral post his team (7) is taking while team 12 stands in it too: the grey part takes
    // team 12's colour every other half second.
    v.capture = Some(Capture { share: 0.5, team: 7, contested: Some(12) });
    for (tick, top) in [(9, grey), (30, red)] {
        v.tick = tick;
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let q = quads(&surface);
        assert_eq!(q.len(), 2);
        assert_eq!(tint(&surface, q[0]), top.map(|c| c as f32), "tick {tick}");
        assert_eq!(tint(&surface, q[1]), blue.map(|c| c as f32), "tick {tick}");
    }

    // Dead or seated: none.
    v.body = None;
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(quads(&surface).is_empty());
}

// A text that breaks at words goes on over a second line when it is wider than its box, the two
// lines centred in the box as one block; a text that fits keeps its one line at the centre.
#[test]
fn a_word_breaking_text_wraps_inside_its_box_and_centres_the_block() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"text","values":["strip"],"children":[
            {"name":"position","values":[300,500]},{"name":"TextBox","values":[0.1,0.1]},
            {"name":"TextBreak","values":["Word"]},{"name":"TextAlignment","values":["Center","Center"]},
            {"name":"TextFont","values":["gamefont_tiny"]},{"name":"EventText","values":["player1.tooltips"]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let take_off = super::tips::DEFS[super::tips::slot::TAKE_OFF].text;
    let steer = super::tips::DEFS[super::tips::slot::STEER].text;
    catalog.push_language([(take_off, "aa"), (steer, "aaaa bbbb cccc dddd")]);
    let mut screens = Screens::new(catalog);
    let rows = |screens: &mut Screens, slot: usize| {
        let mut surface = OwnedUiSurface::default();
        for glyph in surface.fonts[0].glyphs.values_mut() {
            glyph.page = 971;
            glyph.advance = 6.;
        }
        let v = BattleView { tooltip: Some((slot, 1.)), ..super::screens_tests::view() };
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let mut tops: Vec<f32> = surface.batch.draws.iter().filter(|d| d.texture == 971)
            .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
            .map(|q| plane_corner(&surface, q, 0)[1].round())
            .collect();
        tops.sort_by(f32::total_cmp);
        tops.dedup();
        tops
    };
    let one = rows(&mut screens, super::tips::slot::TAKE_OFF);
    let two = rows(&mut screens, super::tips::slot::STEER);
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(two.len(), 2, "{two:?}");
    // The two-line block is centred where the single line is.
    let middle = (two[0] + two[1]) * 0.5;
    assert!((middle - one[0]).abs() <= 1., "{two:?} around {one:?}");
}

// Every hint of the game's table fits the strip's glyph budget whole: none is cut.
#[test]
fn the_longest_hint_is_drawn_whole() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"text","values":["strip"],"children":[
            {"name":"position","values":[300,500]},{"name":"TextBox","values":[0.5,0.0875]},
            {"name":"TextBreak","values":["Word"]},{"name":"TextFont","values":["gamefont_tiny"]},
            {"name":"EventText","values":["player1.tooltips"]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    // An invented sentence as long as the game's longest hint (over a hundred glyphs).
    let long = "Wave the lantern twice: hold [K] and tap [L], or press [M] three times, then [N] to steady it again now.";
    let steer = super::tips::DEFS[super::tips::slot::STEER].text;
    catalog.push_language([(steer, long)]);
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for glyph in surface.fonts[0].glyphs.values_mut() {
        glyph.page = 981;
        glyph.advance = 4.;
    }
    let v = BattleView { tooltip: Some((super::tips::slot::STEER, 1.)), ..super::screens_tests::view() };
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    let drawn: usize = surface.batch.draws.iter().filter(|d| d.texture == 981).map(|d| d.count / 6).sum();
    // Every glyph, the test font drawing spaces too, but for a space at a line break.
    assert!(drawn + 2 >= long.chars().count() && drawn <= long.chars().count(), "{drawn} of {}", long.chars().count());
}

#[test]
fn headset_radar_marks_the_disc_and_contacts_without_changing_the_mission_batch() {
    use bfe_render::interface::{Anchor, Instrument};
    let build = |tracked| {
        let (mut screens, mut surface, mut view) = radar();
        surface.batch.track_anchors = tracked;
        let contact = Contact {
            yaw: None,
            post_number: None,
            post_attacker: None,
            icon_scale: 1.,
            subject: Subject::default(),
            team: 12,
            map: [0.625, 0.5].map(Sample::steady),
            icon: "contact",
        };
        view.contacts = std::slice::from_ref(&contact);
        screens.draw(&mut surface, &view, [1920., 1080.], 0.);
        surface.batch
    };
    let flat = build(false);
    let tracked = build(true);
    assert!(flat.anchors.is_empty());
    assert_eq!(flat.draws, tracked.draws);
    assert_eq!(flat.position, tracked.position);
    assert_eq!(flat.uv, tracked.uv);
    assert_eq!(flat.mask_uv, tracked.mask_uv);
    assert_eq!(flat.tint, tracked.tint);
    let (range, _) = tracked.anchors.iter().find(|(_, tag)| {
        *tag == Anchor::Instrument(Instrument::Radar, [1920. / (1080. / 768.), 768.])
    }).unwrap();
    let contact = tracked.draws.iter().find(|d| d.texture == 805).unwrap();
    assert!(range.contains(&(contact.first / 6)));
    assert!(tracked.anchors.windows(2).all(|a| a[0].0.end <= a[1].0.start));
}

#[test]
fn tactical_map_toggles_in_ground_and_space_battles_without_rotating_or_zooming_the_chart() {
    use bfe_render::interface::{Anchor, Instrument};
    for mode in [Mode::Other, Mode::SpaceAssault] {
        let (mut screens, mut surface, base) = radar();
        surface.batch.track_anchors = true;
        let contact = Contact {
            yaw: None,
            post_number: None,
            post_attacker: None,
            icon_scale: 1.,
            subject: Subject::default(), team: base.team,
            map: [0.9, 0.5].map(Sample::steady), icon: "contact",
        };
        let mut view = BattleView { mode, contacts: std::slice::from_ref(&contact), ..base };
        let size = [1920., 1080.];
        for expanded in [false, true, false, true] {
            surface.batch.begin();
            screens.draw(&mut surface, &view, size, 0.);
            let marked = |kind| surface.batch.anchors.iter().any(|(_, tag)| {
                matches!(tag, Anchor::Instrument(role, _) if *role == kind)
            });
            assert_eq!(marked(Instrument::Radar), !expanded && mode != Mode::SpaceAssault);
            assert_eq!(marked(Instrument::TacticalMap), expanded);
            assert_eq!(surface.batch.draws.iter().any(|d| d.texture == 805), expanded);
            if expanded {
                let quads = window_quads(&surface, size);
                let [left, top, right, bottom] = quads[quad(&surface, 800)];
                assert!(((right - left) - (bottom - top)).abs() < 0.01);
                assert!(((left + right) / 2. - 450.).abs() < 0.01);
                let [x, _, x2, _] = quads[quad(&surface, 805)];
                assert!(((x + x2) / 2. - (left + 0.9 * (right - left))).abs() < 0.01);
                let body = view.body.as_mut().unwrap();
                body.map = [0.4, 0.6].map(Sample::steady);
                body.yaw = Sample::steady(1.);
            }
            screens.toggle_map();
        }
        screens.toggle_map();
        screens.close_map();
        surface.batch.begin();
        screens.draw(&mut surface, &view, size, 0.);
        assert!(!surface.batch.draws.iter().any(|d| d.texture == 805));
    }
}
