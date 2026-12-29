//! Move the install and update profiles before deleting anything. The renamed
//! folder is also the recovery record, even after its mod record has gone.

use super::{random_hex_suffix, validate_mod_id, ModContext, MOD_STATE_FILE};
use bfe_content::mods_overlay::{prune_overlay_cache, OVERLAY_CACHE_DIR};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

/// Only these exact old folders may be deleted. A new install can already
/// occupy the original name by the time the worker runs.
pub struct ModCleanup {
    root: PathBuf,
    folders: Vec<PathBuf>,
}

fn removal_id(name: &str) -> Option<&str> {
    let (id, suffix) = name.strip_prefix(".removing-")?.rsplit_once('-')?;
    validate_mod_id(id).ok()?;
    (id != "cache" && suffix.len() == 16 && suffix.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())).then_some(id)
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether `path` is a folder itself. A link is none, nor is a Windows junction
/// (`symlink_metadata` tells it from a folder kept by a cloud drive). Inside the
/// tree remove_dir_all unlinks links without traversing them.
fn real_folder(path: &Path) -> io::Result<bool> {
    Ok(metadata(path)?.is_some_and(|meta| meta.is_dir()))
}

/// The folders this process is deleting: startup and a quick return to Mods can
/// find the same one, and only that one is waited for.
static DELETING: (Mutex<BTreeSet<PathBuf>>, Condvar) = (Mutex::new(BTreeSet::new()), Condvar::new());

struct Deleting<'a>(&'a Path);

impl<'a> Deleting<'a> {
    fn wait(folder: &'a Path) -> Self {
        let (folders, freed) = &DELETING;
        let folders = folders.lock().unwrap_or_else(PoisonError::into_inner);
        let mut folders = freed.wait_while(folders, |f| f.contains(folder)).unwrap_or_else(PoisonError::into_inner);
        folders.insert(folder.to_path_buf());
        Self(folder)
    }
}

impl Drop for Deleting<'_> {
    fn drop(&mut self) {
        let (folders, freed) = &DELETING;
        folders.lock().unwrap_or_else(PoisonError::into_inner).remove(self.0);
        freed.notify_all();
    }
}

impl ModContext {
    /// Synchronous entry point for the server and cancelled installs.
    pub fn remove_mod(&self, id: &str) -> Result<(), String> {
        if let Some(cleanup) = self.detach_mod(id)? {
            cleanup.finish()?;
        }
        Ok(())
    }

    /// Commit removal, leaving the expensive disk work to the caller.
    pub fn detach_mod(&self, id: &str) -> Result<Option<ModCleanup>, String> {
        validate_mod_id(id)?;
        let target = self.mods_dir.join(id);
        let aside = self.mods_dir.join(format!(".removing-{id}-{}", random_hex_suffix()));
        let failure = |e| format!("Could not remove {id}. Close any files in use and try Remove again. ({e})");
        if metadata(&target).map_err(failure)?.is_none() {
            return self.pending_removals(Some(id));
        }
        if id == "cache" || !real_folder(&target).map_err(failure)? {
            return Err(format!("Cannot remove {id}: this is not a mod folder."));
        }
        crate::busy::rename(&target, &aside).map_err(failure)?;
        if let Err(error) = self.forget_removed(&BTreeSet::from([id.to_owned()])) {
            crate::busy::rename(&aside, &target)
                .map_err(|e| format!("{error} Could not put {id} back ({e}). Reopen Mods to finish removing it."))?;
            return Err(format!("{error} Kept {id}. Try Remove again."));
        }
        Ok(Some(ModCleanup { root: self.mods_dir.clone(), folders: vec![aside] }))
    }

    /// Run before listing or installing mods. A crash between rename and
    /// profile save leaves the id enabled. Never clear a reinstall's choices.
    pub fn interrupted_removals(&self) -> Result<Option<ModCleanup>, String> {
        self.pending_removals(None)
    }

    fn pending_removals(&self, only: Option<&str>) -> Result<Option<ModCleanup>, String> {
        let root = &self.mods_dir;
        let failure = |e| format!("Could not check removed mods: {e}. Reopen Mods to retry.");
        // The mods folder itself may be a link, to a larger drive for one.
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(failure(e)),
        };
        let mut folders = Vec::new();
        // A mod whose folder went some other way leaves only its choices to clear.
        let mut absent: BTreeSet<String> = only.map(str::to_owned).into_iter().collect();
        for entry in entries {
            let entry = entry.map_err(failure)?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(removal_id) else { continue };
            if only.is_some_and(|wanted| id != wanted) || !real_folder(&entry.path()).map_err(failure)? {
                continue;
            }
            if metadata(&root.join(id)).map_err(failure)?.is_none() {
                absent.insert(id.to_owned());
            }
            folders.push(entry.path());
        }
        if !absent.is_empty() {
            self.forget_removed(&absent)?;
        }
        Ok((!folders.is_empty()).then(|| ModCleanup { root: root.clone(), folders }))
    }

    fn forget_removed(&self, ids: &BTreeSet<String>) -> Result<(), String> {
        let mut state = self.load_state()?;
        if !self.mods_dir.join(MOD_STATE_FILE).try_exists().map_err(|e| e.to_string())? {
            return Ok(());
        }
        let mut other_choices = false;
        for profile in std::iter::once(&mut state.default).chain(state.profiles.values_mut()) {
            profile.enabled.retain(|id| !ids.contains(id));
            profile.options.retain(|id, _| !ids.contains(id));
            other_choices |= !profile.enabled.is_empty() || !profile.options.is_empty();
        }
        // A file lock can hide another mod from the installed scan. Its
        // choices still belong to the player even if no record can be read.
        if other_choices { self.write_state(&state) } else { self.save_state(&state) }
    }
}

impl ModCleanup {
    /// Wait out short Windows sharing violations off the drawing thread.
    pub fn finish(self) -> Result<(), String> {
        // Battles composed with the mod go first: a stop later still finds the old
        // folder and comes back here, and no battle composed meanwhile is lost.
        if real_folder(&self.root.join(OVERLAY_CACHE_DIR)).unwrap_or(false) {
            prune_overlay_cache(&self.root, std::time::SystemTime::now());
        }
        let mut result = Ok(());
        for folder in &self.folders {
            let _deleting = Deleting::wait(folder);
            let removed = real_folder(folder).and_then(|there| if there { crate::busy::remove_dir_all(folder) } else { Ok(()) });
            if let Err(e) = removed {
                result = Err(format!("Could not clear all removed files. Close files in use and reopen Mods to retry. ({e})"));
            }
        }
        result
    }
}
