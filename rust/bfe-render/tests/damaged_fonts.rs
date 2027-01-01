//! Without the file for Chinese, Japanese and Korean, or with a damaged one, a battle shows a
//! question mark for each letter it cannot draw, says why once, and goes on.
use bfe_render::interface::{Font, Glyph};
use std::process::Command;

const CHILD: &str = "BFE_DAMAGED_FONTS_CHILD";

fn lines() {
    let glyph = |code: u16| (code, Glyph { page: 4, advance: 7., bounds: [0., 3., 6., 15.], uv: [0., 0., 1., 1.] });
    let mut font = Font { height: 20., glyphs: (33..=255).map(glyph).collect(), own: None };
    font.glyphs.insert(32, Glyph { page: 4, advance: 5., ..Glyph::default() });
    font.complete(9, 600, 1.);
    for (text, count) in [("한국어", 3), ("戦場へ", 3), ("占领", 2), ("Жук 한", 4), ("ทีมี", 2)] {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut drawn = Vec::new();
        font.layout([0.; 2], &text, 0, 1., 1., 1., |g, rect| drawn.push((g.page, rect[2] - rect[0])));
        assert_eq!(drawn.len(), count, "{drawn:?}");
        assert!(drawn.iter().all(|(_, width)| *width > 0.) && font.width(&text, 1., 1.) >= 6. * count as f64);
    }
}

#[test]
fn a_missing_or_damaged_collection_leaves_question_marks_and_one_line_in_the_log() {
    if std::env::var_os(CHILD).is_some() {
        return lines();
    }
    let whole = std::fs::read("../bfe-client/assets/fonts/noto-sans-cjk.ttc").unwrap();
    // A damaged Korean face can leave the Japanese family used to open the file intact.
    let mut partial = whole.clone();
    let korean = u32::from_be_bytes(partial[16..20].try_into().unwrap()) as usize;
    partial[korean..korean + 4].fill(0);
    let folder = std::env::temp_dir().join(format!("bfe-damaged-fonts-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    for (bytes, lines) in [(None, 1), (Some(&whole[..4096]), 1), (Some(&whole[..whole.len() / 2]), 1), (Some(&[7; 9000][..]), 1), (Some(&partial[..]), 1), (Some(&whole[..]), 0)] {
        let file = folder.join("noto-sans-cjk.ttc");
        match bytes {
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
            None => assert!(!file.exists()),
        }
        // Away from the source tree, whose own copy a debug build would find.
        let run = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_missing_or_damaged_collection_leaves_question_marks_and_one_line_in_the_log", "--nocapture"])
            .envs([(CHILD, "1".as_ref()), ("BFE_FONTS", folder.as_os_str())])
            .current_dir(&folder)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{log}{}", String::from_utf8_lossy(&run.stdout));
        assert_eq!(log.lines().filter(|l| l.starts_with("text: ")).count(), lines, "{log}");
    }
    std::fs::remove_dir_all(&folder).unwrap();
}
