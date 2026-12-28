//! A 2005 record that says its shared step is unfinished while every file of the library is
//! there, completed again without a preparation.

use super::{
    classify, confirm_lock, importable, io_failure, locate_with, lock_existing, lock_new, read_object, strings, write_origin, Checked, Ops,
    Origin, Problem, StartError, Swbf2Tools, RECORD_TEMP,
};
use bfe_content::layout::SWBF2_PREPARE_STATE_FILE;
use serde_json::Value;
use std::path::Path;

/// The step every map and army shares: its animations, the loading screens and the HUD.
const SHARED_STEP: &str = "common";
/// The generation that makes the shared step's weapon pictures again, and what its HUD then says of them.
const WEAPON_PICTURES: (u32, f64) = (24, 4.0);

/// Completes again the record of the 2005 tree in `content_root` when its shared step alone
/// is unfinished and every file that step's last finished run listed is still there. Returns
/// whether the record was rewritten. Any other tree is left exactly as it is, for the tools.
///
/// Preview 417's menu wrote the list of suns into libraries prepared before it, outside
/// their records. From the next start the tools took the shared step for changed and ran it
/// again, and when that run stopped (on Windows it often did, at the loading pictures) the
/// record said the step had failed, the preparing screen came back and the game no longer
/// opened. Nothing of the library was missing: a step's files are replaced only by a run
/// that ends well, and the record keeps the list of what the last such run installed
/// (`previousOutputs`) until the next one does.
///
/// Here that list becomes the step's list again, the step is finished and nothing has
/// failed: the record its last finished run left. It is written only if the tree then reads
/// as [`Complete`](super::Swbf2Record::Complete), or for an older generation this build plays
/// [`Upgradable`](super::Swbf2Record::Upgradable), by the check every start uses (each listed
/// file there at its size and hash, nothing unlisted, the interface and first person files whole), and only
/// under the tree's lock, which a running preparation holds. Only one
/// later generation rebuilds the shared step, for its weapon pictures, so files that are whole
/// and have those are current.
pub fn restore_shared_step(content_root: &Path, tools: &Swbf2Tools) -> Result<bool, String> {
    restore_shared_step_with(&Ops::REAL, content_root, tools).map_err(|error| error.message().to_string())
}

pub(super) fn restore_shared_step_with(
    ops: &Ops,
    content_root: &Path,
    tools: &Swbf2Tools,
) -> Result<bool, StartError> {
    let tree = locate_with(ops, content_root)?;
    // Most trees are not this case: read first, lock only one that is.
    if restorable(ops, &tree.dir, tools)?.is_none() {
        return Ok(false);
    }
    let lock = match lock_existing(ops, &tree)? {
        Some(lock) => lock,
        None => lock_new(ops, &tree)?,
    };
    confirm_lock(ops, content_root, &tree, &lock)?;
    let Some(fields) = restorable(ops, &tree.dir, tools)? else {
        return Ok(false);
    };
    let bytes = serde_json::to_vec_pretty(&Value::Object(fields))
        .map_err(|error| StartError::Failed(format!("Could not write the record: {error}")))?;
    let path = tree.dir.join(SWBF2_PREPARE_STATE_FILE);
    let temp = tree.dir.join(RECORD_TEMP);
    ops.remove_file(&temp).map_err(io_failure("remove", &temp))?;
    ops.write_new(&temp, &bytes).map_err(io_failure("write", &temp))?;
    if let Err(error) = ops.rename(&temp, &path) {
        let _ = ops.remove_file(&temp);
        return Err(io_failure("replace", &path)(error).into());
    }
    drop(lock);
    Ok(true)
}

/// The record of `dir` with its shared step put back, when the tree is the case
/// [`restore_shared_step`] describes and reads complete with it.
fn restorable(ops: &Ops, dir: &Path, tools: &Swbf2Tools) -> Checked<Option<serde_json::Map<String, Value>>> {
    let (mut fields, generation) = match write_origin(ops, dir, Some(tools), None) {
        Ok(Origin::Dedicated { fields, generation }) => (fields, generation),
        Ok(_) | Err(Problem::Found(_)) => return Ok(None),
        Err(failure) => return Err(failure),
    };
    // A tree of an older generation this build plays is healed the same way: healed, it plays, and its own update
    // to this generation comes after.
    if !importable(generation, tools.generation) || fields.get("complete") != Some(&Value::Bool(false)) {
        return Ok(None);
    }
    let owned =
        |value: Option<&Value>| strings(value).map(|names| names.into_iter().map(str::to_owned).collect::<Vec<_>>());
    let (Some(plan), Some(mut done)) = (owned(fields.get("plan")), owned(fields.get("done"))) else {
        return Ok(None);
    };
    // An update stopped before this step: its record has the new generation, its pictures are still the old ones.
    let (since, pictures) = WEAPON_PICTURES;
    if generation >= since {
        let hud = read_object(ops, &dir.join("common/hud/presentation.json"))?;
        if hud.and_then(|hud| hud.get("equipmentArt")?.as_f64()).is_none_or(|made| made < pictures) {
            return Ok(None);
        }
    }
    // Every other planned step finished; nothing else failed and nothing was skipped.
    if !plan.iter().any(|step| step == SHARED_STEP)
        || done.iter().any(|step| step == SHARED_STEP)
        || !plan.iter().all(|step| step == SHARED_STEP || done.contains(step))
        || !owned(fields.get("failed")).is_some_and(|failed| failed.iter().all(|step| step == SHARED_STEP))
        || !owned(fields.get("skipped")).is_some_and(|skipped| skipped.is_empty())
    {
        return Ok(None);
    }
    // The list its last finished run installed, and no newer one in its place.
    let Some(installed) = fields
        .get("previousOutputs")
        .and_then(|previous| previous.get(SHARED_STEP))
        .filter(|rows| rows.as_array().is_some_and(|rows| !rows.is_empty()))
        .cloned()
    else {
        return Ok(None);
    };
    let Some(outputs) = fields.get_mut("outputs").and_then(Value::as_object_mut) else {
        return Ok(None);
    };
    if outputs.get(SHARED_STEP).is_some_and(|rows| rows.as_array().is_none_or(|rows| !rows.is_empty())) {
        return Ok(None);
    }
    outputs.insert(SHARED_STEP.to_owned(), installed);
    done.push(SHARED_STEP.to_owned());
    done.sort();
    fields.insert("done".into(), Value::from(done));
    fields.insert("complete".into(), Value::Bool(true));
    fields.insert("failed".into(), Value::Array(Vec::new()));
    fields.insert("failures".into(), Value::Array(Vec::new()));
    // A complete record keeps no list of an earlier run's files.
    fields.remove("previousOutputs");
    let origin = Origin::Dedicated { fields: fields.clone(), generation };
    Ok(classify(ops, dir, tools, None, origin)?.plays().then_some(fields))
}
