//! Read only the selected family's interface catalog at battle admission.
use super::Layout;
use serde::{de::DeserializeOwned, Deserialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize)]
struct Index {
    trees: BTreeMap<String, String>,
    textures: BTreeMap<String, String>,
    meshes: HashMap<String, String>,
    languages: BTreeMap<String, String>,
    #[serde(default)]
    bounds: HashMap<String, [f64; 4]>,
}

fn confined(root: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.len() > 512
        || name.contains(['\\', ':'])
        || Path::new(name)
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err("invalid interface path".into());
    }
    // Compare canonical spellings on both sides: canonicalize answers with a
    // verbatim path on Windows, which never starts with the plain root.
    let root = root.canonicalize().map_err(|e| format!("{name}: {e}"))?;
    let path = root
        .join(name)
        .canonicalize()
        .map_err(|e| format!("{name}: {e}"))?;
    if !path.starts_with(&root) {
        return Err("interface path outside family root".into());
    }
    Ok(path)
}

pub fn child(root: &Path, name: &str) -> Result<PathBuf, String> {
    let path = confined(root, name)?;
    if !path.is_file() {
        return Err(format!("expected a regular interface file: {name}"));
    }
    Ok(path)
}

fn json<T: DeserializeOwned>(path: &Path, limit: usize) -> Result<T, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("oversized interface data".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

/// What a text says below its first line.
fn below_title(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    text.split_once('\n').map(|(_, rest)| rest.trim().to_owned()).filter(|rest| !rest.is_empty())
}

pub fn text_id(key: &str) -> u32 {
    if key.len() == 8 {
        if let Ok(n) = u32::from_str_radix(key, 16) {
            return n;
        }
    }
    key.bytes().fold(2166136261, |hash, b| {
        (hash ^ u32::from(b | 32)).wrapping_mul(16777619)
    })
}

pub use super::language::init_language_preference;

pub fn message_locale() -> Option<String> {
    Some(super::language::active().code().to_owned())
}

fn locale(name: &str) -> String {
    let tag = name.to_ascii_lowercase().replace('_', "-");
    let (base, region) = tag.split_once('-').unwrap_or((&tag, ""));
    let base = match base {
        "de" => "german",
        "en" => "english",
        "es" => "spanish",
        "fr" => "french",
        "it" => "italian",
        b => b,
    };
    if tag == "uk-english" || tag == "en-gb" {
        "english-gb".into()
    } else if region.is_empty() {
        base.into()
    } else {
        format!("{base}-{region}")
    }
}

/// A command and the line below a map title can use the same words in different senses.
#[derive(Default)]
pub struct MenuTranslations {
    pub captions: HashMap<String, String>,
    pub descriptions: HashMap<String, String>,
}

#[derive(Default)]
pub struct Catalog {
    pub layout: Layout,
    /// Vertical texture interval containing the control hint's visible
    /// background, when known. Used only to fit the strip in a headset.
    pub tooltip_rows: Option<[f64; 2]>,
    pub textures: BTreeMap<String, PathBuf>,
    pub meshes: HashMap<String, String>,
    /// A model picture's extent in model units: left, bottom, right, top.
    pub bounds: HashMap<String, [f64; 4]>,
    /// Weapon pictures to lay down when they are read ([`Catalog::lay_down`]), by texture key, and
    /// whether their upper end then points right.
    pub laid: HashMap<String, bool>,
    /// The language whose texts come first (a localized picture is named after it).
    pub language: String,
    languages: Vec<HashMap<u32, String>>,
    // Keep the prepared table names so a change during play only reorders tables.
    table_names: Vec<String>,
    selected: String,
    preferred: usize,
    stock_objectives: bool,
}

impl Catalog {
    /// Lay the picture of `mesh` along its row where it [stands on end](super::stands_on_end),
    /// with its extent.
    pub fn lay_down(&mut self, mesh: &str, is_flat: impl FnOnce(&Path) -> bool) {
        let Some(key) = self.meshes.get(mesh) else { return };
        let (Some(path), Some(extent)) = (self.textures.get(key), self.bounds.get_mut(key)) else { return };
        let facing = ["player1weapon1mesh", "player1weapon2mesh"]
            .into_iter()
            .find_map(|owner| self.layout.mesh_info(owner, mesh)?.facing);
        let Some(facing) = facing.filter(|&facing| super::stands_on_end(facing, *extent)) else { return };
        if !is_flat(path) {
            return;
        }
        let ahead_right = facing[1].to_radians().sin() > 0.;
        let [left, bottom, right, top] = *extent;
        *extent = if ahead_right { [bottom, left, top, right] } else { [-top, left, -bottom, right] };
        self.laid.insert(key.clone(), ahead_right);
    }

    /// A class card lists every weapon, including one that another trigger draws in play.
    pub fn loadout_picture(&self, tag: &str, fallback: &str, primary: bool) -> Option<(&Path, Option<bool>)> {
        let mut bindings = ["player1.weapon1.mesh", "player1.weapon2.mesh"];
        if !primary {
            bindings.swap(0, 1);
        }
        for key in [tag, fallback] {
            for binding in bindings {
                let mesh = self.layout.mesh(binding, key).to_ascii_lowercase();
                let picture = self.meshes.get(&mesh).unwrap_or(&mesh);
                if let Some(path) = self.textures.get(picture) {
                    return Some((path, self.laid.get(picture).copied()));
                }
            }
        }
        None
    }

    pub fn open(root: &Path, language: &str) -> Result<Self, String> {
        Self::open_for_viewport(root, language, [0, 0])
    }

    pub fn open_for_viewport(root: &Path, language: &str, size: [i32; 2]) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let folder = confined(&root, "common/hud")?;
        let index: Index = json(&child(&folder, "presentation.json")?, 1 << 20)?;
        if index.textures.len() > 2048
            || index.meshes.len() > 4096
            || index.bounds.len() > 4096
            || index.bounds.values().flatten().any(|v| !v.is_finite() || v.abs() > 1e4)
            || index.trees.len() > 64
        {
            return Err("oversized or empty battle catalog".into());
        }
        let aspect = automatic_aspect(&index.trees, size);
        let file = |name: &str| {
            let key = aspect.map_or_else(|| name.to_owned(), |id| format!("{name}.{id}"));
            let rel = index.trees.get(&key).ok_or("missing HUD definition")?;
            File::open(child(&folder, rel)?).map_err(|e| e.to_string())
        };
        let layout = Layout::read(file("1playerhud")?, file("hudtransforms")?)?;
        let mut textures = BTreeMap::new();
        for (id, rel) in index.textures {
            textures.insert(id, child(&folder, &rel)?);
        }
        let mut catalog = Self::read_languages(&folder, index.languages, language)?;
        catalog.layout = layout;
        catalog.textures = textures;
        catalog.meshes = index.meshes;
        catalog.bounds = index.bounds;
        Ok(catalog)
    }

    /// Menu labels can come from a partial overlay containing only text.
    pub fn open_languages(root: &Path, language: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct TextIndex {
            languages: BTreeMap<String, String>,
        }
        let folder = confined(root, "common/hud")?;
        let mut index: TextIndex = json(&child(&folder, "presentation.json")?, 1 << 20)?;
        if index.languages.len() > 32 {
            return Err("oversized battle languages".into());
        }
        // Unchanged tables can still belong to the base library. The menu
        // reads this overlay separately from the composed battle directory.
        index.languages.retain(|_, rel| child(&folder, rel).is_ok());
        Self::read_languages(&folder, index.languages, language)
    }

    fn read_languages(folder: &Path, paths: BTreeMap<String, String>, language: &str) -> Result<Self, String> {
        if !(1..=32).contains(&paths.len()) {
            return Err("oversized or empty battle languages".into());
        }
        let locales: Vec<_> = paths.into_iter().collect();
        let mut languages = Vec::with_capacity(locales.len());
        let mut budget: usize = 32 << 20;
        let table_names = locales.iter().map(|(name, _)| name.clone()).collect();
        for (_, rel) in locales {
            let path = child(folder, &rel)?;
            let bytes = path.metadata().map_err(|e| e.to_string())?.len();
            if bytes > budget as u64 {
                return Err("oversized HUD languages".into());
            }
            budget -= bytes as usize;
            let strings: BTreeMap<String, String> = json(&path, 8 << 20)?;
            if strings.len() > 65536 {
                return Err("too many interface strings".into());
            }
            let mut table = HashMap::with_capacity(strings.len());
            for (key, value) in strings {
                if key.len() != 8 || value.len() > 65536 {
                    return Err("invalid localized entry".into());
                }
                let id = u32::from_str_radix(&key, 16).map_err(|_| "invalid localized ID")?;
                if !value.trim().is_empty() {
                    table.insert(id, value);
                }
            }
            languages.push(table);
        }
        let mut catalog = Self { languages, table_names, ..Default::default() };
        catalog.select_language(language);
        Ok(catalog)
    }

    /// Pair untranslated menu captions with the selected languages by prepared ID.
    /// Ambiguous English phrases fall back to the caller's own caption.
    pub fn menu_translations<const N: usize>(root: &Path, names: [&str; N]) -> Result<[MenuTranslations; N], String> {
        #[derive(Deserialize)]
        struct TextIndex { languages: BTreeMap<String, String> }
        let folder = confined(root, "common/hud")?;
        let index: TextIndex = json(&child(&folder, "presentation.json")?, 1 << 20)?;
        let read = |name: &str| -> Result<BTreeMap<String, String>, String> {
            let path = index.languages.get(&locale(name)).ok_or("missing language")?;
            json(&child(&folder, path)?, 8 << 20)
        };
        let english = read("en")?;
        let mut result = std::array::from_fn(|_| MenuTranslations::default());
        for (i, name) in names.into_iter().enumerate() {
            let Ok(local) = read(name) else { continue };
            type Pairs = HashMap<String, Option<String>>;
            fn pair(pairs: &mut Pairs, key: String, translation: String) {
                pairs.entry(key).and_modify(|previous| {
                    if previous.as_ref() != Some(&translation) { *previous = None; }
                }).or_insert(Some(translation));
            }
            let (mut candidates, mut descriptions) = (Pairs::new(), Pairs::new());
            for (id, label) in &english {
                let Some(value) = local.get(id).filter(|v| !v.trim().is_empty()) else { continue };
                pair(&mut candidates, label.clone(), value.clone());
                pair(&mut candidates, label.to_uppercase(), value.to_uppercase());
                // A map's or a mode's description stands below its title, and menus show the two apart.
                if let (Some(label), Some(value)) = (below_title(label), below_title(value)) {
                    pair(&mut descriptions, label, value);
                }
            }
            let known = |pairs: Pairs| pairs.into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
            result[i] = MenuTranslations { captions: known(candidates), descriptions: known(descriptions) };
        }
        Ok(result)
    }

    /// Add a language table after the prepared ones: keys are text keys or prepared IDs.
    pub fn push_language<'a>(&mut self, strings: impl IntoIterator<Item = (&'a str, &'a str)>) {
        self.languages.push(
            strings
                .into_iter()
                .map(|(key, value)| (text_id(key), value.to_owned()))
                .collect(),
        );
    }

    /// Switch prepared labels without reloading artwork or touching game state.
    pub fn select_language(&mut self, code: &str) {
        self.selected = code.to_owned();
        let wanted = locale(code);
        let base = wanted.split('-').next().unwrap_or(&wanted);
        let rank = |name: &str| {
            let tag = locale(name);
            if name.eq_ignore_ascii_case(code) { 0 }
            else if tag == wanted { 1 }
            else if tag == base { 2 }
            else if tag == "english" { 3 }
            else { 4 }
        };
        self.preferred = self.table_names.iter().filter(|name| rank(name) < 3).count();
        for i in 0..self.table_names.len() {
            let next = (i..self.table_names.len()).min_by_key(|&j| {
                let name = &self.table_names[j];
                (rank(name), name)
            }).unwrap_or(i);
            self.table_names.swap(i, next);
            self.languages.swap(i, next);
        }
        if let Some(name) = self.table_names.first() {
            self.language = name.to_ascii_lowercase();
        }
    }

    pub fn selected_language(&self) -> &str { &self.selected }

    pub fn preferred(&self, key: &str) -> Option<&str> {
        let id = text_id(key);
        self.languages[..self.preferred].iter().find_map(|t| t.get(&id).map(String::as_str))
    }

    /// Only an unmodified library battle in one of the standard modes uses the
    /// shared objective wording. An overlay can replace even a familiar map.
    pub fn set_mission(&mut self, library: bool, map: &str, mode: &str) {
        self.stock_objectives = library && bfe_family::swbf2::map_title(map).is_some()
            && matches!(mode, "con" | "conquest" | "ctf" | "1flag" | "eli" | "ass" | "hunt" | "xl");
    }

    pub fn objective<'a>(&'a self, key: &'a str) -> &'a str {
        self.objective_in(super::language::active(), key)
    }

    fn objective_in<'a>(&'a self, lang: super::language::Language, key: &'a str) -> &'a str {
        let id = text_id(key);
        let Some((i, label)) = self.languages.iter().enumerate().find_map(|(i, table)| Some((i, table.get(&id)?.as_str()))) else {
            return key;
        };
        if self.stock_objectives && i >= self.preferred && self.selected == lang.code() {
            let text = label.trim();
            return lang.lookup(text).or_else(|| super::captions::objective(lang, text)).unwrap_or(label);
        }
        label
    }

    pub fn localized(&self, key: &str) -> Option<&str> { self.localized_in(super::language::active(), key) }

    fn localized_in(&self, lang: super::language::Language, key: &str) -> Option<&str> {
        let id = text_id(key);
        let (i, label) = self.languages.iter().enumerate().find_map(|(i, table)| Some((i, table.get(&id)?.as_str())))?;
        if i >= self.preferred && self.selected == lang.code() {
            Some(super::captions::caption_in(lang, label))
        } else {
            Some(label)
        }
    }
}

/// Only the automatic option contributes paired aspect-specific definitions.
fn automatic_aspect(trees: &BTreeMap<String, String>, [w, h]: [i32; 2]) -> Option<&'static str> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let aspect = f64::from(w) / f64::from(h);
    [("16x9", 16. / 9.), ("16x10", 16. / 10.), ("4x3", 4. / 3.)]
        .into_iter()
        .filter(|(id, _)| trees.contains_key(&format!("1playerhud.{id}"))
            && trees.contains_key(&format!("hudtransforms.{id}")))
        .min_by(|a, b| (a.1 - aspect).abs().total_cmp(&(b.1 - aspect).abs()))
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_choice_survives_restart() {
        // Each child has fresh process-wide locale state, just like a new launch.
        const TEST: &str = "hud_model2::catalog::tests::language_choice_survives_restart";
        if let Some(dir) = std::env::var_os("BFE_TEST_LANGUAGE_DIR") {
            init_language_preference(Path::new(&dir));
            let expected = std::env::var("BFE_TEST_LANGUAGE_BEFORE").unwrap();
            // A player without a saved choice keeps English. Only the question asks the system.
            if !Path::new(&dir).join("text-language").exists() {
                assert_eq!(message_locale().as_deref(), Some("en"));
                crate::hud_model2::language::suggest_system_language();
                assert!(!Path::new(&dir).join("text-language").exists());
            }
            assert_eq!(message_locale().as_deref(), Some(expected.as_str()));
            let after = std::env::var("BFE_TEST_LANGUAGE_AFTER").unwrap();
            use crate::hud_model2::language;
            language::save(language::available().find(|l| l.code() == after).unwrap()).unwrap();
            assert_eq!(message_locale().as_deref(), Some(after.as_str()));
            return;
        }
        let dir = std::env::temp_dir().join(format!("bfe-locale-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Exercise the real Linux provider without changing the parent process's locale.
        // Other platforms use OS preferences, so give the first child a known saved value.
        #[cfg(not(target_os = "linux"))]
        std::fs::write(dir.join("text-language"), "de").unwrap();
        for (before, after) in [("de", "en"), ("en", "fr"), ("fr", "de"), ("de", "en")] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", TEST])
                .env("LANGUAGE", "zz:de_AT.UTF-8:fr")
                .env_remove("LC_ALL").env_remove("LC_MESSAGES").env("LANG", "es_ES.UTF-8")
                .env("BFE_TEST_LANGUAGE_DIR", &dir)
                .env("BFE_TEST_LANGUAGE_BEFORE", before)
                .env("BFE_TEST_LANGUAGE_AFTER", after)
                .output().unwrap();
            let said = String::from_utf8_lossy(&result.stdout);
            // The child's output is captured (it would land inside this program's own lines) and must
            // show exactly its one test passing: a filter that matched nothing would pass as well.
            assert!(result.status.success() && said.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
                    "{said}{}", String::from_utf8_lossy(&result.stderr));
        }
        std::fs::remove_file(dir.join("text-language")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_text_only_overlay_can_translate_a_split_world_without_the_library_trees() {
        let root = std::env::temp_dir().join(format!("bfe-menu-languages-{}", std::process::id()));
        let hud = root.join("common/hud");
        std::fs::create_dir_all(&hud).unwrap();
        std::fs::write(hud.join("presentation.json"), br#"{"languages":{
            "french":"fr.json","english":"en.json","italian":"library.json"}}"#).unwrap();
        let title = text_id("mapname.name.bay");
        let help = text_id("bay.help");
        for (file, label, line) in [("fr.json", "Baie d’été", "  "), ("en.json", "Bay", "Hold the tide")] {
            let table = BTreeMap::from([(format!("{title:08x}"), label), (format!("{help:08x}"), line)]);
            std::fs::write(hud.join(file), serde_json::to_vec(&table).unwrap()).unwrap();
        }
        let catalog = Catalog::open_languages(&root, "fr_CA").unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(catalog.localized("mapname.name.bay"), Some("Baie d’été"));
        assert_eq!(catalog.localized("bay.help"), Some("Hold the tide"));
    }

    #[test]
    fn wording_ambiguous_descriptions_and_broken_tables_fall_back() {
        let root = std::env::temp_dir().join(format!("bfe-description-pairs-{}", std::process::id()));
        let hud = root.join("common/hud");
        std::fs::create_dir_all(&hud).unwrap();
        for (file, contents) in [
            ("presentation.json", r#"{"languages":{"english":"en.json","french":"fr.json","italian":"it.json"}}"#),
            ("en.json", r#"{"1":"Bay\nRow.","2":"Row.","3":"Cove\nGo."}"#),
            ("fr.json", r#"{"1":"Baie\nRamez.","2":"Rangée.","3":"Crique\nAllez."}"#),
            ("it.json", "{"),
        ] { std::fs::write(hud.join(file), contents).unwrap(); }
        let [fr, it, es] = Catalog::menu_translations(&root, ["fr", "it", "es"]).unwrap();
        std::fs::write(hud.join("en.json"), "{").unwrap();
        assert!(Catalog::menu_translations(&root, ["fr"]).is_err());
        std::fs::remove_dir_all(root).unwrap();
        assert!(it.descriptions.is_empty() && es.descriptions.is_empty());
        assert_eq!(fr.descriptions["Go."], "Allez.");
        assert_eq!(fr.descriptions["Row."], "Ramez.");
        assert_eq!(fr.captions["Row."], "Rangée.");
    }

    #[test]
    fn menu_text_uses_prepared_ids_and_skips_ambiguous_labels() {
        let root = std::env::temp_dir().join(format!("bfe-text-pairs-{}", std::process::id()));
        let hud = root.join("common/hud");
        std::fs::create_dir_all(&hud).unwrap();
        for (file, contents) in [
            ("presentation.json", r#"{"languages":{"english":"en.json","french":"fr.json"}}"#),
            ("en.json", r#"{"1":"Sample A","2":"Sample B","3":"Sample B","4":"Bay\r\nHold the tide.\r\n","5":"Cove\nRow."}"#),
            ("fr.json", r#"{"1":"Exemple A","2":"B1","3":"B2","4":"Baie\nTenez la marée.","5":"Crique"}"#),
        ] { std::fs::write(hud.join(file), contents).unwrap(); }
        let [fr, de] = Catalog::menu_translations(&root, ["fr", "de"]).unwrap();
        assert_eq!(fr.captions.get("Sample A").map(String::as_str), Some("Exemple A"));
        assert_eq!(fr.captions.get("SAMPLE A").map(String::as_str), Some("EXEMPLE A"));
        assert!(!fr.captions.contains_key("Sample B"));
        assert_eq!(fr.descriptions.get("Hold the tide.").map(String::as_str), Some("Tenez la marée."));
        assert!(!fr.descriptions.contains_key("Row."), "a translation without a line below its title says nothing of it");
        assert!(de.captions.is_empty() && de.descriptions.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires prepared Battlefront II content in BFE_SWBF2_PREPARED"]
    fn every_prepared_map_description_has_its_translations() {
        let root = std::path::PathBuf::from(
            std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED to run this test"),
        );
        let english = Catalog::open_languages(&root, "english").unwrap();
        let codes = ["de", "fr", "es", "it"];
        let tables = Catalog::menu_translations(&root, codes).unwrap();
        let (mut checked, mut missing) = (0, Vec::new());
        for map in std::fs::read_dir(root.join("maps")).unwrap().flatten() {
            let map = map.file_name().into_string().unwrap();
            let Some(line) = english.localized(&format!("mapname.description.{map}")).and_then(below_title) else { continue };
            checked += 1;
            missing.extend(codes.iter().zip(&tables).filter(|(_, table)| !table.descriptions.contains_key(&line)).map(|(code, _)| format!("{map} {code}")));
        }
        assert!(checked > 15 && missing.is_empty(), "{checked} maps, without a translation: {missing:?}");
    }

    #[test]
    fn automatic_layout_needs_both_trees_and_explicit_layouts_stay_fixed() {
        let mut trees = BTreeMap::from([("1playerhud".into(), "fixed".into())]);
        assert_eq!(automatic_aspect(&trees, [1024, 768]), None);
        for id in ["16x9", "4x3", "16x10"] {
            for name in ["1playerhud", "hudtransforms"] {
                trees.insert(format!("{name}.{id}"), String::new());
            }
        }
        assert_eq!(automatic_aspect(&trees, [1024, 768]), Some("4x3"));
        assert_eq!(automatic_aspect(&trees, [1920, 1200]), Some("16x10"));
        assert_eq!(automatic_aspect(&trees, [3440, 1440]), Some("16x9"));
        trees.remove("hudtransforms.16x10");
        assert_eq!(automatic_aspect(&trees, [1920, 1200]), Some("16x9"));
    }

    #[test]
    fn a_loadout_picture_can_use_the_other_triggers_mesh_binding() {
        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(
            br#"{"file":"1playerhud","entries":[]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[{"name":"TransformNameMesh","values":["group"],"children":[
                {"name":"EventOutput","values":["player1.weapon1.mesh"]},
                {"name":"NameMesh","values":["pen","ink"]}]}]}"#.as_slice(),
        ).unwrap();
        catalog.meshes.insert("ink".into(), "nib".into());
        catalog.textures.insert("nib".into(), "nib.png".into());
        catalog.textures.insert("paper".into(), "paper.png".into());
        assert_eq!(catalog.loadout_picture("PEN", "paper", false), Some((Path::new("nib.png"), None)));
        assert_eq!(catalog.loadout_picture("missing", "paper", true), Some((Path::new("paper.png"), None)));
        assert!(catalog.loadout_picture("missing", "", false).is_none());
    }

    #[test]
    fn switching_tables_keeps_prepared_wording_and_per_key_fallbacks() {
        let mut catalog = Catalog {
            languages: vec![
                [(text_id("unit"), "Scout".into()), (text_id("mission"), "A long mission description.".into())].into(),
                [(text_id("unit"), "Éclaireur".into())].into(),
            ],
            table_names: vec!["english".into(), "french".into()],
            ..Default::default()
        };
        for (code, unit) in [("fr", "Éclaireur"), ("zh-Hant", "Scout"), ("en", "Scout"), ("fr", "Éclaireur")] {
            catalog.select_language(code);
            assert_eq!(catalog.selected_language(), code);
            assert_eq!(catalog.localized("unit"), Some(unit));
            assert_eq!(catalog.localized("mission"), Some("A long mission description."));
            assert_eq!(catalog.preferred("mission").is_some(), code == "en");
        }
    }

    /// The game's files write "Tank Buster" where the catalogues have the scoreboard's capitals. A
    /// language the files do not have takes the catalogue's words, one they have keeps theirs.
    #[test]
    fn a_language_the_games_files_lack_takes_the_catalogues_words() {
        use crate::hud_model2::language;
        let awards = ["Tank Buster", "Killing Spree", "Camper", "Survivalist", "Traitor", "Public Enemy", "Bantha Fodder", "Dead Eye"];
        for lang in language::available().filter(|lang| lang.code() != "en") {
            let english = awards.iter().chain(&["Capture all the Command Posts"]).map(|text| (text_id(text), text.to_string())).collect();
            let mut catalog = Catalog {
                languages: vec![english, [(text_id("Camper"), "The files' own word".into())].into()],
                table_names: vec!["english".into(), "german".into()],
                ..Default::default()
            };
            catalog.select_language(lang.code());
            for text in awards {
                let shown = catalog.localized_in(lang, text).unwrap();
                if lang.code() == "de" && text == "Camper" { assert_eq!(shown, "The files' own word"); continue; }
                assert_eq!(bfe_family::casing::uppercase(shown, lang.code()), lang.lookup(&text.to_uppercase()).unwrap().to_uppercase(), "{}", lang.code());
            }
            catalog.set_mission(true, "kam1", "con");
            assert_ne!(catalog.objective_in(lang, "Capture all the Command Posts"), "Capture all the Command Posts", "{}", lang.code());
        }
    }

    #[test]
    fn authored_lines_do_not_inherit_mode_objectives() {
        let lang = super::super::language::available().find(|lang| lang.code() == "de").unwrap();
        let keys = ["level.kamino1.objectives.campaign.1", "level.custom.objectives.1", "label"];
        let mut catalog = Catalog {
            languages: vec![keys.map(|key| (text_id(key), "Survive".into())).into()],
            table_names: vec!["english".into()],
            ..Default::default()
        };
        catalog.select_language(lang.code());
        for (library, map, mode) in [(true, "kam1", "c"), (false, "kam1", "con"), (true, "custom", "con")] {
            catalog.set_mission(library, map, mode);
            for key in keys {
                assert_eq!(catalog.localized_in(lang, key), Some("Survive"), "{key}");
                assert_eq!(catalog.objective_in(lang, key), "Survive", "{key}");
            }
            assert_eq!(catalog.objective_in(lang, "SPACE"), "SPACE");
        }
        catalog.set_mission(true, "kam1", "con");
        assert_eq!(catalog.localized_in(lang, "label"), Some("Survive"));
    }

    #[test]
    fn fallback_applies_per_string_and_accepts_a_prepared_id() {
        let catalog = Catalog {
            layout: Layout::default(),
            tooltip_rows: None,
            textures: Default::default(),
            meshes: Default::default(),
            bounds: Default::default(),
            laid: Default::default(),
            language: String::new(),
            languages: vec![
                [(text_id("loom.row"), "Trame".into())].into(),
                [(text_id("loom.edge"), "Hem".into())].into(),
            ],
            ..Default::default()
        };
        assert_eq!(catalog.localized("LOOM.row"), Some("Trame"));
        assert_eq!(
            catalog.localized(&format!("{:08x}", text_id("loom.edge"))),
            Some("Hem")
        );
        assert_eq!(locale("DE_ch"), "german-ch");
    }
}

#[cfg(test)]
#[test]
fn a_child_is_found_through_an_uncanonical_root_spelling() {
    let root = std::env::temp_dir().join(format!("bfe-hud-root-{}", std::process::id()));
    std::fs::create_dir_all(root.join("common")).unwrap();
    std::fs::write(root.join("common/zz.json"), "{}").unwrap();
    let dotted = root.join(".");
    let found = child(&dotted, "common/zz.json").unwrap();
    assert_eq!(found, root.join("common/zz.json").canonicalize().unwrap());
    assert!(child(&dotted, "../outside.json").is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(all(unix, test))]
#[test]
fn a_fifo_is_rejected_before_opening_the_interface_file() {
    let root = std::env::temp_dir().join(format!("bfe-hud-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let fifo = root.join("viewport");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let value = child(&root, "viewport");
    std::fs::remove_dir_all(root).unwrap();
    assert!(value.is_err());
}

#[cfg(all(unix, test))]
#[test]
fn child_accepts_a_symlinked_family_root_and_still_rejects_escapes() {
    let base = std::env::temp_dir().join(format!("bfe-hud-symlink-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let real = base.join("real");
    let common = real.join("common");
    std::fs::create_dir_all(&common).unwrap();
    let inside = common.join("common.json");
    std::fs::write(&inside, b"{}").unwrap();
    let outside = base.join("outside.json");
    std::fs::write(&outside, b"{}").unwrap();
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    std::os::unix::fs::symlink(&outside, common.join("escape.json")).unwrap();

    let resolved = child(&alias, "common/common.json");
    let escaped = child(&alias, "common/escape.json");
    let expected = inside.canonicalize().unwrap();
    std::fs::remove_dir_all(&base).unwrap();

    assert_eq!(resolved.unwrap(), expected);
    assert!(escaped.unwrap_err().contains("outside family root"));
}
