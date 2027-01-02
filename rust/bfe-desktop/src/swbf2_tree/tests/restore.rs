//! A record left unfinished at the shared step with every file of the library there
//! (`restore_shared_step`): completed again, and only then.

use super::*;

/// The record a preview 417 start left when its second run of the shared step stopped: the step
/// no longer done, its last finished run's list kept aside, every file still in the library.
fn left_unfinished_at_the_shared_step(fields: &mut serde_json::Map<String, Value>) {
    let common = fields["outputs"].as_object_mut().unwrap().remove("common").unwrap();
    let shared = fields["outputs"]["*"].clone();
    fields.insert("previousOutputs".into(), json!({"common": common, "*": shared}));
    fields.insert("done".into(), json!(["map:zz1", "side:qa", SOUND_STEP]));
    fields.insert("complete".into(), json!(false));
    fields.insert("failed".into(), json!(["common"]));
    fields.insert("failures".into(), json!([{"id": "common", "label": "Shared animations, loading screens and HUD",
        "error": "The loading screen or the battle interface: output path escapes the family root: common/shell/load/zz1/00/zz_1.png"}]));
}

#[test]
fn a_record_left_unfinished_at_the_shared_step_with_every_file_there_is_complete_again() {
    let s = Scratch::new("restore");
    let game = install(&s.join("game"));
    let mut worker = python().as_deref().map(ToolsWorker::new);
    for (case, failed) in [("failed", true), ("stopped", false)] {
        let root = s.join(case);
        let dir = swbf2_dir(&root);
        tree(&dir, &game, |fields| {
            left_unfinished_at_the_shared_step(fields);
            if !failed {
                // The window was closed during the run: nothing is recorded as failed.
                fields.insert("failed".into(), json!([]));
                fields.insert("failures".into(), json!([]));
            }
        });
        // The suns the menu added, which sent the library back into preparation.
        put(&dir, "common/sky/suns.json", br#"{"maps":{}}"#);
        assert_eq!(found(&dir, &game), Swbf2Record::Resumable, "{case}: as preview 417 left it");
        let files = snapshot(&dir);
        assert_eq!(restore_shared_step(&root, &tools()), Ok(true), "{case}");
        assert_eq!(found(&dir, &game), Swbf2Record::Complete, "{case}: restored");
        let record: Value = serde_json::from_slice(&fs::read(dir.join(SWBF2_PREPARE_STATE_FILE)).unwrap()).unwrap();
        assert_eq!(record["complete"], json!(true));
        assert_eq!(record["failed"], json!([]));
        assert_eq!(record["failures"], json!([]));
        assert_eq!(record["done"], json!([SOUND_STEP, "common", "map:zz1", "side:qa"]));
        assert_eq!(record["outputs"], inventory(), "{case}: the list its last finished run left");
        assert!(record.get("previousOutputs").is_none(), "{case}");
        assert_eq!(record["toolsOwnCache"], json!({"kept": true}), "{case}: what the client does not know stays");
        // Nothing but the record changed, and there is nothing left to do a second time.
        let mut after = snapshot(&dir);
        let mut before = files;
        for name in [SWBF2_PREPARE_STATE_FILE, LOCK_FILE] {
            before.remove(name);
            after.remove(name);
        }
        assert_eq!(before, after, "{case}: no file of the library was touched");
        assert_eq!(restore_shared_step(&root, &tools()), Ok(false), "{case}: once");
        if let Some(worker) = worker.as_mut() {
            assert_eq!(worker.steps_would_redo(&dir), Vec::<String>::new(), "{case}: the tools agree");
        }
    }
}

// A library preview 417 left unfinished at the shared step, of the generation before the tools' (the player skipped
// the preview that healed it): healed the same way, it plays as the older generation it is, and the update to the
// tools' generation comes after (no copy of the game is needed to play it meanwhile).
#[test]
fn an_older_generation_left_unfinished_at_the_shared_step_is_healed_and_plays() {
    let s = Scratch::new("restore-older");
    let game = install(&s.join("game"));
    let install = identify_install(&game).unwrap();
    let newer = Swbf2Tools { generation: OLDEST_PLAYABLE_GENERATION + 1, ..tools() };
    let root = s.join("older");
    let dir = swbf2_dir(&root);
    tree(&dir, &game, |fields| {
        left_unfinished_at_the_shared_step(fields);
        fields.insert("swbf2Version".into(), json!(OLDEST_PLAYABLE_GENERATION));
    });
    put(&dir, "common/sky/suns.json", br#"{"maps":{}}"#);
    let found = || inspect(&dir, &newer, Some(&install)).unwrap();
    assert_eq!(found(), Swbf2Record::Resumable, "as preview 417 left it");
    assert_eq!(restore_shared_step(&root, &newer), Ok(true));
    assert_eq!(found(), Swbf2Record::Upgradable, "healed: it plays, and its update follows");
    let record: Value = serde_json::from_slice(&fs::read(dir.join(SWBF2_PREPARE_STATE_FILE)).unwrap()).unwrap();
    assert_eq!((record["complete"].clone(), record["swbf2Version"].clone()), (json!(true), json!(OLDEST_PLAYABLE_GENERATION)));
    assert_eq!(restore_shared_step(&root, &newer), Ok(false), "once");
}

// An update to the generation that makes the weapon pictures again, stopped before the shared step: the pictures there
// are the old ones, so the tools finish it.
#[test]
fn an_update_stopped_before_its_new_weapon_pictures_is_left_to_the_tools() {
    let s = Scratch::new("restore-pictures");
    let game = install(&s.join("game"));
    for (generation, restored) in [(23, true), (24, false)] {
        let root = s.join(&generation.to_string());
        tree(&swbf2_dir(&root), &game, |fields| {
            left_unfinished_at_the_shared_step(fields);
            fields.insert("swbf2Version".into(), json!(generation));
        });
        assert_eq!(restore_shared_step(&root, &Swbf2Tools { generation, ..tools() }), Ok(restored), "{generation}");
    }
}

#[test]
fn a_record_is_restored_only_when_the_shared_step_alone_is_unfinished_and_whole() {
    let s = Scratch::new("restore-not");
    let game = install(&s.join("game"));
    type Case<'a> = (&'a str, &'a dyn Fn(&mut serde_json::Map<String, Value>), &'a dyn Fn(&Path));
    let nothing: &dyn Fn(&Path) = &|_| {};
    let as_left: &dyn Fn(&mut serde_json::Map<String, Value>) = &|_| {};
    let cases: [Case; 9] = [
        ("a generation this build does not play", &|fields| { fields.insert("swbf2Version".into(), json!(1)); }, nothing),
        ("a file of the step is gone", as_left, &|dir| fs::remove_file(dir.join("common/hud/presentation.json")).unwrap()),
        ("a file of the step changed its size", as_left, &|dir| put(dir, "common/anim_banks.json", b"{\"banks\":[1]}")),
        ("a first person file changed its bytes", as_left, &|dir| put(dir, "firstperson/anims.bin", &[5, 6, 7, 9])),
        ("a file nobody listed is in the shared folder", as_left, &|dir| put(dir, "common/stray.json", b"{}")),
        ("another step is unfinished too", &|fields| { fields.insert("done".into(), json!(["map:zz1", SOUND_STEP])); }, nothing),
        ("another step failed too", &|fields| { fields.insert("failed".into(), json!(["common", "side:qa"])); }, nothing),
        ("the step never finished before", &|fields| { fields.remove("previousOutputs"); }, nothing),
        ("a newer run already listed the step", &|fields| {
            let rows = fields["previousOutputs"]["common"].clone();
            fields["outputs"].as_object_mut().unwrap().insert("common".into(), rows);
        }, nothing),
    ];
    for (number, (what, edit, change)) in cases.iter().enumerate() {
        let root = s.join(&format!("tree-{number}"));
        let dir = swbf2_dir(&root);
        tree(&dir, &game, |fields| {
            left_unfinished_at_the_shared_step(fields);
            edit(fields);
        });
        change(&dir);
        let before = snapshot(&dir);
        assert_eq!(restore_shared_step(&root, &tools()), Ok(false), "{what}");
        let mut after = snapshot(&dir);
        after.remove(LOCK_FILE);
        assert_eq!(before, after, "{what}: left exactly as it was");
        assert_ne!(found(&dir, &game), Swbf2Record::Complete, "{what}");
    }
    // A complete tree, an empty folder and a folder that is not there: nothing to do.
    let whole = s.join("whole");
    tree(&swbf2_dir(&whole), &game, same);
    assert_eq!(restore_shared_step(&whole, &tools()), Ok(false));
    fs::create_dir_all(s.join("empty")).unwrap();
    assert_eq!(restore_shared_step(&s.join("empty"), &tools()), Ok(false));
    assert_eq!(restore_shared_step(&s.join("absent"), &tools()), Ok(false));
}
