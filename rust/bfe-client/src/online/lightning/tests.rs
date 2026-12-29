use super::*;
#[test]
fn records_carry_the_bolt_and_its_optional_channel() {
    let held: Input = serde_json::from_str(
        r#"{"kind":"lightning","name":"arc","from":[1,2,3],"to":[4,5,6],"charge":0.5,"channel":0,"ownerId":7,"ownerGeneration":2}"#,
    )
    .unwrap();
    assert_eq!(
        (held.name, held.from, held.to),
        (Some("arc"), Some([1., 2., 3.]), Some([4., 5., 6.]))
    );
    assert_eq!(
        (
            held.charge,
            held.channel,
            held.owner_id,
            held.owner_generation
        ),
        (Some(0.5), Some(0), 7, 2)
    );
    let loose: Input = serde_json::from_str(
        r#"{"kind":"lightning","name":"arc","from":[1,2,3],"to":null,"charge":1}"#,
    )
    .unwrap();
    assert_eq!((loose.to, loose.channel, loose.owner_id), (None, None, 0));
}

use bfe_presentation::effects::lightning::EmptyCollision;
use crate::online::lights::SceneLights;
const CAMERA: [f64; 4] = [0., 0., 0., 1.];

fn definition() -> Definition {
    Definition {
        width: Some(0.5),
        fade_time: Some(0.6),
        break_distance: Some(1.),
        texture_size: Some(3.),
        color: Some([135., 175., 255., 220.]),
        ..Default::default()
    }
}

fn host() -> Arcs {
    let mut owner = Box::<Lightning>::default();
    let def = owner.definition(definition());
    Arcs {
        owner,
        names: vec![("bolt".into(), def)],
        meshes: vec![Some(5)],
        mesh_images: vec![],
        shooters: vec![None; lim::BOLTS],
        rng: jsrt::rng::ClassicRandom::new(17.),
        data: 0,
        epoch: 1.,
        enhanced: true,
        own: Default::default(),
        batch: 0,
        lens: DrawCamera::default(),
        identities: vec![None; lim::UNITS],
        actors: vec![None; lim::UNITS],
        view: None,
        shown: 0,
        vertices: 0,
        capsules: 0,
        trace: false,
        drawing: false,
    }
}

fn soldier(identity: (u32, u32), z: f64) -> Unit {
    Unit {
        identity,
        dead: false,
        mounted: false,
        held: false,
        walker: false,
        first_person: false,
        own: false,
        shown: true,
        root: [0., 0., z],
        origin: None,
        muzzle: None,
        current_muzzle: None,
        cone: None,
        color: None,
        charging: false,
        pressed: 0.,
        max_pressed: 1.,
        shield: None,
    }
}

#[test]
fn a_new_roster_resolves_exact_hits_before_prepare_and_rejects_recycled_slots() {
    let mut arcs = host();
    arcs.begin(0.08, [0.; 3], CAMERA, None);
    arcs.list(5, &soldier((7, 3), 4.));
    arcs.prepare(|_| None);
    arcs.begin(0.08, [0.; 3], CAMERA, None);
    let shooter = (21, 5);
    let victim = (17, 3);
    arcs.list(0, &soldier(shooter, 0.));
    arcs.list(11, &soldier((9, 3), 4.));
    arcs.list(7, &soldier(victim, 4.3));
    assert_eq!(arcs.owner.frame[f::ORDER_COUNT], 3.);
    let ends = [[0., 1., 0.], [0., 1., 4.]];
    for (index, target) in [None, Some((17, 2)), Some((7, 3)), Some(victim)]
        .into_iter()
        .enumerate()
    {
        assert!(arcs.spawn_power_bolt("BOLT", shooter, target, ends, 0.5, &mut EmptyCollision));
        let expected = if target == Some(victim) { 7. } else { -1. };
        assert_eq!(arcs.owner.output[index * bo::STRIDE + bo::TARGET], expected);
    }
    arcs.prepare(|_| None);
    assert!(arcs.wants_pose(7));
    assert!(!arcs.wants_pose(11));
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    assert_eq!(arcs.owner.shocks_output[7 * so::STRIDE + so::ACTIVE], 1.);
    assert_eq!(arcs.owner.shocks_output[11 * so::STRIDE + so::ACTIVE], 0.);
    arcs.begin(0.08, [0.; 3], CAMERA, None);
    arcs.list(7, &soldier((23, 3), 9.));
    arcs.prepare(|_| None);
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    assert_eq!(arcs.owner.shocks_output[7 * so::STRIDE + so::ACTIVE], 0.);
    assert_eq!(arcs.owner.output[3 * bo::STRIDE + bo::TO + 2], ends[1][2]);
    arcs.sync_epoch(2.);
    assert_eq!(arcs.owner.frame[f::ORDER_COUNT], 0.);
    assert!(arcs.listed_slot((23, 3)).is_none());
}

#[test]
fn first_person_hits_follow_the_displayed_hand_and_skip_missing_fire_points() {
    let mut arcs = host();
    let mut unit = soldier((42, 1), -200.);
    unit.shown = false;
    unit.first_person = true;
    unit.own = true;
    unit.current_muzzle = Some([0.; 3]); // Never substitute the hidden body's muzzle.
    let mut hand = three::Matrix4::default();
    hand.make_translation(300., 21., -200.);
    let wrist = [299.8, 21., -199.95];
    let view = ArmPose::new(&hand.elements, Some(wrist), Some([0., 0., -0.65]));
    arcs.begin(0.08, [300., 21., -198.], CAMERA, view);
    arcs.list(0, &unit);
    assert_eq!(&arcs.owner.units[u::GRIP..u::GRIP + 3], &[300., 21., -200.]);
    assert_eq!(&arcs.owner.units[u::WRIST..u::WRIST + 3], &wrist);
    assert_eq!(arcs.owner.units[u::HAS_WRIST], 1.);
    assert_eq!(arcs.owner.units[u::CURRENT_MUZZLE + 2], -200.65);
    let ends = [[300., 22., -205.], [300., 20., -200.]];
    assert!(arcs.spawn_power_bolt(
        "bolt",
        (3, 1),
        Some(unit.identity),
        ends,
        1.,
        &mut EmptyCollision
    ));
    arcs.prepare(|_| None);
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    assert_eq!(&arcs.owner.output[bo::TO..bo::TO + 3], &[300., 21., -200.]);
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    let n = arcs.owner.counts[h::VIEW_CAPSULES] as usize;
    assert!(n > 0);
    for row in arcs
        .owner
        .view_capsules
        .as_chunks::<{ ca::STRIDE }>()
        .0
        .iter()
        .take(n)
    {
        for k in [ca::A, ca::B] {
            assert!((row[k] - 300.).abs() < 0.5 && (row[k + 2] + 200.).abs() < 1.);
        }
    }
    assert_eq!(arcs.owner.shocks_output[so::SHOW], 0.);
    for missing in [ArmPose::new(&hand.elements, None, None), None] {
        arcs.begin(0.08, [300., 21., -198.], CAMERA, missing);
        arcs.list(0, &unit);
        arcs.prepare(|_| None);
        arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
        assert_eq!(arcs.owner.units[u::HAS_WRIST], 0.);
        assert_eq!(arcs.owner.units[u::HAS_CURRENT_MUZZLE], 0.);
        assert_eq!(arcs.owner.counts[h::VIEW_CAPSULES], 0);
    }
    unit.first_person = false;
    arcs.begin(0.01, [300., 21., -198.], CAMERA, view);
    arcs.list(0, &unit);
    assert_eq!(arcs.owner.units[u::HAS_HAND], 0.);
    hand.elements[15] = 1. + f64::EPSILON;
    assert!(ArmPose::new(&hand.elements, None, None).is_some());
    hand.elements[0] = f64::NAN;
    assert!(ArmPose::new(&hand.elements, None, None).is_none());
}

#[test]
fn an_arc_illuminates_both_banks_and_only_its_impact_flash_survives() {
    let mut owner = Lightning::default();
    let def = owner.definition(definition());
    owner.frame[f::ENHANCED] = 1.;
    owner.frame[f::DT] = 0.09;
    owner.spawn[sp::END + 2] = 8.;
    owner.spawn[sp::FOLLOW_UNIT] = -1.;
    owner.add(def, true, true, &mut || 0.5, &mut EmptyCollision);
    owner.step(&mut || 0.5, &mut EmptyCollision);
    let mut lights = SceneLights::new();
    arc_lights(&owner, &mut lights);
    lights.frame(0.04, [0.; 3], 50.);
    assert_eq!((lights.count, lights.view_count), (2, 2));
    assert_eq!(&lights.packed[..16], &lights.view_packed[..16]);
    lights.frame(0.04, [0.; 3], 50.);
    assert_eq!(lights.count, 1);
    assert_eq!(&lights.packed[..4], &[0., 0., 8., 6.]);
    assert!((lights.packed[6] - 0.5).abs() < 1e-6);
    lights.frame(0.1, [0.; 3], 50.);
    assert_eq!(lights.count, 0);
    for (i, k) in [li::KIND, li::POSITION, li::COLOR, li::RADIUS, li::SCALE]
        .into_iter()
        .enumerate()
    {
        let row = &mut owner.lights[i * li::STRIDE..][..li::STRIDE];
        row.fill(1.);
        row[k] = f64::NAN;
    }
    owner.counts[h::LIGHTS] = 5;
    arc_lights(&owner, &mut lights);
    lights.frame(0., [0.; 3], 50.);
    assert_eq!(lights.count, 0);
}

#[test]
fn mixed_mod_textures_share_one_mesh_each_with_local_indices() {
    let mut arcs = host();
    for (id, mesh) in [Some(7), Some(6), Some(7), None].into_iter().enumerate() {
        let def = arcs.owner.definition(definition());
        arcs.names.push((format!("custom{id}"), def));
        arcs.meshes.push(mesh);
        arcs.own.insert(def);
    }
    arcs.begin(0.06, [0.; 3], CAMERA, None);
    for (i, name) in ["custom0", "bolt", "custom1", "custom2", "custom3"]
        .into_iter()
        .enumerate()
    {
        let x = (i + 1) as f64;
        let ends = [[x, 1., 0.], [x, 1., 5.]];
        assert_eq!(
            arcs.spawn_power_bolt(name, (9, 1), None, ends, 1., &mut EmptyCollision),
            i != 4
        );
    }
    arcs.prepare(|_| None);
    arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
    assert!(arcs.owner.counts[h::CAPSULES] > 0);
    assert_eq!(arcs.owner.ribbons.len(), 3);
    let mut input = vec![0.; render::INPUT_LEN];
    let mut data = vec![-1.; RIBBONS + 7];
    let (vertices, allocations) = bfe_test_alloc::measure_thread(|| {
        write_ribbons(&mut arcs.owner, &arcs.meshes, 6, &mut input, &mut data)
    });
    assert_eq!(allocations, 0);
    assert_eq!(vertices, arcs.owner.counts[h::VERTICES] as usize);
    assert_eq!(input[render::IN_DRAWS], 2.);
    let mut at = 6;
    for (i, row) in input[render::DRAW_AT..]
        .as_chunks::<{ render::DRAW_STRIDE }>()
        .0
        .iter()
        .take(2)
        .enumerate()
    {
        assert_eq!((row[1], row[4]), (6. + i as f64, at as f64));
        let (v, n) = (row[2] as usize, row[3] as usize);
        assert_eq!((v, n), ((i + 1) * 12, (i + 1) * 30));
        let center = |vertex: usize| (data[at + vertex * 3] + data[at + vertex * 3 + 3]) / 2.;
        assert_eq!(center(0), if i == 0 { 3. } else { 1. });
        if i == 1 {
            assert_eq!(center(12), 4.);
        }
        let indices = &data[at + 9 * v..at + 9 * v + n];
        assert_eq!(
            indices.iter().map(|v| v.to_bits()).max(),
            Some(v as u32 - 1)
        );
        assert_eq!(indices[0].to_bits(), 0);
        at += 9 * v + n;
    }
    assert!(data[..6].iter().chain(&data[at..]).all(|&v| v == -1.));
    input[render::IN_DRAWS] = render::MAX_DRAWS as f64;
    assert_eq!(
        write_ribbons(&mut arcs.owner, &arcs.meshes, 6, &mut input, &mut data),
        0
    );
}

#[test]
fn an_authored_joint_moves_its_children_and_effect_anchor_only_for_the_visible_life() {
    let mut arcs = host();
    let mut unit = soldier((31, 9), 4.);
    let names = ["hp_weapons", "bone_ribcage", "bone_b_spine", "bone_l_foot"].map(str::to_owned);
    // Child indices can precede their parents. The foot belongs to a
    // separate branch and must retain its exact rendered matrix.
    let parents = [Some(1), Some(2), None, None];
    let mut original = [three::Matrix4::default(); 4];
    for (i, world) in original.iter_mut().enumerate() {
        world.make_translation(10., [2., 1.5, 1., 0.][i], 4.);
    }
    let publish = |arcs: &mut Arcs, unit: &Unit, dt| {
        arcs.begin(dt, [10., 1., 0.], CAMERA, None);
        arcs.list(6, unit);
        arcs.prepare(|_| None);
        arcs.pose(6, &names, |i| parents[i], |i| original[i].elements);
        arcs.owner.step(&mut || 0.89, &mut EmptyCollision);
    };
    arcs.begin(0.08, [10., 1., 0.], CAMERA, None);
    arcs.list(6, &unit);
    let ends = [[10., 1., 0.], [10., 1., 4.]];
    assert!(arcs.spawn_power_bolt(
        "bolt",
        (8, 2),
        Some(unit.identity),
        ends,
        1.,
        &mut EmptyCollision
    ));
    publish(&mut arcs, &unit, 0.08);
    assert!(arcs.reaction(6, unit.identity).is_none());
    let (_, allocations) = bfe_test_alloc::measure_thread(|| publish(&mut arcs, &unit, 0.04));
    assert_eq!(allocations, 0);
    assert!(arcs.overlay(6, (31, 8)).is_none());
    assert!(arcs.overlay(6, (32, 9)).is_none());
    assert!(arcs.reaction(6, (31, 8)).is_none());
    assert!(arcs.reaction(6, (32, 9)).is_none());
    let reaction = arcs.reaction(6, unit.identity).unwrap();
    let mut palette = [0.; 4 * 16];
    for (row, matrix) in palette.as_chunks_mut::<16>().0.iter_mut().zip(original) {
        row.copy_from_slice(&matrix.elements.map(|v| v as f32));
    }
    let baseline = palette;
    reaction.apply_palette(&mut palette);
    assert_ne!(&palette[12..15], &baseline[12..15]);
    assert_eq!(&palette[48..], &baseline[48..]);
    let mut held = original[0];
    reaction.place(0, &mut held);
    assert_eq!(held.elements.map(|v| v as f32), palette[..16]);
    // The spine pivots in place. The same correction moves both the
    // rendered ribcage and the channel's endpoint.
    assert_eq!(&palette[44..47], &baseline[44..47]);
    assert_ne!(&palette[28..31], &baseline[28..31]);
    let to = &arcs.owner.output[bo::TO..bo::TO + 3];
    assert!(to
        .iter()
        .zip(&palette[28..31])
        .all(|(&a, &b)| (a - b as f64).abs() < 1e-5));
    unit.held = true;
    publish(&mut arcs, &unit, 0.01);
    assert!(arcs.reaction(6, unit.identity).is_none());
    assert!(arcs.overlay(6, unit.identity).is_some());
    unit.held = false;
    unit.shown = false;
    publish(&mut arcs, &unit, 0.01);
    assert!(arcs.reaction(6, unit.identity).is_none());
    assert!(arcs.overlay(6, unit.identity).is_none());
    unit.shown = true;
    publish(&mut arcs, &unit, 0.01);
    assert!(arcs.reaction(6, unit.identity).is_some());
    publish(&mut arcs, &unit, 2.);
    assert!(arcs.overlay(6, unit.identity).is_none());
    assert!(arcs.reaction(6, unit.identity).is_none());
}

#[test]
fn a_visible_shock_has_the_native_material_even_without_twitch_bones() {
    let mut arcs = host();
    let unit = soldier((8, 1), 4.);
    arcs.begin(0.08, [0.; 3], CAMERA, None);
    arcs.list(3, &unit);
    let ends = [[0., 1., 0.], [0., 1., 4.]];
    assert!(arcs.spawn_power_bolt(
        "bolt",
        (7, 1),
        Some(unit.identity),
        ends,
        1.,
        &mut EmptyCollision
    ));
    arcs.prepare(|_| None);
    let mut pelvis = three::Matrix4::default();
    pelvis.make_translation(0., 0.9, 4.);
    arcs.pose(
        3,
        &["bone_pelvis".to_owned()],
        |_| None,
        |_| pelvis.elements,
    );
    arcs.owner.step(&mut || 0.34, &mut EmptyCollision);
    assert!(arcs.overlay(3, unit.identity).is_none());
    arcs.owner.step(&mut || 0.34, &mut EmptyCollision);
    let (overlay, allocations) =
        bfe_test_alloc::measure_thread(|| arcs.overlay(3, unit.identity).unwrap());
    assert_eq!(allocations, 0);
    assert!(arcs.reaction(3, unit.identity).is_none());
    let at = 3 * so::STRIDE;
    let row = &arcs.owner.shocks_output[at..];
    assert_eq!(
        overlay.values(),
        [
            row[so::TIME],
            row[so::OVERLAY_INTENSITY],
            row[so::SEED],
            0.012,
            row[so::COLOR],
            row[so::COLOR + 1],
            row[so::COLOR + 2],
        ]
    );
    assert!(overlay.intensity > 0. && overlay.intensity < row[so::INTENSITY]);
    assert!(arcs.overlay(lim::UNITS, unit.identity).is_none());
    for (field, invalid) in [
        (so::ACTIVE, 0.),
        (so::SHOW, 0.),
        (so::GENERATION, 2.),
        (so::AGE, 5.),
        (so::LIFE, f64::NAN),
        (so::SHIELD, 1.),
        (so::COLOR, f64::INFINITY),
        (so::OVERLAY_INTENSITY, 0.),
    ] {
        let old = std::mem::replace(&mut arcs.owner.shocks_output[at + field], invalid);
        assert!(arcs.overlay(3, unit.identity).is_none());
        arcs.owner.shocks_output[at + field] = old;
    }
    arcs.enhanced = false;
    assert!(arcs.overlay(3, unit.identity).is_none());
    arcs.enhanced = true;
    arcs.begin(0.01, [0.; 3], CAMERA, None);
    assert!(arcs.overlay(3, unit.identity).is_none());
    arcs.list(3, &soldier((11, 1), 4.));
    assert!(arcs.overlay(3, (11, 1)).is_none());
    assert!(arcs.overlay(3, unit.identity).is_none());
}

fn guns_firing(shooters: Vec<Vec<(usize, usize)>>) -> Guns {
    let weapons = 4;
    Guns {
        muzzles: vec![None; weapons],
        flashes: vec![(0.1, [1.; 4]); weapons],
        flash_lights: vec![None; weapons],
        mounted_flashes: vec![None; weapons],
        mounted_rounds: vec![0; weapons],
        recon_flashes: Vec::new(),
        recon_rounds: Vec::new(),
        colors: vec![None; weapons],
        holds: vec![0.; weapons],
        casters: vec![None; 3],
        shooters,
        ahead: vec![false; weapons],
        ids: Vec::new(),
        thrown: Vec::new(),
        charge_effects: vec![None; weapons],
    }
}

#[test]
fn thrown_grenades_predict_ahead_while_emitter_lightning_stays_server_driven() {
    for base in ["bolt", "missile", "shell", "grenade", "sticky"] {
        assert!(predicts_ahead(Some(base)), "{base} should predict ahead");
    }
    assert!(!predicts_ahead(Some("emitterordnance")));
    assert!(!predicts_ahead(None));
    assert_eq!(thrown_weapon_kind(Some("grenade"), None), Some(true));
    assert_eq!(thrown_weapon_kind(Some("grenade"), Some(1.)), Some(true));
    assert_eq!(thrown_weapon_kind(Some("grenade"), Some(0.)), None);
    assert_eq!(thrown_weapon_kind(Some("dispenser"), None), Some(false));
    assert_eq!(thrown_weapon_kind(Some("detonator"), None), Some(false));
    assert_eq!(thrown_weapon_kind(Some("remote"), None), Some(false));
    assert_eq!(thrown_weapon_kind(Some("remote"), Some(0.)), None);
    assert_eq!(thrown_weapon_kind(Some("cannon"), None), None);
}

#[test]
fn a_deployables_round_is_never_drawn_from_the_gun_of_the_soldier_who_placed_it() {
    // A combat registry of two rounds (wire ids 1 and 2): a marksman (class 1)
    // fires round 1 from his rifle (weapon 3). Id 3 is past the registry, the
    // deployed one's: his auto turret's bolt, whose wire owner is the marksman.
    let guns = guns_firing(vec![Vec::new(), vec![(1, 3)], Vec::new()]);
    assert_eq!(guns.drawn_weapon(1, 1), Some(3), "his rifle's bolt leaves his rifle");
    assert_eq!(guns.drawn_weapon(2, 1), Some(0), "a registry round his class does not list: the gun he holds, as before");
    assert_eq!(guns.drawn_weapon(1, 2), Some(0), "another class firing it: the gun he holds, as before");
    assert_eq!(guns.drawn_weapon(3, 1), None, "the turret's bolt keeps the turret's own launch point");
}

#[test]
fn charge_up_effect_resolves_record_tiers_properties_and_mission_bindings() {
    let parse = |s: &str| bfe_content::json::parse(s).unwrap();
    let direct = parse(r#"{"ChargeUpEffect":"fx_direct"}"#);
    assert_eq!(
        charge_up_effect_name(&direct, None, None, "proto_caster", "proto_caster").as_deref(),
        Some("fx_direct")
    );
    let empty_base = parse(r#"{"ChargeUpEffect":"  ","charges":[{"ChargeUpEffect":"fx_tier"}]}"#);
    assert_eq!(
        charge_up_effect_name(
            &empty_base,
            empty_base.get("charges").and_then(Value::as_array),
            None,
            "proto_caster",
            "proto_caster",
        )
        .as_deref(),
        Some("fx_tier"),
        "blank base value falls through to charge tier"
    );
    let props = parse(r#"{"properties":[["chargeupeffect","fx_old"],["ChargeUpEffect","fx_prop"]]}"#);
    assert_eq!(
        charge_up_effect_name(&props, None, None, "proto_caster", "proto_caster").as_deref(),
        Some("fx_prop")
    );
    let empty = parse(r#"{}"#);
    let bindings = parse(r#"{"wpnc/PROTO_CASTER":{"ChargeUpEffect":["fx_bound"]}}"#);
    assert_eq!(
        charge_up_effect_name(&empty, None, Some(&bindings), "proto_caster", "proto_caster").as_deref(),
        Some("fx_bound")
    );
    assert_eq!(charge_up_effect_name(&empty, None, None, "proto_caster", "proto_caster"), None);
}

#[test]
fn a_caster_release_follows_the_posed_weapon_in_both_looks() {
    let mut receiver = Receiver::new(serde_json::Value::Null);
    receiver.epoch = 1.;
    let mut row = [0.; r::STRIDE];
    row[r::KIND] = f64::from(k::COMBAT);
    row[r::SCHEMA] = 8.;
    row[r::ID] = 1.;
    receiver.publications.push(&row, br#"{"kind":"lightning","name":"BOLT","from":[0,1,0],"to":[0,1,12],"charge":0.75,"channel":0,"ownerId":42,"ownerGeneration":3}"#);
    for enhanced in [false, true] {
        let mut arcs = host();
        arcs.enhanced = enhanced;
        let muzzle = [0.3, 1.1, 0.6];
        let mut shooter = soldier((42, 3), 0.);
        shooter.origin = Some(muzzle);
        shooter.muzzle = Some(muzzle);
        shooter.cone = Some(12.);
        arcs.begin(0.08, [0.; 3], CAMERA, None);
        arcs.list(0, &shooter);
        arcs.receive(&receiver, |id, life| ((id, life) == shooter.identity).then_some(Some(muzzle)), &mut EmptyCollision);
        assert_eq!(arcs.shown, 1);
        assert_eq!(arcs.shooters[0], Some(shooter.identity));
        arcs.prepare(|_| Some(muzzle));
        arcs.owner.step(&mut || 0.5, &mut EmptyCollision);
        if enhanced {
            assert_eq!(&arcs.owner.output[bo::FROM..bo::FROM + 3], &muzzle);
            assert!(arcs.owner.counts[h::CAPSULES] > 0);
        } else {
            assert_eq!(&arcs.owner.held[..3], &muzzle);
            assert!(arcs.owner.output[bo::CLASSIC_LIFE] > 0.);
        }
    }
}

#[test]
#[ignore = "requires stock 2005 content in BFE_SWBF2_PREPARED"]
fn stock_arc_casters_have_a_gun_and_a_drawable_bolt() {
    use bfe_content_native::{GameFamily, Loader};
    let root = std::env::var_os("BFE_SWBF2_PREPARED").unwrap();
    let loader = Loader::from_resolved_root(root, GameFamily::Swbf2);
    for (map, mission, side, unit, length) in [
        ("hot1", "hot1g_con", "imp", "imp_inf_dark_trooper", 25.),
        ("tat2", "tat2g_hunt", "des", "tat_inf_jawa", 20.),
    ] {
        let query = format!("?map={map}&mission={mission}&side={side}");
        let mut content = loader.load_for_family(GameFamily::Swbf2, map, &query).unwrap();
        let guns = Guns::new(&content).unwrap();
        let classes = &content.defs().unwrap().registry.classes;
        let class = classes.iter().position(|n| n.eq_ignore_ascii_case(unit)).expect(unit) + 1;
        let (gun, cone) = guns.casters[class].expect(unit);
        assert_eq!(cone, length);
        assert_eq!(guns.holds[gun], 3.);
        assert!(!guns.ahead[gun]);
        assert!(guns.colors[gun].is_some());
        let particles = crate::online::particles::Prepared::new(&mut content).unwrap();
        assert!(particles.textures.contains_key("com_sfx_lightning"), "{unit}");
    }
}

#[test]
fn mounted_flash_of_reads_2004_vehicle_presets_and_lights() {
    let yellow = [1., 1., 50. / 255., 1.];

    let small = bfe_content::json::parse(
        r#"{"MuzzleFlash":"small_muzzle_flash","FlashLength":0.1}"#,
    )
    .unwrap();
    let flash = mounted_flash_of(&small).expect("small preset flash");
    assert_eq!(flash.scale, 0.6);
    assert_eq!(flash.length, 0.1);
    assert_eq!(flash.color, yellow);

    let atte_turret = bfe_content::json::parse(
        r#"{"MuzzleFlash":"med_muzzle_flash","FlashLength":0.1}"#,
    )
    .unwrap();
    let flash = mounted_flash_of(&atte_turret).expect("AT-TE turret cannon flash");
    assert_eq!(flash.scale, 1.0);
    assert_eq!(flash.length, 0.15);
    assert_eq!(flash.color, yellow);
    assert!(flash.light.is_none());

    let atat_chin = bfe_content::json::parse(
        r#"{"MuzzleFlash":"large_muzzle_flash","FlashLength":0.1,"FlashLightRadius":6.0,"FlashLightDuration":0.25,"FlashLightColor":[255,192,192,175]}"#,
    )
    .unwrap();
    let flash = mounted_flash_of(&atat_chin).expect("AT-AT chin cannon flash");
    assert_eq!(flash.scale, 1.8);
    assert_eq!(flash.length, 0.3);
    assert_eq!(flash.color, yellow);
    let (_, radius, duration) = flash.light.expect("AT-AT flash light");
    assert_eq!((radius, duration), (6.0, 0.25));

    // Authored non-0.1 FlashLength and FlashColor override the preset defaults.
    let custom = bfe_content::json::parse(
        r#"{"MuzzleFlash":"med_muzzle_flash","FlashLength":0.22,"FlashColor":[128,255,64,200]}"#,
    )
    .unwrap();
    let flash = mounted_flash_of(&custom).expect("custom flash overrides");
    assert_eq!(flash.length, 0.22);
    assert_eq!(flash.color, [128. / 255., 1., 64. / 255., 200. / 255.]);

    // Original 2004 ignores non-preset names like lrg_weap_discharge.
    let aat_launcher = bfe_content::json::parse(r#"{"MuzzleFlash":"lrg_weap_discharge"}"#).unwrap();
    assert!(mounted_flash_of(&aat_launcher).is_none());

    // AT-TE 2004 front and rear guns author neither MuzzleFlash nor FlashLightRadius.
    let no_flash = bfe_content::json::parse(r#"{"FlashLength":0.1}"#).unwrap();
    assert!(mounted_flash_of(&no_flash).is_none());
}
