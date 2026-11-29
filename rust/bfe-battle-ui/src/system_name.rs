//! The system the game exits to, named in its menus: "EXIT TO WINDOWS", "EXIT TO MACOS" and, on
//! Linux, the distribution ("EXIT TO FEDORA"). Every place the wording appears (main menu, pause
//! menu, both confirmations) asks this module.
//!
//! Linux is named from os-release's `ID` alone (`/etc/os-release`, else `/usr/lib/os-release`),
//! lower-cased and matched exactly against [`DISTRIBUTIONS`]. `ID_LIKE` never renames a
//! distribution to its parent; an unknown or missing `ID` is "LINUX". One fallback: an `ID` of
//! `arch` or `archarm` with the package-owned `/usr/share/omarchy` present is Omarchy. Inside a
//! Flatpak or Snap sandbox only the host's own file (`/run/host/os-release`, and the host's
//! `/run/host/usr/share/omarchy`) counts, else "LINUX". The files are read once, at the first
//! question (the client asks at startup), never per frame.

use std::sync::OnceLock;

/// The most of an os-release file read (real ones are under a kilobyte).
pub const OS_RELEASE_READ_CAP: usize = 16 * 1024;

/// os-release `ID` (lower case) to the name the menus show.
pub const DISTRIBUTIONS: &[(&str, &str)] = &[
    ("ubuntu", "UBUNTU"),
    ("debian", "DEBIAN"),
    ("fedora", "FEDORA"),
    ("fedora-asahi-remix", "FEDORA"),
    ("arch", "ARCH"),
    ("archarm", "ARCH"),
    ("linuxmint", "MINT"),
    ("opensuse-tumbleweed", "OPENSUSE"),
    ("opensuse-leap", "OPENSUSE"),
    ("opensuse", "OPENSUSE"),
    ("manjaro", "MANJARO"),
    ("pop", "POP!_OS"),
    ("cachyos", "CACHYOS"),
    ("endeavouros", "ENDEAVOUROS"),
    ("nixos", "NIXOS"),
    ("bazzite", "BAZZITE"),
    ("steamos", "STEAMOS"),
    ("zorin", "ZORIN"),
    ("elementary", "ELEMENTARY"),
    ("rocky", "ROCKY"),
    ("almalinux", "ALMA"),
    ("gentoo", "GENTOO"),
    ("void", "VOID"),
    ("kali", "KALI"),
    ("omarchy", "OMARCHY"),
];

/// The name for a Linux system nobody in [`DISTRIBUTIONS`] matches.
pub const LINUX: &str = "LINUX";

/// Every name the menus can show, for layout checks.
pub fn all_names() -> impl Iterator<Item = &'static str> {
    ["WINDOWS", "MACOS", LINUX]
        .into_iter()
        .chain(DISTRIBUTIONS.iter().map(|(_, name)| *name))
}

/// The value of `key` in os-release text: `KEY=value` lines, `#` comments and blank lines
/// skipped, a value in double or single quotes unquoted (backslash escapes inside double quotes),
/// the last assignment winning. `None` when the key is absent.
pub fn os_release_value(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        if let Some(value) = unquote(value.trim()) {
            found = Some(value);
        }
    }
    found
}

// A shell-style value: "double" (with \" \\ \$ \` escapes), 'single', or bare. An unterminated
// quote is a malformed line and is ignored.
fn unquote(value: &str) -> Option<String> {
    let mut chars = value.chars();
    match chars.next() {
        Some('"') => {
            let mut out = String::new();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    if !matches!(c, '"' | '\\' | '$' | '`') {
                        out.push('\\');
                    }
                    out.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    return chars.as_str().trim().is_empty().then_some(out);
                } else {
                    out.push(c);
                }
            }
            None
        }
        Some('\'') => {
            let rest = chars.as_str();
            let end = rest.find('\'')?;
            rest[end + 1..].trim().is_empty().then(|| rest[..end].to_string())
        }
        _ => Some(value.to_string()),
    }
}

/// The Linux name from os-release text and whether the Omarchy system directory exists.
pub fn linux_name(os_release: &str, omarchy_dir: bool) -> &'static str {
    let Some(id) = os_release_value(os_release, "ID") else {
        return LINUX;
    };
    let id = id.to_ascii_lowercase();
    if omarchy_dir && (id == "arch" || id == "archarm") {
        return "OMARCHY";
    }
    DISTRIBUTIONS
        .iter()
        .find(|(known, _)| *known == id)
        .map_or(LINUX, |(_, name)| *name)
}

/// The system's name in the menus' words, worked out once.
pub fn system_name() -> &'static str {
    static NAME: OnceLock<&'static str> = OnceLock::new();
    NAME.get_or_init(detect)
}

/// The exit row's label ("EXIT TO WINDOWS").
pub fn exit_label() -> &'static str {
    static LABEL: OnceLock<String> = OnceLock::new();
    LABEL.get_or_init(|| format!("EXIT TO {}", system_name()))
}

/// The main menu's exit confirmation ("EXIT TO WINDOWS?").
pub fn exit_question() -> String {
    format!("{}?", exit_label())
}

/// The pause menu's exit confirmation ("REALLY EXIT TO WINDOWS?").
pub fn exit_really_question() -> String {
    format!("REALLY {}?", exit_label())
}

fn detect() -> &'static str {
    if cfg!(windows) {
        "WINDOWS"
    } else if cfg!(target_os = "macos") {
        "MACOS"
    } else {
        detect_linux()
    }
}

fn detect_linux() -> &'static str {
    use std::path::Path;
    let sandboxed = Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some();
    let (text, omarchy) = if sandboxed {
        (
            read_capped(Path::new("/run/host/os-release")),
            "/run/host/usr/share/omarchy",
        )
    } else {
        (
            read_capped(Path::new("/etc/os-release"))
                .or_else(|| read_capped(Path::new("/usr/lib/os-release"))),
            "/usr/share/omarchy",
        )
    };
    match text {
        Some(text) => linux_name(&text, Path::new(omarchy).is_dir()),
        None => LINUX,
    }
}

// At most OS_RELEASE_READ_CAP bytes; a line the cap cut short is dropped.
fn read_capped(path: &std::path::Path) -> Option<String> {
    use std::io::{ErrorKind, Read};
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = vec![0; OS_RELEASE_READ_CAP];
    let mut filled = 0;
    while filled < bytes.len() {
        match file.read(&mut bytes[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    bytes.truncate(filled);
    if filled == OS_RELEASE_READ_CAP {
        let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |at| at + 1);
        bytes.truncate(end);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str) -> String {
        format!("NAME=\"Some Linux\"\nID={id}\nID_LIKE=\"debian arch fedora\"\nPRETTY_NAME=\"Some Linux\"\n")
    }

    #[test]
    fn every_table_row_is_named_from_its_id() {
        for (id, name) in DISTRIBUTIONS {
            assert_eq!(linux_name(&file(id), false), *name, "{id}");
            assert_eq!(linux_name(&file(&format!("\"{id}\"")), false), *name, "quoted {id}");
            assert_eq!(linux_name(&file(&format!("'{id}'")), false), *name, "single-quoted {id}");
            assert_eq!(linux_name(&file(&id.to_ascii_uppercase()), false), *name, "upper-case {id}");
        }
        assert_eq!(linux_name(&file("pop"), false), "POP!_OS");
    }

    #[test]
    fn omarchy_own_file_names_it() {
        let omarchy = "NAME=\"Omarchy\"\nPRETTY_NAME=\"Omarchy\"\nID=omarchy\nID_LIKE=arch\n";
        assert_eq!(linux_name(omarchy, false), "OMARCHY");
        assert_eq!(linux_name(omarchy, true), "OMARCHY");
    }

    #[test]
    fn arch_is_omarchy_only_with_the_system_directory() {
        let arch = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling\n";
        assert_eq!(linux_name(arch, false), "ARCH");
        assert_eq!(linux_name(arch, true), "OMARCHY");
        let arm = "NAME=\"Arch Linux ARM\"\nID=archarm\nID_LIKE=arch\n";
        assert_eq!(linux_name(arm, false), "ARCH");
        assert_eq!(linux_name(arm, true), "OMARCHY");
        // The directory renames only Arch, never another system that happens to have it.
        assert_eq!(linux_name(&file("fedora"), true), "FEDORA");
        assert_eq!(linux_name(&file("plan9"), true), LINUX);
    }

    #[test]
    fn id_like_never_names_a_system() {
        let child = "ID=someforkos\nID_LIKE=\"ubuntu debian\"\nNAME=\"Ubuntu Fork\"\n";
        assert_eq!(linux_name(child, false), LINUX);
        let only_like = "ID_LIKE=arch\nNAME=Arch\n";
        assert_eq!(linux_name(only_like, true), LINUX);
    }

    #[test]
    fn unknown_empty_and_malformed_files_are_linux() {
        assert_eq!(linux_name(&file("plan9"), false), LINUX);
        assert_eq!(linux_name("", false), LINUX);
        assert_eq!(linux_name("\n\n# only a comment\n", false), LINUX);
        assert_eq!(linux_name("ID=\n", false), LINUX);
        assert_eq!(linux_name("ID=\"ubuntu\n", false), LINUX, "unterminated quote");
        assert_eq!(linux_name("ID='ubuntu\n", false), LINUX, "unterminated single quote");
        assert_eq!(linux_name("ID=\"ubuntu\" trailing\n", false), LINUX, "text after the quote");
        assert_eq!(linux_name("ID ubuntu\nubuntu\n", false), LINUX, "no equals sign");
        assert_eq!(linux_name("# ID=ubuntu\n", false), LINUX, "commented out");
        assert_eq!(linux_name("XID=ubuntu\nID_X=ubuntu\n", false), LINUX, "other keys");
        assert_eq!(linux_name("\u{0}\u{fffd}ID=\u{1}", false), LINUX, "binary junk");
    }

    #[test]
    fn os_release_parsing_follows_the_format() {
        let text = "# comment\n\n  ID=debian  \r\nVERSION=\"12 (bookworm)\"\nX=\"a \\\"b\\\" \\$c \\\\ \\n\"\nID=ubuntu\n";
        assert_eq!(os_release_value(text, "ID").as_deref(), Some("ubuntu"), "last assignment wins");
        assert_eq!(os_release_value(text, "VERSION").as_deref(), Some("12 (bookworm)"));
        assert_eq!(os_release_value(text, "X").as_deref(), Some("a \"b\" $c \\ \\n"));
        assert_eq!(os_release_value(text, "MISSING"), None);
        assert_eq!(linux_name("ID=Fedora\r\n", false), "FEDORA", "CRLF and upper case");
    }

    #[test]
    fn a_line_the_read_cap_cut_is_dropped() {
        let dir = std::env::temp_dir().join(format!("bfe-os-release-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("os-release");
        let mut text = String::from("ID=ubuntu\n");
        while text.len() < OS_RELEASE_READ_CAP - 4 {
            text.push_str("# padding line\n");
        }
        text.truncate(OS_RELEASE_READ_CAP - 4);
        text.push_str("\nID=debian\n");
        std::fs::write(&path, &text).unwrap();
        let read = read_capped(&path).unwrap();
        assert!(read.len() <= OS_RELEASE_READ_CAP);
        assert_eq!(linux_name(&read, false), "UBUNTU");
        assert!(read_capped(&dir.join("missing")).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn labels_use_the_one_name() {
        let name = system_name();
        assert!(all_names().any(|known| known == name));
        assert_eq!(exit_label(), format!("EXIT TO {name}"));
        assert_eq!(exit_question(), format!("EXIT TO {name}?"));
        assert_eq!(exit_really_question(), format!("REALLY EXIT TO {name}?"));
    }
}
