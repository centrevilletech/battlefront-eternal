//! Every display language can be written: each letter of its alphabet and each character of
//! its catalogue has a glyph, without any font of the computer.
use bfe_text::{advance, breaks, cluster, glyph, lower, set_language, title, upper, words};
use std::sync::Mutex;

#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();
/// The display language and the texture belong to the whole process.
static ONE: Mutex<()> = Mutex::new(());

const ALPHABETS: [(&str, &str); 15] = [
    ("en", "“”‘’–—…•©®™×"),
    ("fr", "ÀÂÆÇÉÈÊËÎÏÔŒÙÛÜŸàâæçéèêëîïôœùûüÿ«»"),
    ("de", "ÄÖÜẞäöüß„“‚‘"),
    ("pt", "ÁÂÃÀÇÉÊÍÓÔÕÚÜáâãàçéêíóôõúüªº"),
    ("es", "ÁÉÍÑÓÚÜáéíñóúü¿¡ªº"),
    ("it", "ÀÈÉÌÎÒÓÙàèéìîòóù"),
    ("pl", "ĄĆĘŁŃÓŚŹŻąćęłńóśźż„”"),
    ("ru", "АБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдеёжзийклмнопрстуфхцчшщъыьэюя«»№₽"),
    ("uk", "АБВГҐДЕЄЖЗИІЇЙКЛМНОПРСТУФХЦЧШЩЬЮЯабвгґдеєжзиіїйклмнопрстуфхцчшщьюя’«»"),
    ("tr", "ÂÇĞIİÎÖŞÛÜâçğıiîöşûü₺"),
    ("th", "กขฃคฅฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรฤลฦวศษสหฬอฮฯะาำเแโใไๅๆ฿๏๐๑๒๓๔๕๖๗๘๙๚๛"),
    ("ko", "가각힣뷁쀍ㄱㅎㅏㅣ「」…·"),
    ("ja", "あぁいんゔアァンヴヶー・「」『』、。！？〜々〆直骨海亜腕湾ｱｶﾞ"),
    ("zh-Hans", "战场前线复仇者骨直、。，！？；：“”《》【】龘"),
    ("zh-Hant", "戰場前線復仇者骨直、。，！？；：「」『』《》龜灣"),
];

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// The letters of `text` no face has.
fn missing(text: &str) -> String {
    let text = units(text);
    let mut out = String::new();
    for at in 0..text.len() {
        let count = cluster(&text, at);
        if count > 0 && text[at] > 32 && advance(&text[at..at + count], 600).is_none() {
            out.push_str(&String::from_utf16_lossy(&text[at..at + count]));
        }
    }
    out
}

#[test]
fn every_alphabet_and_catalogue_has_its_glyphs() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for (code, letters) in ALPHABETS {
        set_language(code);
        assert_eq!(missing(letters), "", "{code}");
        let path = format!("../bfe-client/src/app/catalogue-{code}.json");
        let Ok(raw) = std::fs::read_to_string(&path) else { continue };
        let map: std::collections::BTreeMap<String, String> = serde_json::from_str(&raw).unwrap();
        for text in map.values() {
            for shown in [text.clone(), upper(text), lower(text), title(text)] {
                assert_eq!(missing(&shown), "", "{code}: {shown}");
            }
        }
    }
    let all: String = (0xac00..=0xd7a3).chain(0x4e00..=0x9fa5).chain(0x3041..=0x3096).chain(0x30a1..=0x30fa)
        .filter_map(char::from_u32).collect();
    for code in ["en", "ja", "ko", "zh-Hans", "zh-Hant"] {
        set_language(code);
        assert_eq!(missing(&all), "", "{code}: names may hold any of these");
    }
    set_language("en");
}

#[test]
fn chinese_and_japanese_have_their_own_forms() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let picture = |code: &str, ch: &str| {
        set_language(code);
        let found = glyph(&units(ch), 500, 48., 1.).unwrap();
        set_language("en");
        let mut pixels = Vec::new();
        bfe_text::with_pixels(&mut 0, |side, all, _| {
            let [l, t, r, b] = found.uv.map(|v| (v * side as f64).round() as usize);
            (t..b).for_each(|y| pixels.extend_from_slice(&all[y * side + l..y * side + r]));
        });
        pixels
    };
    for ch in ["直", "骨"] {
        let [ja, hans, hant] = ["ja", "zh-Hans", "zh-Hant"].map(|code| picture(code, ch));
        assert!(ja != hans, "{ch}");
        assert!(ch != "骨" || hans != hant, "{ch}");
    }
}

#[test]
fn thai_marks_stack_above_each_other_and_move_no_pen() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let text = units("ที่น้ำปี่กู้");
    let counts: Vec<_> = (0..text.len()).map(|i| cluster(&text, i)).collect();
    assert_eq!(counts, [3, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 0]);
    let box_of = |s: &str| glyph(&units(s), 500, 64., 1.).unwrap().rect;
    let [bare, vowel, tone] = ["ท", "ที", "ที่"].map(box_of);
    assert!(vowel[1] < bare[1] - 0.05 && tone[1] < vowel[1] - 0.05, "{bare:?} {vowel:?} {tone:?}");
    assert!(box_of("กู")[3] > 0.1, "a vowel below the line");
    for (letter, marked) in [("ท", "ที่"), ("ก", "กู้")] {
        assert_eq!(advance(&units(letter), 500), advance(&units(marked), 500));
    }
}

#[test]
fn lines_break_between_words_and_never_before_a_closing_mark() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(words("Hold the line"), [("Hold", true), ("the", true), ("line", true)]);
    assert_eq!(words("전장에 오신 것을").len(), 3, "Korean keeps its words whole");
    let thai: Vec<_> = words("ยินดีต้อนรับสู่สนามรบ").into_iter().map(|w| w.0).collect();
    assert_eq!(thai, ["ยินดี", "ต้อนรับ", "สู่", "สนามรบ"]);
    let pieces: Vec<_> = words("「戦場」へ、ようこそ。").into_iter().map(|w| w.0).collect();
    assert_eq!(pieces.concat(), "「戦場」へ、ようこそ。");
    assert!(pieces.iter().all(|p| !p.starts_with(['」', '、', '。', 'ょ']) && !p.ends_with('「')), "{pieces:?}");
    let text = units("占领所有指挥所。");
    let mut marks = [false; 64];
    assert!(breaks(&text, &mut marks));
    assert!(marks[1] && !marks[0] && !marks[text.len() - 1]);
    assert!(!breaks(&units("CAPTURE"), &mut marks));
}

#[test]
fn case_follows_the_language() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    set_language("tr");
    assert_eq!(upper("ışık piyade"), "IŞIK PİYADE");
    assert_eq!(lower("IŞIK PİYADE"), "ışık piyade");
    assert_eq!(title("IŞIK İLE OYNA"), "Işık İle Oyna");
    set_language("en");
    assert_eq!((upper("infantry"), lower("INFANTRY")), ("INFANTRY".into(), "infantry".into()));
    for same in ["ยินดีต้อนรับสู่", "戦場へようこそ", "전장"] {
        assert_eq!((upper(same), lower(same), title(same)), (same.into(), same.into(), same.into()));
    }
}

#[test]
fn a_warm_frame_allocates_nothing_and_a_full_texture_recovers() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let lines = ["ยินดีต้อนรับสู่สนามรบ", "「戦場」へ、ようこそ。", "ЗАХВАТИТЕ ПОСТ", "전장에 오신"].map(units);
    let frame = || {
        bfe_text::begin_frame();
        let mut marks = [false; 64];
        for line in &lines {
            breaks(line, &mut marks);
            for at in 0..line.len() {
                let count = cluster(line, at);
                if count > 0 {
                    assert!(advance(&line[at..at + count], 600).is_some() || line[at] == 32);
                    let _ = glyph(&line[at..at + count], 600, 24., 1.);
                }
            }
        }
    };
    let began = std::time::Instant::now();
    frame();
    eprintln!("first frame of four lines: {:.2} ms", began.elapsed().as_secs_f64() * 1000.);
    let before = bfe_test_alloc::thread_allocations();
    frame();
    assert_eq!(bfe_test_alloc::thread_allocations(), before);
    // Far more letters than the texture holds, as a long list at a great size would ask for.
    let began = std::time::Instant::now();
    let mut short = 0;
    for code in 0x4e00..0x5e00u16 {
        if glyph(&[code], 600, 80., 1.).is_none() {
            short += 1;
            bfe_text::begin_frame();
            assert!(glyph(&[code], 600, 80., 1.).is_some());
        }
    }
    eprintln!("4096 large letters: {:.1} ms, {short} times full", began.elapsed().as_secs_f64() * 1000.);
    assert!(short > 1);
    frame();
    bfe_text::with_pixels(&mut 0, |side, pixels, _| assert_eq!((side, pixels.len()), (2048, 2048 * 2048)));
}
