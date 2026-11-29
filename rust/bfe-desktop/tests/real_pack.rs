//! A real prepared library of both games through one pack: export, check, import, measure.
//!
//! Needs a content folder holding the prepared 2004 game and a prepared `swbf2/.content`
//! (`BFE_PACK_CONTENT`), the preparation tools that prepared it (`BFE_PACK_TOOLS`, for their
//! `content-version.json`; the versions this build carries when unset) and an empty folder to
//! write into (`BFE_PACK_SCRATCH`); it is skipped when the folders are not set.
//! `BFE_PACK_GAMES` (`swbf1,swbf2` by default) picks the games. It only reads the library
//! (an export takes the 2005 tree's lock file there) and prints sizes and times.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use bfe_content::layout::family_dir;
use bfe_desktop::pack::{export_pack_with_progress, import_pack_with_progress, inspect_pack};
use bfe_desktop::prepare::{checkout_content_version, prepared_content_current, read_content_version, read_prepare_state};
use bfe_desktop::swbf2_tree::{self, Swbf2Record};
use bfe_family::GameFamily;

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The bytes the files under `dir` take, each file once however many names it has.
#[cfg(unix)]
fn bytes_on_disk(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fn walk(at: &Path, seen: &mut BTreeSet<(u64, u64)>, total: &mut u64) {
        for entry in fs::read_dir(at).unwrap().flatten() {
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                walk(&entry.path(), seen, total);
            } else if meta.is_file() && seen.insert((meta.dev(), meta.ino())) {
                *total += meta.len();
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut total = 0;
    walk(dir, &mut seen, &mut total);
    total
}

#[cfg(not(unix))]
fn bytes_on_disk(_dir: &Path) -> u64 {
    0
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}

#[test]
#[ignore]
fn a_real_library_moves_through_one_pack() {
    let (Some(content), Some(scratch)) = (env_path("BFE_PACK_CONTENT"), env_path("BFE_PACK_SCRATCH")) else {
        eprintln!("BFE_PACK_CONTENT and BFE_PACK_SCRATCH are not set: skipped");
        return;
    };
    let tools = env_path("BFE_PACK_TOOLS");
    let games: Vec<GameFamily> = std::env::var("BFE_PACK_GAMES")
        .unwrap_or_else(|_| "swbf1,swbf2".into())
        .split(',')
        .filter_map(GameFamily::parse)
        .collect();
    fs::create_dir_all(&scratch).unwrap();
    let pack = scratch.join("library.bfepack");
    let _ = fs::remove_file(&pack);

    let started = Instant::now();
    let mut last = Instant::now();
    let exported = export_pack_with_progress(&content, &games, &pack, tools.as_deref(), |report| {
        if last.elapsed().as_secs() >= 30 {
            last = Instant::now();
            eprintln!("export: {} {} {:.1}/{:.1} GB", report.phase, report.game.as_str(), gb(report.done), gb(report.total));
        }
        Ok(())
    })
    .unwrap();
    let export_seconds = started.elapsed().as_secs_f64();
    let info = inspect_pack(&pack).unwrap();
    println!("export: {:.0} s, pack {:.2} GB, {} files, {:.2} GB as plain files", export_seconds, gb(exported.archive_bytes), exported.files, gb(exported.bytes));
    for game in &info.games {
        let dir = family_dir(&content, game.family);
        let on_disk = if game.family == GameFamily::Swbf2 { bytes_on_disk(&dir) } else { 0 };
        println!(
            "  {}: {} files, stored {:.2} GB, plain {:.2} GB{}",
            game.family.as_str(),
            game.files,
            gb(game.stored),
            gb(game.bytes),
            if on_disk > 0 { format!(", tree on disk {:.2} GB", gb(on_disk)) } else { String::new() }
        );
    }

    let imports = scratch.join("imports");
    let started = Instant::now();
    let mut last = Instant::now();
    let imported = import_pack_with_progress(&pack, &imports, None, tools.as_deref(), |report| {
        if last.elapsed().as_secs() >= 30 {
            last = Instant::now();
            eprintln!("import: {} {} {:.1}/{:.1} GB", report.phase, report.game.as_str(), gb(report.done), gb(report.total));
        }
        Ok(())
    })
    .unwrap();
    let import_seconds = started.elapsed().as_secs_f64();
    let root = &imported.content_dir;
    println!("import: {:.0} s into {}, {:.2} GB on disk", import_seconds, root.display(), gb(bytes_on_disk(root)));

    // Every game came back complete and current.
    for family in &games {
        match family {
            GameFamily::Swbf1 => {
                let version = match &tools {
                    Some(dir) => read_content_version(dir).unwrap(),
                    None => checkout_content_version().unwrap(),
                };
                assert!(prepared_content_current(read_prepare_state(Some(root)).as_ref(), &version));
            }
            GameFamily::Swbf2 => {
                let swbf2 = swbf2_tree::swbf2_tools(tools.as_deref()).unwrap();
                let tree = family_dir(root, GameFamily::Swbf2);
                assert_eq!(swbf2_tree::inspect(&tree, &swbf2, None).unwrap(), Swbf2Record::Complete);
            }
        }
    }
}
