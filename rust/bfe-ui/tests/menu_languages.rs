//! Translated labels in the menus, set up as the client does for a language. A label is whole
//! when a change of its last letter shows; the places below are the ones that once cut words.
//! Three languages run by default, each at one size; `BFE_FULL_L10N=1` runs every language in
//! every look and size, `BFE_FULL_L10N=fr` one of them. One test: the display language belongs to the whole process.
#![cfg(feature = "game")]

use bfe_ui::{
    BrowserRowItem, GameUi, HostLine, IaModel, ListEntry, MpModel, OptionKind, OptionsModel,
    OptionsRowItem, PickTick, Theme,
};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, ModelRc, PhysicalSize, Rgb8Pixel, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[path = "layout/catalogues.rs"]
mod catalogues;
use catalogues::{real_lookup, REAL_LANGS};

struct Host(Rc<MinimalSoftwareWindow>);
thread_local!(static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) });

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn words(items: &[String]) -> ModelRc<SharedString> {
    list(items.iter().map(SharedString::from).collect())
}

fn cells(items: &[String]) -> ListEntry {
    ListEntry { cells: words(items), ..Default::default() }
}

fn tick(label: String) -> PickTick {
    PickTick { label: label.into(), ticked: true, playable: true }
}

/// Pixel bounds: left, top, right, bottom.
type Bounds = (usize, usize, usize, usize);

struct Stage {
    ui: GameUi,
    window: Rc<MinimalSoftwareWindow>,
    lang: Rc<Cell<u8>>,
    changed: Rc<RefCell<(String, String)>>,
    size: Cell<(u32, u32, f32)>,
}

impl Stage {
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        platform::set_platform(Box::new(Host(window.clone()))).unwrap();
        let ui = GameUi::new().unwrap();
        bfe_ui::configure(&ui, |_| {});
        let stage = Self { ui, window, lang: Default::default(), changed: Default::default(), size: Default::default() };
        let (lang, changed) = (stage.lang.clone(), stage.changed.clone());
        stage.ui.global::<Theme>().on_localized_label(move |key| {
            if *key == *changed.borrow().0 {
                return changed.borrow().1.as_str().into();
            }
            real_lookup(lang.get(), &key).unwrap_or_default().into()
        });
        stage
    }

    /// The same steps the client takes when a language is chosen.
    fn open(&self, lang: u8, look: &str, size: (u32, u32, f32)) {
        let code = REAL_LANGS[usize::from(lang - 10)];
        self.lang.set(lang);
        self.size.set(size);
        bfe_text::set_language(code);
        bfe_ui::follow_language(&self.ui);
        let (w, h, scale) = size;
        self.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        self.window.set_size(PhysicalSize::new(w, h));
        let theme = self.ui.global::<Theme>();
        theme.on_format_label(move |text, upper| bfe_ui::format_label(&text, upper, code).into());
        theme.set_menu_theme(look.into());
        theme.set_viewport_width(w as f32 / scale);
        theme.set_viewport_height(h as f32 / scale);
        theme.set_scale_factor(scale);
        self.ui.set_shell_visible(true);
        self.refresh();
    }

    fn refresh(&self) {
        let theme = self.ui.global::<Theme>();
        theme.set_text_language("".into());
        theme.set_text_language(REAL_LANGS[usize::from(self.lang.get() - 10)].into());
    }

    /// What the client puts in a model for an English text.
    fn tr(&self, key: &str) -> String {
        let changed = self.changed.borrow();
        if key == changed.0 { changed.1.clone() } else { real_lookup(self.lang.get(), key).unwrap_or_else(|| key.into()) }
    }

    fn draw(&self) -> Vec<Rgb8Pixel> {
        for _ in 0..8 {
            NOW.set(NOW.get() + Duration::from_millis(200));
            platform::update_timers_and_animations();
        }
        self.still()
    }

    /// Draws without letting time pass: a text field's caret blinks.
    fn still(&self) -> Vec<Rgb8Pixel> {
        platform::update_timers_and_animations();
        let (w, h, _) = self.size.get();
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        self.window.request_redraw();
        assert!(self.window.draw_if_needed(|r| { r.render(&mut pixels, w as usize); }));
        pixels
    }

    fn difference(&self, a: &[Rgb8Pixel], b: &[Rgb8Pixel]) -> Option<Bounds> {
        let w = self.size.get().0 as usize;
        a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b).fold(None, |found: Option<Bounds>, (i, _)| {
            let (x, y) = (i % w, i / w);
            let (l, t, r, b) = found.unwrap_or((x, y, x, y));
            Some((l.min(x), t.min(y), r.max(x), b.max(y)))
        })
    }

    fn with(&self, key: &str, text: String, scene: &dyn Fn(&Stage)) -> Vec<Rgb8Pixel> {
        *self.changed.borrow_mut() = (key.into(), text);
        scene(self);
        self.refresh();
        let pixels = self.still();
        *self.changed.borrow_mut() = Default::default();
        pixels
    }

    /// The label with another last letter, one that differs over its whole height.
    fn other_end(&self, key: &str) -> String {
        let mut text: Vec<char> = self.tr(key).chars().collect();
        let last = text.iter().rposition(|c| c.is_alphanumeric()).unwrap();
        text[last] = if "OQCGD0ОСЮoqcgdосю".contains(text[last]) { 'X' } else { 'O' };
        text.into_iter().collect()
    }

    /// Draws the scene, then each label in it with its last letter changed: a complaint when nothing did, it
    /// reaches the window's edge, or its capitals are under 5 pixels (an 8 pixel letter's).
    fn check(&self, problems: &mut Vec<String>, name: &str, scene: &dyn Fn(&Stage), keys: &[&str]) {
        scene(self);
        self.refresh();
        self.draw(); // A screen shown for the first time builds itself on this frame.
        let plain = self.draw();
        if self.difference(&plain, &self.with("", "".into(), scene)).is_some() {
            problems.push(format!("{name}: the scene with {} differs from itself, so nothing in it is checked", keys[0]));
        }
        let (w, h, scale) = self.size.get();
        let case = format!("{name} {} {w}x{h}", REAL_LANGS[usize::from(self.lang.get() - 10)]);
        for key in keys {
            let Some(at) = self.difference(&plain, &self.with(key, self.other_end(key), scene)) else {
                problems.push(format!("{case}: {key} is cut"));
                continue;
            };
            if at.0 < 2 || at.1 < 2 || at.2 + 2 >= w as usize || at.3 + 2 >= h as usize {
                problems.push(format!("{case}: {key} leaves the window at {at:?}"));
            }
            if ((at.3 + 1 - at.1) as f32) < 5. * scale {
                problems.push(format!("{case}: {key} is too small at {at:?}"));
            }
        }
        scene(self);
        self.refresh();
    }
}

const LABELS: [&str; 3] = ["CONTROLLER AIM ASSIST", "FIRST PERSON VIEW", "RELAY WHEN NEEDED"];

fn option_rows(s: &Stage) {
    s.ui.set_active_screen("options".into());
    let options = s.ui.global::<OptionsModel>();
    options.set_subscreen("options-video".into());
    options.set_options_focused(true);
    options.set_option_rows(list((0..16).map(|i| OptionsRowItem {
        label: if i < 6 { s.tr(LABELS[i % 3]) } else { format!("{i}") }.into(),
        value_text: if i < 6 { s.tr("WGPU VULKAN (EXPERIMENTAL)") } else { "1".into() }.into(),
        kind: OptionKind::Choice,
        ..Default::default()
    }).collect()));
}

fn steam_offer(s: &Stage) {
    s.ui.set_active_screen("main".into());
    s.ui.set_steam_offer_open(true);
    s.ui.set_steam_paragraphs(words(&[s.tr(STEAM), s.tr("You can change this any time in Options, Steam & Discord.")]));
    s.ui.set_steam_accept_label("Add to Steam".into());
    s.ui.set_steam_status_text(s.tr("Nothing is sent to Discord unless you say yes.").into());
}
const STEAM: &str = "Battlefront Eternal is added to your Steam library as a non-Steam game. With Steam open, the game then starts through Steam, so your friends see “Playing Battlefront Eternal” and Steam counts your play time.";

fn profile(s: &Stage) {
    s.ui.set_steam_offer_open(false);
    s.ui.set_profile_editing(true);
}

const NO_ANSWER: &str = "The server did not answer through the online service. It may have stopped; refresh the list.";

fn direct(s: &Stage) {
    s.ui.set_profile_editing(false);
    let mp = s.ui.global::<MpModel>();
    mp.set_direct_active(true);
    mp.set_direct_status_text(s.tr(NO_ANSWER).into());
}

fn password(s: &Stage) {
    let mp = s.ui.global::<MpModel>();
    mp.set_direct_active(false);
    mp.set_password_active(true);
    mp.set_password_note(s.tr(NO_ANSWER).into());
}

fn playlist(s: &Stage) -> ModelRc<ListEntry> {
    let row = cells(&["BFII".into(), s.tr("BESPIN: CLOUD CITY"), s.tr("1-FLAG CTF"), s.tr("CW")]);
    list(vec![row; 40])
}

fn instant_action(s: &Stage) {
    s.ui.global::<MpModel>().set_password_active(false);
    s.ui.set_active_screen("ia".into());
    let ia = s.ui.global::<IaModel>();
    ia.set_setup_page_index(-1);
    ia.set_setup_games(words(&["Battlefront II".into()]));
    ia.set_setup_modes(list(vec![tick(s.tr("Conquest"))]));
    ia.set_setup_eras(list(vec![tick(s.tr("Clone Wars"))]));
    ia.set_setup_maps(list(vec![cells(&[s.tr("BESPIN: CLOUD CITY"), "".into()])]));
    ia.set_setup_pages(words(&["GLOBAL".into()]));
    ia.set_setup_playlist(playlist(s));
}

fn host(s: &Stage) {
    s.ui.set_active_screen("host".into());
    let mp = s.ui.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_page_index(-1);
    mp.set_host_pages(words(&["GENERAL".into()]));
    mp.set_host_maps(list(vec![cells(&["Mos Eisley".into(), "".into()])]));
    mp.set_host_lines(list(vec![HostLine { label: "MODE".into(), text: "Internet".into(), warn: false }]));
    mp.set_host_playlist(playlist(s));
    mp.set_host_relay_options(words(&[s.tr("RELAY WHEN NEEDED")]));
    mp.set_host_relay_index(0);
}

fn browser(s: &Stage) {
    s.ui.set_active_screen("mp".into());
    let mp = s.ui.global::<MpModel>();
    mp.set_host_active(false);
    if mp.get_browser_active() {
        return; // New rows would fade in again.
    }
    mp.set_browser_active(true);
    mp.set_sort_column(5);
    mp.set_server_rows(list(vec![BrowserRowItem { name: "Evening battles".into(), players_text: "12/32".into(), ..Default::default() }]));
}

#[test]
fn translated_menus_keep_their_words() {
    let full = std::env::var("BFE_FULL_L10N").ok();
    let stage = Stage::new();
    let mut problems = Vec::new();
    let sizes = [(640, 360, 1.), (1280, 720, 1.), (1600, 1000, 1.25)];
    for (n, code) in REAL_LANGS.iter().enumerate() {
        for look in ["eternal", "bf1", "bf2"] {
            for size in sizes {
                let wanted = match full.as_deref() {
                    None => [("ru", "eternal", 640), ("th", "bf1", 640), ("tr", "bf2", 1280)]
                        .contains(&(*code, look, size.0)),
                    Some(only) => only == "1" || only == *code,
                };
                if wanted {
                    stage.open(10 + n as u8, look, size);
                    check_menus(&stage, &mut problems, look);
                }
            }
        }
    }
    check_visible_rows(&stage);
    check_small_button(&stage);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn check_menus(stage: &Stage, problems: &mut Vec<String>, look: &str) {
    let roomy = stage.size.get().1 > 360;
    let options = stage.ui.global::<OptionsModel>();
    options.set_selected_option(0);
    stage.check(problems, look, &option_rows, &[LABELS[0], "WGPU VULKAN (EXPERIMENTAL)", "BACK"]);
    // Whichever row a key or the pad selects stands whole in view.
    let row = 0.9 * stage.ui.global::<Theme>().get_option_height() * stage.size.get().2;
    for i in [3, 5, 9, 15] {
        options.set_selected_option(i);
        options.set_first_option((i - options.get_visible_options() + 1).max(0));
        options.set_options_focused(true);
        let lit = stage.draw();
        options.set_options_focused(false);
        let seen = stage.difference(&lit, &stage.draw()).map_or(0, |at| at.3 + 1 - at.1);
        if (seen as f32) < row {
            problems.push(format!("{look} {:?}: {seen} lines of option {i} in view", stage.size.get()));
        }
    }
    // An offer keeps its question, its text, its status and its answers in the window.
    stage.check(problems, look, &steam_offer, &["SHOW STEAM FRIENDS WHEN YOU PLAY", STEAM,
        "Nothing is sent to Discord unless you say yes.", "Not now", "Add to Steam"]);
    stage.check(problems, look, &profile, &["PROFILE", "Player name", "SAVE", "CANCEL"]);
    stage.check(problems, look, &direct, &["DIRECT CONNECTION", NO_ANSWER, "CONNECT", "CANCEL"]);
    stage.check(problems, look, &password, &[NO_ANSWER, "JOIN", "CANCEL"]);
    let all = ["INSTANT ACTION", "ADD MAPS", "SELECT ALL", "REMOVE", "REMOVE ALL", "PLAYLIST", "SHUFFLE", "CW", "BESPIN: CLOUD CITY"];
    stage.check(problems, look, &instant_action, if roomy { &all } else { &all[..6] });
    if roomy {
        stage.check(problems, look, &host, &["RELAY WHEN NEEDED", "None: anyone may join", "START SERVER"]);
        // Two headings that once slid right and touched their neighbours.
        stage.check(problems, look, &browser, &["GAME NAME", "PLAYERS", "JOIN"]);
        let plain = stage.draw();
        let place = |key| stage.difference(&plain, &stage.with(key, " ".into(), &browser));
        let (name, players) = (place("GAME NAME").unwrap(), place("PLAYERS").unwrap());
        if name.0 > 80 || name.2 >= players.0 {
            problems.push(format!("{look}: headings at {name:?} and {players:?}"));
        }
    }
    stage.ui.global::<MpModel>().set_host_active(false);
    stage.ui.global::<MpModel>().set_browser_active(false);
}

// Turkish uppercasing goes through the label callback. Count the distinct values requested
// when opening a long list and jumping to its end, including the first and last visible rows.
fn check_visible_rows(stage: &Stage) {
    stage.open(18, "eternal", (1280, 720, 1.));
    let calls = Rc::new(RefCell::new(std::collections::BTreeSet::new()));
    let seen = calls.clone();
    stage.ui.global::<Theme>().on_format_label(move |text, upper| {
        if let Some(n) = text.strip_prefix("sample-") {
            seen.borrow_mut().insert(n.parse::<usize>().unwrap());
        }
        bfe_ui::format_label(&text, upper, "tr").into()
    });
    let items: Vec<_> = (0..150).map(|i| format!("sample-{i}")).collect();
    let check = |name: &str| {
        let seen = calls.take();
        assert!(seen.contains(&0) && seen.contains(&149) && !seen.contains(&75) && seen.len() < 40,
            "{name} formatted {seen:?}");
    };
    browser(stage);
    let mp = stage.ui.global::<MpModel>();
    mp.set_map_options(words(&items));
    mp.set_map_open(true);
    stage.draw();
    mp.set_map_index(149);
    stage.draw();
    check("map filter");
    mp.set_map_open(false);
    mp.set_browser_active(false);

    option_rows(stage);
    let options = stage.ui.global::<OptionsModel>();
    options.set_selected_option(0);
    options.set_first_option(0);
    options.set_option_rows(list(items.iter().map(|item| OptionsRowItem {
        label: "Choice".into(), value_text: item.into(), kind: OptionKind::Choice, ..Default::default()
    }).collect()));
    stage.draw();
    options.set_selected_option(149);
    stage.draw();
    check("options");
}

// Force a button down to its minimum at double scale. Compare capital letters at the
// same fixed button width so only the glyphs change.
fn check_small_button(stage: &Stage) {
    stage.open(11, "eternal", (1280, 720, 2.));
    instant_action(stage);
    stage.draw();
    stage.draw();
    let a = stage.with("ADD MAPS", "H".repeat(32), &instant_action);
    let b = stage.with("ADD MAPS", "N".repeat(32), &instant_action);
    let (_, top, _, bottom) = stage.difference(&a, &b).expect("ADD MAPS is visible");
    assert!(bottom + 1 - top >= 11, "small button capitals at {top}..={bottom}");
}
