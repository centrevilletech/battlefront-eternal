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

/// Count the height of the changed pixels in a single card, button or hint.
/// One frame can check the same line on every card without redrawing the page.
fn changed_height(a: &[Rgb8Pixel], b: &[Rgb8Pixel], width: usize, [x, y, w, h]: [f32; 4]) -> usize {
    let left = x.ceil() as usize;
    let right = ((x + w) as usize).min(width);
    let mut rows = (y.ceil() as usize..((y + h) as usize).min(a.len() / width)).filter(|row| {
        let start = row * width;
        a[start + left..start + right] != b[start + left..start + right]
    });
    let Some(top) = rows.next() else { return 0 };
    rows.next_back().unwrap_or(top) - top + 1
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
    vote.set_seconds(8);
    theme.set_keyboard_nav(true);
    // Every line that does not fit, so one run names them all.
    let faults = RefCell::new(Vec::new());
    for (name, catalogue) in LANGUAGES {
        let say = |text: &str| translated(catalogue, text);
        let aim = say("Controller Aim Assist");
        let (on, first) = (say("On"), say("First to"));
        let (heroes_on, heroes_off) = (say("Heroes on"), say("Heroes off"));
        // Synthetic names at the longest a host may enter.
        let rows: [[String; 4]; 6] = [
            ["Freight yard".into(), "BFII · GCW · Conquest".into(), format!("{heroes_off} · {aim}: {on}"), "Evening shift".into()],
            ["The long way around the freight yard end".into(), "BFII · GCW · Conquest".into(), format!("{heroes_on} · {aim}: {on}"), "Infantry only, no ships here".into()],
            ["Freight yard".into(), "BF · CW · Conquest".into(), format!("CIS · {aim}: {on}"), "Short".into()],
            ["Freight yard at night".into(), "BFII · CW · 1-flag CTF".into(), format!("{first} 100000 · {aim}: {on}"), "First of many evenings here".into()],
            ["Great Hammerworks Maintenance Room Twelve".chars().take(40).collect(), "BFII · GCW · Team Deathmatch".into(), format!("{aim}: {on}"), "MMMMMMMMMMMMMMMMMMMMMMMMMMMO".into()],
            ["WMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWMWM".into(), "BFII · GCW · Last Man Standing".into(), heroes_off.clone(), "Yard".into()],
        ];
        let cards = |edit: Option<usize>| {
            let rows: Vec<_> = rows.iter().map(|texts| {
                let text = |line: usize| if edit == Some(line) { other_end(&texts[line]) } else { texts[line].clone() }.into();
                VoteCard { title: text(0), battle: text(1), rule: text(2), label: text(3), votes: 256, ..Default::default() }
            }).collect();
            vote.set_cards(ModelRc::new(VecModel::from(rows)));
        };
        let labels = [
            format!("{} (2\u{a0}{})", say("Other Scenarios"), say("left")),
            say("Play Again"), say("Random"), say("Abstain"), say("Scoreboard"),
        ];
        let buttons = |edit: bool| {
            let rows: Vec<_> = labels.iter().enumerate().map(|(i, label)| VoteButton {
                label: if edit { other_end(label) } else { label.clone() }.into(),
                votes: if i < 3 { 256 } else { -1 }, slot: 6 + i as i32,
            }).collect();
            vote.set_buttons(ModelRc::new(VecModel::from(rows)));
        };
        for (w, h, look) in [
            (640u32, 360u32, "eternal"), (640, 360, "bf1"), (640, 360, "bf2"),
            (640, 720, "eternal"), (1280, 720, "eternal"), (1280, 720, "bf2"), (1920, 1080, "eternal"),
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
            let verify = |what: &str, a: &[Rgb8Pixel], b: &[Rgb8Pixel], place| {
                let pixels = changed_height(a, b, w as usize, place);
                if pixels < 5 {
                    faults.borrow_mut().push(format!("{name} {w}x{h} {look}: the end of {what} changed only {pixels} pixels in height"));
                }
            };
            theme.set_controller_confirm("".into());
            for recorded in [0, 6] {
                vote.set_scores(false);
                vote.set_cursor(recorded);
                vote.set_recorded(recorded);
                cards(None);
                buttons(false);
                let whole = render();
                save_picture(&format!("ballot-{name}-{w}x{h}-{look}-{recorded}"), w, h, &whole);
                let cw = span / columns as f32;
                let ch = height * 0.66 / (6 / columns) as f32;
                for line in 0..4 {
                    cards(Some(line));
                    let altered = render();
                    for (i, row) in rows.iter().enumerate() {
                        let place = [edge + (i % columns) as f32 * cw, height * 0.11 + (i / columns) as f32 * ch, cw, ch];
                        verify(&row[line], &whole, &altered, place);
                    }
                }
                cards(None);
                buttons(true);
                let altered = render();
                for (i, label) in labels.iter().enumerate() {
                    let place = [edge + i as f32 * span / 5., height * 0.79, span / 5., height * 0.13];
                    verify(label, &whole, &altered, place);
                }
                buttons(false);
            }
            // Confirm that the return hint actually draws the selected controller glyph.
            vote.set_scores(true);
            theme.set_controller_confirm("A".into());
            vote.set_pad_toggle("X".into());
            let pad = render();
            save_picture(&format!("return-{name}-{w}x{h}-{look}"), w, h, &pad);
            vote.set_pad_toggle("Y".into());
            verify("return hint", &pad, &render(), [0., 0., width * 0.33, height * 0.075]);
            // The winner, and under it how long it still takes.
            vote.set_scores(false);
            vote.set_won(true);
            vote.set_cards(ModelRc::new(VecModel::from(vec![VoteCard {
                title: "Freight yard at night".into(), battle: "BFII · GCW · Conquest".into(), votes: -1, ..Default::default()
            }])));
            let status = format!("{} 3", say("NEXT BATTLE IN"));
            vote.set_next_status(status.as_str().into());
            let won = render();
            save_picture(&format!("won-{name}-{w}x{h}-{look}"), w, h, &won);
            vote.set_next_status(other_end(&status).as_str().into());
            verify("the winner's countdown", &won, &render(), [0., height * 0.92, width, height * 0.08]);
            vote.set_won(false);
        }
    }
    let faults = faults.into_inner();
    assert!(faults.is_empty(), "{} texts do not fit:\n{}", faults.len(), faults.join("\n"));
}
