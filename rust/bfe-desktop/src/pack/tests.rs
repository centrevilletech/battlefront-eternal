//! Packs of one game and of both, on invented prepared trees and invented hostile archives.

use super::*;
use crate::swbf2_tree::Swbf2Record;
use crate::archive::{
    export_content_for, import_content, import_content_for, inspect_archive, ZipStoreWriter,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::Path;

fn sha(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Tools that prepare the 2005 game at `generation`, as a release ships them.
fn tools_dir(at: &Path, generation: u32) -> PathBuf {
    let mut value: Value =
        serde_json::from_str(crate::prepare::CHECKOUT_CONTENT_VERSION_JSON).unwrap();
    value["swbf2"] = json!(generation);
    value["swbf2Lock"] = json!("stdin");
    value["swbf2Outputs"] = json!(1);
    fs::create_dir_all(at).unwrap();
    fs::write(at.join("content-version.json"), value.to_string()).unwrap();
    at.to_path_buf()
}

/// A complete prepared 2004 tree at the top of `root`, with two names for one sound file.
fn make_swbf1(root: &Path, maps: &[&str]) {
    let ver = checkout_content_version().unwrap();
    fs::create_dir_all(root.join("common")).unwrap();
    fs::write(root.join("common/common.json"), "{\"ok\":true}\n").unwrap();
    fs::create_dir_all(root.join("sides/all")).unwrap();
    fs::write(root.join("sides/all/manifest.json"), "{\"units\":[]}\n").unwrap();
    for map in maps {
        let dir = root.join("maps").join(map);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("map.json"), format!("{{\"id\":\"{map}\"}}\n")).unwrap();
    }
    fs::create_dir_all(root.join("audio/zz1")).unwrap();
    fs::write(root.join("audio/zz1/bank.bin"), vec![7u8; 70_000]).unwrap();
    fs::create_dir_all(root.join("audio/zz2")).unwrap();
    fs::hard_link(root.join("audio/zz1/bank.bin"), root.join("audio/zz2/bank.bin")).unwrap();
    let state = json!({
        "version": ver.state, "mapImportVersion": ver.maps, "muzzleVersion": ver.sides,
        "commonVersion": ver.common, "complete": true, "game": null, "addOns": [],
        "failed": [], "skipped": [],
    });
    fs::write(root.join(".prepare.json"), serde_json::to_string_pretty(&state).unwrap()).unwrap();
}

/// A complete prepared 2005 tree in `<root>/swbf2/.content` for tools at `generation`: two
/// maps whose shared file is one file with two names.
fn make_swbf2(root: &Path, generation: u32) {
    let ver = checkout_content_version().unwrap();
    let dir = family_dir(root, GameFamily::Swbf2);
    swbf2_tree::mark_new_tree(&dir).unwrap();
    let mut outputs = serde_json::Map::new();
    let mut write = |path: &str, bytes: &[u8], step: &str| {
        let full = dir.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, bytes).unwrap();
        outputs
            .entry(step.to_string())
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(json!([path, bytes.len()]));
    };
    write("common/common.json", b"{\"ok\":true}\n", "common");
    write("maps/zm1/map.json", b"{\"id\":\"zm1\"}\n", "map:zm1");
    write("maps/zm1/geom.bin", b"mesh-one", "map:zm1");
    write("maps/zm1/shared.bin", &[3u8; 90_000], "map:zm1");
    write("maps/zm2/map.json", b"{\"id\":\"zm2\"}\n", "map:zm2");
    write("maps/zm2/geom.bin", b"mesh-two", "map:zm2");
    outputs.insert("*".into(), json!([]));
    // The second map's shared file is the first map's, by a hard link.
    fs::hard_link(dir.join("maps/zm1/shared.bin"), dir.join("maps/zm2/shared.bin")).unwrap();
    outputs["map:zm2"]
        .as_array_mut()
        .unwrap()
        .push(json!(["maps/zm2/shared.bin", 90_000]));
    let record = json!({
        "family": "swbf2", "version": ver.state, "mapImportVersion": ver.maps,
        "muzzleVersion": ver.sides, "commonVersion": ver.common, "swbf2Version": generation,
        "complete": true, "game": "/games/zz/GameData/data/_lvl_pc", "addOns": [],
        "plan": ["map:zm1", "map:zm2", "common"], "done": ["common", "map:zm1", "map:zm2"],
        "outputs": outputs, "failed": [], "skipped": [],
    });
    fs::write(dir.join(SWBF2_PREPARE_STATE_FILE), serde_json::to_vec_pretty(&record).unwrap())
        .unwrap();
}

fn both_games(root: &Path) {
    make_swbf1(root, &["qq7", "qq8"]);
    make_swbf2(root, 8);
}

fn nothing(_: &PackReport) -> Result<(), String> {
    Ok(())
}

/// The names under `parent`, sorted.
fn names(parent: &Path) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(parent)
        .map(|l| l.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// Every file under `root` with its bytes, for before/after comparisons.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[cfg(unix)]
fn same_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(a).unwrap().ino() == fs::metadata(b).unwrap().ino()
}

#[test]
fn both_games_go_in_one_pack_and_come_back_with_their_links() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let pack = tmp.path().join("out/both.bfepack");
    let mut reports = 0;
    let summary = export_pack_with_progress(
        &content,
        &[GameFamily::Swbf2, GameFamily::Swbf1],
        &pack,
        Some(&tools),
        |report| {
            reports += 1;
            assert!(report.done <= report.total, "{} > {}", report.done, report.total);
            Ok(())
        },
    )
    .unwrap();
    assert!(reports > 0);
    assert_eq!(summary.games, vec![GameFamily::Swbf1, GameFamily::Swbf2]);
    assert_eq!(fs::metadata(&pack).unwrap().len(), summary.archive_bytes);

    // Shared files are stored once: the pack is smaller than the plain bytes.
    let info = inspect_pack(&pack).unwrap();
    assert!(info.several);
    let games: Vec<_> = info.games.iter().map(|g| g.family).collect();
    assert_eq!(games, vec![GameFamily::Swbf1, GameFamily::Swbf2]);
    for game in &info.games {
        assert!(game.stored < game.bytes, "{game:?}");
    }
    assert!(summary.archive_bytes < summary.bytes);
    assert_eq!(info.games[1].maps, vec!["zm1", "zm2"]);

    let imports = tmp.path().join("imports");
    let imported = import_pack_with_progress(&pack, &imports, None, Some(&tools), nothing).unwrap();
    assert_eq!(imported.kept, Vec::<GameFamily>::new());
    assert_eq!(imported.games.len(), 2);
    let root = &imported.content_dir;
    // The destination is resolved physically (macOS keeps its temporary folder behind a link).
    assert!(
        fs::canonicalize(root).unwrap().starts_with(fs::canonicalize(&imports).unwrap()),
        "{}",
        root.display()
    );
    assert_eq!(names(&imports), vec![root.file_name().unwrap().to_string_lossy().into_owned()]);
    // Both games are there, current and complete, with their receipts.
    let ver = checkout_content_version().unwrap();
    assert!(prepared_content_current(read_prepare_state(Some(root)).as_ref(), &ver));
    let tree = family_dir(root, GameFamily::Swbf2);
    let swbf2 = swbf2_tree::swbf2_tools(Some(&tools)).unwrap();
    assert_eq!(swbf2_tree::inspect(&tree, &swbf2, None).unwrap(), Swbf2Record::Complete);
    assert!(root.join(RECEIPT_NAME).is_file());
    assert!(tree.join(RECEIPT_NAME).is_file());
    assert_eq!(fs::read(tree.join("maps/zm2/shared.bin")).unwrap(), vec![3u8; 90_000]);
    #[cfg(unix)]
    {
        assert!(same_inode(&tree.join("maps/zm1/shared.bin"), &tree.join("maps/zm2/shared.bin")));
        assert!(same_inode(&root.join("audio/zz1/bank.bin"), &root.join("audio/zz2/bank.bin")));
    }
    // Every file of both games came back byte for byte.
    let mut before = snapshot(&content);
    before.retain(|k, _| !k.ends_with(swbf2_tree::LOCK_FILE));
    let mut after = snapshot(root);
    after.retain(|k, _| !k.ends_with(RECEIPT_NAME));
    assert_eq!(before, after);
}

/// Enhanced sound whose battles share each stream, and a library made before with a link of it for
/// each battle: a pack brings back either as it was, links and all, and each battle its stream.
#[test]
fn enhanced_streams_come_back_whether_the_battles_share_them_or_have_links() {
    use bfe_content::enhanced::EnhancedSound;
    let key = |path: &Path| crate::archive::hardlink_key(path, &fs::metadata(path).unwrap());
    let file = "streams/era_vo/0xa1.opus";
    for linked in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let tools = tools_dir(&tmp.path().join("tools"), 8);
        let root = tmp.path().join("content");
        both_games(&root);
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let enhanced = family_dir(&root, family).join("audio/enhanced");
            fs::create_dir_all(enhanced.join("streams/era_vo")).unwrap();
            fs::write(enhanced.join(file), family.as_str().repeat(9000)).unwrap();
            for battle in ["zz1", "zz2"] {
                fs::create_dir_all(enhanced.join(battle).join("streams/era_vo")).unwrap();
                fs::write(enhanced.join(battle).join("manifest.json"), json!({"streams": {"era_vo": {"0xa1": {"files": {"1ch": file}}}}}).to_string()).unwrap();
                if linked {
                    fs::hard_link(enhanced.join(file), enhanced.join(battle).join(file)).unwrap();
                }
            }
        }
        let pack = tmp.path().join("both.bfepack");
        let notes = [GameFamily::Swbf1, GameFamily::Swbf2].map(|family| family_dir(&root, family).join(crate::sound_health::SOUND_NOTE));
        notes.iter().for_each(|note| fs::write(note, "{}").unwrap());
        export_pack_with_progress(&root, &GameFamily::ALL, &pack, Some(&tools), nothing).unwrap();
        notes.iter().for_each(|note| fs::remove_file(note).unwrap()); // The copy is without it.
        let dest = import_pack_with_progress(&pack, &tmp.path().join("imports"), None, Some(&tools), nothing).unwrap().content_dir;
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let (before, after) = (family_dir(&root, family).join("audio/enhanced"), family_dir(&dest, family).join("audio/enhanced"));
            assert_eq!(snapshot(&after), snapshot(&before), "{family:?}, linked {linked}");
            for battle in ["zz1", "zz2"] {
                let played = EnhancedSound::at(&family_dir(&dest, family)).stream(battle, file).unwrap();
                assert_eq!(played, if linked { after.join(battle).join(file) } else { after.join(file) });
                assert_eq!(fs::read_to_string(&played).unwrap(), family.as_str().repeat(9000));
                assert_eq!(key(&played).is_some(), linked);
                assert_eq!(key(&played), key(&after.join(file)), "one file on the disk");
            }
        }
    }
}

#[test]
fn released_importers_decline_a_pack_of_both_games_and_write_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let pack = tmp.path().join("both.bfepack");
    export_pack_with_progress(&content, &GameFamily::ALL, &pack, Some(&tools), nothing).unwrap();
    // The released 2004 reader and both one-game readers of this build say no before writing.
    assert!(inspect_archive(&pack).is_err());
    let dest = tmp.path().join("released");
    let error = import_content(&pack, &dest).unwrap_err();
    assert!(error.contains("Not prepared game content") || error.contains("Unsupported"), "{error}");
    assert!(import_content_for(&pack, GameFamily::Swbf2, &dest, Some(&tools)).is_err());
    assert!(names(&dest).iter().all(|n| !n.starts_with("content-")), "{:?}", names(&dest));
}

#[test]
fn one_game_exports_stay_the_released_archive_and_released_archives_import() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let classic = tmp.path().join("classic.bfepack");
    let summary =
        export_pack_with_progress(&content, &[GameFamily::Swbf1], &classic, Some(&tools), nothing)
            .unwrap();
    assert_eq!(summary.games, vec![GameFamily::Swbf1]);
    // The released reader takes it, and so does the pack reader.
    assert_eq!(inspect_archive(&classic).unwrap().maps, vec!["qq7", "qq8"]);
    assert!(!inspect_pack(&classic).unwrap().several);
    // A 2005 archive as preview 393 writes it imports through the pack reader too.
    let released_2005 = tmp.path().join("bf2.bfecontent");
    export_content_for(&content, GameFamily::Swbf2, &released_2005, Some(&tools)).unwrap();
    for archive in [&classic, &released_2005] {
        let imported =
            import_pack_with_progress(archive, &tmp.path().join("in"), None, Some(&tools), nothing)
                .unwrap();
        assert_eq!(imported.games.len(), 1);
    }
}

#[test]
fn importing_one_game_keeps_the_other_and_leaves_the_content_in_use_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    // The other computer: the 2005 game only.
    let other = tmp.path().join("other");
    make_swbf2(&other, 8);
    let pack = tmp.path().join("bf2.bfepack");
    export_pack_with_progress(&other, &[GameFamily::Swbf2], &pack, Some(&tools), nothing).unwrap();
    // This computer: both games prepared already.
    let current = tmp.path().join("current");
    both_games(&current);
    fs::write(current.join(RECEIPT_NAME), "{\"source\":null}").unwrap();
    let before = snapshot(&current);
    let mut kept_rows = Vec::new();
    let imported = import_pack_with_progress(
        &pack,
        &tmp.path().join("imports"),
        Some(&current),
        Some(&tools),
        |report| {
            kept_rows.extend(report.games.iter().filter(|g| g.kept).cloned());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(imported.kept, vec![GameFamily::Swbf1]);
    // Keeping by hard links costs a block per name on the bar, not the files' bytes.
    let files = list_content_files(&current).unwrap().len();
    let last = kept_rows.last().unwrap();
    assert_eq!(last.total, (files * 4096) as u64);
    assert_eq!(last.done, last.total);
    let root = &imported.content_dir;
    let ver = checkout_content_version().unwrap();
    assert!(prepared_content_current(read_prepare_state(Some(root)).as_ref(), &ver));
    assert_eq!(fs::read(root.join(RECEIPT_NAME)).unwrap(), b"{\"source\":null}");
    assert_eq!(fs::read(root.join("maps/qq8/map.json")).unwrap(), b"{\"id\":\"qq8\"}\n");
    #[cfg(unix)]
    assert!(same_inode(&root.join("maps/qq7/map.json"), &current.join("maps/qq7/map.json")));
    // The content in use is exactly as it was.
    assert_eq!(snapshot(&current), before);
}

#[test]
fn a_pack_holding_a_game_this_build_cannot_play_is_refused_plainly() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let pack = tmp.path().join("both.bfepack");
    export_pack_with_progress(&content, &GameFamily::ALL, &pack, Some(&tools), nothing).unwrap();
    let options = ImportOptions { playable: |f| f == GameFamily::Swbf1, links: None };
    let dest = tmp.path().join("imports");
    let error =
        import_pack_with(&pack, &dest, None, Some(&tools), options, nothing).unwrap_err();
    assert!(error.contains("Battlefront II (2005)") && error.contains("cannot play"), "{error}");
    assert!(names(&dest).is_empty());
}

#[test]
fn cancel_and_damage_leave_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let pack = tmp.path().join("both.bfepack");
    export_pack_with_progress(&content, &GameFamily::ALL, &pack, Some(&tools), nothing).unwrap();
    let dest = tmp.path().join("imports");
    let error = import_pack_with_progress(&pack, &dest, None, Some(&tools), |report| {
        if report.game == GameFamily::Swbf2 && report.done > 0 {
            Err("stopped".to_string())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert_eq!(error, "stopped");
    assert!(names(&dest).is_empty(), "{:?}", names(&dest));

    // One byte of the 2005 shared file changed in the pack: its checksum fails.
    let mut bytes = fs::read(&pack).unwrap();
    let at = bytes.windows(4).rposition(|w| w == [3, 3, 3, 3]).unwrap();
    bytes[at] = 4;
    let damaged = tmp.path().join("damaged.bfepack");
    fs::write(&damaged, &bytes).unwrap();
    let error = import_pack_with_progress(&damaged, &dest, None, Some(&tools), nothing).unwrap_err();
    assert!(error.contains("Checksum mismatch"), "{error}");
    assert!(names(&dest).is_empty(), "{:?}", names(&dest));
}

#[test]
fn an_interrupted_import_is_cleaned_up_by_the_next_one_but_a_running_one_is_not() {
    // The last step needs the running import's lock free the moment it is dropped, and a program
    // that another test starts meanwhile holds that lock until it runs: this test runs alone.
    if !crate::test_programs::alone(
        "pack::tests::an_interrupted_import_is_cleaned_up_by_the_next_one_but_a_running_one_is_not",
    ) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    make_swbf1(&content, &["qq7"]);
    let pack = tmp.path().join("classic.bfepack");
    export_pack_with_progress(&content, &[GameFamily::Swbf1], &pack, Some(&tools), nothing)
        .unwrap();
    let dest = tmp.path().join("imports");
    // A released build's leftover (no lock file), one of this build's (an unlocked lock
    // file), and a running import's (its lock held).
    for id in ["0123456789abcdef", "1111111111111111", "2222222222222222"] {
        fs::create_dir_all(dest.join(format!(".import-{id}/maps/zz"))).unwrap();
        fs::write(dest.join(format!(".import-{id}/maps/zz/map.json")), "{}").unwrap();
    }
    fs::write(dest.join(".import-1111111111111111.lock"), "").unwrap();
    let running = File::create(dest.join(".import-2222222222222222.lock")).unwrap();
    running.try_lock().unwrap();
    let imported = import_pack_with_progress(&pack, &dest, None, Some(&tools), nothing).unwrap();
    let left = names(&dest);
    assert_eq!(
        left,
        vec![
            ".import-2222222222222222".to_string(),
            ".import-2222222222222222.lock".to_string(),
            imported.content_dir.file_name().unwrap().to_string_lossy().into_owned(),
        ]
    );
    drop(running);
    assert_eq!(clean_interrupted_imports(&dest), 1);
}

#[test]
fn copies_stand_in_for_links_where_the_drive_has_none_and_the_space_message_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let content = tmp.path().join("content");
    both_games(&content);
    let pack = tmp.path().join("both.bfepack");
    export_pack_with_progress(&content, &GameFamily::ALL, &pack, Some(&tools), nothing).unwrap();
    let options = ImportOptions { links: Some(false), ..Default::default() };
    let imported =
        import_pack_with(&pack, &tmp.path().join("in"), None, Some(&tools), options, nothing)
            .unwrap();
    let tree = family_dir(&imported.content_dir, GameFamily::Swbf2);
    assert_eq!(fs::read(tree.join("maps/zm2/shared.bin")).unwrap(), vec![3u8; 90_000]);
    #[cfg(unix)]
    assert!(!same_inode(&tree.join("maps/zm1/shared.bin"), &tree.join("maps/zm2/shared.bin")));

    let mut file = File::open(&pack).unwrap();
    let (_, sections) = read_pack(&mut file).unwrap();
    let message = check_space(tmp.path(), 1 << 60, false, &sections).unwrap_err();
    assert!(message.contains("cannot share one file between folders"), "{message}");
    let message = check_space(tmp.path(), 1 << 60, true, &sections).unwrap_err();
    assert!(!message.contains("cannot share"), "{message}");
}

/// Windows' old path limit is 260 characters; a user folder with a long name plus the 2005
/// tree's deepest paths (about 130 characters) can pass it. Shared files must still become
/// hard links there, and the game kept from the content in use too.
#[test]
fn a_destination_deeper_than_the_old_windows_path_limit_still_gets_its_links() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let current = tmp.path().join("current");
    both_games(&current);
    let other = tmp.path().join("other");
    make_swbf2(&other, 8);
    let pack = tmp.path().join("bf2.bfepack");
    export_pack_with_progress(&other, &[GameFamily::Swbf2], &pack, Some(&tools), nothing).unwrap();
    let mut deep = tmp.path().to_path_buf();
    for i in 0..12 {
        deep.push(format!("a-folder-name-quite-long-{i:02}"));
    }
    assert!(deep.as_os_str().len() > 320);
    let imported =
        import_pack_with_progress(&pack, &deep, Some(&current), Some(&tools), nothing).unwrap();
    assert_eq!(imported.kept, vec![GameFamily::Swbf1]);
    let root = &imported.content_dir;
    let tree = family_dir(root, GameFamily::Swbf2);
    let key = |path: &Path| crate::archive::hardlink_key(path, &fs::metadata(path).unwrap());
    let (one, two) = (tree.join("maps/zm1/shared.bin"), tree.join("maps/zm2/shared.bin"));
    assert!(one.as_os_str().len() > 380, "{}", one.display());
    assert!(key(&one).is_some(), "not a hard link: {}", one.display());
    assert_eq!(key(&one), key(&two));
    // The kept 2004 game's names are links to the files in use.
    let kept = root.join("audio/zz2/bank.bin");
    assert!(key(&kept).is_some());
    assert_eq!(key(&kept), key(&current.join("audio/zz2/bank.bin")));
    assert_eq!(fs::read(&two).unwrap(), vec![3u8; 90_000]);
}

#[test]
fn a_2005_pack_from_other_tools_is_refused_before_anything_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let old_tools = tools_dir(&tmp.path().join("old-tools"), 8);
    let new_tools = tools_dir(&tmp.path().join("new-tools"), 9);
    let content = tmp.path().join("content");
    make_swbf2(&content, 8);
    let pack = tmp.path().join("bf2.bfepack");
    export_pack_with_progress(&content, &[GameFamily::Swbf2], &pack, Some(&old_tools), nothing)
        .unwrap();
    let dest = tmp.path().join("imports");
    let error = import_pack_with_progress(&pack, &dest, None, Some(&new_tools), nothing).unwrap_err();
    assert!(error.contains("another generation"), "{error}");
    assert!(names(&dest).is_empty(), "{:?}", names(&dest));
}

// ---------------------------------------------------------------------------
// Hostile archives, written entry by entry.
// ---------------------------------------------------------------------------

fn write_zip(path: &Path, entries: &[(&str, Vec<u8>)]) {
    let mut writer = ZipStoreWriter::create(path).unwrap();
    for (name, bytes) in entries {
        writer.add_bytes(name, bytes, 0o100644).unwrap();
    }
    writer.finish().unwrap();
}

fn record(path: &str, bytes: &[u8]) -> Value {
    json!({"path": path, "size": bytes.len(), "sha256": sha(bytes)})
}

/// A one-game 2004 manifest of `files` plus `extra` records.
fn classic_manifest(files: &[(&str, &[u8])], extra: Vec<Value>) -> Vec<u8> {
    let mut records: Vec<Value> = files.iter().map(|(p, b)| record(p, b)).collect();
    records.extend(extra);
    serde_json::to_vec(&json!({"format": ARCHIVE_FORMAT, "version": 1, "files": records})).unwrap()
}

const MAP: &[u8] = b"{\"id\":\"qq7\"}";
const COMMON: &[u8] = b"{}";

/// A pack of the 2004 game alone in version 2's layout, its index from `games`.
fn pack_of(games: Value, inner: &[(&str, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    let index = json!({"format": PACK_FORMAT, "version": 2, "games": games});
    let mut out = vec![(MANIFEST_NAME.to_string(), serde_json::to_vec(&index).unwrap())];
    out.extend(inner.iter().map(|(n, b)| (n.to_string(), b.clone())));
    out
}

fn refused(tmp: &Path, name: &str, entries: Vec<(String, Vec<u8>)>) -> String {
    let path = tmp.join(name);
    let borrowed: Vec<(&str, Vec<u8>)> =
        entries.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    write_zip(&path, &borrowed);
    let dest = tmp.join(format!("dest-{name}"));
    let error = import_pack_with_progress(&path, &dest, None, None, nothing).unwrap_err();
    assert!(names(&dest).iter().all(|n| !n.starts_with("content-")), "{name}");
    error
}

fn good_game() -> (Value, Vec<(&'static str, Vec<u8>)>) {
    let manifest = classic_manifest(&[("common/common.json", COMMON), ("maps/qq7/map.json", MAP)], vec![]);
    let game = json!([{"family": "swbf1", "files": 2, "bytes": COMMON.len() + MAP.len(),
                       "stored": COMMON.len() + MAP.len()}]);
    let inner = vec![
        ("swbf1/bfe-content-manifest.json", manifest),
        ("swbf1/common/common.json", COMMON.to_vec()),
        ("swbf1/maps/qq7/map.json", MAP.to_vec()),
    ];
    (game, inner)
}

#[test]
fn a_hand_written_pack_of_one_game_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let (game, inner) = good_game();
    let path = tmp.path().join("good.bfepack");
    let entries = pack_of(game, &inner);
    let borrowed: Vec<(&str, Vec<u8>)> = entries.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    write_zip(&path, &borrowed);
    let imported =
        import_pack_with_progress(&path, &tmp.path().join("in"), None, None, nothing).unwrap();
    assert_eq!(fs::read(imported.content_dir.join("maps/qq7/map.json")).unwrap(), MAP);
}

#[test]
fn hostile_packs_are_refused_before_anything_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let (game, inner) = good_game();

    // A path that climbs out of the game's folder.
    let mut climbing = inner.clone();
    climbing.push(("swbf1/../evil.json", b"x".to_vec()));
    let error = refused(t, "climb", pack_of(game.clone(), &climbing));
    assert!(error.contains("Unsafe archive path"), "{error}");

    // A file outside every game's folder.
    let mut stray = inner.clone();
    stray.push(("elsewhere/x.json", b"x".to_vec()));
    assert_eq!(refused(t, "stray", pack_of(game.clone(), &stray)), MISMATCH);

    // The same game twice.
    let twice = json!([game[0].clone(), game[0].clone()]);
    assert_eq!(refused(t, "twice", pack_of(twice, &inner)), INVALID);

    // An index whose numbers are not the game's.
    let mut wrong = game.clone();
    wrong[0]["bytes"] = json!(1);
    assert_eq!(refused(t, "numbers", pack_of(wrong, &inner)), MISMATCH);

    // A newer layout, and a game this build does not know.
    let mut newer = pack_of(game.clone(), &inner);
    newer[0].1 = serde_json::to_vec(&json!({"format": PACK_FORMAT, "version": 3, "games": game})).unwrap();
    assert_eq!(refused(t, "newer", newer), NEWER);
    let mut unknown = game.clone();
    unknown[0]["family"] = json!("swbf3");
    let error = refused(t, "unknown", pack_of(unknown, &inner));
    assert!(error.contains("does not know (swbf3)"), "{error}");

    // Aliases that point at each other, or at themselves: no loop is followed.
    for (name, links) in [
        ("loop", vec![("maps/qq7/a.bin", "maps/qq7/b.bin"), ("maps/qq7/b.bin", "maps/qq7/a.bin")]),
        ("self", vec![("maps/qq7/a.bin", "maps/qq7/a.bin")]),
    ] {
        let extra = links
            .iter()
            .map(|(path, to)| json!({"path": path, "size": 1, "linkTo": to, "hardlink": true, "sha256": sha(b"x")}))
            .collect();
        let manifest = classic_manifest(&[("common/common.json", COMMON), ("maps/qq7/map.json", MAP)], extra);
        let mut looped = inner.clone();
        looped[0].1 = manifest;
        let mut index = game.clone();
        index[0]["files"] = json!(2 + links.len());
        index[0]["bytes"] = json!(COMMON.len() + MAP.len() + links.len());
        let error = refused(t, name, pack_of(index, &looped));
        assert!(error.contains("Invalid content alias"), "{name}: {error}");
    }
}

/// The note that says whose the record of verified sound is (`sound_health`) names one of the computer
/// it was written on: an archive that brings one is refused, as a stored file, as an alias or as what
/// an alias is of, in any spelling a file system takes for it.
#[test]
fn an_archive_cannot_bring_a_note_of_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let tools = tools_dir(&tmp.path().join("tools"), 8);
    let places = ["audio/enhanced/.sound-record.json", "Audio/ENHANCED/.Sound-Record.JSON", "audio/enhanced/.sound-record.json/x"];
    for (family, format) in [(GameFamily::Swbf1, ARCHIVE_FORMAT), (GameFamily::Swbf2, crate::archive::ARCHIVE_FORMAT_SWBF2)] {
        for (number, note) in places.into_iter().enumerate() {
            let alias = |path: &str, to: &str| json!({"path": path, "size": MAP.len(), "linkTo": to, "hardlink": true, "sha256": sha(MAP)});
            let plain = "maps/qq7/map.json";
            for (kind, stored, extra) in [
                ("stored", vec![plain, note], vec![]),
                ("alias", vec![plain], vec![alias(note, plain)]),
                ("target", vec![plain, note], vec![alias("maps/qq7/other.json", note)]),
                ("unlisted", vec![plain], vec![]),
            ] {
                let name = format!("{}-{number}-{kind}", family.as_str());
                let mut files: Vec<(&str, &[u8])> = vec![("common/common.json", COMMON)];
                files.extend(stored.iter().map(|path| (*path, MAP)));
                let mut manifest: Value = serde_json::from_slice(&classic_manifest(&files, extra.clone())).unwrap();
                manifest["format"] = json!(format);
                if kind == "unlisted" {
                    files.push((note, MAP));
                }
                let manifest = serde_json::to_vec(&manifest).unwrap();
                let bytes: usize = files.iter().map(|(_, bytes)| bytes.len()).sum();
                let games = json!([{"family": family.as_str(), "files": files.len() + extra.len(),
                                    "bytes": bytes + extra.len() * MAP.len(), "stored": bytes}]);
                // Alone, as one game's archive, and in a pack.
                let mut alone = vec![(MANIFEST_NAME.to_string(), manifest)];
                alone.extend(files.iter().map(|(path, bytes)| (path.to_string(), bytes.to_vec())));
                let inner: Vec<(String, Vec<u8>)> = alone.iter().map(|(path, bytes)| (format!("{}/{path}", family.as_str()), bytes.clone())).collect();
                let inner: Vec<(&str, Vec<u8>)> = inner.iter().map(|(path, bytes)| (path.as_str(), bytes.clone())).collect();
                let error = refused(tmp.path(), &name, pack_of(games, &inner));
                assert!(error.contains("Not prepared game content"), "{name} in a pack: {error}");
                let path = tmp.path().join(format!("{name}.alone"));
                write_zip(&path, &alone.iter().map(|(path, bytes)| (path.as_str(), bytes.clone())).collect::<Vec<_>>());
                let dest = tmp.path().join(format!("{name}-dest"));
                let error = import_content_for(&path, family, &dest, Some(&tools)).unwrap_err();
                assert!(error.contains("Not prepared game content"), "{name}: {error}");
                assert!(names(&dest).is_empty(), "{name}: nothing is written");
            }
        }
    }
}

#[test]
fn an_entry_claiming_an_absurd_size_is_refused_before_anything_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let (game, inner) = good_game();
    let path = tmp.path().join("huge.bfepack");
    let entries = pack_of(game, &inner);
    let borrowed: Vec<(&str, Vec<u8>)> = entries.iter().map(|(n, b)| (n.as_str(), b.clone())).collect();
    write_zip(&path, &borrowed);
    // The central directory says the map file is nearly 4 GiB long.
    let mut bytes = fs::read(&path).unwrap();
    let name = b"swbf1/maps/qq7/map.json";
    let at = bytes.windows(name.len()).rposition(|w| w == name).unwrap() - 46;
    assert_eq!(&bytes[at..at + 4], &[0x50, 0x4b, 0x01, 0x02]);
    bytes[at + 20..at + 28].copy_from_slice(&[0xf0, 0xff, 0xff, 0xfe, 0xf0, 0xff, 0xff, 0xfe]);
    fs::write(&path, &bytes).unwrap();
    let dest = tmp.path().join("dest");
    let error = import_pack_with_progress(&path, &dest, None, None, nothing).unwrap_err();
    assert!(error.contains("out of bounds"), "{error}");
    assert!(names(&dest).is_empty());
}
