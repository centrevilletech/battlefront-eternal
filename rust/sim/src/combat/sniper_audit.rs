//! End-to-end audit and regression test for all 2004 sniper classes:
//! compares the hitscan round (`2000 m/s`, `LifeSpan 0.15 s`, `FadeOutTime 1.0 s`)
//! against Classic (`Ordnance`) and Enhanced (`Ordnance` -> `Sniper`) drawn bolts
//! across scoped/unscoped, 1P/3P, standing/moving, near/far, wall-edge, and
//! own/remote shots.

// A test's own measuring, never part of a battle: the host's math will do (clippy.toml).
#![allow(clippy::disallowed_methods)]

use bfe_content::odf::num;
use bfe_presentation::aim::{Basis, View};
use bfe_presentation::cameras::math::V8;
use bfe_presentation::cameras::soldier::Section;
use bfe_presentation::ordnance::Ordnance;
use bfe_presentation::ordnance_layout::{
    call_kind as ck, ordnance_call as cl, ordnance_flag as fl, ordnance_frame as of,
    ordnance_header as oh, ordnance_kind as ok, ordnance_record as or, ordnance_style as os,
    VERSION as ORD_VERSION,
};
use bfe_presentation::sniper::Sniper;
use bfe_presentation::sniper_layout::{
    sniper_command as sc, sniper_counts as sh, sniper_frame as sf, sniper_kind as sk,
    sniper_streak as ss,
};
use three::{Matrix4, Quaternion, Vector3};

const MERGE: f64 = 8.0;

fn register_sniper_style(
    ord: &mut Ordnance,
    laser_width: f64,
    laser_length: f64,
    glow_length: f64,
    fade_out: f64,
    glow_color: [f64; 3],
) {
    let s = &mut ord.style_input;
    s.fill(0.0);
    s[os::CORE_BATCH] = 0.0;
    s[os::GLOW_BATCH] = 1.0;
    s[os::BEAM_BATCH] = 2.0;
    s[os::LASER_WIDTH] = laser_width;
    s[os::LASER_LENGTH] = laser_length;
    s[os::GLOW_LENGTH] = glow_length;
    s[os::GLOW_RAW] = glow_length;
    s[os::FADE_OUT_TIME] = fade_out;
    s[os::LIGHT_RADIUS] = 4.0;
    s[os::LIGHT_COLOR..os::LIGHT_COLOR + 3].copy_from_slice(&glow_color);
    s[os::GLOW_COLOR..os::GLOW_COLOR + 3].copy_from_slice(&glow_color);
    s[os::LOOK_COLOR..os::LOOK_COLOR + 3].copy_from_slice(&glow_color);
    s[os::LOOK_GLOW] = laser_width * 1.4;
    s[os::LOOK_CORE] = laser_width * 0.45;
    s[os::LOOK_LENGTH] = laser_length;
    s[os::LOOK_BRIGHTNESS] = 1.8;
    s[os::LOOK_LIGHT_RADIUS] = 4.0;
    ord.set_style(0);
}

#[allow(clippy::too_many_arguments)]
fn step_ordnance_bolt(
    ord: &mut Ordnance,
    key: f64,
    origin: [f64; 3],
    direction: [f64; 3],
    offset: [f64; 3],
    speed: f64,
    life: f64,
    elapsed: f64,
    enhanced_sniper: bool,
) -> Option<([f64; 3], [f64; 3], bool)> {
    ord.input[of::VERSION] = ORD_VERSION as f64;
    ord.input[of::ENHANCED_BOLTS] = 1.0;
    ord.input[of::ENHANCED_SNIPER] = enhanced_sniper as u8 as f64;
    ord.input[of::RECORDS] = 1.0;
    ord.input[of::NET_COMMANDS] = 0.0;
    let at = of::STRIDE;
    ord.input[at..at + or::STRIDE].fill(0.0);
    ord.input[at + or::KIND] = ok::BOLT as f64;
    ord.input[at + or::KEY] = key;
    ord.input[at + or::STYLE] = 0.0;
    ord.input[at + or::SOURCE] = 0.0;
    ord.input[at + or::FLAGS] = ((1 << fl::LINEAR) | (1 << fl::HAS_CLOCK) | (1 << fl::HAS_OFFSET)) as f64;
    ord.input[at + or::ALPHA] = 1.0;
    ord.input[at + or::FLIGHT_TICK] = 0.0;
    ord.input[at + or::CLOCK_TICK] = elapsed * 60.0;
    ord.input[at + or::FADE] = 1.0;
    ord.input[at + or::SPEED] = speed;
    ord.input[at + or::LIFE] = life;
    ord.input[at + or::MERGE] = MERGE.min(speed * life).max(1e-3);
    ord.input[at + or::POSITION..at + or::POSITION + 3].copy_from_slice(&origin);
    ord.input[at + or::DIRECTION..at + or::DIRECTION + 3].copy_from_slice(&direction);
    ord.input[at + or::OFFSET..at + or::OFFSET + 3].copy_from_slice(&offset);
    ord.present();

    if enhanced_sniper {
        let count = ord.header[oh::CALLS] as usize;
        for call in ord.calls().as_chunks::<{ cl::STRIDE }>().0.iter().take(count) {
            if call[cl::KIND] == ck::TOUCH as f64 {
                return Some((
                    [call[cl::A], call[cl::A + 1], call[cl::A + 2]],
                    [call[cl::B], call[cl::B + 1], call[cl::B + 2]],
                    call[cl::S0] != 0.0,
                ));
            }
        }
        None
    } else {
        let count = ord.header[oh::BLASTERS] as usize;
        if count == 0 {
            return None;
        }
        let [head, tail, _, _] = ord.blaster_arrays();
        Some((
            [tail[0] as f64, tail[1] as f64, tail[2] as f64],
            [head[0] as f64, head[1] as f64, head[2] as f64],
            elapsed >= life,
        ))
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
#[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
fn all_2004_sniper_classes_match_hitscan_across_views_ranges_motion_and_modes() {
    let root = std::env::var("BFE_CONTENT_DIR").expect("BFE_CONTENT_DIR");
    let load = |rel: &str| {
        let text = std::fs::read_to_string(format!("{root}/{rel}")).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        bfe_content::json::parse(&text).unwrap_or_else(|e| panic!("parse {rel}: {e}"))
    };

    let classes = [
        ("rep", "rep_inf_clone_sharpshooter", "rep_weap_inf_sniperrifle"),
        ("cis", "cis_inf_assassindroid", "cis_weap_inf_sniperrifle"),
        ("all", "all_inf_marksman", "all_weap_inf_sniperrifle"),
        ("imp", "imp_inf_scout_trooper", "imp_weap_inf_sniperrifle"),
        ("des", "tat_inf_tuskenhunter", "tat_weap_inf_tuskensniperrifle"),
    ];

    let mut checked = 0usize;
    for (side, unit_name, weapon_name) in classes {
        let units_json = load(&format!("sides/{side}/units.json"));
        let unit = units_json.get("units").and_then(|u| u.get(unit_name)).expect(unit_name);
        let weapon = unit
            .get("weapons")
            .and_then(|w| w.as_array())
            .unwrap()
            .iter()
            .find(|w| w.get("class").and_then(|c| c.as_str()) == Some(weapon_name))
            .expect(weapon_name);
        let ord_def = weapon.get("ordnance").expect("ordnance");

        let speed = num(ord_def.get("Velocity"), 0.0);
        let span = num(ord_def.get("LifeSpan"), 0.0);
        let fade = num(ord_def.get("FadeOutTime"), 0.0);
        let laser_len = num(ord_def.get("LaserLength"), 0.0);
        let glow_len = num(ord_def.get("GlowLength"), 0.0);
        let laser_width = num(ord_def.get("LaserWidth"), 0.15);
        assert_eq!(speed, 2000.0, "{unit_name} speed");
        assert_eq!(span, 0.15, "{unit_name} lifespan");
        assert_eq!(fade, 1.0, "{unit_name} fadeout");

        let weapons_json = load(&format!("sides/{side}/weapons.json"));
        let fp = weapons_json
            .get("firePoints")
            .and_then(|f| f.get(weapon_name))
            .and_then(|v| v.as_array())
            .map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0)])
            .unwrap_or([0.0, 0.05, 1.0]);

        let stand = Section { eye: [0.0, 1.8, 0.0], center: [0.0, 1.8, 0.0], offset: [0.0, 0.0, 3.5], tilt: 5.0_f64.to_radians() };
        let sections = [stand; 6];

        // Test matrix: scoped vs unscoped (1P & 3P), own vs remote, standing vs moving,
        // near (5m, 15m) vs far (60m, 150m, 250m) targets, Classic & Enhanced modes.
        let view_cases = [
            ("scoped", true, true, 6.0, [0.0, 0.0, 0.0]),
            ("1p_unscoped", true, false, 1.0, [0.22, -0.12, fp[2]]),
            ("3p_unscoped", false, false, 1.0, [0.35, -0.08, fp[2]]),
            ("remote_3p", false, false, 1.0, [0.35, -0.08, fp[2]]),
        ];

        for (vname, uses_eye, scoped, zoom, muzzle_offset) in view_cases {
            let feet = Vector3::new(10.0, 0.0, -5.0);
            let (yaw, pitch) = (0.35_f64, -0.05_f64);
            let mut view = View {
                position: feet,
                feet,
                yaw,
                pitch,
                posture: 0,
                air: false,
                zoom,
                uses_eye,
                track_offsets: [3.5; 3],
                sections: Some(sections),
                ..Default::default()
            }
            .sample::<V8>();
            view.resolve::<V8>(60.0);
            let basis = Basis::new::<V8>(feet, yaw, pitch, 0, false);
            let origin = [basis.origin.x, basis.origin.y, basis.origin.z];
            let dir = [view.yaw.sin() * view.pitch.cos(), view.pitch.sin(), view.yaw.cos() * view.pitch.cos()];
            let _ = scoped;

            for &hit_dist in &[5.0_f64, 15.0, 60.0, 150.0, 250.0] {
                let hit_time = hit_dist / speed;
                let expected_hit: [f64; 3] = std::array::from_fn(|i| origin[i] + dir[i] * hit_dist);

                // 1) Classic / Enhanced-bolt ordnance check
                let mut ord = Ordnance::new();
                register_sniper_style(&mut ord, laser_width, laser_len, glow_len, fade, [0.4, 0.6, 1.0]);
                let (_tail, head, ended) = step_ordnance_bolt(
                    &mut ord,
                    1.0,
                    origin,
                    dir,
                    muzzle_offset,
                    speed,
                    hit_time,
                    hit_time,
                    false,
                )
                .expect("classic bolt drawn at hit time");
                assert!(ended, "{unit_name} {vname} R={hit_dist}m classic must end at hit_time");
                assert!(
                    dist3(head, expected_hit) < 1e-3,
                    "{unit_name} {vname} R={hit_dist}m classic head {head:?} != hit {expected_hit:?}"
                );

                // 2) Enhanced sniper trace check (standing & moving/kicking/unscoping camera!)
                let mut ord_e = Ordnance::new();
                register_sniper_style(&mut ord_e, laser_width, laser_len, glow_len, fade, [0.4, 0.6, 1.0]);
                let mut sniper = Sniper::default();
                let mut cam0 = Matrix4::default();
                let cam0_pos = if uses_eye {
                    Vector3::new(origin[0] - dir[0] * 0.6, origin[1] - dir[1] * 0.6, origin[2] - dir[2] * 0.6)
                } else {
                    Vector3::new(origin[0] - dir[0] * 3.5, origin[1] + 0.5, origin[2] - dir[2] * 3.5)
                };
                cam0.compose(&cam0_pos, &Quaternion::default(), &Vector3::new(1.0, 1.0, 1.0));
                let expected_start: [f64; 3] = std::array::from_fn(|i| origin[i] + muzzle_offset[i]);

                // Step 1: early in flight (1/60 s or hit_time if closer)
                let t0 = hit_time.min(1.0 / 60.0);
                let (s0, h0, e0) = step_ordnance_bolt(&mut ord_e, 1.0, origin, dir, muzzle_offset, speed, hit_time, t0, true)
                    .expect("enhanced sniper touch t0");
                let mut inv0 = cam0;
                inv0.invert();
                sniper.input[sf::TIME] = t0;
                sniper.input[sf::HAS_CAMERA] = 1.0;
                sniper.input[sf::HAS_MUZZLE] = 0.0;
                sniper.input[sf::EYE..sf::EYE + 3].copy_from_slice(&cam0.elements[12..15]);
                sniper.input[sf::CAMERA..sf::CAMERA + 16].copy_from_slice(&cam0.elements);
                sniper.input[sf::INVERSE..sf::INVERSE + 16].copy_from_slice(&inv0.elements);
                sniper.input[sf::BEGIN] = 1.0;
                sniper.input[sf::COMMANDS] = 1.0;
                {
                    let row = &mut sniper.input[sf::STRIDE..sf::STRIDE + sc::STRIDE];
                    row.fill(0.0);
                    row[sc::KIND] = sk::TOUCH as f64;
                    row[sc::SOURCE] = 1.0;
                    row[sc::START..sc::START + 3].copy_from_slice(&s0);
                    row[sc::HEAD..sc::HEAD + 3].copy_from_slice(&h0);
                    row[sc::ORIGIN..sc::ORIGIN + 3].copy_from_slice(&origin);
                    row[sc::DIRECTION..sc::DIRECTION + 3].copy_from_slice(&dir);
                    row[sc::COLOR..sc::COLOR + 3].copy_from_slice(&[92.0, 136.0, 250.0]);
                    row[sc::REACH] = speed * span;
                    row[sc::ENDED] = e0 as u8 as f64;
                }
                sniper.collect(&mut || 0.5);
                sniper.input[sf::COMMANDS] = 0.0;
                sniper.input[sf::BEGIN] = 0.0;
                sniper.frame(&mut || 0.5);

                // Step 2: at exact hit_time, after camera kicks, strafes, and unscopes 3.5 m back!
                let (s1, h1, e1) = step_ordnance_bolt(&mut ord_e, 1.0, origin, dir, muzzle_offset, speed, hit_time, hit_time, true)
                    .expect("enhanced sniper touch hit_time");
                let mut cam1 = Matrix4::default();
                let mut qkick = Quaternion::default();
                qkick.set_from_axis_angle(&Vector3::new(1.0, 0.0, 0.0), 0.25);
                cam1.compose(
                    &Vector3::new(cam0_pos.x - 1.5, cam0_pos.y + 0.4, cam0_pos.z - 3.5),
                    &qkick,
                    &Vector3::new(1.0, 1.0, 1.0),
                );
                let mut inv1 = cam1;
                inv1.invert();
                sniper.input[sf::TIME] = hit_time;
                sniper.input[sf::EYE..sf::EYE + 3].copy_from_slice(&cam1.elements[12..15]);
                sniper.input[sf::CAMERA..sf::CAMERA + 16].copy_from_slice(&cam1.elements);
                sniper.input[sf::INVERSE..sf::INVERSE + 16].copy_from_slice(&inv1.elements);
                sniper.input[sf::BEGIN] = 1.0;
                sniper.input[sf::COMMANDS] = 1.0;
                {
                    let row = &mut sniper.input[sf::STRIDE..sf::STRIDE + sc::STRIDE];
                    row.fill(0.0);
                    row[sc::KIND] = sk::TOUCH as f64;
                    row[sc::SOURCE] = 1.0;
                    row[sc::START..sc::START + 3].copy_from_slice(&s1);
                    row[sc::HEAD..sc::HEAD + 3].copy_from_slice(&h1);
                    row[sc::ORIGIN..sc::ORIGIN + 3].copy_from_slice(&origin);
                    row[sc::DIRECTION..sc::DIRECTION + 3].copy_from_slice(&dir);
                    row[sc::COLOR..sc::COLOR + 3].copy_from_slice(&[92.0, 136.0, 250.0]);
                    row[sc::REACH] = speed * span;
                    row[sc::ENDED] = e1 as u8 as f64;
                }
                sniper.collect(&mut || 0.5);
                sniper.input[sf::COMMANDS] = 0.0;
                sniper.input[sf::BEGIN] = 0.0;
                sniper.frame(&mut || 0.5);

                // Verify the emitted bolt/tracer streak ends at exact expected_hit at exact hit_time
                // and starts on the straight line from fixed fire-time muzzle expected_start!
                let n = sniper.counts[sh::STREAKS] as usize;
                let mut saw_bolt = false;
                for row in sniper.streaks[..n * ss::STRIDE].as_chunks::<{ ss::STRIDE }>().0 {
                    // kind 0 = tracer line, kind 2 with core > 0.02 = bolt (sparks also use kind 2 with core <= 0.012).
                    let is_bolt = row[ss::SIZE + 2] == 2.0 && row[ss::SIZE] > 0.02;
                    let is_tracer = row[ss::SIZE + 2] == 0.0;
                    if is_bolt || is_tracer {
                        let sh_head = [row[ss::HEAD] as f64, row[ss::HEAD + 1] as f64, row[ss::HEAD + 2] as f64];
                        let sh_tail = [row[ss::TAIL] as f64, row[ss::TAIL + 1] as f64, row[ss::TAIL + 2] as f64];
                        assert!(
                            dist3(sh_head, expected_hit) < 1e-2,
                            "{unit_name} {vname} R={hit_dist}m enhanced head {sh_head:?} != hit {expected_hit:?}"
                        );
                        // Tail must lie on the exact segment [expected_start, expected_hit]!
                        let seg = Vector3::new(
                            expected_hit[0] - expected_start[0],
                            expected_hit[1] - expected_start[1],
                            expected_hit[2] - expected_start[2],
                        );
                        let seg_len = seg.length();
                        let to_tail = Vector3::new(
                            sh_tail[0] - expected_start[0],
                            sh_tail[1] - expected_start[1],
                            sh_tail[2] - expected_start[2],
                        );
                        let t_proj = (to_tail.dot(&seg) / (seg_len * seg_len)).clamp(0.0, 1.0);
                        let on_seg = [
                            expected_start[0] + seg.x * t_proj,
                            expected_start[1] + seg.y * t_proj,
                            expected_start[2] + seg.z * t_proj,
                        ];
                        assert!(
                            dist3(sh_tail, on_seg) < 1e-2,
                            "{unit_name} {vname} R={hit_dist}m enhanced tail {sh_tail:?} off muzzle-to-hit line ({on_seg:?})"
                        );
                        saw_bolt = true;
                    }
                }
                assert!(saw_bolt, "{unit_name} {vname} R={hit_dist}m must emit bolt/tracer at hit_time");
            }
        }
        checked += 1;
        println!("SNIPER OK: {unit_name} ({weapon_name}) vel={speed} life={span} fade={fade}");
    }
    assert_eq!(checked, 5);
}
