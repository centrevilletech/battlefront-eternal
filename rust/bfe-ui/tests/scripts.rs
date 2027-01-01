//! Every display language in the menus, in our own fonts and not the computer's.
//! `BFE_SAVE_PICTURES=<folder>` keeps the sample pages.
#![cfg(feature = "game")]
use bfe_ui::{GameUi, MenuRowItem, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::fontique_011::{fontique, shared_collection};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel, VecModel};
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

const LINES: [(&str, &str); 15] = [
    ("en", "Singleplayer: choose a battle"), ("fr", "Mode solo : Événement à cœur ouvert"),
    ("de", "Einzelspieler: Größere Schlachten"), ("pt", "Um jogador: configurações e ação"),
    ("es", "Un jugador: ¿más opciones? ¡Sí!"), ("it", "Giocatore singolo: città e libertà"),
    ("pl", "Gra pojedyncza: żółć, źdźbło, Łódź"), ("ru", "Одиночная игра: выберите сражение"),
    ("uk", "Одиночна гра: її ґанок, є бій"), ("tr", "Tek oyunculu: ışık, İstanbul, ağaç, şık"),
    ("th", "เล่นคนเดียว: ที่นั่นมีน้ำ กู้ภัย ปี่"), ("ja", "シングルプレイ：「戦場」へ直行、骨"),
    ("ko", "싱글 플레이: 전장을 선택하세요"), ("zh-Hans", "单人游戏：选择战场，直击骨干"),
    ("zh-Hant", "單人遊戲：選擇戰場，直擊骨幹"),
];

/// The family Slint draws `ch` in: the theme's, then the generic ones in their order.
fn family(ch: char) -> Option<String> {
    use fontique::{GenericFamily, QueryFamily, QueryStatus, SourceCache};
    let mut fonts = shared_collection();
    let mut cache = SourceCache::default();
    let mut query = fonts.query(&mut cache);
    query.set_families([QueryFamily::Named("Saira Thin"), GenericFamily::SansSerif.into(), GenericFamily::SystemUi.into()]);
    let mut found = None;
    query.matches_with(|font| {
        if font.charmap().is_some_and(|map| map.map(u32::from(ch)).is_some_and(|g| g != 0)) {
            found = Some(font.family.0);
            return QueryStatus::Stop;
        }
        QueryStatus::Continue
    });
    drop(query);
    fonts.family_name(found?).map(str::to_owned)
}

#[test]
fn every_language_is_drawn_in_our_own_fonts() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    for (code, line) in LINES {
        bfe_text::set_language(code);
        bfe_ui::follow_language(&ui);
        let words = std::fs::read_to_string(format!("../bfe-client/src/app/catalogue-{code}.json")).ok();
        let words: std::collections::BTreeMap<String, String> =
            words.map(|raw| serde_json::from_str(&raw).unwrap()).unwrap_or_default();
        let letters: std::collections::BTreeSet<char> = words.values().map(String::as_str).chain([line])
            .flat_map(|text| [text.to_owned(), bfe_text::upper(text), bfe_ui::format_label(text, false, code)])
            .flat_map(|text| text.chars().collect::<Vec<_>>()).filter(|c| !c.is_whitespace()).collect();
        for ch in letters {
            let drawn = family(ch).unwrap_or_default();
            let ours = match u32::from(ch) {
                0x2e80.. => drawn == bfe_text::cjk_family(),
                _ => ["Saira Thin", "Exo 2", "Chakra Petch"].contains(&drawn.as_str()) || drawn == bfe_text::cjk_family(),
            };
            assert!(ours, "{code}: {ch} is drawn in {drawn:?}");
        }
    }
    let Some(out) = std::env::var_os("BFE_SAVE_PICTURES") else { return };
    let theme = ui.global::<Theme>();
    ui.set_shell_visible(true);
    ui.set_active_screen("main".into());
    for look in ["eternal", "bf1", "bf2"] {
        theme.set_menu_theme(look.into());
        ui.set_theme_index(match look { "bf1" => 0, "bf2" => 1, _ => 2 });
        // Every language drawn as its own menu of two rows, which are cut out below each other.
        let (w, h, band) = (1280, 720, 356..438);
        window.set_size(PhysicalSize::new(w, h));
        theme.set_viewport_width(w as f32);
        theme.set_viewport_height(h as f32);
        let mut bytes = format!("P6\n{w} {}\n255\n", LINES.len() * band.len()).into_bytes();
        for (code, line) in LINES {
            bfe_text::set_language(code);
            bfe_ui::follow_language(&ui);
            let rows: Vec<_> = (0..2).map(|i| MenuRowItem { label: line.into(), line: i, ..Default::default() }).collect();
            ui.set_rows(Rc::new(VecModel::from(rows)).into());
            let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| { renderer.render(&mut pixels, w as usize); });
            let cut = &pixels[band.start * w as usize..band.end * w as usize];
            bytes.extend(cut.iter().flat_map(|p| [p.r, p.g, p.b]));
        }
        std::fs::write(std::path::Path::new(&out).join(format!("menu-{look}.ppm")), bytes).unwrap();
    }
}
