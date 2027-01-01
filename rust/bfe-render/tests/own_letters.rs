//! A game's bitmap font completed with our faces: its own letters do not change, every other
//! letter measures as it is drawn, and a line seen before costs no allocation.
use bfe_render::interface::{anchor, Batch, Font, Glyph};
use std::sync::Mutex;

#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();
/// The display language belongs to the whole process.
static ONE: Mutex<()> = Mutex::new(());

fn font() -> Font {
    let glyph = |code: u16| (code, Glyph { page: 4, advance: 7.4, bounds: [0., 3., 6., 15.], uv: [0., 0., 1., 1.] });
    let mut font = Font { height: 20., glyphs: (33..=255).map(glyph).collect(), own: None };
    font.glyphs.insert(32, Glyph { page: 4, advance: 5., ..Glyph::default() });
    font
}

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[test]
fn western_lines_are_drawn_as_before_and_every_line_as_it_measures() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (plain, mut full) = (font(), font());
    full.complete(9, 600, 1.);
    let boxes = |font: &Font, text: &[u16]| {
        let mut out = Vec::new();
        font.layout([10., 20.], text, 2, 1.3, 1., 1., |g, rect| out.push((g.page, rect)));
        out
    };
    let line = units("Größe: 12, ça va?");
    assert_eq!(boxes(&plain, &line), boxes(&full, &line));
    for text in ["Захват", "ที่นี่", "戦場へ", "전장", "Łódź 12"] {
        let text = units(text);
        let found = boxes(&full, &text);
        let width = full.width(&text, 1.3, 1.);
        assert!(found.iter().any(|(page, _)| *page == 9));
        let [left, right] = [10. - width / 2., 10. + width / 2.];
        assert!(found.iter().all(|(_, r)| r[0] > left - 2. && r[2] < right + 2.), "{left} {right} {found:?}");
        // On the game font's baseline (15 below the line's top).
        let base = found.iter().filter(|(page, _)| *page == 9).map(|(_, r)| r[3]).fold(0., f64::max);
        assert!((base - (20. + 15. * 1.3)).abs() < 6., "{base}");
    }
}

#[test]
fn a_word_keeps_to_one_face_in_a_language_the_font_cannot_write() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut font = font();
    font.complete(9, 600, 1.);
    let pages = |text: &str| {
        let mut out = Vec::new();
        font.layout([0.; 2], &units(text), 0, 1., 1., 1., |g, _| out.push(g.page));
        out
    };
    assert_eq!(pages("Łan ma 5"), [9, 9, 9, 4, 4, 4]);
    bfe_text::set_language("pl");
    assert_eq!(pages("Łan ma 5"), [9, 9, 9, 9, 9, 4]);
    bfe_text::set_language("en");
}

#[test]
fn a_warm_line_allocates_nothing() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut font = font();
    font.complete(9, 600, 1.);
    let mut batch = Batch::new();
    let lines = ["Захватите пост", "ที่นั่นมีน้ำ", "「戦場」へ", "Ammo 250"].map(units);
    let mut frame = || {
        bfe_text::begin_frame();
        batch.begin();
        for (i, line) in lines.iter().enumerate() {
            font.draw(&mut batch, anchor(0.5, 0.5, false, 768.), 0., i as f64 * 20., line, [1.; 4], 2, 1., 1., 0.);
        }
        batch.count
    };
    let first = frame();
    let before = bfe_test_alloc::thread_allocations();
    assert_eq!(frame(), first);
    assert_eq!(bfe_test_alloc::thread_allocations(), before);
}

#[test]
fn a_long_word_costs_as_much_a_letter_as_a_short_one() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut font = font();
    font.complete(9, 600, 1.);
    let time = |count: usize| {
        let word = vec![u16::from(b'x'); count];
        (0..30).map(|_| {
            let began = std::time::Instant::now();
            assert!(font.width(std::hint::black_box(&word), 1., 1.) > 0.);
            began.elapsed().as_secs_f64()
        }).fold(f64::MAX, f64::min)
    };
    let (short, long) = (time(128), time(4096));
    eprintln!("a word of 128 letters: {:.1} us, of 4096: {:.1} us", short * 1e6, long * 1e6);
    assert!(long < short * 32. * 4., "{short} {long}");
}

#[test]
fn a_font_without_an_accent_gives_the_whole_word_to_our_face() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut font = font();
    font.glyphs.remove(&0xe9);
    font.complete(9, 600, 1.);
    let pages = |font: &Font, text: &str| {
        let mut out = Vec::new();
        font.layout([0.; 2], &units(text), 0, 1., 1., 1., |g, _| out.push(g.page));
        out
    };
    assert_eq!(pages(&font, "café or"), [9, 9, 9, 9, 4, 4]);
    assert_eq!(pages(&font, "cafe\u{301} or"), [9, 9, 9, 9, 4, 4]);
    // No font has these: a question mark of the game's own, and nothing for a mere control.
    assert_eq!(pages(&font, "ب😃"), [4, 4]);
    assert_eq!(pages(&font, "a\u{202e}b"), [4, 4]);
    font.glyphs.remove(&63);
    assert_eq!(pages(&font, "ب"), [9]);
}
