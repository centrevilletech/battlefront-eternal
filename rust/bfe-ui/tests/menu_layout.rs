//! Layout checks for issue #485:
//! 1. Pause menu at 640x360 (with and without hosting / MANAGE SERVER):
//!    GAME PAUSED clears the theme picker and all rows stay above BACK.
//! 2. Host playlist rows: a named entry shows its name without cutting it off.
//! 3. Results screen next-battle banner: clears the STATS heading and centers
//!    both lines alike.
#![cfg(feature = "game")]

use bfe_ui::{
    BattleModel, BattlePauseActionModel, BoardPlan, GameUi, HostLine, IaModel, ListEntry,
    ManageModel, MpModel, PickTick, Stats2Column, Stats2Model, Stats2Rect, Stats2Team, Theme,
};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{Color, ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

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

struct Stage {
    ui: GameUi,
    window: Rc<MinimalSoftwareWindow>,
    lang: Rc<Cell<u8>>, // 0 = en, 1 = de, 2 = fr
    override_key: Rc<RefCell<Option<(&'static str, String)>>>,
}

fn translate(lang: u8, key: &str) -> &'static str {
    match (lang, key) {
        (1, "GAME PAUSED") => "SPIEL PAUSIERT",
        (1, "THEME") => "DESIGN",
        (1, "BACK") => "ZURÜCK",
        (1, "SUBMIT BUG REPORT") => "FEHLER MELDEN",
        (1, "RESUME GAME") => "SPIEL FORTSETZEN",
        (1, "OPTIONS") => "OPTIONEN",
        (1, "FREE CAMERA") => "FREIE KAMERA",
        (1, "RESPAWN") => "NEU EINSTEIGEN",
        (1, "RESTART MISSION") => "MISSION NEU STARTEN",
        (1, "PLAYER LIST") => "SPIELERLISTE",
        (1, "MANAGE SERVER") => "SERVER VERWALTEN",
        (1, "LEAVE SERVER") => "SERVER VERLASSEN",
        (1, "QUIT") => "BEENDEN",
        (1, "EXIT TO WINDOWS") => "SPIEL BEENDEN",
        (1, "STATS") => "STATISTIK",
        (1, "NEXT BATTLE") => "NÄCHSTES GEFECHT",
        (1, "TABLE") => "TABELLE",
        (1, "DETAILS") => "DETAILS",
        (1, "AWARDS") => "AUSZEICHNUNGEN",
        (1, "DONE") => "FERTIG",
        (1, "HOST A SERVER") => "SERVER ERSTELLEN",
        (1, "SESSION NAME:") => "SITZUNGSNAME:",
        (1, "PASSWORD:") => "PASSWORT:",
        (1, "CONNECTION") => "VERBINDUNG",
        (1, "EDIT SCENARIO") => "SZENARIO BEARBEITEN",
        (1, "START SERVER") => "SERVER STARTEN",
        (1, "MAP") => "KARTE",
        (1, "MODE") => "MODUS",
        (1, "ERA") => "EPOCHE",
        (1, "PLAYLIST") => "SPIELLISTE",
        (1, "SELECT ALL") => "ALLE AUSWÄHLEN",
        (1, "ADD MAPS") => "KARTEN HINZUFÜGEN",
        (1, "REMOVE") => "ENTFERNEN",
        (1, "REMOVE ALL") => "ALLE ENTFERNEN",
        (1, "SHUFFLE") => "MISCHEN",
        (1, "SETTINGS:") => "EINSTELLUNGEN:",
        (1, "TAKE A READY-MADE LIST") => "VORGEFERTIGTE LISTE WÄHLEN",
        (1, "None: anyone may join") => "Optional",
        (2, "GAME PAUSED") => "PARTIE EN PAUSE",
        (2, "THEME") => "THÈME",
        (2, "BACK") => "RETOUR",
        (2, "SUBMIT BUG REPORT") => "SIGNALER UN PROBLÈME",
        (2, "RESUME GAME") => "REPRENDRE LA PARTIE",
        (2, "OPTIONS") => "OPTIONS",
        (2, "FREE CAMERA") => "CAMÉRA LIBRE",
        (2, "RESPAWN") => "RÉAPPARAÎTRE",
        (2, "RESTART MISSION") => "RECOMMENCER LA MISSION",
        (2, "PLAYER LIST") => "LISTE DES JOUEURS",
        (2, "MANAGE SERVER") => "GÉRER LE SERVEUR",
        (2, "LEAVE SERVER") => "QUITTER LE SERVEUR",
        (2, "QUIT") => "QUITTER",
        (2, "EXIT TO WINDOWS") => "QUITTER LE JEU",
        (2, "STATS") => "STATISTIQUES",
        (2, "NEXT BATTLE") => "PROCHAINE BATAILLE",
        (2, "TABLE") => "TABLEAU",
        (2, "DETAILS") => "DÉTAILS",
        (2, "AWARDS") => "RÉCOMPENSES",
        (2, "DONE") => "TERMINÉ",
        (2, "HOST A SERVER") => "HÉBERGER UN SERVEUR",
        (2, "SESSION NAME:") => "NOM DE LA SESSION :",
        (2, "PASSWORD:") => "MOT DE PASSE :",
        (2, "CONNECTION") => "CONNEXION",
        (2, "EDIT SCENARIO") => "MODIFIER LE SCÉNARIO",
        (2, "START SERVER") => "DÉMARRER LE SERVEUR",
        (2, "MAP") => "CARTE",
        (2, "MODE") => "MODE",
        (2, "ERA") => "ÉPOQUE",
        (2, "PLAYLIST") => "LISTE DES BATAILLES",
        (2, "SELECT ALL") => "TOUT SÉLECTIONNER",
        (2, "ADD MAPS") => "AJOUTER",
        (2, "REMOVE") => "RETIRER",
        (2, "REMOVE ALL") => "TOUT RETIRER",
        (2, "SHUFFLE") => "MÉLANGER",
        (2, "SETTINGS:") => "PARAMÈTRES",
        (2, "TAKE A READY-MADE LIST") => "CHOISIR UNE LISTE PRÉDÉFINIE",
        (2, "None: anyone may join") => "Facultatif",
        _ => "",
    }
}

impl Stage {
    fn new() -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|next| next.set(Some(window.clone())));
        let ui = GameUi::new().unwrap();
        bfe_ui::configure(&ui, |_| {});
        let lang = Rc::new(Cell::new(0u8));
        let override_key: Rc<RefCell<Option<(&'static str, String)>>> = Rc::new(RefCell::new(None));
        let lang_cb = lang.clone();
        let ov_cb = override_key.clone();
        ui.global::<Theme>().on_localized_label(move |text| {
            if let Some((k, v)) = ov_cb.borrow().as_ref() {
                if text.as_str() == *k {
                    return v.as_str().into();
                }
            }
            translate(lang_cb.get(), text.as_str()).into()
        });
        Self { ui, window, lang, override_key }
    }

    fn set_env(&self, w: u32, h: u32, look: &str, lang: u8) {
        self.lang.set(lang);
        self.window
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
        self.window.set_size(PhysicalSize::new(w, h));
        let theme = self.ui.global::<Theme>();
        theme.set_menu_theme(look.into());
        theme.set_viewport_width(w as f32);
        theme.set_viewport_height(h as f32);
        theme.set_scale_factor(1.0);
        theme.set_text_language(["en", "de", "fr"][lang as usize].into());
        // A replaced English word needs another code (see refresh_localized), not its layout.
        theme.set_fit_text(lang != 0);
        let idx = match look {
            "bf1" => 0,
            "bf2" => 1,
            _ => 2,
        };
        self.ui.set_theme_index(idx);
        self.ui.global::<BattleModel>().set_theme_index(idx);
    }

    fn refresh_localized(&self) {
        let theme = self.ui.global::<Theme>();
        let tag = ["en", "de", "fr"][self.lang.get() as usize];
        let synthetic = self.override_key.borrow().is_some() && tag == "en";
        theme.set_text_language("".into());
        theme.set_text_language(if synthetic { "test" } else { tag }.into());
    }

    fn settle(&self) {
        for _ in 0..40 {
            NOW.set(NOW.get() + Duration::from_millis(16));
            platform::update_timers_and_animations();
        }
    }

    fn render(&self, w: u32, h: u32) -> Vec<Rgb8Pixel> {
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        self.window.request_redraw();
        assert!(self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        }));
        pixels
    }
}

fn save_ppm(name: &str, w: u32, h: u32, pixels: &[Rgb8Pixel]) {
    if let Some(dir) = std::env::var_os("BFE_SAVE_PICTURES") {
        let path = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(path);
        let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
        bytes.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        std::fs::write(path.join(format!("{name}.ppm")), bytes).unwrap();
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
}

fn diff_bounds(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32) -> Option<Rect> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for (i, (p, q)) in a.iter().zip(b).enumerate() {
        if p != q {
            let x = i as u32 % w;
            let y = i as u32 / w;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            found = true;
        }
    }
    found.then_some(Rect { min_x, min_y, max_x, max_y })
}

fn diff_bounds_edge(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32, max_x: u32) -> Option<Rect> {
    let h = (a.len() as u32) / w;
    let x_end = max_x.min(w);
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x_seen = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..x_end {
            let p = a[row + x as usize];
            let q = b[row + x as usize];
            if p != q {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x_seen = max_x_seen.max(x);
                max_y = max_y.max(y);
                found = true;
            }
        }
    }
    found.then_some(Rect { min_x, min_y, max_x: max_x_seen, max_y })
}

fn diff_bounds_in(a: &[Rgb8Pixel], b: &[Rgb8Pixel], w: u32, y_min: u32, y_max: u32) -> Option<Rect> {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;
    for (i, (p, q)) in a.iter().zip(b).enumerate() {
        if p != q {
            let y = i as u32 / w;
            if y < y_min || y > y_max {
                continue;
            }
            let x = i as u32 % w;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            found = true;
        }
    }
    found.then_some(Rect { min_x, min_y, max_x, max_y })
}

fn lang_tag(lang: u8) -> &'static str {
    match lang {
        1 => "de",
        2 => "fr",
        _ => "en",
    }
}

fn cells(items: &[&str]) -> ListEntry {
    ListEntry {
        cells: ModelRc::new(VecModel::from(
            items.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>(),
        )),
        badge: SharedString::default(),
        disabled: false,
        label_color: Color::from_argb_u8(0, 0, 0, 0),
    }
}

fn stats2_plan(w: f32, h: f32) -> BoardPlan {
    let (vw, vh) = (w / 100., h / 100.);
    let edge = 3. * vw;
    let gap = 1.2 * vh;
    let tabs = Stats2Rect { x: edge, y: 12.2 * vh, w: w - 2. * edge, h: 49. };
    let top = tabs.y + tabs.h + 1.6 * vh;
    let foot_h = (5. * vh).clamp(34., 48.);
    let foot_y = 97. * vh - foot_h;
    let bottom = foot_y - gap;
    let wide = w - 2. * edge;
    let bar_h = (3.8 * vh).clamp(30., 40.);
    let award_pitch = (3.0 * vh).clamp(20., 32.);
    let awards_h = bar_h + 4. * award_pitch + 1.4 * vh;
    let team_h = (bottom - top - gap - awards_h).max(0.);
    let team_gap = 1.6 * vw;
    let team_w = (wide - team_gap) / 2.;
    let head_h = (4.2 * vh).clamp(26., 42.);
    let bar_y = head_h + 0.9 * vh;
    let row_h = (3.4 * vh).clamp(24., 38.);
    let zero = || Stats2Rect { x: 0., y: 0., w: 0., h: 0. };
    let zcol = || Stats2Column { x: 0., w: 0. };
    BoardPlan {
        tabs,
        team1: Stats2Rect { x: edge, y: top, w: team_w, h: team_h },
        team2: Stats2Rect { x: edge + team_w + team_gap, y: top, w: team_w, h: team_h },
        awards: Stats2Rect { x: edge, y: top + team_h + gap, w: wide, h: awards_h },
        sheet: zero(),
        medals: zero(),
        players: zero(),
        subject: zero(),
        left_foot: Stats2Rect { x: edge, y: foot_y, w: 140., h: foot_h },
        mid_foot: Stats2Rect { x: w * 0.5 - 70., y: foot_y, w: 140., h: foot_h },
        right_foot: Stats2Rect { x: w - edge - 140., y: foot_y, w: 140., h: foot_h },
        head_h,
        bar_y,
        bar_h,
        row_y: bar_y + bar_h + 4.,
        row_h,
        pitch: row_h + 2.,
        up: zero(),
        down: zero(),
        name: Stats2Column { x: 10., w: team_w * 0.45 },
        ping: zcol(),
        points: Stats2Column { x: team_w * 0.55, w: team_w * 0.1 },
        kills: Stats2Column { x: team_w * 0.66, w: team_w * 0.1 },
        deaths: Stats2Column { x: team_w * 0.77, w: team_w * 0.1 },
        flags: Stats2Column { x: team_w * 0.88, w: team_w * 0.1 },
        award_y: bar_h + 4.,
        award_pitch,
        p_row_y: bar_h + 4.,
        p_up: zero(),
        p_down: zero(),
        p_name: zcol(),
        p_team: zcol(),
        p_kills: zcol(),
        p_ping: zcol(),
    }
}

#[test]
fn pause_menu_clears_theme_picker_and_back_at_640x360() {
    let stage = Stage::new();
    stage.ui.set_gameplay(true);
    let battle = stage.ui.global::<BattleModel>();
    battle.set_pause_open(true);
    battle.set_pause_subscreen("main".into());
    stage.ui.global::<Theme>().set_keyboard_nav(true);

    let ia_rows: &[&str] = &[
        "SUBMIT BUG REPORT",
        "RESUME GAME",
        "OPTIONS",
        "FREE CAMERA",
        "RESPAWN",
        "RESTART MISSION",
        "QUIT",
        "EXIT TO WINDOWS",
    ];
    let host_rows: &[&str] = &[
        "SUBMIT BUG REPORT",
        "RESUME GAME",
        "OPTIONS",
        "RESPAWN",
        "PLAYER LIST",
        "MANAGE SERVER",
        "LEAVE SERVER",
        "EXIT TO WINDOWS",
    ];
    let host9_rows: &[&str] = &[
        "SUBMIT BUG REPORT",
        "RESUME GAME",
        "OPTIONS",
        "FREE CAMERA",
        "RESPAWN",
        "PLAYER LIST",
        "MANAGE SERVER",
        "LEAVE SERVER",
        "EXIT TO WINDOWS",
    ];

    let mut failures = Vec::new();
    let only_small = std::env::var_os("BFE_FAST_REPRO").is_some();
    let sizes: &[(u32, u32)] = if only_small {
        &[(640, 360), (1280, 720)]
    } else {
        &[(640, 360), (1280, 720), (1920, 1080), (3440, 1440)]
    };

    for &(w, h) in sizes {
        for look in ["eternal", "bf1", "bf2"] {
            for lang in [0u8, 1, 2] {
                let modes: &[(&str, &[&str])] = if w == 640 {
                    &[("ia", ia_rows), ("host", host_rows), ("host9", host9_rows)]
                } else {
                    &[("host", host_rows)]
                };
                stage.set_env(w, h, look, lang);
                stage.settle();
                // Measure ThemePicker left edge once per (w, h, look, lang).
                let picker_h = (0.05 * h as f32).clamp(32., 39.);
                let picker_y = (0.07 * h as f32 - picker_h - 6.).clamp(4., 18.);
                let picker_top = picker_y.floor() as u32;
                let picker_bottom = (picker_y + picker_h).ceil() as u32;
                let mut picker_left = w;

                for (mi, &(mode_name, labels)) in modes.iter().enumerate() {
                    let set_rows = |selected: Option<usize>| {
                        battle.set_pause_main_rows(ModelRc::new(VecModel::from(
                            labels
                                .iter()
                                .enumerate()
                                .map(|(i, l)| BattlePauseActionModel {
                                    label: (*l).into(),
                                    enabled: true,
                                    highlighted: Some(i) == selected,
                                    ..Default::default()
                                })
                                .collect::<Vec<_>>(),
                        )));
                    };
                    set_rows(Some(1));
                    let frame = stage.render(w, h);
                    save_ppm(
                        &format!("pause_{mode_name}_{look}_{}_{w}x{h}", lang_tag(lang)),
                        w,
                        h,
                        &frame,
                    );

                    if mi == 0 {
                        *stage.override_key.borrow_mut() = Some(("THEME", " ".into()));
                        stage.refresh_localized();
                        let no_theme_lbl = stage.render(w, h);
                        let picker_lbl = diff_bounds(&frame, &no_theme_lbl, w)
                            .expect("THEME label not visible");
                        *stage.override_key.borrow_mut() = None;
                        stage.refresh_localized();
                        picker_left = picker_lbl.min_x;
                    }

                    // Measure visible GAME PAUSED title bounds.
                    *stage.override_key.borrow_mut() = Some(("GAME PAUSED", " ".into()));
                    stage.refresh_localized();
                    let no_title = stage.render(w, h);
                    let title_rect = diff_bounds(&frame, &no_title, w)
                        .expect("GAME PAUSED title not visible");

                    // Mutate ONLY the last letter of the localized title to confirm it is not covered.
                    let base_title = match lang {
                        1 => "SPIEL PAUSIERT",
                        2 => "PARTIE EN PAUSE",
                        _ => "GAME PAUSED",
                    };
                    let mut mutated = base_title.to_string();
                    mutated.pop();
                    mutated.push('Q');
                    *stage.override_key.borrow_mut() = Some(("GAME PAUSED", mutated));
                    stage.refresh_localized();
                    let mutated_frame = stage.render(w, h);
                    let last_letter = diff_bounds(&frame, &mutated_frame, w);
                    *stage.override_key.borrow_mut() = None;
                    stage.refresh_localized();

                    let case = format!("pause {mode_name} {look} {} {w}x{h}", lang_tag(lang));
                    let overlaps_x = title_rect.max_x + 4 >= picker_left;
                    let overlaps_y = title_rect.min_y < picker_bottom + 2 && title_rect.max_y >= picker_top;
                    if overlaps_x && overlaps_y {
                        failures.push(format!(
                            "{case}: title {title_rect:?} overlaps ThemePicker x>={picker_left} y={picker_top}..={picker_bottom}"
                        ));
                    }
                    if last_letter.is_none() {
                        failures.push(format!(
                            "{case}: last letter of title '{base_title}' is completely covered"
                        ));
                    }

                    // Check first and last pause rows stay below title and above BACK.
                    set_rows(None);
                    let plain = stage.render(w, h);
                    set_rows(Some(0));
                    let row0 = diff_bounds(&plain, &stage.render(w, h), w)
                        .expect("row 0 highlight not visible");
                    set_rows(Some(labels.len() - 1));
                    let row_last = diff_bounds(&plain, &stage.render(w, h), w)
                        .expect("last row highlight not visible");

                    let pad_hint_h = (0.025 * h as f32).max(16.);
                    let footer_bottom = (0.03 * h as f32).max(pad_hint_h + 3.);
                    let small_btn_h = (0.046 * h as f32).clamp(34., 46.);
                    let back_top = (h as f32 - footer_bottom - small_btn_h).floor() as u32;

                    if row0.min_y <= title_rect.max_y {
                        failures.push(format!(
                            "{case}: row 0 top {} overlaps title bottom {}",
                            row0.min_y, title_rect.max_y
                        ));
                    }
                    if row_last.max_y >= back_top {
                        failures.push(format!(
                            "{case}: last row bottom {} overlaps BACK top {}",
                            row_last.max_y, back_top
                        ));
                    }
                }
            }
        }
    }

    assert!(failures.is_empty(), "Pause menu layout failures:\n{}", failures.join("\n"));
}

#[test]
fn host_playlist_shows_full_name_of_named_entry() {
    let stage = Stage::new();
    stage.ui.set_shell_visible(true);
    stage.ui.set_gameplay(false);
    stage.ui.set_active_screen("host".into());
    let mp = stage.ui.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_page_index(-1);
    mp.set_host_focus(6);
    mp.set_host_pages(ModelRc::new(VecModel::from(vec![
        SharedString::from("GENERAL"),
        SharedString::from("CONQUEST"),
        SharedString::from("CAPTURE THE FLAG"),
        SharedString::from("HOST"),
    ])));
    mp.set_host_maps(ModelRc::new(VecModel::from(vec![
        cells(&["Mos Eisley", ""]),
        cells(&["Death Star", ""]),
        cells(&["Kamino", ""]),
    ])));
    mp.set_host_modes(ModelRc::new(VecModel::from(vec![
        PickTick { label: "Conquest".into(), ticked: true, playable: true },
        PickTick { label: "2-Flag CTF".into(), ticked: false, playable: true },
    ])));
    mp.set_host_eras(ModelRc::new(VecModel::from(vec![
        PickTick { label: "Clone Wars".into(), ticked: true, playable: true },
        PickTick { label: "Galactic Civil War".into(), ticked: false, playable: true },
    ])));
    mp.set_host_lines(ModelRc::new(VecModel::from(vec![
        HostLine { label: "MODE".into(), text: "Internet".into(), warn: false },
        HostLine { label: "PORT".into(), text: "18451".into(), warn: false },
    ])));
    mp.set_host_desc_title("Mos Eisley".into());
    mp.set_host_desc_line("Battle in the streets of Tatooine.".into());
    mp.set_host_playlist_summary("2 battles".into());

    let mut failures = Vec::new();
    let only_small = std::env::var_os("BFE_FAST_REPRO").is_some();
    let sizes: &[(u32, u32)] = if only_small {
        &[(640, 360), (1280, 720)]
    } else {
        &[(640, 360), (1280, 720), (1920, 1080), (3440, 1440)]
    };

    for &(w, h) in sizes {
        for look in ["eternal", "bf1", "bf2"] {
            for lang in [0u8, 1, 2] {
                stage.set_env(w, h, look, lang);
                let (mode_con, mode_ctf, rule_heroes) = match lang {
                    1 => ("Eroberung", "2-Flaggen-CTF", "Helden aus"),
                    2 => ("Conquête", "Capture de drapeau (2 drapeaux)", "Héros désactivés"),
                    _ => ("Conquest", "2-Flag CTF", "Heroes off"),
                };
                // Row 0: a named scenario entry (display name first, followed by rule and label)
                // Row 1: a custom-named entry with a 23-character display name
                // Row 2: a plain map entry
                let make_list = |s0: &str, s1: &str| {
                    let named_with_meta = format!("Night Assault {s0} · {rule_heroes} · Evening");
                    let named_plain = format!("Mos Eisley Night Raid {s1}");
                    ModelRc::new(VecModel::from(vec![
                        cells(&["BFII", &named_with_meta, mode_con, "GCW"]),
                        cells(&["BFII", &named_plain, mode_ctf, "CW"]),
                        cells(&["BF", "Bespin: Platforms", mode_con, "GCW"]),
                    ]))
                };
                mp.set_host_playlist(make_list("A", "A"));
                mp.set_host_playlist_index(0);
                stage.settle();
                let frame_a = stage.render(w, h);
                save_ppm(
                    &format!("playlist_{look}_{}_{w}x{h}", lang_tag(lang)),
                    w,
                    h,
                    &frame_a,
                );

                let case = format!("playlist {look} {} {w}x{h}", lang_tag(lang));
                mp.set_host_playlist(make_list("Q", "A"));
                let frame_r0 = stage.render(w, h);
                if diff_bounds(&frame_a, &frame_r0, w).is_none() {
                    failures.push(format!("{case}: row 0 named scenario cut off its name"));
                }

                mp.set_host_playlist(make_list("A", "A"));
                mp.set_host_playlist_index(1);
                stage.settle();
                let frame_r1_a = stage.render(w, h);
                mp.set_host_playlist(make_list("A", "Q"));
                let frame_r1_q = stage.render(w, h);
                if diff_bounds(&frame_r1_a, &frame_r1_q, w).is_none() {
                    failures.push(format!("{case}: row 1 custom-named entry cut off its name"));
                }
            }
        }
    }

    assert!(failures.is_empty(), "Host playlist layout failures:\n{}", failures.join("\n"));
}

#[test]
fn results_next_battle_clears_stats_heading_and_aligns_lines() {
    let stage = Stage::new();
    stage.ui.set_gameplay(true);
    let battle = stage.ui.global::<BattleModel>();
    battle.set_page_score_look(true);
    battle.set_scoreboard_visible(true);
    battle.set_classic_score_visible(false);
    battle.set_score_is_end(true);
    battle.set_score_page("table".into());
    battle.set_score_team1_name("REPUBLIC".into());
    battle.set_score_team1_tickets("120".into());
    battle.set_score_team2_name("CIS".into());
    battle.set_score_team2_tickets("0".into());
    battle.set_chat_open(false);
    battle.set_chat_lines(ModelRc::default());

    let stats2 = stage.ui.global::<Stats2Model>();
    stats2.set_title("STATS".into());
    stats2.set_team_stats_label("TEAM STATS".into());
    stats2.set_personal_label("PERSONAL STATS".into());
    stats2.set_awards_label("AWARDS".into());
    stats2.set_name_label("NAME".into());
    stats2.set_team1(Stats2Team {
        name: "REPUBLIC".into(),
        score: "120".into(),
        tone: 1,
        ..Default::default()
    });
    stats2.set_team2(Stats2Team {
        name: "CIS".into(),
        score: "0".into(),
        tone: 2,
        ..Default::default()
    });

    let mut failures = Vec::new();
    let only_small = std::env::var_os("BFE_FAST_REPRO").is_some();
    let sizes: &[(u32, u32)] = if only_small {
        &[(640, 360), (1280, 720)]
    } else {
        &[(640, 360), (1280, 720), (1920, 1080), (3440, 1440)]
    };

    for &(w, h) in sizes {
        for look in ["eternal", "bf1", "bf2"] {
            for second in [false, true] {
                stats2.set_active(second);
                stats2.set_plan(stats2_plan(w as f32, h as f32));
                // Measure the bare next-battle banner rect without STATS present, so
                // shifting the STATS heading down when the banner is visible does not
                // pollute banner_rect.
                stage.set_env(w, h, look, 0);
                stage.settle();
                *stage.override_key.borrow_mut() = Some(("STATS", " ".into()));
                stage.refresh_localized();
                battle.set_next_scenario("".into());
                battle.set_next_scenario_label("".into());
                battle.set_next_scenario_detail("".into());
                let no_banner_no_stats = stage.render(w, h);

                battle.set_next_scenario(" ".into());
                let bare_bg_no_stats = stage.render(w, h);
                let banner_rect = diff_bounds_edge(&no_banner_no_stats, &bare_bg_no_stats, w, 16)
                    .expect("next-battle banner not visible");

                // Bare banner background with STATS visible (only scanned inside banner_rect).
                *stage.override_key.borrow_mut() = Some(("NEXT BATTLE", " ".into()));
                stage.refresh_localized();
                let bare_bg = stage.render(w, h);
                *stage.override_key.borrow_mut() = None;
                stage.refresh_localized();

                for lang in [0u8, 1, 2] {
                    stage.set_env(w, h, look, lang);
                    let detail = match lang {
                        1 => "BFII · GCW · EROBERUNG · Helden aus",
                        2 => "BFII · GCW · CONQUÊTE · Héros désactivés",
                        _ => "BFII · GCW · CONQUEST · Heroes off",
                    };

                    let mut stats_rect = None;
                    for (tag, label) in [("labeled", "Evening Skirmish"), ("plain", "")] {
                        battle.set_next_scenario("Mos Eisley Night".into());
                        battle.set_next_scenario_label(label.into());
                        battle.set_next_scenario_detail("".into());
                        let line1_only = stage.render(w, h);

                        battle.set_next_scenario_detail(detail.into());
                        let with_banner = stage.render(w, h);
                        if tag == "labeled" {
                            let board = if second { "bf2board" } else { "bf1board" };
                            save_ppm(
                                &format!("results_{board}_{look}_{}_{w}x{h}", lang_tag(lang)),
                                w,
                                h,
                                &with_banner,
                            );
                            // Measure the STATS heading once per lang while the banner is active.
                            *stage.override_key.borrow_mut() = Some(("STATS", " ".into()));
                            stage.refresh_localized();
                            let with_banner_no_stats = stage.render(w, h);
                            stats_rect = Some(
                                diff_bounds(&with_banner_no_stats, &with_banner, w)
                                    .expect("STATS heading not visible"),
                            );
                            *stage.override_key.borrow_mut() = None;
                            stage.refresh_localized();
                        }
                        let stats_rect = stats_rect.unwrap();

                        let case = format!(
                            "results {} {tag} {look} {} {w}x{h}",
                            if second { "bf2board" } else { "bf1board" },
                            lang_tag(lang)
                        );

                        // Check vertical separation between banner and STATS heading.
                        let min_gap = (0.01 * h as f32).round() as u32;
                        if banner_rect.max_y + min_gap > stats_rect.min_y {
                            failures.push(format!(
                                "{case}: banner bottom {} sits tight on STATS top {} (need >={min_gap}px gap)",
                                banner_rect.max_y, stats_rect.min_y
                            ));
                        }

                        let l1 = diff_bounds_in(&bare_bg, &line1_only, w, banner_rect.min_y, banner_rect.max_y)
                            .expect("next-battle line 1 text not visible");
                        let l2 = diff_bounds_in(&line1_only, &with_banner, w, banner_rect.min_y, banner_rect.max_y)
                            .expect("next-battle line 2 text not visible");

                        let c1 = (l1.min_x + l1.max_x) as f32 * 0.5;
                        let c2 = (l2.min_x + l2.max_x) as f32 * 0.5;
                        let center_diff = (c1 - c2).abs();
                        if center_diff > 6.0 {
                            failures.push(format!(
                                "{case}: line 1 center {c1:.1} ({}..={}) != line 2 center {c2:.1} ({}..={}), diff {center_diff:.1}px",
                                l1.min_x, l1.max_x, l2.min_x, l2.max_x
                            ));
                        }
                    }
                }
            }
        }
    }

    assert!(failures.is_empty(), "Results screen layout failures:\n{}", failures.join("\n"));
}

#[test]
fn pause_subscreen_headings_clear_theme_picker_at_640x360() {
    let stage = Stage::new();
    stage.ui.set_gameplay(true);
    let battle = stage.ui.global::<BattleModel>();
    battle.set_pause_open(true);
    stage.ui.global::<Theme>().set_keyboard_nav(true);
    let (w, h) = (640u32, 360u32);
    let picker_h = (0.05 * h as f32).clamp(32., 39.);
    let picker_y = (0.07 * h as f32 - picker_h - 6.).clamp(4., 18.);
    let picker_top = picker_y.floor() as u32;
    let picker_bottom = (picker_y + picker_h).ceil() as u32;
    let mut failures = Vec::new();

    for look in ["eternal", "bf1", "bf2"] {
        for lang in [0u8, 2] {
            stage.set_env(w, h, look, lang);
            stage.settle();
            // The theme picker's left edge, from its THEME label.
            battle.set_pause_subscreen("options".into());
            let frame = stage.render(w, h);
            *stage.override_key.borrow_mut() = Some(("THEME", " ".into()));
            stage.refresh_localized();
            let no_theme = stage.render(w, h);
            let picker_left = diff_bounds(&frame, &no_theme, w).expect("THEME label").min_x;
            *stage.override_key.borrow_mut() = None;
            stage.refresh_localized();

            // OPTIONS: its title is a literal, so probe for title-bright
            // pixels in the picker band left of the picker instead.
            let opt = stage.render(w, h);
            save_ppm(&format!("pause_options_{look}_{}_{w}x{h}", lang_tag(lang)), w, h, &opt);
            let bright = (0..picker_bottom + 2)
                .flat_map(|y| (160..picker_left).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let p = opt[(y * w + x) as usize];
                    u32::from(p.r) + u32::from(p.g) + u32::from(p.b) > 340
                })
                .count();
            if bright > 0 {
                failures.push(format!(
                    "pause options {look} {} {w}x{h}: {bright} title pixels in the theme picker band y<={}", lang_tag(lang), picker_bottom + 2
                ));
            }
            // Its five rows stay between the heading and BACK: moving the
            // highlight from the first row to the last marks both ends.
            battle.set_pause_back_focused(false);
            battle.set_pause_option_focused(0);
            let plain = stage.render(w, h);
            battle.set_pause_option_focused(4);
            let rows = diff_bounds(&plain, &stage.render(w, h), w).expect("option rows");
            let pad_hint_h = (0.025 * h as f32).max(16.);
            let footer_bottom = (0.03 * h as f32).max(pad_hint_h + 3.);
            let back_top = (h as f32 - footer_bottom - (0.046 * h as f32).clamp(34., 46.)).floor() as u32;
            if rows.max_y >= back_top {
                failures.push(format!(
                    "pause options {look} {} {w}x{h}: last row bottom {} overlaps BACK top {back_top}", lang_tag(lang), rows.max_y
                ));
            }

            // PLAYER LIST, SUBMIT BUG REPORT and MANAGE SERVER: localized
            // titles, measured by blanking them, as in the main pause test.
            stage.ui.global::<ManageModel>().set_page("overview".into());
            for (sub, key) in [("playerlist", "PLAYER LIST"), ("bugreport", "SUBMIT BUG REPORT"), ("manage", "MANAGE SERVER")] {
                battle.set_pause_subscreen(sub.into());
                stage.settle();
                let frame = stage.render(w, h);
                save_ppm(&format!("pause_{sub}_{look}_{}_{w}x{h}", lang_tag(lang)), w, h, &frame);
                *stage.override_key.borrow_mut() = Some((key, " ".into()));
                stage.refresh_localized();
                let no_title = stage.render(w, h);
                *stage.override_key.borrow_mut() = None;
                stage.refresh_localized();
                let title = diff_bounds(&frame, &no_title, w).expect("subscreen title");
                if title.max_x + 4 >= picker_left && title.min_y < picker_bottom + 2 && title.max_y >= picker_top {
                    failures.push(format!(
                        "pause {sub} {look} {} {w}x{h}: title {title:?} overlaps ThemePicker x>={picker_left} y={picker_top}..={picker_bottom}", lang_tag(lang)
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "Pause subscreen heading failures:\n{}", failures.join("\n"));
}

#[test]
fn host_mode_tick_row_elides_long_french_label() {
    let stage = Stage::new();
    stage.ui.set_shell_visible(true);
    stage.ui.set_gameplay(false);
    stage.ui.set_active_screen("host".into());
    let mp = stage.ui.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_page_index(-1);
    mp.set_host_focus(6);
    mp.set_host_pages(ModelRc::new(VecModel::from(vec![SharedString::from("GENERAL")])));
    mp.set_host_maps(ModelRc::new(VecModel::from(vec![cells(&["Mos Eisley", ""])])));
    mp.set_host_eras(ModelRc::new(VecModel::from(vec![
        PickTick { label: "Clone Wars".into(), ticked: true, playable: true },
    ])));
    mp.set_host_desc_title("Mos Eisley".into());
    mp.set_host_playlist(ModelRc::new(VecModel::from(vec![cells(&["BFII", "Night Assault", "Conquest", "GCW"])])));
    let modes = |first: &str| {
        ModelRc::new(VecModel::from(vec![
            PickTick { label: "Conquest".into(), ticked: true, playable: true },
            PickTick { label: format!("{first} de drapeau (2 drapeaux)").into(), ticked: false, playable: true },
        ]))
    };
    let mut failures = Vec::new();
    for look in ["eternal", "bf2"] {
        stage.set_env(1280, 720, look, 2);
        mp.set_host_modes(modes("Capture"));
        stage.settle();
        let a = stage.render(1280, 720);
        save_ppm(&format!("tickrow_{look}_fr_1280x720"), 1280, 720, &a);
        mp.set_host_modes(modes("Qapture"));
        let b = stage.render(1280, 720);
        if diff_bounds(&a, &b, 1280).is_none() {
            failures.push(format!("tick row {look} fr 1280x720: the mode name's first word is hidden (wrapped out of its one-line row)"));
        }
    }
    assert!(failures.is_empty(), "Mode tick row failures:\n{}", failures.join("\n"));
}

// A long era name gives up letter spacing and size before it is cut: its last letter is drawn.
#[test]
fn a_long_era_name_is_drawn_to_its_last_letter() {
    let stage = Stage::new();
    stage.ui.set_shell_visible(true);
    stage.ui.set_gameplay(false);
    stage.ui.set_active_screen("host".into());
    let mp = stage.ui.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_page_index(-1);
    mp.set_host_focus(6);
    mp.set_host_pages(ModelRc::new(VecModel::from(vec![SharedString::from("GENERAL")])));
    mp.set_host_maps(ModelRc::new(VecModel::from(vec![cells(&["Mos Eisley", ""])])));
    mp.set_host_desc_title("Mos Eisley".into());
    let mut failures = Vec::new();
    for look in ["eternal", "bf2"] {
        for (w, h) in [(1280, 720), (1920, 1080)] {
            stage.set_env(w, h, look, 2);
            let draw = |name: &str| {
                mp.set_host_eras(ModelRc::new(VecModel::from(vec![PickTick { label: name.into(), ticked: true, playable: true }])));
                stage.settle();
                stage.render(w, h)
            };
            let (whole, other) = (draw("Guerra Civil Galáctica"), draw("Guerra Civil Galácticx"));
            save_ppm(&format!("era_{look}_pt_{w}x{h}"), w, h, &whole);
            if diff_bounds(&whole, &other, w).is_none() {
                failures.push(format!("{look} {w}x{h}"));
            }
        }
    }
    assert!(failures.is_empty(), "the era name's last letter is cut off: {failures:?}");
}

// Instant Action's SHUFFLE sits beside REMOVE and REMOVE ALL under the playlist: every
// word of the three is drawn whole in each look and language at the smallest and a full
// size, the button answers a click while the list can be mixed and not under two entries.
#[test]
fn instant_action_shuffle_button_fits_and_answers() {
    let stage = Stage::new();
    stage.ui.set_shell_visible(true);
    stage.ui.set_gameplay(false);
    stage.ui.set_active_screen("ia".into());
    let ia = stage.ui.global::<IaModel>();
    ia.set_setup_page_index(-1);
    ia.set_setup_games(ModelRc::new(VecModel::from(vec![SharedString::from("Battlefront II")])));
    ia.set_setup_maps(ModelRc::new(VecModel::from(vec![cells(&["Mos Eisley"])])));
    ia.set_setup_modes(ModelRc::new(VecModel::from(vec![PickTick { label: "Conquest".into(), ticked: true, playable: true }])));
    ia.set_setup_eras(ModelRc::new(VecModel::from(vec![PickTick { label: "Clone Wars".into(), ticked: true, playable: true }])));
    ia.set_setup_pages(ModelRc::new(VecModel::from(vec![SharedString::from("GLOBAL")])));
    let entries = |n: usize| {
        ModelRc::new(VecModel::from(
            ["Mos Eisley", "Death Star", "Kamino"][..n].iter().map(|name| cells(&["BFII", name, "Conquest", "GCW"])).collect::<Vec<_>>(),
        ))
    };
    ia.set_setup_playlist(entries(3));
    let shuffled = Rc::new(Cell::new(0u32));
    {
        let shuffled = shuffled.clone();
        ia.on_setup_shuffle(move || shuffled.set(shuffled.get() + 1));
    }
    // (key, its word here) for SHUFFLE, REMOVE and REMOVE ALL.
    let words = |lang: u8| match lang {
        1 => [("SHUFFLE", "MISCHEN"), ("REMOVE", "ENTFERNEN"), ("REMOVE ALL", "ALLE ENTFERNEN")],
        2 => [("SHUFFLE", "MÉLANGER"), ("REMOVE", "RETIRER"), ("REMOVE ALL", "TOUT RETIRER")],
        _ => [("SHUFFLE", "SHUFFLE"), ("REMOVE", "REMOVE"), ("REMOVE ALL", "REMOVE ALL")],
    };
    let last_letter_shows = |stage: &Stage, frame: &[Rgb8Pixel], w: u32, h: u32, key: &'static str, word: &str| {
        let mut mutated = word.to_string();
        mutated.pop();
        mutated.push('Q');
        *stage.override_key.borrow_mut() = Some((key, mutated));
        stage.refresh_localized();
        let shown = diff_bounds(frame, &stage.render(w, h), w).is_some();
        *stage.override_key.borrow_mut() = None;
        stage.refresh_localized();
        shown
    };
    let mut failures = Vec::new();
    let mut shuffle_rect = None;
    for &(w, h) in &[(640u32, 360u32), (1920, 1080)] {
        for look in ["eternal", "bf1", "bf2"] {
            for lang in [0u8, 1, 2] {
                stage.set_env(w, h, look, lang);
                stage.settle();
                let frame = stage.render(w, h);
                save_ppm(&format!("ia_shuffle_{look}_{}_{w}x{h}", lang_tag(lang)), w, h, &frame);
                let case = format!("shuffle {look} {} {w}x{h}", lang_tag(lang));
                let [(skey, _), ..] = words(lang);
                *stage.override_key.borrow_mut() = Some((skey, " ".into()));
                stage.refresh_localized();
                let blank = stage.render(w, h);
                *stage.override_key.borrow_mut() = None;
                stage.refresh_localized();
                match diff_bounds(&frame, &blank, w) {
                    Some(rect) => {
                        if w == 1920 && look == "eternal" && lang == 0 {
                            shuffle_rect = Some(rect);
                        }
                    }
                    None => failures.push(format!("{case}: SHUFFLE is not drawn")),
                }
                for (key, word) in words(lang) {
                    if !last_letter_shows(&stage, &frame, w, h, key, word) {
                        failures.push(format!("{case}: the last letter of {word} is cut off"));
                    }
                }
            }
        }
    }
    // A click at human timing on the word shuffles; with one entry it does not.
    let rect = shuffle_rect.expect("SHUFFLE drawn at 1920x1080");
    stage.set_env(1920, 1080, "eternal", 0);
    stage.settle();
    let _ = stage.render(1920, 1080);
    let click = |stage: &Stage| {
        let at = LogicalPosition::new(((rect.min_x + rect.max_x) / 2) as f32, ((rect.min_y + rect.max_y) / 2) as f32);
        stage.window.dispatch_event(WindowEvent::PointerMoved { position: at });
        stage.settle();
        stage.window.dispatch_event(WindowEvent::PointerPressed { position: at, button: PointerEventButton::Left });
        stage.settle();
        stage.window.dispatch_event(WindowEvent::PointerReleased { position: at, button: PointerEventButton::Left });
        stage.settle();
    };
    click(&stage);
    if shuffled.get() != 1 {
        failures.push(format!("a click on SHUFFLE shuffled {} times, not once", shuffled.get()));
    }
    ia.set_setup_playlist(entries(1));
    stage.settle();
    let _ = stage.render(1920, 1080);
    click(&stage);
    if shuffled.get() != 1 {
        failures.push("SHUFFLE answered with only one entry in the playlist".into());
    }
    assert!(failures.is_empty(), "Instant Action shuffle failures:\n{}", failures.join("\n"));
}

// A mod's map in the Instant Action picker carries its mod's full name under its own
// name (the longest installed record's, the Conversion Pack's), whole at the smallest
// and a full size in every look; its playlist entry keeps the name at full size.
#[test]
fn mod_maps_show_their_mods_full_name_in_the_picker() {
    let stage = Stage::new();
    stage.ui.set_shell_visible(true);
    stage.ui.set_gameplay(false);
    stage.ui.set_active_screen("ia".into());
    let ia = stage.ui.global::<IaModel>();
    ia.set_setup_page_index(-1);
    ia.set_setup_games(ModelRc::new(VecModel::from(vec![SharedString::from("Battlefront II")])));
    ia.set_setup_modes(ModelRc::new(VecModel::from(vec![PickTick { label: "Conquest".into(), ticked: true, playable: true }])));
    ia.set_setup_eras(ModelRc::new(VecModel::from(vec![PickTick { label: "Clone Wars".into(), ticked: true, playable: true }])));
    ia.set_setup_pages(ModelRc::new(VecModel::from(vec![SharedString::from("GLOBAL")])));
    let badged = |items: &[&str], badge: &str| ListEntry { badge: badge.into(), ..cells(items) };
    let pack = "Star Wars Battlefront Conversion Pack";
    let maps = |name: &str, badge: &str| {
        ModelRc::new(VecModel::from(vec![badged(&[name], badge), cells(&["Death Star"])]))
    };
    let playlist = |badge: &str| {
        ModelRc::new(VecModel::from(vec![
            badged(&["BFII", "Mos Eisley", "Conquest", "GCW"], badge),
            cells(&["BFII", "Death Star", "Conquest", "GCW"]),
        ]))
    };
    let mutated = |word: &str| {
        let mut word = word.to_string();
        word.pop();
        word.push('Q');
        word
    };
    ia.set_setup_playlist(playlist(pack));
    let mut failures = Vec::new();
    for &(w, h) in &[(640u32, 360u32), (1920, 1080)] {
        for look in ["eternal", "bf1", "bf2"] {
            stage.set_env(w, h, look, 0);
            ia.set_setup_maps(maps("Mos Eisley", pack));
            ia.set_setup_playlist(playlist(pack));
            stage.settle();
            let frame = stage.render(w, h);
            save_ppm(&format!("ia_modmap_{look}_en_{w}x{h}"), w, h, &frame);
            let case = format!("mod map {look} {w}x{h}");
            ia.set_setup_maps(maps("Mos Eisley", &mutated(pack)));
            if diff_bounds(&frame, &stage.render(w, h), w).is_none() {
                failures.push(format!("{case}: the last letter of the mod's name is cut off in the map list"));
            }
            ia.set_setup_maps(maps(&mutated("Mos Eisley"), pack));
            if diff_bounds(&frame, &stage.render(w, h), w).is_none() {
                failures.push(format!("{case}: the last letter of the map's name is cut off beside its mod"));
            }
            ia.set_setup_maps(maps("Mos Eisley", pack));
            if w == 1920 {
                ia.set_setup_playlist(playlist(&mutated(pack)));
                if diff_bounds(&frame, &stage.render(w, h), w).is_none() {
                    failures.push(format!("{case}: the last letter of the mod's name is cut off in the playlist"));
                }
                ia.set_setup_playlist(playlist(pack));
            }
            // Readable at full size, and the longest name a record can bring ends inside its own row.
            let blank = |badge: &str, below: &str| {
                ia.set_setup_maps(ModelRc::new(VecModel::from(vec![badged(&["Mos Eisley"], badge), cells(&[below])])));
                stage.render(w, h)
            };
            let name = diff_bounds(&frame, &blank(" ", "Death Star"), w).expect("the mod's name is drawn");
            if w == 1920 && name.max_y - name.min_y < 7 {
                failures.push(format!("{case}: the mod's name is only {} px tall", name.max_y - name.min_y + 1));
            }
            let below = diff_bounds(&frame, &blank(pack, " "), w).expect("the stock map's name is drawn");
            let long = "Star Wars Battlefront Conversion Pack with every other map of the galaxy added t\u{2026}";
            let long = diff_bounds(&blank(long, "Death Star"), &blank(" ", "Death Star"), w).expect("a long name is drawn");
            if long.max_y >= below.min_y {
                failures.push(format!("{case}: a long mod name runs to {} into the next row at {}", long.max_y, below.min_y));
            }
            // No mod on a stock map stays unbadged: blanking the stock row's name is the only change.
            ia.set_setup_maps(ModelRc::new(VecModel::from(vec![badged(&["Mos Eisley"], pack), cells(&["Death Staq"])])));
            if diff_bounds(&frame, &stage.render(w, h), w).is_none() {
                failures.push(format!("{case}: the stock map's name is not drawn"));
            }
        }
    }
    assert!(failures.is_empty(), "Mod map name failures:\n{}", failures.join("\n"));
}
