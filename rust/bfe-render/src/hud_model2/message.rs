//! Whole sentences in the chosen text language, with named values and counts.
//!
//! A message is one complete English sentence. Its values stand in it as `{name}`, so a
//! translation may move them. A counted message has a form for every plural category its
//! language knows (CLDR cardinal rules): the forms are the catalogue entries `key|one`,
//! `key|few` and `key|many`, and the plain key is every other count.
use super::language::{self, Language};
use std::{
    cell::RefCell,
    collections::HashMap,
    fmt::{Display, Write},
    sync::OnceLock,
};

/// A value of a message: its name between the braces, and what stands there.
pub type Value<'a> = (&'a str, &'a dyn Display);

/// `key` in the chosen language with its values put in.
pub fn message(key: &str, values: &[Value]) -> String {
    fill(language::active().lookup(key).unwrap_or(key), values)
}

/// The message `plural` for `n` things, `singular` being its English text for one.
/// Both name the count `{n}`.
pub fn counted(plural: &str, singular: &str, n: usize, values: &[Value]) -> String {
    counted_in(language::active(), plural, singular, n, values)
}

fn counted_in(lang: Language, plural: &str, singular: &str, n: usize, values: &[Value]) -> String {
    let form = match category(lang.code(), n) {
        "other" => None,
        form => lang.lookup(&format!("{plural}|{form}")),
    };
    let text = form
        .or_else(|| lang.lookup(plural))
        .unwrap_or(if n == 1 { singular } else { plural });
    let mut all: Vec<Value> = vec![("n", &n)];
    all.extend_from_slice(values);
    fill(text, &all)
}

/// The CLDR cardinal category (but for a Portuguese zero) of the whole number `n` in the language `code`.
pub fn category(code: &str, n: usize) -> &'static str {
    let (tens, units) = (n % 100, n % 10);
    let few = (2..=4).contains(&units) && !(12..=14).contains(&tens);
    match code {
        "ja" | "ko" | "th" | "zh-Hans" | "zh-Hant" => "other",
        // Portuguese counts nothing in the plural on a page: "0 servidores".
        "fr" if n < 2 => "one",
        "pl" if n == 1 => "one",
        "ru" | "uk" if units == 1 && tens != 11 => "one",
        "pl" | "ru" | "uk" if few => "few",
        "pl" | "ru" | "uk" => "many",
        _ if n == 1 => "one",
        _ => "other",
    }
}

/// `text` with every `{name}` of `values` put in. Braces around anything else stay, and
/// so do braces inside a value: a player or a file may be named like that.
pub fn fill(text: &str, values: &[Value]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let named = rest.find('}').and_then(|end| {
            values.iter().find(|(name, _)| *name == &rest[1..end]).map(|(_, value)| (end, value))
        });
        match named {
            Some((end, value)) => {
                let _ = write!(out, "{value}");
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whole sentences after one another, as the chosen language spaces them.
pub fn sentences<S: AsRef<str>>(parts: impl IntoIterator<Item = S>) -> String {
    let gap = if matches!(language::active().code(), "ja" | "zh-Hans" | "zh-Hant") { "" } else { " " };
    let mut out = String::new();
    for part in parts {
        let part = part.as_ref().trim();
        if part.is_empty() { continue; }
        if !out.is_empty() { out.push_str(gap); }
        out.push_str(part);
    }
    out
}

/// Names in a row: "A", "A and B", "A, B and C".
pub fn listed<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> String {
    listed_in(language::active(), names)
}

fn listed_in<S: AsRef<str>>(lang: Language, names: impl IntoIterator<Item = S>) -> String {
    let names: Vec<S> = names.into_iter().collect();
    let Some((last, rest)) = names.split_last() else { return String::new() };
    if rest.is_empty() { return last.as_ref().to_owned(); }
    let first = rest.iter().map(S::as_ref).collect::<Vec<_>>().join(", ");
    let key = "{first} and {second}";
    fill(lang.lookup(key).unwrap_or(key), &[("first", &first), ("second", &last.as_ref())])
}

/// `text` in capitals, as the chosen language writes them.
pub fn uppercase(text: &str) -> String {
    bfe_family::casing::uppercase(text, language::active().code())
}

/// What another part of the program says in English (the preparation tools, the updater, the
/// mod installer, a server that refused), in the chosen language. Their logs and answers stay
/// in English; the sentence is recognised here by the catalogue's own keys, with the values it
/// holds. Text no key covers comes back as it is. Never pass a player's or a host's words.
pub fn told(text: &str) -> String {
    let lang = language::active();
    if lang.code() == "en" || text.is_empty() { return text.to_owned(); }
    #[derive(Default)]
    struct Seen {
        language: usize,
        bytes: usize,
        messages: HashMap<String, String>,
    }
    thread_local!(static SEEN: RefCell<Seen> = RefCell::default());
    SEEN.with_borrow_mut(|seen| {
        if seen.language != lang.index() {
            seen.messages.clear();
            seen.bytes = 0;
            seen.language = lang.index();
        }
        if let Some(known) = seen.messages.get(text) { return known.clone(); }
        let out = told_in(lang, text);
        // Keep long lists of short labels warm without retaining large diagnostics.
        let size = text.len() + out.len();
        if size <= 8192 {
            if seen.messages.len() >= 1024 || seen.bytes + size > 256 * 1024 {
                seen.messages.clear();
                seen.bytes = 0;
            }
            seen.bytes += size;
            seen.messages.insert(text.to_owned(), out.clone());
        }
        out
    })
}

fn told_in(lang: Language, text: &str) -> String {
    if let Some(whole) = lang.lookup(text) { return whole.to_owned(); }
    if text.contains('\n') {
        if let Some(whole) = recognised(lang, text, 0) { return whole; }
        return text.split('\n').map(|line| told_in(lang, line)).collect::<Vec<_>>().join("\n");
    }
    let (bullet, text) = text.strip_prefix("\u{2022} ").map_or(("", text), |item| ("\u{2022} ", item));
    // Try only a bounded number of sentence endings at a time. A long list of
    // unknown messages must not try every prefix of every suffix or exhaust the stack.
    let ends: Vec<usize> = text.match_indices(['.', '?', '!', ':', '。', '？', '！'])
        .map(|(at, mark)| at + mark.len()).filter(|&end| text[end..].starts_with(' '))
        .chain([text.len()]).collect();
    let mut out = bullet.to_owned();
    let mut start = 0;
    let mut rest = ends.as_slice();
    while !rest.is_empty() {
        let window = &rest[..rest.len().min(8)];
        // A trailing message must not end up inside a filename or error value.
        let split = window.iter().rev().find_map(|&end| {
            if end == text.len() || rest.len() > 8 { return None; }
            lang.lookup(text[end..].trim_start())?;
            Some((end, recognised(lang, &text[start..end], 0)?))
        });
        let known = split.or_else(|| window.iter().rev().find_map(|&end| {
            Some((end, recognised(lang, &text[start..end], 0)?))
        }));
        let end = if let Some((end, shown)) = known {
            out.push_str(&shown);
            end
        } else {
            let part = &text[start..rest[0]];
            if part.contains(" \u{b7} ") {
                out.push_str(&part.split(" \u{b7} ").map(|v| recognised(lang, v, 0).unwrap_or_else(|| v.to_owned())).collect::<Vec<_>>().join(" \u{b7} "));
            } else {
                out.push_str(part);
            }
            rest[0]
        };
        start = text.len() - text[end..].trim_start().len();
        if !matches!(lang.code(), "ja" | "zh-Hans" | "zh-Hant") { out.push_str(&text[end..start]); }
        rest = &rest[rest.partition_point(|&at| at <= end)..];
    }
    out
}

/// Values that are themselves sentences of the program, so they are translated too.
const SPOKEN: [&str; 19] = ["output", "asked", "games", "relay", "button", "reason", "message", "step", "what", "where", "status", "details", "detail", "copy", "how", "label", "time", "text", "advice"];

/// Values that are whole numbers.
const NUMBERS: [&str; 7] = ["channels", "n", "total", "players", "minutes", "hours", "percent"];

/// What another part of the program writes for a key of the catalogues: the English singular of a
/// counted message, and the many ways to say that the work on a file failed.
const WRITTEN: [(&str, &str); 23] = [
    ("{n}M", "{n} MIN"),
    ("Failed {what}: {error}", "Some files could not be handled: {error}"),
    ("Could not {what}: {error}", "Some files could not be handled: {error}"),
    ("Failed creating {file}: {error}", "Could not create {file}: {error}"),
    ("Failed opening {file}: {error}", "Could not open {file}: {error}"),
    ("Failed to open {file} for writing: {error}", "Could not write {file}: {error}"),
    ("Failed to open archive {file}: {error}", "Could not open {file}: {error}"),
    ("Failed reading {file}: {error}", "Could not read {file}: {error}"),
    ("Failed writing {file}: {error}", "Could not write {file}: {error}"),
    ("Failed to write {file}: {error}", "Could not write {file}: {error}"),
    ("Failed saving {file}: {error}", "Could not write {file}: {error}"),
    ("Failed copying {file}: {error}", "Could not copy {file}: {error}"),
    ("Failed replacing {file}: {error}", "Could not replace {file}: {error}"),
    ("Failed removing {file}: {error}", "Could not remove {file}: {error}"),
    ("Unsupported archive compression method for {file}", "{file} is compressed in a way that cannot be read here."),
    ("Unsupported ZIP compression method ({method}) for {file}", "{file} is compressed in a way that cannot be read here."),
    ("Invalid {file}: {error}", "Could not read {file}: {error}"),
    ("Failed reading {file}", "Could not read {file}."),
    ("{n} BATTLE", "{n} BATTLES"),
    ("{n} BATTLE, {games}", "{n} BATTLES, {games}"),
    ("Account age of at least {n} day.", "Account age of at least {n} days."),
    ("Good standing of at least {n} day.", "Good standing of at least {n} days."),
    ("Left out {n} program file: Battlefront Eternal never runs programs from a mod.", "Left out {n} program files: Battlefront Eternal never runs programs from a mod."),
];

const DAMAGED: &str = "This file is damaged or incomplete: copy or download it again.";
const UPDATE: &str = "The update could not be checked. Try again later.";

/// How technical errors begin, and the one text players read for them. A log keeps the details.
pub const CAUSES: [(&str, &str); 20] = [
    ("Archive ", DAMAGED),
    ("Damaged 7z archive", DAMAGED),
    ("End of central directory", DAMAGED),
    ("Invalid archive", DAMAGED),
    ("Invalid checksum", DAMAGED),
    ("Invalid content", DAMAGED),
    ("Invalid mod ", DAMAGED),
    ("Invalid script", DAMAGED),
    ("Invalid source", DAMAGED),
    ("Invalid sound record", DAMAGED),
    ("Invalid Ed25519", UPDATE),
    ("Invalid base64", UPDATE),
    ("Invalid blob", UPDATE),
    ("Invalid file hash", UPDATE),
    ("Invalid hash", UPDATE),
    ("Invalid update", UPDATE),
    ("Unsupported Ed25519", UPDATE),
    ("Unsupported update", UPDATE),
    ("Failed to allocate Zstandard", UPDATE),
    ("Failed to capture prepar", "The preparation tools could not be started."),
];

/// The named values a sentence holds.
type Fields<'a> = Vec<(&'a str, &'a str)>;

fn recognised(lang: Language, text: &str, depth: usize) -> Option<String> {
    if let Some(known) = lang.lookup(text) { return Some(known.to_owned()); }
    let multiline = text.contains('\n');
    let fields = text.contains(" · ");
    if !multiline {
        if let Some((_, key)) = CAUSES.iter().find(|(start, _)| text.starts_with(start)) {
            return lang.lookup(key).map(str::to_owned);
        }
    }
    let (key, values) = patterns(lang).iter().find_map(|p| {
        if !text.starts_with(p.prefix) || !text.ends_with(p.suffix) { return None; }
        if multiline && !p.pattern.contains('\n') || fields && !p.pattern.contains(" · ") { return None; }
        Some((p.key, values_of(p.pattern, text)?))
    })?;
    let spoken: Vec<(&str, String)> = values.into_iter().map(|(name, value)| {
        let shown = if name == "parts" && key.starts_with("Your game differs from this server's in its ") {
            differing_parts(lang, value).unwrap_or_else(|| value.to_owned())
        } else if depth < 3 && SPOKEN.contains(&name) {
            spoken(lang, value, depth + 1)
        } else {
            value.to_owned()
        };
        (name, shown)
    }).collect();
    let values: Vec<Value> = spoken.iter().map(|(name, value)| (*name, value as &dyn Display)).collect();
    let n = spoken.iter().find(|(name, _)| *name == "n").and_then(|(_, n)| n.parse().ok());
    Some(match n {
        Some(n) => counted_in(lang, key, key, n, &values),
        None => fill(lang.lookup(key)?, &values),
    })
}

/// The server lists the differing parts of a game. "units and weapons" is one part.
fn differing_parts(lang: Language, mut text: &str) -> Option<String> {
    let mut parts = Vec::new();
    loop {
        let part = ["maps", "units and weapons", "vehicles", "bots", "animations"]
            .into_iter().find(|word| text.starts_with(word))?;
        parts.push(lang.lookup(part).unwrap_or(part));
        text = &text[part.len()..];
        if text.is_empty() { return Some(listed_in(lang, parts)); }
        text = text.strip_prefix(", ").or_else(|| text.strip_prefix(" and "))?;
    }
}

/// A value that is the program's own words: a whole text, or a few with commas between.
fn spoken(lang: Language, text: &str, depth: usize) -> String {
    recognised(lang, text, depth).unwrap_or_else(|| {
        text.split(", ").map(|part| recognised(lang, part, depth).unwrap_or_else(|| part.to_owned())).collect::<Vec<_>>().join(", ")
    })
}

/// How many letters a pattern holds outside its values: the more, the surer the match.
fn fixed(pattern: &str) -> usize {
    let mut inside = false;
    pattern.chars().filter(|c| {
        if matches!(c, '{' | '}') { inside = *c == '{'; }
        !inside && c.is_alphabetic()
    }).count()
}

/// Borrow keys from the selected dictionary. Try the most specific first, in stable
/// order even when several keys have the same number of fixed letters.
struct Pattern {
    pattern: &'static str,
    key: &'static str,
    prefix: &'static str,
    suffix: &'static str,
}

fn patterns(lang: Language) -> &'static [Pattern] {
    static TABLES: [OnceLock<Vec<Pattern>>; language::ALL.len()] = [const { OnceLock::new() }; language::ALL.len()];
    TABLES[lang.index()].get_or_init(|| {
        let mut keys: Vec<_> = lang.keys().filter(|key| key.contains('{') && !key.contains('|'))
            // "The tool was killed by signal 9" is no line of the kill feed.
            .filter(|key| !key.contains("{victim}"))
            .filter(|key| fixed(key) > 4
                || matches!(*key, "Army {name}" | "GPU: {name}" | "GPU: {name}, {warning}" | "{game} copy: {message}")
                || NUMBERS.iter().any(|name| key.contains(&format!("{{{name}}}"))))
            .map(|key| (key, key)).chain(WRITTEN).collect();
        keys.sort_by_cached_key(|&(pattern, key)| (std::cmp::Reverse((fixed(pattern), pattern.len())), pattern, key));
        keys.into_iter().map(|(pattern, key)| Pattern {
            pattern,
            key,
            prefix: pattern.split_once('{').unwrap().0,
            suffix: pattern.rsplit_once('}').map_or("", |(_, suffix)| suffix),
        }).collect()
    })
}

/// The values `text` holds when it is `pattern` filled in. A count is digits only.
fn values_of<'a>(pattern: &'a str, text: &'a str) -> Option<Fields<'a>> {
    let (first, mut pattern) = pattern.split_once('{')?;
    let mut text = text.strip_prefix(first)?;
    let mut values = Vec::new();
    loop {
        let (name, after) = pattern.split_once('}')?;
        let (literal, next) = match after.split_once('{') {
            Some((literal, next)) => (literal, Some(next)),
            None => (after, None),
        };
        let end = match next {
            _ if literal.is_empty() && next.is_some() => return None,
            Some(_) => text.find(literal)?,
            None => text.len().checked_sub(literal.len()).filter(|_| text.ends_with(literal))?,
        };
        let value = &text[..end];
        if value.is_empty() { return None; }
        if NUMBERS.contains(&name) && !value.bytes().all(|b| b.is_ascii_digit()) {
            // Download progress reports both amounts in MB, sometimes with tenths.
            if name != "total" { return None; }
            let size = value.strip_suffix(" MB")?;
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            if !digits(size) && !size.split_once('.').is_some_and(|(a, b)| digits(a) && digits(b)) { return None; }
        }
        if values.iter().any(|&(previous, first)| previous == name && first != value) { return None; }
        values.push((name, value));
        text = &text[end + literal.len()..];
        match next {
            Some(next) => pattern = next,
            None => return text.is_empty().then_some(values),
        }
    }
}

/// A complete message in the chosen language: `say!("UPDATING TO {version}", version)`, or
/// `version = expression`.
#[macro_export]
macro_rules! say {
    ($key:literal $(, $name:ident $(= $value:expr)?)* $(,)?) => {
        $crate::hud_model2::message::message($key, &[$((stringify!($name), $crate::message_value!($name $(= $value)?))),*])
    };
}

/// A counted message: `counted!("{n} maps", "{n} map", count)`, more values as in `say!`.
#[macro_export]
macro_rules! counted {
    ($plural:literal, $singular:literal, $n:expr $(, $name:ident $(= $value:expr)?)* $(,)?) => {
        $crate::hud_model2::message::counted($plural, $singular, $n as usize, &[$((stringify!($name), $crate::message_value!($name $(= $value)?))),*])
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! message_value {
    ($name:ident) => { &$name as &dyn ::std::fmt::Display };
    ($name:ident = $value:expr) => { &$value as &dyn ::std::fmt::Display };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalogue_counts_by_its_own_rules() {
        const COUNTS: [usize; 11] = [0, 1, 2, 5, 11, 12, 21, 22, 25, 101, 112];
        let slavic = ["many", "one", "few", "many", "many", "many", "one", "few", "many", "one", "many"];
        for lang in language::ALL {
            let expected: [&str; 11] = match lang.code() {
                "ja" | "ko" | "th" | "zh-Hans" | "zh-Hant" => ["other"; 11],
                "fr" => std::array::from_fn(|i| if COUNTS[i] < 2 { "one" } else { "other" }),
                "ru" | "uk" => slavic,
                "pl" => std::array::from_fn(|i| match COUNTS[i] { 1 => "one", 2 | 22 => "few", _ => "many" }),
                "en" | "de" | "es" | "it" | "pt" | "tr" => std::array::from_fn(|i| if COUNTS[i] == 1 { "one" } else { "other" }),
                other => panic!("no plural rule is tested for {other}"),
            };
            for (n, category) in COUNTS.into_iter().zip(expected) {
                assert_eq!(super::category(lang.code(), n), category, "{} {n}", lang.code());
            }
        }
    }

    #[test]
    fn a_count_without_a_translation_reads_as_correct_english() {
        for lang in language::ALL {
            let text = |n| counted_in(*lang, "{n} zzz in {where}", "{n} zz in {where}", n, &[("where", &"a")]);
            assert_eq!([text(0), text(1), text(2)], ["0 zzz in a", "1 zz in a", "2 zzz in a"]);
        }
    }

    #[test]
    fn values_move_with_the_sentence_and_keep_their_own_braces() {
        let values: [Value; 2] = [("name", &"{file}"), ("file", &"x")];
        assert_eq!(fill("{file} of {name} {other} {", &values), "x of {file} {other} {");
    }

    #[test]
    fn a_filled_in_sentence_gives_its_values_back() {
        assert_eq!(values_of("Part {n} of {name} is missing.", "Part 2 of a.zip is missing."), Some(vec![("n", "2"), ("name", "a.zip")]));
        assert_eq!(values_of("Part {n} of {name} is missing.", "Part B of a.zip is missing."), None);
        assert_eq!(values_of("{file}: {reason}", "x: a: b"), Some(vec![("file", "x"), ("reason", "a: b")]));
        assert_eq!(values_of("Stopped ({reason})", "Stopped ()"), None);
    }

    #[test]
    fn what_another_part_says_in_english_is_heard_whole_part_by_part_and_counted() {
        let [french, german] = [language::ALL[1], language::ALL[2]];
        assert_eq!((french.code(), german.code()), ("fr", "de"));
        let hears = |lang: Language, key: &str| lang.lookup(key).unwrap().to_owned();
        for lang in [french, german] {
            // One of a counted thing, as the program's own English says it.
            let key = "Left out {n} program files: Battlefront Eternal never runs programs from a mod.";
            let one = told_in(lang, "Left out 1 program file: Battlefront Eternal never runs programs from a mod.");
            assert_eq!(one, hears(lang, &format!("{key}|one")).replace("{n}", "1"));
            assert_eq!(told_in(lang, &key.replace("{n}", "4")), hears(lang, key).replace("{n}", "4"));
            // Values keep their own letters, a path's dots and all.
            let text = "Game install is missing GameData/Data/_LVL_PC/core.lvl.";
            assert_eq!(told_in(lang, text), hears(lang, "Game install is missing {file}.").replace("{file}", "GameData/Data/_LVL_PC/core.lvl"));
            // Two sentences, and two lines.
            let parts = ["This ZIP is damaged or incomplete: download it again.", "Keep it zipped."];
            assert_eq!(told_in(lang, &parts.join(" ")), parts.map(|part| hears(lang, part)).join(" "));
            assert_eq!(told_in(lang, &parts.join("\n")), parts.map(|part| hears(lang, part)).join("\n"));
            assert_eq!(told_in(lang, "Archive is truncated."), hears(lang, DAMAGED));
            // The most exact form wins; an error nobody listed still says that it is about files.
            let error = |key: &str| hears(lang, key).replace("{file}", "C:\\mods\\a.lvl").replace("{error}", "denied");
            assert_eq!(told_in(lang, "Failed reading C:\\mods\\a.lvl: denied"), error("Could not read {file}: {error}"));
            assert_eq!(told_in(lang, "Could not read C:\\mods\\a.lvl: denied"), error("Could not read {file}: {error}"));
            assert_eq!(told_in(lang, "Failed rolling back C:\\mods\\a.lvl: denied"), error("Some files could not be handled: {error}"));
            assert_eq!(told_in(lang, "Invalid update signature length"), hears(lang, UPDATE));
            let output = told_in(lang, "STEREO SPEAKERS, 2 CHANNELS, 48000 HZ (7.1 SURROUND NOT AVAILABLE ON THIS DEVICE)");
            assert!(output.contains(&hears(lang, "STEREO SPEAKERS")) && output.contains(&hears(lang, "7.1 SURROUND")), "{output}");
            // What no catalogue holds stays as it was said.
            assert_eq!(told_in(lang, "Quux frobnicated 7 zorbs."), "Quux frobnicated 7 zorbs.");
            assert_eq!(told_in(lang, "xyz was killed by signal 9"), "xyz was killed by signal 9");
        }
    }

    #[test]
    fn battle_refusals_and_replay_errors_keep_their_values_in_both_languages() {
        for lang in [language::ALL[1], language::ALL[2]] {
            let line = |key: &str| lang.lookup(key).unwrap();
            let closed = "server closed connection ({code}): {reason}";
            let version = "Your game is older than this server (your game: simulation {client}, this server: {server}). Update Battlefront Eternal to join.";
            let reason = |text: &str| text.replace("{client}", "501").replace("{server}", "502");
            let wrap = |text: &str, why: &str| text.replace("{code}", "12").replace("{reason}", why);
            for (english, shown) in [("session silent", line("session silent").to_owned()), (&reason(version)[..], reason(line(version)))] {
                assert_eq!(told_in(lang, &wrap(closed, english)), wrap(line(closed), &shown));
            }
            let files = "Your game differs from this server's in its {parts}. Update Battlefront Eternal, then join again. A disc copy needs the game's update 1.2.";
            let names = line("{first} and {second}").replace("{first}", line("maps")).replace("{second}", line("units and weapons"));
            assert_eq!(told_in(lang, &files.replace("{parts}", "maps and units and weapons")), line(files).replace("{parts}", &names));
            let replay = "Replay differs from the recorded battle at tick {tick}.";
            assert_eq!(told_in(lang, &replay.replace("{tick}", "42")), line(replay).replace("{tick}", "42"));
        }
    }

    #[test]
    fn english_hears_every_part_of_the_program_unchanged() {
        language::preview(language::ALL[0]);
        assert_eq!(told("Anything at all."), "Anything at all.");
    }

    #[test]
    fn a_filename_does_not_take_the_next_sentence() {
        let de = language::ALL[2];
        let key = "Game install is missing {file}.";
        let second = "Keep it zipped.";
        let file = "A. B.{n}.lvl";
        assert_eq!(told_in(de, &format!("{} {second}", key.replace("{file}", file))),
            format!("{} {}", de.lookup(key).unwrap().replace("{file}", file), de.lookup(second).unwrap()));
    }
    #[test]
    fn a_repeated_name_must_match_both_times() {
        let de = language::ALL[2];
        let text = "First has what it needs: turn Second on.";
        assert!(told_in(de, text).contains("Second"));
    }

    #[test]
    fn long_lists_keep_their_last_sentence_and_all_unknown_words() {
        let de = language::ALL[2];
        let list = "Unknown. ".repeat(128);
        let last = "Keep it zipped.";
        assert_eq!(told_in(de, &format!("{list}{last}")), format!("{list}{}", de.lookup(last).unwrap()));
    }

    #[test]
    fn a_heading_does_not_capture_the_next_paragraph() {
        let de = language::ALL[2];
        let next = "The game restarts into the update in a moment.";
        let shown = told_in(de, &format!("STARTING 510\n\n{next}"));
        assert_eq!(shown, format!("510 WIRD GESTARTET\n\n{}", de.lookup(next).unwrap()));
    }

    #[test]
    fn progress_can_measure_megabytes_as_well_as_people() {
        let de = language::ALL[2];
        assert_eq!(told_in(de, "2.1 MB OF 16 MB"), "2.1 MB VON 16 MB");
        assert_eq!(told_in(de, "1 OF 64"), "1 VON 64");
        assert_eq!(told_in(de, "BATTLE OF HOTH"), "BATTLE OF HOTH");
    }

    #[test]
    fn an_army_preparation_step_keeps_its_identifier() {
        assert_eq!(told_in(language::ALL[2], "Army abc"), "Armee: abc");
    }
}
