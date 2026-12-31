#![cfg(feature = "game")]

use bfe_ui::{GameUi, Theme, VoteButton, VoteCard, VoteModel};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::{cell::{Cell, RefCell}, rc::Rc};

struct Offscreen;
thread_local! {
    // Slint keeps one platform for each thread, and one thread can run every test here.
    static NEXT_WINDOW: Cell<Option<Rc<MinimalSoftwareWindow>>> = {
        slint::platform::set_platform(Box::new(Offscreen)).unwrap();
        const { Cell::new(None) }
    };
}
impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT_WINDOW.take().expect("the test page has a window"))
    }
}

fn page() -> (GameUi, Rc<MinimalSoftwareWindow>) {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    // `with`, not `set`: setting the cell directly would skip installing the platform.
    NEXT_WINDOW.with(|next| next.set(Some(window.clone())));
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    (ui, window)
}

#[test]
fn vote_grid_keeps_clicks_and_results_separate_across_refresh_and_resize() {
    let (ui, window) = page();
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

/// The menus' own dictionaries, so a longer translation is measured here too.
const LANGUAGES: [(&str, &str); 3] = [
    ("en", ""),
    ("de", include_str!("../../bfe-client/src/app/catalogue-de.json")),
    ("fr", include_str!("../../bfe-client/src/app/catalogue-fr.json")),
];

fn translated(catalogue: &str, text: &str) -> String {
    let key = format!("\"{text}\": \"");
    let Some(at) = catalogue.find(&key) else {
        assert!(catalogue.is_empty(), "missing translation for {text}");
        return text.into();
    };
    catalogue[at + key.len()..].split('"').next().unwrap().into()
}

/// The same letters with the last two different neighbors exchanged. It is as wide
/// as `text`, and draws the same picture when an ellipsis hides the end.
fn other_end(text: &str) -> String {
    let mut letters: Vec<char> = text.chars().collect();
    let at = (1..letters.len())
        .rev()
        .find(|&i| letters[i] != letters[i - 1] && !letters[i].is_whitespace() && !letters[i - 1].is_whitespace())
        .unwrap();
    letters.swap(at - 1, at);
    letters.into_iter().collect()
}

/// Left, top, right and bottom of what differs between two pictures.
fn changed(a: &[Rgb8Pixel], b: &[Rgb8Pixel], width: usize) -> Option<[usize; 4]> {
    a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b).fold(None, |found, (i, _)| {
        let (x, y) = (i % width, i / width);
        let [left, top, right, bottom] = found.unwrap_or([x, y, x, y]);
        Some([left.min(x), top.min(y), right.max(x), bottom.max(y)])
    })
}

/// `BFE_SAVE_PICTURES=<folder>` keeps what the layout test drew, for a person to look at.
fn save_picture(name: &str, w: u32, h: u32, pixels: &[Rgb8Pixel]) {
    if let Some(folder) = std::env::var_os("BFE_SAVE_PICTURES") {
        std::fs::create_dir_all(&folder).unwrap();
        let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
        bytes.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(std::path::Path::new(&folder).join(format!("{name}.ppm")), bytes).unwrap();
    }
}

#[test]
fn vote_text_is_never_cut_off_with_six_cards_and_five_controls() {
    let (ui, window) = page();
    let vote = ui.global::<VoteModel>();
    let theme = ui.global::<Theme>();
    let language = Rc::new(Cell::new(""));
    let current = language.clone();
    theme.on_localized_label(move |text| {
        let catalogue = current.get();
        if catalogue.contains(&format!("\"{text}\": ")) { translated(catalogue, &text).into() } else { "".into() }
    });
    ui.set_gameplay(true);
    vote.set_active(true);
    vote.set_seconds(12);
    theme.set_keyboard_nav(true);
    // Every line that does not fit, so one run names them all.
    let faults = RefCell::new(Vec::new());
    for (name, catalogue) in LANGUAGES {
        let say = |text: &str| translated(catalogue, text);
        // The rules as the next battle is announced with a hosts' optional rule on.
        let aim = if name == "en" { "Controller Aim Assist" } else if name == "de" { "Controller-Zielhilfe" } else { "Aide à la visée manette" };
        let (on, first) = (say("On"), say("First to"));
        let (heroes_on, heroes_off) = (say("Heroes on"), say("Heroes off"));
        // Synthetic names at the longest a host may enter.
        let rows: [[String; 4]; 6] = [
            ["Freight yard".into(), "BFII · GCW · Conquest".into(), format!("{heroes_off} · {aim}: {on}"), "Evening shift".into()],
            ["The long way around the freight yard end".into(), "BFII · GCW · Conquest".into(), format!("{heroes_on} · {aim}: {on}"), "Infantry only, no ships here".into()],
            ["Freight yard".into(), format!("BF · CW · Conquest · {aim}: {on}"), "CIS".into(), "Short".into()],
            ["Freight yard at night".into(), "BFII · CW · 1-flag CTF".into(), format!("{first} 100000 · {aim}: {on}"), "First of many evenings here".into()],
            ["Great Hammerworks Maintenance Room Twelve".chars().take(40).collect(), "BFII · GCW · Team Deathmatch".into(), format!("{aim}: {on}"), "MMMMMMMMMMMMMMMMMMMMMMMMMMMO".into()],
            ["WMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWM".into(), "BFII · GCW · Last Man Standing".into(), heroes_off.clone(), "Yard".into()],
        ];
        let cards = |edit: Option<(usize, usize)>| {
            let rows: Vec<_> = rows.iter().enumerate().map(|(card, texts)| {
                let text = |line: usize| if edit == Some((card, line)) { other_end(&texts[line]) } else { texts[line].clone() }.into();
                VoteCard { title: text(0), battle: text(1), rule: text(2), label: text(3), votes: 256, ..Default::default() }
            }).collect();
            vote.set_cards(ModelRc::new(VecModel::from(rows)));
        };
        let labels = [
            format!("{} (2\u{a0}{})", say("Other Scenarios"), say("left")),
            say("Play Again"), say("Random"), say("Abstain"), say("Scoreboard"),
        ];
        let buttons = |edit: Option<usize>| {
            let rows: Vec<_> = labels.iter().enumerate().map(|(i, label)| VoteButton {
                label: if edit == Some(i) { other_end(label) } else { label.clone() }.into(),
                votes: if i < 3 { 256 } else { -1 }, slot: 6 + i as i32,
            }).collect();
            vote.set_buttons(ModelRc::new(VecModel::from(rows)));
        };
        for (w, h, look) in [
            (640u32, 360u32, "eternal"), (640, 360, "bf1"), (640, 360, "bf2"),
            (640, 720, "eternal"), (1280, 720, "eternal"), (1280, 720, "bf2"),
        ] {
            ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
            window.set_size(PhysicalSize::new(w, h));
            theme.set_viewport_width(w as f32);
            theme.set_viewport_height(h as f32);
            theme.set_menu_theme(look.into());
            // Flip the flags so every caption is read again.
            language.set(catalogue);
            theme.set_german_text(false);
            theme.set_french_text(false);
            theme.set_german_text(name == "de");
            theme.set_french_text(name == "fr");
            let render = || {
                let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
                window.request_redraw();
                assert!(window.draw_if_needed(|renderer| { renderer.render(&mut pixels, w as usize); }));
                pixels
            };
            let (width, height) = (w as f32, h as f32);
            let columns = ui.get_vote_columns() as usize;
            let span = (width * 0.94).min(height * 1.85);
            let edge = (width - span) / 2.;
            let inside = |what: &str, seen: Option<[usize; 4]>, [x, y, wide, high]: [f32; 4]| {
                let fault = match seen {
                    None => "is cut off",
                    Some([left, top, right, bottom]) if (left as f32) < x || right as f32 > x + wide
                        || (top as f32) < y || bottom as f32 > y + high => "leaves its place",
                    Some([_, top, _, bottom]) if bottom - top < 4 => "is too small to read",
                    _ => return,
                };
                faults.borrow_mut().push(format!("{name} {w}x{h} {look}: the end of {what} {fault} {seen:?}"));
            };
            for recorded in [0, 6] {
                vote.set_scores(false);
                vote.set_cursor(recorded);
                vote.set_recorded(recorded);
                cards(None);
                buttons(None);
                let whole = render();
                save_picture(&format!("ballot-{name}-{w}x{h}-{look}-{recorded}"), w, h, &whole);
                for card in 0..6 {
                    let cell = [span / columns as f32, height * 0.66 / (6 / columns) as f32];
                    let place = [edge + (card % columns) as f32 * cell[0], height * 0.11 + (card / columns) as f32 * cell[1], cell[0] + 4., cell[1] + 4.];
                    for (line, text) in rows[card].iter().enumerate() {
                        cards(Some((card, line)));
                        inside(&format!("card {card} {text:?}"), changed(&whole, &render(), w as usize), place);
                    }
                }
                cards(None);
                for (i, label) in labels.iter().enumerate() {
                    buttons(Some(i));
                    let place = [edge + i as f32 * span / 5., height * 0.79, span / 5. + 4., height * 0.13];
                    inside(&format!("control {label:?}"), changed(&whole, &render(), w as usize), place);
                }
                buttons(None);
            }
            // The way back to the ballot, over the results.
            vote.set_scores(true);
            save_picture(&format!("return-{name}-{w}x{h}-{look}"), w, h, &render());
        }
    }
    let faults = faults.into_inner();
    assert!(faults.is_empty(), "{} texts do not fit:\n{}", faults.len(), faults.join("\n"));
}
