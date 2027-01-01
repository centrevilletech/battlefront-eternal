use super::*;

fn round(state: State<'_>) -> Vec<u8> {
    let mut body = Vec::new();
    write_state(&state, &mut body);
    assert_eq!(read_state(&body), Ok(state));
    // A byte missing or left over refuses the record.
    assert!(read_state(&body[..body.len() - 1]).is_err());
    body.push(0);
    assert!(read_state(&body).is_err());
    body.pop();
    body
}

#[test]
fn match_state_reads_back_as_written() {
    let full = Match { over: true, game_over: true, finished: false, faulted: true, points_shown: [true, false], minimap_hidden: true,
        posts_hidden: false, outcome: Some(CompactOutcome::Victory(2)), target: Some(180), points: [u32::MAX, 7], reinforcements: [Some(0), None] };
    let body = round(State::Match(full));
    assert_eq!(body.len() + 2, MATCH_BYTES);
    for outcome in [None, Some(CompactOutcome::Defeat(1)), Some(CompactOutcome::Draw), Some(CompactOutcome::FaultedDraw)] {
        round(State::Match(Match { outcome, target: None, ..full }));
    }
    // Unknown flags, a result without its team or with one it does not have,
    // and values of what is absent.
    for (at, value) in [(2, 0x08), (3, 5), (3, 1), (4, 1), (5, 1), (17, 1), (21, 1)] {
        let mut body = Vec::new();
        write_state(&State::Match(Match { outcome: None, ..Default::default() }), &mut body);
        body[at] = value;
        assert!(read_state(&body).is_err(), "byte {at}");
    }
}

#[test]
fn the_timer_says_nothing_it_does_not_show() {
    let name = "n".repeat(MAX_TEXT);
    let body = round(State::Timer(Timer { shown: true, due: Some(u32::MAX), left: 0, name: &name }));
    assert_eq!(body.len() + 2, TIMER_BYTES);
    round(State::Timer(Timer { shown: true, due: None, left: 90, name: "winch" }));
    round(State::Timer(Timer::default()));
    for (flags, due, left, name) in [(0, 0, 0, "x"), (0, 0, 1, ""), (0, 1, 0, ""), (2, 0, 0, ""), (3, 5, 1, "x"), (1, 5, 0, "x"), (4, 0, 0, "")] {
        let mut body = vec![1, flags];
        body.extend(u32::to_le_bytes(due));
        body.extend(u32::to_le_bytes(left));
        text(name, &mut body);
        assert!(read_state(&body).is_err(), "{flags} {due} {left} {name:?}");
    }
}

#[test]
fn personal_points_and_objectives_keep_their_places() {
    let mut rows = [None; PERSONAL_SLOTS];
    (rows[0], rows[9], rows[31]) = (Some(0), Some(-250), Some(i32::MAX));
    round(State::Personal(Personal { field: 15, rows }));
    let body = round(State::Personal(Personal { field: 0, rows: [Some(-1); PERSONAL_SLOTS] }));
    assert_eq!(body.len() + 2, PERSONAL_BYTES);
    let mut none = vec![2, 0];
    none.extend([0; 4]);
    assert!(read_state(&none).is_err(), "a field of no points is not sent");
    assert!(read_state(&[2, 16, 1, 0, 0, 0, 0, 0, 0, 0]).is_err());

    let key = "k".repeat(MAX_TEXT);
    let row = Objective { active: true, completed: true, team: 7, key: &key };
    let body = round(State::Objectives(Objectives { field: 7, rows: [Some(row); OBJECTIVE_ROWS] }));
    assert_eq!(body.len() + 2, OBJECTIVES_BYTES);
    let mut rows = [None; OBJECTIVE_ROWS];
    rows[0] = Some(Objective { active: true, completed: false, team: EVERYONE, key: "a.first" });
    rows[1] = Some(Objective { active: false, completed: true, team: NOBODY, key: "ä" });
    assert_eq!(State::Objectives(Objectives { field: 3, rows }).id(), 0x303);
    round(State::Objectives(Objectives { field: 3, rows }));
    // A field or count out of range, an unknown flag, a team no player can be
    // on, an empty key and bytes that are no text.
    for body in [&[3, 8, 1, 0, 0, 1, b'k'][..], &[3, 0, 0], &[3, 0, 9], &[3, 0, 1, 4, 0, 1, b'k'], &[3, 0, 1, 0, 8, 1, b'k'],
        &[3, 0, 1, 0, 0, 0], &[3, 0, 1, 0, 0, 1, 0xff], &[4], &[5], &[6], &[7], &[]] {
        assert!(read_state(body).is_err(), "{body:?}");
    }
}

#[test]
fn deployments_keep_their_places() {
    let mut rows = [None; PERSONAL_SLOTS];
    (rows[0], rows[17], rows[31]) = (Some(Deployment { due: 0, chosen: true }), Some(Deployment { due: 900, chosen: false }), Some(Deployment { due: u32::MAX, chosen: true }));
    assert_eq!(State::Deployments(Deployments { field: 15, rows }).id(), 0x40f);
    round(State::Deployments(Deployments { field: 15, rows }));
    let body = round(State::Deployments(Deployments { field: 0, rows: [Some(Deployment { due: 7, chosen: false }); PERSONAL_SLOTS] }));
    assert_eq!(body.len() + 2, DEPLOYMENTS_BYTES);
    // Nobody waiting is said; a field past the last, and a choice of nobody.
    assert_eq!(round(State::Deployments(Deployments::default())).len(), 10);
    for body in [[4, 16, 0, 0, 0, 0, 0, 0, 0, 0], [4, 0, 0, 0, 0, 0, 1, 0, 0, 0], [4, 0, 1, 0, 0, 0, 0, 0, 0, 0]] {
        assert!(read_state(&body).is_err(), "{body:?}");
    }
}

// A player outside the battlefield keeps his slot's place and his countdown's
// end; nobody leaving is said too; a field past the last is refused.
#[test]
fn leaving_players_keep_their_places() {
    let mut rows = [None; PERSONAL_SLOTS];
    (rows[0], rows[19], rows[31]) = (Some(0), Some(18_000), Some(u32::MAX));
    assert_eq!(State::Leaving(Leaving { field: 2, rows }).id(), 0x702);
    assert_eq!(cleared(0x702), Some(Cleared::Leaving(2)));
    round(State::Leaving(Leaving { field: 2, rows }));
    let body = round(State::Leaving(Leaving { field: 0, rows: [Some(7); PERSONAL_SLOTS] }));
    assert_eq!(body.len() + 2, LEAVING_BYTES);
    assert_eq!(round(State::Leaving(Leaving::default())).len(), 6);
    for body in [&[7, 16, 0, 0, 0, 0][..], &[7, 0, 1, 0, 0, 0], &[7, 0, 0, 0, 0]] {
        assert!(read_state(body).is_err(), "{body:?}");
    }
}

#[test]
fn classes_keep_their_places() {
    let mut rows = [None; PERSONAL_SLOTS];
    (rows[0], rows[12], rows[31]) = (Some(1), Some(7), Some(u16::MAX));
    assert_eq!(State::Classes(Classes { field: 15, rows }).id(), 0x50f);
    round(State::Classes(Classes { field: 15, rows }));
    let body = round(State::Classes(Classes { field: 0, rows: [Some(3); PERSONAL_SLOTS] }));
    assert_eq!(body.len() + 2, CLASSES_BYTES);
    // Empty mask, field past the last, or class id 0 are refused.
    for body in [&[5, 0, 0, 0, 0, 0][..], &[5, 16, 1, 0, 0, 0, 1, 0], &[5, 0, 1, 0, 0, 0, 0, 0]] {
        assert!(read_state(body).is_err(), "{body:?}");
    }
    assert_eq!(cleared(0x50f), Some(Cleared::Classes(15)));
    assert_eq!(cleared(0x510), None);
}

#[test]
fn class_room_keeps_team_order_and_refuses_out_of_bounds_bits() {
    let cap = crate::battle::spawning::CLASS_CAPACITY as u8;
    let all = (1u16 << cap) - 1;
    let full = ClassRoom { count: [cap, cap], available: [all, 0b1010_0101_0011] };
    assert_eq!(State::ClassRoom(full).id(), 0x600);
    let body = round(State::ClassRoom(full));
    assert_eq!(body.len() + 2, CLASS_ROOM_BYTES);
    round(State::ClassRoom(ClassRoom::default()));
    round(State::ClassRoom(ClassRoom { count: [4, 0], available: [0b0101, 0] }));
    // Count past CLASS_CAPACITY or a bit set at or past count is refused.
    for body in [
        [TAG_CLASS_ROOM, cap + 1, 0, 0, 0, 0, 0],
        [TAG_CLASS_ROOM, 0, cap + 1, 0, 0, 0, 0],
        [TAG_CLASS_ROOM, 0, 0, 1, 0, 0, 0],
        [TAG_CLASS_ROOM, 3, 2, 0b1000, 0, 0, 0],
        [TAG_CLASS_ROOM, 3, 2, 0, 0, 0b0100, 0],
    ] {
        assert!(read_state(&body).is_err(), "{body:?}");
    }
    assert_eq!(cleared(0x600), Some(Cleared::ClassRoom));
    assert_eq!(cleared(0x601), None);

    // Bank detects class availability changes as deltas without reallocating.
    let mut bank = Bank::default();
    let mut one = |available| {
        bank.used = 0;
        bank.state(State::ClassRoom(ClassRoom { count: [4, 4], available }));
        (bank.offers()[0].state, bank.offers()[0].payload.as_ptr())
    };
    let (s0, p0) = one([0b1111, 0b1111]);
    let (s1, p1) = one([0b1111, 0b1111]);
    let (s2, p2) = one([0b1101, 0b1111]);
    let (s3, p3) = one([0b1101, 0b0111]);
    assert_eq!((s0, p0), (s1, p1));
    assert_eq!(p0, p2);
    assert_eq!(p0, p3);
    assert_ne!(s0, s2);
    assert_ne!(s2, s3);
}

#[test]
fn ship_pictures_read_back_as_written() {
    let long = "s".repeat(MAX_TEXT);
    let body = round(State::Ships(Ships { art: [[&long; 3]; 2] }));
    assert_eq!(body.len() + 2, SHIPS_BYTES);
    round(State::Ships(Ships { art: [["hull", "", "mark"], [""; 3]] }));
    assert_eq!(State::Ships(Ships::default()).id(), 0x800);
    assert_eq!((cleared(0x800), cleared(0x801)), (Some(Cleared::Ships), None));
    assert!(read_state(&body[..body.len() - 1]).is_err());
}

#[test]
fn a_system_reads_back_as_written() {
    let name = "s".repeat(MAX_TEXT);
    let full = System { index: 31, alive: true, marker: true, team: 2, placed: Placed::Building(519), points: -20, health: Some([0., 900.5]),
        shield: Some([4000., 4000.]), hud: Some([0.25, 0.75]), link: Some(4), name: &name };
    let mut body = Vec::new();
    write_system(&full, &mut body);
    assert_eq!(body.len() + 2, SYSTEM_BYTES);
    assert_eq!(read_system(&body), Ok(full));
    for (at, value) in [(0, 32), (1, 0x20), (2, 8), (3, 3), (10, 0), (14, 0), (22, 0), (30, 0)] {
        let mut odd = body.clone();
        odd[at] = value;
        if at >= 10 { odd[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes()); }
        assert!(read_system(&odd).is_err(), "byte {at}");
    }
    // Linked to itself, or to a system no mission has.
    for link in [31, 32] {
        let mut odd = body.clone();
        odd[34] = link;
        assert!(read_system(&odd).is_err(), "link {link}");
    }
    let bare = System { index: 0, name: "x", placed: Placed::Hull(9), ..Default::default() };
    body.clear();
    write_system(&bare, &mut body);
    assert_eq!(read_system(&body), Ok(bare));
    // A value of something it says is unknown, and a place nothing is at.
    let mut odd = body.clone();
    odd[10] = 1;
    assert!(read_system(&odd).is_err());
    let mut odd = body.clone();
    odd[3] = 0;
    assert!(read_system(&odd).is_err());
    body.push(0);
    assert!(read_system(&body).is_err());
}

#[test]
fn notices_read_back_as_written() {
    let victim = Actor { slot: 3, human: true, class: 12 };
    for cue in [Cue::Text("belfry.turn".into()), Cue::Hint("belfry.hint".into()), Cue::Voice("creak".into()),
        Cue::Kill { killer: None, victim, weapon: 0, gun: None }, Cue::Kill { killer: Some(Actor { slot: 0, human: false, class: 0 }), victim, weapon: 900, gun: None },
        Cue::Kill { killer: None, victim, weapon: 0, gun: Some("belfry_gun".into()) }, Cue::Kill { killer: None, victim, weapon: 0, gun: Some(String::new()) }] {
        let notice = Notice { sequence: 8, tick: 400, until: 700, cue };
        assert_eq!(Notice::read(&notice.body()), Ok(notice));
    }
    for body in [crate::test_json(r#"{}"#), crate::test_json(r#"[]"#), crate::test_json(r#"{"sequence":0,"tick":1,"until":2,"text":"a"}"#), crate::test_json(r#"{"sequence":1,"tick":1,"until":302,"text":"a"}"#),
        crate::test_json(r#"{"sequence":1,"tick":2,"until":1,"text":"a"}"#), crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"text":""}"#),
        crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"text":"a","hint":"b"}"#), crate::test_json(r#"{"sequence":1,"tick":1,"until":2}"#),
        crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"shout":"a"}"#), crate::test_json(r#"{"sequence":1.5,"tick":1,"until":2,"text":"a"}"#),
        crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"kill":[null,[1,true],3]}"#), crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"kill":[[1,true,2],null,3]}"#),
        crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"kill":[null,[70000,true,2],3]}"#), crate::test_json(r#"{"sequence":1,"tick":1,"until":2,"kill":[null,[1,1,2],3]}"#),
        json!({"sequence":1,"tick":1,"until":2,"text":"k".repeat(MAX_TEXT + 1)}), json!({"sequence":1u64 << 53,"tick":1,"until":2,"text":"a"})] {
        assert!(Notice::read(&body).is_err(), "{body}");
    }
}

#[test]
fn the_roster_names_classes_of_the_matched_registry() {
    let roster = Roster { teams: [Team { name: "blue".into(), icons: vec!["badge".into()], classes: vec![4, 9, 4] }, Team::default()] };
    assert_eq!(Roster::read(&roster.body(), |id| id == 4 || id == 9), Ok(roster.clone()));
    assert!(Roster::read(&roster.body(), |id| id == 4).is_err());
    let team = |classes: Value| json!({"name": "", "icons": [], "classes": classes});
    for body in [crate::test_json(r#"{"teams": []}"#), json!({"teams": [team(crate::test_json(r#"[]"#)), team(crate::test_json(r#"[]"#)), team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [team(crate::test_json(r#"[0]"#)), team(crate::test_json(r#"[]"#))]}), json!({"teams": [team(json!(vec![4; 13])), team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [team(crate::test_json(r#"["4"]"#)), team(crate::test_json(r#"[]"#))]}), json!({"teams": [{"name": "", "icons": []}, team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [{"name": "", "icons": [""], "classes": []}, team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [{"name": "n".repeat(MAX_TEXT + 1), "icons": [], "classes": []}, team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [{"name": "", "icons": vec!["i"; 5], "classes": []}, team(crate::test_json(r#"[]"#))]}),
        json!({"teams": [team(crate::test_json(r#"[]"#)), team(crate::test_json(r#"[]"#))], "more": 1})] {
        assert!(Roster::read(&body, |_| true).is_err(), "{body}");
    }
}

#[test]
fn a_bank_keeps_its_storage_and_says_when_a_field_changed() {
    let mut bank = Bank::default();
    let mut one = |points| { bank.used = 0; bank.state(State::Match(Match { points, ..Default::default() })); (bank.offers()[0].state, bank.offers()[0].payload.as_ptr()) };
    let (first, at) = one([1, 2]);
    let (same, again) = one([1, 2]);
    let (changed, still) = one([1, 3]);
    assert_eq!((first, at), (same, again));
    assert_eq!(at, still);
    assert_ne!(first, changed);
}

// A flag's place and its look read back as written, at their own ids; a body
// that is out of range, says two contrary things or has a byte left over is
// refused whole.
#[test]
fn a_flag_reads_back_as_written_and_refuses_what_cannot_be() {
    let written = |flag: Flag<'_>| { let mut out = Vec::new(); write_flag(&flag, &mut out); out };
    let carried = Flag::Place { index: 2, position: [1.5, -2.0, 300.25], carrier: Some((40, 2)), dropped: false, home_in: None };
    let dropped = Flag::Place { index: 0, position: [0.0, 0.25, 0.0], carrier: None, dropped: true, home_in: Some(3.5) };
    let home = Flag::Place { index: 3, position: [9.0, 0.0, -9.0], carrier: None, dropped: false, home_in: None };
    let look = Flag::Look { index: 1, team: 0, map_scale: Some(0.75), map_icon: "hud_flag_icon", geometry: "com_icon_flag" };
    let bare = Flag::Look { index: 1, team: 2, map_scale: None, map_icon: "", geometry: "" };
    for flag in [carried, dropped, home, look, bare] {
        let body = written(flag);
        assert_eq!(read_flag(&body), Ok(flag));
        let mut longer = body.clone();
        longer.push(0);
        assert_eq!(read_flag(&longer), Err(INVALID), "{flag:?} with a byte left over");
        for cut in 0..body.len() { assert_eq!(read_flag(&body[..cut]), Err(INVALID), "{flag:?} cut at {cut}"); }
    }
    assert_eq!((carried.id(), look.id(), bare.id()), (2, 0x101, 0x101));
    assert_eq!(written(carried).len().max(written(dropped).len()) + 2, FLAG_PLACE_BYTES);
    assert!(written(look).len() + 2 <= FLAG_LOOK_BYTES);
    let refused = |flag: Flag<'_>, change: &dyn Fn(&mut Vec<u8>)| { let mut body = written(flag); change(&mut body); read_flag(&body).map(drop) };
    assert_eq!(refused(carried, &|b| b[1] = FLAG_FIELDS as u8), Err(INVALID), "past the last flag");
    assert_eq!(refused(carried, &|b| b[2] |= 2), Err(INVALID), "carried and dropped");
    assert_eq!(refused(home, &|b| b[2] |= 8), Err(INVALID), "an unknown bit");
    assert_eq!(refused(dropped, &|b| b[2] &= !2), Err(INVALID), "a time to go home without being dropped");
    assert_eq!(refused(dropped, &|b| { let at = b.len() - 4; b[at..].copy_from_slice(&(-1.0f32).to_le_bytes()); }), Err(INVALID), "a negative time");
    assert_eq!(refused(carried, &|b| { let at = b.len() - 1; b[at] = 8; }), Err(INVALID), "a carrier's team past 7");
    assert_eq!(refused(home, &|b| b[3..7].copy_from_slice(&f32::NAN.to_le_bytes())), Err(INVALID), "a place that is not a number");
    assert_eq!(refused(look, &|b| b[2] = 8), Err(INVALID), "a team past 7");
    assert_eq!(refused(look, &|b| b[4..8].copy_from_slice(&0.0f32.to_le_bytes())), Err(INVALID), "a small-map size of nothing");
    assert_eq!(refused(look, &|b| b[0] = 2), Err(INVALID), "an unknown tag");
}

// A marked scoring zone reads back as written; a body out of range, cut short or with a byte left over is refused.
#[test]
fn a_marked_scoring_zone_reads_back_as_written_and_refuses_what_cannot_be() {
    let written = |marker: Marker<'_>| { let mut out = Vec::new(); write_marker(&marker, &mut out); out };
    let zone = Marker { team: 2, position: [1.5, -2.0, 300.25], size: 0.9, icon: "ring", color: "YELLOW" };
    for marker in [zone, Marker { team: 1, color: "", ..zone }] {
        let body = written(marker);
        assert_eq!(read_marker(&body), Ok(marker));
        let mut longer = body.clone();
        longer.push(0);
        assert_eq!(read_marker(&longer), Err(INVALID), "{marker:?} with a byte left over");
        for cut in 0..body.len() { assert_eq!(read_marker(&body[..cut]), Err(INVALID), "{marker:?} cut at {cut}"); }
    }
    assert_eq!(written(zone).len() + 2, MARKER_BYTES - 2 * MAX_TEXT + zone.icon.len() + zone.color.len());
    for wrong in [Marker { team: EVERYONE, ..zone }, Marker { team: 3, ..zone }, Marker { team: NOBODY, ..zone }, Marker { size: 0., ..zone },
        Marker { size: f32::NAN, ..zone }, Marker { position: [0., f32::INFINITY, 0.], ..zone }, Marker { icon: "", ..zone }] {
        assert_eq!(read_marker(&written(wrong)), Err(INVALID), "{wrong:?}");
    }
}

// The end countdown reads back as written, running or standing still; anything else is refused.
#[test]
fn an_end_timer_reads_back_as_written_and_refuses_what_cannot_be() {
    use crate::battle::script::EndTimer;
    for timer in [EndTimer { victory: true, team: 2, due: Some(4_000), left: 0 }, EndTimer { victory: false, team: 1, due: None, left: 90 },
        EndTimer::default()] {
        let mut body = Vec::new();
        write_end_timer(&timer, &mut body);
        assert_eq!((read_end_timer(&body), body.len() + 2), (Ok(timer), END_TIMER_BYTES));
        for cut in 0..body.len() { assert_eq!(read_end_timer(&body[..cut]), Err(INVALID)); }
        body.push(0);
        assert_eq!(read_end_timer(&body), Err(INVALID), "a byte left over");
        body.pop();
        body[1] = 8;
        assert_eq!(read_end_timer(&body), Err(INVALID), "no such team");
        body[1] = timer.team;
        body[0] |= 4;
        assert_eq!(read_end_timer(&body), Err(INVALID), "an unknown bit");
    }
}

// A team's scoring zone is sent only when it is the only region that team is shown, judged on every
// mark the script has set: neither the number of fields nor a mark that cannot be sent makes
// another one certain.
#[test]
fn only_a_teams_one_marked_region_is_its_scoring_zone() {
    use crate::battle::script::state::MarkerSight;
    let mark = |team, x, icon: &str, region| MarkerSight { position: [x, 0., 0.], icon: icon.into(), size: 0.5, team, color: "YELLOW".into(), region };
    let zones = |markers: &[MarkerSight]| scoring_marks(markers).map(|m| (m.team, m.position[0], m.fits())).collect::<Vec<_>>();
    let [a, b] = [mark(1, 10., "ring", true), mark(2, 20., "ring", true)];
    assert!(zones(&[]).is_empty());
    assert_eq!(zones(&[b.clone(), a.clone()]), [(1, 10., true), (2, 20., true)], "one a team, by team");
    assert_eq!(zones(&[mark(1, 5., "ring", false), a.clone()]), [(1, 10., true)], "a mark on an object is no region");
    assert_eq!(zones(&[a.clone(), b.clone(), mark(1, 30., "ring", true)]), [(2, 20., true)], "the third mark is team 1's second");
    for icon in [String::new(), "x".repeat(MAX_TEXT + 1)] {
        assert_eq!(zones(&[a.clone(), b.clone(), mark(1, 30., &icon, true)]), [(2, 20., true)], "a second mark that cannot be sent");
        assert_eq!(zones(&[mark(1, 30., &icon, true)]), [(1, 30., false)], "an only mark that cannot be sent");
    }
    assert!(zones(&[a.clone(), b, mark(0, 30., "ring", true)]).is_empty(), "everybody's region is a second one for both");
    assert!(zones(&[mark(0, 30., "ring", true), mark(3, 40., "ring", true)]).is_empty(), "no playable team's own");
    let mut many = vec![mark(3, 1., "ring", true); 255];
    many.push(a);
    assert_eq!(zones(&many), [(1, 10., true)], "wherever it stands in the list");
}

// A hero offer reads back as written; it names a hero, and nothing is left over.
#[test]
fn a_hero_offer_reads_back_as_written() {
    let offer = HeroOffer { slot: 37, due: 9_000, hero: "Ferry Keeper", class: "ferry_keeper" };
    let mut body = Vec::new();
    write_hero_offer(&offer, &mut body);
    assert_eq!(read_hero_offer(&body), Ok(offer));
    assert_eq!(body.len() + 2, HERO_OFFER_BYTES - 2 * MAX_TEXT + offer.hero.len() + offer.class.len());
    let mut longer = body.clone();
    longer.push(0);
    assert_eq!(read_hero_offer(&longer), Err(INVALID));
    for cut in 0..body.len() { assert_eq!(read_hero_offer(&body[..cut]), Err(INVALID)); }
    let mut nameless = Vec::new();
    write_hero_offer(&HeroOffer { hero: "", ..offer }, &mut nameless);
    assert_eq!(read_hero_offer(&nameless), Err(INVALID), "an offer names its hero");
    let mut classless = Vec::new();
    write_hero_offer(&HeroOffer { class: "", ..offer }, &mut classless);
    assert_eq!(read_hero_offer(&classless), Err(INVALID), "and his class");
}

#[test]
fn only_the_recipient_sees_the_mission_banks_hero_offer_and_accepted_class() {
    use crate::gen::WireField;
    use crate::wire::audience::Audience;
    let mut bank = Bank::default();
    let mine = Audience { offer: Some(3), ..Default::default() };
    let other = Audience { offer: Some(2), ..Default::default() };
    for due in [999, 0] {
        let offer = HeroOffer { slot: 3, due, hero: "Ridge Keeper", class: "ridge_keeper" };
        let sent = bank.add(HERO_OFFER_SCHEMA, 3, 12., |out| write_hero_offer(&offer, out));
        let mut field = WireField {
            schema: f64::from(sent.schema), id: f64::from(sent.id), payload: sent.payload.clone(), ..Default::default()
        };
        assert!(mine.permits_field(&field));
        assert!(!other.permits_field(&field));
        assert!(!Audience::default().permits_field(&field));
        field.id = 2.;
        assert!(!other.permits_field(&field), "body names someone else");
        assert!(!mine.permits_field(&field), "wrong field id");
        field.id = 3.;
        field.payload[..2].copy_from_slice(&(REVISION + 1).to_le_bytes());
        assert!(!mine.permits_field(&field));
        field.payload.truncate(1);
        assert!(!mine.permits_field(&field));
    }
}

// The battle's offers become fields at the offered human's ROSTER slot (an offer names his place in the
// spawning list, which need not be in the roster's order), ending at the tick its seconds run out.
#[test]
fn a_hero_offer_goes_to_the_offered_humans_roster_slot_until_its_seconds_run_out() {
    use crate::battle::rules::hero_award::HeroOfferSight;
    use crate::store::Ref;
    let (a, b, c) = (Ref::new(1, 1), Ref::new(2, 1), Ref::new(3, 1));
    let spawning = [a, b, c];
    let roster = [c, b, a];
    let offers = [
        HeroOfferSight { place: 0, hero: "Hill Keeper".into(), class: "hill_keeper".into(), seconds: 26.5, taken: false },
        HeroOfferSight { place: 1, hero: String::new(), class: "reed_warden".into(), seconds: 10.0, taken: false },
        HeroOfferSight { place: 7, hero: "Nobody".into(), class: "empty_place".into(), seconds: 10.0, taken: false },
        HeroOfferSight { place: 2, hero: "Quarry Pilot".into(), class: "quarry_pilot".into(), seconds: 0.0, taken: false },
    ];
    let fields: Vec<_> = hero_offer_fields(&offers, &spawning, &roster, 1_000).collect();
    assert_eq!(fields, [HeroOffer { slot: 2, due: 1_000 + 1_590, hero: "Hill Keeper", class: "hill_keeper" },
        HeroOffer { slot: 0, due: 1_000, hero: "Quarry Pilot", class: "quarry_pilot" }],
        "no name and no such place are left out");
}

#[test]
fn specialist_rows_keep_mission_limits_and_reject_incomplete_records() {
    use crate::battle::spawning::{Specialist, Specialists, CLASS_CAPACITY};
    let mut rows = Specialists::default();
    rows[4] = Some(Specialist { points: 8, alive: 1, maximum: Some(4) });
    rows[5] = Some(Specialist { points: 12, alive: 2, maximum: None });
    let mut body = Vec::new();
    write_specialists(&rows, &mut body);
    assert_eq!(read_specialists(&body), Ok(rows));
    assert!(read_specialists(&body[..body.len() - 1]).is_err());
    let mut trailing = body.clone();
    trailing.push(0);
    assert!(read_specialists(&trailing).is_err());
    assert!(read_specialists(&(1u16 << CLASS_CAPACITY).to_le_bytes()).is_err());
    body[2..6].copy_from_slice(&0i32.to_le_bytes());
    assert!(read_specialists(&body).is_err());
}

#[test]
fn a_tally_field_carries_each_present_slots_flags_hero_points_and_medals() {
    let mut rows = [None; PERSONAL_SLOTS];
    rows[0] = Some(Tally { flags: 3, hero_points: -2, medals: [0, 0, 0, 0, 0, 0, 1, 0, 0], bonus: 0b1_0000_0010 });
    rows[31] = Some(Tally { flags: 0, hero_points: 40, medals: [9; 9], bonus: 0 });
    let tallies = Tallies { field: 2, rows };
    let mut body = Vec::new();
    write_tallies(&tallies, &mut body);
    assert_eq!(body.len(), 1 + 4 + 2 * (2 + 4 + 9 + 2));
    assert_eq!(read_tallies(&body), Ok(tallies));
    // A byte missing or left over, a field past the battle's or no slot at all refuses it.
    assert!(read_tallies(&body[..body.len() - 1]).is_err());
    let mut longer = body.clone();
    longer.push(0);
    assert!(read_tallies(&longer).is_err());
    let mut far = body.clone();
    far[0] = PERSONAL_FIELDS as u8;
    assert!(read_tallies(&far).is_err());
    assert!(read_tallies(&[0, 0, 0, 0, 0]).is_err());
    // The field at its largest fits the bound the publication counts.
    let full = Tallies { field: 0, rows: [Some(Tally::default()); PERSONAL_SLOTS] };
    let mut largest = REVISION.to_le_bytes().to_vec();
    write_tallies(&full, &mut largest);
    assert_eq!(largest.len(), TALLY_BYTES);
}
