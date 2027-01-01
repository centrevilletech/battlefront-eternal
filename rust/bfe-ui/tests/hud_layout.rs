//! The battle pages in every shipped language: words stay whole, inside their button, column or
//! touch disc, and clear of each other. The 2004 board's player names show at the smallest window.
//! `BFE_FULL_L10N=1` adds the other looks and window sizes (`BFE_L10N_LOOK=bf1` runs one look of them). `BFE_SAVE_PICTURES` keeps the pages.
#![cfg(feature = "game")]

use bfe_ui::{
    BattleClassModel, BattleModel, BattleScorePlayerModel, BattleTeamModel, GameUi, Stats2Model,
    Theme, TouchButtonItem, TouchModel,
};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[path = "layout/catalogues.rs"]
mod catalogues;
use catalogues::{real_lookup, REAL_LANGS};

struct Host;

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static NEXT_WINDOW: Cell<Option<Rc<MinimalSoftwareWindow>>> = {
        platform::set_platform(Box::new(Host)).unwrap();
        const { Cell::new(None) }
    };
}

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT_WINDOW.take().expect("the test page has a window"))
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

/// The display language is one setting for the whole program.
static LANGUAGE: Mutex<()> = Mutex::new(());

fn full() -> bool {
    std::env::var_os("BFE_FULL_L10N").is_some()
}

fn looks() -> Vec<&'static str> {
    let only = std::env::var("BFE_L10N_LOOK").ok();
    let all = if full() { &["eternal", "bf1", "bf2"][..] } else { &["eternal"] };
    all.iter().copied().filter(|look| only.as_ref().is_none_or(|only| only == look)).collect()
}

/// The text with its last two different letters swapped: as wide as before, so a changed picture
/// means that its end is on the screen.
fn swapped(text: &str) -> Option<String> {
    let mut chars: Vec<char> = text.chars().collect();
    let at = (1..chars.len()).rev().find(|&i| {
        chars[i].is_alphanumeric() && chars[i - 1].is_alphanumeric() && chars[i] != chars[i - 1]
    })?;
    chars.swap(at - 1, at);
    Some(chars.into_iter().collect())
}

#[derive(Clone, Copy, Debug)]
struct Ink {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Ink {
    fn within(self, [x, y, w, h]: [f32; 4]) -> bool {
        self.left >= x && self.top >= y && self.right <= x + w && self.bottom <= y + h
    }
}

struct Stage {
    ui: GameUi,
    window: Rc<MinimalSoftwareWindow>,
    lang: Cell<u8>,
    size: Cell<(u32, u32, f32)>,
    replaced: Rc<RefCell<Option<(String, String)>>>,
    /// Compare the first team's board alone: both teams' boards carry the headings.
    left_half: Cell<bool>,
    lookup: Rc<Cell<u8>>,
    failures: RefCell<Vec<String>>,
    _language: MutexGuard<'static, ()>,
}

impl Stage {
    fn new() -> Self {
        let language = LANGUAGE.lock().unwrap_or_else(|held| held.into_inner());
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|next| next.set(Some(window.clone())));
        let ui = GameUi::new().unwrap();
        bfe_ui::configure(&ui, |_| {});
        let replaced = Rc::new(RefCell::new(None::<(String, String)>));
        let lookup = Rc::new(Cell::new(10));
        let (words, lang) = (replaced.clone(), lookup.clone());
        ui.global::<Theme>().on_localized_label(move |key| {
            if let Some((_, text)) = words.borrow().as_ref().filter(|(k, _)| key == k.as_str()) {
                return text.as_str().into();
            }
            real_lookup(lang.get(), &key).unwrap_or_default().into()
        });
        let window_size = Cell::new((0, 0, 1.));
        ui.set_gameplay(true);
        Self { ui, window, lang: Cell::new(10), size: window_size, replaced, left_half: Cell::new(false), lookup, failures: RefCell::default(), _language: language }
    }

    fn show(&self, lang: u8, look: &str, (w, h, scale): (u32, u32, f32)) {
        let code = REAL_LANGS[usize::from(lang - 10)];
        self.lang.set(lang);
        self.lookup.set(lang);
        self.size.set((w, h, scale));
        self.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        self.window.set_size(PhysicalSize::new(w, h));
        bfe_text::set_language(code);
        bfe_ui::follow_language(&self.ui);
        let theme = self.ui.global::<Theme>();
        theme.on_format_label(move |text, upper| bfe_ui::format_label(&text, upper, code).into());
        theme.set_menu_theme(look.into());
        theme.set_viewport_width(w as f32 / scale);
        theme.set_viewport_height(h as f32 / scale);
        theme.set_scale_factor(scale);
        theme.set_text_language(code.into());
        let index = match look { "bf1" => 0, "bf2" => 1, _ => 2 };
        self.ui.set_theme_index(index);
        self.battle().set_theme_index(index);
    }

    fn battle(&self) -> BattleModel<'_> {
        self.ui.global::<BattleModel>()
    }

    fn word(&self, key: &str) -> String {
        real_lookup(self.lang.get(), key).unwrap_or_else(|| key.into())
    }

    fn capitals(&self, key: &str) -> String {
        bfe_text::upper(&self.word(key))
    }

    fn fail(&self, what: String) {
        let (w, h, _) = self.size.get();
        self.failures.borrow_mut().push(format!("{} {w}x{h}: {what}", REAL_LANGS[usize::from(self.lang.get() - 10)]));
    }

    fn finish(self) {
        let failures = self.failures.take();
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn render(&self) -> Vec<Rgb8Pixel> {
        for _ in 0..3 {
            NOW.set(NOW.get() + Duration::from_secs(3));
            platform::update_timers_and_animations();
        }
        let (w, h, _) = self.size.get();
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        });
        pixels
    }

    fn save(&self, name: &str, pixels: &[Rgb8Pixel]) {
        let Some(out) = std::env::var_os("BFE_SAVE_PICTURES") else { return };
        let (w, h, _) = self.size.get();
        let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
        bytes.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        let code = REAL_LANGS[usize::from(self.lang.get() - 10)];
        let look = self.ui.global::<Theme>().get_menu_theme();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(std::path::Path::new(&out).join(format!("{name}-{code}-{look}-{w}.ppm")), bytes).unwrap();
    }

    /// Where two pictures differ, in logical pixels.
    fn changed(&self, a: &[Rgb8Pixel], b: &[Rgb8Pixel]) -> Option<Ink> {
        let (w, _, scale) = self.size.get();
        let mut found: Option<[u32; 4]> = None;
        for (i, _) in a.iter().zip(b).enumerate().filter(|(_, (p, q))| p != q) {
            let (x, y) = (i as u32 % w, i as u32 / w);
            if self.left_half.get() && x >= w / 2 {
                continue;
            }
            let [l, t, r, d] = found.unwrap_or([x, y, x, y]);
            found = Some([l.min(x), t.min(y), r.max(x), d.max(y)]);
        }
        found.map(|[l, t, r, d]| Ink { left: l as f32 / scale, top: t as f32 / scale, right: (r + 1) as f32 / scale, bottom: (d + 1) as f32 / scale })
    }

    fn with_word(&self, key: &str, text: &str) -> Vec<Rgb8Pixel> {
        let set = |to| {
            self.replaced.replace(to);
            let theme = self.ui.global::<Theme>();
            let code = theme.get_text_language();
            theme.set_text_language("".into());
            theme.set_text_language(code);
        };
        set(Some((key.into(), text.into())));
        let pixels = self.render();
        set(None);
        pixels
    }

    /// The ink of a word the page draws by its key, whose end must show unless `cut` allows it.
    fn key_ink(&self, page: &[Rgb8Pixel], key: &str, cut: bool) -> Option<Ink> {
        if let Some(text) = swapped(&self.word(key)).filter(|_| !cut) {
            if self.changed(page, &self.with_word(key, &text)).is_none() {
                self.fail(format!("the end of {key} is cut"));
            }
        }
        // A dot: a lone space may be drawn as an ellipsis.
        let ink = self.changed(page, &self.with_word(key, "."));
        if ink.is_none() {
            self.fail(format!("{key} is not drawn"));
        }
        ink
    }

    /// The same for a text the client hands over.
    fn text_ink(&self, page: &[Rgb8Pixel], what: &str, text: &str, cut: bool, set: impl Fn(&str)) -> Option<Ink> {
        if let Some(other) = swapped(text).filter(|_| !cut) {
            set(&other);
            if self.changed(page, &self.render()).is_none() {
                self.fail(format!("the end of {what} is cut: {text}"));
            }
        }
        set(" ");
        let ink = self.changed(page, &self.render());
        set(text);
        if ink.is_none() {
            self.fail(format!("{what} is not drawn: {text}"));
        }
        ink
    }
}

/// Every language at the smallest window; at larger ones the longest of each script, or all of
/// them in the full run.
fn languages(width: u32) -> impl Iterator<Item = u8> {
    (10..).zip(REAL_LANGS).filter(move |(_, code)| full() || width == 640 || ["fr", "de", "pl", "ru", "th", "ja"].contains(code)).map(|(lang, _)| lang)
}

fn players(names: &[&str]) -> ModelRc<BattleScorePlayerModel> {
    let row = |(i, name): (usize, &&str)| BattleScorePlayerModel {
        slot: i as i32,
        name: (*name).into(),
        kills: "112".into(),
        deaths: "104".into(),
        cp: "118".into(),
        ping_text: "142".into(),
        ping_bars: 3,
        ping_tone: 2,
        local: i == 1,
        human: true,
        ..Default::default()
    };
    ModelRc::new(VecModel::from(names.iter().enumerate().map(row).collect::<Vec<_>>()))
}

/// The board held up during an online battle, with its ping column.
#[test]
fn online_2004_board_shows_names_and_headings() {
    let stage = Stage::new();
    let battle = stage.battle();
    battle.set_page_score_look(true);
    battle.set_scoreboard_visible(true);
    battle.set_score_page("table".into());
    battle.set_score_show_ping(true);
    battle.set_score_team1_total(2);
    battle.set_score_team1_tickets("250".into());
    let name = "Skywatch";
    battle.set_score_team1_rows(players(&[name, "Bravo"]));
    let sizes: &[_] = if full() {
        &[(640, 360, 1.), (800, 600, 1.), (1024, 768, 1.), (1280, 720, 1.), (1920, 1080, 1.), (2560, 1440, 2.)]
    } else {
        &[(640, 360, 1.), (1280, 720, 1.)]
    };
    for look in looks() {
        for &size in sizes {
            for lang in languages(size.0) {
                stage.show(lang, look, size);
                let team = stage.capitals("REPUBLIC");
                battle.set_score_team1_name(team.as_str().into());
                let orders: &[_] = if size.0 == 640 { &[("kills", false), ("name", true)] } else { &[("kills", false)] };
                for &(sort, ascending) in orders {
                    battle.set_score_sort_key(sort.into());
                    battle.set_score_sort_asc(ascending);
                    // The pointer over the widest heading, and away.
                    for hover in [false, true] {
                        let (x, y) = if hover { (size.0 as f32 / size.2 * 0.46, size.1 as f32 / size.2 * 0.34) } else { (1., 1.) };
                        stage.window.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
                        let page = stage.render();
                        let ink = stage.text_ink(&page, "the player's name", name, false, |text| battle.set_score_team1_rows(players(&[text, "Bravo"])));
                        if ink.is_some_and(|ink| ink.right - ink.left < 35.) {
                            stage.fail(format!("a player's name is only {ink:?}"));
                        }
                    }
                }
                battle.set_score_sort_key("deaths".into());
                stage.left_half.set(true);
                stage.window.dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(1., 1.) });
                let page = stage.render();
                stage.save("board", &page);
                battle.set_score_team2_name(" ".into());
                stage.text_ink(&page, "the team's name", &team, false, |text| battle.set_score_team1_name(text.into()));
                let heads: Vec<_> = ["KILLS", "DEATHS", "CP POINTS"]
                    .into_iter()
                    .filter_map(|key| stage.key_ink(&page, key, false).map(|ink| (key, ink.left, ink.right)))
                    .collect();
                for pair in heads.windows(2) {
                    if pair[0].2 + 1. > pair[1].1 {
                        stage.fail(format!("{} runs into {}: {heads:?}", pair[0].0, pair[1].0));
                    }
                }
                stage.left_half.set(false);
            }
        }
    }
    stage.finish();
}

/// The spawn page's middle column as the client lays it out (bfe-shell's SpawnLayout): its left
/// edge and width, the caption's top, and the button.
fn middle(w: f32, h: f32) -> (f32, f32, f32, [f32; 4]) {
    let (vw, vh) = (w / 100., h / 100.);
    let gutter = (3. * vw).clamp(20., 56.);
    let frame = (w - 2. * gutter).min(1680.);
    let (left, right) = ((frame * 0.23).max(250.), (frame * 0.33).max(300.));
    let x = (w - frame) * 0.5 + left + 1.6 * vw;
    let width = frame - left - right - 3.2 * vw;
    let high = (7. * vh).clamp(50., 74.);
    let top = h - 2.8 * vh - high;
    let title = (4.2 * vh).clamp(22., 46.) * 1.3 + 3. + 0.7 * vh + 1.574 * (2.2 * vh).clamp(15., 24.);
    let wide = width.min(360.);
    (x, width, top - 1.4 * vh - title, [x + (width - wide) * 0.5, top, wide, high])
}

#[test]
fn spawn_page_words_stay_on_their_button_and_lines() {
    let stage = Stage::new();
    let battle = stage.battle();
    stage.ui.global::<Stats2Model>().set_active(true);
    battle.set_page_spawn_look(true);
    battle.set_spawn_visible(true);
    battle.set_can_spawn(false);
    battle.set_entry(9.);
    let sizes: &[_] = if full() {
        &[(640, 360, 1.), (1024, 768, 1.), (1280, 720, 1.), (1920, 1080, 1.), (2560, 1440, 2.), (3440, 1440, 1.)]
    } else {
        &[(640, 360, 1.), (1280, 720, 1.)]
    };
    for look in looks() {
        for &size in sizes {
            for lang in languages(size.0) {
                stage.show(lang, look, size);
                let (w, h) = (size.0 as f32 / size.2, size.1 as f32 / size.2);
                let small = w < 1000.;
                let (x, width, top, button) = middle(w, h);
                battle.set_title_x(x);
                battle.set_title_y(top);
                battle.set_title_w(width);
                battle.set_spawn_x(button[0]);
                battle.set_spawn_y(button[1]);
                battle.set_spawn_w(button[2]);
                battle.set_spawn_h(button[3]);
                let class = stage.capitals("DARK TROOPER");
                let post = format!("{} 12", stage.capitals("Command Post"));
                let vehicles = "AT-TE, AT-RT, TX-130";
                battle.set_selected_class_title(class.as_str().into());
                battle.set_selected_post_name(post.as_str().into());
                battle.set_selected_vehicles(vehicles.into());
                // A card left unpicked, in the roster's column, with two of the longest weapon names.
                let weapons = [stage.capitals("Recon Droid"), stage.capitals("Thermal Detonator")];
                let card = |first: &str| {
                    ModelRc::new(VecModel::from(vec![BattleClassModel {
                        name: class.as_str().into(),
                        w0: first.into(),
                        w1: weapons[1].as_str().into(),
                        mission_weapons: true,
                        rect_x: 30.,
                        rect_y: 120.,
                        rect_w: ((w - 2. * (0.03 * w).clamp(20., 56.)) * 0.23).max(250.),
                        rect_h: 80.,
                        ..Default::default()
                    }]))
                };
                battle.set_roster_w(w * 0.5);
                battle.set_classes(card(&weapons[0]));
                let page = stage.render();
                stage.save("spawn", &page);
                // A small window's middle column holds no words: lines may reach past its sides there.
                let over = if small { w * 0.18 } else { 0. };
                let column = [x + width * 0.5 - (width * 0.5).max(over), top - h * 0.04, width.max(2. * over), button[1] - top + h * 0.04];
                let mut lines = Vec::new();
                for (what, text, cut, set) in [
                    ("the class", class.as_str(), false, &(|text: &str| battle.set_selected_class_title(text.into())) as &dyn Fn(&str)),
                    ("the post", &post, small, &|text: &str| battle.set_selected_post_name(text.into())),
                    ("the vehicles", vehicles, small, &|text: &str| battle.set_selected_vehicles(text.into())),
                ] {
                    lines.extend(stage.text_ink(&page, what, text, cut, set).map(|ink| (what, ink)));
                }
                for (what, ink) in &lines {
                    if !ink.within(column) {
                        stage.fail(format!("{what} at {ink:?} leaves its column {column:?}"));
                    }
                }
                // The roster is 250px wide up to here: the longest names end in an ellipsis at 8px.
                stage.text_ink(&page, "a weapon", &weapons[0], w < 1200., |text| battle.set_classes(card(text)));
                let word = if look == "bf2" { "Spawn" } else { "SPAWN" };
                if let Some(ink) = stage.key_ink(&page, word, false).filter(|ink| !small && !ink.within(button)) {
                    stage.fail(format!("SPAWN at {ink:?} leaves its button {button:?}"));
                }
                if !small {
                    let key = if real_lookup(lang, "KEY: ENTER").is_some() { "KEY: ENTER" } else { "ENTER" };
                    if let Some(ink) = stage.key_ink(&page, key, false).filter(|ink| !ink.within(button)) {
                        stage.fail(format!("the key at {ink:?} leaves its button {button:?}"));
                    }
                }
            }
        }
    }
    stage.finish();
}

#[test]
fn team_badges_keep_their_ends() {
    let stage = Stage::new();
    let battle = stage.battle();
    stage.ui.global::<Stats2Model>().set_active(true);
    battle.set_page_spawn_look(true);
    battle.set_spawn_visible(true);
    battle.set_entry(9.);
    for look in looks() {
        for size in [(640, 360, 1.), (1280, 720, 1.)] {
            for lang in languages(size.0) {
                stage.show(lang, look, size);
                let (w, h) = (size.0 as f32, size.1 as f32);
                for (mode, key) in [("own", "YOUR TEAM"), ("switch", "SWITCH TEAM"), ("auto", "TEAMS: AUTO ASSIGN")] {
                    let plate = [w * 0.24, h * 0.05, (w * 0.24).min(340.), h * 0.14];
                    let set = |text: &str| {
                        battle.set_team_one(BattleTeamModel {
                            name: stage.capitals("REPUBLIC").into(),
                            tickets: "120".into(),
                            badge_mode: mode.into(),
                            badge_text: text.into(),
                            plate_x: plate[0],
                            plate_y: plate[1],
                            plate_w: plate[2],
                            plate_h: plate[3],
                            ..Default::default()
                        });
                    };
                    let text = stage.word(key);
                    set(&text);
                    let page = stage.render();
                    if let Some(ink) = stage.text_ink(&page, key, &text, size.0 == 640 && mode == "auto", set).filter(|ink| !ink.within(plate)) {
                        stage.fail(format!("{key} at {ink:?} leaves its plate {plate:?}"));
                    }
                }
            }
        }
    }
    stage.finish();
}

/// The discs at the places and sizes of the client's touch.rs: from the lower right corner, in
/// shares of the smaller side.
#[test]
fn touch_captions_stay_in_their_discs() {
    // Default 2005 bindings on foot and in a starfighter, in the order of touch.rs.
    let places: [([&str; 2], [f32; 2], f32); 11] = [
        (["FIRE"; 2], [3.2, 4.2], 1.5),
        (["ALT FIRE"; 2], [6.3, 3.2], 1.15),
        (["JUMP", "TAKE OFF"], [1.4, 1.6], 1.),
        (["CROUCH", "EVADE"], [3.9, 1.4], 1.),
        (["RELOAD", "TARGET"], [8.4, 2.1], 0.9),
        (["USE"; 2], [8.6, 4.2], 0.95),
        (["ZOOM", "BOOST"], [1.3, 6.4], 0.9),
        (["WEAPON", "SEAT"], [3.7, 7.], 0.9),
        (["NEXT ALT", "LOOP"], [6.1, 6.], 0.9),
        (["SPRINT", "ZOOM"], [8.6, 6.9], 0.9),
        (["PAUSE"; 2], [0., 0.], 0.8),
    ];
    let stage = Stage::new();
    let touch = stage.ui.global::<TouchModel>();
    touch.set_visible(true);
    // Everything scales with the window up to the size cap, so the smallest speaks for the rest.
    let sizes: &[_] = if full() { &[(640, 360, 1.), (1280, 720, 1.)] } else { &[(640, 360, 1.)] };
    for &size in sizes {
        for lang in languages(size.0) {
            stage.show(lang, "eternal", size);
            let (w, h) = (size.0 as f32, size.1 as f32);
            let unit = (0.06 * h.min(w * 0.75)).min(48.);
            for (seat, name) in ["touch", "flight"].into_iter().enumerate() {
                let discs = places.map(|(labels, [x, y], radius)| {
                    let label = labels[seat];
                    let at = if label == "PAUSE" { [0.75 * w, 1.3 * unit] } else { [w - x * unit, h - y * unit] };
                    (label, at, radius * unit)
                });
                touch.set_buttons(ModelRc::new(VecModel::from(
                    discs.map(|(label, [x, y], radius)| TouchButtonItem { x, y, radius, label: label.into(), held: false }).to_vec(),
                )));
                let page = stage.render();
                stage.save(name, &page);
                for (i, (label, [x, y], radius)) in discs.into_iter().enumerate() {
                    if seat == 1 && label == places[i].0[0] {
                        continue;
                    }
                    let own = format!("TOUCH: {label}");
                    let key = if real_lookup(lang, &own).is_some() { own.as_str() } else { label };
                    let Some(ink) = stage.key_ink(&page, key, true) else { continue };
                    // Square ink in a round button may just touch the ring with its corners.
                    let reach = [ink.left - x, ink.right - x].map(f32::abs).into_iter().fold(0., f32::max);
                    let tall = [ink.top - y, ink.bottom - y].map(f32::abs).into_iter().fold(0., f32::max);
                    if reach > radius || tall > radius || reach.hypot(tall) > radius * 1.12 {
                        stage.fail(format!("{label} reaches {reach} by {tall} in a disc of {radius}"));
                    }
                }
            }
        }
    }
    stage.finish();
}

/// The hero's question beside SPAWN goes on a second line in a longer language.
#[test]
fn hero_offer_keeps_its_end() {
    let stage = Stage::new();
    let battle = stage.battle();
    stage.ui.global::<Stats2Model>().set_active(true);
    battle.set_page_spawn_look(true);
    battle.set_spawn_visible(true);
    battle.set_hero_offer_seconds("9".into());
    for lang in languages(1280) {
        stage.show(lang, "eternal", (1280, 720, 1.));
        let (_, _, _, button) = middle(1280., 720.);
        battle.set_spawn_x(button[0]);
        battle.set_spawn_y(button[1]);
        battle.set_spawn_w(button[2]);
        battle.set_spawn_h(button[3]);
        let text = stage.word("Play as {hero}?").replace("{hero}", "Luke Skywalker");
        battle.set_hero_offer_text(text.as_str().into());
        let page = stage.render();
        stage.text_ink(&page, "the offer", &text, false, |text| battle.set_hero_offer_text(text.into()));
    }
    stage.finish();
}
