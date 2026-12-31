use super::*;
use crate::OwnedUiSurface;
use bfe_render::hud_model2::{catalog::Catalog, Layout};

fn team(id: u8) -> Team<'static> {
    Team {
        id,
        name: Caption::Literal("Cedar"),
        icon: "cedar",
        score: 12,
        target: Some(24),
        reinforcements: None,
        show_score: true,
        bleed: 0.,
    }
}

pub(super) fn view() -> BattleView<'static> {
    BattleView {
        tick: 9,
        phase: Phase::Playing,
        mode: Mode::HeroAssault,
        player: 4,
        team: 7,
        map_name: Caption::Literal("Marsh"),
        map_image: "paper",
        teams: [team(7), team(12)],
        body: None,
        health_tick: None,
        hurt_at: None,
        vehicle: None,
        aim: Aim::default(),
        target: None,
        locked: None,
        homing: [None; 2],
        missile: None,
        contacts: &[],
        systems: &[],
        objectives: &[],
        timers: &[],
        end_timer: None,
        events: &[],
        scores: &[],
        leaving: false,
        flags: &[],
        markers: &[],
        hero_offer: None,
        names: &[],
        enter_prompt: None,
        capture: None,
        tooltip: None,
        jet: None,
    }
}
fn draws(s: &mut Screens, v: &BattleView<'_>, f: f32) -> (Vec<f32>, Vec<f32>) {
    let mut surface = OwnedUiSurface::default();
    s.draw(&mut surface, v, [1024., 768.], f);
    let n = surface.batch.count;
    (
        surface.batch.position[..n * 12].to_vec(),
        surface.batch.tint[..n * 16].to_vec(),
    )
}

#[test]
fn targeted_messages_expire_on_the_tick_and_drawing_does_not_consume_them() {
    let mut v = view();
    let layout=Layout::read(&br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["feed"],"children":[{"name":"Rect","values":[400,80]},{"name":"EventText","values":["player1.message"]}]}]}"#[..],
        &br#"{"file":"hudtransforms","entries":[]}"#[..]).unwrap();
    let mut catalog = Catalog::default();
    catalog.layout = layout;
    let mut screens = Screens::new(catalog);
    let initial = draws(&mut screens, &v, 0.);
    let message = Event {
        sequence: 3,
        until_tick: 10,
        audience: Audience::Team(12),
        message: Message::Notice(Caption::Literal("Rain")),
    };
    v.events = std::slice::from_ref(&message);
    assert_eq!(initial, draws(&mut screens, &v, 0.5));
    let visible = Event {
        audience: Audience::Player(4),
        ..message
    };
    v.events = std::slice::from_ref(&visible);
    let with = draws(&mut screens, &v, 0.5);
    assert_ne!(initial, with);
    assert_eq!(with, draws(&mut screens, &v, 0.9));
    v.tick = 10;
    assert_eq!(initial, draws(&mut screens, &v, 0.));
}

#[test]
fn the_spawn_phase_leaves_the_screen_to_the_launcher_and_the_end_is_black() {
    let mut screens = Screens::new(Catalog::default());
    let mut v = view();
    v.phase = Phase::Spawn;
    assert_eq!(draws(&mut screens, &v, 0.5).0.len(), 0);
    // The boards draw over the end's black: one quad, opaque.
    v.phase = Phase::Ended(Outcome::Draw);
    let (corners, tint) = draws(&mut screens, &v, 0.5);
    assert_eq!(corners.len(), 12);
    assert_eq!(&tint[..4], [0., 0., 0., 1.]);
}

#[test]
fn a_take_off_hint_names_the_pilots_own_key_in_the_games_words() {
    for pattern in ["Lift: [SPACE]", "Décoller [ESPACE]"] {
        check_takeoff_hint(pattern);
    }
}

fn check_takeoff_hint(pattern: &str) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"text","values":["hint"],"children":[
            {"name":"position","values":[200,600]},{"name":"TextBox","values":[0.4,0.05]},
            {"name":"EventText","values":["player1.tooltips"]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    catalog.push_language([(super::tips::DEFS[super::tips::slot::TAKE_OFF].text, pattern)]);
    let mut screens = Screens::new(catalog);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'Q', 912), (b'J', 913), (b'S', 914)] {
        surface.fonts[1]
            .glyphs
            .get_mut(&u16::from(ch))
            .unwrap()
            .page = page;
    }
    // The bound key in place of the game's; with none bound, the game's own words.
    for (key, expected) in [("Q", [true, false, false]), ("J", [false, true, false]), ("", [false, false, true])] {
        let v = BattleView { tooltip: Some((super::tips::slot::TAKE_OFF, 1.)), ..view() };
        screens.takeoff_key = key.to_owned();
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 1.);
        assert_eq!([912, 913, 914].map(|id| surface.batch.draws.iter().any(|d| d.texture == id)), expected, "{key}");
    }
}

// Switched off, the strip is empty on the HUD and over the large map, whichever hint wants it;
// the leaving warning stays. Switched on again, the hints are back.
#[test]
fn switched_off_tooltips_clear_the_strip_and_keep_the_leaving_warning() {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"text","values":["hint"],"children":[
            {"name":"position","values":[200,600]},{"name":"TextBox","values":[0.4,0.05]},
            {"name":"EventText","values":["player1.tooltips"]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    catalog.push_language([
        (super::tips::DEFS[super::tips::slot::SPRINT].text, "Q"),
        (super::ENTER_VEHICLE, "Q"),
        (super::CHANGE_UNIT, "Q"),
        (super::playing::LEAVING_KEY, "J"),
    ]);
    let mut screens = Screens::new(catalog);
    assert!(screens.tooltips, "on by default");
    let mut surface = OwnedUiSurface::default();
    for font in &mut surface.fonts {
        for (ch, page) in [(b'Q', 912), (b'J', 913)] {
            if let Some(glyph) = font.glyphs.get_mut(&u16::from(ch)) {
                glyph.page = page;
            }
        }
    }
    let body = Body {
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
    };
    let sprint = Some((super::tips::slot::SPRINT, 1.));
    for _ in 0..2 {
        for on in [true, false, true] {
            screens.tooltips = on;
            for (tooltip, prompt) in [(sprint, None), (sprint, Some(super::ENTER_VEHICLE)), (None, Some(super::CHANGE_UNIT))] {
                let v = BattleView { body: Some(body), leaving: true, tooltip, enter_prompt: prompt.map(Caption::Key), ..view() };
                surface.batch.begin();
                screens.draw(&mut surface, &v, [1024., 768.], 1.);
                let drawn = [912, 913].map(|id| surface.batch.draws.iter().any(|d| d.texture == id));
                assert_eq!(drawn, [on, true], "map {}: {prompt:?}", screens.map_expanded());
            }
        }
        screens.toggle_map();
    }
}

#[test]
fn interpolated_compass_crosses_the_heading_seam_by_the_short_turn() {
    let layout = Layout::read(br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[{"name":"NorthSmall","values":["NorthSmall"],"children":[{"name":"position","values":[0,-68]},{"name":"Bitmap","values":["reed"]}]}]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut catalog = Catalog::default();
    catalog.layout = layout;
    let mut s = Screens::new(catalog);
    let mut v = view();
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("reed".into(), 619);
    let mut arrow = |yaw| {
        v.body = Some(Body {
            subject: Subject::default(),
            role: Role::Trooper,
            health: Gauge::default(),
            stamina: Gauge::default(),
            exhausted: false,
            blocking: false,
            map: [Sample::steady(0.5); 2],
            yaw,
            slots: [None, None],
            reticle: "",
        });
        surface.batch.begin();
        s.draw(&mut surface, &v, [1024., 768.], 0.5);
        let i = surface
            .batch
            .draws
            .iter()
            .find(|d| d.texture == 619)
            .unwrap()
            .first
            / 6
            * 12;
        surface.batch.position[i..i + 12].to_vec()
    };
    let expected = arrow(Sample::steady(std::f32::consts::PI));
    for sign in [1., -1.] {
        let actual = arrow(Sample {
            previous: sign * 3.07,
            current: -sign * 3.07,
        });
        assert!(expected
            .iter()
            .zip(actual)
            .all(|(a, b)| (a - b).abs() < 1e-4));
    }
}

#[test]
fn death_has_no_crosshair() {
    let v = view();
    let mut s = Screens::new(Catalog::default());
    let mut surface = OwnedUiSurface::default();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert_eq!(surface.batch.count, 0);
}

#[test]
fn the_radar_samples_its_authored_window_about_the_player() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[{"name":"position","values":[110,90]},{"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"texcoords","values":[0.1,0.1,0.5,0.3]}]},{"name":"PlayerDirectionSmall","values":["PlayerDirectionSmall"],"children":[{"name":"Mesh","values":["wedge"]},{"name":"color","values":[194,175,3]},{"name":"alpha","values":[0.3]}]}]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([
        ("paper".into(), 704),
        ("wedge".into(), 705),
        ("far".into(), 706),
    ]);
    let mut v = view();
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.7), Sample::steady(0.4)],
        yaw: Sample::default(),
        slots: [None, None],
        reticle: "",
    });
    let c = Contact {
        yaw: None,
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: 7,
        map: [Sample::steady(0.5); 2],
        icon: "far",
    };
    v.contacts = std::slice::from_ref(&c);
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    let index = surface
        .batch
        .draws
        .iter()
        .find(|d| d.texture == 704)
        .unwrap()
        .first
        / 6;
    let uv = &surface.batch.uv[index * 8..index * 8 + 8];
    for (a, b) in uv.iter().zip([0.5, 0.3, 0.5, 0.5, 0.9, 0.3, 0.9, 0.5]) {
        assert!((a - b).abs() < 0.00001);
    }
    let wedge = surface
        .batch
        .draws
        .iter()
        .find(|d| d.texture == 705)
        .unwrap()
        .first
        / 6;
    assert!((surface.batch.tint[wedge * 16 + 3] - 0.3).abs() < 0.00001);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 706));
}

#[test]
fn equipment_change_uses_the_authored_fades_and_unlimited_ammo_art() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"text","values":["count"],"children":[{"name":"EventText","values":["player1.weapon1.totalAmmoBullets"]}]},{"name":"text","values":["label"],"children":[{"name":"EventText","values":["player1.weapon1.name"]},{"name":"EventEnable","values":["player1.weapon1.change"]},{"name":"FadeInTime","values":[0.5]},{"name":"FadeHoldTime","values":[1]},{"name":"FadeOutTime","values":[0.5]}]},{"name":"Model3D","values":["player1weapon1ammoInfinite"],"children":[{"name":"Mesh","values":["loop"]},{"name":"EventEnable","values":["player1.weapon1.ammoInfinite"]}]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    cat.bounds.insert("loop".into(), [-0.3, -0.3, 0.3, 0.3]);
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("loop".into(), 708);
    surface.fonts[1]
        .glyphs
        .get_mut(&u16::from(b'~'))
        .unwrap()
        .page = 709;
    let mut v = view();
    let slot = Slot {
        changed_at: Some(4),
        kind: SlotKind::Saber,
        name: Caption::Literal("~"),
        icon: "",
        rounds: None,
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: None,
        overheated: false,
        refire: None,
    };
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::RosterHero,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::default(); 2],
        yaw: Sample::default(),
        slots: [Some(slot), None],
        reticle: "",
    });
    for (tick, alpha) in [(4, 0.), (19, 0.5), (65, 1.), (109, 0.5), (125, 0.)] {
        v.tick = tick;
        surface.batch.begin();
        s.draw(&mut surface, &v, [1024., 768.], 0.);
        assert!(surface.batch.draws.iter().any(|d| d.texture == 708));
        let opacity = surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == 709)
            .flat_map(|d| {
                (d.first / 6..(d.first + d.count) / 6).map(|i| surface.batch.tint[i * 16 + 3])
            })
            .fold(0., f32::max);
        assert!((opacity - alpha).abs() < 0.001, "tick {tick}: {opacity}");
    }
}

#[test]
fn a_full_battle_observation_keeps_the_reticle_and_target_in_the_batch() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["feed"],"children":[{"name":"Rect","values":[490,100]},{"name":"EventText","values":["player1.message"]}]},{"name":"group","values":["player1spaceassaultgroup"],"children":[{"name":"Rect","values":[180,120]}]},{"name":"BarBitmap","values":["health"],"children":[{"name":"EventValue","values":["player1.lockOnHealthFraction"]},{"name":"Bitmap","values":["ink"]},{"name":"Rect","values":[76,5]}]},{"name":"BarBitmap","values":["held"],"children":[{"name":"EventValue","values":["player1.weapon1.target.healthFraction"]},{"name":"Bitmap","values":["ink"]},{"name":"Rect","values":[70,5]}]},{"name":"Model3D","values":["player1reticule_shape"],"children":[{"name":"Mesh","values":["sight"]}]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    cat.bounds.insert("sight".into(), [-0.4, -0.4, 0.4, 0.4]);
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface
        .textures
        .extend([("needle".into(), 710), ("ink".into(), 711)]);
    for font in &mut surface.fonts {
        for g in font.glyphs.values_mut() {
            g.advance = 2.;
        }
    }
    let mut v = view();
    v.mode = Mode::SpaceAssault;
    let name = "abcdefghijklmnopqrstuvwxyzabcdef";
    let long = "i".repeat(180);
    let caption = Caption::Literal(&long);
    let health = Gauge {
        value: Sample::steady(1.),
        maximum: 1.,
    };
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health,
        stamina: health,
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [None, None],
        reticle: "needle",
    });
    v.locked = Some(Target {
        subject: Subject::default(),
        team: 12,
        name: caption,
        health: Some(health),
        lock: Lock::Locked,
        progress: health,
        bracket: Some([0.35, 0.4, 0.6, 0.7].map(Sample::steady)),
        shielded: false,
        fading: None,
        ..Target::default()
    });
    // On foot the bar is what the reticle is on; in a craft the locked target has its own.
    v.target = v.locked.map(|t| Target { lock: Lock::None, ..t });
    let scores: Vec<_> = (0..64)
        .map(|i| ScoreRow {
            player: i,
            team: if i % 2 == 0 { 7 } else { 12 },
            name,
            score: i32::MAX,
            kills: i32::MIN,
            deaths: u32::MAX,
            assists: 0,
            ping: None,
        })
        .collect();
    let objectives = [Objective {
        id: 13,
        audience: Audience::All,
        text: caption,
        complete: false,
    }; 4];
    let timers = [Timer {
        audience: Audience::All,
        name: caption,
        due: u32::MAX,
    }; 3];
    let events = [Event {
        sequence: 1,
        until_tick: u32::MAX,
        audience: Audience::All,
        message: Message::Kill {
            killer: name,
            victim: name,
            weapon: "Elm",
            weapon_name: Some("Elm"),
        },
    }; 4];
    let systems: Vec<_> = (0..12)
        .map(|i| System {
            subject: Subject {
                id: i,
                generation: 1,
            },
            team: if i < 6 { 7 } else { 12 },
            name: caption,
            icon: "",
            hull: health,
            shield: Some(health),
            destroyed: false,
            hud: [0.5; 2],
            marker: true,
            ship: "",
            shield_art: "",
        })
        .collect();
    let contacts = [Contact {
        yaw: None,
        post_number: None,
        post_attacker: None,
        icon_scale: 1.,
        subject: Subject::default(),
        team: 7,
        map: [Sample::steady(0.5); 2],
        icon: "",
    }; 128];
    v.scores = &scores;
    v.objectives = &objectives;
    v.timers = &timers;
    v.events = &events;
    v.systems = &systems;
    v.contacts = &contacts;
    for mode in [Mode::SpaceAssault, Mode::HeroAssault] {
        v.mode = mode;
        v.vehicle = (mode == Mode::SpaceAssault).then_some(Vehicle {
            subject: Subject::default(),
            seat: Seat::Pilot,
            map_pose: None,
            hull: health,
            speed: health,
            boost: Some(health),
            slots: [None, None],
            landing: Some(caption),
            flight: Flight::None,
            ground: None,
        });
        surface.batch.begin();
        // Most of the batch is already taken by the world's overlays.
        surface.batch.count = bfe_render::interface::QUADS - 1 - 40;
        s.draw(&mut surface, &v, [3840., 2160.], 0.5);
        assert!(surface.batch.draws.iter().any(|d| d.texture == 710));
        assert!(surface.batch.draws.iter().any(|d| d.texture == 711));
        assert!(surface.batch.count < bfe_render::interface::QUADS);
        assert!(s.omitted_quads > 0);
    }
}

#[test]
fn an_equipment_mesh_uses_its_projected_art_ahead_of_its_diffuse_bitmap() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"text","values":["count"],"children":[{"name":"EventText","values":["player1.weapon1.totalAmmoBullets"]}]},
        {"name":"group","values":["rack"],"children":[{"name":"position","values":[300,500]},
            {"name":"Model3D","values":["player1weapon1backdrop"],"children":[{"name":"Mesh","values":["tray"]},{"name":"Scale","values":[0.25,0.25,0.25]}]},
            {"name":"Model3D","values":["player1weapon1mesh"],"children":[{"name":"EventMesh","values":["player1.weapon1.mesh"]},
                {"name":"MeshInfo","values":["pen"],"children":[{"name":"position","values":[-40,30]},{"name":"Scale","values":[0.5,0.5,0.5]}]}]}]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[{"name":"TransformNameMesh","values":["badge"],"children":[{"name":"EventOutput","values":["player1.weapon1.mesh"]},{"name":"NameMesh","values":["Quill","pen"]}]}]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    cat.meshes.insert("pen".into(), "mesh.pen".into());
    cat.bounds.insert("mesh.pen".into(), [-1., -0.25, 1.5, 0.5]);
    cat.bounds.insert("tray".into(), [-2., -0.5, 0.75, 0.5]);
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface
        .textures
        .extend([("pen".into(), 721), ("mesh.pen".into(), 722)]);
    surface.textures.insert("tray".into(), 720);
    surface.assets.resize(723, Default::default());
    surface.assets[722] = bfe_render::interface::Asset {
        texture: 722,
        width: 19.,
        height: 7.,
        ready: true,
    };
    let slot = Slot {
        changed_at: None,
        kind: SlotKind::Weapon,
        name: Caption::Literal("Nib"),
        icon: "Quill",
        rounds: Some(5),
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: None,
        overheated: false,
        refire: None,
    };
    let mut v = view();
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::default(); 2],
        yaw: Sample::default(),
        slots: [Some(slot), None],
        reticle: "",
    });
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    let backing = surface.batch.draws.iter().find(|draw| draw.texture == 720).unwrap();
    let i = backing.first / 6 * 12;
    let left = surface.batch.position[i].min(surface.batch.position[i + 6]) + 512.;
    // The backing extends two model units left at quarter scale on the 768-line plane.
    assert!((left - 220.).abs() < 0.01, "{left}");
    let first = surface
        .batch
        .draws
        .iter()
        .find(|d| d.texture == 722)
        .unwrap()
        .first
        / 6
        * 12;
    // The model's extent at its placement: origin (260, 530), half scale.
    let quad = &surface.batch.position[first..first + 12];
    let k = 0.5 * super::paint::MODEL_UNIT;
    let xs = [quad[0], quad[6]].map(|x| f64::from(x) + 512.);
    let ys = [quad[1], quad[4]].map(|y| 384. - f64::from(y));
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    assert!(near(xs[0].min(xs[1]), 260. - k), "{xs:?}");
    assert!(near(xs[0].max(xs[1]), 260. + 1.5 * k), "{xs:?}");
    assert!(near(ys[0].min(ys[1]), 530. - 0.5 * k), "{ys:?}");
    assert!(near(ys[0].max(ys[1]), 530. + 0.25 * k), "{ys:?}");
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 721));
}

#[test]
fn a_backdrop_across_the_screen_from_its_weapon_row_keeps_to_its_own_edge() {
    // The old v1.3 patch's HUD: the weapon row's group at the bottom left holds a panel for the
    // corner and one for the middle of the top edge.
    let panel = r#"{"file":"1playerhud","entries":[
        {"name":"group","values":["rack"],"children":[{"name":"position","values":[0,1,0,"Viewport"]},
            {"name":"Model3D","values":["player1weapon1backdrop"],"children":[{"name":"Mesh","values":["tray"]},{"name":"position","values":[0.1,-0.1,0,"Viewport"]}]},
            {"name":"Model3D","values":["player1weapon2backdrop"],"children":[{"name":"Mesh","values":["lid"]},{"name":"EventEnable","values":["player1.spawn"]},{"name":"position","values":[0.5,-1,0,"Viewport"]}]}]}]}"#;
    let layout = |view: &str| Layout::read(view.as_bytes(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout(panel);
    for name in ["tray", "lid"] {
        cat.bounds.insert(name.into(), [-0.2, -0.2, 0.2, 0.2]);
    }
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("tray".into(), 720), ("lid".into(), 721)]);
    surface.assets.resize(722, Default::default());
    let slot = Slot {
        changed_at: None,
        kind: SlotKind::Weapon,
        name: Caption::Literal("Nib"),
        icon: "Quill",
        rounds: Some(5),
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: None,
        overheated: false,
        refire: None,
    };
    let mut v = view();
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::default(); 2],
        yaw: Sample::default(),
        slots: [Some(slot), Some(slot)],
        reticle: "",
    });
    for width in [1024., 768. * 16. / 9., 768. * 21. / 9., 768. * 32. / 9.] {
        for secondary in [Some(slot), None] {
            surface.batch.begin();
            v.body.as_mut().unwrap().slots[1] = secondary;
            s.draw(&mut surface, &v, [width, 768.], 0.);
            let centre = |texture: u32| {
                let first = surface.batch.draws.iter().find(|d| d.texture == texture).unwrap().first / 6 * 12;
                let quad = &surface.batch.position[first..first + 12];
                // The surface is 1024 units wide whatever the window.
                [((quad[0] + quad[6]) * 0.5 + 512.) * width as f32 / 1024., 384. - (quad[1] + quad[4]) * 0.5]
            };
            let near = |a: [f32; 2], b: [f32; 2]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1);
            assert!(near(centre(720), [102.4, 691.2]), "{:?}", centre(720));
            assert!(near(centre(721), [width as f32 / 2., 0.]), "{:?}", centre(721));
        }
    }
    // A weapon-bound backdrop in another layout still follows its group and its slot.
    s.catalog.layout = layout(&panel.replace("player1.spawn", "player1.weapon2.mesh"));
    for secondary in [Some(slot), None] {
        surface.batch.begin();
        v.body.as_mut().unwrap().slots[1] = secondary;
        s.draw(&mut surface, &v, [2048., 768.], 0.);
        let lid = surface.batch.draws.iter().find(|d| d.texture == 721);
        assert_eq!(lid.is_some(), secondary.is_some());
        if let Some(d) = lid {
            let first = d.first / 6 * 12;
            let x = &surface.batch.position[first..first + 12];
            assert!(((x[0] + x[6]) * 0.5 + 256.).abs() < 0.1);
        }
    }
}

#[test]
fn a_turned_weapon_is_shown_where_its_centre_stands() {
    // Its centre stands one unit up its own axis from the origin at (260, 530) and, turned,
    // 0.15 units behind it. Drawn flat it would lie at (258.7, 450.9).
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"text","values":["count"],"children":[{"name":"EventText","values":["player1.weapon1.totalAmmoBullets"]}]},
        {"name":"group","values":["rack"],"children":[{"name":"position","values":[300,500]},
            {"name":"Model3D","values":["player1weapon1backdrop"],"children":[{"name":"Mesh","values":["tray"]},{"name":"Scale","values":[0.25,0.25,0.25]}]},
            {"name":"Model3D","values":["player1weapon1mesh"],"children":[{"name":"EventMesh","values":["player1.weapon1.mesh"]},
                {"name":"MeshInfo","values":["pen"],"children":[{"name":"position","values":[-40,30]},{"name":"rotation","values":[10,30,6]},{"name":"Scale","values":[0.5,0.5,0.5]}]}]}]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[{"name":"TransformNameMesh","values":["badge"],"children":[{"name":"EventOutput","values":["player1.weapon1.mesh"]},{"name":"NameMesh","values":["Quill","pen"]}]}]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    cat.meshes.insert("pen".into(), "mesh.pen".into());
    cat.bounds.insert("mesh.pen".into(), [-0.26659, 0.73849, 0.23341, 1.23849]);
    cat.bounds.insert("tray".into(), [-2., -0.5, 0.75, 0.5]);
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("mesh.pen".into(), 722), ("tray".into(), 720)]);
    surface.assets.resize(723, Default::default());
    surface.assets[722] = bfe_render::interface::Asset { texture: 722, width: 19., height: 7., ready: true };
    let slot = Slot {
        changed_at: None, kind: SlotKind::Weapon, name: Caption::Literal("Nib"), icon: "Quill",
        rounds: Some(5), reserve: None, charge: None, ready_at: None, clip: None, heat: None,
        overheated: false, refire: None,
    };
    let mut v = view();
    v.body = Some(Body {
        subject: Subject::default(), role: Role::Trooper, health: Gauge::default(),
        stamina: Gauge::default(), exhausted: false, blocking: false,
        map: [Sample::default(); 2], yaw: Sample::default(), slots: [Some(slot), None], reticle: "",
    });
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    let first = surface.batch.draws.iter().find(|d| d.texture == 722).unwrap().first / 6 * 12;
    let quad = &surface.batch.position[first..first + 12];
    let xs = [quad[0], quad[6]].map(|x| f64::from(x) + 512.);
    let ys = [quad[1], quad[4]].map(|y| 384. - f64::from(y));
    let centre = [(xs[0] + xs[1]) / 2., (ys[0] + ys[1]) / 2.];
    assert!((centre[0] - 264.683).abs() < 0.05, "{centre:?}");
    assert!((centre[1] - 450.025).abs() < 0.05, "{centre:?}");
    assert!(((xs[1] - xs[0]).abs() - 39.465).abs() < 0.05, "{xs:?}");
}

#[test]
fn radar_needs_an_observed_map_position() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("paper".into(), 744);
    let v = view();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 744));
}

#[test]
fn rotated_radar_art_observes_the_same_remaining_batch_limit_as_text() {
    let layout=Layout::read(br#"{"file":"1playerhud","entries":[{"name":"map","values":["player1map"],"children":[]}]}"#.as_slice(),br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    let mut v = view();
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::Trooper,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::steady(1.),
        slots: [None, None],
        reticle: "",
    });
    surface.batch.count = bfe_render::interface::QUADS - 1;
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert_eq!(surface.batch.count, bfe_render::interface::QUADS - 1);
}

#[test]
fn turret_seat_draws_heat_ring_symmetric_cooldown_arcs_and_overheat_notice() {
    let layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"group","values":["player1reticule"],"children":[
                {"name":"position","values":[0.5,0.5,0,"Viewport"]},{"name":"Scale","values":[0.7,0.7,1]},
                {"name":"BarSegmented","values":["heat"],"children":[
                    {"name":"Rect","values":[0.13,0.15,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[10]},{"name":"AngleStart","values":[-125]},{"name":"AngleEnd","values":[125]},
                    {"name":"EventValue","values":["player1.weapon1.heat"]},
                    {"name":"EventColor","values":["player1.weapon1.heatcolor"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["ember"]},{"name":"BitmapRect","values":[0.02,0.01,"Center","Center","Viewport"]},{"name":"alpha","values":[0.65]}]}]},
                {"name":"BarSegmented","values":["cool_l"],"children":[
                    {"name":"Rect","values":[0.13,0.15,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[4]},{"name":"AngleStart","values":[-170]},{"name":"AngleEnd","values":[-120]},
                    {"name":"color","values":[240,20,30]},{"name":"EventValue","values":["player1.weapon1.refire"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["spark"]},{"name":"BitmapRect","values":[0.01,0.014,"Center","Center","Viewport"]}]}]},
                {"name":"BarSegmented","values":["cool_r"],"children":[
                    {"name":"position","values":[0.13,0,0,"Viewport"]},{"name":"rotation","values":[0,180,0]},
                    {"name":"Rect","values":[0.13,0.15,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[4]},{"name":"AngleStart","values":[-170]},{"name":"AngleEnd","values":[-120]},
                    {"name":"color","values":[240,20,30]},{"name":"EventValue","values":["player1.weapon1.refire"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["spark"]},{"name":"BitmapRect","values":[0.01,0.014,"Center","Center","Viewport"]}]}]}]},
            {"name":"text","values":["warn"],"children":[
                {"name":"position","values":[0.5,0.7,0,"Viewport"]},{"name":"TextAlignment","values":["Center","Top"]},
                {"name":"text","values":["HOT!"]},{"name":"TextFont","values":["gamefont_medium"]},{"name":"color","values":[220,90,10]},
                {"name":"ColorPulseRate","values":[0.6]},{"name":"EventEnable","values":["player1.weaponsOverheat"]}]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[
            {"name":"TransformNumberColor","values":["ramp"],"children":[
                {"name":"EventInput","values":["player1.weapon1.heat"]},
                {"name":"EventOutput","values":["player1.weapon1.heatcolor"]},
                {"name":"NumberColor","values":[0,230,240,60]},
                {"name":"NumberColor","values":[1,230,90,60]}]}
        ]}"#.as_slice(),
    )
    .unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut screens = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface
        .textures
        .extend([("ember".into(), 901), ("spark".into(), 902)]);
    surface.fonts[2]
        .glyphs
        .get_mut(&u16::from(b'!'))
        .unwrap()
        .page = 903;
    let base_slot = Slot {
        kind: SlotKind::Weapon,
        name: Caption::Literal("Bellows"),
        icon: "",
        changed_at: None,
        rounds: None,
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: Some(Gauge {
            value: Sample {
                previous: 0.3,
                current: 0.7,
            },
            maximum: 1.,
        }),
        overheated: false,
        refire: None,
    };
    let mut v = view();
    v.vehicle = Some(Vehicle {
        subject: Subject::default(),
        seat: Seat::Gunner,
        map_pose: None,
        hull: Gauge::default(),
        speed: Gauge::default(),
        boost: None,
        slots: [Some(base_slot), None],
        landing: None,
        flight: Flight::None,
        ground: None,
    });
    screens.draw(&mut surface, &v, [1024., 768.], 0.5);
    let heat_quads = |surface: &OwnedUiSurface| -> usize {
        surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == 901)
            .map(|d| d.count / 6)
            .sum()
    };
    // Fill 0.5 of 10 segments = 5 segments, no overheat banner.
    assert_eq!(heat_quads(&surface), 5);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 902));
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 903));

    // Overheated turret shows full heat ring, both mirrored refire arcs, and pulsing overheat text.
    v.vehicle.as_mut().unwrap().slots[0] = Some(Slot {
        heat: Some(Gauge {
            value: Sample::steady(1.),
            maximum: 1.,
        }),
        overheated: true,
        refire: Some(Gauge {
            value: Sample::steady(1.),
            maximum: 1.,
        }),
        ..base_slot
    });
    let overheat_tint = |surface: &OwnedUiSurface| -> [f32; 4] {
        let draw = surface
            .batch
            .draws
            .iter()
            .rev()
            .find(|d| d.texture == 903)
            .unwrap();
        let quad = (draw.first + draw.count) / 6 - 1;
        <[f32; 4]>::try_from(&surface.batch.tint[quad * 16..quad * 16 + 4]).unwrap()
    };
    v.tick = 0;
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert_eq!(heat_quads(&surface), 10);
    let refire_quads: usize = surface
        .batch
        .draws
        .iter()
        .filter(|d| d.texture == 902)
        .map(|d| d.count / 6)
        .sum();
    // Two arcs of 4 segments each.
    assert_eq!(refire_quads, 8);
    // The notice shows in its own colour, turns white every 0.6 s (its authored ColorPulseRate,
    // 36 frames from when it showed) and each frame after moves 1/60 / 0.3 s of the way back.
    let own = [220. / 255., 90. / 255., 10. / 255., 1.];
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 2e-3);
    assert!(near(overheat_tint(&surface), own), "{:?}", overheat_tint(&surface));
    for (tick, white) in [(35, 0.), (36, 1.), (45, (17f32 / 18.).powi(9)), (72, 1.)] {
        v.tick = tick;
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let want = std::array::from_fn(|i| if i == 3 { 1. } else { own[i] + (1. - own[i]) * white });
        assert!(near(overheat_tint(&surface), want), "tick {tick}: {:?}", overheat_tint(&surface));
    }
    // Cooled at 80 and hot again at 120: the count and the ease waited while the notice was away,
    // so it is 8 shown frames after its last turn and turns white again 36 shown frames after it.
    v.vehicle.as_mut().unwrap().slots[0].as_mut().unwrap().overheated = false;
    v.tick = 80;
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(!surface.batch.draws.iter().any(|d| d.texture == 903));
    v.vehicle.as_mut().unwrap().slots[0].as_mut().unwrap().overheated = true;
    for (tick, white) in [(120, (17f32 / 18.).powi(8)), (147, (17f32 / 18.).powi(35)), (148, 1.)] {
        v.tick = tick;
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let want = std::array::from_fn(|i| if i == 3 { 1. } else { own[i] + (1. - own[i]) * white });
        assert!(near(overheat_tint(&surface), want), "tick {tick}: {:?}", overheat_tint(&surface));
    }
}

fn flight_weapons() -> (Screens, OwnedUiSurface, BattleView<'static>) {
    let layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"group","values":["player1reticule"],"children":[
                {"name":"position","values":[0.5,0.5,0,"Viewport"]},{"name":"Scale","values":[0.7,0.7,1]},
                {"name":"Model3D","values":["player1reticule_shape"],"children":[{"name":"Mesh","values":["sight"]}]},
                {"name":"BarSegmented","values":["clipbar"],"children":[
                    {"name":"Rect","values":[0.12,0.14,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[10]},{"name":"AngleStart","values":[-110]},{"name":"AngleEnd","values":[130]},
                    {"name":"EventValue","values":["player1.weapon1.totalClipFraction"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["petal"]},{"name":"BitmapRect","values":[0.006,0.012,"Center","Center","Viewport"]},
                        {"name":"color","values":[150,170,210]},{"name":"alpha","values":[0.6]}]}]},
                {"name":"BarSegmented","values":["refire_l"],"children":[
                    {"name":"Rect","values":[0.12,0.15,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[4]},{"name":"AngleStart","values":[-170]},{"name":"AngleEnd","values":[-120]},
                    {"name":"color","values":[240,20,30]},{"name":"EventValue","values":["player1.weapon1.refire"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["spark"]},{"name":"BitmapRect","values":[0.01,0.014,"Center","Center","Viewport"]}]}]},
                {"name":"BarSegmented","values":["refire_r"],"children":[
                    {"name":"position","values":[0.12,0,0,"Viewport"]},{"name":"rotation","values":[0,180,0]},
                    {"name":"Rect","values":[0.12,0.15,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[4]},{"name":"AngleStart","values":[-170]},{"name":"AngleEnd","values":[-120]},
                    {"name":"color","values":[240,20,30]},{"name":"EventValue","values":["player1.weapon1.refire"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["spark"]},{"name":"BitmapRect","values":[0.01,0.014,"Center","Center","Viewport"]}]}]},
                {"name":"BarSegmented","values":["secondary"],"children":[
                    {"name":"Rect","values":[0.12,0.15,"Center","Center","Viewport"]},{"name":"Scale","values":[1.1,1.1,1]},
                    {"name":"NumSegments","values":[5]},{"name":"AngleStart","values":[-100]},{"name":"AngleEnd","values":[200]},
                    {"name":"color","values":[190,60,20]},{"name":"EventValue","values":["player1.weapon2.refire"]},
                    {"name":"Segment","values":["Segment"],"children":[
                        {"name":"Bitmap","values":["ember"]},{"name":"BitmapRect","values":[0.007,0.009,"Center","Center","Viewport"]}]}]}]},
            {"name":"text","values":["warn"],"children":[
                {"name":"position","values":[0.5,0.7,0,"Viewport"]},{"name":"TextAlignment","values":["Center","Top"]},
                {"name":"text","values":["HOT!"]},{"name":"TextFont","values":["gamefont_medium"]},{"name":"color","values":[220,90,10]},
                {"name":"ColorPulseRate","values":[0.6]},{"name":"EventEnable","values":["player1.weaponsOverheat"]}]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    cat.meshes.insert("sight".into(), "mesh.sight".into());
    cat.bounds.insert("mesh.sight".into(), [-0.2, -0.2, 0.2, 0.2]);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([
        ("mesh.sight".into(), 910),
        ("petal".into(), 911),
        ("spark".into(), 912),
        ("ember".into(), 913),
    ]);
    let primary = Slot {
        kind: SlotKind::Weapon,
        name: Caption::Literal("Slingshot"),
        icon: "",
        changed_at: None,
        rounds: Some(8),
        reserve: None,
        charge: None,
        ready_at: None,
        clip: Some(Gauge {
            value: Sample::steady(8.),
            maximum: 8.,
        }),
        heat: None,
        overheated: false,
        refire: None,
    };
    let secondary = Slot {
        name: Caption::Literal("Shells"),
        rounds: None,
        clip: None,
        refire: Some(Gauge {
            value: Sample {
                previous: 0.4,
                current: 0.8,
            },
            maximum: 1.,
        }),
        ..primary
    };
    let mut v = view();
    v.mode = Mode::SpaceAssault;
    v.vehicle = Some(Vehicle {
        subject: Subject::default(),
        seat: Seat::Pilot,
        map_pose: None,
        hull: Gauge::default(),
        speed: Gauge::default(),
        boost: None,
        slots: [Some(primary), Some(secondary)],
        landing: None,
        flight: Flight::Flying,
        ground: None,
    });
    (Screens::new(cat), surface, v)
}

#[test]
fn flight_rings_keep_their_spacing_and_aim_anchor_in_chase_view() {
    use bfe_render::interface::Anchor;

    let (mut screens, mut surface, mut v) = flight_weapons();
    surface.batch.track_anchors = true;
    surface.sharp = surface.textures.clone();
    // Include both refire channels alongside the partially spent clip.
    let [primary, secondary] = &mut v.vehicle.as_mut().unwrap().slots;
    let weapon = primary.as_mut().unwrap();
    weapon.clip.as_mut().unwrap().value = Sample::steady(4.);
    weapon.refire = secondary.unwrap().refire;

    // The gun of a ship's chair has no flight of its own.
    for (enhanced, flight) in [(false, Flight::Flying), (true, Flight::Flying), (false, Flight::None)] {
        screens.reticle.enhanced = enhanced;
        v.vehicle.as_mut().unwrap().flight = flight;
        for size in [[1920., 1017.], [1920., 1080.]] {
            v.aim.position = Some([0.5, 0.5]);
            surface.batch.begin();
            screens.draw(&mut surface, &v, size, 0.5);
            let centred = surface.batch.position[..surface.batch.count * 12].to_vec();
            v.aim.position = Some([0.625, 0.375]);
            surface.batch.begin();
            screens.draw(&mut surface, &v, size, 0.5);
            let batch = &surface.batch;
            assert_eq!(centred.len(), batch.count * 12);
            for texture in 910..=913 {
                let draw = batch.draws.iter().find(|d| d.texture == texture).unwrap();
                for q in draw.first / 6..(draw.first + draw.count) / 6 {
                    let i = q * 12;
                    // The batch uses a 1024 by 768 plane with Y up. Sharp art snaps to pixels.
                    let dx = (batch.position[i] - centred[i]) / 1024.;
                    let dy = (batch.position[i + 1] - centred[i + 1]) / 768.;
                    assert!((dx - 0.125).abs() < 1. / size[0] as f32, "texture {texture}: {dx}");
                    assert!((dy - 0.125).abs() < 1. / size[1] as f32, "texture {texture}: {dy}");
                    assert!(batch.anchors.iter().any(|(range, anchor)| matches!(anchor,
                        Anchor::Aim([x, y]) if range.contains(&q)
                            && (x - 0.625).abs() < 1e-6 && (y - 0.375).abs() < 1e-6
                    )));
                }
            }
        }
    }
    // A sight hides the rings.
    surface.textures.insert("gun_sight".into(), 934);
    v.aim.scope = Some("gun_sight");
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1920., 1080.], 0.5);
    assert!(!surface.batch.draws.iter().any(|d| (910..=913).contains(&d.texture)));
}

#[test]
fn a_pilots_rings_do_not_jump_to_the_middle_when_the_nose_leaves_the_view() {
    let (mut screens, mut surface, mut v) = flight_weapons();
    surface.sharp = surface.textures.clone();
    for enhanced in [false, true] {
        screens.reticle.enhanced = enhanced;
        for size in [[1440., 1080.], [5120., 1440.]] {
            for visible in [true, false, true] {
                v.aim.visible = visible;
                v.aim.position = Some([0.625, 0.375]);
                surface.batch.begin();
                screens.draw(&mut surface, &v, size, 0.5);
                assert_eq!(surface.batch.draws.iter().any(|d| (910..=913).contains(&d.texture)), visible);
            }
        }
    }
}

#[test]
fn flight_overheat_stays_centred_between_the_two_weapons_aimed_rings() {
    use bfe_render::interface::Anchor;
    let (mut screens, mut surface, mut v) = flight_weapons();
    surface.batch.track_anchors = true;
    surface.fonts[2].glyphs.get_mut(&u16::from(b'!')).unwrap().page = 914;
    v.vehicle.as_mut().unwrap().slots[0].as_mut().unwrap().overheated = true;
    v.aim.position = Some([0.625, 0.375]);
    screens.draw(&mut surface, &v, [1920., 1017.], 0.5);
    let batch = &surface.batch;
    for (texture, expected) in [(911, [0.625, 0.375]), (914, [0.5, 0.5]), (913, [0.625, 0.375])] {
        let quad = batch.draws.iter().find(|d| d.texture == texture).unwrap().first / 6;
        let mut anchors = batch.anchors.iter().filter(|(range, _)| range.contains(&quad));
        assert!(matches!(anchors.next(), Some((_, Anchor::Aim([x, y])))
            if (x - expected[0]).abs() < 1e-6 && (y - expected[1]).abs() < 1e-6), "texture {texture}");
        assert!(anchors.next().is_none());
    }
}

#[test]
fn flight_weapon_clip_and_reload_drive_clip_and_refire_rings() {
    let (mut screens, mut surface, mut v) = flight_weapons();
    let primary = v.vehicle.unwrap().slots[0].unwrap();
    let count = |surface: &OwnedUiSurface, tex: u32| -> usize {
        surface.batch.draws.iter().filter(|d| d.texture == tex).map(|d| d.count / 6).sum()
    };
    // Full clip: 10 clip segments, no primary refire, 3 of 5 secondary segments at 0.6.
    screens.draw(&mut surface, &v, [1024., 768.], 0.5);
    assert_eq!(count(&surface, 911), 10);
    assert_eq!(count(&surface, 912), 0);
    assert_eq!(count(&surface, 913), 3);

    // Reloading empty clip: clip ring absent, primary refire at 0.5 draws 2 of 4 segments per side.
    v.vehicle.as_mut().unwrap().slots[0] = Some(Slot {
        rounds: Some(0),
        clip: Some(Gauge {
            value: Sample::steady(0.),
            maximum: 8.,
        }),
        refire: Some(Gauge {
            value: Sample {
                previous: 0.3,
                current: 0.7,
            },
            maximum: 1.,
        }),
        ..primary
    });
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1024., 768.], 0.5);
    assert_eq!(count(&surface, 911), 0);
    assert_eq!(count(&surface, 912), 4);
}

#[test]
fn kill_messages_use_the_games_wording_and_credit_unmanned_guns() {
    let layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["feed"],"children":[{"name":"Rect","values":[480,100]},{"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[{"name":"color","values":[90,200,40]}]}]}]}"#
            .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'A', 921), (b'g', 922), (b'K', 923), (b'>', 924), (b'S', 925)] {
        surface.fonts[1]
            .glyphs
            .get_mut(&u16::from(ch))
            .unwrap()
            .page = page;
    }
    let first = |surface: &OwnedUiSurface, tex: u32| -> Option<(f32, [f32; 4])> {
        surface.batch.draws.iter().find(|d| d.texture == tex).map(|d| {
            let q = d.first / 6;
            let t = &surface.batch.tint[q * 16..q * 16 + 4];
            (surface.batch.position[q * 12], [t[0], t[1], t[2], t[3]])
        })
    };
    let kill = |killer| Event {
        sequence: 1,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer,
            victim: "Kestrel",
            weapon: "kit.scarecrow|kit.other",
            weapon_name: Some("Deck Cannon"),
        },
    };
    let mut v = view();
    let events = [kill("Alder")];
    v.events = &events;
    // Without a prepared wording the message still names both, in the format's colour.
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    let (a, tint) = first(&surface, 921).unwrap();
    assert!(a < first(&surface, 923).unwrap().0);
    assert!((tint[1] - 200. / 255.).abs() < 1e-3);
    assert!(first(&surface, 924).is_none());
    // The prepared wording and the gun's name from the keys its producer supplies.
    s.catalog.push_language([
        ("game.infomsg.killed", "%s glimmers at %s"),
        ("kit.scarecrow", "Scarecrow"),
    ]);
    let events = [kill("")];
    v.events = &events;
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    let scarecrow = first(&surface, 925).unwrap().0;
    let glimmers = first(&surface, 922).unwrap().0;
    assert!(scarecrow < glimmers && glimmers < first(&surface, 923).unwrap().0);
}

#[test]
fn on_foot_lock_draws_four_corner_bracket_without_missile_progress_bar() {
    let layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"Bitmap","values":["LockedOnScreen"],"children":[
                {"name":"Bitmap","values":["corner_art"]},
                {"name":"BitmapRect","values":[0.032,0.038,"Right","Bottom","Viewport"]},
                {"name":"texcoords","values":[0.1,0.15,0.6,0.65]},
                {"name":"color","values":[215,65,110]}]}
        ]}"#
        .as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    let mut cat = Catalog::default();
    cat.layout = layout;
    let mut screens = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.insert("corner_art".into(), 931);
    let quads = |surface: &OwnedUiSurface, tex: u32| -> usize {
        surface
            .batch
            .draws
            .iter()
            .filter(|d| d.texture == tex)
            .map(|d| d.count / 6)
            .sum()
    };
    let mut v = view();
    let saber = Slot {
        kind: SlotKind::Saber,
        name: Caption::Literal("Blade"),
        icon: "",
        changed_at: None,
        rounds: None,
        reserve: None,
        charge: None,
        ready_at: None,
        clip: None,
        heat: None,
        overheated: false,
        refire: None,
    };
    v.body = Some(Body {
        subject: Subject::default(),
        role: Role::RosterHero,
        health: Gauge::default(),
        stamina: Gauge::default(),
        exhausted: false,
        blocking: false,
        map: [Sample::steady(0.5); 2],
        yaw: Sample::default(),
        slots: [Some(saber), None],
        reticle: "",
    });
    // Unlocked: no bracket quads and no solid quads.
    let solid = surface.solid;
    screens.draw(&mut surface, &v, [1280., 720.], 0.5);
    assert_eq!(quads(&surface, 931), 0);
    assert_eq!(quads(&surface, solid), 0);

    // On-foot lock (progress.maximum == 0): 4 corner bracket quads and no solid progress strip.
    v.locked = Some(Target {
        subject: Subject {
            id: 4,
            generation: 1,
        },
        team: 12,
        name: Caption::Literal("Sorrel"),
        health: None,
        lock: Lock::Locked,
        progress: Gauge::default(),
        bracket: Some([0.42, 0.36, 0.58, 0.64].map(Sample::steady)),
        range: 0.,
        bearing: None,
        shielded: false,
        fading: None,
        ..Target::default()
    });
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1280., 720.], 0.5);
    assert_eq!(quads(&surface, 931), 4);
    assert_eq!(quads(&surface, solid), 0);

    // A missile lock draws the same four corners: the definition has no progress strip.
    v.locked.as_mut().unwrap().progress = Gauge {
        value: Sample::steady(1.),
        maximum: 1.,
    };
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1280., 720.], 0.5);
    assert_eq!(quads(&surface, 931), 4);
    assert_eq!(quads(&surface, solid), 0);
}

// Off the screen the lock is one arrow at the edge that points to the target; behind cover the
// corners and the arrow take their own pictures. In a headset the corners stay.
#[test]
fn a_lock_off_the_screen_is_an_arrow_at_the_edge_and_one_behind_cover_has_its_own_pictures() {
    let entry = |name: &str, picture: &str| {
        format!(r#"{{"name":"Bitmap","values":["{name}"],"children":[{{"name":"Bitmap","values":["{picture}"]}},{{"name":"BitmapRect","values":[40,30]}},{{"name":"color","values":[210,70,90]}}]}}"#)
    };
    let tree = format!(
        r#"{{"file":"1playerhud","entries":[{},{},{},{}]}}"#,
        entry("LockedOnScreen", "leaf"), entry("LockedOnScreenBehind", "husk"),
        entry("LockedOffScreen", "thorn"), entry("LockedOffScreenBehind", "twig"),
    );
    let mut cat = Catalog::default();
    cat.layout = Layout::read(tree.as_bytes(), br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut screens = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    surface.textures.extend([("leaf".into(), 951), ("husk".into(), 952), ("thorn".into(), 953), ("twig".into(), 954)]);
    let mut v = view();
    let size = [1024., 768.];
    let mut draw = |at: [f32; 2], facing: f32, covered: bool, tracked: bool| {
        v.locked = Some(Target {
            subject: Subject::default(),
            team: 12,
            name: Caption::Literal(""),
            health: None,
            lock: Lock::Locked,
            bracket: Some([0.4, 0.4, 0.6, 0.6].map(Sample::steady)),
            range: 100.,
            bearing: Some(Bearing { at, facing, rise: 0., covered }),
            shielded: false,
            fading: None,
            ..Target::default()
        });
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        screens.draw(&mut surface, &v, size, 0.);
        let found: Vec<(u32, usize)> = surface.batch.draws.iter().filter(|d| (951..=954).contains(&d.texture)).map(|d| (d.texture, d.count / 6)).collect();
        let quad = surface.batch.draws.iter().find(|d| d.texture >= 953 && d.texture <= 954).map(|d| d.first / 6);
        // The picture's four corners in window halves from the centre, right and down.
        let corners = quad.map(|q| std::array::from_fn::<[f32; 2], 4, _>(|i| {
            let p = &surface.batch.position[q * 12 + i * 3..];
            [p[0] / 512., -p[1] / 384.]
        }));
        (found, corners)
    };
    assert_eq!(draw([0.3, 0.3], 0.9, false, false).0, [(951, 4)]);
    assert_eq!(draw([0.3, 0.3], 0.9, true, false).0, [(952, 4)]);
    let (art, corners) = draw([3., 0.6], 0.4, false, false);
    assert_eq!(art, [(953, 1)]);
    let middle = corners.unwrap().iter().fold([0.; 2], |m, c| [m[0] + c[0] / 4., m[1] + c[1] / 4.]);
    assert!((middle[0] - 0.9).abs() < 1e-3 && (middle[1] - 0.18).abs() < 1e-3, "{middle:?}");
    assert_eq!(draw([3., 0.6], 0.4, true, false).0, [(954, 1)]);
    // To the right the picture has turned a quarter: its top edge stands furthest right.
    let right = draw([2., 0.], 0.4, false, false).1.unwrap();
    assert!((right[0][0] - right[2][0]).abs() < 1e-3 && right[0][0] > 0.9, "{right:?}");
    assert!(draw([3., 0.6], 0.4, false, true).0.iter().all(|&(art, _)| art == 951));
}

#[test]
fn an_edge_arrow_keeps_to_the_line_of_the_target_and_to_the_sides_for_a_player_on_foot() {
    let arrow = |at, facing, craft| Bearing { at, facing, rise: 0., covered: false }.arrow(craft);
    let near = |a: Option<[f64; 2]>, b: [f64; 2]| a.is_some_and(|a| (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6);
    assert!(arrow([0.89, -0.5], 0.5, true).is_none());
    assert!(near(arrow([1.8, -0.9], 0.5, true), [0.9, -0.45]));
    // In the middle but behind the view: still an arrow.
    assert!(near(arrow([0.1, 0.4], -0.5, true), [0.225, 0.9]));
    // On foot the same target is drawn to the side.
    assert!(near(arrow([0.1, 0.4], -0.5, false), [0.9, 0.27]));
    // Half way between the two rules at half the angle.
    assert!(near(arrow([1., -2.3], 0.1, false), [0.9 / 1.3, -0.9]));
    assert!(near(arrow([0., 0.], -1., true), [0., 0.9]));
}

#[test]
fn kill_feed_uses_localized_forms_and_pipe_fallback_without_weapon_labels() {
    use bfe_render::hud_model2::catalog::text_id;
    let root = std::env::temp_dir().join(format!("bfe-kill-feed-keys-{}", std::process::id()));
    let hud = root.join("common/hud");
    std::fs::create_dir_all(&hud).unwrap();
    std::fs::write(
        hud.join("1playerhud.json"),
        br#"{"file":"1playerhud","entries":[{"name":"MultilineText","values":["feed"],"children":[{"name":"position","values":[40,30]},{"name":"Rect","values":[460,90]},{"name":"EventText","values":["player1.message"]}]}]}"#,
    )
    .unwrap();
    std::fs::write(
        hud.join("hudtransforms.json"),
        br#"{"file":"hudtransforms","entries":[]}"#,
    )
    .unwrap();
    let entity_id = format!("{:08x}", text_id("entity.inv.bldg_deck_gun"));
    let killed_id = format!("{:08x}", text_id("game.infomsg.killed"));
    let defeated_id = format!("{:08x}", text_id("game.infomsg.defeated"));
    let died_id = format!("{:08x}", text_id("game.infomsg.died"));
    let suicide_id = format!("{:08x}", text_id("game.infomsg.suicide"));
    std::fs::write(
        hud.join("english.json"),
        format!(
            r#"{{"a1b2c3d4":"Sentry Gun\r\n","{entity_id}":"Hull Battery\r\n","{killed_id}":"%s ZAPPED %s\r\n","{defeated_id}":"%s BESTED %s\r\n","{died_id}":"%s VANISHED\r\n","{suicide_id}":"%s SLIPPED\r\n"}}"#
        ),
    )
    .unwrap();
    std::fs::write(
        hud.join("presentation.json"),
        br#"{"trees":{"1playerhud":"1playerhud.json","hudtransforms":"hudtransforms.json"},"textures":{},"meshes":{},"languages":{"english":"english.json"}}"#,
    )
    .unwrap();
    let cat = Catalog::open(&root, "english").unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    let mut s = Screens::new(cat);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [
        (b'S', 941),
        (b'H', 942),
        (b'Z', 943),
        (b'K', 944),
        (b'A', 945),
        (b'(', 946),
        (b'?', 947),
        (b'B', 948),
        (b'V', 949),
        (b'P', 950),
    ] {
        surface.fonts[1]
            .glyphs
            .get_mut(&u16::from(ch))
            .unwrap()
            .page = page;
    }
    let first_x = |surface: &OwnedUiSurface, tex: u32| -> Option<f32> {
        surface
            .batch
            .draws
            .iter()
            .find(|d| d.texture == tex)
            .map(|d| surface.batch.position[d.first / 6 * 12])
    };

    // Pipe-joined pair resolves an unmanned turret hex id ahead of the fallback entity.* key.
    let mut v = view();
    v.mode = Mode::SpaceAssault;
    let turret_match = Event {
        sequence: 1,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer: "",
            victim: "Kestrel",
            weapon: "a1b2c3d4|entity.inv.bldg_deck_gun",
            weapon_name: None,
        },
    };
    v.events = std::slice::from_ref(&turret_match);
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    // "Sentry Gun ZAPPED Kestrel" (trimmed, no weapon suffix).
    assert!(first_x(&surface, 941).unwrap() < first_x(&surface, 943).unwrap());
    assert!(first_x(&surface, 943).unwrap() < first_x(&surface, 944).unwrap());
    assert!(first_x(&surface, 942).is_none());
    assert!(first_x(&surface, 946).is_none());
    assert!(first_x(&surface, 947).is_none());

    // Missing primary id falls back across '|' to the turret entity.* localization.
    let entity_fallback = Event {
        sequence: 2,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer: "",
            victim: "Kestrel",
            weapon: "deadbeef|entity.inv.bldg_deck_gun",
            weapon_name: None,
        },
    };
    v.events = std::slice::from_ref(&entity_fallback);
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    // "Hull Battery ZAPPED Kestrel".
    assert!(first_x(&surface, 942).unwrap() < first_x(&surface, 943).unwrap());
    assert!(first_x(&surface, 943).unwrap() < first_x(&surface, 944).unwrap());
    assert!(first_x(&surface, 941).is_none());
    assert!(first_x(&surface, 946).is_none());
    assert!(first_x(&surface, 947).is_none());

    // Manned Space Assault kill prints names only ("Alder ZAPPED Kestrel") and never appends a weapon.
    let manned_space = Event {
        sequence: 3,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer: "Alder",
            victim: "Kestrel",
            weapon: "a1b2c3d4|entity.inv.bldg_deck_gun",
            weapon_name: Some("Hull Battery"),
        },
    };
    v.events = std::slice::from_ref(&manned_space);
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(first_x(&surface, 945).unwrap() < first_x(&surface, 943).unwrap());
    assert!(first_x(&surface, 943).unwrap() < first_x(&surface, 944).unwrap());
    assert!(first_x(&surface, 941).is_none());
    assert!(first_x(&surface, 942).is_none());
    assert!(first_x(&surface, 946).is_none());
    assert!(first_x(&surface, 947).is_none());

    // Manned Hero Assault kill uses game.infomsg.defeated ("Alder BESTED Kestrel"), names only.
    v.mode = Mode::HeroAssault;
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(first_x(&surface, 945).unwrap() < first_x(&surface, 948).unwrap());
    assert!(first_x(&surface, 948).unwrap() < first_x(&surface, 944).unwrap());
    assert!(first_x(&surface, 943).is_none());
    assert!(first_x(&surface, 946).is_none());

    // Unattributed death uses game.infomsg.died ("Kestrel VANISHED").
    let died = Event {
        sequence: 4,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer: "",
            victim: "Kestrel",
            weapon: "deadbeef|entity.inv.missing_gun",
            weapon_name: None,
        },
    };
    v.events = std::slice::from_ref(&died);
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(first_x(&surface, 944).unwrap() < first_x(&surface, 949).unwrap());
    assert!(first_x(&surface, 943).is_none());

    // Self-kill uses game.infomsg.suicide ("Kestrel SLIPPED").
    let suicide = Event {
        sequence: 5,
        until_tick: 400,
        audience: Audience::All,
        message: Message::Kill {
            killer: "Kestrel",
            victim: "Kestrel",
            weapon: "",
            weapon_name: None,
        },
    };
    v.events = std::slice::from_ref(&suicide);
    surface.batch.begin();
    s.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(first_x(&surface, 944).unwrap() < first_x(&surface, 950).unwrap());
    assert!(first_x(&surface, 943).is_none());
}

#[test]
fn a_teams_headline_is_its_points_where_the_mode_counts_them() {
    let mut conquest = team(7);
    conquest.score = 0;
    conquest.reinforcements = Some(147);
    conquest.show_score = false;
    assert_eq!(conquest.headline(), 147);
    let mut points = team(12);
    points.score = 9;
    points.reinforcements = Some(82);
    points.show_score = true;
    assert_eq!(points.headline(), 9);
}

/// A message list of the game's shape on invented ground.
const MESSAGE_LIST: &str = r#"{"name":"MultilineText","values":["notes"],"children":[
            {"name":"position","values":[0.01,0.08,0,"Viewport"]},{"name":"Rect","values":[0.5,0.2,"Left","Top","Viewport"]},
            {"name":"NumLines","values":[8]},{"name":"ScrollSpeed","values":[4]},{"name":"EventText","values":["player1.message"]},
            {"name":"format","values":["Format"],"children":[{"name":"TextBox","values":[0.5,0.25]},{"name":"TextFont","values":["gamefont_small"]},
                {"name":"color","values":[223,32,32]},{"name":"FadeInTime","values":[0.25]},{"name":"fadeouttime","values":[0.25]}]}]}"#;

/// An Enhanced HUD of that list alone, each tested letter its own page.
fn chat_hud() -> (Screens, OwnedUiSurface) {
    let mut catalog = Catalog::default();
    catalog.layout = Layout::read(
        [r#"{"file":"1playerhud","entries":["#, MESSAGE_LIST, "]}"].concat().as_bytes(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    catalog.push_language([("game.infomsg.killed", "%s got %s")]);
    let mut surface = OwnedUiSurface::default();
    for (ch, page) in [(b'K', 961), (b'C', 962), (b'S', 963), (b'A', 964)] {
        surface.fonts[1].glyphs.get_mut(&u16::from(ch)).unwrap().page = page;
    }
    let mut screens = Screens::new(catalog);
    screens.reticle.enhanced = true;
    (screens, surface)
}

/// The top (down the screen), tint and bottom of the leading glyph drawn from `page`, after the
/// shadow under it.
fn lettered(surface: &OwnedUiSurface, page: u32) -> Option<(f32, f32, [f32; 4])> {
    let draw = surface.batch.draws.iter().rfind(|d| d.texture == page)?;
    let quad = draw.first / 6 + draw.count / 6 - 1;
    let corners = &surface.batch.position[quad * 12..quad * 12 + 12];
    let tint = &surface.batch.tint[quad * 16..quad * 16 + 4];
    let ys = (0..4).map(|i| corners[i * 3 + 1]);
    Some((ys.clone().fold(f32::MIN, f32::max), ys.fold(f32::MAX, f32::min), [tint[0], tint[1], tint[2], tint[3]]))
}

fn said(sequence: u32, born: u32, message: Message<'_>) -> Event<'_> {
    Event { sequence, until_tick: born + MESSAGE_TICKS, audience: Audience::All, message }
}

#[test]
fn chat_stands_under_the_kill_list_in_the_games_chat_colour() {
    let (mut screens, mut surface) = chat_hud();
    let events = [
        said(0, 100, Message::Kill { killer: "Kestrel", victim: "Wren", weapon: "", weapon_name: None }),
        said(1, 110, Message::Chat { sender: Some("Cedar"), text: "hold" }),
        said(2, 120, Message::Chat { sender: None, text: "soon" }),
    ];
    let mut v = view();
    v.mode = Mode::Other;
    v.tick = 400;
    v.events = &events;
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    assert!(screens.messages_drawn);
    let [kill, chat, admin] = [961, 962, 964].map(|page| lettered(&surface, page));
    let (kill, chat) = (kill.unwrap(), chat.unwrap());
    // A line with no sender is the server's, under its own name, and comes after.
    let admin = admin.unwrap();
    // Positions are in clip space, up the screen: each later line lies wholly lower.
    assert!(chat.0 < kill.1 + 0.01 && admin.0 < chat.1 + 0.01, "{kill:?} {chat:?} {admin:?}");
    assert!((kill.2[1] - 32. / 255.).abs() < 1e-3 && (kill.2[0] - 223. / 255.).abs() < 1e-3);
    assert!((chat.2[0] - 223. / 255.).abs() < 1e-3 && (chat.2[1] - 223. / 255.).abs() < 1e-3 && chat.2[3] == 1.);
}

#[test]
fn a_new_line_fades_in_and_a_spent_one_fades_before_the_rest_move_up() {
    let (mut screens, mut surface) = chat_hud();
    let events = [
        said(0, 100, Message::Chat { sender: Some("Kite"), text: "one" }),
        said(1, 700, Message::Chat { sender: Some("Cedar"), text: "two" }),
    ];
    let mut v = view();
    v.events = &events;
    let mut at = |tick: u32| {
        v.tick = tick;
        surface.batch.begin();
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        (lettered(&surface, 961), lettered(&surface, 962))
    };
    // Halfway through its quarter second the new line is half there.
    let (_, new) = at(708);
    assert!((new.unwrap().2[3] - 8. / 15.).abs() < 1e-3);
    let (first, second) = at(999);
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!((first.2[3], second.2[3]), (1., 1.));
    // Its fifteen seconds over, the older line fades where it stands and the newer waits.
    let (fading, waiting) = at(1008);
    assert!((fading.unwrap().2[3] - 7. / 15.).abs() < 1e-3);
    assert_eq!(waiting.unwrap().0, second.0);
    // Then the second moves up a row in a quarter second.
    let (gone, moving) = at(1022);
    assert!(gone.is_none());
    let moving = moving.unwrap().0;
    assert!(moving > second.0 && moving < first.0, "{moving} between {} and {}", second.0, first.0);
    let (_, settled) = at(1060);
    assert!((settled.unwrap().0 - first.0).abs() < 1e-4);
}

#[test]
fn the_entry_line_stands_above_the_full_list_at_every_window_size() {
    let (mut screens, mut surface) = chat_hud();
    surface.textures.insert("tooltip_bg".into(), 971);
    let long = "Cedar ".repeat(10);
    let events: Vec<_> = (0..10)
        .map(|i| said(i, 100 + i, Message::Chat { sender: Some("Kite"), text: &long }))
        .collect();
    let mut v = view();
    v.tick = 400;
    v.events = &events;
    screens.set_chat_entry(Some(ChatEntry { team: true, draft: "S now", cursor: true }));
    for size in [[1280., 720.], [1920., 1080.], [2560., 1440.], [1024., 768.], [3440., 1440.], [800., 1000.]] {
        surface.batch.begin();
        screens.draw(&mut surface, &v, size, 0.);
        let bounds = |page: u32| {
            let mut found = [f32::MIN, f32::MAX];
            for d in surface.batch.draws.iter().filter(|d| d.texture == page) {
                for i in d.first / 6 * 4..(d.first + d.count) / 6 * 4 {
                    let y = surface.batch.position[i * 3 + 1];
                    found = [found[0].max(y), found[1].min(y)];
                }
            }
            found
        };
        let (strip, typed, list) = (bounds(971), bounds(963), bounds(962));
        assert!(strip[1] > list[0], "{size:?}: strip {strip:?} over list {list:?}");
        assert!(typed[0] <= strip[0] && typed[1] >= strip[1], "{size:?}: text {typed:?} in strip {strip:?}");
        // The team channel's green.
        assert!((lettered(&surface, 963).unwrap().2[0] - 32. / 255.).abs() < 1e-3);
    }
    screens.set_chat_entry(None);
    surface.batch.begin();
    screens.draw(&mut surface, &v, [1280., 720.], 0.);
    assert!(lettered(&surface, 963).is_none() && !surface.batch.draws.iter().any(|d| d.texture == 971));
}

#[test]
fn a_draw_says_how_dark_the_end_fade_was() {
    let mut screens = Screens::new(Catalog::default());
    let mut v = view();
    draws(&mut screens, &v, 0.);
    assert!(screens.messages_drawn && screens.end_darkness == 0.);
    // The result shows, then the fade darkens everything drawn: what draws over the battle
    // afterwards (the shared chat box) must darken with it.
    screens.end = Some(super::EndShow { won: Some(true), age: 1., short: false });
    draws(&mut screens, &v, 0.);
    assert!(screens.end_darkness == 0.);
    screens.end = Some(super::EndShow { won: Some(true), age: super::end::SHOWN + 0.5, short: false });
    draws(&mut screens, &v, 0.);
    assert!((screens.end_darkness - 0.5).abs() < 1e-5);
    // The spawn launcher's frames darken too.
    v.phase = Phase::Spawn;
    draws(&mut screens, &v, 0.);
    assert!((screens.end_darkness - 0.5).abs() < 1e-5);
    // The statistics come up on black, drawn over the fade.
    v.phase = Phase::Ended(Outcome::Draw);
    screens.end = Some(super::EndShow { won: Some(true), age: 9., short: false });
    draws(&mut screens, &v, 0.);
    assert!(!screens.messages_drawn && screens.end_darkness == 0.);
}

#[test]
fn menu_chat_uses_the_same_glyphs_positions_tints_and_expiry_as_live_play() {
    let (mut screens, mut surface) = chat_hud();
    let events = [
        said(0, 100, Message::Chat { sender: Some("Cedar"), text: "hold" }),
        said(1, 105, Message::Chat { sender: None, text: "soon" }),
    ];
    let mut v = view();
    v.events = &events;
    let size = [1920., 1080.];
    for (enhanced, tick) in [false, true].into_iter().flat_map(|e| [108, 400, 1007, 1200].map(|tick| (e, tick))) {
        screens.reticle.enhanced = enhanced;
        v.tick = tick;
        surface.batch.begin();
        screens.set_chat_entry(Some(ChatEntry { team: true, draft: "Cedar", cursor: true }));
        screens.draw(&mut surface, &v, size, 0.5);
        let letters = |s: &OwnedUiSurface| [962, 963, 964].map(|page| lettered(s, page));
        let live = letters(&surface);
        assert_eq!(live[2].is_some(), tick != 1200);
        assert!(live[1].is_some());
        surface.batch.begin();
        screens.draw_page_chat(&mut surface, size, &events, tick, 0.5, None);
        // The entry line is where it was. The menu shows no kills, so its chat starts at the top
        // of the list and lies higher.
        let page = letters(&surface);
        if !enhanced {
            // Classic keeps one list, in the same place on both.
            assert_eq!(page, live);
            continue;
        }
        assert_eq!(page[..2], live[..2]);
        assert_eq!(page[2].is_some(), live[2].is_some());
        if let (Some(page), Some(live)) = (page[2], live[2]) {
            assert!(page.0 > live.0 && (page.0 - page.1 - (live.0 - live.1)).abs() < 1e-3);
            assert_eq!(page.2, live.2);
        }
    }
}

#[test]
fn wrapped_deploy_chat_keeps_the_sender_and_last_word_until_the_live_line_expires() {
    let (mut screens, mut surface) = chat_hud();
    let events = [said(0, 100, Message::Chat {
        sender: Some("Cedar"),
        text: "wait for the rest of the squad to cross the ridge at Sundown",
    })];
    let until = events[0].until_tick;
    for size in [[1280., 720.], [1280., 800.], [2560., 1440.]] {
        let width = size[0] * 0.36;
        for enhanced in [false, true] {
            screens.reticle.enhanced = enhanced;
            for tick in [120, until - 1, until + 30] {
                surface.batch.begin();
                screens.draw_page_chat(&mut surface, size, &events, tick, 0., Some(width));
                let [first, last] = [962, 963].map(|page| lettered(&surface, page));
                if tick < until {
                    let (first, last) = (first.unwrap(), last.unwrap());
                    assert!(last.0 < first.1, "last word should wrap below the sender");
                    assert_eq!(first.2, last.2);
                } else {
                    assert!(first.is_none() && last.is_none());
                }
                surface.batch.begin();
                let v = BattleView { tick, events: &events, ..view() };
                screens.draw(&mut surface, &v, size, 0.);
                for (page, menu) in [(962, first), (963, last)] {
                    assert_eq!(lettered(&surface, page).map(|g| g.2), menu.map(|g| g.2));
                }
            }
        }
    }
}

#[test]
fn deploy_chat_column_holds_the_longest_announcement_and_player_line() {
    let (mut screens, mut surface) = chat_hud();
    // The 2005 launcher at 1280x720, and 1280x800 at 1.25 scale, in physical pixels.
    let announcement = format!("{}S", "x".repeat(239));
    let name = format!("C{}", "n".repeat(47));
    let player = format!("{}S", "x".repeat(61));
    for (size, width) in [([1280., 720.], 488.), ([1280., 800.], 452.)] {
        for enhanced in [false, true] {
            screens.reticle.enhanced = enhanced;
            for (sender, text, first) in [(None, announcement.as_str(), 964), (Some(name.as_str()), player.as_str(), 962)] {
                let events = [said(0, 100, Message::Chat { sender, text })];
                surface.batch.begin();
                screens.draw_page_chat(&mut surface, size, &events, 120, 0., Some(width));
                let [sender, end] = [first, 963].map(|page| inked(&surface, page));
                assert_eq!((sender.2, end.2), (1, 1), "{size:?} {enhanced}");
                assert!(end.0 < sender.1);
            }
        }
    }
}

/// The clip-space top and bottom of all glyphs drawn from `page`, and how many there are.
fn inked(surface: &OwnedUiSurface, page: u32) -> (f32, f32, usize) {
    let mut found = (f32::MIN, f32::MAX, 0);
    for d in surface.batch.draws.iter().filter(|d| d.texture == page) {
        for i in d.first / 6 * 4..(d.first + d.count) / 6 * 4 {
            let y = surface.batch.position[i * 3 + 1];
            found = (found.0.max(y), found.1.min(y), found.2);
        }
        found.2 += d.count / 6;
    }
    found
}

/// Five chat lines (the first the oldest), then a kill on every one of the next `kills` ticks.
fn busy(kills: u32) -> Vec<Event<'static>> {
    (0..5)
        .map(|i| said(i, 100 + i, Message::Chat { sender: Some("Cedar"), text: "hold" }))
        .chain((0..kills).map(|i| said(i, 105 + i, Message::Kill { killer: "Kestrel", victim: "Wren", weapon: "", weapon_name: None })))
        .collect()
}

#[test]
fn a_burst_of_kills_leaves_the_chat_in_place_for_its_whole_time() {
    let (mut screens, mut surface) = chat_hud();
    let (quiet, burst) = (busy(0), busy(32));
    let mut v = view();
    v.mode = Mode::Other;
    for size in [[1280., 720.], [1920., 1080.], [3440., 1440.], [1024., 768.], [800., 1000.]] {
        let mut at = |events: &[Event<'_>], tick: u32| {
            let v = BattleView { tick, events, ..v };
            surface.batch.begin();
            screens.draw(&mut surface, &v, size, 0.);
            assert_eq!(screens.omitted_quads, 0);
            (inked(&surface, 961), inked(&surface, 962), lettered(&surface, 962))
        };
        for tick in [140, 600, 999, 1001, 1008, 1030] {
            let (none, alone, ink) = at(&quiet, tick);
            let (kills, chat, among) = at(&burst, tick);
            assert_eq!(none.2, 0);
            assert_eq!((chat, among), (alone, ink), "{size:?} at {tick}");
            // The list still shows its eight newest kills, and the chat
            // lies wholly under them.
            assert_eq!(kills.2, 8, "{size:?} at {tick}");
            assert!(chat.0 < kills.1, "{size:?} at {tick}: {chat:?} under {kills:?}");
        }
        // Every line once, to the end of its fifteen seconds; then none.
        assert_eq!(at(&burst, 999).1 .2, 5);
        assert_eq!(at(&burst, 1004 + 15).1 .2, 0);
        assert_eq!(at(&burst, 1140).0 .2, 0);
    }
}

#[test]
fn the_longer_duration_keeps_player_chat_and_no_kill_notice_or_announcement() {
    let (mut screens, mut surface) = chat_hud();
    let mut events = busy(32);
    // A server announcement, then a notice, on the kills' last tick.
    events.push(said(200, 136, Message::Chat { sender: None, text: "soon" }));
    events.push(said(201, 136, Message::Notice(Caption::Literal("Stone"))));
    for size in [[1280., 720.], [1024., 768.], [3440., 1440.]] {
        let mut at = |long: bool, tick: u32| {
            screens.long_chat = long;
            surface.batch.begin();
            screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick, events: &events, ..view() }, size, 0.);
            [962, 961, 964, 963].map(|page| (inked(&surface, page), lettered(&surface, page).map_or(0., |l| l.2[3])))
        };
        // A new line fades in as fast as ever and nothing moves while the usual time lasts.
        for tick in [101, 108, 140, 600, 999] {
            assert_eq!(at(true, tick), at(false, tick), "{size:?} at {tick}");
        }
        // At the usual time's end the chat stays, whole and solid, under seven kills and the notice.
        let [before, ..] = at(false, 999);
        assert_eq!(at(false, 1030)[0].0 .2, 0);
        let [chat, kills, ..] = at(true, 1003);
        assert_eq!((chat, kills.0 .2), (before, 7), "{size:?}");
        // The kills, the announcement and the notice leave when they always did.
        let [chat, kills, server, notice] = at(true, 1140);
        assert_eq!((chat.0 .2, chat.1), (5, 1.));
        assert_eq!([kills, server, notice].map(|line| line.0 .2), [0; 3]);
        // The chat goes thirty seconds after it came, with the usual fade.
        assert_eq!(at(true, 1899)[0].0 .2, 5);
        assert!((at(true, 1908)[0].1 - 7. / 15.).abs() < 1e-3);
        assert_eq!(at(true, 1920)[0].0 .2, 0);
    }
}

#[test]
fn the_longer_duration_holds_every_row_of_a_wrapped_message() {
    let (mut screens, mut surface) = chat_hud();
    let whole = format!("{}Stone", "maple ".repeat(39));
    let events = [said(0, 100, Message::Chat { sender: Some("Aspen"), text: &whole })];
    for enhanced in [false, true] {
        screens.reticle.enhanced = enhanced;
        let mut at = |long: bool, tick: u32| {
            screens.long_chat = long;
            surface.batch.begin();
            screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick, events: &events, ..view() }, [1024., 768.], 0.);
            // The sender's first letter and the last word's.
            [964, 963].map(|page| inked(&surface, page))
        };
        let full = at(false, 999);
        assert_eq!(full.map(|letter| letter.2), [1, 1]);
        assert!(full[0].1 > full[1].0, "{enhanced}: the message wraps");
        // Both ends stand where they were, to the last tick.
        assert_eq!(at(true, 1899), full, "{enhanced}");
        assert_eq!(at(false, 1030).map(|letter| letter.2), [0; 2]);
        assert_eq!(at(true, 1920).map(|letter| letter.2), [0; 2]);
    }
}

#[test]
fn classic_keeps_its_shared_list_with_the_longer_duration() {
    let (mut screens, mut surface) = chat_hud();
    screens.reticle.enhanced = false;
    screens.long_chat = true;
    let events = busy(32);
    let mut at = |events: &[Event<'_>], tick: u32| {
        surface.batch.begin();
        screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick, events, ..view() }, [1024., 768.], 0.);
        [961, 962].map(|page| inked(&surface, page).2)
    };
    // A burst still pushes chat off the eight rows while the kills last, as in the game.
    assert_eq!(at(&events[..8], 400), [3, 5]);
    assert_eq!(at(&events, 400), [8, 0]);
    // The rows the kills leave show the player's lines until their longer time is over.
    assert_eq!(at(&events, 1140), [0, 5]);
    assert_eq!(at(&events, 1140 + 900), [0, 0]);
}

#[test]
fn a_long_message_shows_its_last_word_or_says_that_it_goes_on() {
    let (mut screens, mut surface) = chat_hud();
    surface.fonts[1].glyphs.get_mut(&u16::from(b'.')).unwrap().page = 965;
    let step = (21. * super::paint::TEXT_SCALE) as f32;
    let mut at = |sender: Option<&str>, text: &str, kills: u32, tracked: bool| {
        // The newest message is the long one.
        let mut events = busy(kills);
        events.push(said(99, 140, Message::Chat { sender, text }));
        let v = BattleView { mode: Mode::Other, tick: 400, events: &events, ..view() };
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        // Its first letter, its last word's, the dots after it, and the newest kills.
        [964, 963, 965, 961].map(|page| inked(&surface, page))
    };
    // The six rows hold the longest text a server passes on, down to its last word.
    let whole = format!("{}Stone", "maple ".repeat(39));
    let [first, last, dots, kills] = at(None, &whole, 32, false);
    assert_eq!((first.2, last.2, dots.2, kills.2), (1, 1, 0, 8));
    assert!((first.0 - last.0 - 5. * step).abs() < 2. && first.0 < kills.1);
    // After the longest name it does not fit: its start, and dots on the sixth row.
    let name = format!("Aspen{}", "e".repeat(43));
    let [first, last, dots, kills] = at(Some(&name), &whole, 32, false);
    assert_eq!((first.2, last.2, dots.2, kills.2), (1, 0, 3, 8));
    assert!((first.1 - dots.1 - 5. * step).abs() < 2.);
    // A word too long for a row breaks anywhere, dots included.
    assert_eq!(at(Some(&name), &"m".repeat(240), 0, false)[2].2, 3);
    // However little is left over, all three dots show.
    for extra in 0..60 {
        let dots = at(Some(&name), &format!("{} a", "m".repeat(150 + extra)), 0, false)[2].2;
        assert!(dots == 0 || dots == 3, "{extra}: {dots}");
    }
    // The headset's four rows hold less, the same with kills or without.
    let short = format!("{}Stone", "maple ".repeat(14));
    for (text, ends) in [(short, (1, 1, 0)), (whole, (1, 0, 3))] {
        let [first, last, dots, _] = at(None, &text, 0, true);
        assert_eq!((first.2, last.2, dots.2), ends);
        let among = at(None, &text, 32, true);
        assert_eq!((among[..3].to_vec(), among[3].2), (vec![first, last, dots], 3));
    }
}

/// Each drawn quad's texture and corners' extents (left, right, bottom, top) in clip space.
fn boxes(surface: &OwnedUiSurface) -> Vec<(u32, [f32; 4])> {
    let quads = |d: &bfe_render::interface::Draw| d.first / 6..(d.first + d.count) / 6;
    let extent = |q: usize, axis: usize| {
        let at = (0..4).map(move |i| surface.batch.position[q * 12 + i * 3 + axis]);
        [at.clone().fold(f32::MAX, f32::min), at.fold(f32::MIN, f32::max)]
    };
    let all = surface.batch.draws.iter().flat_map(|d| quads(d).map(move |q| (d.texture, q)));
    all.map(|(texture, q)| (texture, [extent(q, 0), extent(q, 1)].concat().try_into().unwrap())).collect()
}

#[test]
fn chat_covers_none_of_a_full_jetpack_bar_or_the_statistics() {
    // The statistics' icons stand where the 2005 HUD has them, pinned to the window's foot.
    let mut screens = super::layout_tests::jetpack_screens_after(&format!(
        r#"{MESSAGE_LIST},{{"name":"group","values":["player1stats"],"children":[{{"name":"position","values":[30,887]}},
        {{"name":"FadeHoldTime","values":[5]}},{{"name":"Bitmap","values":["player1statspoints.icon"],"children":[
        {{"name":"Bitmap","values":["star"]}},{{"name":"BitmapRect","values":[40,40]}},{{"name":"position","values":[0,-546.4]}}]}}]}},"#
    ));
    screens.reticle.enhanced = true;
    screens.catalog.push_language([("game.infomsg.killed", "%s got %s")]);
    let (_, mut surface) = chat_hud();
    surface.textures.extend([("fillpic".into(), 941), ("strippic".into(), 942), ("mesh.field".into(), 943), ("mesh.plate".into(), 944), ("star".into(), 945)]);
    let scores = [ScoreRow { player: 4, team: 7, name: "Kite", score: 3, kills: 2, deaths: 0, assists: 0, ping: None }];
    let text = "Cedar ".repeat(33);
    let mut events = busy(32);
    events.push(said(99, 140, Message::Chat { sender: None, text: &text }));
    let mut v = BattleView { mode: Mode::Other, events: &events, scores: &scores, ..super::layout_tests::soldier_view() };
    // The shipped small font is 17 high, the built-in fallback 21.
    for height in [17., 21.] {
        surface.fonts[1].height = height;
        for glyph in surface.fonts[1].glyphs.values_mut() {
            glyph.bounds[3] = height - 2.;
        }
        for size in [[1280., 720.], [1920., 1080.], [3440., 1440.], [1024., 768.], [800., 1000.]] {
            // Fully faded in, full.
            for tick in [400, 410] {
                v.tick = tick;
                v.jet = Some(JetFuel { fuel: 1., threshold: 0.25 });
                surface.batch.begin();
                screens.draw(&mut surface, &v, size, 0.);
            }
            let chat = inked(&surface, 962);
            let (bar, rest): (Vec<_>, Vec<_>) = boxes(&surface).into_iter().partition(|(t, _)| (941..=945).contains(t));
            assert_eq!(bar.len(), 5);
            for (texture, [l, r, b, t]) in &bar {
                let clear = |[left, right, bottom, top]: &[f32; 4]| left >= r || right <= l || bottom >= t || top <= b;
                assert!(rest.iter().all(|(_, quad)| clear(quad)), "{height} {size:?}: {texture}");
            }
            // At these shapes they stand side by side, so that is no accident of height.
            if size[0] > size[1] {
                assert!(bar.iter().any(|(_, [_, _, b, t])| chat.1 < *t && chat.0 > *b), "{height} {size:?}");
                // All six rows fit above the statistics in the shipped size, three in the fallback's.
                let rows = ((chat.0 - chat.1) / (height * super::paint::TEXT_SCALE) as f32).ceil();
                assert_eq!(rows, if height == 17. { 6. } else { 3. }, "{size:?}");
            }
            // The chat does not move when the player has no jetpack.
            v.jet = None;
            surface.batch.begin();
            screens.draw(&mut surface, &v, size, 0.);
            assert_eq!(inked(&surface, 962), chat);
        }
    }
}

#[test]
fn the_headset_panel_keeps_the_chat_above_the_kills_within_its_eight_rows() {
    let (mut screens, mut surface) = chat_hud();
    surface.batch.track_anchors = true;
    let mut v = view();
    v.mode = Mode::Other;
    v.tick = 400;
    let mut at = |events: &[Event<'_>]| {
        surface.batch.begin();
        screens.draw(&mut surface, &BattleView { events, ..v }, [1024., 768.], 0.);
        use bfe_render::interface::{Anchor, Instrument};
        let messages = |a: &Anchor| matches!(a, Anchor::Instrument(Instrument::Messages, _));
        let span = surface.batch.anchors.iter().find(|(_, a)| messages(a)).unwrap().0.clone();
        let ys = span.flat_map(|q| (0..4).map(move |i| q * 12 + i * 3 + 1)).map(|i| surface.batch.position[i]);
        let height = ys.clone().fold(f32::MIN, f32::max) - ys.fold(f32::MAX, f32::min);
        (inked(&surface, 961), inked(&surface, 962), height)
    };
    let (alone, _, full) = at(&busy(32)[5..]);
    let (_, chat, _) = at(&busy(0));
    let (kills, among, both) = at(&busy(32));
    assert_eq!(alone.2, 8);
    // Four chat rows in the panel's top, a row between, three kills: no taller than before.
    assert_eq!((among, chat.2, kills.2), (chat, 4, 3));
    assert!(among.1 > kills.0, "{among:?} over {kills:?}");
    assert!(both <= full + 1., "{both} within {full}");
}

#[test]
fn one_kill_or_notice_moves_no_headset_chat_from_its_arrival_to_its_end() {
    let (mut screens, mut surface) = chat_hud();
    surface.batch.track_anchors = true;
    let talk: Vec<_> = (0..5).map(|i| said(i, 900 + i, Message::Chat { sender: Some("Cedar"), text: "Cedar" })).collect();
    let mut chat = |events: &[Event<'_>], tick: u32| {
        surface.batch.begin();
        screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick, events, ..view() }, [1024., 768.], 0.);
        let quads = boxes(&surface).into_iter().filter(|(page, _)| *page == 962).collect::<Vec<_>>();
        (quads, inked(&surface, 961).2)
    };
    for other in [
        Message::Kill { killer: "Kestrel", victim: "Wren", weapon: "", weapon_name: None },
        Message::Notice(Caption::Literal("Kestrel")),
    ] {
        // It comes at 1000 while the chat is up; or came at 60, and leaves under it.
        for (born, ticks) in [(1000, [999, 1000, 1010, 1500]), (60, [950, 959, 970, 1100])] {
            let mut events = talk.clone();
            events.push(said(9, born, other));
            let mut listed = 0;
            for tick in ticks {
                let shown = if tick < born { &events[..5] } else { &events[..] };
                let ((alone, none), (among, count)) = (chat(&talk, tick), chat(shown, tick));
                assert_eq!((alone.len(), none), (8, 0));
                assert_eq!(among, alone, "{born} {tick}");
                listed += count;
            }
            assert!(listed > 0);
        }
    }
}

#[test]
fn a_kill_list_that_fills_the_batch_costs_its_oldest_lines_and_no_chat() {
    let (mut screens, mut surface) = chat_hud();
    let list = MESSAGE_LIST
        .replace("0.01,0.08", "0.01,0.04")
        .replace(r#""values":[8]"#, r#""values":[34]"#)
        .replace(r#"{"name":"TextFont""#, r#"{"name":"TextStyle","values":["Shadow"]},{"name":"TextFont""#);
    screens.catalog.layout = Layout::read(
        [r#"{"file":"1playerhud","entries":["#, &list, "]}"].concat().as_bytes(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    )
    .unwrap();
    surface.fonts[1].height = 17.;
    surface.fonts[1].glyphs.get_mut(&u16::from(b'Z')).unwrap().page = 966;
    // Six rows of chat, far more quads than the kills leave for the line being typed.
    let long = "Cedar ".repeat(38);
    let mut events = vec![said(0, 100, Message::Chat { sender: Some("Cedar"), text: &long })];
    let kill = |killer| Message::Kill { killer, victim: "Wren of the ford", weapon: "", weapon_name: None };
    // The oldest is a K, the newest an S.
    events.push(said(5, 105, kill("Kestrel of the mill")));
    events.extend((6..36).map(|i| said(i, 100 + i, kill("heron of the mill"))));
    events.push(said(36, 136, kill("Swift of the mill")));
    let mut at = |events: &[Event<'_>]| {
        surface.batch.begin();
        screens.set_chat_entry(Some(ChatEntry { team: false, draft: &"Z".repeat(62), cursor: true }));
        screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick: 400, events, ..view() }, [1280., 720.], 0.);
        let chat = boxes(&surface).into_iter().filter(|(page, _)| *page == 962).collect::<Vec<_>>();
        (chat, [961, 963, 966].map(|page| inked(&surface, page).2), screens.omitted_quads)
    };
    let (alone, _, whole) = at(&events[..1]);
    assert_eq!((alone.len(), whole), (78, 0));
    let (among, [oldest, newest, typed], omitted) = at(&events);
    assert!(omitted > 0);
    assert_eq!(among, alone);
    // The newest kill and "Say:", then the whole draft, each with its shadow.
    assert_eq!((oldest, newest, typed), (0, 4, 124));
}

#[test]
fn chat_and_kills_both_stay_on_the_screen_wherever_a_mod_puts_the_list() {
    let (mut screens, mut surface) = chat_hud();
    let events = busy(32);
    let mut drawn = 0;
    for top in [0, 30, 61, 160, 300, 540, 700] {
        for rows in [1, 3, 8, 14, 20, 30] {
            if f64::from(top) + f64::from(rows) * 21. * super::paint::TEXT_SCALE > 768. {
                continue;
            }
            screens.catalog.layout = Layout::read(
                format!(r#"{{"file":"1playerhud","entries":[{{"name":"MultilineText","values":["notes"],"children":[
                    {{"name":"position","values":[10,{top}]}},{{"name":"Rect","values":[500,200]}},{{"name":"NumLines","values":[{rows}]}},
                    {{"name":"EventText","values":["player1.message"]}}]}}]}}"#)
                .as_bytes(),
                br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
            )
            .unwrap();
            for size in [[1024., 768.], [1920., 1080.], [800., 1000.]] {
                let v = BattleView { mode: Mode::Other, tick: 400, events: &events, ..view() };
                surface.batch.begin();
                screens.draw(&mut surface, &v, size, 0.);
                let (kills, chat) = (inked(&surface, 961), inked(&surface, 962));
                let case = format!("{rows} rows at {top}, {size:?}: {kills:?} {chat:?}");
                assert!(kills.0 <= 384. && kills.1 >= -384. && chat.0 <= 384. && chat.1 >= -384., "{case}");
                assert!(chat.0 < kills.1 || kills.0 < chat.1, "{case}");
                assert_eq!(chat.2, rows.min(5) as usize, "{case}");
                // Only a list with room on neither side gives rows up, and never more than the chat takes.
                assert!(kills.2 <= rows as usize && kills.2 + 7 >= rows as usize && kills.2 > 0, "{case}");
                drawn += 1;
            }
        }
    }
    assert!(drawn > 60, "{drawn}");
}

#[test]
fn classic_lists_chat_and_kills_together_as_the_game_does() {
    let (mut screens, mut surface) = chat_hud();
    screens.reticle.enhanced = false;
    surface.fonts[1].glyphs.get_mut(&u16::from(b'.')).unwrap().page = 965;
    let step = (21. * super::paint::TEXT_SCALE) as f32;
    let mut at = |events: &[Event<'_>], tracked: bool| {
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick: 400, events, ..view() }, [1024., 768.], 0.);
        [961, 962, 964, 965].map(|page| inked(&surface, page))
    };
    for tracked in [false, true] {
        // The eight newest lines, whatever they are.
        for (kills, listed) in [(0, (0, 5)), (3, (3, 5)), (4, (4, 4)), (7, (7, 1)), (8, (8, 0)), (32, (8, 0))] {
            let [kill, chat, ..] = at(&busy(kills), tracked);
            assert_eq!((kill.2, chat.2), listed, "{tracked} {kills}");
        }
    }
    // In the order they came, a row each.
    let kill = Message::Kill { killer: "Kestrel", victim: "Wren", weapon: "", weapon_name: None };
    let chat = |sender, text| Message::Chat { sender, text };
    let [kill_at, chat_at, admin_at, _] = at(&[said(0, 100, kill), said(1, 110, chat(Some("Cedar"), "hold")), said(2, 120, chat(None, "soon"))], false);
    assert!((kill_at.0 - chat_at.0 - step).abs() < 1.5 && (chat_at.0 - admin_at.0 - step).abs() < 1.5);
    let [_, _, first, _] = at(&[said(0, 100, chat(None, "soon")), said(1, 110, kill)], false);
    assert!((first.0 - kill_at.0).abs() < 1e-3);
    // A long line that no longer fits loses its first rows, and says nothing of it.
    let long = "maple ".repeat(20);
    let mut events = vec![said(0, 100, chat(None, &long))];
    events.extend((1..8).map(|i| said(i, 100 + i, kill)));
    let [kills, _, first, dots] = at(&events, false);
    assert_eq!((kills.2, first.2, dots.2), (7, 0, 0));
    assert!((kills.0 - (kill_at.0 - step)).abs() < 1.5);
}

/// The message list at `position` (as the definition writes it) of `rows` rows, its text broken at
/// `width` and shadowed or not, before the elements `after` (each led by its comma).
fn list_at(position: &str, rows: usize, width: u32, shadow: bool, after: &str) -> Layout {
    // The definition gives the text box as a share of the plane.
    let share = f64::from(width) / 1024.;
    let style = if shadow { r#"{"name":"TextStyle","values":["Shadow"]},"# } else { "" };
    let text = format!(r#"{{"file":"1playerhud","entries":[{{"name":"MultilineText","values":["notes"],"children":[
        {{"name":"position","values":[{position}]}},{{"name":"Rect","values":[{width},200]}},{{"name":"NumLines","values":[{rows}]}},
        {{"name":"EventText","values":["player1.message"]}},{{"name":"format","values":["Format"],"children":[{style}
        {{"name":"TextBox","values":[{share},0.25]}},{{"name":"TextFont","values":["gamefont_small"]}}]}}]}}{after}]}}"#);
    Layout::read(text.as_bytes(), br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap()
}

#[test]
fn kills_fill_a_tall_list_until_this_player_is_spoken_to() {
    let (mut screens, mut surface) = chat_hud();
    screens.catalog.layout = list_at(r#"0.01,0.08,0,"Viewport""#, 28, 512, false, "");
    let mut at = |events: &[Event<'_>]| {
        surface.batch.begin();
        screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick: 400, events, ..view() }, [1024., 768.], 0.);
        [961, 962].map(|page| inked(&surface, page).2)
    };
    let mut events = busy(32);
    assert_eq!(at(&events[5..]), [28, 0]);
    assert_eq!(at(&events), [22, 5]);
    // Talk for someone else takes no rows.
    for line in &mut events[..5] {
        line.audience = Audience::Player(view().player + 1);
    }
    assert_eq!(at(&events), [28, 0]);
}

#[test]
fn long_chat_leaves_room_for_the_newest_kill_the_warning_and_the_line_being_typed() {
    use super::playing::LEAVING_KEY;
    let (mut screens, mut surface) = chat_hud();
    screens.catalog.layout = list_at(r#"0.01,0.08,0,"Viewport""#, 8, 1000, true, "");
    let warning = "Return to the battlefield";
    screens.catalog.push_language([(LEAVING_KEY, warning)]);
    surface.fonts[1].glyphs.get_mut(&u16::from(b'i')).unwrap().advance = 3.;
    surface.fonts[1].glyphs.get_mut(&u16::from(b'Z')).unwrap().page = 966;
    for glyph in surface.fonts[3].glyphs.values_mut() {
        glyph.page = 967;
    }
    let long = "i".repeat(160);
    let mut events: Vec<_> = (0..6).map(|i| said(i, 100 + i, Message::Chat { sender: Some("Cedar"), text: &long })).collect();
    let kill = |killer| Message::Kill { killer, victim: "Wren", weapon: "", weapon_name: None };
    events.extend((0..31).map(|i| said(i, 110 + i, kill("heron"))));
    events.push(said(31, 141, kill("Kestrel")));
    for tracked in [false, true] {
        surface.batch.begin();
        surface.batch.track_anchors = tracked;
        screens.set_chat_entry(Some(ChatEntry { team: true, draft: &"Z".repeat(62), cursor: true }));
        let v = BattleView { mode: Mode::Other, tick: 400, events: &events, leaving: true, ..super::layout_tests::soldier_view() };
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        // Each letter with its shadow; the warning has none.
        let [chat, kill, typed, warned] = [962, 961, 966, 967].map(|page| inked(&surface, page).2);
        assert!(chat >= if tracked { 2 } else { 8 }, "{tracked}: {chat}");
        assert_eq!((kill, typed, warned), (2, 124, warning.len()), "{tracked}");
    }
}

#[test]
fn a_message_that_partly_fits_keeps_who_said_it() {
    let (mut screens, mut surface) = chat_hud();
    surface.fonts[1].glyphs.get_mut(&u16::from(b'.')).unwrap().page = 965;
    let long = "maple maple maple maple maple maple maple maple maple Stone";
    let mut events = vec![said(9, 90, Message::Chat { sender: Some("Aspen"), text: long })];
    events.extend(busy(8));
    let v = BattleView { mode: Mode::Other, tick: 400, events: &events, ..view() };
    screens.draw(&mut surface, &v, [1024., 768.], 0.);
    let [first, last, dots, short] = [964, 963, 965, 962].map(|page| inked(&surface, page));
    assert_eq!((first.2, last.2, dots.2, short.2), (1, 0, 3, 5));
    assert!(first.1 > short.0);
}

#[test]
fn the_dots_of_a_cut_message_stay_inside_its_width() {
    let (mut screens, mut surface) = chat_hud();
    surface.fonts[1].glyphs.get_mut(&u16::from(b'.')).unwrap().page = 965;
    let events = [said(0, 100, Message::Chat { sender: Some("Cedar"), text: "maple maple maple" })];
    let mut most = 0;
    for width in 13..80 {
        screens.catalog.layout = list_at("10,60", 1, width, false, "");
        let mut draw = |events: &[Event<'_>]| {
            surface.batch.begin();
            screens.draw(&mut surface, &BattleView { mode: Mode::Other, tick: 400, events, ..view() }, [1024., 768.], 0.);
            boxes(&surface)
        };
        // The message is drawn after the rest of the HUD.
        let rest = draw(&[]).len();
        let right = draw(&events)[rest..].iter().map(|(_, [_, right, ..])| *right).fold(f32::MIN, f32::max);
        assert!(right <= 10. + width as f32 - 512. + 0.01, "{width}: {right}");
        let dots = inked(&surface, 965).2;
        assert!(dots >= most && dots > 0, "{width}: {dots}");
        most = dots;
    }
    assert_eq!(most, 3);
}

#[test]
fn chat_skips_rows_that_would_cover_an_instrument_in_an_unusual_place() {
    let (mut screens, mut surface) = chat_hud();
    surface.fonts[1].height = 17.;
    surface.textures.extend([("star".into(), 945), ("fillpic".into(), 941), ("disc".into(), 946), ("chart".into(), 947)]);
    let icon = r#",{"name":"group","values":["player1stats"],"children":[{"name":"position","values":[30,887]},{"name":"FadeHoldTime","values":[5]},
        {"name":"Bitmap","values":["player1statspoints.icon"],"children":[{"name":"Bitmap","values":["star"]},{"name":"BitmapRect","values":[40,40]},
        {"name":"position","values":[0,-546.4]}]}]}"#;
    let bar = r#",{"name":"group","values":["player1jetpackbar"],"children":[{"name":"position","values":[145,250]},{"name":"FadeHoldTime","values":[2]},{"name":"BarBitmap","values":["fuel"],
        "children":[{"name":"Bitmap","values":["fillpic"]},{"name":"EventValue","values":["player1.jetFuelFraction"]},{"name":"BitmapRect","values":[15,180]}]}]}"#;
    let map = r#",{"name":"map","values":["player1map"],"children":[{"name":"position","values":[105,324]},{"name":"Scale","values":[0.82,0.82,0.82]},
        {"name":"BackdropSmall","values":["BackdropSmall"],"children":[{"name":"MASK","values":["disc"]},{"name":"texcoords","values":[0,0,0.5,0.5]}]}]}"#;
    let scores = [ScoreRow { player: 4, team: 7, name: "Kite", score: 3, kills: 2, deaths: 0, assists: 0, ping: None }];
    let events = busy(32);
    for (after, page, rows) in [(icon, 945, 14), (bar, 941, 8), (map, 947, 8)] {
        screens.catalog.layout = list_at(r#"0.01,0.08,0,"Viewport""#, rows, 512, false, after);
        let mut v = BattleView { mode: Mode::Other, events: &events, scores: &scores, map_image: "chart", ..super::layout_tests::soldier_view() };
        v.jet = Some(JetFuel { fuel: 1., threshold: 0.25 });
        for tick in [400, 410] {
            v.tick = tick;
            surface.batch.begin();
            screens.draw(&mut surface, &v, [1024., 768.], 0.);
        }
        let all = boxes(&surface);
        let [left, right, bottom, top] = all.iter().find(|(texture, _)| *texture == page).unwrap_or_else(|| panic!("no {page}")).1;
        let (kills, chat) = (inked(&surface, 961), inked(&surface, 962));
        assert!(chat.2 >= 3 && kills.2 >= 3, "{page}: {chat:?} {kills:?}");
        assert!(chat.0 < kills.1, "{page}: {chat:?} {kills:?}");
        // No letter of the text font lies on it.
        let clear = |[l, r, b, t]: &[f32; 4]| *l >= right || *r <= left || *b >= top || *t <= bottom;
        for (texture, quad) in all.iter().filter(|(_, q)| q[1] - q[0] < 12. && q[3] - q[2] > 12. && q[0] < 0.) {
            assert!(*texture == page || !matches!(texture, 1 | 961..=964) || clear(quad), "{page}: {quad:?}");
        }
    }
}

fn lock_target(range: f32) -> Target<'static> {
    Target {
        team: 12,
        name: Caption::Literal("Thistle"),
        lock: Lock::Locked,
        bracket: Some([0.48, 0.48, 0.52, 0.52].map(Sample::steady)),
        range,
        ..Target::default()
    }
}

fn space_gun() -> Vehicle<'static> {
    Vehicle {
        subject: Subject::default(),
        seat: Seat::Gunner,
        map_pose: None,
        hull: Gauge::default(),
        speed: Gauge::default(),
        boost: None,
        slots: [None, None],
        landing: None,
        flight: Flight::None,
        ground: None,
    }
}

// On the ground the corners close in over the target's own distances: a vehicle's from 20 m to
// 100 m, a soldier's within 15 m, whose marks are gone from 500 m.
#[test]
fn a_locks_corners_close_in_by_the_targets_own_distances() {
    let tree = br#"{"file":"1playerhud","entries":[{"name":"Bitmap","values":["LockedOnScreen"],"children":[
        {"name":"Bitmap","values":["leaf"]},{"name":"BitmapRect","values":[20,20]}]}]}"#;
    let mut cat = Catalog::default();
    cat.layout = Layout::read(tree.as_slice(), br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut screens = Screens::new(cat);
    let mut v = view();
    let mut width = |range: f32, person: bool| {
        let mut surface = OwnedUiSurface::default();
        surface.textures.insert("leaf".into(), 951);
        v.locked = Some(Target { person, ..lock_target(range) });
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let xs: Vec<f32> = surface.batch.draws.iter().filter(|d| d.texture == 951)
            .flat_map(|d| d.first / 6..(d.first + d.count) / 6)
            .flat_map(|q| (0..4).map(move |i| q * 12 + i * 3))
            .map(|i| surface.batch.position[i]).collect();
        xs.iter().copied().reduce(f32::max).zip(xs.iter().copied().reduce(f32::min)).map(|(a, b)| a - b)
    };
    let corners = 2. * 20. * 1.2;
    let near = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-3);
    assert!(near(width(12., false), corners + 2. * 20. * 3.));
    assert!(near(width(60., false), corners + 2. * 20. * 1.5));
    assert!(near(width(140., false), corners));
    assert!(near(width(7.5, true), corners + 2. * 20. * 1.5));
    assert!(near(width(40., true), corners));
    assert_eq!(width(501., true), None);
}

// The panel at the lower right belongs to craft and ships' guns; on foot the lock has its corners
// only, and what the reticle is on keeps its own panel beside them.
#[test]
fn the_lock_panel_shows_only_in_the_air_with_its_distance_arrow_and_badge() {
    let tree = br#"{"file":"1playerhud","entries":[
        {"name":"BarBitmap","values":["low"],"children":[{"name":"Bitmap","values":["slab"]},{"name":"BitmapRect","values":[90,8]},
            {"name":"EventValue","values":["player1.lockOnHealthFraction"]}]},
        {"name":"Bitmap","values":["player1lockon.flag"],"children":[{"name":"Bitmap","values":["pennon"]},{"name":"BitmapRect","values":[30,30]}]},
        {"name":"group","values":["player1lockon.directionIconGroup"],"children":[{"name":"position","values":[300,300]},
            {"name":"Bitmap","values":["player1lockon.directionIcon"],"children":[{"name":"Bitmap","values":["sprig"]},{"name":"BitmapRect","values":[10,10,"Center","Center"]}]}]}
        ]}"#;
    let mut cat = Catalog::default();
    cat.layout = Layout::read(tree.as_slice(), br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
    let mut screens = Screens::new(cat);
    let mut v = view();
    let full = Gauge { value: Sample::steady(1.), maximum: 1. };
    let mut draw = |vehicle: Option<Vehicle<'static>>, above: Option<bool>, flag: bool| {
        let mut surface = OwnedUiSurface::default();
        surface.textures.extend([("slab".into(), 961), ("pennon".into(), 962), ("sprig".into(), 963)]);
        v.vehicle = vehicle;
        v.locked = Some(Target { health: Some(full), above, flag, ..lock_target(30.) });
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let shown = [961, 962, 963].map(|t| surface.batch.draws.iter().any(|d| d.texture == t));
        let top = surface.batch.draws.iter().find(|d| d.texture == 963).map(|d| surface.batch.position[d.first / 6 * 12 + 1]);
        (shown, top)
    };
    assert_eq!(draw(None, Some(true), true).0, [false; 3]);
    assert_eq!(draw(Some(space_gun()), None, false).0, [true, false, false]);
    let (shown, up) = draw(Some(space_gun()), Some(true), true);
    assert_eq!(shown, [true; 3]);
    let down = draw(Some(space_gun()), Some(false), true).1;
    assert!((up.unwrap() - down.unwrap() - 10.).abs() < 1e-3, "{up:?} {down:?}");
}

// A launcher's mark halves over the first half of its lock and turns half a circle over the
// second, red at the end.
#[test]
fn a_homing_mark_closes_then_turns_and_ends_red() {
    let mut cat = Catalog::default();
    cat.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"group","values":["player1weapon1lockon"],"children":[
            {"name":"Model3D","values":["burr"],"children":[{"name":"Mesh","values":["burr_mesh"]},{"name":"EventColor","values":["player1.weapon1.chargeColor"]}]}]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[{"name":"TransformNumberColor","values":["burr"],"children":[
            {"name":"NumberColor","values":[0,255,255,255]},{"name":"NumberColor","values":[0.99,255,255,255]},{"name":"NumberColor","values":[1,255,0,0]},
            {"name":"EventInput","values":["player1.weapon1.heat"]},{"name":"EventOutput","values":["player1.weapon1.chargeColor"]}]}]}"#.as_slice(),
    ).unwrap();
    cat.meshes.insert("burr_mesh".into(), "burr_icon".into());
    cat.bounds.insert("burr_icon".into(), [-1., -1., 1., 1.]);
    let mut screens = Screens::new(cat);
    let mut v = view();
    v.locked = Some(lock_target(30.));
    let mut draw = |progress: f32| {
        let mut surface = OwnedUiSurface::default();
        surface.textures.insert("burr_icon".into(), 971);
        v.homing[0] = Some(Homing { at: [0.5, 0.5], progress });
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let q = surface.batch.draws.iter().find(|d| d.texture == 971).unwrap().first / 6;
        let corner = [surface.batch.position[q * 12], surface.batch.position[q * 12 + 1]];
        (corner, surface.batch.tint[q * 16 + 1])
    };
    let (open, white) = draw(0.);
    let (half, _) = draw(0.5);
    let (turned, _) = draw(0.75);
    let (done, green) = draw(1.);
    assert!((half[0] - open[0] * 0.5).abs() < 1e-3);
    assert!((turned[0] + turned[1].signum() * half[0].abs()).abs() < 1e-2 || (turned[0] - half[0]).abs() > 1e-2);
    assert!((done[0] + half[0]).abs() < 1e-3 && (done[1] + half[1]).abs() < 1e-3);
    assert_eq!((white, green), (1., 0.));
}

// The missile warning fades in over its time, fades out after the missile, and is for craft and guns.
#[test]
fn a_missile_warning_comes_and_goes_with_the_missile() {
    let mut cat = Catalog::default();
    cat.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[{"name":"text","values":["alarm"],"children":[{"name":"EventEnable","values":["player1.missileLock"]},
            {"name":"text","values":["Bee"]},{"name":"TextFont","values":["gamefont_tiny"]},{"name":"FadeInTime","values":[0.5]},{"name":"FadeOutTime","values":[1]}]}]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
    ).unwrap();
    let mut screens = Screens::new(cat);
    let mut v = view();
    let mut draw = |tick: u32, missile: Option<f32>, vehicle: Option<Vehicle<'static>>| {
        let mut surface = OwnedUiSurface::default();
        for glyph in surface.fonts[0].glyphs.values_mut() {
            glyph.page = 981;
            glyph.advance = 6.;
        }
        v.tick = tick;
        v.missile = missile;
        v.vehicle = vehicle;
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        surface.batch.draws.iter().find(|d| d.texture == 981).map(|d| surface.batch.tint[d.first / 6 * 16 + 3])
    };
    assert_eq!(draw(100, Some(80.), None), None);
    draw(200, Some(80.), Some(space_gun()));
    let rising = draw(215, Some(70.), Some(space_gun())).unwrap();
    let full = draw(230, Some(60.), Some(space_gun())).unwrap();
    let falling = draw(260, None, Some(space_gun())).unwrap();
    assert!((rising - full / 2.).abs() < 0.02 && (falling - full / 2.).abs() < 0.02, "{rising} {full} {falling}");
    assert_eq!(draw(291, None, Some(space_gun())), None);
}

// Holding a charge weapon fills the primary weapon ring around the reticle, clears immediately
// when the hold ends on fire or cancel, and leaves homing lock marks untouched.
#[test]
fn a_charging_primary_weapon_fills_the_reticle_ring_and_clears_on_release() {
    let mut cat = Catalog::default();
    cat.layout = Layout::read(
        br#"{"file":"1playerhud","entries":[
            {"name":"group","values":["player1reticule"],"children":[
                {"name":"position","values":[0.5,0.5,0,"Viewport"]},
                {"name":"BarSegmented","values":["heat"],"children":[
                    {"name":"Rect","values":[0.09,0.12,"Center","Center","Viewport"]},
                    {"name":"NumSegments","values":[10]},
                    {"name":"AngleStart","values":[-150]},{"name":"AngleEnd","values":[150]},
                    {"name":"EventValue","values":["player1.weapon1.heat"]},
                    {"name":"EventColor","values":["player1.weapon1.heatcolor"]},
                    {"name":"Segment","values":["seg"],"children":[{"name":"Bitmap","values":["charge_seg"]},{"name":"BitmapRect","values":[0.01,0.01,"Center","Center","Viewport"]}]}
                ]}
            ]},
            {"name":"group","values":["player1weapon1lockon"],"children":[
                {"name":"Model3D","values":["burr"],"children":[{"name":"Mesh","values":["burr_mesh"]},{"name":"EventColor","values":["player1.weapon1.chargeColor"]}]}
            ]}
        ]}"#.as_slice(),
        br#"{"file":"hudtransforms","entries":[
            {"name":"TransformNumberColor","values":["heat_ramp"],"children":[
                {"name":"EventInput","values":["player1.weapon1.heat"]},
                {"name":"EventOutput","values":["player1.weapon1.heatcolor"]},
                {"name":"NumberColor","values":[0.0,0,200,255]},
                {"name":"NumberColor","values":[1.0,255,40,0]}
            ]},
            {"name":"TransformNumberColor","values":["lock_ramp"],"children":[
                {"name":"EventInput","values":["player1.weapon1.heat"]},
                {"name":"EventOutput","values":["player1.weapon1.chargeColor"]},
                {"name":"NumberColor","values":[0.0,255,255,255]},
                {"name":"NumberColor","values":[1.0,255,0,0]}
            ]}
        ]}"#.as_slice(),
    ).unwrap();
    cat.meshes.insert("burr_mesh".into(), "burr_icon".into());
    cat.bounds.insert("burr_icon".into(), [-1., -1., 1., 1.]);
    let mut screens = Screens::new(cat);
    let draw = |screens: &mut Screens, charge: Option<f32>, with_lock: bool| {
        let mut surface = OwnedUiSurface::default();
        surface.textures.extend([("charge_seg".into(), 991), ("burr_icon".into(), 992)]);
        let mut v = view();
        v.body = Some(Body {
            subject: Subject { id: 1, generation: 1 },
            role: Role::Trooper,
            health: Gauge { value: Sample::steady(1.), maximum: 1. },
            stamina: Gauge { value: Sample::steady(1.), maximum: 1. },
            exhausted: false,
            blocking: false,
            map: [Sample::default(); 2],
            yaw: Sample::steady(0.),
            reticle: "",
            slots: [
                Some(Slot {
                    kind: SlotKind::Weapon,
                    name: Caption::Literal("Arc"),
                    icon: "",
                    changed_at: None,
                    rounds: Some(5),
                    reserve: Some(25),
                    charge: charge.map(|c| Gauge { value: Sample::steady(c), maximum: 1. }),
                    ready_at: None,
                    clip: None,
                    heat: None,
                    overheated: false,
                    refire: None,
                }),
                None,
            ],
        });
        if with_lock {
            v.locked = Some(lock_target(25.));
            v.homing[0] = Some(Homing { at: [0.5, 0.5], progress: 0.75 });
        }
        screens.draw(&mut surface, &v, [1024., 768.], 0.);
        let segments: usize = surface.batch.draws.iter().filter(|d| d.texture == 991).map(|d| d.count / 6).sum();
        let lock_drawn = surface.batch.draws.iter().any(|d| d.texture == 992);
        let red = surface.batch.draws.iter().find(|d| d.texture == 991).map(|d| surface.batch.tint[d.first / 6 * 16]);
        (segments, red, lock_drawn)
    };
    assert_eq!(draw(&mut screens, None, false), (0, None, false));
    let (mid_segs, mid_red, _) = draw(&mut screens, Some(0.5), false);
    let (full_segs, full_red, lock_drawn) = draw(&mut screens, Some(1.0), true);
    assert_eq!((mid_segs, full_segs), (5, 10));
    assert!(full_red.unwrap() > mid_red.unwrap(), "color ramps with charge");
    assert!(lock_drawn, "lock indication stays drawn alongside charge");
    assert_eq!(draw(&mut screens, None, true), (0, None, true), "release/cancel clears ring while keeping lock");
}
