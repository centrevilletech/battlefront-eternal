//! Every display language in both games' battle HUDs. `BFE_HUD_LIBRARIES` (prepared content,
//! separated like PATH) with `BFE_SAVE_PICTURES=<folder>` draws the lines in the games' fonts.
use super::{chat::{raster, Ink}, ScreenArt};
use bfe_battle_ui::battle2::TEXT_SCALE;
use bfe_render::interface::{anchor, Batch, Font, UV};
use std::collections::BTreeMap;

const PAGE: u32 = 9;
/// A language, its letters that need care, and a line of a battle.
const LINES: [(&str, &str, &str); 15] = [
    ("en", "“”‘’–—…", "Capture the command post! 1st place: 250"),
    ("fr", "ÀÂÆÇÉÈÊËÎÏÔŒÙÛÜŸàâæçéèêëîïôœùûüÿ«»", "Capturez le poste ! Première place : 250"),
    ("de", "ÄÖÜẞäöüß„“", "Erobert den Posten! Größte Gefahr: 250"),
    ("pt", "ÁÂÃÀÇÉÊÍÓÔÕÚáâãàçéêíóôõú", "Capture o posto! Munição e Saúde: 250"),
    ("es", "ÁÉÍÑÓÚÜáéíñóúü¿¡", "¡Captura el puesto! ¿Munición? 250"),
    ("it", "ÀÈÉÌÒÙàèéìòù", "Cattura la postazione! Più unità: 250"),
    ("pl", "ĄĆĘŁŃÓŚŹŻąćęłńóśźż", "Przejmij posterunek! Żołnierz łączności: 250"),
    ("ru", "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя", "Захватите командный пост! Щит: 250"),
    ("uk", "ҐЄІЇґєії’", "Захопіть командний пост! Ґвинтівка її: 250"),
    ("tr", "ÇĞIİÖŞÜçğıiöşü", "Komuta noktasını ele geçir! ŞİMDİ: 250"),
    ("th", "กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮฯะาำเแโใไๅๆ฿", "ยึดจุดบัญชาการ! ที่นั่นมีน้ำ กู้ภัย: 250"),
    ("ja", "あぁゔァヴー「」『』、。！？々", "司令ポストを占領せよ！「直ちに」骨：250"),
    ("ko", "가각힣뷁ㄱㅎ", "지휘 초소를 점령하라! 쏟아지는 공격: 250"),
    ("zh-Hans", "、。，！？；：“”《》【】", "占领指挥所！立即直击，骨干：250"),
    ("zh-Hant", "、。，！？；：「」『』《》", "佔領指揮所！立即直擊，骨幹：250"),
];

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[test]
fn both_huds_have_every_letter_of_every_language() {
    let (_, mut fonts) = ScreenArt::fallback_hud_fonts();
    let plain = fonts.clone();
    for font in &mut fonts {
        font.complete(PAGE, crate::glyph_page::HUD_WEIGHT, 1.);
    }
    let english = units("Ammo: 250");
    for (font, plain) in fonts.iter().zip(&plain) {
        assert_eq!(font.width(&english, 1., 1.), plain.width(&english, 1., 1.), "the game's own letters stay");
    }
    for (code, letters, line) in LINES {
        bfe_text::set_language(code);
        let words = std::fs::read_to_string(format!("src/app/catalogue-{code}.json")).ok();
        let words: BTreeMap<String, String> = words.map(|raw| serde_json::from_str(&raw).unwrap()).unwrap_or_default();
        for text in words.values().map(String::as_str).chain([letters, line]) {
            let text = units(text);
            for font in &fonts {
                let lost = (0..text.len()).filter(|&i| text[i] > 32 && !font.writes(&text, i)).map(|i| text[i]);
                assert_eq!(String::from_utf16_lossy(&lost.collect::<Vec<_>>()), "", "{code}");
            }
        }
    }
    bfe_text::set_language("en");
    let Some(out) = std::env::var_os("BFE_SAVE_PICTURES") else { return };
    for root in std::env::split_paths(&std::env::var_os("BFE_HUD_LIBRARIES").unwrap_or_default()) {
        picture(&root, out.as_ref());
    }
}

fn picture(root: &std::path::Path, out: &std::path::Path) {
    let game = if root.join("common/hud").is_dir() { "2005" } else { "2004" };
    let later = root.join("common/hud").is_dir();
    for size in [[1280, 720], [1920, 1080]] {
        let mut pages = Vec::new();
        let bitmap = ScreenArt::bitmap_fonts(root, |path| {
            let image = super::art::read_image(path)?;
            let entry = (pages.len() as u32 + 20, image.width, image.height);
            pages.push(image);
            Ok(entry)
        }).unwrap();
        let mut fonts: [Font; 4] = [bitmap.tiny, bitmap.small, bitmap.medium, bitmap.large];
        for (role, font) in fonts.iter_mut().enumerate() {
            for (code, letters, _) in LINES {
                let lost: String = letters.chars().filter(|&c| !font.glyphs.contains_key(&(c as u16))).collect();
                if size[1] == 720 && !lost.is_empty() { println!("{game} font {role} lacks {code}: {lost}"); }
            }
            font.complete(PAGE, crate::glyph_page::HUD_WEIGHT, f64::from(size[1]) / 768.);
        }
        let coverage: Vec<Vec<u8>> = pages.iter().map(|p| p.rgba.iter().skip(3).step_by(4).copied().collect()).collect();
        let (scale, spacing) = if later { (TEXT_SCALE, 2. * 768. / 720.) } else { (1., 1.) };
        for (part, lines) in LINES.chunks(8).enumerate() {
            let mut batch = Batch::new();
            let m = anchor(0., 0., false, 768.);
            batch.quad(m, [0., 0., 1024., 768.], 1, UV, [0.16, 0.2, 0.24, 1.], 0., 0);
            let mut y = 8.;
            for (code, _, line) in lines {
                bfe_text::set_language(code);
                for role in [0, 1, 3] {
                    let font = &fonts[role];
                    let text = units(&format!("{code}  {line}"));
                    font.draw(&mut batch, m, 17., y + 1., &text, [0., 0., 0., 1.], 0, scale, spacing, 0.);
                    font.draw(&mut batch, m, 16., y, &text, [0.9, 0.95, 1., 1.], 0, scale, spacing, 0.);
                    y += font.height * scale;
                }
                y += 12.;
            }
            let image = bfe_text::read_pixels(|own| {
                let inks: Vec<Ink<'_>> = pages.iter().zip(&coverage).enumerate()
                    .map(|(i, (p, c))| Ink { page: i as u32 + 20, size: [p.width as usize, p.height as usize], coverage: c })
                    .chain([Ink { page: PAGE, size: [bfe_text::SIDE; 2], coverage: own }]).collect();
                raster(&batch, size, &inks)
            }).unwrap();
            let pixels = image.to_rgba8_premultiplied().unwrap();
            let mut bytes = format!("P6\n{} {}\n255\n", pixels.width(), pixels.height()).into_bytes();
            bytes.extend(pixels.as_slice().iter().flat_map(|p| [p.r, p.g, p.b]));
            std::fs::write(out.join(format!("hud-{game}-{}-{part}.ppm", size[1])), bytes).unwrap();
        }
    }
    bfe_text::set_language("en");
}
