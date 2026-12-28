#![cfg(feature = "game")]

use bfe_ui::{BattleChatLine, BattleModel, GameUi, Stats2Model, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{Color, ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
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

    for (w, h, look, page) in [
        (640, 360, "bf1", "table"),
        (640, 400, "bf1", "table"),
        (800, 600, "bf2", "details"),
        (1280, 800, "eternal", "awards"),
        (1920, 1080, "eternal", "table"),
        (640, 400, "eternal", "classic"),
        (1280, 800, "eternal", "peek"),
        (640, 400, "bf1", "classic-peek"),
    ] {
        let classic = page.starts_with("classic");
        window.set_size(PhysicalSize::new(w, h));
        let theme = ui.global::<Theme>();
        theme.set_menu_theme(look.into());
        theme.set_viewport_width(w as f32);
        theme.set_viewport_height(h as f32);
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
        let empty = render();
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
                    .any(|(p, old)| p != old && p.r > 200 && p.g > 200 && p.b < 100)
                    .then_some(y)
            });
        let first = rows.next().expect("missing wrapped message");
        let last = rows.next_back().expect("missing last line");
        assert_eq!(last - first > 22, h >= 400, "wrapping on {page} at {w}x{h}");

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
                let top = if classic { 0.113 } else { 0.122 };
                assert!((y as f32) < h as f32 * top, "{page} at {w}x{h}: ({x}, {y})");
                assert!(
                    classic || x.abs_diff(w / 2) > 40,
                    "chat over title on {page} at {w}x{h}: ({x}, {y}) typing={typing}"
                );
                newest |= p.r > 200 && p.g > 200 && p.b < 100;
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
            (h / 5..h / 5 + 40).contains(&y),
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
