//! What the enabled mods changed in a battle's content root (docs/mods-internals.md).
//!
//! A content root that mods made (a composed overlay root under `mods/.overlay/`, or a mod's own
//! prepared root) carries [`CHANGES_FILE`]: the files a mod wrote into it, and for each such JSON
//! file that the library also has, which of its entries differ from the library's. The Enhanced
//! looks read it to step aside wherever an enabled mod replaced what they would change: a stock
//! map's tuned sky, water or effects, a class whose look an Enhanced effect redraws, a picture an
//! Enhanced shape is traced from. The library itself has no such file, so with every mod off (or
//! "Classic only" on) [`ModChanges::read`] finds nothing and every Enhanced look is as before.
//!
//! The sound is not listed (`audio/`): a mod's sound has its own Enhanced version, made when the
//! mod is prepared (tools/zero_mod_sound.py), and the overlay takes it bank by bank.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::files::read_file;

/// The record's file name, at the content root of a game family (beside `missions.json`).
pub const CHANGES_FILE: &str = ".mod-changes.json";

const MAX_RECORD_BYTES: u32 = 256 * 1024 * 1024;
const MAX_JSON_BYTES: u32 = 64 * 1024 * 1024;

/// One changed JSON file's entries: for each top-level key whose value differs from the library's,
/// `None` when the value differs as a whole (or is not an object in both), else the keys of that
/// object whose values differ (added, removed or changed).
pub type ChangedKeys = BTreeMap<String, Option<BTreeSet<String>>>;

/// What the enabled mods changed in a content root, against the library it was made over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModChanges {
    /// Relative paths (lower case, `/`) of the files a mod wrote into the root, but the sound.
    #[serde(default)]
    pub files: BTreeSet<String>,
    /// For a changed JSON file the library also has, its changed entries ([`ChangedKeys`]). A
    /// changed file without an entry here changed as a whole.
    #[serde(default)]
    pub keys: BTreeMap<String, ChangedKeys>,
    /// For each class a mod changed (`<section>/<name>`, lower case, from any army's or map's
    /// `classes.json`), the properties it changed (lower case; `base` for its base class); `*` for a
    /// class the library does not have.
    #[serde(default)]
    pub classes: BTreeMap<String, BTreeSet<String>>,
    /// Resolved once for a loaded battle, never written to the shared root.
    #[serde(skip)]
    pub selected: Option<SelectedEffects>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedEffects {
    file: String,
    pictures: BTreeSet<String>,
    groups: BTreeSet<String>,
}

fn uses_picture(group: &crate::Value, pictures: &BTreeSet<String>, models: &BTreeSet<String>) -> bool {
    let changed = |v: Option<&crate::Value>| {
        v.and_then(crate::Value::as_str).is_some_and(|s| pictures.contains(&s.to_ascii_lowercase()))
    };
    group.as_array().into_iter().flatten().any(|def| {
        let geometry = def.get("geometry");
        changed(geometry.and_then(|g| g.get("texture")))
            || geometry.and_then(|g| g.get("model")).and_then(crate::Value::as_str)
                .is_some_and(|name| models.contains(&name.to_ascii_lowercase()))
            || changed(def.get("lightning").and_then(|v| v.get("Texture")))
            || changed(def.get("shield").and_then(|v| v.get("Texture")))
            || geometry.and_then(|g| g.get("emitters")).is_some_and(|nested| uses_picture(nested, pictures, models))
    })
}

fn normal(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

impl ModChanges {
    /// The record at `root` (a game family's content root); empty when there is none, which is
    /// the library and any root no mod changed.
    pub fn read(root: &Path) -> Self {
        read_file(&root.join(CHANGES_FILE), MAX_RECORD_BYTES)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes the record into `root`, or removes a stale one when nothing changed.
    pub fn write(&self, root: &Path) -> Result<(), String> {
        let path = root.join(CHANGES_FILE);
        if self.is_empty() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Failed removing {}: {e}", path.display())),
                _ => Ok(()),
            };
        }
        let bytes = serde_json::to_vec(self).map_err(|e| format!("Failed encoding {CHANGES_FILE}: {e}"))?;
        let part = root.join(format!("{CHANGES_FILE}.part"));
        fs::write(&part, bytes).map_err(|e| format!("Failed writing {}: {e}", part.display()))?;
        fs::rename(&part, &path).map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("Failed writing {}: {e}", path.display())
        })
    }

    /// Whether no mod changed anything in this root.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Whether a mod changed the file at `rel`.
    pub fn file(&self, rel: &str) -> bool {
        !self.files.is_empty() && self.files.contains(&normal(rel))
    }

    /// Whether a mod changed any file under the folder `prefix` (`maps/kam1/textures`, say).
    pub fn under(&self, prefix: &str) -> bool {
        if self.files.is_empty() {
            return false;
        }
        let mut folder = normal(prefix);
        if !folder.ends_with('/') {
            folder.push('/');
        }
        self.files.range(folder.clone()..).next().is_some_and(|f| f.starts_with(&folder))
    }

    /// Whether a mod changed the top-level entry `key` of the JSON file `rel` (a file changed as a
    /// whole, or new, counts for every key).
    pub fn key(&self, rel: &str, key: &str) -> bool {
        let rel = normal(rel);
        if !self.files.contains(&rel) {
            return false;
        }
        self.keys.get(&rel).is_none_or(|keys| keys.contains_key(key))
    }

    /// Whether a mod changed `key`.`entry` of the JSON file `rel` (a class `entry` of the section
    /// `key` of a `classes.json`, say).
    pub fn entry(&self, rel: &str, key: &str, entry: &str) -> bool {
        let rel = normal(rel);
        if !self.files.contains(&rel) {
            return false;
        }
        match self.keys.get(&rel).map(|keys| keys.get(key)) {
            None => true,
            Some(None) => false,
            Some(Some(None)) => true,
            Some(Some(Some(entries))) => entries.contains(entry),
        }
    }

    /// Whether a mod changed the class `name` of the kind `section` (`entc`, `wpnc`, `ordc`,
    /// `expc`) in any army's or map's `classes.json` of this root.
    pub fn class(&self, section: &str, name: &str) -> bool {
        if self.files.is_empty() {
            return false;
        }
        self.files
            .iter()
            .filter(|f| f.ends_with("/classes.json") && (f.starts_with("sides/") || f.starts_with("maps/")))
            .any(|f| self.entry(f, section, name))
    }

    /// The properties a mod changed of the class `name` of the kind `section` (`entc`, `wpnc`,
    /// `ordc`, `expc`), lower case; `*` when the library has no such class. None when every mod left
    /// it as the library has it.
    pub fn class_properties(&self, section: &str, name: &str) -> Option<&BTreeSet<String>> {
        if self.classes.is_empty() {
            return None;
        }
        self.classes.get(&format!("{section}/{name}").to_ascii_lowercase())
    }

    /// Whether a mod changed any of `properties` (any case) of the class `name` of the kind
    /// `section`, or made the class: what an Enhanced look drawn from those properties replaces.
    pub fn class_look(&self, section: &str, name: &str, properties: &[&str]) -> bool {
        self.class_properties(section, name).is_some_and(|changed| {
            changed.contains("*") || properties.iter().any(|p| changed.contains(&p.to_ascii_lowercase()))
        })
    }

    /// Whether a mod changed the top-level entry `key` of the map `map`'s `map.json`.
    pub fn map_key(&self, map: &str, key: &str) -> bool {
        !self.files.is_empty() && self.key(&format!("maps/{map}/map.json"), key)
    }

    /// Whether a mod changed `key`.`entry` of the map `map`'s `map.json` (`weather`.`precipitation`).
    pub fn map_entry(&self, map: &str, key: &str, entry: &str) -> bool {
        !self.files.is_empty() && self.entry(&format!("maps/{map}/map.json"), key, entry)
    }

    /// Restrict look decisions to the loaded mission and the images that won the
    /// side/common/map/effects lookup. A changed source image owns a group even
    /// when the emitter referring to it (possibly a child) stayed the same.
    pub fn select_effects(
        &mut self,
        directory: &str,
        paths: &BTreeMap<String, String>,
        pack: &crate::Value,
    ) {
        if self.files.is_empty() {
            return;
        }
        let folder = format!("{}/", normal(directory));
        let file = format!("{folder}effects.json");
        let changed = |table: &str, name: &str| {
            self.files.contains(&file) && self.changed_name(&file, table, name, true)
        };
        let pictures = paths.iter().filter_map(|(name, path)| {
            let path = normal(path);
            (self.files.contains(&path) || (path.starts_with(&folder) && changed("textures", name)))
                .then(|| name.to_ascii_lowercase())
        }).collect();
        // A mesh particle uses the pack-local image table even when a side
        // supplied another sprite with the same name.
        let local: BTreeSet<_> = pack.get("textures").and_then(crate::Value::as_object)
            .into_iter().flat_map(|o| o.entries()).filter_map(|(name, path)| {
                let path = normal(path.as_str()?);
                (self.files.contains(&format!("{folder}{path}")) || changed("textures", name))
                    .then(|| name.to_ascii_lowercase())
            }).collect();
        let models = pack.get("models").and_then(crate::Value::as_object).into_iter().flat_map(|o| o.entries())
            .filter(|(name, parts)| {
                changed("models", name) || parts.as_array().into_iter().flatten().any(|part| {
                    [part.get("texture"), part.get("bump"), part.get("material").and_then(|m| m.get("detail"))]
                        .into_iter().flatten().filter_map(crate::Value::as_str)
                        .any(|name| local.contains(&name.to_ascii_lowercase()))
                })
            })
            .map(|(name, _)| format!("effects/{}", name.to_ascii_lowercase())).collect();
        let groups = pack.get("effects").and_then(crate::Value::as_object).into_iter().flat_map(|o| o.entries())
            .filter(|(name, group)| changed("effects", name) || uses_picture(group, &pictures, &models))
            .map(|(name, _)| name.to_ascii_lowercase()).collect();
        self.selected = Some(SelectedEffects { file, pictures, groups });
    }

    /// A selected picture in a battle or, outside a battle, any picture with this name.
    pub fn picture(&self, name: &str) -> bool {
        if self.files.is_empty() || name.is_empty() {
            return false;
        }
        if let Some(selected) = &self.selected {
            return selected.pictures.contains(&name.to_ascii_lowercase());
        }
        let wanted = format!("/{}.png", name.to_ascii_lowercase());
        self.files.iter().any(|f| f.ends_with(&wanted)) || self.named("textures", name)
    }

    pub fn effect(&self, name: &str) -> bool {
        if let Some(selected) = &self.selected {
            return selected.groups.contains(&name.to_ascii_lowercase());
        }
        self.named("effects", name)
    }

    fn changed_name(&self, file: &str, kind: &str, name: &str, selected: bool) -> bool {
        match self.keys.get(file) {
            // Unreadable files and pre-index records may own entries actually
            // loaded from this pack. They cannot claim names in other packs.
            None => selected,
            Some(keys) => match keys.get(kind) {
                None => false,
                Some(None) => selected,
                Some(Some(entries)) => entries.iter().any(|e| e.eq_ignore_ascii_case(name)),
            },
        }
    }

    /// Changed entries of a mission effect table. Unscoped callers can only
    /// match known names, even if a file could not be compared.
    pub fn named(&self, kind: &str, name: &str) -> bool {
        if let Some(selected) = &self.selected {
            return self.files.contains(&selected.file) && self.changed_name(&selected.file, kind, name, false);
        }
        self.files.iter().any(|file| file.ends_with("/effects.json") && self.changed_name(file, kind, name, false))
    }

    /// The record of `files` (relative to `root`) a mod wrote over the library at `base`: each
    /// JSON object file the library also has is compared entry by entry, and each class of a
    /// `classes.json` property by property. A class made from a changed class (its `base`, and
    /// theirs, in any army's or map's file) changed with it. The sound (`audio/`) is left out.
    pub fn compute<I, S>(root: &Path, base: &Path, files: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out = ModChanges::default();
        let mut library_classes = None;
        let (mut direct, mut written) = (BTreeMap::new(), Vec::new());
        for rel in files {
            let rel = rel.as_ref();
            let key = normal(rel);
            if key.is_empty() || key.starts_with("audio/") || key == CHANGES_FILE || key.starts_with('.') {
                continue;
            }
            if is_classes(&key) {
                let library = library_classes.get_or_insert_with(|| LibraryClasses::read(base));
                if let Some(mine) = read_object(&root.join(rel)) {
                    own_class_changes(&mine, &read_object(&base.join(rel)).unwrap_or_default(), library, &mut direct);
                    written.push(mine);
                }
            }
            if key.ends_with(".json") {
                if let Some(keys) = json_changes(&root.join(rel), &base.join(rel), key.ends_with("/effects.json")) {
                    if keys.is_empty() {
                        // The same entries as the library's: nothing a look depends on changed.
                        continue;
                    }
                    out.keys.insert(key.clone(), keys);
                }
            }
            out.files.insert(key);
        }
        if let Some(library) = &library_classes {
            out.classes = inherited(&direct, library, &written);
        }
        out
    }

    /// This record and `later` (a mod applied after): the union of what each changed. A file
    /// either changed as a whole stays changed as a whole.
    pub fn merge(&mut self, later: ModChanges) {
        self.selected = None;
        let ModChanges { files, mut keys, classes, .. } = later;
        for (class, properties) in classes {
            self.classes.entry(class).or_default().extend(properties);
        }
        for file in files {
            let theirs = keys.remove(&file);
            if !self.files.contains(&file) {
                self.files.insert(file.clone());
                if let Some(theirs) = theirs {
                    self.keys.insert(file, theirs);
                }
                continue;
            }
            let Some(mine) = self.keys.get_mut(&file) else {
                continue;
            };
            let Some(theirs) = theirs else {
                self.keys.remove(&file);
                continue;
            };
            for (key, entries) in theirs {
                match (mine.get_mut(&key), entries) {
                    (Some(Some(have)), Some(more)) => have.extend(more),
                    (Some(slot), None) => *slot = None,
                    (Some(None), Some(_)) => {}
                    (None, entries) => {
                        mine.insert(key, entries);
                    }
                }
            }
        }
    }
}

fn is_classes(rel: &str) -> bool {
    rel.ends_with("/classes.json") && (rel.starts_with("sides/") || rel.starts_with("maps/")) && rel.matches('/').count() == 2
}

fn read_object(path: &Path) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_slice(&read_file(path, MAX_JSON_BYTES).ok()?).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Every class of the library's armies and maps, by `<section>/<name>` (lower case): each version
/// of it, the army's first.
#[derive(Default)]
struct LibraryClasses(BTreeMap<String, Vec<Value>>);

impl LibraryClasses {
    fn read(base: &Path) -> Self {
        let mut files = Vec::new();
        for folder in ["sides", "maps"] {
            let mut each: Vec<_> = fs::read_dir(base.join(folder))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path().join("classes.json"))
                .filter(|path| path.is_file())
                .collect();
            each.sort();
            files.extend(each);
        }
        let mut out = Self::default();
        for path in files {
            for (section, classes) in read_object(&path).unwrap_or_default() {
                let Value::Object(classes) = classes else { continue };
                for (name, class) in classes {
                    out.0.entry(format!("{section}/{name}").to_ascii_lowercase()).or_default().push(class);
                }
            }
        }
        out
    }
}

/// Each class's changed properties (`direct`: those it changed itself) with those of every class it
/// is made from: its `base`, and theirs, in any army's or map's `classes.json` (the mods' version of
/// a file where they wrote one, `written`, else the library's).
fn inherited(
    direct: &BTreeMap<String, BTreeSet<String>>,
    library: &LibraryClasses,
    written: &[serde_json::Map<String, Value>],
) -> BTreeMap<String, BTreeSet<String>> {
    if direct.is_empty() {
        return BTreeMap::new();
    }
    // Each class's base, as lower case `<section>/<name>`.
    let mut parents: BTreeMap<String, String> = BTreeMap::new();
    for (key, versions) in &library.0 {
        if let Some(base) = versions.first().and_then(|class| class.get("base")).and_then(Value::as_str) {
            let section = key.split('/').next().unwrap_or("");
            parents.insert(key.clone(), format!("{section}/{base}").to_ascii_lowercase());
        }
    }
    for file in written {
        for (section, classes) in file {
            let Value::Object(classes) = classes else { continue };
            for (name, class) in classes {
                let key = format!("{section}/{name}").to_ascii_lowercase();
                match class.get("base").and_then(Value::as_str) {
                    Some(base) => {
                        parents.insert(key, format!("{section}/{base}").to_ascii_lowercase());
                    }
                    None => {
                        parents.remove(&key);
                    }
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    for key in parents.keys().chain(direct.keys()) {
        let mut changed: BTreeSet<String> = BTreeSet::new();
        let (mut at, mut seen) = (Some(key.as_str()), 0);
        while let Some(class) = at.filter(|_| seen < 16) {
            changed.extend(direct.get(class).into_iter().flatten().cloned());
            at = parents.get(class).map(String::as_str).filter(|parent| *parent != class);
            seen += 1;
        }
        if !changed.is_empty() {
            out.insert(key.clone(), changed);
        }
    }
    out
}

fn own_class_changes(
    mine: &serde_json::Map<String, Value>,
    theirs: &serde_json::Map<String, Value>,
    library: &LibraryClasses,
    out: &mut BTreeMap<String, BTreeSet<String>>,
) {
    for (section, classes) in mine {
        let Value::Object(classes) = classes else { continue };
        let same_file = theirs.get(section).and_then(Value::as_object);
        for (name, class) in classes {
            let key = format!("{section}/{name}").to_ascii_lowercase();
            let versions: Vec<&Value> = match same_file.and_then(|s| s.get(name)) {
                Some(version) => vec![version],
                None => library.0.get(&key).map(|all| all.iter().collect()).unwrap_or_default(),
            };
            if versions.contains(&class) {
                continue;
            }
            let changed = match versions.first() {
                None => BTreeSet::from(["*".to_string()]),
                Some(version) => class_difference(version, class),
            };
            if !changed.is_empty() {
                out.entry(key).or_default().extend(changed);
            }
        }
    }
}

/// What differs between two versions of a class: each property (`properties`, a list of name and
/// value pairs, compared name by name with every value in order) and each other field (`base`).
fn class_difference(a: &Value, b: &Value) -> BTreeSet<String> {
    fn properties(class: &Value) -> BTreeMap<String, Vec<&Value>> {
        let mut out: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for pair in class.get("properties").and_then(Value::as_array).into_iter().flatten() {
            if let Some(name) = pair.get(0).and_then(Value::as_str) {
                out.entry(name.to_ascii_lowercase()).or_default().extend(pair.get(1));
            }
        }
        out
    }
    let (Value::Object(x), Value::Object(y)) = (a, b) else {
        return BTreeSet::from(["*".to_string()]);
    };
    let mut out = BTreeSet::new();
    for field in x.keys().chain(y.keys()) {
        if field != "properties" && x.get(field) != y.get(field) {
            out.insert(field.to_ascii_lowercase());
        }
    }
    let (p, q) = (properties(a), properties(b));
    for name in p.keys().chain(q.keys()) {
        if p.get(name) != q.get(name) {
            out.insert(name.clone());
        }
    }
    out
}

/// A new mission pack still has a finite set of entries. Compare its tables
/// with empty tables when the library has no counterpart.
fn json_changes(mine: &Path, theirs: &Path, effects: bool) -> Option<ChangedKeys> {
    let a = read_object(mine)?;
    let b = match read_object(theirs) {
        Some(b) => b,
        None if effects && !theirs.exists() => Default::default(),
        None => return None,
    };
    let mut out = ChangedKeys::new();
    for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        match (a.get(key), b.get(key)) {
            (Some(x), Some(y)) if x == y => {}
            (Some(Value::Object(x)), None) | (None, Some(Value::Object(x))) if effects => {
                out.insert(key.clone(), Some(x.keys().cloned().collect()));
            }
            (Some(Value::Object(x)), Some(Value::Object(y))) => {
                let entries: BTreeSet<String> = x
                    .keys()
                    .chain(y.keys())
                    .filter(|k| x.get(k.as_str()) != y.get(k.as_str()))
                    .cloned()
                    .collect();
                out.insert(key.clone(), Some(entries));
            }
            _ => {
                out.insert(key.clone(), None);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bfe-mod-changes-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_root_without_a_record_changed_nothing() {
        let root = temp("none");
        let changes = ModChanges::read(&root);
        assert!(changes.is_empty());
        assert!(!changes.file("maps/qq1/map.json"));
        assert!(!changes.under("maps/qq1"));
        assert!(!changes.key("maps/qq1/map.json", "sky"));
        assert!(!changes.class("ordc", "qq_weap_bolt_ord"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn json_files_are_compared_entry_by_entry_and_the_sound_is_left_out() {
        let base = temp("base");
        let root = temp("root");
        put(&base, "maps/qq1/map.json", r#"{"name":"qq1","sky":"qq_sky","lighting":{"sun":1,"fog":2},"meshes":[1]}"#);
        put(&root, "maps/qq1/map.json", r#"{"name":"qq1","sky":"qq_sky","lighting":{"sun":1,"fog":3},"meshes":[2]}"#);
        put(&base, "sides/qq/classes.json", r#"{"ordc":{"qq_bolt_ord":{"LaserTexture":"red"},"qq_rocket_ord":{"Speed":1}},"wpnc":{}}"#);
        put(&root, "sides/qq/classes.json", r#"{"ordc":{"qq_bolt_ord":{"LaserTexture":"blue"},"qq_rocket_ord":{"Speed":1}},"wpnc":{}}"#);
        put(&base, "common/sky/suns.json", r#"{"maps":{"qq1":[1]}}"#);
        put(&root, "common/sky/suns.json", r#"{"maps":{"qq1":[1]}}"#);
        put(&root, "maps/qq1/textures/qq_sky.png", "png");
        put(&root, "audio/qq1cw/bank.bin", "pcm");
        let files = [
            "maps/qq1/map.json",
            "sides/qq/classes.json",
            "common/sky/suns.json",
            "maps/qq1/textures/qq_sky.png",
            "audio/qq1cw/bank.bin",
        ];
        let changes = ModChanges::compute(&root, &base, files);
        assert!(changes.file("maps/qq1/map.json"));
        assert!(changes.key("maps/qq1/map.json", "lighting") && changes.key("maps/qq1/map.json", "meshes"));
        assert!(!changes.key("maps/qq1/map.json", "sky"), "an unchanged entry of a changed file");
        assert!(changes.entry("maps/qq1/map.json", "lighting", "fog"));
        assert!(!changes.entry("maps/qq1/map.json", "lighting", "sun"));
        assert!(changes.class("ordc", "qq_bolt_ord"));
        assert!(!changes.class("ordc", "qq_rocket_ord"), "a class the mod left alone");
        assert!(!changes.file("common/sky/suns.json"), "the same entries as the library's");
        assert!(changes.file("maps/qq1/textures/qq_sky.png") && changes.under("maps/qq1/textures"));
        assert!(!changes.under("maps/qq2"));
        assert!(!changes.under("audio"), "the sound is not listed");

        changes.write(&root).unwrap();
        assert_eq!(ModChanges::read(&root), changes);
        ModChanges::default().write(&root).unwrap();
        assert!(!root.join(CHANGES_FILE).exists(), "an empty record is never left behind");
        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn classes_are_compared_property_by_property_wherever_the_library_has_them() {
        let base = temp("classes-base");
        let root = temp("classes-root");
        let class = |props: &str| format!(r#"{{"base":"bolt","properties":[{props}]}}"#);
        let bolt = class(r#"["LaserTexture","red"],["Damage","10"]"#);
        let kid = r#"{"base":"qq_bolt_ord","properties":[]}"#;
        put(&base, "sides/qq/classes.json", &format!(r#"{{"ordc":{{"qq_bolt_ord":{bolt},"qq_beam_ord":{bolt},"qq_kid_ord":{kid}}}}}"#));
        put(&base, "maps/qq1/classes.json", r#"{"entc":{}}"#);
        let rebalanced = class(r#"["LaserTexture","red"],["Damage","20"]"#);
        let recoloured = class(r#"["LaserTexture","blue"],["Damage","10"],["LaserGlowColor","255 0 0"]"#);
        put(&root, "sides/qq/classes.json", &format!(r#"{{"ordc":{{"qq_bolt_ord":{rebalanced},"qq_beam_ord":{bolt},"qq_kid_ord":{kid}}}}}"#));
        // A map's own copy of an army's class (moved, unchanged), one it recoloured, and a new one.
        put(&root, "maps/qq1/classes.json",
            &format!(r#"{{"entc":{{}},"ordc":{{"qq_beam_ord":{bolt},"qq_laser_ord":{recoloured},"zz_new_ord":{bolt}}}}}"#));
        put(&base, "maps/qq2/classes.json", &format!(r#"{{"ordc":{{"qq_laser_ord":{bolt}}}}}"#));
        let changes = ModChanges::compute(&root, &base, ["sides/qq/classes.json", "maps/qq1/classes.json"]);
        assert!(changes.class_look("ordc", "qq_bolt_ord", &["Damage"]));
        assert!(!changes.class_look("ordc", "qq_bolt_ord", &["LaserTexture", "LaserGlowColor"]), "its look is the library's");
        assert!(changes.class_properties("ordc", "qq_beam_ord").is_none(), "moved to the map as it was");
        assert!(changes.class_look("ordc", "qq_kid_ord", &["Damage"]) && !changes.class_look("ordc", "qq_kid_ord", &["LaserTexture"]), "what its base class changed");
        assert!(changes.class_look("ordc", "QQ_Laser_Ord", &["laserglowcolor"]));
        assert!(changes.class_look("ordc", "zz_new_ord", &["LaserTexture"]), "a class the library lacks");
        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_class_made_from_a_changed_class_of_another_file_changes_with_it() {
        let base = temp("inherit-base");
        let root = temp("inherit-root");
        put(&base, "sides/qq/classes.json", r#"{"ordc":{"qq_bolt_ord":{"base":"bolt","properties":[["LaserTexture","red"],["Damage","10"]]}}}"#);
        // A map's class made from the army's, and one made from that one.
        put(&base, "maps/qq1/classes.json", r#"{"ordc":{"qq1_bolt_ord":{"base":"qq_bolt_ord","properties":[]},"qq1_heavy_ord":{"base":"qq1_bolt_ord","properties":[["Damage","30"]]}}}"#);
        put(&base, "maps/qq2/classes.json", r#"{"ordc":{"qq2_rocket_ord":{"base":"rocket","properties":[]}}}"#);
        put(&root, "sides/qq/classes.json", r#"{"ordc":{"qq_bolt_ord":{"base":"bolt","properties":[["LaserTexture","blue"],["Damage","10"]]}}}"#);
        let changes = ModChanges::compute(&root, &base, ["sides/qq/classes.json"]);
        assert!(changes.class_look("ordc", "qq_bolt_ord", &["LaserTexture"]));
        assert!(changes.class_look("ordc", "qq1_bolt_ord", &["LaserTexture"]), "made from the changed class in another file");
        assert!(changes.class_look("ordc", "qq1_heavy_ord", &["LaserTexture"]), "and from that one");
        assert!(!changes.class_look("ordc", "qq1_heavy_ord", &["Damage"]), "a property the mod left as it was");
        assert!(changes.class_properties("ordc", "qq2_rocket_ord").is_none(), "a class made from another");
        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_battle_uses_its_own_pack_and_the_image_that_won_lookup() {
        let base = temp("effects-base");
        let root = temp("effects-root");
        let a = "maps/bay/effects/a/effects.json";
        let b = "maps/bay/effects/b/effects.json";
        let added = "maps/bay/effects/new/effects.json";
        let broken = "maps/bay/effects/broken/effects.json";
        let pack = r#"{"effects":{"steam":[{"geometry":{"emitters":[{"geometry":{"texture":"Mist"}}]}}],"flash":[]}}"#;
        put(&base, a, pack);
        put(&base, b, pack);
        put(&root, a, &pack.replace(r#""flash":[]"#, r#""flash":[{}]"#));
        put(&root, b, &pack.replace("Mist", "other"));
        put(&root, added, r#"{"effects":{"sparks":[]},"textures":{"spark":"textures/spark.png"}}"#);
        put(&root, broken, "{");
        let changes = ModChanges::compute(&root, &base, [
            a, b, added, broken, "maps/bay/effects/b/textures/mist.png", "sides/west/textures/mist.png",
        ]);
        assert!(changes.effect("sparks") && changes.picture("spark"));
        assert!(!changes.effect("bolt") && !changes.picture("lightglow") && !changes.class("wpnc", "other"));
        let library = crate::json::parse(pack).unwrap();
        let mut selected = changes.clone();
        let scope = |selected: &mut ModChanges, pack: &str, source: &str| {
            selected.select_effects(pack, &BTreeMap::from([("mist".into(), source.into())]), &library);
        };
        scope(&mut selected, "maps/bay/effects/a", "common/textures/mist.png");
        assert!(selected.effect("FLASH"));
        assert!(!selected.effect("steam") && !selected.picture("mist") && !selected.effect("sparks"));
        scope(&mut selected, "maps/bay/effects/a", "sides/west/textures/mist.png");
        assert!(selected.effect("steam") && selected.picture("MIST"));
        scope(&mut selected, "maps/bay/effects/b", "common/textures/mist.png");
        assert!(selected.effect("steam") && !selected.effect("flash"));
        scope(&mut selected, "maps/bay/effects/broken", "common/textures/mist.png");
        assert!(selected.effect("steam") && !selected.effect("bolt") && !selected.picture("mist"));
        let mesh = crate::json::parse(r#"{
          "textures":{"mist":"textures/mist.png"},
          "models":{"ring":[{"material":{"detail":"Mist"}}]},
          "effects":{"burst":[{"geometry":{"model":"effects/ring"}}]}
        }"#).unwrap();
        selected.select_effects("maps/bay/effects/b", &BTreeMap::new(), &mesh);
        assert!(selected.effect("burst") && !selected.picture("mist"));
        let _ = fs::remove_dir_all(base);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_later_mods_changes_add_to_the_earlier_ones() {
        let mut first = ModChanges::default();
        first.files.insert("sides/qq/classes.json".into());
        first.keys.insert("sides/qq/classes.json".into(), ChangedKeys::from([("ordc".into(), Some(BTreeSet::from(["a".into()])))]));
        first.files.insert("maps/qq1/map.json".into());
        let mut later = ModChanges::default();
        later.files.insert("sides/qq/classes.json".into());
        later.keys.insert("sides/qq/classes.json".into(), ChangedKeys::from([("ordc".into(), Some(BTreeSet::from(["b".into()])))]));
        later.files.insert("maps/qq1/map.json".into());
        later.keys.insert("maps/qq1/map.json".into(), ChangedKeys::from([("sky".into(), None)]));
        first.merge(later);
        assert!(first.class("ordc", "a") && first.class("ordc", "b"));
        assert!(first.key("maps/qq1/map.json", "lighting"), "changed as a whole before stays whole");
    }
}
