//! Exercise the first-start grid in the game's overlay, without a GPU or game files.
#![cfg(feature = "game")]
use bfe_ui::{GameUi, LanguageModel, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, Rgb8Pixel, SharedString, VecModel};
use std::{cell::Cell, rc::Rc};

struct Host(Rc<MinimalSoftwareWindow>);

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn language_targets_across_themes_and_sizes() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Host(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    let model = ui.global::<LanguageModel>();
    let action = Rc::new(Cell::new(-1));
    let chosen = action.clone();
    model.on_accept(move |i| chosen.set(i));
    let hovered = Rc::new(Cell::new(-1));
    let seen = hovered.clone();
    model.on_hover(move |i| seen.set(i));
    model.set_visible(true);
    let cancelled = Rc::new(Cell::new(false));
    let back = cancelled.clone();
    model.on_cancel(move || back.set(true));
    model.set_back("BACK".into());
    let mut problems = Vec::new();
    let names = ["English", "Français", "Deutsch", "Português", "Español", "Italiano",
        "Polski", "Русский", "Українська", "Türkçe", "ไทย", "한국어", "日本語", "简体中文", "繁體中文"];
    for (look, selected, heading) in [
        ("eternal", 0, "TEXT LANGUAGE"),
        ("bf1", 1, "LANGUE DU TEXTE"),
        ("bf2", 2, "TEXTSPRACHE"),
    ] {
        model.set_heading(heading.into());
        model.set_selected(selected);
        let theme = ui.global::<Theme>();
        theme.set_menu_theme(look.into());
        for (w, h) in [(640, 360), (1280, 800), (3440, 1440)] {
            window.set_size(PhysicalSize::new(w, h));
            theme.set_viewport_width(w as f32);
            theme.set_viewport_height(h as f32);
            for (count, cols, first) in [(3, 1, true), (15, 3, true), (3, 1, false), (15, 3, false)] {
                model.set_first(first);
                cancelled.set(false);
                model.set_names(Rc::new(VecModel::from(names[..count].iter().copied().map(SharedString::from).collect::<Vec<_>>())).into());
                model.set_columns(cols);
                let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
                platform::update_timers_and_animations();
                window.request_redraw();
                assert!(window.draw_if_needed(|r| { r.render(&mut pixels, w as usize); }));
                if let Ok(dir) = std::env::var("BFE_LANGUAGE_SHOTS") {
                    let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
                    for p in pixels { ppm.extend([p.r, p.g, p.b]); }
                    std::fs::write(format!("{dir}/{look}-{w}-{count}-{}.ppm", if first { "first" } else { "options" }), ppm).unwrap();
                }
                // Locate every target down a line through the centre of each column.
                for col in 0..cols {
                    let width = (w as f32 * 0.9).min(900.);
                    let x = w as f32 / 2. + (col - cols / 2) as f32 * width / cols as f32;
                    let mut hits = vec![0; count];
                    let mut previews = vec![false; count];
                    // What a press takes, from the top down: each name once, and nothing else.
                    let mut accepted = vec![-1];
                    for y in (0..h).step_by(5) {
                        let position = LogicalPosition::new(x, y as f32);
                        let button = PointerEventButton::Left;
                        window.dispatch_event(WindowEvent::PointerMoved { position });
                        platform::update_timers_and_animations();
                        let preview = hovered.replace(-1);
                        if preview >= 0 { previews[preview as usize] = true; }
                        window.dispatch_event(WindowEvent::PointerPressed { position, button });
                        window.dispatch_event(WindowEvent::PointerReleased { position, button });
                        let index = action.replace(-1);
                        if index != accepted[accepted.len() - 1] { accepted.push(index); }
                        if index >= 0 { hits[index as usize] += 1; }
                    }
                    accepted.retain(|&i| i >= 0);
                    let column: Vec<i32> = (col..count as i32).step_by(cols as usize).collect();
                    if accepted != column {
                        problems.push(format!("{look} {w}x{h} {count} choices, column {col}: accepted {accepted:?}"));
                    }
                    for i in (col as usize..count).step_by(cols as usize) {
                        if !previews[i] || hits[i] < 5 {
                            problems.push(format!("{look} {w}x{h} {count} choices, {}: hover {}, hits {}", names[i], previews[i], hits[i]));
                        }
                    }
                }
                if cancelled.get() == first {
                    problems.push(format!("{look} {w}x{h} {count} choices, first {first}: Back {}", cancelled.get()));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
