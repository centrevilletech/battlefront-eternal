//! A player's bug report, sent from the pause menu of a battle.
//!
//! The player types what went wrong; the game adds what is needed to find it: which build and
//! which battle, the computer's graphics, where the player stood, and the newest part of every
//! log the game writes. It leaves the player's computer, so everything but the player's own
//! words goes through [`Scrubber`] first: the home folder's name becomes `~`, network addresses
//! and anything that looks like a password, token or key are taken out.
//!
//! The report is posted as one form (the facts and the log tails as text fields, in the order a
//! reader wants them) with two files beside it when the service takes files: the whole report as
//! text with longer log tails, and a small picture of the battle. Public credit, if requested,
//! travels only as a separate form field. A service that refuses files
//! gets the fields alone, one that does not know the credit's field gets the report without it. A report that cannot be sent is saved in the log folder, so nothing
//! the player typed is lost.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where reports go. The address is written here and nowhere else.
pub const ENDPOINT: &str = "https://formspree.io/f/maejwegl";
/// A send that has no answer after this many seconds has failed.
pub const SEND_TIMEOUT_SECS: u32 = 20;
/// A second report is not sent sooner than this many seconds after the last.
pub const MIN_GAP_SECS: u32 = 30;
/// The message box takes this many characters.
pub const MESSAGE_LIMIT: usize = 4000;
/// The name the client's own lines of this session go under (they are kept in memory, the
/// Windows program having no console to print them on).
pub const CLIENT_LOG: &str = "client log (this session)";
/// The same lines on disk, for a start that ends without a word (a graphics driver's fault).
pub const CLIENT_FILE: &str = "client.log";
/// The file of the start before.
pub const CLIENT_FILE_BEFORE: &str = "client.1.log";

/// All log tails in the form's text fields together.
const FIELD_LOG_BUDGET: usize = 96 * 1024;
/// One log in the attached report file, and all of them together.
const FILE_LOG_LIMIT: usize = 256 * 1024;
const FILE_LOG_BUDGET: usize = 1024 * 1024;
/// The most useful logs go first and get the most room in the fields; any other log gets
/// [`OTHER_LOG_ROOM`].
const LOG_ROOM: [(&str, usize); 11] = [
    ("battle-errors.log", 24 * 1024),
    ("graphics.log", 2 * 1024),
    (CLIENT_LOG, 32 * 1024),
    (CLIENT_FILE_BEFORE, 8 * 1024),
    ("prepare.log", 12 * 1024),
    ("prepare-later.log", 6 * 1024),
    ("additions.log", 6 * 1024),
    ("sound-maintenance.log", 6 * 1024),
    ("update.log", 6 * 1024),
    ("hosting.log", 6 * 1024),
    ("bake.log", 2 * 1024),
];
const OTHER_LOG_ROOM: usize = 4 * 1024;
const CUT_NOTE: &str = "[earlier lines left out]\n";
const REMOVED: &str = "[removed]";
const ADDRESS: &str = "[address]";
/// The form field of the public credit.
const CREDIT_FIELD: &str = "public_credit";

/// What the client hands over when the player presses SEND.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// The player's own words, as typed.
    pub message: String,
    /// A nickname explicitly offered for public credit on this report only.
    /// It travels in a separate form field, never in the subject or diagnostic file.
    pub public_credit: Option<String>,
    /// The mail's subject line: build and battle, never anything of the player's.
    pub subject: String,
    /// Named facts, in the order they are sent. `graphics` keeps its driver's version numbers
    /// (only folder names are cleaned in it); `system` gets the operating system's version added.
    pub facts: Vec<(String, String)>,
    /// Logs kept in memory, by name.
    pub memory_logs: Vec<(String, String)>,
    /// Log files, and folders whose `*.log` files all count.
    pub log_places: Vec<PathBuf>,
    /// A small PNG of the battle behind the menu.
    pub screenshot_png: Option<Vec<u8>>,
    /// Where a report that could not be sent is saved (the log folder).
    pub save_dir: PathBuf,
}

/// How a send ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The service took it. `files`: the report file (and picture) went with it.
    Sent { files: bool },
    /// It did not go: why, in plain words; the error's own text when the network gave one (for
    /// the log, not the player); and where the report was saved (when it could be).
    Failed { reason: String, detail: String, saved: Option<PathBuf> },
}

/// Seconds the player still waits before another report may go, `None` when one may go now.
pub fn wait_left(since_last: Option<Duration>) -> Option<u32> {
    let gap = Duration::from_secs(MIN_GAP_SECS.into());
    let left = gap.checked_sub(since_last?)?;
    let seconds = u32::try_from(left.as_secs()).unwrap_or(MIN_GAP_SECS) + u32::from(left.subsec_nanos() > 0);
    (seconds > 0).then_some(seconds)
}

/// Takes what must not leave the computer out of text.
#[derive(Clone, Debug, Default)]
pub struct Scrubber {
    /// The home folder as the system spells it, and as a log may (forward slashes, doubled
    /// backslashes), longest first.
    homes: Vec<String>,
}

impl Scrubber {
    /// For this computer's player: the home folder of the environment.
    pub fn from_env() -> Self {
        let homes: Vec<String> = ["HOME", "USERPROFILE"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .collect();
        Self::new(&homes)
    }

    pub fn new(homes: &[String]) -> Self {
        let mut all = Vec::with_capacity(homes.len() * 3);
        for home in homes {
            let home = home.trim_end_matches(['/', '\\']);
            // A home of one or two characters ("/", "C:") names no player.
            if home.len() < 3 {
                continue;
            }
            all.push(home.to_string());
            all.push(home.replace('\\', "/"));
            all.push(home.replace('\\', "\\\\"));
        }
        all.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        all.dedup();
        Self { homes: all }
    }

    /// Folder names only: the home folder and any other user's folder become `~`.
    pub fn clean_paths(&self, text: &str) -> String {
        let mut out = text.to_string();
        for home in &self.homes {
            out = replace_ignoring_case(&out, home, "~");
        }
        strip_user_folders(&out)
    }

    /// Folder names, passwords, tokens and keys, and network addresses.
    pub fn clean(&self, text: &str) -> String {
        mask_addresses(&mask_secrets(&self.clean_paths(text)))
    }

    /// Reject contact details, account IDs and unsafe formatting rather than
    /// silently changing a name that someone expects to see in public.
    pub fn credit_name<'a>(&self, value: &'a str) -> Option<&'a str> {
        let name = value.trim();
        if value.chars().any(char::is_control)
            // The invisible ones: line and paragraph separators, and the marks that turn text round.
            || value.chars().any(|c| matches!(c, '@' | '/' | '\\' | '<' | '>' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            || !name.chars().any(char::is_alphanumeric)
            || name.parse::<std::net::IpAddr>().is_ok()
            || name.parse::<std::net::SocketAddr>().is_ok()
            || holds_a_phone_number(name)
            || self.clean(name) != name
        {
            return None;
        }
        Some(name)
    }
}

/// Whether a name is, or holds, a phone number or an account's: digits with nothing but
/// separators between them. Seven are enough with no letter in the name or behind a `+`; beside
/// a word it takes ten, so years, dates and squadron numbers stay names.
fn holds_a_phone_number(name: &str) -> bool {
    name.split(char::is_alphabetic).any(|run| {
        let digits = run.chars().filter(|c| c.is_numeric()).count();
        digits >= 10 || (digits >= 7 && (run.len() == name.len() || run.trim_start().starts_with('+')))
    })
}

/// Replaces `needle` wherever it stands, whatever the case of its ASCII letters (Windows spells
/// one folder several ways).
fn replace_ignoring_case(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() || text.len() < needle.len() {
        return text.to_string();
    }
    let (hay, pin) = (text.as_bytes(), needle.as_bytes());
    let mut out = String::with_capacity(text.len());
    let (mut at, mut kept) = (0, 0);
    while at + pin.len() <= hay.len() {
        if text.is_char_boundary(at) && hay[at..at + pin.len()].eq_ignore_ascii_case(pin) {
            out.push_str(&text[kept..at]);
            out.push_str(with);
            at += pin.len();
            kept = at;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[kept..]);
    out
}

/// Where users' folders live, as paths spell it; the name after it is a person's.
const USER_ROOTS: [&str; 7] = ["/home/", "/users/", "\\users\\", "\\\\users\\\\", "\\home\\", "\\\\home\\\\", "/var/home/"];
/// Folders under a users' root that belong to nobody.
const SHARED_USERS: [&str; 5] = ["shared", "public", "default", "all users", "default user"];

/// `/home/NAME`, `/Users/NAME`, `C:\Users\NAME` (and a Wine drive's `Z:\home\NAME`) become `~`,
/// whoever NAME is: a log names other accounts too (a game library on another user's disk).
fn strip_user_folders(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut kept) = (0, 0);
    while at < bytes.len() {
        // A root is ASCII: where its bytes stand, a character starts.
        let Some(root) = USER_ROOTS.iter().find(|root| bytes[at..].starts_with(root.as_bytes())) else {
            at += 1;
            continue;
        };
        let name_at = at + root.len();
        // An account's name has no space on Linux and macOS; on Windows it may.
        let spaced = root.starts_with('\\');
        let name_len = text[name_at..]
            .find(|c: char| {
                matches!(c, '/' | '\\' | '"' | '\'' | '\n' | '\r' | '\t' | ':' | ';' | ',' | ')' | ']' | '>' | '|' | '<' | '*' | '?') || (c == ' ' && !spaced)
            })
            .unwrap_or(text.len() - name_at);
        let name = lower[name_at..name_at + name_len].trim_end();
        if name.is_empty() || SHARED_USERS.contains(&name) {
            at = name_at;
            continue;
        }
        out.push_str(&text[kept..at]);
        // A drive letter before the root goes with it: `C:\Users\NAME` is `~`.
        if root.starts_with('\\') && out.len() >= 2 {
            let tail = out.as_bytes();
            if tail[tail.len() - 1] == b':' && tail[tail.len() - 2].is_ascii_alphabetic() {
                out.truncate(out.len() - 2);
            }
        }
        out.push('~');
        at = name_at + name.len();
        kept = at;
    }
    out.push_str(&text[kept..]);
    out
}

/// Words that name a value nobody else may read.
const SECRET_WORDS: [&str; 16] = [
    "password", "passwd", "token", "secret", "credential", "authorization", "bearer", "api_key", "apikey", "api-key",
    "cookie", "signature", "sessionid", "session_id", "private_key", "privatekey",
];

// A quoted field can contain whitespace, commas and escaped quotes. An
// unterminated one is private through the end of this diagnostic line.
fn quoted_len(value: &str, quote: char) -> usize {
    let mut escaped = false;
    for (at, c) in value.char_indices() {
        if c == '\n' || c == '\r' || (!escaped && c == quote) {
            return at;
        }
        escaped = !escaped && c == '\\';
    }
    value.len()
}

/// The value after a secret's name (`token=...`, `"password": "..."`, `Bearer ...`) is taken
/// out; the name stays, so the line still says what was there.
fn mask_secrets(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut kept) = (0, 0);
    while at < text.len() {
        // A word is ASCII: where its bytes stand, a character starts.
        let Some(word) = SECRET_WORDS.iter().find(|word| bytes[at..].starts_with(word.as_bytes())) else {
            at += 1;
            continue;
        };
        let after = at + word.len();
        let rest = &text[after..];
        // The rest of the name ("tokens", "token_id"), then a quote that closes it.
        let name_end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(rest.len());
        let tail = rest[name_end..].trim_start_matches(['"', '\'']);
        let spaced = tail.trim_start_matches([' ', '\t']);
        let named = spaced.strip_prefix(['=', ':']);
        let bare = (name_end == 0 && tail.len() != spaced.len() && *word == "bearer").then_some(spaced);
        let Some(part) = named.or(bare) else {
            at = after;
            continue;
        };
        let part = part.trim_start_matches([' ', '\t']);
        let part = part.strip_prefix("Some(").unwrap_or(part).trim_start_matches([' ', '\t']);
        let quote = part.chars().next().filter(|c| matches!(c, '"' | '\''));
        let value_part = if quote.is_some() { &part[1..] } else { part };
        // `Authorization: Bearer VALUE`: the scheme's name is not the secret.
        let value_part = match value_part.get(..7) {
            Some(scheme) if scheme.eq_ignore_ascii_case("bearer ") => value_part[7..].trim_start_matches([' ', '\t']),
            _ => value_part,
        };
        let value_len = if let Some(quote) = quote {
            quoted_len(value_part, quote)
        } else {
            value_part
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '&' | ';' | ')' | ']' | '}' | '<' | '>'))
                .unwrap_or(value_part.len())
        };
        if value_len == 0 {
            at = after;
            continue;
        }
        let value_at = text.len() - value_part.len();
        out.push_str(&text[kept..value_at]);
        out.push_str(REMOVED);
        at = value_at + value_len;
        kept = at;
    }
    out.push_str(&text[kept..]);
    out
}

/// Internet addresses become `[address]` (a port after one stays). This computer's own loopback
/// and the "any" address stay: they name nobody. Times of day and version numbers are not
/// addresses; a version of four numbers under 256 is taken for one, which loses little.
fn mask_addresses(text: &str) -> String {
    let bytes = text.as_bytes();
    let part = |b: u8| b.is_ascii_hexdigit() || b == b'.' || b == b':';
    let mut out = String::with_capacity(text.len());
    let (mut at, mut kept) = (0, 0);
    while at < bytes.len() {
        if !part(bytes[at]) {
            at += 1;
            continue;
        }
        let begin = at;
        while at < bytes.len() && part(bytes[at]) {
            at += 1;
        }
        // Part of a longer word or number ("v1.2.3.4", "1.2.3.4x", "fmt::Error") is no address.
        let joined = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        if (begin > 0 && joined(bytes[begin - 1])) || (at < bytes.len() && joined(bytes[at])) {
            continue;
        }
        let run = text[begin..at].trim_end_matches(['.', ':']);
        let Some(masked) = masked_address(run) else { continue };
        out.push_str(&text[kept..begin]);
        out.push_str(&masked);
        kept = begin + run.len();
    }
    out.push_str(&text[kept..]);
    out
}

/// `run` with its address taken out, when it is one worth hiding.
fn masked_address(run: &str) -> Option<String> {
    let named = |v4: &Ipv4Addr| !(v4.is_loopback() || v4.is_unspecified());
    if let Ok(v4) = run.parse::<Ipv4Addr>() {
        return named(&v4).then(|| ADDRESS.to_string());
    }
    if let Some((host, port)) = run.rsplit_once(':') {
        if let Ok(v4) = host.parse::<Ipv4Addr>() {
            let is_port = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
            return (is_port && named(&v4)).then(|| format!("{ADDRESS}:{port}"));
        }
    }
    // Six characters is the shortest written address anybody has ("2001::" and up); shorter
    // runs of hex letters and colons are words ("a::b").
    if run.len() >= 6 && run.bytes().filter(|b| *b == b':').count() >= 2 {
        if let Ok(v6) = run.parse::<Ipv6Addr>() {
            return (!(v6.is_loopback() || v6.is_unspecified())).then(|| ADDRESS.to_string());
        }
    }
    None
}

/// One log as it goes: its name, its newest part, and how much of it that is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogTail {
    pub name: String,
    pub text: String,
    /// The whole log's size in bytes: as cleaned when all of it was read (so a whole log's
    /// text is exactly this long), as it stands on disk when only its newest part was.
    pub size: usize,
}

/// The newest `limit` bytes of `text`, from the start of a line, with a note when lines were
/// left out.
pub fn newest(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let room = limit.saturating_sub(CUT_NOTE.len());
    let mut from = text.len() - room;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    // From the next whole line, unless that leaves nothing (one very long line).
    if let Some(line) = text[from..].find('\n') {
        if from + line + 1 < text.len() {
            from += line + 1;
        }
    }
    format!("{CUT_NOTE}{}", &text[from..])
}

/// Reads the newest `limit` bytes of the file at `path` (its whole size comes back too).
fn read_newest(path: &Path, limit: usize) -> Option<(String, usize)> {
    let mut file = fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let size = usize::try_from(length).unwrap_or(usize::MAX);
    let take = size.min(limit);
    let skip = length.saturating_sub(u32::try_from(take).unwrap_or(u32::MAX).into());
    file.seek(SeekFrom::Start(skip)).ok()?;
    let mut bytes = Vec::with_capacity(take);
    file.take(u32::try_from(take).unwrap_or(u32::MAX).into()).read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if size > take {
        // The read began mid-line: start at the next whole one.
        if let Some(line) = text.find('\n') {
            text.drain(..=line);
        }
        text.insert_str(0, CUT_NOTE);
    }
    Some((text, size))
}

/// How useful a log is to a reader: its place in [`LOG_ROOM`], any other after those.
fn rank(name: &str) -> usize {
    LOG_ROOM.iter().position(|(known, _)| *known == name).unwrap_or(LOG_ROOM.len())
}

fn room(name: &str) -> usize {
    LOG_ROOM.iter().find(|(known, _)| *known == name).map_or(OTHER_LOG_ROOM, |(_, room)| *room)
}

/// Every log of `report`, newest part of each (up to the attached file's limit), cleaned, the
/// most useful first. A log named twice (two folders holding one name) is told apart by its
/// folder.
pub fn gather_logs(report: &Report, scrubber: &Scrubber) -> Vec<LogTail> {
    let mut files: Vec<PathBuf> = Vec::new();
    for place in &report.log_places {
        if place.is_dir() {
            let mut found: Vec<PathBuf> = fs::read_dir(place)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("log")) && path.is_file())
                .collect();
            found.sort();
            files.extend(found);
        } else if place.is_file() {
            files.push(place.clone());
        }
    }
    let mut seen: Vec<PathBuf> = Vec::with_capacity(files.len());
    let mut logs: Vec<LogTail> = Vec::with_capacity(files.len() + report.memory_logs.len());
    for path in files {
        let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen.contains(&real) {
            continue;
        }
        seen.push(real);
        let Some((text, size)) = read_newest(&path, FILE_LOG_LIMIT) else { continue };
        let file = path.file_name().map_or_else(|| "log".to_string(), |name| name.to_string_lossy().into_owned());
        // This session's lines are already in the report from memory.
        if file == CLIENT_FILE && report.memory_logs.iter().any(|(name, _)| name == CLIENT_LOG) {
            continue;
        }
        let name = if logs.iter().any(|log| log.name == file) {
            let folder = path.parent().and_then(Path::file_name).map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            scrubber.clean_paths(&format!("{folder}/{file}"))
        } else {
            file
        };
        let text = scrubber.clean(&text);
        let size = if size > FILE_LOG_LIMIT { size } else { text.len() };
        logs.push(LogTail { name, text, size });
    }
    for (name, kept) in &report.memory_logs {
        let text = scrubber.clean(&newest(kept, FILE_LOG_LIMIT));
        let size = if kept.len() > FILE_LOG_LIMIT { kept.len() } else { text.len() };
        logs.push(LogTail { name: name.clone(), text, size });
    }
    logs.retain(|log| !log.text.trim().is_empty());
    logs.sort_by(|a, b| rank(&a.name).cmp(&rank(&b.name)).then_with(|| a.name.cmp(&b.name)));
    logs
}

/// `logs` cut to fit `budget` bytes together, each to at most `each(name)`: the most useful
/// first, a log with no room left out. The second list names what was left out.
fn fit(logs: &[LogTail], budget: usize, each: impl Fn(&str) -> usize) -> (Vec<LogTail>, Vec<String>) {
    let mut left = budget;
    let (mut fitted, mut dropped) = (Vec::with_capacity(logs.len()), Vec::new());
    for log in logs {
        let take = each(&log.name).min(left);
        // Less than a few lines says nothing.
        if take < 256 && log.text.len() > take {
            dropped.push(log.name.clone());
            continue;
        }
        let text = newest(&log.text, take);
        left -= text.len();
        fitted.push(LogTail { name: log.name.clone(), text, size: log.size });
    }
    (fitted, dropped)
}

fn kilobytes(bytes: usize) -> String {
    format!("{}.{} KB", bytes / 1024, (bytes % 1024) * 10 / 1024)
}

/// One line for the reader: how much of each log was sent, and what was left out.
fn fit_line(fitted: &[LogTail], dropped: &[String]) -> String {
    let mut parts: Vec<String> = fitted
        .iter()
        .map(|log| {
            if log.text.len() >= log.size {
                format!("{} whole ({})", log.name, kilobytes(log.size))
            } else {
                format!("{} newest {} of {}", log.name, kilobytes(log.text.len()), kilobytes(log.size))
            }
        })
        .collect();
    if !dropped.is_empty() {
        parts.push(format!("left out for room: {}", dropped.join(", ")));
    }
    if parts.is_empty() {
        "no logs found".to_string()
    } else {
        parts.join("; ")
    }
}

/// A file sent beside the form's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub field: &'static str,
    pub file_name: &'static str,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// A report ready to go: the form's fields in order, and the files beside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub fields: Vec<(String, String)>,
    pub files: Vec<Attachment>,
}

impl Prepared {
    /// The report as one text, as it is saved when it cannot be sent and as it is attached.
    fn as_text(fields: &[(String, String)]) -> String {
        let mut text = String::new();
        for (name, value) in fields {
            if value.contains('\n') {
                text.push_str(&format!("==== {name} ====\n{}\n\n", value.trim_end()));
            } else {
                text.push_str(&format!("{name}: {value}\n"));
            }
        }
        text
    }
}

/// Builds the form from `report`: reads and cleans the logs, cuts them to fit and says what
/// fit. `system_version`: the operating system's own version line, added to the `system` fact.
pub fn prepare(report: &Report, scrubber: &Scrubber, system_version: &str) -> Prepared {
    let logs = gather_logs(report, scrubber);
    let facts: Vec<(String, String)> = report
        .facts
        .iter()
        .map(|(name, value)| {
            let value = match name.as_str() {
                "graphics" => scrubber.clean_paths(value),
                "system" if !system_version.is_empty() => scrubber.clean(&format!("{value}, {system_version}")),
                _ => scrubber.clean(value),
            };
            (name.clone(), value)
        })
        .collect();
    let message: String = report.message.chars().take(MESSAGE_LIMIT).collect();
    let message = if message.trim().is_empty() { "(no message typed)".to_string() } else { message };
    let build = |fitted: &[LogTail], dropped: &[String], files_note: &str| {
        let mut fields = Vec::with_capacity(facts.len() + fitted.len() + 3);
        fields.push(("subject".to_string(), scrubber.clean(&report.subject)));
        fields.push(("message".to_string(), message.clone()));
        fields.extend(facts.iter().cloned());
        fields.push(("attached".to_string(), format!("{}{files_note}", fit_line(fitted, dropped))));
        for log in fitted {
            fields.push((format!("log {}", log.name), log.text.clone()));
        }
        fields
    };
    let (whole, whole_dropped) = fit(&logs, FILE_LOG_BUDGET, |_| FILE_LOG_LIMIT);
    let mut files = vec![Attachment {
        field: "report",
        file_name: "bug-report.txt",
        content_type: "text/plain; charset=utf-8",
        bytes: Prepared::as_text(&build(&whole, &whole_dropped, "")).into_bytes(),
    }];
    if let Some(png) = &report.screenshot_png {
        files.push(Attachment { field: "screenshot", file_name: "screenshot.png", content_type: "image/png", bytes: png.clone() });
    }
    let (fitted, dropped) = fit(&logs, FIELD_LOG_BUDGET, room);
    let files_note = if report.screenshot_png.is_some() {
        "; files: bug-report.txt (the same with longer logs), screenshot.png"
    } else {
        "; file: bug-report.txt (the same with longer logs)"
    };
    let mut fields = build(&fitted, &dropped, files_note);
    // Added after the attachment is built: the credit is never in it.
    if let Some(name) = report.public_credit.as_deref().and_then(|s| scrubber.credit_name(s)) {
        fields.insert(2, (CREDIT_FIELD.into(), name.to_owned()));
    }
    Prepared { fields, files }
}

/// The form as `multipart/form-data` between `boundary` lines.
pub fn multipart(boundary: &str, fields: &[(String, String)], files: &[Attachment]) -> Vec<u8> {
    let quoted = |name: &str| name.replace(['"', '\r', '\n'], "_");
    let mut body = Vec::with_capacity(
        fields.iter().map(|(name, value)| name.len() + value.len() + 96).sum::<usize>()
            + files.iter().map(|file| file.bytes.len() + 192).sum::<usize>(),
    );
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n", quoted(name)).as_bytes());
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    for file in files {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                quoted(file.field),
                quoted(file.file_name),
                file.content_type
            )
            .as_bytes(),
        );
        body.extend_from_slice(&file.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

/// A line no field or file of the form holds.
fn boundary(prepared: &Prepared) -> String {
    let mut random = [0u8; 12];
    let _ = getrandom::getrandom(&mut random);
    let mut boundary = String::from("bfe-report-");
    for byte in random {
        boundary.push_str(&format!("{byte:02x}"));
    }
    let held = |boundary: &str| {
        prepared.fields.iter().any(|(_, value)| value.contains(boundary))
            || prepared.files.iter().any(|file| file.bytes.windows(boundary.len()).any(|window| window == boundary.as_bytes()))
    };
    while held(&boundary) {
        boundary.push('x');
    }
    boundary
}

/// What the service answered.
struct Reply {
    status: u16,
    body: String,
}

fn post(endpoint: &str, boundary: &str, body: &[u8], timeout: Duration) -> Result<Reply, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        // A page that asks a person to prove he is one is no answer this program can give.
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    let mut response = bfe_online::http::agent(config)
        .post(endpoint)
        .header("Accept", "application/json")
        .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .header("User-Agent", "BattlefrontEternal-BugReport/1")
        .send(body)
        .map_err(|error| network_words(&error))?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(64 * 1024).read_to_string().unwrap_or_default();
    Ok(Reply { status, body })
}

/// The codes a refusal is told by. Only these fixed words are ever kept of what the service
/// says: its own text may repeat the form, and with it a name offered for this report alone.
const KNOWN_CODES: [&str; 14] = [
    "NO_FILE_UPLOADS", "TOO_MANY_FILES", "FILES_TOO_BIG", UNKNOWN_FIELD, "BLOCKED", "INACTIVE", "EMPTY", "FORM_NOT_FOUND",
    "PROJECT_NOT_FOUND", "REQUIRED_FIELD_MISSING", "REQUIRED_FIELD_EMPTY", "TYPE_EMAIL", "TYPE_NUMERIC", "TYPE_TEXT",
];
const FILE_CODES: [&str; 3] = ["NO_FILE_UPLOADS", "TOO_MANY_FILES", "FILES_TOO_BIG"];
const UNKNOWN_FIELD: &str = "UNKNOWN_FIELD";

/// What a refusal is about, without any of the service's own text.
struct Refusal {
    codes: Vec<&'static str>,
    /// It names the public credit's field, or a field it does not know without saying which.
    credit: bool,
}

fn refusal(body: &str) -> Refusal {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Refusal { codes: Vec::new(), credit: body.contains(CREDIT_FIELD) };
    };
    let errors = value.get("errors").and_then(serde_json::Value::as_array).map_or(&[][..], Vec::as_slice);
    let code = |error: &serde_json::Value| {
        let code = error.get("code")?.as_str()?;
        KNOWN_CODES.into_iter().find(|known| *known == code)
    };
    let credit = ["errors", "error"].iter().any(|key| value.get(key).is_some_and(|said| said.to_string().contains(CREDIT_FIELD)))
        || errors.iter().any(|error| code(error) == Some(UNKNOWN_FIELD) && error.get("field").is_none());
    Refusal { codes: errors.iter().filter_map(code).collect(), credit }
}

/// Whether an answer means "sent": a success status, and no `ok: false` in a JSON answer.
fn accepted(reply: &Reply) -> bool {
    let denied = serde_json::from_str::<serde_json::Value>(&reply.body)
        .ok()
        .and_then(|value| value.get("ok").and_then(serde_json::Value::as_bool))
        == Some(false);
    (200..300).contains(&reply.status) && !denied
}

/// Why a send failed, in words for the player and the log: ours, with the service's status and
/// known codes, never its own text.
fn reason(reply: &Reply) -> String {
    match reply.status {
        429 => "the report service is taking no more reports for the moment. Try again in a minute.".to_string(),
        300..=399 => "the report service asked for a check that only a web browser can answer.".to_string(),
        status => match refusal(&reply.body).codes.first() {
            Some(code) => format!("the report service refused it ({code}, answer {status})."),
            None => format!("the report service refused it (answer {status})."),
        },
    }
}

/// The network's own words, for the log. An error that can quote what the service sent (a
/// malformed header or address) is named without the quote.
fn network_words(error: &ureq::Error) -> String {
    use ureq::Error;
    match error {
        Error::Io(_) | Error::Timeout(_) | Error::HostNotFound | Error::ConnectionFailed | Error::Tls(_) | Error::Rustls(_) => error.to_string(),
        _ => "the answer could not be read".to_string(),
    }
}

/// Sends `prepared` to `endpoint`, whole first. A service that will not take the files, or does
/// not know the public credit's field, gets the report again without what it refused; one that
/// does not say which gives up the files first, then the credit. `Ok(true)`: the files went.
fn send(prepared: &Prepared, endpoint: &str, timeout: Duration) -> Result<bool, (String, String)> {
    // The network's own words are for the log; the player reads which of the two it was.
    let no_connection = |error: String| {
        let lower = error.to_ascii_lowercase();
        let plain = if lower.contains("timeout") || lower.contains("timed out") {
            "the report service did not answer in time. Check the internet connection."
        } else {
            "the report service could not be reached. Check the internet connection."
        };
        (plain.to_string(), error)
    };
    let boundary = boundary(prepared);
    let mut fields = prepared.fields.clone();
    let mut files = prepared.files.as_slice();
    loop {
        let reply = post(endpoint, &boundary, &multipart(&boundary, &fields, files), timeout).map_err(no_connection)?;
        if accepted(&reply) {
            return Ok(!files.is_empty());
        }
        let credited = fields.iter().any(|(name, _)| name == CREDIT_FIELD);
        let Refusal { codes, credit } = refusal(&reply.body);
        // Too busy, a web page's check and the service's own faults are not about the form.
        let about_form = matches!(reply.status, 200..=299 | 400..=428 | 430..=499);
        let files_refused = matches!(reply.status, 413 | 415) || codes.iter().any(|code| FILE_CODES.contains(code));
        let unsaid = matches!(reply.status, 400 | 422);
        // Each pass takes one of the two away, so there are at most three.
        if !files.is_empty() && files_refused {
            files = &[];
        } else if credited && about_form && credit {
            fields.retain(|(name, _)| name != CREDIT_FIELD);
        } else if !files.is_empty() && unsaid {
            files = &[];
        } else if credited && unsaid {
            fields.retain(|(name, _)| name != CREDIT_FIELD);
        } else {
            return Err((reason(&reply), String::new()));
        }
    }
}

/// Saves a report that did not go as `bug-report-<date>-<time>.txt` in `dir` (and its picture
/// beside it), and returns the text file's path.
fn save(prepared: &Prepared, dir: &Path) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    // 2026-12-03T18:25:11.123Z -> 20261203-182511
    let stamp: String = crate::launch::iso8601_now()
        .chars()
        .take(19)
        .filter_map(|c| match c {
            'T' => Some('-'),
            c if c.is_ascii_digit() => Some(c),
            _ => None,
        })
        .collect();
    let path = dir.join(format!("bug-report-{stamp}.txt"));
    let text = prepared.files.iter().find(|file| file.field == "report").map_or_else(|| Prepared::as_text(&prepared.fields).into_bytes(), |file| file.bytes.clone());
    fs::write(&path, text).ok()?;
    if let Some(picture) = prepared.files.iter().find(|file| file.field == "screenshot") {
        let _ = fs::write(path.with_extension("png"), &picture.bytes);
    }
    Some(path)
}

/// The operating system's own name and version, as far as it can be read without asking the
/// player: a Linux distribution's name and kernel, Windows' `ver` line, macOS' version.
pub fn system_version() -> String {
    #[cfg(target_os = "linux")]
    {
        let name = fs::read_to_string("/etc/os-release").ok().and_then(|text| {
            text.lines().find_map(|line| Some(line.strip_prefix("PRETTY_NAME=")?.trim_matches('"').to_string()))
        });
        let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|text| format!("kernel {}", text.trim()));
        [name, kernel].into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (program, arguments): (&str, &[&str]) = if cfg!(windows) { ("cmd", &["/d", "/c", "ver"]) } else { ("sw_vers", &["-productVersion"]) };
        let mut command = std::process::Command::new(program);
        command.args(arguments).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(crate::host::WINDOWS_CREATE_NO_WINDOW);
        }
        let line = command.output().ok().map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string()).unwrap_or_default();
        if cfg!(windows) || line.is_empty() {
            line
        } else {
            format!("macOS {line}")
        }
    }
}

/// Prepares and sends `report` to `endpoint`, and saves it when it does not go. Reads files and
/// waits on the network: never call it from the thread that draws.
pub fn deliver(report: &Report, endpoint: &str, timeout: Duration) -> Outcome {
    let prepared = prepare(report, &Scrubber::from_env(), &system_version());
    match send(&prepared, endpoint, timeout) {
        Ok(files) => Outcome::Sent { files },
        Err((reason, detail)) => Outcome::Failed { reason, detail, saved: save(&prepared, &report.save_dir) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    fn scrubber() -> Scrubber {
        Scrubber::new(&["/home/skywalker".to_string(), "C:\\Users\\Leia Organa".to_string()])
    }

    #[test]
    fn the_home_folder_becomes_a_tilde_however_a_log_spells_it() {
        let s = scrubber();
        assert_eq!(s.clean_paths("content /home/skywalker/.config/Battlefront Eternal/game-data ready"), "content ~/.config/Battlefront Eternal/game-data ready");
        assert_eq!(s.clean_paths("C:\\Users\\Leia Organa\\AppData\\Roaming\\x.log"), "~\\AppData\\Roaming\\x.log");
        assert_eq!(s.clean_paths("c:/users/leia organa/AppData"), "~/AppData", "forward slashes and another case");
        assert_eq!(s.clean_paths("{\"dir\":\"C:\\\\Users\\\\Leia Organa\\\\Games\"}"), "{\"dir\":\"~\\\\Games\"}", "as JSON writes it");
        // Another account's folder names a person too, wherever it is.
        assert_eq!(s.clean_paths("library /home/han/.steam/steamapps and /Users/chewie/Library"), "library ~/.steam/steamapps and ~/Library");
        assert_eq!(s.clean_paths("D:\\Users\\lando\\Games\\x and Z:\\home\\wedge\\y"), "~\\Games\\x and ~\\y");
        assert_eq!(s.clean_paths("/var/home/biggs/.local"), "~/.local");
        // Folders that belong to nobody stay.
        assert_eq!(s.clean_paths("/Users/Shared/bfe and C:\\Users\\Public\\Games"), "/Users/Shared/bfe and C:\\Users\\Public\\Games");
        assert_eq!(s.clean_paths("no folder here: /usr/home.txt /homework/"), "no folder here: /usr/home.txt /homework/");
        // A home of the root alone names nobody and replaces nothing.
        assert_eq!(Scrubber::new(&["/".to_string()]).clean_paths("/usr/bin"), "/usr/bin");
    }

    #[test]
    fn quoted_values_are_removed_through_the_closing_quote() {
        assert_eq!(mask_secrets(r#"{"password":"one \"quoted\" word","next":true}"#),
            r#"{"password":"[removed]","next":true}"#);
        assert_eq!(mask_secrets("token:\tSome('two, words') next"), "token:\tSome('[removed]') next");
        assert_eq!(mask_secrets("token='unfinished value\nnext line"), "token='[removed]\nnext line");
    }

    #[test]
    fn passwords_tokens_and_keys_are_taken_out_and_their_names_stay() {
        let s = scrubber();
        assert_eq!(s.clean("join token=abc123DEF456 sent"), "join token=[removed] sent");
        assert_eq!(s.clean("{\"password\":\"hunter2\",\"map\":\"nab2\"}"), "{\"password\":\"[removed]\",\"map\":\"nab2\"}");
        assert_eq!(s.clean("Authorization: Bearer eyJhbGciOi.x.y next"), "Authorization: Bearer [removed] next");
        assert_eq!(s.clean("header bearer abcdef0123456789"), "header bearer [removed]");
        assert_eq!(s.clean("access_token: 0f9e8d&refresh_token=77aa; api_key = K-1"), "access_token: [removed]&refresh_token=[removed]; api_key = [removed]");
        assert_eq!(s.clean("relay credentials: user:pass123"), "relay credentials: [removed]");
        // Words about a secret, without one, stay as written.
        let plain = "the server needs a password; no token was sent, tokens are optional";
        assert_eq!(s.clean(plain), plain);
    }

    #[test]
    fn network_addresses_are_taken_out_and_versions_and_times_stay() {
        let s = scrubber();
        assert_eq!(s.clean("peer 203.0.113.7:18451 joined, relay 198.51.100.20."), "peer [address]:18451 joined, relay [address].");
        assert_eq!(s.clean("candidate [2001:db8::8a2e:370:7334]:5000 and fe80::1ff:fe23:4567:890a"), "candidate [[address]]:5000 and [address]");
        assert_eq!(s.clean("listening on 127.0.0.1:18451, 0.0.0.0 and ::1"), "listening on 127.0.0.1:18451, 0.0.0.0 and ::1");
        let kept = "at 18:25:11 driver 4.6.0 NVIDIA 550.54.14, build 31.0.101.5186, Mesa 24.2.8, v1.2.3.4, std::fmt::Error, a::b, 1.2.3.4.5";
        assert_eq!(s.clean(kept), kept);
        // The graphics line keeps its numbers whatever they look like; folder names still go.
        assert_eq!(s.clean_paths("driver 10.0.0.1 from /home/skywalker/mesa"), "driver 10.0.0.1 from ~/mesa");
    }

    #[test]
    fn a_long_log_keeps_its_newest_whole_lines() {
        let log: String = (0..200).map(|n| format!("line {n:03} of the log\n")).collect();
        let tail = newest(&log, 300);
        assert!(tail.len() <= 300, "{}", tail.len());
        assert!(tail.starts_with(CUT_NOTE) && tail.ends_with("line 199 of the log\n"), "{tail}");
        assert!(tail[CUT_NOTE.len()..].starts_with("line "), "starts at a whole line: {tail}");
        assert_eq!(newest("short\n", 300), "short\n");
        // One line longer than the room: its end, never nothing; a cut never splits a character.
        let long = "é".repeat(400);
        let tail = newest(&long, 101);
        assert!(tail.len() <= 101 && tail.ends_with('é'), "{}", tail.len());
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-bug-report-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample(dir: &Path) -> Report {
        let logs = dir.join("logs");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("prepare.log"), "prepare: content /home/skywalker/games ready\n".repeat(2000)).unwrap();
        fs::write(logs.join("battle-errors.log"), "battle: swbf2/tat2\nerror: link: program not linked\n").unwrap();
        fs::write(logs.join("graphics.log"), "graphics: Radeon\ndriver: 4.6\n").unwrap();
        fs::write(logs.join("client.log"), "spawn requested: the same lines as in memory\n").unwrap();
        fs::write(logs.join("client.1.log"), "startup: the start before\n").unwrap();
        fs::write(logs.join("zz-other.log"), "other line\n").unwrap();
        fs::write(logs.join("notes.txt"), "not a log\n").unwrap();
        fs::write(logs.join("empty.log"), "").unwrap();
        fs::write(dir.join("update.log"), "[2026-12-03T10:00:00.000Z] [0.1.0-preview.425] update check failed: 203.0.113.9 refused\n").unwrap();
        Report {
            message: "Fell through the floor before the bridge.".into(),
            public_credit: None,
            subject: "Bug report: preview 425, Battlefront II Mygeeto".into(),
            facts: vec![
                ("client".into(), "preview 425, commit 0123abc".into()),
                ("system".into(), "linux x86_64, 24 logical cores".into()),
                ("graphics".into(), "AMD Radeon; driver 4.6 (Compatibility Profile) Mesa 24.2.8".into()),
                ("games".into(), "Battlefront II at /home/skywalker/.steam/steamapps/common/Star Wars Battlefront II".into()),
            ],
            memory_logs: vec![(CLIENT_LOG.into(), "spawn requested: team=1 class=rep_inf_ep3_rifleman\njoin token=abc123 server 203.0.113.7:18451\n".into())],
            log_places: vec![logs.clone(), dir.join("update.log"), logs.join("prepare.log"), dir.join("missing")],
            screenshot_png: Some(vec![0x89, b'P', b'N', b'G']),
            save_dir: logs,
        }
    }

    #[test]
    fn public_credit_is_separate_from_the_message_subject_and_diagnostics() {
        let mut report = Report { message: "The bridge disappeared.".into(), ..Default::default() };
        let anonymous = prepare(&report, &scrubber(), "");
        assert!(anonymous.fields.iter().all(|(key, _)| key != "public_credit"));
        report.public_credit = Some("  Blue Pilot  ".into());
        let mut credited = prepare(&report, &scrubber(), "");
        assert_eq!(credited.fields.remove(2), ("public_credit".into(), "Blue Pilot".into()));
        assert_eq!(credited, anonymous);
        for unsafe_name in ["  ", "Sky\npilot", "Sky\r\n", "pilot@example.org", "token=abc123", "/home/skywalker", "203.0.113.9"] {
            report.public_credit = Some(unsafe_name.into());
            assert_eq!(prepare(&report, &scrubber(), ""), anonymous);
        }
    }

    #[test]
    fn a_phone_number_or_a_line_separator_is_no_nickname_and_a_name_with_digits_is() {
        let s = scrubber();
        for phone in [
            "+1 202-555-0147", "2025550147", "(202) 555-0147", "202.555.0147", "202_555_0147", "555-0147", "+44\u{a0}20\u{2011}7946\u{2013}0958",
            "\u{ff12}\u{ff10}\u{ff12}\u{ff15}\u{ff15}\u{ff15}\u{ff10}\u{ff11}\u{ff14}\u{ff17}", "Rex 202-555-0147", "Rex +1 555 0147", "12345678901234567",
            "Blue\u{2028}Pilot", "Blue\u{2029}Pilot", "Blue Pilot\u{2028}", "\u{2029}Blue Pilot",
        ] {
            assert_eq!(s.credit_name(phone), None, "{phone:?}");
        }
        for name in ["Lúcio 7", "CT-7567", "TK-421", "1138", "501st Rex", "Rex 2004-2005", "Pilot19870412", "R2-D2 C-3PO", "4 LOM 66 88", "Blue\u{a0}Pilot"] {
            assert_eq!(s.credit_name(name), Some(name), "{name:?}");
        }
    }

    #[test]
    fn a_report_gathers_every_log_most_useful_first_cleaned_and_cut_to_fit() {
        let dir = folder("gather");
        let report = sample(&dir);
        let prepared = prepare(&report, &scrubber(), "Test OS 1.0");
        let names: Vec<&str> = prepared.fields.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "subject", "message", "client", "system", "graphics", "games", "attached",
                "log battle-errors.log", "log graphics.log", "log client log (this session)", "log client.1.log", "log prepare.log", "log update.log", "log zz-other.log"
            ],
            "the player's words, the facts, what fit, then the logs by use; an empty log and a text file are not sent, a file named twice goes once"
        );
        let field = |name: &str| prepared.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()).unwrap();
        assert_eq!(field("message"), "Fell through the floor before the bridge.");
        assert_eq!(field("system"), "linux x86_64, 24 logical cores, Test OS 1.0");
        assert_eq!(field("games"), "Battlefront II at ~/.steam/steamapps/common/Star Wars Battlefront II");
        assert_eq!(field("log client log (this session)"), "spawn requested: team=1 class=rep_inf_ep3_rifleman\njoin token=[removed] server [address]:18451\n");
        assert!(field("log update.log").ends_with("update check failed: [address] refused\n"));
        let prepare_log = field("log prepare.log");
        assert!(prepare_log.len() <= 12 * 1024 && prepare_log.starts_with(CUT_NOTE) && !prepare_log.contains("skywalker"), "{}", prepare_log.len());
        let attached = field("attached");
        assert!(attached.contains("battle-errors.log whole (0.0 KB)") && attached.contains("prepare.log newest 11.9 KB of 60.5 KB"), "{attached}");
        assert!(attached.ends_with("files: bug-report.txt (the same with longer logs), screenshot.png"), "{attached}");
        // Nothing of the player's folder name, a token or an address anywhere in what leaves.
        let all = format!("{:?}{}", prepared.fields, String::from_utf8_lossy(&prepared.files[0].bytes));
        for private in ["skywalker", "abc123", "203.0.113"] {
            assert!(!all.contains(private), "{private} left in the report");
        }
        // The attached text holds the whole of what the fields cut.
        let file = String::from_utf8_lossy(&prepared.files[0].bytes).into_owned();
        assert!(file.contains("==== log prepare.log ====") && file.contains("prepare.log whole (60.5 KB)"), "{}", &file[..400]);
        assert_eq!(prepared.files[1].file_name, "screenshot.png");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn logs_beyond_the_room_are_cut_by_use_and_the_last_are_named_as_left_out() {
        let logs: Vec<LogTail> = ["battle-errors.log", CLIENT_LOG, "prepare.log", "zz.log"]
            .iter()
            .map(|name| LogTail { name: name.to_string(), text: "0123456789abcde\n".repeat(4096), size: 65536 })
            .collect();
        let (fitted, dropped) = fit(&logs, 60 * 1024, room);
        let sizes: Vec<(&str, usize)> = fitted.iter().map(|log| (log.name.as_str(), log.text.len())).collect();
        assert_eq!(sizes.len(), 3, "{sizes:?}");
        assert!(sizes[0].1 <= 24 * 1024 && sizes[0].1 > 23 * 1024 && sizes[1].1 > 31 * 1024, "{sizes:?}");
        assert!(sizes[2].1 <= 4 * 1024 + 64, "the third gets what is left: {sizes:?}");
        assert_eq!(dropped, ["zz.log"]);
        assert!(fitted.iter().map(|log| log.text.len()).sum::<usize>() <= 60 * 1024);
        assert!(fit_line(&fitted, &dropped).ends_with("left out for room: zz.log"));
        assert_eq!(fit_line(&[], &[]), "no logs found");
    }

    #[test]
    fn the_form_is_written_part_by_part_with_its_files_last() {
        let fields = vec![("message".to_string(), "two\nlines".to_string()), ("odd\"name".to_string(), "v".to_string())];
        let files = vec![Attachment { field: "report", file_name: "bug-report.txt", content_type: "text/plain; charset=utf-8", bytes: b"file body".to_vec() }];
        let body = String::from_utf8(multipart("B0", &fields, &files)).unwrap();
        assert_eq!(
            body,
            "--B0\r\nContent-Disposition: form-data; name=\"message\"\r\n\r\ntwo\nlines\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"odd_name\"\r\n\r\nv\r\n\
             --B0\r\nContent-Disposition: form-data; name=\"report\"; filename=\"bug-report.txt\"\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nfile body\r\n\
             --B0--\r\n"
        );
        let prepared = Prepared { fields, files };
        let line = boundary(&prepared);
        assert!(line.starts_with("bfe-report-") && line.len() >= 35 && !body.contains(&line));
    }

    #[test]
    fn a_second_report_waits_out_the_gap() {
        assert_eq!(wait_left(None), None);
        assert_eq!(wait_left(Some(Duration::from_secs(0))), Some(30));
        assert_eq!(wait_left(Some(Duration::from_millis(29_100))), Some(1));
        assert_eq!(wait_left(Some(Duration::from_secs(30))), None);
        assert_eq!(wait_left(Some(Duration::from_secs(3000))), None);
    }

    /// A stand-in report service on this machine: answers each request in turn with the next
    /// of `answers` (status line and JSON body) and hands back what it was sent.
    fn service(answers: Vec<(&'static str, &'static str)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://127.0.0.1:{}/f/test", listener.local_addr().unwrap().port());
        let served = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                // The head, then as many bytes as its Content-Length says.
                let done = |request: &[u8]| {
                    let text = String::from_utf8_lossy(request);
                    let Some(head_end) = text.find("\r\n\r\n") else { return false };
                    let length = text[..head_end]
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    request.len() >= head_end + 4 + length
                };
                while !done(&request) {
                    let read = stream.read(&mut chunk).unwrap();
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..read]);
                }
                requests.push(String::from_utf8_lossy(&request).into_owned());
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
            requests
        });
        (endpoint, served)
    }

    #[test]
    fn a_report_is_sent_as_one_form_with_its_files_and_asks_for_a_json_answer() {
        let dir = folder("send");
        let report = sample(&dir);
        let (endpoint, served) = service(vec![("200 OK", "{\"next\":\"/thanks\",\"ok\":true}")]);
        assert_eq!(deliver(&report, &endpoint, Duration::from_secs(10)), Outcome::Sent { files: true });
        let requests = served.join().unwrap();
        let request = &requests[0];
        let head = request.to_ascii_lowercase();
        assert!(head.starts_with("post /f/test http/1.1\r\n"), "{}", &request[..80]);
        assert!(head.contains("accept: application/json\r\n") && head.contains("content-type: multipart/form-data; boundary=bfe-report-"));
        assert!(request.contains("name=\"message\"\r\n\r\nFell through the floor before the bridge.\r\n"));
        assert!(request.contains("name=\"report\"; filename=\"bug-report.txt\"") && request.contains("name=\"screenshot\"; filename=\"screenshot.png\""));
        assert!(!request.contains("skywalker") && !request.contains("abc123"));
        assert!(fs::read_dir(dir.join("logs")).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with("bug-report-")), "a report that went is not saved");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_service_that_takes_no_files_gets_the_fields_alone() {
        let dir = folder("nofiles");
        let report = Report { public_credit: Some("Blue Pilot".into()), ..sample(&dir) };
        let (endpoint, served) = service(vec![
            ("400 Bad Request", "{\"ok\":false,\"errors\":[{\"code\":\"NO_FILE_UPLOADS\",\"message\":\"File uploads are not supported for this form\"}]}"),
            ("200 OK", "{\"ok\":true}"),
        ]);
        assert_eq!(deliver(&report, &endpoint, Duration::from_secs(10)), Outcome::Sent { files: false });
        let requests = served.join().unwrap();
        assert!(requests[0].contains("filename=\"bug-report.txt\""));
        for request in &requests {
            assert!(request.contains("name=\"public_credit\"\r\n\r\nBlue Pilot\r\n"));
            assert_eq!(request.matches("Blue Pilot").count(), 1);
        }
        assert!(!requests[1].contains("filename=") && requests[1].contains("name=\"log battle-errors.log\""), "the second try carries the fields and logs, no file");
        let _ = fs::remove_dir_all(dir);
    }

    /// Sends a report with credit to a service giving `answers`; its outcome, and whether each
    /// request had the files and the credit.
    fn credited_send(name: &str, answers: Vec<(&'static str, &'static str)>) -> (Outcome, Vec<(bool, bool)>) {
        let dir = folder(name);
        let report = Report { public_credit: Some("Blue Pilot".into()), ..sample(&dir) };
        let (endpoint, served) = service(answers);
        let outcome = deliver(&report, &endpoint, Duration::from_secs(10));
        let requests = served.join().unwrap();
        let _ = fs::remove_dir_all(dir);
        let had = requests
            .iter()
            .map(|request| {
                assert!(request.contains("Fell through the floor") && request.contains("name=\"log battle-errors.log\""));
                let files = request.contains("filename=\"bug-report.txt\"");
                assert_eq!(files, request.contains("filename=\"screenshot.png\""));
                let credit = request.contains("name=\"public_credit\"\r\n\r\nBlue Pilot\r\n");
                assert_eq!(request.matches("Blue Pilot").count(), usize::from(credit));
                (files, credit)
            })
            .collect();
        (outcome, had)
    }

    #[test]
    fn a_refused_credit_field_or_file_is_dropped_alone_and_the_report_still_goes() {
        const OK: (&str, &str) = ("200 OK", "{\"ok\":true}");
        const NO_FIELD: (&str, &str) =
            ("422 Unprocessable Entity", "{\"ok\":false,\"errors\":[{\"code\":\"UNKNOWN_FIELD\",\"field\":\"public_credit\",\"message\":\"no field for Blue Pilot\"}]}");
        const NO_FILES: (&str, &str) = ("400 Bad Request", "{\"ok\":false,\"errors\":[{\"code\":\"NO_FILE_UPLOADS\",\"message\":\"no files\"}]}");
        const UNSAID: (&str, &str) = ("422 Unprocessable Entity", "{\"ok\":false,\"error\":\"invalid\"}");
        let sent = |files| Outcome::Sent { files };
        // The field alone, however the service says so: the files go again.
        for refused in [
            NO_FIELD,
            ("422 Unprocessable Entity", "{\"errors\":[{\"code\":\"UNKNOWN_FIELD\"}]}"),
            ("400 Bad Request", "{\"error\":\"unexpected public_credit\"}"),
            ("400 Bad Request", "{\"errors\":{\"public_credit\":\"not allowed\"}}"),
            ("400 Bad Request", "unexpected field public_credit"),
            ("200 OK", "{\"ok\":false,\"errors\":[{\"code\":\"UNKNOWN_FIELD\",\"field\":\"public_credit\"}]}"),
        ] {
            assert_eq!(credited_send("field", vec![refused, OK]), (sent(true), vec![(true, true), (true, false)]), "{refused:?}");
        }
        // The files alone: the credit stays, also when the file's field is the unknown one.
        for refused in [
            NO_FILES,
            ("413 Payload Too Large", ""),
            ("422 Unprocessable Entity", "{\"errors\":[{\"code\":\"UNKNOWN_FIELD\",\"field\":\"report\"}]}"),
        ] {
            assert_eq!(credited_send("files", vec![refused, OK]), (sent(false), vec![(true, true), (false, true)]), "{refused:?}");
        }
        // Both, in either order, and a service that does not say what it minds.
        assert_eq!(credited_send("both-a", vec![NO_FIELD, NO_FILES, OK]), (sent(false), vec![(true, true), (true, false), (false, false)]));
        assert_eq!(credited_send("both-b", vec![NO_FILES, NO_FIELD, OK]), (sent(false), vec![(true, true), (false, true), (false, false)]));
        assert_eq!(credited_send("unsaid", vec![UNSAID, UNSAID, OK]), (sent(false), vec![(true, true), (false, true), (false, false)]));
        // Nothing left to drop: the refusal stands, in our words only.
        let (outcome, had) = credited_send("never", vec![NO_FIELD, NO_FIELD, NO_FIELD]);
        assert_eq!(had, [(true, true), (true, false), (false, false)]);
        let Outcome::Failed { reason, detail, .. } = outcome else { panic!("refused three times") };
        assert_eq!((reason.as_str(), detail.as_str()), ("the report service refused it (UNKNOWN_FIELD, answer 422).", ""));
        // A busy service is not asked again, whatever it names.
        let (outcome, had) = credited_send("busy", vec![("429 Too Many Requests", "{\"error\":\"public_credit\"}")]);
        assert!(matches!(outcome, Outcome::Failed { .. }) && had == [(true, true)]);
    }

    #[test]
    fn a_failure_never_repeats_what_the_service_sent() {
        let reply = |body: &str| reason(&Reply { status: 422, body: body.into() });
        assert_eq!(reply("{\"errors\":[{\"code\":\"Blue Pilot\",\"message\":\"Blue Pilot\"}]}"), "the report service refused it (answer 422).");
        assert_eq!(reply("Blue Pilot"), "the report service refused it (answer 422).");
        assert_eq!(network_words(&ureq::Error::BadUri("Blue Pilot".into())), "the answer could not be read");
        assert_eq!(network_words(&ureq::Error::HostNotFound), "host not found");
    }

    #[test]
    fn a_report_that_does_not_go_is_saved_with_a_plain_reason() {
        let dir = folder("fail");
        let report = Report { public_credit: Some("Blue Pilot".into()), ..sample(&dir) };
        // Busy: the service's own limit.
        let (endpoint, served) = service(vec![("429 Too Many Requests", "{\"ok\":false,\"error\":\"rate limited\"}")]);
        let Outcome::Failed { reason, saved, .. } = deliver(&report, &endpoint, Duration::from_secs(10)) else { panic!("a refused report is not sent") };
        served.join().unwrap();
        assert_eq!(reason, "the report service is taking no more reports for the moment. Try again in a minute.");
        let saved = saved.expect("saved in the log folder");
        assert_eq!(saved.parent(), Some(dir.join("logs").as_path()));
        let name = saved.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("bug-report-20") && name.ends_with(".txt") && name.len() == "bug-report-20261203-182511.txt".len(), "{name}");
        let text = fs::read_to_string(&saved).unwrap();
        assert!(text.contains("message: Fell through the floor before the bridge.\n") && text.contains("==== log battle-errors.log ===="), "{}", &text[..300]);
        assert!(!text.contains("skywalker"), "the saved report is the cleaned one");
        assert!(!text.contains("public_credit") && !text.contains("Blue Pilot"));
        assert!(saved.with_extension("png").is_file(), "its picture beside it");
        // A refusal with a known code; a captcha page; nobody listening.
        let (endpoint, served) = service(vec![("403 Forbidden", "{\"ok\":false,\"errors\":[{\"code\":\"BLOCKED\",\"message\":\"Form blocked\"}]}")]);
        let Outcome::Failed { reason, .. } = deliver(&Report { screenshot_png: None, ..report.clone() }, &endpoint, Duration::from_secs(10)) else { panic!() };
        served.join().unwrap();
        assert_eq!(reason, "the report service refused it (BLOCKED, answer 403).");
        let (endpoint, served) = service(vec![("302 Found", "")]);
        let Outcome::Failed { reason, .. } = deliver(&report, &endpoint, Duration::from_secs(10)) else { panic!() };
        served.join().unwrap();
        assert_eq!(reason, "the report service asked for a check that only a web browser can answer.");
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let Outcome::Failed { reason, detail, saved } = deliver(&report, &format!("http://127.0.0.1:{closed}/f/x"), Duration::from_secs(5)) else { panic!() };
        assert_eq!(reason, "the report service could not be reached. Check the internet connection.");
        assert!(!detail.is_empty(), "the network's own words are kept for the log");
        assert!(saved.is_some());
        // A service that takes the report and never answers: the wait ends at the timeout.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://127.0.0.1:{}/f/x", silent.local_addr().unwrap().port());
        let began = std::time::Instant::now();
        let Outcome::Failed { reason, .. } = deliver(&Report { screenshot_png: None, save_dir: dir.join("logs"), ..Report::default() }, &endpoint, Duration::from_secs(1)) else { panic!() };
        assert_eq!(reason, "the report service did not answer in time. Check the internet connection.");
        assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
        drop(silent);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_empty_message_still_sends_the_facts_and_a_long_one_is_cut() {
        let report = Report { message: "  \n".into(), ..Report::default() };
        let prepared = prepare(&report, &scrubber(), "");
        assert_eq!(prepared.fields[1], ("message".to_string(), "(no message typed)".to_string()));
        assert_eq!(prepared.fields.last().unwrap(), &("attached".to_string(), "no logs found; file: bug-report.txt (the same with longer logs)".to_string()));
        let report = Report { message: "é".repeat(MESSAGE_LIMIT + 50), ..Report::default() };
        assert_eq!(prepare(&report, &scrubber(), "").fields[1].1.chars().count(), MESSAGE_LIMIT);
    }
}
