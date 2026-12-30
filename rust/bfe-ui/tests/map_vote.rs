#![cfg(feature = "game")]

use bfe_ui::{GameUi, Theme, VoteButton, VoteCard, VoteModel};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::{cell::Cell, rc::Rc};

struct Offscreen(Rc<MinimalSoftwareWindow>);
impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn vote_grid_keeps_clicks_and_results_separate_across_refresh_and_resize() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    let vote = ui.global::<VoteModel>();
    let theme = ui.global::<Theme>();
    vote.set_cards(ModelRc::new(VecModel::from(
        (0..6)
            .map(|i| VoteCard {
                title: "A long title for a battle without a map".into(),
                battle: "BFII · GCW · Conquest".into(),
                rule: (if i == 0 { "Heroes on" } else { "Heroes off" }).into(),
                label: "A long label for a variation".into(),
                votes: i,
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    vote.set_buttons(ModelRc::new(VecModel::from(
        ["Other Scenarios (2)", "Play Again", "Random", "Abstain", "Scoreboard"]
            .into_iter()
            .enumerate()
            .map(|(i, s)| VoteButton {
                label: s.into(),
                votes: if i < 3 { 3 } else { -1 },
                slot: 6 + i as i32,
            })
            .collect::<Vec<_>>(),
    )));
    let clicked = Rc::new(Cell::new(None));
    let output = clicked.clone();
    vote.on_activate(move |set, slot| output.set(Some((set, slot))));
    vote.set_active(true);
    vote.set_seconds(12);
    theme.set_keyboard_nav(true);
    for (w, h, scale, look, play) in [
        (1280, 720, 1., "eternal", true),
        (800, 600, 1.25, "bf1", true),
        (640, 720, 1., "bf2", false),
        (1280, 800, 2., "bf2", true),
    ] {
        ui.set_gameplay(play);
        ui.window()
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(PhysicalSize::new(w, h));
        let width = w as f32 / scale;
        let height = h as f32 / scale;
        theme.set_viewport_width(width);
        theme.set_viewport_height(height);
        theme.set_menu_theme(look.into());
        vote.set_cursor(0);
        vote.set_recorded(1);
        vote.set_ballot(1);
        vote.set_scores(false);
        let render = || {
            let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, w as usize);
            }));
            pixels
        };
        let original = render();
        vote.set_cursor(3);
        assert!(original != render(), "focus must move independently");
        vote.set_cursor(0);
        vote.set_recorded(2);
        assert!(original != render(), "a recorded choice must be visible");
        let button = PointerEventButton::Left;
        let press = |x, y| {
            let position = LogicalPosition::new(x * width, y * height);
            assert!(ui.invoke_controls_at(position.x, position.y));
            window.dispatch_event(WindowEvent::PointerMoved { position });
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            position
        };
        let release = |position| window.dispatch_event(WindowEvent::PointerReleased { position, button });
        let position = press(0.17, 0.2);
        vote.set_ballot(2);
        render();
        release(position);
        assert_eq!(clicked.take(), None, "a held press cannot vote in the new set");
        let columns = ui.get_vote_columns();
        assert_eq!(columns, if width < 1.18 * height { 2 } else { 3 });
        for i in 0..6 {
            let x = ((i % columns) as f32 + 0.5) / columns as f32;
            let y = 0.11 + 0.66 * ((i / columns) as f32 + 0.5) / (6 / columns) as f32;
            release(press(x, y));
            assert_eq!(clicked.take(), Some((2, i)), "{w}x{h} card {i}");
        }
        for i in 0..5 {
            release(press((i as f32 + 0.5) / 5., 0.85));
            assert_eq!(clicked.take(), Some((2, 6 + i)), "{w}x{h} action {i}");
        }
        vote.set_scores(true);
        render();
        release(press(0.1, 0.03));
        assert_eq!(clicked.take(), Some((2, 10)));
    }
}
