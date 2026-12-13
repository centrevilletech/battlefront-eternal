//! Some prepared libraries have two spellings for one texture in the
//! manifest, but were written to a case-insensitive volume. Resolve only
//! missing texture leaves and leave the manifest and its asset IDs alone.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

// A second spelling is ambiguous, regardless of directory enumeration order.
type Names = BTreeMap<String, Option<String>>;

#[derive(Default)]
pub(super) struct Index(Mutex<BTreeMap<PathBuf, Names>>);

impl Index {
    pub(super) fn find(&self, root: &Path, path: &Path) -> Result<Option<PathBuf>, String> {
        let Some(folder) = path.parent().filter(|dir| dir.ends_with("textures")) else {
            return Ok(None);
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Ok(None);
        };
        let key = name.to_ascii_lowercase();
        if !matches!(key.rsplit_once('.'), Some((_, "png" | "webp" | "ktx2"))) {
            return Ok(None);
        }
        let Ok(directory) = folder.canonicalize() else {
            return Ok(None);
        };
        if !directory.starts_with(root) {
            return Err("texture directory escapes its content root".into());
        }
        let mut index = self
            .0
            .lock()
            .map_err(|_| "texture name index unavailable")?;
        // One scan per affected folder, even if hundreds of requests need it.
        let names = match index.entry(directory) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let names = read_names(entry.key()).map_err(|e| format!("texture names: {e}"))?;
                entry.insert(names)
            }
        };
        let matched = match names.get(&key) {
            None => return Ok(None),
            Some(None) => return Err(format!("ambiguous texture spelling: {name}")),
            Some(Some(actual)) => folder.join(actual),
        };
        drop(index);
        let resolved = matched
            .canonicalize()
            .map_err(|e| format!("texture {name}: {e}"))?;
        if !resolved.starts_with(root) {
            return Err("texture path escapes its content root".into());
        }
        Ok(Some(matched))
    }
}

fn read_names(folder: &Path) -> std::io::Result<Names> {
    let mut names = Names::new();
    for entry in fs::read_dir(folder)? {
        if let Ok(name) = entry?.file_name().into_string() {
            names
                .entry(name.to_ascii_lowercase())
                .and_modify(|v| *v = None)
                .or_insert(Some(name));
        }
    }
    Ok(names)
}
