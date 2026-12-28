//! Move the install and update profiles before deleting anything. The renamed
//! folder is also the recovery record, even after its mod record has gone.

use super::{random_hex_suffix, validate_mod_id, ModContext, MOD_STATE_FILE};
use bfe_content::mods_overlay::{prune_overlay_cache, OVERLAY_CACHE_DIR};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

// Reject Windows reparse points, including junctions. Inside the tree
// remove_dir_all unlinks links without traversing them.
fn real_folder(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            return false;
        }
    }
    meta.is_dir()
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
        let Some(root) = metadata(&self.mods_dir).map_err(failure)? else { return Ok(None) };
        if !real_folder(&root) {
            return Err("Cannot remove mods through a linked mods folder.".into());
        }
        let Some(folder) = metadata(&target).map_err(failure)? else { return self.pending_removals(Some(id)) };
        if id == "cache" || !real_folder(&folder) {
            return Err(format!("Cannot remove {id}: this is not a mod folder."));
        }
        crate::busy::rename(&target, &aside).map_err(failure)?;
        if let Err(error) = self.forget_removed(&BTreeSet::from([id.to_owned()])) {
            crate::busy::rename(&aside, &target).map_err(|e| format!("{error} Could not restore {id}: {e}. Reopen Mods to retry."))?;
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
        if !metadata(root).map_err(failure)?.as_ref().is_some_and(real_folder) {
            return Ok(None);
        }
        let mut folders = Vec::new();
        let mut absent = BTreeSet::new();
        for entry in fs::read_dir(root).map_err(failure)? {
            let entry = entry.map_err(failure)?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(removal_id) else { continue };
            if only.is_some_and(|wanted| id != wanted) || !metadata(&entry.path()).map_err(failure)?.as_ref().is_some_and(real_folder) {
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
        // Startup and a quick return to Mods can find the same interrupted job.
        static DELETING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = DELETING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut result = Ok(());
        for folder in self.folders {
            if !fs::symlink_metadata(&self.root).is_ok_and(|m| real_folder(&m)) {
                return Err("Cannot clean up removed mods. Check the mods folder and reopen Mods.".into());
            }
            let removed = metadata(&folder).and_then(|meta| {
                if meta.as_ref().is_some_and(real_folder) { crate::busy::remove_dir_all(&folder) } else { Ok(()) }
            });
            if let Err(e) = removed {
                result = Err(format!("Could not clear all removed files. Close files in use and reopen Mods to retry. ({e})"));
            }
        }
        if fs::symlink_metadata(self.root.join(OVERLAY_CACHE_DIR)).is_ok_and(|m| real_folder(&m)) {
            prune_overlay_cache(&self.root, std::time::SystemTime::now());
        }
        result
    }
}
