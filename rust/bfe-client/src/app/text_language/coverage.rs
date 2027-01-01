//! Every text the menus can show has an entry in each complete catalogue.
//!
//! The sources are read as text: a new `caption("...")`, `say!("...")`, `Theme.localized("...")`,
//! menu row or sentence of the installer and the preparation that no catalogue holds fails here
//! with its file and line. Add the text to the catalogues, or to one of the lists below when no
//! player reads it on a page.
use super::language;
use bfe_family::GameFamily;
use bfe_interface::hotkeys::{hotkey_rows_for, tabs_for};
use bfe_render::hud_model2::message;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// Sentences of the other crates that stay English, by how they begin: the account commands
/// answer in a terminal, products keep their names, and the rest only reach a log or a file.
const UNSEEN: [&str; 33] = [
    "Invalid {}: {e}",
    "Failed reading {}",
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
    "Unsupported binary VDF",
    "Unsupported ZIP compression method",
    "Unsupported archive compression method",
    "MENU THEME: {",
    "BATTLE SIZE: {",
    "DIFFICULTY: {",
    "RESOLUTION: NATIVE",
    "ANTIALIASING: HIGH",
    "SHADOWS: HIGH",
    "WATER QUALITY: ULTRA",
    "MASTER VOLUME: {",
    "MUSIC VOLUME: {",
    "EFFECTS VOLUME: {",
    "INTERFACE VOLUME: {",
    "MOUSE SENSITIVITY: {",
    "INVERT Y AXIS: {",
];

/// Files of the client whose sentences are the battle's own or go to a log or a command line.
const NO_PAGE: [&str; 9] = ["bench", "cli", "icon_", "platform_smoke", "script", "gpu_probe", "slint_motion", "frame_log", "page_font"];

/// Parts of the menus' code that live in bfe-client-core, where the battle's code uses them too:
/// checked as the menus' own files (and the rumble table as the controllers').
const MENU_FILES: [&str; 6] = ["page_surfaces.rs", "captions.rs", "desktop_paths.rs", "fallback_font.rs", "rgba_texture.rs", "graphics/gl_window.rs"];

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

/// Words in capitals that no page shows: names of variables, files, formats and programs, and
/// names that every language writes the same.
const CODES: [&str; 66] = [
    "OMARCHY", "USERPROFILE", "REALLY ", "PAGEUP", "PAGEDOWN", "RETURN", "KEY: {key}", "RIFF", "WEBP", "VALLEY", "APPIMAGE",
    "IOKIT", "XINPUT", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", "FOLDERS", "GOG", "BATTLEFRONT", "THE", "STAR", "WARS", "AND", "BFII",
    "BATTLEFRONT\n(2004)", "BATTLEFRONT\nII\n(2005)", "AGX", "BFESERVER ({host}:{})", "BATTLEFRONT ETERNAL", "WINDIR", "STEAMCMD",
    "PATH", "APPDIR", "IHDR", "TMPDIR", "TMP", "TEMP", "ERROR", "DISPATCH", "LOCALAPPDATA", "PYTHONUTF8", "PYTHONDONTWRITEBYTECODE",
    "SWBF2", "PYTHONUNBUFFERED", "PYTHONIOENCODING", "PYTHONHOME", "PYTHONPATH", "APPDATA", "INFO", "BODY", "BF2RPAK1", "BF2RBIN1",
    "POST", "HTTP {status}", "RECOMPLAUNCHER", "SIDE", "SYSTEM.CNF", "DATA", "PROGRAMFILES(X86)", "PROGRAMFILES", "BLOCKED",
    "INACTIVE", "SIM {sim_num} ✓", "BFP?", "BFP!", "IPV4", "IPV6", "EXIT TO ",
];

/// Texts of the page files that stay as they are: fonts, product names, badges, and the controls
/// that only a test page shows.
const AS_IS: [&str; 17] = [
    "BATTLEFRONT",    "BATTLEFRONT ETERNAL",
    "Saira Thin", "DejaVu Sans Mono", "INPUT AND COMPOSITING", "ACTIVATE", "ACTIVATED ", "DRAG", "Input stays in this window",
    "Eternal", "Ag", "My Battlefront server", "Enter", "Esc", "REP", "IMP", "REB",
];

/// How an error with a file begins: each is told by one of a few texts of the catalogue.
const WORK: [&str; 2] = ["Failed ", "Could not "];

/// How the names of speakers begin.
const CHANNEL: [&str; 9] = ["LEFT", "RIGHT", "CENTRE", "LFE", "SURROUND", "FRONT", "BACK", "SIDE", "TOP"];

/// Files whose words in capitals are short labels with an entry of their own ("TOUCH: FIRE").
const PLACES: [(&str, &str); 2] = [("input/touch.rs", "TOUCH"), ("online/sound_output.rs", "SPEAKER")];

fn crates() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned() }

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())).flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) && !path.to_string_lossy().contains("test") && !path.ends_with("gallery.slint") {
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

/// The statement or element a place of a page file belongs to, up to that place.
fn statement(source: &str, at: usize) -> &str {
    let start = source[..at].rfind([';', '{', '}']).map_or(0, |end| end + 1);
    source[start..at].trim_start()
}

/// The name of the element whose braces surround a place of a page file.
fn element(source: &str, at: usize) -> &str {
    let mut depth = 0;
    let open = source[..at].bytes().rposition(|byte| {
        match byte { b'}' => depth += 1, b'{' if depth > 0 => depth -= 1, b'{' => return true, _ => {} }
        false
    });
    let before = source[..open.unwrap_or(0)].trim_end();
    &before[before.rfind(|c: char| !c.is_alphanumeric() && c != '-').map_or(0, |end| end + 1)..]
}

/// The texts a component is given and draws as they come, as "PanelHead.label". Whoever uses
/// the component has to look them up.
fn given_texts(source: &str, out: &mut HashSet<String>) {
    for part in source.split("component ").skip(1) {
        let name = part.split(|c: char| !c.is_alphanumeric()).next().unwrap();
        for given in part.split("property <string> ").skip(1) {
            let given = given.split(|c: char| !c.is_alphanumeric() && c != '-').next().unwrap();
            let inside = ["localized(root.", "localized(self.", "localized(parent."].iter().any(|call| part.contains(&format!("{call}{given})")));
            if !inside { out.insert(format!("{name}.{given}")); }
        }
    }
}

/// Is this literal of a page file drawn without a look into the catalogue?
fn drawn_raw(statement: &str, element: &str, given: &HashSet<String>) -> bool {
    let looked_up = ["localized", "format-label"].iter().filter_map(|call| statement.rfind(call)).any(|call| {
        let inside = &statement[call..];
        inside.matches('(').count() > inside.matches(')').count()
    });
    let property = statement.split(':').next().unwrap();
    (property == "text" || given.contains(&format!("{element}.{property}"))) && !looked_up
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
        && !fixed.contains(['=', '#', '\\', '_', '<', '/']) && !fixed.chars().any(char::is_lowercase) && !CODES.contains(&text);
    // The work on a file that failed, in the words of whoever did it.
    let failed = ["Failed ", "Could not ", "Invalid ", "Unsupported ", "Cannot "].iter().any(|start| text.starts_with(start));
    sentence || row || failed
}

#[test]
fn every_text_the_menus_show_is_in_each_complete_catalogue() {
    let root = crates();
    let mut shown: Vec<(String, String)> = Vec::new();
    let mut raw = Vec::new();
    let mut add = |path: &Path, source: &str, at: usize, text: String| {
        let line = source[..at].matches('\n').count() + 1;
        shown.push((text, format!("{}:{line}", path.strip_prefix(&root).unwrap().display())));
    };
    let mut given = HashSet::new();
    for dir in ["bfe-client/ui", "bfe-ui/ui"] {
        let mut paths = Vec::new();
        files(&root.join(dir), "slint", &mut paths);
        for path in paths { given_texts(&shipped(&path), &mut given); }
    }
    for (dir, extension) in [("bfe-client/src", "rs"), ("bfe-client-core/src", "rs"), ("bfe-client/ui", "slint"), ("bfe-ui/ui", "slint")] {
        let mut paths = Vec::new();
        files(&root.join(dir), extension, &mut paths);
        assert!(paths.len() > 2, "{dir}");
        for path in paths {
            let source = shipped(&path);
            let name = path.file_name().unwrap().to_string_lossy();
            let place = PLACES.iter().find(|(file, _)| path.ends_with(file)).map(|(_, place)| *place);
            let mut word_of = None;
            let core = path.strip_prefix(root.join("bfe-client-core/src")).ok();
            let menus = (path.parent().is_some_and(|dir| dir.ends_with("app")) || core.is_some_and(|file| MENU_FILES.iter().any(|menu| file == Path::new(menu))))
                && !NO_PAGE.iter().any(|start| name.starts_with(start));
            let mut plural = false;
            for (at, text) in literals(&source) {
                let call = source[..at].trim_end_matches(|c: char| c.is_whitespace() || c == '&');
                // `caption_in("STEP", "Next")`: the first text says which of its meanings the second has.
                if call.ends_with("caption_in(") || call.ends_with("localized-in(") { word_of = Some(text); continue; }
                if let Some(place) = word_of.take() {
                    if call.ends_with("\",") { add(&path, &source, at, format!("{place}: {text}")); continue; }
                }
                if let Some(place) = place.filter(|_| on_a_page(&text, true)) {
                    add(&path, &source, at, if place == "SPEAKER" && !CHANNEL.iter().any(|part| text.starts_with(part)) { text } else { format!("{place}: {text}") });
                    continue;
                }
                // What the buttons of a controller do, drawn in capitals.
                if path.ends_with("input/controller.rs") && call.ends_with("=>") && text.contains(char::is_lowercase) {
                    add(&path, &source, at, text.to_uppercase());
                    continue;
                }
                if extension == "slint" {
                    let words = letters(&text) > 1 && text.starts_with(|c: char| c.is_ascii_uppercase()) && !text.starts_with("M 0") && !text.starts_with("M 1");
                    let statement = statement(&source, at);
                    let compared = call.ends_with(['=']) && !call.ends_with(" =") || source[at + 1 + text.len()..].starts_with("\" ==");
                    if !words || compared || statement.starts_with("export") || statement.starts_with("import") || AS_IS.contains(&text.as_str()) { continue; }
                    if drawn_raw(statement, element(&source, at), &given) { raw.push(format!("{}: {text:?}", path.display())); }
                    add(&path, &source, at, text);
                    continue;
                }
                let translated = ["say!(", "counted!(", "caption(", "told(", "browser_label(", ".localized("];
                let wanted = translated.iter().any(|name| call.ends_with(name)) && letters(&text) > 0
                    || (menus || path.parent().is_some_and(|dir| dir.ends_with("gamepad")) || core == Some(Path::new("rumble.rs"))) && on_a_page(&text, true) && !LOGS.iter().any(|name| call.ends_with(name));
                // The second text of a counted message is its English singular, which no catalogue holds.
                let singular = plural && call.ends_with("\",");
                plural = call.ends_with("counted!(");
                if wanted && !singular && !COMPOSED.iter().any(|start| text.starts_with(start)) { add(&path, &source, at, text); }
            }
        }
    }
    for dir in ["bfe-desktop/src", "bfe-online/src", "bfe-interface/src", "bfe-shell/src/screens"] {
        let mut paths = Vec::new();
        files(&root.join(dir), "rs", &mut paths);
        assert!(paths.len() > 5, "{dir}");
        for path in paths {
            let source = shipped(&path);
            for (at, text) in literals(&source) {
                let call = source[..at].trim_end();
                let left_out = LOGS.iter().any(|name| call.ends_with(name)) || text.contains(": {") && WORK.iter().any(|start| text.starts_with(start)) || UNSEEN.iter().chain(&COMPOSED).any(|start| text.starts_with(start))
                    || message::CAUSES.iter().any(|(start, _)| text.starts_with(start));
                if on_a_page(&text, true) && !left_out { add(&path, &source, at, text); }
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
    for game in [GameFamily::Swbf1, GameFamily::Swbf2] {
        for tab in tabs_for(game) {
            shown.push((tab.label.to_owned(), format!("the controls of {game:?}")));
            shown.extend(hotkey_rows_for(game, tab.id, &Default::default(), &Default::default()).into_iter().map(|row| (row.label, format!("the controls of {game:?}"))));
        }
    }
    shown.push(("SERVER: NEXT".into(), "what a server plays next".into()));
    shown.push(("Some files could not be handled: {error}".into(), "an error with a file".into()));
    assert!(raw.is_empty(), "drawn without a look into the catalogue, use Theme.localized:\n{}", raw.join("\n"));
    shown.extend(message::CAUSES.iter().map(|(start, key)| (key.to_string(), format!("an error that begins with {start:?}"))));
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
    let page = "text: wide ? \"Yes\" : Theme.localized(\"No\");";
    let raw: Vec<bool> = literals(page).iter().map(|(at, _)| drawn_raw(statement(page, *at), "Text", &HashSet::new())).collect();
    assert_eq!(raw, [true, false]);
    // A component that draws what it is given leaves the look into the catalogue to its user.
    let mut given = HashSet::new();
    given_texts("component Head { in property <string> label; text: root.label; }\ncomponent Knob { in property <string> label; text: Theme.localized(root.label); }", &mut given);
    let page = "a := Head { width: 1px; label: \"MODE\"; } Knob { Rectangle { } label: \"BACK\"; } Head { label: Theme.localized(\"ERA\"); }";
    let raw: Vec<bool> = literals(page).iter().map(|(at, _)| drawn_raw(statement(page, *at), element(page, *at), &given)).collect();
    assert_eq!(raw, [true, false, false]);
    assert_eq!(unnamed("Part {n} of {}"), "Part {} of {}");
    assert!(on_a_page("{} is not set up.", false) && !on_a_page("options-controls", true) && on_a_page("SHOW MAP", true));
}

/// Battle and transport code keep their English data. Check the producing sites too:
/// unlike a menu caption, a received string need not appear at its point of display.
#[test]
fn every_battle_notice_and_refusal_is_in_each_complete_catalogue() {
    let root = crates();
    let mut shown = Vec::new();
    for file in [
        "bfe-render/src/hud_model/panels.rs",
        "bfe-client-core/src/local/mission_view.rs",
        "bfe-client-core/src/local/tape.rs",
        "bfe-storage/src/replay.rs",
        "bfe-client-core/src/online/receiver.rs",
        "bfe-client-core/src/online/chat.rs",
        "bfe-client-core/src/online/client.rs",
        "bfe-client-core/src/online/lobby_client.rs",
        "bfe-client-core/src/online/info.rs",
        "bfe-client-core/src/online/match2005.rs",
        "bfe-transport/src/endpoint.rs",
        "sim/src/wire/revisions.rs",
        "bfe-server/src/main.rs",
        "bfe-server/src/local_server.rs",
        "bfe-server/src/udp_server.rs",
        "bfe-server/src/game_session.rs",
    ] {
        let source = shipped(&root.join(file));
        let start = shown.len();
        for (at, text) in literals(&source) {
            if text.is_empty() { continue; }
            let call = source[..at].trim_end();
            let line = call.rsplit_once('\n').map_or(call, |(_, tail)| tail);
            let close = call.rsplit_once(';').is_some_and(|(_, stmt)| stmt.contains(".close_peer("));
            let visible = match file.rsplit('/').next().unwrap() {
                "panels.rs" => statement(&source, at).starts_with("let english = ["),
                "mission_view.rs" => line.contains("_NOTICE: &str ="),
                "tape.rs" => text.ends_with('.') && text.contains(' '),
                "replay.rs" => call.ends_with("invalid("),
                "receiver.rs" => call.ends_with(".fault = Some(") || call.ends_with("Err(") || call.ends_with("ok_or("),
                "chat.rs" => call.ends_with("map_err(|_|") || call.ends_with("Err("),
                "client.rs" | "lobby_client.rs" => call.ends_with("return Err("),
                "info.rs" => text.starts_with("This server runs ") && text.contains("version of Battlefront Eternal"),
                "match2005.rs" => call.ends_with("Self::Malformed =>") || text.contains("{class}"),
                "endpoint.rs" => call.ends_with("Error("),
                "revisions.rs" => text.contains("Battlefront II"),
                "main.rs" => call.rsplit_once(';').is_some_and(|(_, stmt)| stmt.contains(".announce_system(")),
                "local_server.rs" => close,
                "game_session.rs" => call.ends_with("reason:"),
                "udp_server.rs" => close || call.ends_with("refused(") || line.contains("PASSWORD") && line.ends_with(": &str =")
                    || text.contains("{versions}") || text.contains("{what}") || text.contains("{credit}") || line.contains("const LEGACY:"),
                _ => unreachable!(),
            };
            if !visible { continue; }
            let place = format!("{file}:{}", source[..at].matches('\n').count() + 1);
            if text.contains("{versions}") {
                shown.push((text.replace("{versions}", ""), place.clone()));
                shown.push((text.replace("{versions}", " (your game: simulation {client}, this server: {server})"), place));
            } else if text.contains("{what}") {
                shown.push((text.replace("{what}", ""), place.clone()));
                shown.push((text.replace("{what}", " in its {parts}"), place));
            } else {
                shown.push((text.replace("{err}", "{reason}"), place));
            }
        }
        assert!(shown.len() > start, "no battle text found in {file}");
    }
    for (_, part) in bfe_content_native::fingerprint::play::PARTS {
        shown.push((part.into(), "game data refusal".into()));
    }
    // These labels arrive at run time from the player's prepared 2004 files.
    for label in [
        "ANTI AIR TURRET", "BARGE TURRET", "DEFENSIVE TURRET", "DISH TURRET", "FLAK BLASTER",
        "GEONOSIAN TURRET", "GUN TURRET", "HEAVY LASER", "HOTH TURRET", "TOWER TURRET",
        "Ammo Dispenser", "Control Zone", "Geonosian Turret", "Hoth Turret", "Minigun Turret",
        "Arc Trooper", "Assault Gunner", "Battle Droid Anti Vehicle", "Battle Droid Infantry",
        "Battle Droid Pilot", "Battle Droid Sniper", "Geonosian Starfighter", "Imperial AT-AT Pilot",
        "Imperial Scout", "Kaadu", "Rebel Scout", "Republic Pilot", "Republic Scout", "Republic Trooper",
        "Speederbike", "Spider",
    ] {
        shown.push((label.into(), "2004 HUD or deployment label".into()));
    }
    for lang in language::ALL.iter().filter(|lang| lang.code() != "en" && lang.complete()) {
        let missing: Vec<_> = shown.iter().filter(|(key, _)| lang.lookup(key).is_none())
            .map(|(key, place)| format!("{place}: {key:?}")).collect();
        assert!(missing.is_empty(), "{} is missing battle texts:\n{}", lang.name(), missing.join("\n"));
    }
}

#[test]
fn an_unknown_protocol_error_has_a_translated_explanation_and_the_exact_detail() {
    // Preview affects the whole process. Other client tests expect English.
    if std::env::var_os("BFE_TEST_DISCONNECT_LANGUAGE").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("an_unknown_protocol_error_has_a_translated_explanation_and_the_exact_detail")
            .env("BFE_TEST_DISCONNECT_LANGUAGE", "1").output().unwrap();
        let said = String::from_utf8_lossy(&status.stdout);
        // The child's output is captured (it would land inside this program's own lines) and must
        // show exactly its one test passing: a filter that matched nothing would pass as well.
        assert!(status.status.success() && said.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
                "{said}{}", String::from_utf8_lossy(&status.stderr));
        return;
    }
    let detail = "unrecognized stream record 987 {v3}";
    for lang in language::available() {
        language::preview(lang);
        let actual = crate::app::battle_fault::disconnected(detail);
        if lang.code() == "en" {
            assert_eq!(actual, format!("DISCONNECTED: {detail}"));
        } else {
            let explanation = lang.lookup("The connection to the server closed.").unwrap();
            assert_eq!(actual, format!("{explanation}\n{detail}"));
        }
    }
}
