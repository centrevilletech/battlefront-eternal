#![cfg(feature = "game")]

use bfe_ui::{BattleChatLine, BattleModel, GameUi, Stats2Model, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{
    Color, ComponentHandle, Image, ModelRc, PhysicalSize, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer,
    VecModel,
};
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn save(name: &str, width: u32, height: u32, pixels: &[Rgb8Pixel]) {
    if let Some(dir) = std::env::var_os("BFE_SAVE_PICTURES") {
        let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
        bytes.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), bytes).unwrap();
    }
}

fn rows(a: &[Rgb8Pixel], b: &[Rgb8Pixel], width: u32) -> (usize, usize) {
    let mut changed = a.iter().zip(b).enumerate().filter(|(_, (p, q))| p != q);
    let first = changed.next().expect("nothing drawn").0;
    let last = changed.next_back().expect("missing text").0;
    (first / width as usize, last / width as usize)
}

#[test]
fn start_notice_wave_and_chat_have_separate_rows() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let theme = ui.global::<Theme>();
    let battle = ui.global::<BattleModel>();
    battle.set_page_spawn_look(true);
    battle.set_chat_prompt("ALL: ".into());
    battle.set_chat_color(Color::from_rgb_u8(80, 255, 112));
    battle.set_chat_draft("Ready for the countdown! ".repeat(5).into());
    battle.set_chat_caret_visible(true);
    battle.set_deploy_due_ring(0.6);
    let lines = ModelRc::new(VecModel::from(
        (0..10).map(|i| BattleChatLine {
            prefix: "Pilot: ".into(),
            text: "Hold the ridge until the rest of the team gets here.".into(),
            color: if i == 9 { Color::from_rgb_u8(255, 255, 64) } else { Color::from_rgb_u8(200, 210, 220) },
        }).collect::<Vec<_>>(),
    ));
    let notice = "Battle starts in 10 seconds ...";
    let labels = [
        ("Spawning in", "Change Unit or Spawn Point"),
        ("Einstieg in", "Einheit oder Einstiegspunkt ändern"),
        ("Déploiement dans", "Changer d'unité ou de point d'apparition"),
    ];
    for (w, h, scale, look, lang, second, ink) in [
        (800, 600, 1., "bf1", 0, false, false),
        (800, 600, 1., "bf2", 1, true, false),
        (800, 600, 1., "eternal", 2, true, true),
        (800, 600, 1.25, "bf2", 2, true, false),
        (1024, 768, 1., "bf1", 1, true, true),
        (1280, 720, 1., "bf2", 2, true, true),
        (1280, 800, 1.25, "eternal", 1, false, false),
        (1920, 1080, 1.5, "bf1", 2, true, false),
        (2560, 1080, 1., "eternal", 0, false, false),
        (3440, 1440, 2., "bf2", 1, true, true),
    ] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(PhysicalSize::new(w, h));
        let (width, height) = (w as f32 / scale, h as f32 / scale);
        theme.set_viewport_width(width);
        theme.set_viewport_height(height);
        theme.set_scale_factor(scale);
        theme.set_menu_theme(look.into());
        theme.set_german_text(lang == 1);
        theme.set_french_text(lang == 2);
        ui.global::<Stats2Model>().set_active(second);
        battle.set_deploy_due_caption(labels[lang].0.into());
        battle.set_deploy_due_note(labels[lang].1.into());
        battle.set_spawn_page_opacity(0.);
        battle.set_spawn_visible(false);
        battle.set_spawn_waiting(true);
        battle.set_deploy_due_text("12".into());
        battle.set_battle_notice("".into());
        battle.set_chat_open(false);
        battle.set_chat_lines(ModelRc::default());
        battle.set_chat_ink_width(0.);
        battle.set_chat_ink_height(0.);
        let render = || {
            let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, w as usize);
            }));
            pixels
        };

        let panel = render();
        if ink {
            // Mark the first and last rows of the mission font image.
            let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(1, 144);
            for (i, row) in buf.make_mut_bytes().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if !(12..132).contains(&i) {
                    row.copy_from_slice(&[255, 255, 64, 255]);
                }
            }
            battle.set_chat_ink(Image::from_rgba8(buf));
            battle.set_chat_ink_width((width * 0.94).min(650.));
            battle.set_chat_ink_height(height * 0.24);
        } else {
            battle.set_chat_lines(lines.clone());
        }
        battle.set_chat_open(true);
        let chat = render();
        let (_, chat_bottom) = rows(&panel, &chat, w);
        // A last server message and the first wave update can coexist.
        battle.set_battle_notice(notice.into());
        let both = render();
        save(&format!("wait_{w}x{h}_{look}"), w, h, &both);
        let (notice_top, notice_bottom) = rows(&chat, &both, w);
        battle.set_deploy_due_text("".into());
        battle.set_battle_notice("".into());
        let log = render();
        let (panel_top, panel_bottom) = rows(&log, &chat, w);
        assert!(chat_bottom < panel_top && panel_bottom < notice_top && notice_bottom < h as usize - 1,
            "{w}x{h} {look}: chat ends at {chat_bottom}, wave {panel_top}..{panel_bottom}, notice {notice_top}..{notice_bottom}");
        let readable = |pixels: &[Rgb8Pixel]| {
            assert!(pixels.iter().any(|p| p.r > 200 && p.g > 200 && p.b < 100), "newest line missing");
            assert!(pixels.iter().any(|p| p.r < 120 && p.g > 200 && p.b < 150), "draft missing");
        };
        readable(&both[..panel_top * w as usize]);

        // Before a wave is announced the start notice alone keeps the log clear.
        battle.set_spawn_waiting(false);
        battle.set_battle_notice(notice.into());
        let start = render();
        battle.set_battle_notice("Battle starts in 11 seconds ...".into());
        let (top, _) = rows(&start, &render(), w);
        readable(&start[..top * w as usize]);
        // The server can still be counting while a different page is on top.
        if w == 800 && !second {
            battle.set_page_score_look(true);
            battle.set_score_page("table".into());
            for page in ["pause", "board", "results"] {
                battle.set_pause_open(page == "pause");
                battle.set_scoreboard_visible(page != "pause");
                battle.set_score_is_end(page == "results");
                battle.set_battle_notice("".into());
                let plain = render();
                battle.set_battle_notice(notice.into());
                assert!(plain == render(), "waiting line changed the {page} page");
                save(page, w, h, &plain);
            }
            battle.set_scoreboard_visible(false);
        }
        battle.set_pause_open(true);
        assert!(!battle.get_spawn_chat());
        battle.set_pause_open(false);
        battle.set_scoreboard_visible(true);
        assert!(!battle.get_spawn_chat());
        battle.set_scoreboard_visible(false);
        battle.set_classic_score_visible(true);
        assert!(!battle.get_spawn_chat());
        battle.set_classic_score_visible(false);
    }

    // Select Soldier at 800x600. Only the waiting line needs a column in the 2004 game.
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
    window.set_size(PhysicalSize::new(800, 600));
    theme.set_scale_factor(1.);
    theme.set_viewport_width(800.);
    theme.set_viewport_height(600.);
    battle.set_spawn_visible(true);
    battle.set_spawn_page_opacity(1.);
    battle.set_entry(2.);
    battle.set_class_change(2.);
    battle.set_post_change(2.);
    battle.set_selected_class_title("SCOUT".into());
    battle.set_spawn_x(287.);
    battle.set_spawn_y(540.);
    battle.set_spawn_w(176.);
    battle.set_roster_x(24.);
    battle.set_roster_w(250.);
    battle.set_roster_y(101.);
    battle.set_objectives_x(476.);
    battle.set_objectives_y(101.);
    battle.set_objectives_w(300.);
    battle.set_objectives_h(96.);
    battle.set_figure_x(287.);
    battle.set_figure_w(176.);
    battle.set_figure_y(95.);
    battle.set_figure_h(370.);
    battle.set_title_x(287.);
    battle.set_title_w(176.);
    battle.set_title_y(469.);
    battle.set_chat_ink_width(0.);
    battle.set_chat_ink_height(0.);
    battle.set_chat_lines(lines);
    battle.set_score_is_end(false);
    for (look, second) in [("bf1", false), ("bf2", true), ("eternal", true)] {
        theme.set_menu_theme(look.into());
        ui.global::<Stats2Model>().set_active(second);
        battle.set_battle_notice("".into());
        assert_eq!(battle.get_spawn_chat(), second);
        battle.set_battle_notice(notice.into());
        assert!(battle.get_spawn_chat());
        let draw = || {
            let mut pixels = vec![Rgb8Pixel::default(); 800 * 600];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 800);
            }));
            pixels
        };
        let first = draw();
        battle.set_battle_notice("Battle starts in 11 seconds ...".into());
        save(&format!("spawn_{look}"), 800, 600, &first);
        let (top, bottom) = rows(&first, &draw(), 800);
        let draft = first.iter().rposition(|p| p.r < 120 && p.g > 200 && p.b < 150).unwrap() / 800;
        assert!(draft < top && bottom < 469, "{look}: draft {draft}, notice {top}..{bottom}");
    }
}
