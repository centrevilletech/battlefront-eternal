//! A battle that could not start: the sentence the player reads, and the log that keeps the
//! real error.
//!
//! The error itself is the loader's or the graphics driver's own text (a compiler's line and
//! column, a file name): no player can act on it, and the Windows program has no console, so
//! what is only printed is lost there. The player reads what happened in plain words and where
//! the details are; the details go to `battle-errors.log` beside the preparation's log.

use bfe_render::{hud_model2::message::told, say};
use super::text_language::caption;
use std::io::Write;
use std::path::Path;

/// The file beside prepare.log that keeps every battle start that failed.
pub const LOG: &str = "battle-errors.log";
/// The log starts over past this size: it is for the last faults, not a history.
const LOG_LIMIT: usize = 256 * 1024;

/// What stopped a battle, as far as its error says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The graphics driver refused a shader or a program. Every battle drawn with it fails the
    /// same way on this computer, whatever the game files hold.
    Graphics,
    /// The loader could not read a prepared file, or files that belong together disagree.
    PreparedFiles,
    /// Anything else: a file that could not be read, memory, a fault of the program.
    Other,
}

/// Reads the kind of fault from a battle's start error. The renderer names the stage it could
/// not build (`vertex shader: `, `fragment shader: `, `link: `), whatever was loading.
pub fn fault(error: &str) -> Fault {
    let graphics = error.contains("vertex shader: ")
        || error.contains("fragment shader: ")
        || error.starts_with("link: ")
        || error.contains(": link: ");
    if graphics {
        Fault::Graphics
    } else if prepared_files(error) {
        Fault::PreparedFiles
    } else {
        Fault::Other
    }
}

// The joined scene wraps mission admission errors. Match the loader's detail, since
// the Content stage can also reject mission rules and player choices.
fn prepared_files(error: &str) -> bool {
    let error = error.strip_prefix("mission setup for ")
        .and_then(|setup| setup.split_once(" failed: ")).map_or(error, |(_, detail)| detail);
    let detail = error.strip_prefix("Content: ").unwrap_or(error);
    // A buffer cut short, or one that does not belong to its index, whatever the loader read it for.
    if detail.contains("geometry index exceeds vertex storage")
        || detail.contains("byte length ") && detail.contains(" is not a multiple of ")
    {
        return true;
    }
    // The system refused for want of memory or open files, or another program holds the file
    // (32 is Windows' sharing violation): the file itself is fine.
    if [8, 12, 23, 24, 32, 1450, 1455].iter().any(|code| detail.contains(&format!("(os error {code})"))) {
        return false;
    }
    let path = detail.strip_prefix("404 ").or_else(|| detail.strip_prefix("asset ")).unwrap_or(detail);
    let path = path.trim_start_matches('/');
    ["maps/", "sides/", "common/", "firstperson/"].iter().any(|root| path.starts_with(root))
        || [
            "2005 loading manifest:", "world maps/", "missing animation banks for ",
            "prepared mission scripts:", "battle interface:", "map interface:",
        ].iter().any(|prefix| detail.starts_with(prefix))
        || matches!(detail, "missing mission world" | "missing map content" | "missing map mission metadata"
            | "mission entry is absent from the selected world" | "executed mission setup differs from prepared chain")
}

/// The file check compares names and sizes, so it can find nothing wrong with a damaged file, and a
/// mod's own map is not there with Classic Only on: the advice says what is next in both cases.
const PREPARED_FILES: &str = "Some prepared files may be missing, damaged or out of date. If you use mods, try Classic Only in Mods. If that helps, or this map comes from a mod, prepare your mods again. Otherwise, open Game Content and choose Repair Content. If that is not offered or does not help, prepare the game again. If it still fails, please report it with the latest entry in battle-errors.log.";

/// `opening` and the advice for unreadable files, both in the menus' language: it names their buttons.
fn prepared_message(opening: &str, name: &str) -> String {
    format!("{} {}", caption(opening).replace("{name}", name), caption(PREPARED_FILES))
}

const GRAPHICS: &str = "the graphics driver of this computer refused part of the game's drawing code. Your game files are fine: this is a fault in Battlefront Eternal. Please report it with the file battle-errors.log from the game's log folder. A newer graphics driver may also help.";

/// What the player reads when the battle `name` of Instant Action (or a replay) could not start.
/// Never the error's own text, and never that the battle is not supported: that sentence is for
/// a battle this version really does not play.
pub fn battle_message(fault: Fault, name: &str) -> String {
    match fault {
        Fault::Graphics => say!("{name} could not start: {graphics}", name = name, graphics = caption(GRAPHICS)),
        Fault::PreparedFiles => prepared_message("{name} could not start.", name),
        Fault::Other => say!(
            "{name} could not start. Try again. If it happens again, please report it with the latest entry in battle-errors.log from {logs}.",
            name = name, logs = caption(LOGS)
        ),
    }
}

/// What the player reads when a join stopped while the battle was loading. A server's own
/// refusal (it is full, the battle ended) is words already and is shown; a driver's is not.
pub fn join_message(fault: Fault, error: &str) -> String {
    match fault {
        Fault::Graphics => say!("The battle could not start: {graphics}", graphics = caption(GRAPHICS)),
        Fault::PreparedFiles => prepared_message("Could not join the battle.", ""),
        Fault::Other => say!("Could not join the battle: {error}", error = told(error)),
    }
}

pub(super) fn disconnected(reason: &str) -> String {
    let shown = told(reason);
    // A newer server can report a protocol error this build has never seen. Give
    // the player a translated explanation, then keep the exact diagnostic.
    if shown == reason && super::text_language::code() != "en" {
        return format!("{}\n{reason}", caption("The connection to the server closed."));
    }
    say!("DISCONNECTED: {reason}", reason = shown)
}

/// The log folder as a player finds it. A Windows player asked for it had no way to it.
const LOGS: &str = if cfg!(windows) {
    "the game's log folder (press Windows + R and enter %APPDATA%\\Battlefront Eternal\\logs)"
} else {
    "the game's log folder"
};

/// What the player reads when a battle that was running stopped on an error of the program or
/// of the driver (the error itself is in the log).
pub fn stopped_message(fault: Fault) -> String {
    match fault {
        Fault::Graphics => say!("The battle stopped: {graphics}", graphics = caption(GRAPHICS)),
        Fault::PreparedFiles => prepared_message("The battle stopped.", ""),
        Fault::Other => say!("The battle stopped because of a fault in Battlefront Eternal. The reason is saved in {logs}. Please report it with the files battle-errors.log and client.log.", logs = caption(LOGS)),
    }
}

/// The file beside prepare.log that says, from every start, which graphics driver the game got
/// and how its shaders are sent to it.
pub const DRIVER_LOG: &str = "graphics.log";

/// Writes this start's graphics driver to the log at `log` (the last start's is replaced): the
/// program's version and the system (`header`), the driver's name and `driver`, the line of
/// `bfe_render::shader::driver_line`. Best effort, as `record` is.
pub fn record_driver(log: &Path, header: &str, graphics: &str, driver: &str) {
    if let Some(folder) = log.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(log, format!("{header}\ngraphics: {graphics}\ndriver: {driver}\n"));
}

/// Appends a failed battle start to the log at `log`: the program's version and the system
/// (`header`, the preparation log's own first line), what was starting, the graphics driver, how
/// the shaders are sent to it (`driver`) and the error as it came. Best effort: a log that
/// cannot be written stops nothing.
pub fn record(log: &Path, header: &str, what: &str, graphics: &str, driver: &str, error: &str) {
    if let Some(folder) = log.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let start_over =
        std::fs::metadata(log).is_ok_and(|meta| !usize::try_from(meta.len()).is_ok_and(|size| size <= LOG_LIMIT));
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!start_over)
        .truncate(start_over)
        .open(log);
    if let Ok(mut file) = file {
        let _ = writeln!(file, "{header}\nbattle: {what}\ngraphics: {graphics}\ndriver: {driver}\nerror: {}\n", error.trim_end());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a player's driver answered in preview 417, as the join showed it.
    const DRIVER: &str = "fragment shader: ERROR: 0:193: '' : syntax error: incorrect expression in preprocessor directive";

    #[test]
    fn a_driver_that_refuses_a_shader_is_a_graphics_fault_whatever_was_loading() {
        assert_eq!(fault(DRIVER), Fault::Graphics);
        assert_eq!(fault(&format!("display admission failed: {DRIVER}")), Fault::Graphics);
        assert_eq!(fault("vertex shader: 0(12) : error C0000"), Fault::Graphics);
        assert_eq!(fault("link: error: varying not written"), Fault::Graphics);
        assert_eq!(fault("world: link: program not linked"), Fault::Graphics);
        assert_eq!(fault("maps/cor1/map.json: No such file or directory"), Fault::PreparedFiles);
        assert_eq!(fault("the server is full"), Fault::Other);
        assert_eq!(fault("hardlink: not permitted"), Fault::Other);
    }

    /// A battle that stopped while it ran showed "BATTLE ERROR:" and the error as it came.
    #[test]
    fn a_battle_that_stopped_is_said_in_plain_words_with_the_way_to_its_reason() {
        let graphics = stopped_message(fault(DRIVER));
        assert!(graphics.starts_with("The battle stopped: the graphics driver") && !graphics.contains("0:193"), "{graphics}");
        let other = stopped_message(fault("index out of bounds: the len is 3 but the index is 7"));
        assert!(other.contains("battle-errors.log") && !other.contains("index out of bounds"), "{other}");
    }

    #[test]
    fn mismatched_mesh_data_explains_how_to_recover_with_or_without_mods() {
        let error = "world maps/geo1/index.bin mesh 1: geometry index exceeds vertex storage (index 3 at element 0, vertex count 3)";
        let kind = fault(error);
        assert_eq!(kind, Fault::PreparedFiles);
        for message in [battle_message(kind, "GEONOSIS"), join_message(kind, error), stopped_message(kind)] {
            assert!(message.contains("Classic Only") && message.contains("Game Content"));
            assert!(message.contains("battle-errors.log") && !message.contains("index.bin"));
        }
    }

    #[test]
    fn unreadable_battle_files_point_to_the_content_check_and_repair() {
        for error in [
            "2005 loading manifest: No such file or directory",
            "2005 loading manifest: loading data: EOF while parsing a value at line 1 column 0",
            "Content: missing mission world",
            "Content: maps/cor1/map.json: EOF while parsing a string at line 1 column 15",
            "mission setup for cor1/cw-con failed: Content: missing mission world",
            "battle interface: oversized or empty battle catalog",
            "map interface: missing image",
            "Content: prepared mission scripts: missing mission manifest maps/cor1/scripts/cw-con.json",
            "Content: prepared mission scripts: mission script size or digest mismatch",
            "Content: executed mission setup differs from prepared chain",
            "Content: 404 /sides/rep/units.json",
            "Content: /maps/cor1: byte length 15 is not a multiple of 4",
            "/maps/nab2/map.json: JSON: unexpected token at byte 0",
            "maps/nab2 collision: byte length 15 is not a multiple of 4",
            "byte length 15 is not a multiple of 4",
            "world maps/cor1/index.bin mesh 0: geometry indexOffset exceeds its buffer",
            "404 maps/cor1/collision.bin",
            "asset maps/cor1/geom.bin: No such file or directory",
        ] {
            let message = battle_message(fault(error), "CORUSCANT");
            assert!(message.contains("Game Content") && message.contains("Repair Content"), "{error}: {message}");
            assert!(message.contains("Classic Only") && !message.contains(error), "{message}");
        }
        for error in [
            "Content: invalid mission preferences", "the server is full", "HTTP 404 /join",
            "asset maps/cor1/geom.bin: Too many open files (os error 24)",
            "asset maps/cor1/geom.bin: Cannot allocate memory (os error 12)",
        ] {
            assert_eq!(fault(error), Fault::Other);
        }
    }

    /// The advice names buttons, so it is told in the language they are drawn in.
    #[test]
    fn the_repair_advice_is_in_every_menu_language() {
        for (raw, content, classic) in [
            (include_str!("catalogue-de.json"), "Spielinhalte", "Nur Originalspiel"),
            (include_str!("catalogue-fr.json"), "Contenu du jeu", "Mode classique uniquement"),
        ] {
            let words: std::collections::HashMap<String, String> = serde_json::from_str(raw).unwrap();
            let advice = &words[PREPARED_FILES];
            assert!(advice.contains(content) && advice.contains(classic) && advice.contains("Repair Content"), "{advice}");
            assert_eq!(words["GAME CONTENT"], content.to_uppercase());
            assert_eq!(words["CLASSIC ONLY"], classic.to_uppercase());
            assert!(words["{name} could not start."].contains("{name}"));
            for opening in ["Could not join the battle.", "The battle stopped."] {
                assert!(words.contains_key(opening), "{opening}");
            }
        }
    }

    #[test]
    fn an_unexplained_failure_asks_for_a_report_if_it_repeats() {
        let message = battle_message(Fault::Other, "CORUSCANT");
        assert!(message.contains("report") && message.contains("battle-errors.log"), "{message}");
    }

    #[test]
    fn the_player_never_reads_the_drivers_own_line() {
        for message in [
            battle_message(fault(DRIVER), "CORUSCANT"),
            join_message(fault(DRIVER), DRIVER),
            battle_message(Fault::Other, "KAMINO"),
        ] {
            assert!(!message.contains("ERROR") && !message.contains("0:193") && !message.contains("preprocessor"), "{message}");
            assert!(!message.to_ascii_uppercase().contains("ADMISSION"), "{message}");
            assert!(!message.contains("cannot be played yet"), "{message}: the battle is one this version plays");
            assert!(message.contains("battle-errors.log"), "{message}: where the details are");
        }
        assert!(battle_message(Fault::Graphics, "CORUSCANT").starts_with("CORUSCANT could not start: the graphics driver"));
        assert!(battle_message(Fault::Graphics, "CORUSCANT").contains("Your game files are fine"));
        // A server's own words are kept.
        assert_eq!(join_message(Fault::Other, "the server is full"), "Could not join the battle: the server is full");
    }

    #[test]
    fn the_log_keeps_what_the_player_is_not_shown() {
        let dir = std::env::temp_dir().join(format!("bfe-battle-fault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = dir.join("logs").join(LOG);
        // How the shaders were sent is kept with the fault: the driver's text alone does not say.
        const SENT: &str = "Made-up, 4.6, GLSL 4.60; desktop OpenGL context; shaders sent as GLSL ES 3.00";
        record(&log, "Battlefront Eternal test on a system", "instant action swbf2 cor1", "Made-up GPU", SENT, DRIVER);
        record(&log, "Battlefront Eternal test on a system", "online join", "Made-up GPU", SENT, "the server is full\n");
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text.matches("Battlefront Eternal test on a system\n").count(), 2);
        assert!(text.contains(&format!("battle: instant action swbf2 cor1\ngraphics: Made-up GPU\ndriver: {SENT}\nerror: {DRIVER}\n\n")), "{text}");
        assert!(text.ends_with(&format!("battle: online join\ngraphics: Made-up GPU\ndriver: {SENT}\nerror: the server is full\n\n")), "{text}");
        // Past its limit the log starts over with the newest fault.
        std::fs::write(&log, vec![b'x'; LOG_LIMIT + 1]).unwrap();
        record(&log, "header", "online join", "Made-up GPU", SENT, "again");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), format!("header\nbattle: online join\ngraphics: Made-up GPU\ndriver: {SENT}\nerror: again\n\n"));
        // Every start says which driver it got, before any battle: the last start's line only.
        let started = dir.join("logs").join(DRIVER_LOG);
        record_driver(&started, "an older start", "Made-up GPU", "an older line");
        record_driver(&started, "header", "Made-up GPU", SENT);
        assert_eq!(std::fs::read_to_string(&started).unwrap(), format!("header\ngraphics: Made-up GPU\ndriver: {SENT}\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
