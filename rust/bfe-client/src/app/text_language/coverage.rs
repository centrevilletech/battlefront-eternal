//! Every text the menus can show has an entry in each complete catalogue.
//!
//! The sources are read as text: a new `caption("...")`, `say!("...")`, `Theme.localized("...")`,
//! menu row or sentence of the installer and the preparation that no catalogue holds fails here
//! with its file and line. Add the text to the catalogues, or to one of the lists below when no
//! player reads it on a page.
use super::language;
use bfe_render::hud_model2::message;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// Sentences of the other crates that stay English, by how they begin: the account commands
/// answer in a terminal, products keep their names, and the rest only reach a log or a file.
const UNSEEN: [&str; 16] = [
    "NVIDIA DLSS",
    "APPLE METALFX",
    "AMD FSR",
    "INTEL XESS",
    "RETURN",
    "{MARKER}; it follows",
    "Cannot read appeal.",
    "Write one line of up to",
    "Account requests require HTTPS.",
    "The directory returned an invalid account",
    "Open multiplayer in the game to set up",
    "Review the online notice in Multiplayer",
    "Enter one line for the reviewing",
    "Invitation issued.",
    "ANGLE (",
    "PLAYER 1",
];

/// Files of the client whose sentences are the battle's own or go to a log or a command line.
const NO_PAGE: [&str; 9] = ["bench", "cli", "icon_", "platform_smoke", "script", "gpu_probe", "slint_motion", "frame_log", "page_font"];

/// What writes a sentence to a log rather than to a page.
const LOGS: [&str; 8] = ["println!(", "print!(", "assert!(", "panic!(", "expect(", "log(", "unreachable!(", "debug_assert!("];

/// Sentences put together from parts, by how they begin. What each becomes is a catalogue entry
/// of its own, or is translated part by part.
const COMPOSED: [&str; 14] = [
    "This is one piece of an archive split into several.",
    "Changes apply next battle.",
    "DOWNLOADING {target}\n\n{} of {}{}.",
    "{PARTS_STILL_TO_ADD}",
    "{PARTS_FROM_RELEASES}",
    "{base} Server decides online.",
    "Conquest in {}.",
    "Left out {} program file{}",
    "Not enough free disk space. About {} is needed to prepare this mod",
    "Preparation stopped with an error ({how}){what}",
    "Players can join directly{}.",
    "Before you play online\n",
    "PRESS A KEY OR MOUSE BUTTON, OR SCROLL.",
    "BATTLEFRONT ETERNAL\nA fan-made mod",
];

fn crates() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned() }

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())).flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) && !path.to_string_lossy().contains("test") {
            out.push(path);
        }
    }
}

/// A file without its own tests, which stand last.
fn shipped(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    let tests = text.match_indices("#[cfg(test)]\nmod ").find(|(at, _)| {
        text[*at..].lines().nth(1).is_some_and(|line| line.ends_with('{'))
    });
    match tests { Some((at, _)) => text[..at].to_owned(), None => text }
}

/// Each string literal of a source file: where it starts, and what it says.
fn literals(source: &str) -> Vec<(usize, String)> {
    let (bytes, mut at, mut out) = (source.as_bytes(), 0, Vec::new());
    while at < bytes.len() {
        let rest = &source[at..];
        let skipped = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("r#\"") {
            rest.find("\"#").map_or(rest.len(), |end| end + 2)
        } else if rest.starts_with("r\"") && !source[..at].ends_with(|c: char| c.is_alphanumeric()) {
            rest[2..].find('"').map_or(rest.len(), |end| end + 3)
        } else if rest.starts_with("'\"'") || rest.starts_with("'\\\"'") {
            rest[2..].find('\'').unwrap() + 3
        } else {
            0
        };
        if skipped > 0 { at += skipped; continue; }
        if bytes[at] != b'"' { at += rest.chars().next().unwrap().len_utf8(); continue; }
        let start = at;
        let mut text = String::new();
        let mut chars = rest[1..].char_indices();
        while let Some((offset, c)) = chars.next() {
            match c {
                '"' => { at = start + 1 + offset + 1; break; }
                '\\' => match chars.next().unwrap().1 {
                    'n' => text.push('\n'),
                    '\n' => {
                        let left = chars.as_str().trim_start();
                        let gap = chars.as_str().len() - left.len();
                        let skip = chars.as_str()[..gap].chars().count();
                        for _ in 0..skip { chars.next(); }
                    }
                    'u' => {
                        let code: String = chars.by_ref().map(|(_, c)| c).take_while(|c| *c != '}').filter(|c| *c != '{').collect();
                        text.extend(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32));
                    }
                    other => text.push(other),
                },
                other => text.push(other),
            }
        }
        assert!(at > start, "a literal without an end: {:.60}", rest);
        out.push((start, text));
    }
    out
}

/// A text with its values unnamed, since the other crates name them their own way.
fn unnamed(text: &str) -> String {
    let mut inside = false;
    text.chars().filter(|c| {
        let value = inside && *c != '}';
        inside = match c { '{' => true, '}' => false, _ => inside };
        !value
    }).collect()
}

/// Is the text an entry, or are its lines and its sentences each one?
fn sentences_known(known: &HashSet<String>, text: &str) -> bool {
    if known.contains(text) { return true; }
    let text = text.trim();
    if letters(text) == 0 || known.contains(text) { return true; }
    if let Some((first, rest)) = text.split_once('\n') { return sentences_known(known, first) && sentences_known(known, rest); }
    // A value that is a sentence of its own may stand in front.
    if let Some(rest) = text.strip_prefix("{} ") { if sentences_known(known, rest) { return true; } }
    text.match_indices(['.', '?', '!', ':']).any(|(at, _)| {
        text[at + 1..].starts_with(' ') && known.contains(&text[..=at]) && sentences_known(known, &text[at + 1..])
    })
}

fn letters(text: &str) -> usize { unnamed(text).chars().filter(|c| c.is_alphabetic()).count() }

/// Is this literal a whole sentence or a row in capitals, so text for a page?
fn on_a_page(text: &str, rows: bool) -> bool {
    let fixed = unnamed(text);
    let sentence = text.contains(' ') && text.ends_with(['.', '?']) && text.starts_with(|c: char| c == '{' || c.is_ascii_uppercase());
    let row = rows && letters(text) > 2 && text.starts_with(|c: char| c.is_ascii_uppercase())
        && !fixed.contains(['=', '#', '\\', '_', '<']) && !fixed.chars().any(char::is_lowercase);
    sentence || row
}

#[test]
fn every_text_the_menus_show_is_in_each_complete_catalogue() {
    let root = crates();
    let mut shown: Vec<(String, String)> = Vec::new();
    let mut add = |path: &Path, source: &str, at: usize, text: String| {
        let line = source[..at].matches('\n').count() + 1;
        shown.push((text, format!("{}:{line}", path.strip_prefix(&root).unwrap().display())));
    };
    for (dir, extension) in [("bfe-client/src", "rs"), ("bfe-ui/ui", "slint")] {
        let mut paths = Vec::new();
        files(&root.join(dir), extension, &mut paths);
        assert!(paths.len() > 5, "{dir}");
        for path in paths {
            let source = shipped(&path);
            let name = path.file_name().unwrap().to_string_lossy();
            let menus = path.parent().is_some_and(|dir| dir.ends_with("app")) && !NO_PAGE.iter().any(|start| name.starts_with(start));
            let mut plural = false;
            for (at, text) in literals(&source) {
                let call = source[..at].trim_end_matches(|c: char| c.is_whitespace() || c == '&');
                let translated = ["say!(", "counted!(", "caption(", "told(", "browser_label(", ".localized("];
                let wanted = translated.iter().any(|name| call.ends_with(name)) && letters(&text) > 0
                    || menus && on_a_page(&text, false) && !LOGS.iter().any(|name| call.ends_with(name));
                // The second text of a counted message is its English singular, which no catalogue holds.
                let singular = plural && call.ends_with("\",");
                plural = call.ends_with("counted!(");
                if wanted && !singular && !COMPOSED.iter().any(|start| text.starts_with(start)) { add(&path, &source, at, text); }
            }
        }
    }
    for (dir, rows) in [("bfe-desktop/src", false), ("bfe-online/src", false), ("bfe-interface/src", true), ("bfe-shell/src/screens", false)] {
        let mut paths = Vec::new();
        files(&root.join(dir), "rs", &mut paths);
        assert!(paths.len() > 5, "{dir}");
        for path in paths {
            let source = shipped(&path);
            for (at, text) in literals(&source) {
                let left_out = UNSEEN.iter().chain(&COMPOSED).any(|start| text.starts_with(start))
                    || message::DAMAGED.iter().any(|start| text.starts_with(start));
                if on_a_page(&text, rows) && !left_out { add(&path, &source, at, text); }
            }
        }
    }
    use bfe_shell::screens::match_pages::{Kind, CONTROLS};
    for control in CONTROLS {
        let values: Vec<&str> = match control.kind {
            Kind::Choice(names) => names.to_vec(),
            Kind::Slider { zero, .. } => zero.into_iter().collect(),
        };
        for text in [control.label, control.help].into_iter().chain(values) {
            shown.push((text.to_owned(), format!("match setting {}", control.id)));
        }
    }
    shown.push((message::DAMAGED_TEXT.to_owned(), "a damaged archive".into()));
    assert!(shown.len() > 1500, "only {} texts were found", shown.len());

    for lang in language::ALL.iter().filter(|lang| lang.code() != "en" && lang.complete()) {
        let known: HashSet<String> = lang.keys().map(unnamed).collect();
        let covered = |text: &str| {
            let key = unnamed(text);
            // A key's name on the keyboard, and a row that is drawn with a colon after it.
            sentences_known(&known, &key) || known.contains(&format!("{key}:")) || known.contains(&format!("KEY: {key}"))
        };
        let missing: Vec<String> = shown.iter().filter(|(text, _)| !covered(text)).map(|(text, place)| format!("{place}: {text:?}")).collect();
        assert!(missing.is_empty(), "{} shows {} texts in English:\n{}", lang.name(), missing.len(), missing.join("\n"));
    }
}

#[test]
fn the_source_reader_sees_what_a_page_would_show() {
    let source = "say!(\"A \\\"b\\\"\\n{x} c.\") // \"no\"\n'\"' caption(\"One \\\n   two\")";
    let texts: Vec<String> = literals(source).into_iter().map(|(_, text)| text).collect();
    assert_eq!(texts, ["A \"b\"\n{x} c.", "One two"]);
    let known = HashSet::from(["One.".to_owned(), "Two {}: three.".to_owned()]);
    assert!(sentences_known(&known, "{} One. Two {}: three.\n\nOne.") && !sentences_known(&known, "One. Two."));
    assert_eq!(unnamed("Part {n} of {}"), "Part {} of {}");
    assert!(on_a_page("{} is not set up.", false) && !on_a_page("options-controls", true) && on_a_page("SHOW MAP", true));
}
