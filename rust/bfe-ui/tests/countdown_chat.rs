#![cfg(feature = "game")]

use bfe_ui::{
    BattleChatLine, BattleClassModel, BattleModel, BattleTeamModel, CountMotionModel, GameUi,
    Stats2Model, Theme,
};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{
    Color, ComponentHandle, Image, ModelRc, PhysicalSize, Rgb8Pixel, Rgba8Pixel,
    SharedPixelBuffer, VecModel,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn save_ppm(name: &str, w: u32, h: u32, pixels: &[Rgb8Pixel]) {
    let Ok(dir) = std::env::var("BFE_SAVE_PICTURES") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bytes = Vec::with_capacity(32 + pixels.len() * 3);
    bytes.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for p in pixels {
        bytes.push(p.r);
        bytes.push(p.g);
        bytes.push(p.b);
    }
    std::fs::write(dir.join(format!("{name}.ppm")), bytes).unwrap();
}

fn diff_bounds(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32, h: u32) -> Option<[u32; 4]> {
    let mut bounds = [w, h, 0, 0];
    let mut any = false;
    for (i, (pa, pb)) in a.iter().zip(b).enumerate() {
        if pa != pb {
            let (x, y) = (i as u32 % w, i as u32 / w);
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
            any = true;
        }
    }
    any.then_some(bounds)
}

fn yellow(p: &Rgb8Pixel) -> bool {
    p.r > 200 && p.g > 200 && p.b < 100
}

fn green_draft(p: &Rgb8Pixel) -> bool {
    p.r < 120 && p.g > 200 && p.b < 150
}

fn color_bounds(
    base: &[Rgb8Pixel],
    pixels: &[Rgb8Pixel],
    w: u32,
    h: u32,
    pred: fn(&Rgb8Pixel) -> bool,
) -> Option<[u32; 4]> {
    let mut bounds = [w, h, 0, 0];
    let mut any = false;
    for (i, (p, orig)) in pixels.iter().zip(base).enumerate() {
        if p != orig && pred(p) {
            let (x, y) = (i as u32 % w, i as u32 / w);
            bounds = [
                bounds[0].min(x),
                bounds[1].min(y),
                bounds[2].max(x),
                bounds[3].max(y),
            ];
            any = true;
        }
    }
    any.then_some(bounds)
}

fn sample_chat() -> ModelRc<BattleChatLine> {
    let lines = vec![
        BattleChatLine {
            prefix: "Server: ".into(),
            text: "Battle begins shortly, hold position at the command post.".into(),
            color: Color::from_rgb_u8(96, 184, 255),
        },
        BattleChatLine {
            prefix: "Commander: ".into(),
            text: "Take the eastern ridge as soon as the round opens.".into(),
            color: Color::from_rgb_u8(200, 210, 220),
        },
        BattleChatLine {
            prefix: "Scout: ".into(),
            text: "Copy, moving to flank on the left side.".into(),
            color: Color::from_rgb_u8(200, 210, 220),
        },
        BattleChatLine {
            prefix: "Heavy: ".into(),
            text: "Setting up mines near the bridge entrance.".into(),
            color: Color::from_rgb_u8(200, 210, 220),
        },
        BattleChatLine {
            prefix: "Engineer: ".into(),
            text: "Ammo droid ready by the central hall.".into(),
            color: Color::from_rgb_u8(200, 210, 220),
        },
        BattleChatLine {
            prefix: "Pilot: ".into(),
            text: "Newest message must stay readable above the countdown!".into(),
            color: Color::from_rgb_u8(255, 255, 64),
        },
    ];
    ModelRc::new(VecModel::from(lines))
}

#[derive(Clone, Copy)]
struct Locale {
    code: &'static str,
    select_soldier: &'static str,
    spawning_in: &'static str,
    next_wave_in: &'static str,
    change_note: &'static str,
    your_team: &'static str,
    switch_team: &'static str,
    spawn_label: &'static str,
    notice: &'static str,
}

const LOCALES: [Locale; 3] = [
    Locale {
        code: "en",
        select_soldier: "SELECT SOLDIER",
        spawning_in: "Spawning in",
        next_wave_in: "Next wave in",
        change_note: "Change Unit or Spawn Point",
        your_team: "YOUR TEAM",
        switch_team: "SWITCH TEAM",
        spawn_label: "SPAWN",
        notice: "Battle starts in 10 seconds ...",
    },
    Locale {
        code: "de",
        select_soldier: "SOLDAT WÄHLEN",
        spawning_in: "Einstieg in",
        next_wave_in: "Nächste Welle in",
        change_note: "Einheit oder Einstiegspunkt ändern",
        your_team: "DEIN TEAM",
        switch_team: "TEAM WECHSELN",
        spawn_label: "EINSTIEG",
        notice: "Battle starts in 10 seconds ...",
    },
    Locale {
        code: "fr",
        select_soldier: "CHOISIR SOLDAT",
        spawning_in: "Déploiement dans",
        next_wave_in: "Prochaine vague dans",
        change_note: "Changer d'unité ou de point d'apparition",
        your_team: "VOTRE CAMP",
        switch_team: "CHANGER DE CAMP",
        spawn_label: "DÉPLOYER",
        notice: "Battle starts in 10 seconds ...",
    },
];

// Mirrors `bfe_shell::page::battle::SpawnLayout::new` column bounds for the test viewports.
fn spawn_columns(w: f32, h: f32) -> (f32, f32, f32, f32, f32, f32, f32, f32) {
    let vw = w / 100.;
    let vh = h / 100.;
    let gutter = (3. * vw).clamp(20., 56.);
    let frame = (w - 2. * gutter).min(1680.);
    let edge = (w - frame) * 0.5;
    let left = (frame * 0.23).max(250.);
    let right = (frame * 0.33).max(300.);
    let gap = 1.6 * vw;
    let mid_l = edge + left + gap;
    let mid_r = edge + frame - right - gap;
    let mid_w = (mid_r - mid_l).max(20.);
    let body = (2.4 + 13.5) * vh;
    let foot = h - 2.8 * vh;
    let go_h = (5.4 * vh).clamp(42., 58.);
    let title_y = foot - go_h - 1.4 * vh - 64.;
    let plate_w = (24. * vw).min(340.);
    let swap = (4.4 * vh).clamp(32., 48.);
    let half = swap * 0.5 + 0.9 * vw;
    let emblem = (6.4 * vh).clamp(42., 62.);
    let logo_x = w * 0.5 - half - plate_w - 0.7 * vw - emblem * 0.5;
    (edge, left, mid_l, mid_w, body, title_y, logo_x, emblem)
}

#[test]
fn countdown_and_bot_hold_panels_stay_clear_of_chat_across_looks_sizes_and_languages() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);

    let active_locale = Rc::new(RefCell::new(LOCALES[0]));
    let theme = ui.global::<Theme>();
    let loc_cb = active_locale.clone();
    theme.on_localized_label(move |text| {
        let loc = *loc_cb.borrow();
        match text.as_str() {
            "SELECT SOLDIER" => loc.select_soldier.into(),
            "SPAWN" | "SPAWN [ENTER]" => loc.spawn_label.into(),
            _ => text,
        }
    });

    let battle = ui.global::<BattleModel>();
    let stats = ui.global::<Stats2Model>();

    let render = |w: u32, h: u32| {
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        }));
        pixels
    };

    let apply_locale = |loc: Locale| {
        *active_locale.borrow_mut() = loc;
        let theme = ui.global::<Theme>();
        theme.set_german_text(loc.code == "de");
        theme.set_french_text(loc.code == "fr");
    };

    let configure_spawn = |w: f32, h: f32, loc: Locale| {
        let (edge, roster_w, mid_l, mid_w, body, title_y, logo_x, emblem) = spawn_columns(w, h);
        battle.set_entry(2.0);
        battle.set_turn(2.0);
        battle.set_class_change(2.0);
        battle.set_post_change(2.0);
        battle.set_team_one(BattleTeamModel {
            id: 1,
            name: "REPUBLIC".into(),
            tickets: "150".into(),
            fill_ratio: 1.0,
            own: true,
            badge_mode: "own".into(),
            badge_text: loc.your_team.into(),
            plate_x: logo_x + emblem * 0.5 + 0.7 * (w / 100.),
            plate_y: 2.4 * (h / 100.),
            plate_w: (24. * (w / 100.)).min(340.),
            plate_h: 56.,
            logo_x,
            logo_y: 2.4 * (h / 100.) + 28.,
            logo_size: emblem,
            ..Default::default()
        });
        battle.set_team_two(BattleTeamModel {
            id: 2,
            name: "CIS".into(),
            tickets: "150".into(),
            fill_ratio: 1.0,
            own: false,
            interactive: true,
            badge_mode: "switch".into(),
            badge_text: loc.switch_team.into(),
            plate_x: w * 0.5 + 24.,
            plate_y: 2.4 * (h / 100.),
            plate_w: (24. * (w / 100.)).min(340.),
            plate_h: 56.,
            logo_x: w * 0.5 + 24. + (24. * (w / 100.)).min(340.) + emblem * 0.5,
            logo_y: 2.4 * (h / 100.) + 28.,
            logo_size: emblem,
            ..Default::default()
        });
        battle.set_roster_x(edge);
        battle.set_roster_y(body + h * 0.01);
        battle.set_roster_w(roster_w);
        battle.set_classes(ModelRc::new(VecModel::from(vec![BattleClassModel {
            index: 0,
            name: "CLONE TROOPER".into(),
            w0: "DC-15 RIFLE".into(),
            picked: true,
            rect_x: edge,
            rect_y: body + 36.,
            rect_w: roster_w,
            rect_h: 76.,
            ..Default::default()
        }])));
        battle.set_figure_x(mid_l);
        battle.set_figure_y(body);
        battle.set_figure_w(mid_w);
        battle.set_figure_h((title_y - body - 4.).max(40.));
        battle.set_title_x(mid_l);
        battle.set_title_y(title_y);
        battle.set_title_w(mid_w);
        battle.set_selected_class_title("CLONE TROOPER".into());
        battle.set_selected_post_name("PLAINS".into());
        battle.set_can_spawn(true);
        battle.set_spawn_x(mid_l);
        battle.set_spawn_y(h - 60.);
        battle.set_spawn_w(mid_w.min(360.));
        battle.set_spawn_h(44.);
        battle.set_spawn_label(loc.spawn_label.into());
        let right_w = ((w - 2. * (3. * (w / 100.)).clamp(20., 56.)).min(1680.) * 0.33).max(300.);
        battle.set_objectives_x(w - edge - right_w);
        battle.set_objectives_y(body + h * 0.01);
        battle.set_objectives_w(right_w);
        battle.set_objectives_h(96.);
        (mid_l, mid_w, title_y)
    };

    // 1. After pressing Spawn (`spawn-waiting = true`, `spawn-visible = false`):
    //    check bf1, bf2, eternal; 800x600 to ultrawide; EN, DE, FR; both games' chat paths.
    for (w, h, scale, look, loc_idx, swbf2, with_ink) in [
        (800, 600, 1.0, "bf1", 0, false, false),
        (800, 600, 1.0, "bf2", 0, true, false),
        (800, 600, 1.0, "bf2", 0, true, true),
        (800, 600, 1.0, "eternal", 0, true, false),
        (800, 600, 1.0, "bf1", 1, false, false),
        (800, 600, 1.0, "bf2", 2, true, false),
        (800, 600, 1.0, "eternal", 2, true, false),
        (1024, 768, 1.0, "bf1", 1, false, false),
        (1280, 720, 1.0, "bf2", 2, true, true),
        (1280, 800, 1.25, "eternal", 1, true, false),
        (1920, 1080, 1.0, "bf2", 0, true, false),
        (2560, 1080, 1.0, "eternal", 2, true, false),
        (3440, 1440, 1.0, "bf1", 1, false, false),
    ] {
        let loc = LOCALES[loc_idx];
        apply_locale(loc);
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(w, h));
        let (lw, lh) = (w as f32 / scale, h as f32 / scale);
        let theme = ui.global::<Theme>();
        theme.set_scale_factor(scale);
        theme.set_viewport_width(lw);
        theme.set_viewport_height(lh);
        theme.set_menu_theme(look.into());
        stats.set_active(swbf2);
        battle.set_page_spawn_look(true);
        battle.set_spawn_visible(false);
        battle.set_spawn_waiting(true);
        battle.set_spawn_page_opacity(0.0);
        battle.set_scoreboard_visible(false);
        battle.set_classic_score_visible(false);
        battle.set_pause_open(false);
        battle.set_battle_notice("".into());
        battle.set_deploy_due_caption(loc.spawning_in.into());
        battle.set_deploy_due_note(loc.change_note.into());
        battle.set_deploy_due_ring(0.6);
        battle.set_deploy_due_motion(CountMotionModel {
            on: look != "bf1",
            pulse_ms: 180.,
            pop: 0.2,
            overshoot: 0.2,
            burst_ms: 260.,
        });
        battle.set_chat_prompt("ALL: ".into());
        battle.set_chat_color(Color::from_rgb_u8(80, 255, 112));
        battle.set_chat_draft("Ready for the countdown!".into());
        battle.set_chat_caret_visible(true);
        battle.set_chat_ink_width(0.);
        battle.set_chat_ink_height(0.);
        battle.set_chat_lines(ModelRc::default());
        battle.set_chat_open(false);
        battle.set_deploy_due_text("".into());

        let empty = render(w, h);

        // Panel alone (no chat): verify it stays inside viewport bounds (including DE/FR labels).
        battle.set_deploy_due_text("12".into());
        let panel_only = render(w, h);
        let panel_bounds = diff_bounds(&empty, &panel_only, w, h)
            .unwrap_or_else(|| panic!("missing countdown panel at {w}x{h} {look} {}", loc.code));
        assert!(
            panel_bounds[0] >= 1
                && panel_bounds[2] < w - 1
                && panel_bounds[1] >= 1
                && panel_bounds[3] < h - 1,
            "countdown panel clipped viewport at {w}x{h} {look} {}: {panel_bounds:?}",
            loc.code
        );

        // Chat + typing together with the countdown panel.
        if with_ink {
            let ink_w = (lw * 0.94).min(650.).min(lw * 0.9);
            let ink_h = (lh * 0.24).round();
            let rows = (ink_h * scale).round() as u32;
            let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(1, rows);
            for (i, row) in buf.make_mut_bytes().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if i < 12 || i >= rows as usize - 12 {
                    row.copy_from_slice(&[255, 255, 64, 255]);
                }
            }
            battle.set_chat_ink(Image::from_rgba8(buf));
            battle.set_chat_ink_width(ink_w);
            battle.set_chat_ink_height(ink_h);
        } else {
            battle.set_chat_lines(sample_chat());
        }
        battle.set_chat_open(true);
        let both = render(w, h);

        if (w == 800 && h == 600) || (w == 2560 && h == 1080) || (w == 1280 && h == 720) {
            let tag = format!(
                "wait_{w}x{h}_{look}_{}{}",
                loc.code,
                if with_ink { "_ink" } else { "" }
            );
            save_ppm(&tag, w, h, &both);
        }

        // Toggle the countdown digit without altering chat room to verify chat pixels are never touched.
        battle.set_deploy_due_text("11".into());
        let both_next = render(w, h);
        let digit_bounds = diff_bounds(&both, &both_next, w, h)
            .unwrap_or_else(|| panic!("countdown digit invisible at {w}x{h} {look} {}", loc.code));
        battle.set_deploy_due_text("12".into());

        // Compare with chat hidden alone vs countdown hidden alone.
        battle.set_deploy_due_text("".into());
        let chat_only = render(w, h);
        let chat_bounds = diff_bounds(&empty, &chat_only, w, h)
            .unwrap_or_else(|| panic!("missing chat at {w}x{h} {look} {}", loc.code));
        let shifted_panel_bounds = diff_bounds(&chat_only, &both, w, h)
            .unwrap_or_else(|| panic!("countdown panel missing with chat at {w}x{h} {look} {}", loc.code));

        let yellow_box = color_bounds(&empty, &both, w, h, yellow)
            .unwrap_or_else(|| panic!("newest yellow chat missing at {w}x{h} {look} {}", loc.code));
        let draft_box = color_bounds(&empty, &both, w, h, green_draft)
            .unwrap_or_else(|| panic!("green chat draft missing at {w}x{h} {look} {}", loc.code));

        // Verify newest yellow message and green draft pixels in `chat_only` survive unchanged in `both`.
        for (i, ((orig, c), b)) in empty.iter().zip(&chat_only).zip(&both).enumerate() {
            if c != orig && (yellow(c) || green_draft(c)) {
                assert_eq!(
                    b, c,
                    "countdown panel covered chat pixel ({}, {}) at {w}x{h} {look} {}",
                    i as u32 % w,
                    i as u32 / w,
                    loc.code
                );
            }
        }
        assert!(
            shifted_panel_bounds[3] < h - 1,
            "shifted countdown panel clipped bottom at {w}x{h} {look} {}: {shifted_panel_bounds:?}",
            loc.code
        );
        let h_disjoint = chat_bounds[2] < shifted_panel_bounds[0]
            || shifted_panel_bounds[2] < chat_bounds[0];
        let v_disjoint = chat_bounds[3] < shifted_panel_bounds[1]
            || shifted_panel_bounds[3] < chat_bounds[1];
        assert!(
            h_disjoint || v_disjoint,
            "chat {chat_bounds:?} (yellow {yellow_box:?}, draft {draft_box:?}) overlapped countdown panel {shifted_panel_bounds:?} (digit {digit_bounds:?}) at {w}x{h} {look} {}",
            loc.code
        );
        if w >= 2560 && scale <= 1.0 {
            assert!(
                h_disjoint,
                "expected horizontal separation on ultrawide {w}x{h} {look} {}",
                loc.code
            );
            assert_eq!(
                shifted_panel_bounds[1], panel_bounds[1],
                "ultrawide countdown panel shifted vertically unnecessarily at {w}x{h}"
            );
        }
    }

    // 2. Select Soldier page (`spawn-visible = true`) with bot hold panel (`battle-notice != ""`)
    //    and chat: verify 800x600 to ultrawide, bf1/bf2/eternal, EN/DE/FR, both games.
    for (w, h, scale, look, loc_idx, swbf2) in [
        (800, 600, 1.0, "bf1", 0, false),
        (800, 600, 1.0, "bf2", 1, true),
        (800, 600, 1.0, "eternal", 2, true),
        (1280, 720, 1.0, "bf2", 2, true),
        (2560, 1080, 1.0, "eternal", 1, false),
    ] {
        let loc = LOCALES[loc_idx];
        apply_locale(loc);
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(w, h));
        let (lw, lh) = (w as f32 / scale, h as f32 / scale);
        let theme = ui.global::<Theme>();
        theme.set_scale_factor(scale);
        theme.set_viewport_width(lw);
        theme.set_viewport_height(lh);
        theme.set_menu_theme(look.into());
        stats.set_active(swbf2);
        let (mid_l, mid_w, title_y) = configure_spawn(lw, lh, loc);
        battle.set_page_spawn_look(true);
        battle.set_spawn_visible(true);
        battle.set_spawn_waiting(false);
        battle.set_spawn_page_opacity(1.0);
        battle.set_deploy_due_text("".into());
        battle.set_chat_ink_width(0.);
        battle.set_chat_ink_height(0.);
        battle.set_chat_lines(ModelRc::default());
        battle.set_chat_open(false);
        battle.set_battle_notice("".into());

        assert!(
            battle.get_spawn_chat(),
            "spawn-chat must be active for swbf2={swbf2} at {w}x{h}"
        );
        let base = render(w, h);

        battle.set_battle_notice(loc.notice.into());
        let notice_only = render(w, h);
        let notice_bounds = diff_bounds(&base, &notice_only, w, h)
            .unwrap_or_else(|| panic!("missing bot-hold notice at {w}x{h} {look} {}", loc.code));
        assert!(
            notice_bounds[0] as f32 >= (mid_l - 2.) * scale
                && notice_bounds[2] as f32 <= (mid_l + mid_w + 2.) * scale
                && notice_bounds[3] as f32 <= title_y * scale,
            "bot-hold notice escaped middle column at {w}x{h} {look} {}: {notice_bounds:?} vs [{mid_l}..{}, title_y={title_y}]",
            loc.code,
            mid_l + mid_w
        );

        battle.set_chat_lines(sample_chat());
        battle.set_chat_open(true);
        let both = render(w, h);
        save_ppm(&format!("spawn_hold_{w}x{h}_{look}_{}", loc.code), w, h, &both);

        let yellow_box = color_bounds(&base, &both, w, h, yellow)
            .unwrap_or_else(|| panic!("newest chat missing with bot-hold notice at {w}x{h} {look} {}", loc.code));
        let draft_box = color_bounds(&base, &both, w, h, green_draft)
            .unwrap_or_else(|| panic!("draft missing with bot-hold notice at {w}x{h} {look} {}", loc.code));
        let max_chat_y = yellow_box[3].max(draft_box[3]);

        // Toggle notice text without altering layout height to find its exact rendered text box.
        battle.set_battle_notice("Battle starts in 99 seconds ...".into());
        let changed = render(w, h);
        let text_diff = diff_bounds(&both, &changed, w, h)
            .unwrap_or_else(|| panic!("bot-hold notice text invisible at {w}x{h} {look} {}", loc.code));
        assert!(
            text_diff[1] > max_chat_y,
            "bot-hold notice text {text_diff:?} overlapped chat (bottom {max_chat_y}) at {w}x{h} {look} {}",
            loc.code
        );
        assert!(
            text_diff[3] < (title_y * scale) as u32,
            "bot-hold notice text {text_diff:?} crossed class caption at {w}x{h} {look} {}",
            loc.code
        );
    }

    // 3. Bot hold / Min Players notice panel without Select Soldier (`spawn-visible = false`,
    //    `spawn-waiting = false`, `battle-notice != ""`) with chat at 800x600 and ultrawide.
    for (w, h, look, loc_idx) in [
        (800, 600, "bf1", 0),
        (800, 600, "bf2", 1),
        (800, 600, "eternal", 2),
        (2560, 1080, "eternal", 0),
    ] {
        let loc = LOCALES[loc_idx];
        apply_locale(loc);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
        window.set_size(PhysicalSize::new(w, h));
        let theme = ui.global::<Theme>();
        theme.set_scale_factor(1.0);
        theme.set_viewport_width(w as f32);
        theme.set_viewport_height(h as f32);
        theme.set_menu_theme(look.into());
        battle.set_spawn_visible(false);
        battle.set_spawn_waiting(false);
        battle.set_deploy_due_text("".into());
        battle.set_chat_ink_width(0.);
        battle.set_chat_ink_height(0.);
        battle.set_chat_lines(ModelRc::default());
        battle.set_chat_open(false);
        battle.set_battle_notice("".into());
        let empty = render(w, h);

        battle.set_chat_lines(sample_chat());
        battle.set_chat_open(true);
        battle.set_battle_notice(loc.notice.into());
        let both = render(w, h);
        save_ppm(&format!("notice_{w}x{h}_{look}_{}", loc.code), w, h, &both);

        let yellow_box = color_bounds(&empty, &both, w, h, yellow)
            .unwrap_or_else(|| panic!("newest yellow chat missing at {w}x{h} {look}"));
        let draft_box = color_bounds(&empty, &both, w, h, green_draft)
            .unwrap_or_else(|| panic!("green draft missing at {w}x{h} {look}"));
        let chat_right = yellow_box[2].max(draft_box[2]);
        let chat_bottom = yellow_box[3].max(draft_box[3]);

        battle.set_battle_notice("Battle starts in 99 seconds ...".into());
        let changed = render(w, h);
        let notice_text = diff_bounds(&both, &changed, w, h)
            .unwrap_or_else(|| panic!("notice text invisible at {w}x{h} {look}"));
        let h_disjoint = chat_right < notice_text[0] || notice_text[2] < yellow_box[0].min(draft_box[0]);
        let v_disjoint = chat_bottom < notice_text[1];
        assert!(
            h_disjoint || v_disjoint,
            "wait chat (right={chat_right}, bottom={chat_bottom}) overlapped notice text {notice_text:?} at {w}x{h} {look}"
        );
    }

    // 4. Select Soldier with wave clock (`deploy-due-text = "8"`, Next wave in) in German and French at 800x600.
    for (look, loc_idx) in [("bf1", 1), ("bf2", 2), ("eternal", 2)] {
        let loc = LOCALES[loc_idx];
        apply_locale(loc);
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
        window.set_size(PhysicalSize::new(800, 600));
        let theme = ui.global::<Theme>();
        theme.set_scale_factor(1.0);
        theme.set_viewport_width(800.);
        theme.set_viewport_height(600.);
        theme.set_menu_theme(look.into());
        stats.set_active(true);
        let (mid_l, mid_w, title_y) = configure_spawn(800., 600., loc);
        battle.set_spawn_visible(true);
        battle.set_spawn_waiting(false);
        battle.set_spawn_page_opacity(1.0);
        battle.set_battle_notice("".into());
        battle.set_deploy_due_caption(loc.next_wave_in.into());
        battle.set_deploy_due_note("".into());
        battle.set_deploy_due_text("8".into());
        battle.set_chat_lines(sample_chat());
        battle.set_chat_open(true);
        let with_wave = render(800, 600);
        save_ppm(&format!("spawn_wave_800x600_{look}_{}", loc.code), 800, 600, &with_wave);

        battle.set_deploy_due_text("7".into());
        let next_wave = render(800, 600);
        let digit_box = diff_bounds(&with_wave, &next_wave, 800, 600)
            .unwrap_or_else(|| panic!("wave clock digit invisible at 800x600 {look} {}", loc.code));
        assert!(
            digit_box[0] as f32 >= mid_l - 2. && digit_box[2] as f32 <= mid_l + mid_w + 2.,
            "wave clock digit escaped middle column at 800x600 {look} {}: {digit_box:?} vs [{mid_l}..{}]",
            loc.code,
            mid_l + mid_w
        );
        assert!(
            digit_box[3] as f32 <= title_y,
            "wave clock crossed class caption at 800x600 {look} {}: {digit_box:?}",
            loc.code
        );

        battle.set_deploy_due_caption("".into());
        let no_caption = render(800, 600);
        let caption_box = diff_bounds(&next_wave, &no_caption, 800, 600)
            .unwrap_or_else(|| panic!("wave caption invisible at 800x600 {look} {}", loc.code));
        assert!(
            caption_box[0] as f32 >= mid_l - 2. && caption_box[2] as f32 <= mid_l + mid_w + 2.,
            "wave caption escaped middle column at 800x600 {look} {}: {caption_box:?} vs [{mid_l}..{}]",
            loc.code,
            mid_l + mid_w
        );
    }
}
