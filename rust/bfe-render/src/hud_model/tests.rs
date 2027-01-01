use super::*;
fn model() -> HudModel {
    let mut h = HudModel::new();
    for (i, a) in h.assets.iter_mut().enumerate() {
        a.texture = i as i32;
        a.ready = true;
        a.width = 32.;
        a.height = 32.;
    }
    h.input[H::HEIGHT] = 768.;
    h.input[H::COUNTDOWN] = f64::NAN;
    h.input[H::FOV] = 48.;
    h.input[H::ASPECT] = 4. / 3.;
    h
}
fn command(h: &mut HudModel, kind: f64, args: [f64; 4]) {
    h.event(kind as u32, args[0], args[1], args[2], args[3]);
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-10, "{a} != {b}");
}
fn unit(h: &mut HudModel, index: usize, x: f64, z: f64, team: f64) {
    let o = UNITS + index * U::WORDS;
    h.input[o + U::ID] = (index + 1) as f64;
    h.input[o + U::GENERATION] = 1.;
    h.input[o + U::X] = x;
    h.input[o + U::Z] = z;
    h.input[o + U::VISUAL_X] = x;
    h.input[o + U::VISUAL_Z] = z;
    h.input[o + U::TEAM] = team;
    h.input[o + U::ALIVE] = 1.;
    h.input[o + U::HAS_POSITION] = 1.;
    h.input[o + U::TEXTURE] = 11.;
    h.input[o + U::SCALE] = 1.4;
    h.input[o + U::SOLDIER] = 1.;
    h.input[TEAMS + team as usize * T::WORDS + T::TICKETS] = 100.;
    h.input[TEAMS + team as usize * T::WORDS + T::LIVING] = f64::NAN;
    h.input[H::UNITS] = (index + 1) as f64;
}
#[test]
fn damage_edges_share_one_clock_across_health_hull_and_direction() {
    let mut h = model();
    let rim = |h: &mut HudModel| {
        h.build(0);
        let Some(d) = h.batch.draws.first().filter(|d| d.texture == SOLID) else { return 0. };
        assert_eq!(d.count, 4 * 6);
        h.batch.tint[3]
    };
    h.event(C::HEALTH, 1., 0., 0., 0.);
    assert_eq!(rim(&mut h), 0.);
    h.event(C::DAMAGE, 0., 1., 0., 0.);
    assert_eq!(h.damage, [0.; 4], "no invented direction");
    assert_eq!(rim(&mut h), 0.38);
    h.event(C::WAKE, 0., 0., 0., 0.);
    h.event(C::HEALTH, 1., 0., 0., 0.);
    h.event(C::HEALTH, 0.75, 0., 0., 0.);
    assert_eq!(rim(&mut h), 0.38);
    h.input[H::DT] = 0.1;
    h.update();
    assert_eq!(rim(&mut h), 0.38);
    h.event(C::DAMAGE, 1., 0., 0., 0.);
    h.event(C::HEALTH, 0.5, 0., 0., 0.);
    assert_eq!(rim(&mut h), 0.38);
    h.event(C::WAKE, 0., 0., 0., 0.);
    h.event(C::HULL, 1., 0.6, 0., 0.);
    assert_eq!(rim(&mut h), 0.);
    h.event(C::HULL, 1., 0.595, 0., 0.);
    assert_eq!(rim(&mut h), 0.38);
    h.input[H::DEAD] = 1.;
    assert_eq!(rim(&mut h), 0.);
    h.input[H::DEAD] = 0.;
    h.input[H::DT] = 0.5;
    h.update();
    assert_eq!(rim(&mut h), 0.);
}

#[test]
fn health_stats_hits_and_message_expiry_preserve_display_clocks() {
    let mut h = model();
    command(&mut h, 2., [0.8, 0., 0., 0.]);
    command(&mut h, 2., [0.795, 0., 0., 0.]);
    assert_eq!(h.shown_health, 0.8);
    assert_eq!(h.health_flash, 0.);
    command(&mut h, 2., [0.78, 0., 0., 0.]);
    assert_eq!(h.health_flash, 1.);
    // A repeated final health still flashes if a preview first restored it.
    h.health_flash = 0.;
    command(&mut h, C::HEALTH as f64, [1., 0., 0., 0.]);
    command(&mut h, C::HEALTH as f64, [0.78, 0., 0., 0.]);
    assert_eq!(h.health_flash, 1.);
    h.input[H::DT] = 0.1;
    h.update();
    close(h.health_flash, 0.8);
    close(h.health_fader.alpha, 0.8);
    command(&mut h, 7., [2., 0., 1., 0.]);
    assert_eq!(h.stats_left, 0.);
    command(&mut h, 7., [2., 1., 2., 3.]);
    assert_eq!(h.stats, [0., 2., 3.]);
    assert_eq!(h.stat_changes, [-1., 1., 1.]);
    assert_eq!(h.stats_left, 3.);
    command(&mut h, 11., [2., 0., 0., 0.]);
    command(&mut h, 11., [3., 0., 0., 0.]);
    command(&mut h, 11., [1., 0., 0., 0.]);
    assert_eq!(h.hit, [1., 0.5, 0.]);
    h.input[H::DT] = 0.55;
    h.update();
    close(h.hit[0], 0.45);
    assert_eq!(h.hit[1], 0.);
    let message = h.add_text("hello", true);
    for _ in 0..7 {
        command(&mut h, 8., [message as f64, 2., 0., 0.]);
    }
    assert_eq!(h.message_count, 5);
    assert_eq!(h.scroll, 20.);
    h.input[H::DT] = 9.99;
    h.update();
    assert_eq!(h.message_count, 5);
    h.input[H::DT] = 0.02;
    h.update();
    assert_eq!(h.message_count, 0);
}
#[test]
fn radar_scan_transmit_ticket_and_generation_rules_are_strict() {
    let mut h = model();
    unit(&mut h, 0, 20., 0., 1.);
    unit(&mut h, 1, 30., 0., 1.);
    unit(&mut h, 2, 40., 0., 2.);
    h.input[H::HAS_VIEWER] = 1.;
    h.input[H::HAS_CONTROL] = 1.;
    h.input[H::VIEWER_TEAM] = 1.;
    h.input[H::VIEWER] = 1.;
    h.input[H::CONTROLLABLE] = 1.;
    h.input[H::VIEWER] = 1.;
    h.input[UNITS + U::SCAN] = 5.;
    h.input[H::CONTROL_SCAN] = 5.;
    h.input[H::CONTROL_X] = 20.;
    h.input[TEAMS + T::WORDS + T::RELATION] = 1.;
    let tx = UNITS + U::WORDS;
    h.input[tx + U::SCAN] = 10.;
    h.input[tx + U::TRANSMIT] = 10.;
    h.input[TEAMS + T::WORDS + T::RELATION] = 1.;
    h.update_radar(0.);
    assert_eq!(h.radar[3].alpha, 0.);
    h.input[UNITS + 2 * U::WORDS + U::X] = 39.9;
    h.update_radar(0.);
    assert_eq!(h.radar[3].alpha, 1.);
    h.input[UNITS + 2 * U::WORDS + U::X] = 40.;
    h.update_radar(1.);
    close(h.radar[3].alpha, 223. / 255.);
    h.input[UNITS + 2 * U::WORDS + U::GENERATION] = 2.;
    h.update_radar(0.);
    assert_eq!(h.radar[3].alpha, 0.);
    h.shot(3, 2., 0.2);
    h.time = 0.01;
    h.update_radar(0.01);
    assert!(h.radar_icons.last().unwrap().color[1] > 0.9);
    h.input[UNITS + 2 * U::WORDS + U::GENERATION] = 3.;
    h.input[TEAMS + 2 * T::WORDS + T::TICKETS] = 1.;
    h.update_radar(0.);
    assert_eq!(h.radar[3].alpha, 1.);
}
#[test]
fn an_empty_hull_is_neutral_but_shows_by_its_own_teams_rule() {
    let mut h = model();
    unit(&mut h, 0, 20., 0., 1.);
    unit(&mut h, 1, 5., 0., 2.);
    unit(&mut h, 2, 20., 0., 2.);
    h.input[H::HAS_VIEWER] = 1.;
    h.input[H::HAS_CONTROL] = 1.;
    h.input[H::VIEWER_TEAM] = 1.;
    h.input[H::CONTROL_SCAN] = 10.;
    h.input[TEAMS + T::WORDS + T::RELATION] = 1.;
    h.input[TEAMS + 2 * T::WORDS + T::RELATION] = -1.;
    h.input[TEAMS + 2 * T::WORDS + T::LOCALS] = 0.;
    let icons = |h: &mut HudModel| {
        h.update_radar(0.);
        h.radar_icons.iter().map(|icon| (icon.row, icon.color)).collect::<Vec<_>>()
    };
    assert_eq!(icons(&mut h), [(0, GREEN), (1, RED)]);
    for i in 0..3 {
        h.input[UNITS + i * U::WORDS + U::VACANT] = 1.;
    }
    // The enemy hull beyond the sensor stays off the map.
    assert_eq!(icons(&mut h), [(0, GRAY), (1, GRAY)]);
    // A natives' hull is neutral too while nobody has it.
    h.input[TEAMS + 2 * T::WORDS + T::LOCALS] = 1.;
    assert_eq!(icons(&mut h)[1], (1, GRAY));
    h.input[UNITS + U::WORDS + U::VACANT] = 0.;
    assert_eq!(icons(&mut h)[1], (1, YELLOW));
}
#[test]
fn a_hull_that_changes_hands_is_discovered_anew() {
    // Our empty hull stands outside the sensor for a while; then an enemy takes it.
    let ours = |by_crew: f64| {
        let mut h = model();
        unit(&mut h, 0, 20., 0., 1.);
        h.input[H::HAS_VIEWER] = 1.;
        h.input[H::HAS_CONTROL] = 1.;
        h.input[H::VIEWER_TEAM] = 1.;
        h.input[H::CONTROL_SCAN] = 10.;
        h.input[TEAMS + T::WORDS + T::RELATION] = 1.;
        h.input[TEAMS + 2 * T::WORDS + T::RELATION] = -1.;
        h.input[TEAMS + 2 * T::WORDS + T::LOCALS] = 0.;
        h.input[TEAMS + 2 * T::WORDS + T::TICKETS] = 100.;
        h.input[UNITS + U::VACANT] = by_crew;
        h.input[UNITS + U::TEAM_BY_CREW] = by_crew;
        for _ in 0..3 {
            frame(&mut h);
            assert_eq!(h.radar[1].alpha, 1.);
        }
        h
    };
    fn frame(h: &mut HudModel) {
        h.time += 0.1;
        h.update_radar(0.1);
    }
    let taken = |h: &mut HudModel| {
        h.input[UNITS + U::TEAM] = 2.;
        h.input[UNITS + U::VACANT] = 0.;
    };
    let fade = 0.1 * 32. / 255.;
    let mut h = ours(1.);
    taken(&mut h);
    for _ in 0..3 {
        frame(&mut h);
        assert!(h.radar_icons.is_empty());
    }
    // It drives into the sensor and out again: found, then fading as any contact does.
    h.input[UNITS + U::X] = 5.;
    frame(&mut h);
    assert_eq!((h.radar[1].alpha, h.radar_icons[0].color), (1., RED));
    h.input[UNITS + U::X] = 20.;
    frame(&mut h);
    close(h.radar[1].alpha, 1. - fade);
    // Its last man out leaves it ours, and the next to board is unseen again.
    h.input[UNITS + U::TEAM] = 1.;
    h.input[UNITS + U::VACANT] = 1.;
    frame(&mut h);
    assert_eq!(h.radar[1].alpha, 1.);
    taken(&mut h);
    frame(&mut h);
    assert!(h.radar_icons.is_empty());
    // A sensor, few tickets left and Easy each show it in the frame it is taken.
    for rule in 0..3 {
        let mut h = ours(1.);
        taken(&mut h);
        match rule {
            0 => h.input[UNITS + U::X] = 5.,
            1 => h.input[TEAMS + 2 * T::WORDS + T::TICKETS] = 0.,
            _ => h.input[H::EASY] = 1.,
        }
        frame(&mut h);
        assert_eq!((h.radar[1].alpha, h.radar_icons[0].color), (1., RED), "rule {rule}");
    }
    // So does its new crew's shot, in that frame or later, which then fades.
    for wait in 0..2 {
        let mut h = ours(1.);
        taken(&mut h);
        for _ in 0..wait {
            frame(&mut h);
        }
        h.shot(1, 1., 0.2);
        frame(&mut h);
        close(h.radar[1].alpha, 1. - fade);
        assert!(h.radar_icons[0].color[1] > RED[1], "the flash whitens it");
        frame(&mut h);
        close(h.radar[1].alpha, 1. - 2. * fade);
    }
    // The flash of a shot its last crew fired does not.
    let mut h = ours(1.);
    h.shot(1, 1., 5.);
    frame(&mut h);
    taken(&mut h);
    frame(&mut h);
    assert!(h.radar_icons.is_empty());
    // It stays ours, but the player goes over to the enemy: what he saw as its
    // friend is gone, and few tickets, a sensor or a shot show it as any enemy's.
    let leaves = |h: &mut HudModel| {
        h.input[H::VIEWER_TEAM] = 2.;
        h.input[TEAMS + T::WORDS + T::RELATION] = -1.;
        h.input[TEAMS + 2 * T::WORDS + T::RELATION] = 1.;
    };
    for rule in 0..4 {
        let mut h = ours(1.);
        h.input[UNITS + U::VACANT] = 0.;
        h.shot(1, 1., 5.);
        frame(&mut h);
        leaves(&mut h);
        match rule {
            0 => {}
            1 => h.input[UNITS + U::X] = 5.,
            2 => h.input[TEAMS + T::WORDS + T::TICKETS] = 0.,
            _ => h.shot(1, 1., 0.2),
        }
        for frames in 0..2 {
            frame(&mut h);
            assert_eq!(h.radar_icons.len(), usize::from(rule != 0), "rule {rule}, {frames}");
        }
    }
    // A 2005 hull whose mission gives it to another team keeps its discovery,
    // and so does one whose viewer changes sides.
    for change in [&taken as &dyn Fn(&mut HudModel), &leaves] {
        let mut h = ours(0.);
        change(&mut h);
        frame(&mut h);
        close(h.radar[1].alpha, 1. - fade);
    }
}
#[test]
fn rendered_heading_does_not_change_sensor_discovery_and_poles_retain_yaw() {
    let mut h = model();
    unit(&mut h, 0, 0., 0., 1.);
    unit(&mut h, 1, 100., 0., 2.);
    h.input[H::HAS_VIEWER] = 1.;
    h.input[H::HAS_CONTROL] = 1.;
    h.input[H::VIEWER_TEAM] = 1.;
    h.input[H::VIEWER] = 1.;
    h.input[H::CONTROLLABLE] = 1.;
    h.input[UNITS + U::SCAN] = 10.;
    h.input[H::CONTROL_SCAN] = 10.;
    h.input[UNITS + U::WORDS + U::VISUAL_X] = 0.;
    h.update_radar(0.);
    assert_eq!(h.radar[2].alpha, 0.);
    let o = UNITS + U::WORDS;
    h.input[o + U::YAW] = 0.7;
    close(h.heading(o, 2), 0.7);
    h.input[o + U::FORWARD] = 1.;
    h.input[o + U::FORWARD_X] = 0.;
    h.input[o + U::FORWARD_Z] = 0.;
    close(h.heading(o, 2), 0.7);
    h.input[o + U::FORWARD_X] = 1.;
    close(h.heading(o, 2), PI / 2.);
    h.input[o + U::HAS_QUATERNION] = 1.;
    h.input[o + U::QUATERNION..o + U::QUATERNION + 4].copy_from_slice(&[0., 1., 0., 0.]);
    close(h.heading(o, 2), PI);
}
#[test]
fn flight_prompts_minimap_range_and_localized_kill_feed_are_native() {
    let mut h = model();
    for i in 0..7 {
        h.input[H::PROMPT_TEXTS + i] = (i + 1) as f64;
    }
    h.input[H::FLIGHT_PILOT] = 1.;
    h.input[H::FLIGHT_STATE] = 1.;
    assert_eq!(h.prompt_line(), 1.);
    h.input[H::FLIGHT_WARNING] = 1.;
    assert_eq!(h.prompt_line(), 3.);
    h.input[H::FLIGHT_PILOT] = 0.;
    assert_eq!(h.prompt_line(), 0.);
    // Feed both names as data; a Unicode name remains a UTF-16 glyph sequence.
    let template = h.add_text("%s KILLED %s", true);
    let killer = h.add_text("PILOT", true);
    let victim = h.add_text("DROID", true);
    h.input[H::KILL_TEMPLATES + 3] = template as f64;
    command(&mut h, 15., [3., killer as f64, victim as f64, 2.]);
    assert_eq!(String::from_utf16(&h.messages[0].line[..h.messages[0].len]).unwrap(), "PILOT KILLED DROID");
    let template = h.add_text("{victim} / {killer}", false);
    let killer = h.add_text("{victim}", false);
    let victim = h.add_text("Droid", false);
    h.input[H::KILL_TEMPLATES + 3] = template as f64;
    command(&mut h, 15., [3., killer as f64, victim as f64, 2.]);
    assert!(h.messages.iter().any(|line| String::from_utf16(&line.line[..line.len]).unwrap() == "Droid / {victim}"));
}
#[test]
fn switched_off_tooltips_hide_the_2004_hints_and_keep_every_flight_warning() {
    let mut h = model();
    for i in 0..7 {
        h.input[H::PROMPT_TEXTS + i] = (i + 1) as f64;
    }
    h.input[H::POST_CHANGE] = 1.;
    h.input[H::POST_CHANGE_TEXT] = 8.;
    assert!(h.tooltips, "on by default");
    for on in [true, false, true] {
        h.tooltips = on;
        let hint = |id: f64| if on { id } else { 0. };
        h.input[H::FLIGHT_PILOT] = 0.;
        assert_eq!(h.prompt_line(), hint(8.), "change unit");
        h.input[H::FLIGHT_PILOT] = 1.;
        h.input[H::FLIGHT_STATE] = 1.;
        assert_eq!(h.prompt_line(), hint(1.), "take off");
        h.input[H::FLIGHT_STATE] = 2.;
        h.input[H::FLIGHT_CAN_LAND] = 1.;
        assert_eq!(h.prompt_line(), hint(2.), "land");
        for warning in 1..=5 {
            h.input[H::FLIGHT_WARNING] = f64::from(warning);
            assert_eq!(h.prompt_line(), f64::from(warning + 2));
        }
        h.input[H::FLIGHT_WARNING] = 0.;
    }
    // A hint switched back on fades in anew.
    h.input[H::DT] = 0.25;
    h.update();
    h.update();
    assert_eq!((h.prompt, h.prompt_age), (2., 0.25));
    h.tooltips = false;
    h.update();
    h.tooltips = true;
    h.update();
    assert_eq!((h.prompt, h.prompt_age), (2., 0.));
}
#[test]
fn dropping_other_kills_clears_non_local_kills_immediately_and_keeps_own_and_notices() {
    let mut h = model();
    h.input[H::KILL_TEMPLATES + 3] = h.add_text("%s KILLED %s", true) as f64;
    let hero = h.add_text("VADER", true) as f64;
    let me = h.add_text("REX", true) as f64;
    let droid = h.add_text("DROID", true) as f64;
    let post = h.add_text("REPUBLIC CAPTURED THE SPIRE", true) as f64;

    h.event(C::MESSAGE, post, 1., 0., 0.);
    h.event(C::KILL, 3., hero, droid, 2.);
    h.mark_other_kill();
    h.event(C::KILL, 3., me, droid, 1.);
    h.event(C::KILL, 3., hero, droid, 2.);
    h.mark_other_kill();
    assert_eq!(h.message_count, 4);

    h.drop_other_kills();
    assert_eq!(h.message_count, 2);
    assert_eq!(h.messages[0].text, post as usize);
    assert_eq!(String::from_utf16(&h.messages[1].line[..h.messages[1].len]).unwrap(), "REX KILLED DROID");
}
#[test]
fn visor_messages_wrap_long_names_without_scaling_or_tinting_desktop_text() {
    let mut h = model();
    h.fonts[0].height = 20.;
    for c in [65, 66] {
        h.fonts[0].glyphs.insert(c, Glyph { page: 401, advance: 9., bounds: [0., 0., 9., 15.], uv: UV });
    }
    let name = h.add_text("AAAAAAAAAAAAAAAAAAAAAAAAAABB", false) as usize;
    h.messages[0] = Message { text: name, color: [0.8, 0.1, 0.1, 1.], age: 9.75, ..Message::default() };
    h.message_count = 1;
    let draw = |h: &mut HudModel, tracked| {
        h.batch.begin();
        h.batch.track_anchors = tracked;
        h.instrument(Instrument::Messages, HudModel::messages);
    };
    draw(&mut h, false);
    assert_eq!(h.batch.count, 28);
    assert_eq!(h.batch.tint[..4], [0.8, 0.1, 0.1, 0.5]);
    let flat = h.batch.position[..28 * 12].to_vec();
    draw(&mut h, true);
    assert_eq!(h.batch.draws[0].texture, SOLID);
    assert_eq!(h.batch.anchors, [(0..29, Anchor::Instrument(Instrument::Messages, [1024., 768.]))]);
    assert_eq!(h.batch.tint[3], 0.39);
    assert_eq!(h.batch.tint[16], 1.);
    assert!(h.batch.tint[17] > 0.6);
    assert_eq!(h.batch.tint[19], 0.5);
    assert_eq!(h.batch.position[12], h.batch.position[26 * 12]);
    assert_eq!(h.batch.position[13] - h.batch.position[26 * 12 + 1], 20.);
    draw(&mut h, false);
    assert_eq!(h.batch.position[..28 * 12], flat);
    h.messages[0].age = 10.;
    draw(&mut h, true);
    assert_eq!(h.batch.count, 0);
    assert!(h.batch.anchors.is_empty());
}

#[test]
fn headset_prompt_backs_only_visible_glyphs_and_keeps_the_fade_and_anchor() {
    let mut h = model();
    h.fonts[1].glyphs.insert(65, Glyph { page: 301, advance: 8., bounds: [0., 0., 8., 14.], uv: UV });
    let id = f64::from(h.add_text("AA", false));
    h.input[H::POST_CHANGE] = 1.;
    h.input[H::POST_CHANGE_TEXT] = id;
    h.prompt = id;
    h.prompt_age = 0.25;
    let publish = |h: &mut HudModel| {
        h.batch.begin();
        h.instrument(Instrument::Prompt, HudModel::flight_prompt);
    };
    publish(&mut h);
    assert_eq!(h.batch.count, 2);
    let text = h.batch.position[..24].to_vec();
    let tint = h.batch.tint[..32].to_vec();
    assert_eq!(tint[3], 0.4);
    h.in_cockpit = true;
    publish(&mut h);
    let raised = h.batch.position[1] - text[1];
    h.in_cockpit = false;
    assert!((raised - 0.245 * 768.).abs() < 1., "above a cockpit's instruments: {raised}");
    h.batch.track_anchors = true;
    publish(&mut h);
    assert_eq!(h.batch.draws.len(), 2);
    assert_eq!(h.batch.draws[0].texture, SOLID);
    assert_eq!(h.batch.anchors, [(0..5, Anchor::Instrument(Instrument::Prompt, [1024., 768.]))]);
    assert_eq!(h.batch.position[36..60], text);
    assert_eq!(h.batch.tint[48..80], tint);
    assert_eq!(h.batch.tint[3], 0.37);
    assert!(h.batch.position[0] < text[0] && h.batch.position[6] > text[18]);
    h.prompt_age = 0.;
    publish(&mut h);
    assert_eq!(h.batch.count, 2);
    h.input[H::POST_CHANGE] = 0.;
    publish(&mut h);
    assert_eq!(h.batch.count, 0);
    assert!(h.batch.anchors.is_empty());
}

#[test]
fn frame_draw_order_covers_death_layer_overlay_and_weapon_channel_deduplication() {
    let mut h = model();
    h.input[H::BATTLE] = 1.;
    h.input[H::OWN] = 120.;
    h.input[H::OWN_START] = 150.;
    h.input[H::FOE] = 100.;
    h.input[H::FOE_START] = 150.;
    h.input[H::RETICLE] = 1.;
    h.input[H::RETICLE_X] = 0.5;
    h.input[H::RETICLE_Y] = 0.4;
    for ch in 2..4 {
        let o = WEAPONS + ch * W::WORDS;
        h.input[o + W::ID] = 1.;
        h.input[o + W::RETICLE] = 20.;
    }
    h.build(0);
    assert_eq!(h.batch.count, 4, "team panel, two bars, shared reticle once");
    assert_eq!(h.batch.draws[0].texture, HUD2);
    assert_eq!(h.batch.draws[1].texture, 20);
    h.input[H::DEAD] = 1.;
    h.build(0);
    assert_eq!(h.batch.count, 3);
    h.input[H::LAYER] = 1.;
    h.input[H::HIDE_TEAMS] = 1.;
    h.build(0);
    assert_eq!(h.batch.count, 0);
    h.input[H::HIDE_TEAMS] = 0.;
    h.input[H::COVERED] = 1.;
    h.build(0);
    assert_eq!(h.batch.count, 0);
}

#[test]
fn objective_capture_and_map_blinks_consume_raw_post_counts() {
    let mut h = model();
    h.input[H::POSTS] = 1.; h.input[H::CAPTURE_POST] = 0.; h.input[H::PLAYER_TEAM] = 1.;
    h.input[POSTS + P::TEAM] = 2.; h.input[POSTS + P::RELATION] = 2.; h.input[POSTS + P::NEUTRALIZE] = 0.4;
    h.batch.begin(); h.capture();
    assert_eq!(h.batch.count, 2);
    assert_eq!(&h.batch.tint[..4], &GRAY.map(|v| v as f32));
    assert_eq!(&h.batch.tint[16..20], &RED.map(|v| v as f32));
    // A neutral contested post fills from the capturing team's colour. The
    // other positive count supplies the top colour only on its half-second.
    h.input[POSTS + P::TEAM] = 0.; h.input[POSTS + P::PROGRESS] = 0.25;
    h.input[POSTS + P::TOWARD] = 2.; h.input[POSTS + P::TOWARD_RELATION] = 2.; h.input[POSTS + P::CONTESTED] = 1.;
    h.input[POSTS + P::COUNTS] = POST_COUNTS as f64; h.input[POSTS + P::COUNTS_LENGTH] = 1.;
    h.input[POST_COUNTS + PC::TEAM] = 1.; h.input[POST_COUNTS + PC::COUNT] = 1.; h.input[POST_COUNTS + PC::RELATION] = 1.;
    h.time = 0.75; h.batch.begin(); h.capture();
    assert_eq!(&h.batch.tint[..4], &GREEN.map(|v| v as f32));
    assert_eq!(&h.batch.tint[16..20], &RED.map(|v| v as f32));
    h.time = 1.; h.batch.begin(); h.capture(); assert_eq!(&h.batch.tint[..4], &GRAY.map(|v| v as f32));
}

#[test]
fn charge_heat_and_acquisition_keep_panel_priority_and_authored_uv_slices() {
    let mut h = model(); h.weapon_fader.alpha = 1.; h.input[H::ARSENAL] = 1.;
    h.input[WEAPONS + W::ID] = 1.; h.input[WEAPONS + W::BOTTOMLESS] = 1.;
    h.input[WEAPONS + W::CHARGING] = 1.; h.input[WEAPONS + W::HELD] = 1.; h.input[WEAPONS + W::MAX_PRESSED] = 2.;
    h.input[WEAPONS + W::HEAT_PER_SHOT] = 0.25;
    h.batch.begin(); h.weapons();
    assert_eq!(h.batch.count, 2); assert_eq!(h.batch.uv[14], 0.5);
    assert_eq!(&h.batch.tint[16..20], &GREEN.map(|v| v as f32));
    // Releasing a held charge restores heat presentation without a new panel.
    h.input[WEAPONS + W::CHARGING] = 0.; h.input[WEAPONS + W::HEAT] = 0.75; h.input[WEAPONS + W::OVERHEATED] = 1.;
    h.batch.begin(); h.weapons(); assert_eq!(h.batch.uv[14], 0.6640625);
    assert_eq!(&h.batch.tint[16..20], &RED.map(|v| v as f32));
    h.input[WEAPONS + W::LOCK] = 1.; h.input[WEAPONS + W::LOCK_TARGET] = 2.;
    h.input[WEAPONS + W::LOCK_ELAPSED] = 0.5; h.input[WEAPONS + W::LOCK_TIME] = 2.;
    h.batch.begin(); h.weapons(); assert_eq!(h.batch.uv[14], 0.6640625);
    assert_eq!(&h.batch.tint[16..20], &GREEN.map(|v| v as f32));
}

#[test]
fn cursor_has_eight_aim_ticks_four_diamond_edges_and_seat_only_spread_fallback() {
    let mut h = model(); h.input[H::RETICLE] = 1.; h.input[H::RETICLE_X] = 0.5; h.input[H::RETICLE_Y] = 0.6;
    let w = WEAPONS + 2 * W::WORDS; h.input[w + W::ID] = 1.; h.input[w + W::RETICLE] = 20.; h.input[w + W::LOCK_OFF_ANGLE] = 8.;
    h.assets[20].width = 64.; h.assets[20].height = 64.;
    h.batch.begin(); h.reticle(); assert_eq!(h.batch.count, 9);
    assert_eq!(h.batch.position[0], -32.); assert_eq!(h.batch.position[6], 32.);
    h.input[H::MARKER] = 1.; h.input[H::MARKER_X] = 0.7; h.input[H::MARKER_Y] = 0.4; h.input[H::MARKER_PROGRESS] = 0.5;
    h.lock_diamond(); assert_eq!(h.batch.count, 13); assert_eq!(h.batch.tint[9 * 16 + 3], (75. / 255.) as f32);
    h.input[w + W::LOCK_OFF_ANGLE] = 0.; h.batch.begin(); h.reticle(); h.lock_diamond(); assert_eq!(h.batch.count, 1);
    // No-art reticles are four spread ticks for an occupied vehicle only.
    h.input[w + W::RETICLE] = 0.; h.input[H::VEHICLE] = 1.; h.batch.begin(); h.reticle(); assert_eq!(h.batch.count, 4);
    h.input[w + W::LOCK_OFF_ANGLE] = 10.;
    h.batch.begin(); h.reticle(); h.lock_diamond(); assert_eq!(h.batch.count, 4 + 8 + 4);
    h.input[H::VEHICLE] = 0.; h.batch.begin(); h.reticle(); assert_eq!(h.batch.count, 0);
    h.input[w + W::RETICLE] = 20.; h.input[w + W::LOCK_OFF_ANGLE] = 8.; h.input[H::ASPECT] = 16. / 9.; h.input[H::FOV] = 65.;
    h.batch.begin(); h.reticle(); let wide = h.batch.position[12];
    h.input[H::FOV] = 35.; h.batch.begin(); h.reticle(); assert!(h.batch.position[12] > wide);
}

#[test]
fn stalled_publication_and_event_bursts_preserve_final_state_and_feed_order() {
    let mut h = model();
    let one = h.add_text("ONE", false);
    let two = h.add_text("TWO", false);
    let template = h.add_text("%S KILLED %S", false);
    h.input[H::KILL_TEMPLATES + 3] = template as f64;
    // A long load can run arbitrary setter/event counts without an update or
    // build. Messages still evict exactly the oldest of the five visible lines.
    for i in 0..100_000 {
        let o = STATES + C::SECOND as usize * S::WORDS;
        h.input[o] = HEALTH as f64;
        h.input[o + 1] = (i % 100) as f64 / 100.;
        h.input[H::STATES] = (1 << C::SECOND) as f64;
        h.event(C::MESSAGE, one as f64, 1., 0., 0.);
        h.event(C::KILL, 3., one as f64, two as f64, 2.);
        h.event(C::HIT, 2., 0., 0., 0.);
        h.event(C::DAMAGE, 1., 0., 0., 0.);
        h.event(C::SHOT, 1., 1., 0.1, 0.);
        h.event(C::TOGGLE_MAP, 0., 0., 0., 0.);
    }
    assert_eq!(h.time, 0.);
    assert_eq!(h.message_count, 5);
    assert_eq!(h.messages[0].len, 14);
    assert_eq!(h.messages[1].text, one as usize);
    assert_eq!(h.messages[4].color, relation(2.));
    assert_eq!(h.hit[0], 50_000.);
    assert_eq!(h.damage[0], 1.);
    assert!(!h.expanded);
    assert!(h.second_woke.is_nan());
    h.commands();
    assert_eq!(h.second_woke, 0.99);
    assert_eq!(h.input[H::STATES], 0.);
    // Repeated updates without a build must continue clocks normally.
    h.input[H::DT] = 1. / 60.;
    for _ in 0..600 { h.update(); }
    h.build(0);
    assert!((h.time - 10.).abs() < 1e-10);
}

#[test]
fn oversized_source_counts_clip_and_reused_radar_leases_forget_prior_owners() {
    let mut h = model();
    for i in 0..MAX_UNITS { unit(&mut h, i, 1., 0., 1.); }
    h.input[TEAMS + T::WORDS + T::RELATION] = 1.;
    h.input[H::UNITS] = (MAX_UNITS * 20) as f64;
    h.input[H::POSTS] = (MAX_POSTS * 20) as f64;
    h.input[H::CAPTURE_POST] = (MAX_POSTS * 10) as f64;
    h.update_radar(0.);
    assert_eq!(h.radar_icons.len(), 450);
    h.build(0);
    assert!(h.batch.count <= QUADS);
    h.shot(1, 1., 1.);
    assert_eq!(h.radar[1].alpha, 1.);
    h.shot(1, 2., 0.1);
    assert_eq!(h.radar[1].generation, 2.);
    assert_eq!(h.radar[1].shots.iter().filter(|s| s.0 > 0.).count(), 1);
    assert_eq!(h.radar[1].shots[0].1, 0.1);
    h.shot(usize::MAX, 1., 1.);
}

#[test]
fn on_foot_only_the_primary_reticle_draws_and_takes_the_target_colour() {
    let mut h = model();
    h.input[H::RETICLE] = 1.;
    h.input[H::RETICLE_X] = 0.5;
    h.input[H::RETICLE_Y] = 0.4;
    h.input[H::TARGET_RELATION] = 1.;
    h.input[H::SECOND_RELATION] = 4.;
    for (ch, texture) in [(2, 20.), (3, 21.)] {
        let o = WEAPONS + ch * W::WORDS;
        h.input[o + W::ID] = ch as f64;
        h.input[o + W::RETICLE] = texture;
    }
    h.batch.begin();
    h.reticle();
    assert_eq!(h.batch.count, 1, "a soldier's secondary weapon adds no second reticle");
    assert_eq!(h.batch.draws[0].texture, 20);
    assert_eq!(h.batch.tint[..3], [GREEN[0] as f32, GREEN[1] as f32, GREEN[2] as f32]);
    h.input[H::VEHICLE] = 1.;
    h.batch.begin();
    h.reticle();
    assert_eq!(h.batch.count, 2, "a vehicle seat shows both channels' reticles");
    assert_eq!(h.batch.tint[16..19], [RETICLE[0] as f32, RETICLE[1] as f32, RETICLE[2] as f32]);
}
#[test]
fn a_spectator_notice_appends_to_the_camera_or_map_without_drawing_player_panels() {
    let mut h = model();
    h.fonts[0].glyphs.insert(b'6' as u16, Glyph { page: 1, advance: 8., bounds: [0., 0., 7., 12.], uv: [0., 0., 1., 1.] });
    let _ = write!(h.stats_line, "66");
    for map in [false, true] {
        if map { h.spectator_map(); } else { h.batch.begin(); }
        let before = h.batch.count;
        h.spectator_notice();
        assert_eq!(h.batch.count, before + 4);
    }
}

#[test]
fn the_stats_line_draws_with_the_hud_and_not_under_a_covering_overlay() {
    let mut h = model();
    h.fonts[0].glyphs.insert(b'6' as u16, Glyph { page: 1, advance: 8., bounds: [0., 0., 7., 12.], uv: [0., 0., 1., 1.] });
    h.build(0);
    let without = h.batch.count;
    let _ = write!(h.stats_line, "66");
    h.build(0);
    // Two glyphs, each with its shadow.
    assert_eq!(h.batch.count, without + 4);
    h.input[H::COVERED] = 1.;
    h.build(0);
    assert_eq!(h.batch.count, 0);
}
#[test]
fn the_stats_line_is_small_centred_at_the_bottom_and_not_over_a_layer() {
    let mut h = model();
    h.fonts[0].height = 14.;
    h.fonts[0].glyphs.insert(b'6' as u16, Glyph { page: 1, advance: 8., bounds: [0., 0., 8., 14.], uv: [0., 0., 1., 1.] });
    let _ = write!(h.stats_line, "6");
    h.build(0);
    assert_eq!(h.batch.count, 2);
    h.input[H::LAYER] = 1.;
    h.build(0);
    assert_eq!(h.batch.count, 0);
}
#[test]
fn expanded_map_keeps_classic_size_on_4_3_and_fits_widescreen() {
    for (height, expected) in [(768., 600.), (640., 500.), (576., 450.)] {
        let mut h = model();
        h.input[H::HEIGHT] = height;
        h.input[H::MAP] = 1.;
        h.input[H::PLAYER] = 1.;
        h.input[H::MAP_IMAGE] = 1.;
        h.input[H::MAP_HALF] = 100.;
        h.event(C::TOGGLE_MAP, 0., 0., 0., 0.);
        h.build(0);
        assert!(
            (h.input[MAP_DRAW + M::SIZE] - expected).abs() < 1e-6,
            "height {height}: got {}",
            h.input[MAP_DRAW + M::SIZE]
        );
    }
}
#[test]
fn the_end_of_battle_is_the_pictures_half_at_the_middle_and_words_without_it() {
    let mut h = model();
    for (relation, uv, colour) in [(1., [0., 0., 1., 0.5], END_VICTORY), (2., [0., 0.5, 1., 1.], END_DEFEAT)] {
        h.event(C::BANNER, 0., 0., 0., 0.);
        h.event(C::BANNER, 1., relation, 40., 0.);
        h.build(1);
        assert_eq!(h.batch.count, 1);
        assert_eq!(&h.batch.uv[..8], &[uv[0], uv[1], uv[0], uv[3], uv[2], uv[1], uv[2], uv[3]].map(|v: f64| v as f32));
        assert_eq!(&h.batch.tint[..4], &colour.map(|v| v as f32));
        // 256 by 64 about the middle of the plane.
        let xs: Vec<f32> = h.batch.position.chunks(3).take(4).map(|p| p[0]).collect();
        let ys: Vec<f32> = h.batch.position.chunks(3).take(4).map(|p| p[1]).collect();
        assert_eq!((xs[0], xs[2]), (-128., 128.));
        assert_eq!((ys[0], ys[1]), (32., -32.));
    }
    // No picture in the content: the words, as before (one glyph here).
    h.fonts[3].height = 14.;
    h.fonts[3].glyphs.insert(b'V' as u16, Glyph { page: 1, advance: 8., bounds: [0., 0., 8., 14.], uv: [0., 0., 1., 1.] });
    let id = h.add_text("V", false);
    h.event(C::BANNER, f64::from(id), 1., 0., 0.);
    h.build(1);
    assert!(h.batch.count >= 1);
    assert_ne!(&h.batch.uv[..8], &[0., 0., 0., 0.5, 1., 0., 1., 0.5]);
}
#[test]
fn spawn_protection_countdown_sits_left_of_health_bar_in_yellow_leaving_health_bar_unchanged() {
    let setup = |left: f64| {
        let mut h = model();
        h.input[H::ARSENAL] = 1.;
        h.input[H::HEALTH] = 1.;
        h.input[H::SPAWN_PROTECTION] = left;
        h.event(C::WAKE, 0., 0., 0., 0.);
        h.input[H::DT] = 0.1;
        h.update();
        for d in b'0'..=b'9' {
            h.fonts[2].glyphs.insert(
                d as u16,
                Glyph { page: 1, advance: 10., bounds: [0., 0., 10., 18.], uv: [0., 0., 1., 1.] },
            );
        }
        h.build(0);
        h
    };
    let bare = setup(0.);
    let protected = setup(10.);
    // Health bar quads are bit-for-bit identical whether spawn protection is active or not.
    let base_quads = bare.batch.count;
    assert!(base_quads > 0);
    assert_eq!(protected.batch.count, base_quads + 2, "two digits for 10");
    assert_eq!(&bare.batch.position[..base_quads * 12], &protected.batch.position[..base_quads * 12]);
    assert_eq!(&bare.batch.tint[..base_quads * 16], &protected.batch.tint[..base_quads * 16]);
    assert_eq!(&bare.batch.uv[..base_quads * 8], &protected.batch.uv[..base_quads * 8]);

    // Countdown glyphs sit in the top-right quadrant just left of the health bar and are yellow.
    let health_min_x = bare.batch.position[..base_quads * 12]
        .chunks(3)
        .map(|p| p[0])
        .fold(f32::INFINITY, f32::min);
    let digit_positions = &protected.batch.position[base_quads * 12..protected.batch.count * 12];
    let digit_max_x = digit_positions.chunks(3).map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
    let digit_min_x = digit_positions.chunks(3).map(|p| p[0]).fold(f32::INFINITY, f32::min);
    let digit_min_y = digit_positions.chunks(3).map(|p| p[1]).fold(f32::INFINITY, f32::min);
    assert!(digit_min_x > 0., "countdown sits in the right half of the HUD: {digit_min_x}");
    assert!(digit_max_x < health_min_x, "countdown sits left of the health bar: {digit_max_x} vs {health_min_x}");
    assert!(digit_min_y > 0., "countdown sits in the top half of the HUD: {digit_min_y}");
    let tint = &protected.batch.tint[base_quads * 16..base_quads * 16 + 4];
    let expected = alpha(YELLOW, 204. / 255.).map(|v| v as f32);
    for (got, want) in tint.iter().zip(expected.iter()) {
        assert!((got - want).abs() < 1e-6, "countdown tint {tint:?} vs {expected:?}");
    }
}

#[test]
fn team_digits_gain_contrast_on_the_visor_without_tinting_the_ticket_bars() {
    let mut h = model();
    h.input[H::BATTLE] = 1.;
    h.input[H::OWN] = 7.;
    h.input[H::FOE] = 7.;
    h.fonts[0].glyphs.insert(55, Glyph { page: 405, advance: 8., bounds: [0., 0., 7., 12.], uv: UV });
    let render = |h: &mut HudModel, tracked| {
        h.batch.begin();
        h.batch.track_anchors = tracked;
        h.teams();
        assert_eq!(h.batch.count, 5);
        let mut quads = [[0f32; 4]; 5];
        for (i, rgba) in quads.iter_mut().enumerate() {
            rgba.copy_from_slice(&h.batch.tint[i * 16..][..4]);
        }
        quads
    };
    let flat = render(&mut h, false);
    let visor = render(&mut h, true);
    for index in [0, 1, 3] {
        assert_eq!(flat[index], visor[index]);
    }
    for (index, channel) in [(2, 1), (4, 0)] {
        assert_eq!(flat[index][3], 0.8);
        assert_eq!(visor[index][3], 0.96);
        assert_eq!(visor[index][channel], 1.);
        assert!(visor[index][2] > flat[index][2]);
    }
    assert_eq!(h.batch.score_ink(WHITE), WHITE);
    assert_eq!(h.batch.score_ink([0.; 4]), [0.; 4]);
    assert_eq!(render(&mut h, false), flat);
}

#[test]
fn idle_gauges_retain_contrast_only_on_the_visor_without_changing_the_fade() {
    let mut h = model();
    h.input[H::ARSENAL] = 1.;
    h.input[H::HEALTH] = 1.;
    h.input[WEAPONS + W::ID] = 5.;
    h.input[WEAPONS + W::ICON] = 3.;
    for (a, expected) in [(0., 0.), (0.4, 0.64), (0.8, 0.96), (1., 1.)] {
        h.health_fader.alpha = a;
        h.weapon_fader.alpha = a;
        h.batch.track_anchors = true;
        h.build(0);
        let offsets = [Instrument::Health, Instrument::Equipment].map(|role| {
            h.batch.anchors.iter().find_map(|(quads, anchor)| {
                matches!(anchor, Anchor::Instrument(r, _) if *r == role).then_some(16 * quads.start + 3)
            }).unwrap()
        });
        for i in offsets {
            assert!((h.batch.tint[i] - expected).abs() < 1e-6, "{a} {:?}", h.batch.tint[i]);
        }
        h.batch.track_anchors = false;
        h.build(0);
        for i in offsets {
            assert!((h.batch.tint[i] - a as f32).abs() < 1e-6);
        }
        assert_eq!((h.health_fader.alpha, h.weapon_fader.alpha), (a, a));
    }
}

#[test]
fn tracking_instruments_keeps_the_classic_batch_and_excludes_the_tactical_map() {
    let build = |tracked, expanded| {
        let mut h = model();
        h.batch.track_anchors = tracked;
        h.input[H::ARSENAL] = 1.;
        h.input[H::HEALTH] = 1.;
        h.input[H::MAP] = 1.;
        h.input[H::PLAYER] = 1.;
        h.input[H::MAP_IMAGE] = 1.;
        h.input[H::MAP_HALF] = 100.;
        h.input[WEAPONS + W::ID] = 5.;
        h.input[WEAPONS + W::ICON] = 3.;
        if expanded {
            h.event(C::TOGGLE_MAP, 0., 0., 0., 0.);
        }
        h.build(0);
        h.batch
    };
    let standard = build(false, false);
    let tracked = build(true, false);
    assert!(standard.anchors.is_empty());
    assert_eq!(standard.draws, tracked.draws);
    assert_eq!(standard.position, tracked.position);
    assert_eq!(standard.uv, tracked.uv);
    assert_eq!(standard.mask_uv, tracked.mask_uv);
    assert_eq!(standard.tint, tracked.tint);
    let marked = |batch: &Batch, role| batch.anchors.iter()
        .any(|(_, a)| *a == Anchor::Instrument(role, [1024., 768.]));
    for role in [Instrument::Radar, Instrument::Health, Instrument::Equipment] {
        assert!(marked(&tracked, role), "{role:?}");
    }
    assert!(tracked.anchors.windows(2).all(|a| a[0].0.end <= a[1].0.start));
    let expanded = build(true, true);
    assert!(!marked(&expanded, Instrument::Radar));
    assert!(marked(&expanded, Instrument::TacticalMap));
}

#[test]
fn visor_radar_keeps_pins_and_flashes_and_the_full_map_keeps_names() {
    let mut h = model();
    h.fonts[0].height = 14.;
    h.fonts[0].glyphs.insert(
        b'X' as u16,
        Glyph { page: 301, advance: 8., bounds: [0., 0., 8., 14.], uv: [0., 0., 1., 1.] },
    );
    let name = h.add_text("X", false);
    h.input[H::MAP] = 1.;
    h.input[H::PLAYER] = 1.;
    h.input[H::MAP_IMAGE] = 1.;
    h.input[H::MAP_HALF] = 500.;
    h.input[H::MAP_SCALE] = 1.;
    h.input[H::POSTS] = 2.;
    for i in 0..2 {
        let o = POSTS + i * P::WORDS;
        h.input[o + P::MAPPED] = 1.;
        h.input[o + P::ACTIVE] = 1.;
        h.input[o + P::X] = 200. + 100. * i as f64;
        h.input[o + P::LABEL] = f64::from(name);
    }
    h.input[POSTS + P::PROGRESS] = 0.5;
    h.input[POSTS + P::TOWARD] = 1.;
    h.input[POSTS + P::TOWARD_RELATION] = 1.;
    let count = |h: &HudModel, texture| {
        h.batch.draws.iter().filter(|d| d.texture == texture).map(|d| d.count / 6).sum::<usize>()
    };
    h.build(0);
    assert_eq!(count(&h, 301), 2);
    h.batch.track_anchors = true;
    h.build(0);
    assert_eq!(count(&h, 301), 0);
    assert_eq!(count(&h, FLAG), 2);
    h.time = 0.3;
    h.build(0);
    assert_eq!(count(&h, FLAG), 3);
    h.event(C::TOGGLE_MAP, 0., 0., 0., 0.);
    for height in [768., 576., 320.] {
        h.input[H::HEIGHT] = height;
        h.build(0);
        assert_eq!(count(&h, 301), 4);
        assert_eq!(h.input[MAP_DRAW + M::SIZE], 450.);
    }
}

#[test]
fn classic_player_tags_keep_other_scripts_and_their_marks() {
    let mut h = model();
    h.fonts[1].glyphs.insert(b'?' as u16, Glyph {
        page: 301, advance: 9., bounds: [0., 0., 8., 15.], uv: UV,
    });
    h.fonts[1].complete(302, 600, 1.);
    let tag = NameTag { name: "戦한ที่Ж", at: [0.5, 0.4], friendly: true, pinned: false, alpha: 1. };
    h.build_with_names(0, &[tag]);
    let quads = |page| h.batch.draws.iter().filter(|d| d.texture == page).map(|d| d.count / 6).sum::<usize>();
    assert_eq!(quads(302), 8, "four clusters and their shadows");
    assert_eq!(quads(301), 0, "no replacement characters");
}

#[test]
fn player_tags_use_the_classic_font_and_stop_with_the_combat_hud() {
    let mut h = model();
    h.batch.track_anchors = true;
    h.fonts[1].glyphs.insert(b'Q' as u16, Glyph {
        page: 301, advance: 9., bounds: [0., -1., 8., 26.], uv: UV,
    });
    let tag = NameTag { name: "Q", at: [0.5, 0.4], friendly: true, pinned: false, alpha: 1. };
    let labels = |h: &HudModel| h.batch.anchors.iter()
        .filter_map(|(range, a)| matches!(a, Anchor::Name(_, _)).then_some(range.len()))
        .collect::<Vec<_>>();
    h.build_with_names(0, &[tag, tag]);
    assert_eq!(labels(&h), [9], "one chevron, shaded glyph and shadows");
    assert_eq!(h.batch.draws.iter().find(|d| d.texture == 301).unwrap().count, 12);
    assert_eq!(h.batch.tint[8 * 16..8 * 16 + 4], tag.ink(GREEN).map(|v| v as f32));
    // In clip space +Y is up. The shadow of a deep descender still
    // clears both arms of the chevron in the first four quads.
    let highest_tip = h.batch.position[..4 * 12].as_chunks::<3>().0.iter()
        .map(|v| v[1]).fold(f32::NEG_INFINITY, f32::max);
    let lowest_ink = h.batch.position[7 * 12..9 * 12].as_chunks::<3>().0.iter()
        .map(|v| v[1]).fold(f32::INFINITY, f32::min);
    assert!(lowest_ink > highest_tip);
    h.build_with_names(0, &[NameTag { pinned: true, ..tag }]);
    assert_eq!(labels(&h), [16]);
    h.build_with_names(0, &[NameTag { friendly: false, alpha: 0.4, ..tag }]);
    assert_eq!(labels(&h), [7]);
    assert!((h.batch.tint[6 * 16 + 3] - 0.64).abs() < 1e-6);
    h.build(0);
    assert!(labels(&h).is_empty(), "no retained identity");
    for input in [H::DEAD, H::LAYER, H::COVERED] {
        h.input[input] = 1.;
        h.build_with_names(0, &[tag]);
        assert!(labels(&h).is_empty());
        h.input[input] = 0.;
    }
    h.event(C::TOGGLE_MAP, 0., 0., 0., 0.);
    h.build_with_names(0, &[tag]);
    assert!(labels(&h).is_empty());
}

#[test]
fn the_squad_menu_follows_the_seat_and_the_language() {
    let mut h = model();
    for c in 33..127 {
        h.fonts[0].glyphs.insert(c, Glyph { page: 301, advance: 6., bounds: [0., 2., 5., 14.], uv: UV });
    }
    // Each letter's opacity, in the order drawn.
    let letters = |h: &mut HudModel, line: f64, menu: f64| {
        h.event(C::SQUAD, line, menu, 0., 0.);
        h.build(0);
        h.batch.draws.iter().filter(|d| d.texture == 301)
            .flat_map(|d| (d.first / 6..(d.first + d.count) / 6).map(|quad| h.batch.tint[quad * 16 + 3])).collect::<Vec<f32>>()
    };
    let lit = |lines: &[&str], line: usize| lines.iter().enumerate()
        .flat_map(|(i, text)| text.chars().filter(|c| *c != ' ').map(move |_| if i == line { 1. } else { 0.5 })).collect::<Vec<f32>>();
    assert_eq!(letters(&mut h, 2., 0.), lit(&["MOVE OUT", "HOLD POSITION", "FOLLOW ME", "AT EASE"], 2));
    assert_eq!(letters(&mut h, 2., 1.), lit(&["", "", "PILE IN", "EVERYONE OUT"], 2));
    assert_eq!(letters(&mut h, 3., 2.), lit(&["ALL CLEAR", "HOLD HER STEADY", "HOP IN", "BAIL OUT"], 3));
    h.squad_texts[1][2] = h.add_text("MONTEZ TOUS", true) as usize;
    assert_eq!(letters(&mut h, 3., 1.), lit(&["", "", "MONTEZ TOUS", "EVERYONE OUT"], 3));
}

#[test]
fn battlefront_ii_selection_map_draws_allies_and_friendly_posts_in_blue() {
    let setup = |friendly_blue: bool, viewer: f64| {
        let mut h = model();
        h.friendly_blue = friendly_blue;
        h.input[H::MAP] = 1.;
        h.input[H::MAP_HALF] = 100.;
        h.input[H::MAP_SCALE] = 2.5;
        h.input[H::MAP_IMAGE] = 40.;
        h.input[H::VIEWER_TEAM] = viewer;
        h.input[H::HAS_VIEWER] = 1.;
        h.input[H::HAS_CONTROL] = 1.;
        h.input[H::CONTROL_SCAN] = 100.;
        // Team 1 and Team 2 are enemies; Team 3 are locals (yellow).
        let (r1, r2) = if viewer == 1. { (1., -1.) } else { (-1., 1.) };
        h.input[TEAMS + T::WORDS + T::RELATION] = r1;
        h.input[TEAMS + 2 * T::WORDS + T::RELATION] = r2;
        h.input[TEAMS + 3 * T::WORDS + T::LOCALS] = 1.;
        h.input[TEAMS + 3 * T::WORDS + T::RELATION] = 0.;
        // Units: team 1, team 2, team 3 (local).
        for (slot, team) in [(0, 1.), (1, 2.), (2, 3.)] {
            let x = (slot as f64 + 1.) * 10.;
            unit(&mut h, slot, x, 0., team);
            let o = UNITS + slot * U::WORDS;
            h.input[o + U::HAS_MAP_TEXTURE] = 1.;
            h.input[o + U::TEXTURE] = 50. + slot as f64;
        }
        h.input[H::UNITS] = 3.;
        // Posts: friendly, enemy, neutral.
        let (p1_rel, p2_rel) = if viewer == 1. { (1., 2.) } else { (2., 1.) };
        for (idx, (team, rel)) in [(1., p1_rel), (2., p2_rel), (0., 0.)].into_iter().enumerate() {
            let o = POSTS + idx * P::WORDS;
            h.input[o + P::MAPPED] = 1.;
            h.input[o + P::ACTIVE] = 1.;
            h.input[o + P::TEAM] = team;
            h.input[o + P::RELATION] = rel;
            h.input[o + P::X] = -20. + idx as f64 * 20.;
        }
        h.input[H::POSTS] = 3.;
        // Selected post ring.
        h.input[MAP_DRAW + M::RINGS] = 1.;
        h.input[RINGS + R::SIZE] = 15.;
        h.input[RINGS + R::ALPHA] = 1.;
        h.input[H::LAYER] = 1.;
        h.input[H::SPAWN_MAP] = 1.;
        h.update_radar(0.);
        h.build(0);
        h
    };
    let quad_tint = |h: &HudModel, tex: u32| {
        h.batch.draws.iter().find(|d| d.texture == tex).map(|d| {
            let q = d.first / 6;
            [h.batch.tint[q * 16], h.batch.tint[q * 16 + 1], h.batch.tint[q * 16 + 2], h.batch.tint[q * 16 + 3]]
        })
    };
    let as_f32 = |c: Color| c.map(|v| v as f32);
    for (friendly_blue, friendly) in [(false, GREEN), (true, BLUE)] {
        for viewer in [1., 2.] {
            let mut h = setup(friendly_blue, viewer);
            let (ally_tex, foe_tex) = if viewer == 1. { (50, 51) } else { (51, 50) };
            for mode in [0u32, 2u32] {
                if mode == 2 {
                    h.input[MAP_DRAW + M::MATRIX..MAP_DRAW + M::MATRIX + 16].copy_from_slice(&IDENTITY);
                    h.input[MAP_DRAW + M::SIZE] = 400.;
                    h.input[MAP_DRAW + M::SPAWN] = 1.;
                    h.build(2);
                }
                assert_eq!(quad_tint(&h, ally_tex), Some(as_f32(friendly)), "ally unit mode={mode} blue={friendly_blue} viewer={viewer}");
                assert_eq!(quad_tint(&h, foe_tex), Some(as_f32(RED)), "enemy unit mode={mode} blue={friendly_blue} viewer={viewer}");
                assert_eq!(quad_tint(&h, 52), Some(as_f32(YELLOW)), "local unit mode={mode} blue={friendly_blue} viewer={viewer}");
                // Post flags: first is team 1, second is team 2, third is neutral.
                let flag_draw = h.batch.draws.iter().find(|d| d.texture == FLAG).unwrap();
                let base_q = flag_draw.first / 6;
                let flag_tints: Vec<[f32; 4]> = (0..3).map(|i| {
                    let q = base_q + i;
                    [h.batch.tint[q * 16], h.batch.tint[q * 16 + 1], h.batch.tint[q * 16 + 2], h.batch.tint[q * 16 + 3]]
                }).collect();
                let expected_posts = if viewer == 1. {
                    vec![as_f32(friendly), as_f32(RED), as_f32(GRAY)]
                } else {
                    vec![as_f32(RED), as_f32(friendly), as_f32(GRAY)]
                };
                assert_eq!(flag_tints, expected_posts, "posts mode={mode} blue={friendly_blue} viewer={viewer}");
                // Selection ring uses SOLID texture and friendly color.
                assert_eq!(quad_tint(&h, SOLID), Some(as_f32(friendly)), "ring mode={mode} blue={friendly_blue} viewer={viewer}");
            }
        }
    }
}
