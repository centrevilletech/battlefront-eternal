//! Render the real shell modal without a game, a server or a desktop.
#![cfg(feature = "game")]

use bfe_ui::{GameUi, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, Rgb8Pixel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

struct Offscreen(Rc<MinimalSoftwareWindow>);

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

impl platform::Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

fn advance(frames: usize) {
    for _ in 0..frames {
        NOW.set(NOW.get() + Duration::from_millis(16));
        platform::update_timers_and_animations();
    }
}

fn draw(window: &MinimalSoftwareWindow, w: usize, h: usize) -> Vec<Rgb8Pixel> {
    let mut pixels = vec![Rgb8Pixel::default(); w * h];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w);
    }));
    pixels
}

#[derive(Debug)]
struct Bounds {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

// The focus fill is orange in Eternal and 2004, red in 2005.
fn highlight(pixels: &[Rgb8Pixel], w: usize) -> Bounds {
    let mut b = Bounds {
        left: w,
        top: pixels.len() / w,
        right: 0,
        bottom: 0,
    };
    for (i, p) in pixels.iter().enumerate() {
        // Include the light end of the gradient (#ffbe55), but not the
        // dim accent stripe on an unselected Eternal button.
        if p.r > 180 && p.b < 128 && p.r.saturating_sub(p.g) > 40 {
            b.left = b.left.min(i % w);
            b.right = b.right.max(i % w);
            b.top = b.top.min(i / w);
            b.bottom = b.bottom.max(i / w);
        }
    }
    assert!(b.right > b.left && b.bottom > b.top, "no focus fill");
    b
}

#[test]
fn popup_actions_fit_the_panel_and_click_in_order_after_resize() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_shell_visible(true);
    ui.set_render_pass(2); // Only the modal layer, on black.
    ui.set_replays_open(true); // Hide the unrelated theme picker in this layer.
    ui.set_popup_open(true);
    ui.set_popup_message("Other players can keep playing after you close the app.".into());
    let activated = Rc::new(Cell::new(None));
    let hit = activated.clone();
    ui.on_popup_button_activated(move |index| hit.set(Some(index)));
    let theme = ui.global::<Theme>();
    let suffix = Rc::new(Cell::new("A"));
    let end = suffix.clone();
    theme.on_localized_label(move |label| match label.as_str() {
        "Keep server running" => "Laisser le serveur en marche pour les autres joueurs".into(),
        "Stop server and quit" => "Arrêter le serveur et quitter l’application".into(),
        "Cancel" => format!(
            "Annuler la fermeture et continuer à jouer avec les autres participants du groupe {}",
            end.get()
        )
        .into(),
        _ => "".into(),
    });
    // Keep the popup open across changes of size, scale, language and look.
    for (w, h, scale, look, count, french, stacked) in [
        (1920, 1080, 1., "eternal", 3, false, false),
        (800, 600, 1., "eternal", 3, false, false),
        (480, 360, 1., "eternal", 3, false, true),
        (480, 360, 1., "bf1", 3, false, true),
        (1280, 720, 1., "bf2", 3, false, false),
        (1920, 1080, 1.5, "bf1", 3, false, false),
        (960, 720, 2., "bf2", 3, true, true),
        (640, 360, 1., "eternal", 2, false, false),
        (640, 360, 1., "bf2", 1, false, false),
    ] {
        let case = format!("{look} {w}x{h} at {scale}x, {count} actions");
        theme.set_menu_theme(look.into());
        theme.set_scale_factor(scale);
        theme.set_text_language(if french { "fr" } else { "en" }.into());
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(w as u32, h as u32));
        let [first, middle, last] = match count {
            3 => ["Keep server running", "Stop server and quit", "Cancel"],
            2 => ["YES", "", "NO"],
            _ => ["OK", "", ""],
        };
        ui.set_popup_accept_label(first.into());
        ui.set_popup_middle_label(middle.into());
        ui.set_popup_cancel_label(last.into());
        let mut previous: Option<Bounds> = None;
        for index in 0..count {
            // This is the selection the shell projects for keyboard and pad navigation.
            theme.set_keyboard_nav(true);
            ui.set_popup_selected_button(index);
            let _ = draw(&window, w, h);
            advance(40);
            let pixels = draw(&window, w, h);
            let b = highlight(&pixels, w);
            // Measure the centered panel above the actions so a protruding
            // Cancel cannot itself be mistaken for the right border.
            let top = pixels
                .chunks_exact(w)
                .position(|row| row[w / 2].b != 0)
                .unwrap();
            let right = pixels
                .chunks_exact(w)
                .nth(top + (16. * scale) as usize)
                .unwrap()
                .iter()
                .rposition(|p| p.b != 0)
                .unwrap();
            let pad = (4. * scale) as usize;
            // The software renderer ignores scale transforms. Allow for the
            // 2005 button growing to 103% around its center on the GPU.
            let focus_edge = |span: usize| {
                if look == "bf2" {
                    (3 * span).div_ceil(200)
                } else {
                    0
                }
            };
            let inset_x = pad + focus_edge(b.right - b.left + 1);
            let inset_y = pad + focus_edge(b.bottom - b.top + 1);
            assert!(
                top > 0
                    && right < w - 1
                    && b.left >= w - 1 - right + inset_x
                    && b.right + inset_x <= right
                    && b.top >= top + inset_y
                    && b.bottom + inset_y < h - top,
                "{case} action {index}: {b:?}, panel top {top}, right {right}"
            );
            if let Some(prev) = previous {
                if stacked {
                    assert!(prev.bottom < b.top, "{case}: {prev:?}, {b:?}");
                } else {
                    assert!(prev.right < b.left, "{case}: {prev:?}, {b:?}");
                }
            }
            if french && index == 2 {
                assert!(
                    (b.bottom - b.top) as f32 > 36. * scale,
                    "expected a wrapped Cancel"
                );
                // Changing only the last letter must change the lower line of ink.
                suffix.set("B");
                theme.set_text_language("en".into());
                theme.set_text_language("fr".into());
                let changed = draw(&window, w, h);
                assert!(
                    ((b.top + b.bottom) / 2..b.bottom).any(|y| {
                        let line = y * w + b.left..y * w + b.right;
                        pixels[line.clone()] != changed[line]
                    }),
                    "the end of Cancel was clipped"
                );
            }
            theme.set_keyboard_nav(false);
            let click = |x: usize| {
                let position = LogicalPosition::new(
                    x as f32 / scale,
                    (b.top + b.bottom) as f32 / (2. * scale),
                );
                let button = PointerEventButton::Left;
                window.dispatch_event(WindowEvent::PointerMoved { position });
                window.dispatch_event(WindowEvent::PointerPressed { position, button });
                advance(10);
                window.dispatch_event(WindowEvent::PointerReleased { position, button });
                advance(2);
                activated.take()
            };
            assert_eq!(click((b.left + b.right) / 2), Some(index), "{case}");
            assert_eq!(
                click(b.right - (b.right - b.left) / 10),
                Some(index),
                "{case}"
            );
            assert_eq!(click(right - 1), None, "{case}: click at panel edge");
            previous = Some(b);
        }
    }
}

#[test]
fn a_short_window_keeps_pause_and_fake_console_rows_between_the_title_and_back() {
    use bfe_ui::{BattleModel, BattlePauseActionModel};
    use slint::{ModelRc, VecModel};

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    window.set_size(PhysicalSize::new(640, 360));
    let theme = ui.global::<Theme>();
    theme.set_keyboard_nav(true);
    let battle = ui.global::<BattleModel>();
    battle.set_pause_open(true);
    let labels = [
        "SUBMIT BUG REPORT", "RESUME GAME", "OPTIONS", "FREE CAMERA", "FAKE CONSOLE",
        "RESPAWN", "RESTART MISSION", "QUIT", "EXIT TO WINDOWS",
    ];
    let rows = |selected: Option<usize>| {
        battle.set_console_focus(selected.map_or(-1, |i| i as i32));
        battle.set_pause_main_rows(ModelRc::new(VecModel::from(
            labels.iter().enumerate().map(|(i, label)| BattlePauseActionModel {
                label: (*label).into(),
                enabled: true,
                highlighted: Some(i) == selected,
                ..Default::default()
            }).collect::<Vec<_>>(),
        )));
        draw(&window, 640, 360);
        advance(50);
        draw(&window, 640, 360)
    };
    let check = |look: &str, page: &str, count| {
        battle.set_pause_subscreen(page.into());
        let plain = rows(None);
        if look == "eternal" && page == "main" {
            // The closed theme picker occupies the first 36 pixels. The
            // centered white title must begin below it even with nine rows.
            assert!(plain.as_chunks::<640>().0.iter().take(36).all(|row| {
                row[240..345].iter().all(|p| p.r < 200 || p.g < 200 || p.b < 200)
            }));
        }
        let mut previous = 39;
        for index in 0..count {
            let focused = rows(Some(index));
            let mut changed = plain.as_chunks::<640>().0.iter().zip(focused.as_chunks::<640>().0)
                .enumerate().filter_map(|(y, (a, b))| (a[320] != b[320]).then_some(y));
            let top = changed.next().expect("no focus");
            let bottom = changed.next_back().unwrap();
            assert!(top > previous && bottom < 307, "{look} {page} row {index} at {top}..{bottom}");
            previous = bottom;
        }
    };
    for look in ["eternal", "bf1", "bf2"] {
        theme.set_menu_theme(look.into());
        check(look, "main", labels.len());
        battle.set_console_health(true); // Enable APPLY AND RESUME.
        check(look, "console", 6);
    }
}
