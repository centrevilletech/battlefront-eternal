//! Every display language can be written: each letter of its alphabet and each character of
//! its catalogue has a glyph, without any font of the computer.
use bfe_text::{advance, breaks, cluster, glyph, lower, set_language, upper, words};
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
            for shown in [text.clone(), upper(text), lower(text)] {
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
        self::picture(found)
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
    set_language("en");
    assert_eq!((upper("infantry"), lower("INFANTRY")), ("INFANTRY".into(), "infantry".into()));
    for same in ["ยินดีต้อนรับสู่", "戦場へようこそ", "전장"] {
        assert_eq!((upper(same), lower(same)), (same.into(), same.into()));
    }
}

#[test]
fn a_warm_frame_allocates_nothing() {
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
}

/// The coverage a letter's `uv` names.
fn picture(found: bfe_text::Drawn) -> Vec<u8> {
    let [l, t, r, b] = found.uv.map(|v| (v * bfe_text::SIDE as f64).round() as usize);
    bfe_text::read_pixels(|all| (t..b).flat_map(|y| all[y * bfe_text::SIDE + l..y * bfe_text::SIDE + r].to_vec()).collect())
}

#[test]
fn long_chat_in_mixed_scripts_never_loses_a_letter() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // A battle's own words stay on the screen while 1,500 new lines of chat pass, twenty at a
    // time and each of other letters: many times what the texture holds.
    let own = units("지휘 초소를 점령하라 탄약 체력 증원군");
    let letter = |n: usize| match n % 3 {
        0 => 0x4e00 + (n * 7919 % 20000) as u16,
        1 => 0xac00 + (n * 7907 % 11000) as u16,
        _ => 0x410 + (n * 31 % 64) as u16,
    };
    let (mut first, mut seen, mut slowest) = (None, 0, 0.);
    for line in 0..1500 {
        let began = std::time::Instant::now();
        bfe_text::begin_frame();
        let chat = (line * 40..(line + 20) * 40).map(letter);
        let shown: Vec<_> = own.iter().copied().filter(|&c| c > 32).chain(chat)
            .map(|c| (c, glyph(&[c], 600, 34., 1.).unwrap())).collect();
        slowest = f64::max(slowest, began.elapsed().as_secs_f64() * 1000.);
        assert!(shown.iter().all(|(_, g)| g.uv[0] < g.uv[2]), "line {line}");
        // The letters of this frame hold their own pictures, and those drawn for good stay sharp.
        let mut places: Vec<_> = shown.iter().map(|(c, g)| (g.uv.map(|v| (v * 2048.) as u32), *c)).collect();
        places.sort_unstable();
        places.dedup();
        assert!(places.windows(2).all(|two| two[0].0 != two[1].0), "line {line}");
        let now: Vec<_> = shown[..8].iter().map(|(_, g)| picture(*g)).collect();
        assert!(*first.get_or_insert_with(|| now.clone()) == now, "line {line}");
        bfe_text::with_pixels(&mut seen, |row, rows| assert!(row * bfe_text::SIDE + rows.len() <= bfe_text::SIDE * bfe_text::SIDE));
    }
    eprintln!("slowest of 1500 frames of chat: {slowest:.2} ms");
}

#[test]
fn one_frame_with_too_many_large_letters_shows_them_all_and_the_next_ones_rest() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = 0;
    let mut last = 0;
    for frame in 0..6 {
        let began = std::time::Instant::now();
        bfe_text::begin_frame();
        let lost = (0..256).filter(|n| glyph(&[0x4e00 + n * 11], 600, 200., 1.).is_none_or(|g| g.uv[0] >= g.uv[2])).count();
        eprintln!("256 letters of 160 pixels, frame {frame}: {:.2} ms", began.elapsed().as_secs_f64() * 1000.);
        assert_eq!(lost, 0, "frame {frame}");
        last = 0;
        bfe_text::with_pixels(&mut seen, |_, rows| last += rows.len());
    }
    assert_eq!(last, 0, "the same letters are not drawn again in every frame");
}

#[test]
fn stacked_marks_stay_in_their_line() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let letter = |text: &str| {
        let text = units(text);
        assert_eq!(cluster(&text, 0), text.len(), "one picture");
        (glyph(&text, 600, 32., 1.).unwrap(), advance(&text, 600).unwrap())
    };
    // What Thai and Vietnamese write, and how far that reaches.
    for (marked, bare) in [
        ("ที่", "ท"), ("ปี่", "ป"), ("กู้", "ก"), ("สิ์", "ส"), ("e\u{302}\u{301}", "e"), ("a\u{323}\u{302}", "a"), ("A\u{308}", "A"),
    ] {
        let (got, plain) = (letter(marked), letter(bare));
        assert!(got.0 != plain.0 && (got.1 - plain.1).abs() < 0.02, "{marked}");
    }
    assert!(letter("น้ำ").1 > letter("น").1 + 0.2, "sara am keeps its own width");
    assert!(letter("A\u{302}\u{303}").0 != letter("A\u{302}").0, "a Vietnamese capital keeps both");
    // Every Thai letter with every vowel and tone: no mark is left out.
    let mut reach = [0f64, 0f64];
    for base in ('ก'..='ฮ').filter(|c| !"ฤฦ".contains(*c)) {
        bfe_text::begin_frame();
        for vowel in ['\u{e31}', '\u{e34}', '\u{e35}', '\u{e36}', '\u{e37}', '\u{e38}', '\u{e39}'] {
            let low = letter(&format!("{base}{vowel}")).0;
            assert!(low != letter(&base.to_string()).0, "{base}{vowel}");
            reach[1] = reach[1].max(low.rect[3]);
            for tone in '\u{e48}'..='\u{e4c}' {
                let high = letter(&format!("{base}{vowel}{tone}")).0;
                assert!(high.rect[1] < low.rect[1], "{base}{vowel}{tone}");
                reach[0] = reach[0].min(high.rect[1]);
            }
        }
    }
    eprintln!("Thai reaches {reach:?}");
    let marks = ['\u{300}', '\u{301}', '\u{302}', '\u{303}', '\u{308}', '\u{30a}', '\u{323}', '\u{e34}', '\u{e35}', '\u{e37}', '\u{e39}', '\u{e48}', '\u{e49}', '\u{e4a}', '\u{e4c}'];
    for base in "aAÅÂgĄТйทปฎญ戦가 ".chars() {
        bfe_text::begin_frame();
        let plain = advance(&units(&base.to_string()), 600).unwrap();
        for first in marks {
            for second in marks {
                for times in [1, 5] {
                    let text: String = std::iter::once(base).chain([first, second].repeat(times)).collect();
                    let (found, moved) = letter(&text);
                    assert!((moved - plain).abs() < 0.1, "{text:?} moves the pen by {moved}, not {plain}");
                    reach = [reach[0].min(found.rect[1]), reach[1].max(found.rect[3])];
                }
            }
        }
        let many: String = std::iter::once(base).chain(std::iter::repeat_n('\u{301}', 200)).collect();
        assert_eq!(letter(&many), letter(&format!("{base}\u{301}")));
    }
    eprintln!("marks reach {reach:?}");
    assert!(reach[0] > -1.3 && reach[1] < 0.62, "{reach:?}");
    for none in ["\u{202e}", "\u{2066}", "\u{200b}", "\u{200d}", "\u{feff}"] {
        assert_eq!((advance(&units(none), 600), glyph(&units(none), 600, 32., 1.)), (Some(0.), Some(Default::default())));
    }
}

#[test]
fn decomposed_names_keep_both_vietnamese_marks() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // Comparing atlas coordinates alone can pass when two slots contain the same ink.
    for (split, composed) in [
        ("e\u{302}\u{301}", "ế"), ("a\u{323}\u{302}", "ậ"), ("A\u{302}\u{303}", "Ẫ"),
        ("o\u{31b}\u{301}", "ớ"), ("u\u{308}", "ü"), ("n\u{303}", "ñ"),
    ] {
        for size in [10., 32., 64.] {
            let drawn = |s| glyph(&units(s), 600, size, 1.).unwrap();
            let (a, b) = (drawn(split), drawn(composed));
            assert!(picture(a) == picture(b) && a.rect == b.rect, "{split:?} must look like {composed} at {size}px");
            assert_eq!(advance(&units(split), 600), advance(&units(composed), 600));
        }
    }
}
