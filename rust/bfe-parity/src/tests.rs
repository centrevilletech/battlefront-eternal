//! The join, the readers and the page on invented records (no game data).

use super::data::{self, Family, Kind, Record, Records};
use super::*;
use serde_json::json;

fn live(area: &str, subject: &str, key: &str, value: f64, rule: &str) -> Live {
    Live { area: area.into(), subject: subject.into(), key: key.into(), value, rule: rule.into() }
}

fn record(fields: &[(&str, &str)]) -> Record {
    Record { fields: fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), file: "sides/zz/units.json".into(), base: String::new() }
}

#[test]
fn a_live_number_is_equal_differs_or_unsourced_by_the_data() {
    let mut records = Records::default();
    records.insert(Kind::Weapon, "zz_blaster", record(&[("ShotDelay", "0.25"), ("HeatThreshold", "0"), ("WarmUpTime", "0.4")]));
    let rows = join(
        Family::Swbf2,
        "zz1:cw:con",
        &[
            live("weapon", "zz_blaster", "ShotDelay", 0.25, "x || 0"),
            live("weapon", "zz_blaster", "HeatThreshold", 1.0, "x || 1"),
            live("weapon", "zz_blaster", "SpreadLimit", f64::INFINITY, "x ?? no limit"),
            live("weapon", "zz_blaster", "WarmUpTime", f64::NAN, UNREAD),
            live("weapon", "zz_blaster", "CoolDownTime", f64::NAN, UNREAD),
            live("weapon", "zz_unknown", "ShotDelay", 0.5, "x || 0"),
        ],
        &records,
    );
    let verdicts: Vec<(&str, Verdict)> = rows.iter().map(|r| (r.key.as_str(), r.verdict)).collect();
    assert_eq!(
        verdicts,
        [
            ("ShotDelay", Verdict::Equal),
            ("HeatThreshold", Verdict::Differs),
            ("SpreadLimit", Verdict::NoSource),
            ("WarmUpTime", Verdict::NotModelled),
        ]
    );
    assert_eq!(rows[3].live, None);
    assert_eq!(rows[3].data, Some(0.4));
}

#[test]
fn numbers_are_the_same_within_one_part_in_ten_thousand() {
    assert!(same(0.1, 0.100_000_001_490_116_12));
    assert!(same(1000.0, 1000.05));
    assert!(!same(1000.0, 1000.2));
    assert!(same(f64::NAN, f64::NAN));
    assert!(!same(f64::NAN, 0.0));
    assert!(same(f64::INFINITY, f64::INFINITY));
    assert!(!same(f64::INFINITY, 1e9));
}

#[test]
fn times_under_one_step_apart_and_zoom_zero_and_one_play_the_same() {
    assert!(plays_same("ReloadTime", 0.0, 0.01));
    assert!(!plays_same("ReloadTime", 0.0, 0.02));
    assert!(!plays_same("Velocity", 0.0, 0.01));
    assert!(plays_same("ZoomMin", 0.0, 1.0));
    assert!(!plays_same("ZoomMin", 0.0, 2.0));
    assert!(!plays_same("YawSpread", 0.0, 1.0));
}

#[test]
fn control_speed_rows_replace_the_numbers_they_give_in_order() {
    let r = record(&[("ControlSpeed", "walk 1.1 0.9 0.8"), ("ControlSpeed", "dash 2.0 0.4 0.3"), ("ControlSpeed", "walk 1.2 x 0.7")]);
    let at = |key: &str| data::value(&r, Family::Swbf2, "movement", key);
    assert_eq!(at("ControlSpeed walk forward"), Some(1.2));
    // A word that is not a number ends the row: the earlier strafe stays.
    assert_eq!(at("ControlSpeed walk strafe"), Some(0.9));
    assert_eq!(at("ControlSpeed walk turn"), Some(0.8));
    assert_eq!(at("ControlSpeed dash turn"), Some(0.3));
    assert_eq!(at("ControlSpeed glide forward"), None);
}

#[test]
fn keys_the_games_spell_otherwise_are_read_by_their_own_names() {
    let older = record(&[("Acceleraton", "33")]);
    let newer = record(&[("Acceleraton", "33"), ("acceleration", "44")]);
    assert_eq!(data::value(&older, Family::Swbf1, "soldier", "Acceleration"), Some(33.0));
    assert_eq!(data::value(&newer, Family::Swbf2, "soldier", "Acceleration"), Some(44.0));
    assert_eq!(data::value(&older, Family::Swbf2, "soldier", "Acceleration"), Some(33.0));
    let round = record(&[("Damage", "12"), ("MaxDamage", "18")]);
    assert_eq!(data::value(&round, Family::Swbf2, "ordnance", "Damage"), Some(18.0));
    assert_eq!(data::value(&round, Family::Swbf1, "ordnance", "Damage"), Some(12.0));
    // The last property of a name wins, in any case; a value's first word is its number.
    let r = record(&[("SalvoDelay", "0.5"), ("salvodelay", "0.25 0.75")]);
    assert_eq!(r.number("SalvoDelay"), Some(0.25));
}

#[test]
fn records_are_found_by_their_context() {
    let doc = json!({
        "units": {
            "zz_trooper": {
                "class": "zz_trooper", "base": "soldier", "MaxHealth": 120,
                "weapons": [{
                    "class": "zz_blaster", "base": "cannon", "ShotDelay": 0.3,
                    "ordnance": {
                        "class": "zz_bolt", "base": "bolt", "Velocity": 90,
                        "ExplosionImpact": {"class": "zz_pop", "base": "explosion", "Damage": 7}
                    }
                }]
            }
        }
    });
    let mut records = Records::default();
    records.walk(&doc, None, "sides/zz/units.json");
    assert_eq!(records.get(Kind::Unit, "ZZ_Trooper").and_then(|r| r.number("MaxHealth")), Some(120.0));
    assert_eq!(records.get(Kind::Weapon, "zz_blaster").and_then(|r| r.number("ShotDelay")), Some(0.3));
    assert_eq!(records.get(Kind::Ordnance, "zz_bolt").and_then(|r| r.number("Velocity")), Some(90.0));
    assert_eq!(records.get(Kind::Explosion, "zz_pop").and_then(|r| r.number("Damage")), Some(7.0));
    assert!(records.get(Kind::Unit, "zz_blaster").is_none());

    let table = json!({
        "wpnc": {"zz_cannon": {"name": "zz_cannon", "base": "cannon", "properties": [["ShotDelay", "0.5"], ["ShotDelay", "0.6"]]}},
        "expc": {"zz_boom": {"name": "zz_boom", "base": "explosion", "properties": [["Damage", "40"]]}}
    });
    records.class_table(&table, "sides/zz/classes.json");
    assert_eq!(records.get(Kind::Weapon, "zz_cannon").and_then(|r| r.number("ShotDelay")), Some(0.6));
    assert_eq!(records.get(Kind::Explosion, "zz_boom").map(|r| r.file.as_str()), Some("sides/zz/classes.json"));
}

#[test]
fn a_table_reads_back_as_written() {
    let mut records = Records::default();
    records.insert(Kind::Weapon, "zz_blaster", record(&[("ShotDelay", "0.25")]));
    let rows = join(
        Family::Swbf1,
        "zz9",
        &[live("weapon", "zz_blaster", "ShotDelay", 0.2, "x || 0"), live("weapon", "zz_blaster", "SpreadLimit", f64::INFINITY, "x ?? no limit")],
        &records,
    );
    let back = from_json(&to_json(&rows)).unwrap();
    assert_eq!(back, rows);
}

#[test]
fn the_page_counts_lists_differences_and_names_its_harness() {
    let mut records = Records::default();
    records.insert(Kind::Weapon, "zz_blaster", record(&[("ShotDelay", "0.25"), ("ReloadTime", "2")]));
    records.insert(Kind::Weapon, "zz_carbine", record(&[("ShotDelay", "0.25"), ("ReloadTime", "3")]));
    let mut rows = Vec::new();
    for (name, reload) in [("zz_blaster", 2.0), ("zz_carbine", 3.0)] {
        rows.extend(join(
            Family::Swbf2,
            "zz1:cw:con",
            &[
                live("weapon", name, "ShotDelay", 0.5, "x || 0"),
                live("weapon", name, "ReloadTime", reload, "max(x, 0.01)"),
                live("weapon", name, "SpreadLimit", f64::INFINITY, "x ?? no limit"),
            ],
            &records,
        ));
    }
    let battles = [(Family::Swbf2, vec!["zz1:cw:con".to_string()])];
    let page = page::render(&rows, &page::Context { digest: "0123abcd", behaviour: &[], battles: &battles });
    assert!(page.contains("| 2005 | **all** | 6 | 2 | 2 | 0 | 2 | 50.0% |"), "{page}");
    assert!(page.contains("| 2005 | Weapons | `ShotDelay` | 0.25 | 0.5 | x \\|\\| 0 | `zz_blaster`, `zz_carbine` |  |"), "{page}");
    assert!(page.contains("| 2005 | Weapons | `SpreadLimit` | no limit | x ?? no limit | 2 |"), "{page}");
    assert_eq!(page::page_digest(&page), Some("0123abcd"));
}

#[test]
fn the_harness_digest_follows_the_harness_text_not_its_line_endings() {
    let text = |crlf: bool, extra: &'static str| {
        move |file: &str| Some(format!("{file}{extra}\nline two\n").replace('\n', if crlf { "\r\n" } else { "\n" }))
    };
    let unix = page::harness_digest(text(false, "")).unwrap();
    assert_eq!(unix.len(), 8);
    assert_eq!(page::harness_digest(text(true, "")).unwrap(), unix);
    assert_ne!(page::harness_digest(text(false, " changed")).unwrap(), unix);
    assert!(page::harness_digest(|_| None).is_err());
}

#[test]
fn the_inventory_tells_sourced_noted_bare_and_data_defaults_apart() {
    use super::constants::{scan, Counts, Form, Status};
    let text = r#"
/// How far a hop carries.
/// Source: measured, a hop covers this far on a capture.
const HOP: f64 = 3.7;

/// Plain note only.
const DRIFT: f64 = 0.42;
const LOOSE: f32 = 7.25;
const PROVISIONAL_GUESS: f64 = 12.5;
const COUNT: u32 = 64;
const ROWS: [(&str, f64); 2] = [
    ("walk", 1.35),
    ("dash", 2.75),
];

fn f(def: &Def) -> f64 {
    let speed = def.get("MaxGlide").or(4.5);
    let half = x * 0.5 + 1.0;
    let tuned = 3.3; // the hop's arc
    let lonely = y * 0.77;
    let range = 0..3;
    let field = pair.0 + 1.5e-5;
    lonely + tuned + speed + half
}

#[cfg(test)]
mod tests {
    const IGNORED: f64 = 9.9;
}
"#;
    let found = scan(text);
    let summary: Vec<(Form, Status, f64)> = found.iter().map(|f| (f.form, f.status, f.value)).collect();
    assert_eq!(
        summary,
        [
            (Form::Named, Status::Sourced, 3.7),
            (Form::Named, Status::Noted, 0.42),
            (Form::Named, Status::Bare, 7.25),
            (Form::Named, Status::Provisional, 12.5),
            (Form::Named, Status::Bare, 1.35),
            (Form::DataDefault, Status::Bare, 4.5),
            (Form::Inline, Status::Noted, 3.3),
            (Form::Inline, Status::Bare, 0.77),
        ]
    );
    let c = Counts::of(&found);
    assert_eq!((c.named_sourced, c.named_noted, c.named_bare, c.provisional), (1, 1, 2, 1));
    assert_eq!((c.data_defaults, c.inline_noted, c.inline_bare, c.unsourced()), (1, 1, 1, 4));
}

#[test]
fn behaviour_lines_are_set_beside_the_original_within_its_uncertainty() {
    use super::behaviour::{join, read, REFERENCE};
    let first = &REFERENCE[0];
    let second = &REFERENCE[1];
    let text = format!(
        "noise\nBEHAVIOUR {{\"game\":\"{}\",\"map\":\"{}\",\"key\":\"{}\",\"value\":{},\"unit\":\"u\",\"how\":\"h\"}}\n\
         BEHAVIOUR {{\"game\":\"{}\",\"map\":\"{}\",\"key\":\"{}\",\"value\":{},\"unit\":\"u\",\"how\":\"h\"}}\n\
         BEHAVIOUR {{\"game\":\"{}\",\"map\":\"zz9\",\"key\":\"{}\",\"value\":0,\"unit\":\"u\",\"how\":\"h\"}}\n",
        first.game, first.map, first.key, first.value + first.tolerance * 0.5,
        second.game, second.map, second.key, second.value + second.tolerance * 2.0,
        first.game, REFERENCE[2].key,
    );
    let ours = read(&text);
    assert_eq!(ours.len(), 3);
    let rows = join(&ours);
    assert_eq!(rows.len(), REFERENCE.len());
    assert_eq!(rows[0].verdict, Verdict::Equal);
    assert_eq!(rows[1].verdict, Verdict::Differs);
    // A measurement on another map than the original's is not the same measurement.
    assert_eq!(rows[2].verdict, Verdict::NotModelled);
    let page = page::render(&[], &page::Context { digest: "0", behaviour: &rows, battles: &[] });
    assert!(page.contains("## Behaviour"), "{page}");
    assert!(page.contains("| not measured |"), "{page}");
}

#[test]
fn a_2004_vehicle_class_is_read_from_its_settings() {
    let doc = json!({"classes": {"zz_hover_sled": {"base": "hover", "settings": {"ForwardSpeed": "14.5", "MaxTurnSpeed": "1.2"}}}});
    let mut records = Records::default();
    records.vehicle_classes(&doc, "maps/zz1/vehicles/zz1a/vehicles.json");
    let r = records.get(Kind::Unit, "zz_hover_sled").expect("the class");
    assert_eq!(r.base, "hover");
    assert_eq!(data::value(r, Family::Swbf1, "vehicle", "ForwardSpeed"), Some(14.5));
    assert_eq!(data::value(r, Family::Swbf1, "vehicle", "TurnRate"), Some(1.2));
}

#[test]
fn a_weapon_compares_each_salvo_and_damage_at_its_charge() {
    let gun = record(&[("ShotsPerSalvo", "2"), ("shotsPerSalvo", "8"), ("NextCharge", "0.72"), ("ShotsPerSalvo", "3")]);
    assert_eq!(data::value(&gun, Family::Swbf2, "weapon", "ShotsPerSalvo"), Some(8.0));
    assert_eq!(data::value(&gun, Family::Swbf2, "weapon", "ShotsPerSalvo charge 1"), Some(3.0));
    let mut ord = record(&[("Damage", "11"), ("MaxDamage", "27")]);
    ord.base = "emitterordnance".into();
    assert_eq!(data::value(&ord, Family::Swbf2, "ordnance", "Damage"), Some(11.0));
    assert_eq!(data::value(&ord, Family::Swbf2, "ordnance", "MaxDamage"), Some(27.0));
    ord.base = "shell".into();
    ord.fields.reverse();
    assert_eq!(data::value(&ord, Family::Swbf2, "ordnance", "Damage"), Some(11.0));
}

#[test]
fn chassis_numbers_and_effective_turret_arcs_keep_their_scope() {
    let craft = json!({"properties": [["VehiclePosition","rider"],["MAXHEALTH",5531],["ChunkSection","part"],["MaxHealth",55]], "vehicleSections": [
        {"kind":"chassis","properties":[["TurnRate","2.1"]]},
        {"kind":"seat","properties":[["TurnRate","0.8"]]},
        {"kind":"chassis","properties":[["ChunkSection","wing"],["turnrate","1.9"]]}
    ]});
    let hull = Record { fields: Records::fields_of(craft.as_object().unwrap()), ..Default::default() };
    assert_eq!(data::value(&hull, Family::Swbf2, "space craft", "TurnRate"), Some(1.9));
    assert_eq!(hull.number("MaxHealth"), Some(5531.0));
    let turret = record(&[("PitchLimits", "-35 21"), ("AimerPitchLimits", "-32 16"), ("YawLimits", "-43 71")]);
    assert_eq!(data::value(&turret, Family::Swbf2, "turret", "PitchLimits min"), Some(-21.0));
    assert_eq!(data::value(&turret, Family::Swbf2, "turret", "PitchLimits max"), Some(16.0));
    assert_eq!(data::value(&turret, Family::Swbf2, "turret", "YawLimits max"), Some(71.0));
    assert_eq!(data::value(&turret, Family::Swbf2, "ground turret", "PitchLimits max"), Some(35.0));
    assert_eq!(data::value(&turret, Family::Swbf2, "ground turret", "AimerPitchLimits min"), Some(-32.0));
}

#[test]
fn remote_chair_yaw_keeps_the_authored_pair_and_checks_both_full_turn_limits() {
    let compare = |area, pilot, limits| {
        let mut records = Records::default();
        records.insert(Kind::Turret, "gun", record(&[("PilotType", pilot), ("YawLimits", limits)]));
        let angles = [
            live(area, "gun", "YawLimits min", -180., "effective aim limit in degrees"),
            live(area, "gun", "YawLimits max", 180., "effective aim limit in degrees"),
            live(area, "gun", "YawLimits max", 170., "effective aim limit in degrees"),
        ];
        join(Family::Swbf2, "zz", &angles, &records)
    };
    for (limits, lo, hi) in [("0 360", 0., 360.), ("-10 350", -10., 350.)] {
        let rows = compare("turret", "Remote", limits);
        assert_eq!((rows[0].data, rows[0].verdict), (Some(lo), Verdict::Equal));
        assert_eq!((rows[1].data, rows[1].verdict), (Some(hi), Verdict::Equal));
        assert_eq!(rows[2].verdict, Verdict::Differs);
    }
    for (area, pilot, limits) in [
        ("turret", "remote", "0 359.9"),
        ("turret", "remote", "360 0"),
        ("turret", "self", "0 360"),
        ("ground turret", "remote", "0 360"),
    ] {
        assert_eq!(compare(area, pilot, limits)[0].verdict, Verdict::Differs);
    }
}

#[test]
fn bolt_gravity_keeps_the_class_value_and_compares_the_observed_flight_rule() {
    let mut records = Records::default();
    let mut round = record(&[("Gravity", "0.37")]);
    round.base = "bolt".into();
    records.insert(Kind::Ordnance, "zz_trace", round);
    let shots = [live("ordnance", "zz_trace", "Gravity", 0.0, "flies straight"),
                 live("ordnance", "zz_trace", "Gravity", 0.37, "falls")];
    let rows = join(Family::Swbf2, "zz", &shots, &records);
    assert_eq!((rows[0].data, rows[0].verdict), (Some(0.37), Verdict::Equal));
    assert_eq!(rows[1].verdict, Verdict::Differs);
    assert_eq!(join(Family::Swbf1, "zz", &shots, &records)[0].verdict, Verdict::Differs);
}

#[test]
fn a_saber_edge_takes_the_last_size_after_its_fire_point() {
    let saber = record(&[
        ("NumDamageEdges", "3"),
        ("LightSaberLength", "9"),
        ("FirePointName", "hp_fire1"),
        ("LightSaberLength", "1.0"),
        ("LightSaberWidth", "0.08"),
        ("OffhandFirePointName", "hp_fire2"),
        ("LightSaberLength", "1.2"),
        ("AttachedFirePoint", "bone_l_calf 1 0 0 0.35 0 0"),
        ("LightSaberWidth", "0.2"),
        ("DamageEdgeLength", "0.5"),
        ("DamageEdgeWidth", "0.1"),
        ("NumDamageEdges", "4"),
    ]);
    let at = |key: &str| data::value(&saber, Family::Swbf2, "melee", key);
    assert_eq!(at("NumDamageEdges"), Some(3.0));
    assert_eq!(at("Edge0 Length"), Some(1.0));
    assert_eq!(at("Edge0 Width"), Some(0.08));
    assert_eq!(at("Edge1 Length"), Some(1.2));
    assert_eq!(at("Edge1 Width"), None);
    assert_eq!(at("Edge2 Length"), Some(0.5));
    assert_eq!(at("Edge2 Width"), Some(0.1));
    assert_eq!(at("Edge3 Length"), None);
    assert_eq!(Kind::of_area("melee"), Some(Kind::Weapon));
}

#[test]
fn hashed_keys_vehicle_seats_and_turrets_are_read_for_2005_classes() {
    let decel_hash = bfe_content::odf::fnv("Deceleration");
    let fp_hash = bfe_content::odf::fnv("FirePoint");
    let exposed_hash = bfe_content::odf::fnv("IsPilotExposed");
    let table = json!({
        "entc": {
            "zz_hover_tank": {
                "base": "hover",
                "properties": [
                    ["MaxHealth", "7500"],
                    ["FLYERSECTION", "BODY"],
                    ["ForwardSpeed", "12.0"],
                    [decel_hash, "6.5"],
                    ["TurnRate", "1.7"],
                    ["HitLocation", "p_rear 4.0"],
                    ["WeaponSection", "1"],
                    ["WeaponName", "zz_cannon"],
                    ["WeaponAmmo", "0"],
                    ["AimerNodeName", "aimer_l"],
                    ["AimerPitchLimits", "-15 35"],
                    [fp_hash, "hp_gun_1"],
                    ["NextAimer", "-"],
                    ["AimerNodeName", "aimer_r"],
                    [fp_hash, "hp_gun_2"],
                    ["FLYERSECTION", "TURRET1"],
                    ["TurnRate", "1.9"],
                    ["PitchLimits", "-10 30"],
                    ["YawLimits", "-90 90"],
                    ["Pilot9Pose", "gunner_9pose"],
                    [exposed_hash, "0"],
                    ["WeaponName", "zz_top_gun"]
                ]
            },
            "zz_bldg_turret": {
                "base": "armedbuilding",
                "properties": [
                    ["MaxHealth", "1200"],
                    ["PilotType", "self"],
                    ["PitchLimits", "-10 40"],
                    ["AimerPitchLimits", "-20 30"],
                    ["FirePointName", "hp_a"],
                    ["FirePointName", "hp_b"]
                ]
            }
        }
    });
    let mut records = Records::default();
    records.class_table(&table, "sides/zz/classes.json");
    let body = records.get(Kind::Unit, "zz_hover_tank").expect("vehicle body");
    assert_eq!(data::value(body, Family::Swbf2, "vehicle", "MaxHealth"), Some(7500.0));
    assert_eq!(data::value(body, Family::Swbf2, "vehicle", "Deceleration"), Some(6.5));
    // Body TurnRate is scoped to BODY, not overwritten by TURRET1.
    assert_eq!(data::value(body, Family::Swbf2, "vehicle", "TurnRate"), Some(1.7));
    assert_eq!(data::value(body, Family::Swbf2, "vehicle", "HitLocation"), Some(4.0));
    assert_eq!(data::value(body, Family::Swbf2, "vehicle", "SeatCount"), Some(2.0));

    let seat0 = records.get(Kind::Seat, "zz_hover_tank/seat0").expect("seat 0");
    assert_eq!(data::value(seat0, Family::Swbf2, "seat", "WeaponCount"), Some(1.0));
    assert_eq!(data::value(seat0, Family::Swbf2, "seat", "AimerCount"), Some(2.0));
    assert_eq!(data::value(seat0, Family::Swbf2, "seat", "MuzzleCount"), Some(2.0));
    assert_eq!(data::value(seat0, Family::Swbf2, "seat", "AimerPitchLimitMin"), Some(-15.0));
    assert_eq!(data::value(seat0, Family::Swbf2, "seat", "AimerPitchLimitMax"), Some(35.0));

    let seat1 = records.get(Kind::Seat, "zz_hover_tank/seat1").expect("seat 1");
    assert_eq!(data::value(seat1, Family::Swbf2, "seat", "TurnRate"), Some(1.9));
    // Turret seat PitchLimits are down-positive in data and converted to up-positive.
    assert_eq!(data::value(seat1, Family::Swbf2, "seat", "PitchLimitMin"), Some(-30.0));
    assert_eq!(data::value(seat1, Family::Swbf2, "seat", "PitchLimitMax"), Some(10.0));
    assert_eq!(data::value(seat1, Family::Swbf2, "seat", "RiderShown"), Some(1.0));
    assert_eq!(data::value(seat1, Family::Swbf2, "seat", "IsPilotExposed"), Some(0.0));

    let turret = records.get(Kind::Turret, "zz_bldg_turret").expect("turret");
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "SelfPiloted"), Some(1.0));
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "PitchLimitMin"), Some(-40.0));
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "PitchLimitMax"), Some(10.0));
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "AimerPitchLimitMin"), Some(-20.0));
    // The 2005 gun stays within its view: -10 40 down-positive tops out at 10 up.
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "AimerPitchLimitMax"), Some(10.0));
    assert_eq!(data::value(turret, Family::Swbf2, "mounted turret", "MuzzleCount"), Some(2.0));
}
