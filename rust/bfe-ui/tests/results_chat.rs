#![cfg(feature = "game")]

use bfe_ui::{BattleChatLine, BattleModel, GameUi, Stats2Model, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{Color, ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn yellow(p: &Rgb8Pixel) -> bool {
    p.r > 200 && p.g > 200 && p.b < 100
}

#[test]
fn results_chat_keeps_the_title_tabs_and_scores_clear() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let board = ui.global::<BattleModel>();
    board.set_chat_prompt("TEAM: ".into());
    board.set_chat_color(Color::from_rgb_u8(80, 255, 112));

    // The board's title, in the player's language, or blank to find what it covers.
    let title = Rc::new(RefCell::new(""));
    let theme = ui.global::<Theme>();
    theme.set_text_language("fr".into());
    let shown = title.clone();
    theme.on_localized_label(move |text| if text == "STATS" { (*shown.borrow()).into() } else { "".into() });

    // Sizes are the screen's pixels; a scaled window lays out fewer.
    for (w, h, scale, look, page, stats) in [
        (640, 360, 1., "bf1", "table", "STATS"),
        (640, 400, 1., "bf1", "table", "STATISTIQUES"),
        (800, 600, 1., "bf2", "details", "STATISTIQUES"),
        (1280, 800, 1., "eternal", "awards", "STATS"),
        (1366, 768, 1., "bf2", "table", "STATISTIQUES"),
        (1920, 1080, 1., "eternal", "table", "STATS"),
        (1720, 720, 1., "bf1", "table", "STATS"),
        (1280, 800, 1.25, "eternal", "details", "STATISTIQUES"),
        (1280, 800, 2., "bf1", "table", "STATS"),
        (1280, 800, 2., "eternal", "classic", "STATS"),
        (640, 400, 1., "eternal", "classic", "STATS"),
        (1280, 800, 1., "eternal", "peek", "STATS"),
        (640, 400, 1., "bf1", "classic-peek", "STATS"),
    ] {
        let classic = page.starts_with("classic");
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(PhysicalSize::new(w, h));
        let theme = ui.global::<Theme>();
        theme.set_menu_theme(look.into());
        theme.set_viewport_width(w as f32 / scale);
        theme.set_viewport_height(h as f32 / scale);
        board.set_page_score_look(!classic);
        board.set_scoreboard_visible(!classic);
        board.set_classic_score_visible(classic);
        board.set_score_is_end(!page.ends_with("peek"));
        board.set_score_page(match page {
            "details" | "awards" => page.into(),
            _ => "table".into(),
        });
        board.set_chat_open(false);
        board.set_chat_draft("a long draft ".repeat(18).into());
        board.set_chat_lines(ModelRc::default());
        let render = || {
            // Keep the tabs' theme animation at the same frame for both draws.
            let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, w as usize);
            }));
            pixels
        };
        *title.borrow_mut() = " ";
        theme.set_text_language("en".into());
        theme.set_text_language("fr".into());
        let untitled = render();
        *title.borrow_mut() = stats;
        theme.set_text_language("en".into());
        theme.set_text_language("fr".into());
        let empty = render();
        let covered = empty.iter().zip(&untitled).enumerate().filter(|(_, (p, old))| p != old);
        let (left, right) = covered.fold((w, 0), |(left, right), (i, _)| {
            let x = i as u32 % w;
            (left.min(x), right.max(x))
        });
        assert_eq!(left > right, classic, "title on {page} at {w}x{h}");
        assert!(classic || right - left > h / 20, "title on {page} at {w}x{h}");
        let message = |prefix: &str, text: &str| {
            board.set_chat_lines(ModelRc::new(VecModel::from(vec![BattleChatLine {
                prefix: prefix.into(),
                text: text.into(),
                color: Color::from_rgb_u8(255, 255, 64),
            }])));
            render()
        };
        // A 24-character server name plus the team tag used to occupy both
        // lines at 640x400. Even the single line at 640x360 needs both parts.
        let commander = "[TEAM] CommanderThunderbolt1234: ";
        let team = message(commander, "Retreat!");
        assert!(
            team != message(commander, "Advance!"),
            "team message lost on {page} at {w}x{h}"
        );
        assert!(
            team != message("[TEAM] RecruiterThunderbolt1234: ", "Retreat!"),
            "team sender lost on {page} at {w}x{h}"
        );
        assert!(
            message("[TEAM] Pilot 1: ", "Retreat!") != message("[TEAM] Pilot 2: ", "Retreat!"),
            "short team sender cut off on {page} at {w}x{h}"
        );

        // Changing only the sender or opening words must change the visible text.
        // Changing just the end of a 240-character message must not.
        let long = |name: &str, opening: &str, end: &str| {
            message(
                &format!("{name}: "),
                &format!("{opening} {} {end}", "Test".repeat(57)),
            )
        };
        let wrapped = long("Pilot 1", "Meet at", "one");
        assert!(
            wrapped != long("Pilot 2", "Meet at", "one"),
            "sender lost on {page}"
        );
        assert!(
            wrapped != long("Pilot 1", "Wait at", "one"),
            "opening lost on {page}"
        );
        assert!(
            wrapped == long("Pilot 1", "Meet at", "two"),
            "showing tail on {page}"
        );
        let mut rows = wrapped
            .chunks_exact(w as usize)
            .enumerate()
            .filter_map(|(y, row)| {
                row.iter()
                    .zip(&empty[y * w as usize..])
                    .any(|(p, old)| p != old && yellow(p))
                    .then_some(y)
            });
        let first = rows.next().expect("missing wrapped message");
        let last = rows.next_back().expect("missing last line");
        assert_eq!(
            (last - first) as f32 > 22. * scale,
            h as f32 >= 400. * scale,
            "wrapping on {page} at {w}x{h}"
        );

        // A name in letters the menu font lacks, over as many lines as fit, stays whole too.
        let foreign = message("[TEAM] Командир雷電雷電雷電雷電: ", &"Отступаем 退却 ".repeat(16));
        assert!(foreign != message("[TEAM] Командир雷電雷電雷電雷電: ", ""), "foreign message lost on {page} at {w}x{h}");
        // A log of one line repeated shows only whole lines, each the same rows of ink from the
        // ring over the capital to the foot of the underscore.
        let ink = |pixels: &[Rgb8Pixel]| {
            pixels.chunks_exact(w as usize).filter(|row| row.iter().any(yellow)).count()
        };
        let repeated = |count: usize| {
            board.set_chat_lines(ModelRc::new(VecModel::from(vec![BattleChatLine {
                prefix: "".into(),
                text: "ÅÉjgpq_".into(),
                color: Color::from_rgb_u8(255, 255, 64),
            }; count])));
            ink(&render())
        };
        let (one, full) = (repeated(1), repeated(8));
        assert!(one > 0 && full % one == 0, "cut line on {page} at {w}x{h}: {full} rows of {one}");
        assert_eq!(full > one, h as f32 >= 400. * scale, "lines on {page} at {w}x{h}");
        if full == one {
            // On the one line a name cut short keeps a space before the message.
            let last = |pixels: &[Rgb8Pixel]| {
                (0..pixels.len()).filter(|&i| yellow(&pixels[i])).map(|i| i as u32 % w).max().unwrap()
            };
            // Narrow letters fill the name's share of the line to within a few pixels.
            for letter in ["i", "l", "j", "t"] {
                let prefix = format!("[TEAM] {}: ", letter.repeat(60));
                let name = message(&prefix, "");
                let both = message(&prefix, "Retreat!");
                let start = (0..both.len()).filter(|&i| both[i] != name[i]).map(|i| i as u32 % w).min().unwrap();
                assert!(start > last(&name) + 7, "no gap on {page}: {} then {start}", last(&name));
            }
        }

        let mut lines = vec![
            BattleChatLine {
                prefix: "".into(),
                text: "an older line ".repeat(12).into(),
                color: Color::from_rgb_u8(96, 184, 255),
            };
            7
        ];
        lines.push(BattleChatLine {
            prefix: "Pilot: ".into(),
            text: "see you next round!".into(),
            color: Color::from_rgb_u8(255, 255, 64),
        });
        board.set_chat_lines(ModelRc::new(VecModel::from(lines)));

        for typing in [false, true] {
            board.set_chat_open(typing);
            let pixels = render();
            let mut newest = false;
            let mut input = false;
            for (i, (p, old)) in pixels.iter().zip(&empty).enumerate() {
                if p == old {
                    continue;
                }
                let (x, y) = (i as u32 % w, i as u32 / w);
                // Above the Classic window, or the tabs.
                let top = if classic { 0.113 } else { 0.122 };
                assert!((y as f32) < h as f32 * top, "{page} at {w}x{h}: ({x}, {y})");
                assert!(
                    classic || x < left || x > right,
                    "chat over title on {page} at {w}x{h}: ({x}, {y}) typing={typing}"
                );
                newest |= yellow(p);
                input |= x > w / 2 && p.r < 120 && p.g > 200 && p.b < 150;
            }
            assert!(newest, "newest message missing on {page} at {w}x{h}");
            assert_eq!(input, typing, "draft visibility on {page} at {w}x{h}");
            if typing {
                board.set_chat_caret_visible(false);
                assert!(render() != pixels, "caret clipped on {page} at {w}x{h}");
                board.set_chat_caret_visible(true);
            }
        }

        // Closing the board must restore the regular in-play chat position.
        board.set_scoreboard_visible(false);
        board.set_classic_score_visible(false);
        board.set_score_is_end(false);
        assert!(!board.get_results_chat());
        board.set_chat_open(false);
        board.set_chat_lines(ModelRc::default());
        let live = render();
        let y = message("Pilot: ", "back in play")
            .iter()
            .zip(&live)
            .position(|(pixel, old)| pixel != old)
            .expect("missing in-play chat") as u32
            / w;
        assert!(
            (h / 5..h / 5 + (40. * scale) as u32).contains(&y),
            "in-play chat moved to {y}"
        );
    }

    board.set_scoreboard_visible(true);
    board.set_pause_open(true);
    assert!(!board.get_results_chat());
    board.set_pause_open(false);
    assert!(board.get_results_chat());
    board.set_score_is_end(true);
    ui.global::<Stats2Model>().set_active(true);
    assert!(!board.get_results_chat());
}
