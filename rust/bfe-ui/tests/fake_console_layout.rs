//! The pause menu with both offline tools, and the Fake Console page: every row stays clear of the
//! title and BACK, and a click reaches the row under it, in each look, language and window size.
//! Set BFE_SAVE_PICTURES to a folder to keep the pages as PPM files.
#![cfg(feature = "game")]

use bfe_ui::{BattleModel, BattlePauseActionModel, GameUi, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const GERMAN: &str = include_str!("../../bfe-client/src/app/catalogue-de.json");
const FRENCH: &str = include_str!("../../bfe-client/src/app/catalogue-fr.json");
const ROWS: [&str; 9] = [
    "SUBMIT BUG REPORT", "RESUME GAME", "OPTIONS", "FREE CAMERA", "FAKE CONSOLE",
    "RESPAWN", "RESTART MISSION", "QUIT", "EXIT TO WINDOWS",
];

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

/// The catalogue keeps one entry on a line.
fn words<'a>(catalogue: &'a str, key: &str) -> Option<&'a str> {
    let start = format!("  \"{key}\": \"");
    catalogue.lines().find_map(|line| line.strip_prefix(&start)?.trim_end_matches(',').strip_suffix('"'))
}

fn draw(window: &MinimalSoftwareWindow, (w, h): (u32, u32)) -> Vec<Rgb8Pixel> {
    advance(50);
    let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w as usize);
    }));
    pixels
}

fn keep(name: &str, (w, h): (u32, u32), pixels: &[Rgb8Pixel]) {
    let Some(dir) = std::env::var_os("BFE_SAVE_PICTURES") else { return };
    let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
    bytes.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), bytes).unwrap();
}

/// The first and last line that differ, from line `start` on.
fn changed_lines(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32, start: usize) -> Option<(usize, usize)> {
    let lines = a.chunks_exact(w as usize).zip(b.chunks_exact(w as usize)).enumerate().skip(start)
        .filter_map(|(y, (a, b))| (a != b).then_some(y));
    lines.fold(None, |span, y| Some((span.map_or(y, |(first, _)| first), y)))
}

fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn pause_and_fake_console_rows_fit_and_take_clicks_in_every_language() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let catalogue = Rc::new(Cell::new(""));
    let theme = ui.global::<Theme>();
    theme.on_localized_label({
        let catalogue = catalogue.clone();
        move |text| words(catalogue.get(), &text).unwrap_or_default().into()
    });
    let battle = ui.global::<BattleModel>();
    battle.set_pause_open(true);
    let clicks = Rc::new(RefCell::new(Vec::new()));
    battle.on_pause_row_activated({ let c = clicks.clone(); move |i| c.borrow_mut().push(("main", i)) });
    battle.on_console_row({ let c = clicks.clone(); move |i, on| if on { c.borrow_mut().push(("console", i)) } });
    battle.on_pause_back_activated({ let c = clicks.clone(); move || c.borrow_mut().push(("back", 0)) });

    let light = |page: &str, row: Option<usize>| {
        battle.set_console_focus(row.map_or(-1, |i| i as i32));
        if page == "main" {
            battle.set_pause_main_rows(ModelRc::new(VecModel::from(
                ROWS.iter().enumerate().map(|(i, label)| BattlePauseActionModel {
                    label: (*label).into(), enabled: true, highlighted: row == Some(i), ..Default::default()
                }).collect::<Vec<_>>(),
            )));
        }
    };
    let mut wrong = Vec::new();
    // The larger windows take long to draw in software and only leave more room.
    let large = [(800, 600), (1280, 720), (1920, 1080), (3440, 1440)];
    let large = if std::env::var_os("BFE_SAVE_PICTURES").is_some() { &large[..] } else { &[] };
    for &size in [(640, 360)].iter().chain(large) {
        let (w, h) = size;
        window.set_size(PhysicalSize::new(w, h));
        theme.set_viewport_width(w as f32);
        theme.set_viewport_height(h as f32);
        for look in ["eternal", "bf1", "bf2"] {
            theme.set_menu_theme(look.into());
            // Every label is one line, so the rows lie where they do in English.
            let mut places = [Vec::new(), Vec::new()];
            for (tag, text) in [("en", ""), ("de", GERMAN), ("fr", FRENCH)] {
                catalogue.set(text);
                theme.set_german_text(false);
                theme.set_french_text(false);
                theme.set_german_text(tag == "de");
                theme.set_french_text(tag == "fr");
                for (at, (page, count)) in [("main", ROWS.len()), ("console", 6)].into_iter().enumerate() {
                    let name = format!("{page}_{look}_{tag}_{w}x{h}");
                    battle.set_pause_subscreen(page.into());
                    // Health on: it enables APPLY AND RESUME and shows the longer note.
                    battle.set_console_health(page == "console");
                    light(page, None);
                    let plain = draw(&window, size);
                    // The theme picker's strip ends at 36. White in it left of the picker is the title.
                    if w == 640 && plain.as_chunks::<640>().0.iter().take(36)
                        .any(|row| row[240..345].iter().any(|p| p.r >= 200 && p.g >= 200 && p.b >= 200))
                    {
                        wrong.push(format!("{name}: the title reaches the theme picker"));
                    }
                    let spans = &mut places[at];
                    for row in if tag == "en" { 0..count } else { 1..2 } {
                        light(page, Some(row));
                        let lit = draw(&window, size);
                        if row == 1 { keep(&name, size, &lit); }
                        let x = w as usize / 2;
                        let mut changed = plain.chunks_exact(w as usize).zip(lit.chunks_exact(w as usize))
                            .enumerate().filter_map(|(y, (a, b))| (a[x] != b[x]).then_some(y));
                        let top = changed.next().expect("no focus");
                        let place = (top, changed.next_back().unwrap());
                        if tag == "en" { spans.push(place); } else if spans[row] != place {
                            wrong.push(format!("{name}: row {row} at {place:?}, in English {:?}", spans[row]));
                        }
                    }
                    light(page, None);
                    battle.set_pause_back_focused(true);
                    let lit = draw(&window, size);
                    let (back, back_end) = changed_lines(&plain, &lit, w, 0).expect("no BACK focus");
                    let left = (0..w as usize).find(|x| (back..=back_end).any(|y| {
                        let at = y * w as usize + x;
                        plain[at] != lit[at]
                    })).unwrap();
                    battle.set_pause_back_focused(false);
                    // The two notes differ, so what changes under the last row is the note itself.
                    if page == "console" {
                        battle.set_console_health(false);
                        let note = changed_lines(&plain, &draw(&window, size), w, spans[count - 1].1 + 2);
                        battle.set_console_health(true);
                        if note.is_none_or(|(_, bottom)| bottom >= back) {
                            wrong.push(format!("{name}: the note at {note:?}, BACK from {back}"));
                        }
                    }
                    if spans.windows(2).any(|s| s[0].1 >= s[1].0) || spans[count - 1].1 >= back {
                        wrong.push(format!("{name}: rows at {spans:?}"));
                    }
                    for (row, &(top, bottom)) in spans.iter().enumerate() {
                        click(&window, w as f32 / 2., (top + bottom) as f32 / 2.);
                        // A changed choice builds the rows again: the next click must still land.
                        battle.set_console_ammo(row % 2 == 0);
                        advance(1);
                        let got = clicks.take();
                        if got != [(page, row as i32)] { wrong.push(format!("{name}: click on row {row} gave {got:?}")); }
                    }
                    battle.set_console_ammo(false);
                    click(&window, left as f32 + 30., (back + back_end) as f32 / 2.);
                    // Leave no hover behind for the next page.
                    window.dispatch_event(WindowEvent::PointerExited);
                    let got = clicks.take();
                    if got != [("back", 0)] { wrong.push(format!("{name}: click on BACK gave {got:?}")); }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
