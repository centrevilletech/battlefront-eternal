//! The typefaces. The small ones are part of the program. The collection for Chinese,
//! Japanese and Korean is a file of the package, mapped into memory when a text first has
//! such a character: the system reads only the pages its glyphs are on.
use fontique::{Attributes, Blob, Collection, CollectionOptions, QueryFamily, QueryStatus, SourceCache};
use std::path::PathBuf;
use std::sync::OnceLock;

macro_rules! font {
    ($name:literal) => {
        include_bytes!(concat!("../../bfe-client/assets/fonts/", $name, ".ttf"))
    };
}

/// Saira by weight: Latin.
pub static SAIRA: [(u16, &[u8]); 6] = [
    (400, font!("saira-400")), (500, font!("saira-500")), (600, font!("saira-600")),
    (700, font!("saira-700")), (800, font!("saira-800-normal")), (900, font!("saira-900")),
];
/// Exo 2 by weight (Cyrillic, rare Latin letters), then Chakra Petch (Thai).
pub static SMALL: [(u16, &[u8]); 10] = [
    (400, font!("exo2-400")), (500, font!("exo2-500")), (600, font!("exo2-600")),
    (700, font!("exo2-700")), (800, font!("exo2-800")), (900, font!("exo2-900")),
    (400, font!("chakra-petch-400")), (500, font!("chakra-petch-500")),
    (600, font!("chakra-petch-600")), (700, font!("chakra-petch-700")),
];
pub const SMALL_FAMILIES: [&str; 2] = ["Exo 2", "Chakra Petch"];
const EXO2: usize = 6;
const CJK_FILE: &str = "noto-sans-cjk.ttc";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Face {
    Saira(u8),
    Small(u8),
    Cjk(u8),
}

impl Face {
    /// The faces that have `ch`, the one to draw it in first.
    pub fn of(ch: char, weight: u16) -> [Option<Self>; 3] {
        let nearest = |list: &[(u16, &[u8])]| {
            (0..list.len()).min_by_key(|&i| list[i].0.abs_diff(weight)).unwrap_or(0) as u8
        };
        let small = match u32::from(ch) {
            ..0x400 | 0x1e00..0x3000 => Self::Saira(nearest(&SAIRA)),
            0xe00..0xe80 => Self::Small(nearest(&SMALL[EXO2..]) + EXO2 as u8),
            _ => Self::Small(nearest(&SMALL[..EXO2])),
        };
        let rare = Self::Small(nearest(&SMALL[..EXO2]));
        let cjk = Self::Cjk(cjk_face());
        let has = |face: Self| Some(face).filter(|f| f.has(ch));
        if u32::from(ch) >= 0x2e80 {
            return [has(cjk), None, None];
        }
        match [has(small), has(rare)] {
            // The collection is not opened for a letter another face has.
            [None, None] => [has(cjk), None, None],
            [first, second] => [first, second, None],
        }
    }
    pub fn data(self) -> Option<(&'static [u8], u32)> {
        match self {
            Self::Saira(i) => Some((SAIRA[i as usize].1, 0)),
            Self::Small(i) => Some((SMALL[i as usize].1, 0)),
            Self::Cjk(i) => cjk().map(|blob| (blob.data(), u32::from(i))),
        }
    }
    pub fn font(self) -> Option<swash::FontRef<'static>> {
        let (data, index) = self.data()?;
        swash::FontRef::from_index(data, index as usize)
    }
    pub fn has(self, ch: char) -> bool {
        self.font().is_some_and(|f| f.charmap().map(ch) != 0)
    }
}

// The collection's order is Japanese, Korean, Simplified, Traditional.
fn cjk_face() -> u8 {
    match crate::language() {
        "ja" => 0,
        "ko" => 1,
        "zh-Hant" => 3,
        _ => 2,
    }
}

/// The collection's family with the display language's forms.
pub fn cjk_family() -> &'static str {
    FAMILIES[cjk_face() as usize]
}
const FAMILIES: [&str; 4] = [
    "Noto Sans CJK JP", "Noto Sans CJK KR", "Noto Sans CJK SC", "Noto Sans CJK TC",
];

/// Where this copy of the game keeps the collection.
pub fn cjk_file() -> Option<PathBuf> {
    let mut places = Vec::new();
    places.extend(std::env::var_os("BFE_FONTS").map(PathBuf::from));
    if let Some(folder) = std::env::current_exe().ok().as_deref().and_then(|exe| exe.parent()) {
        places.push(folder.join("resources/fonts"));
        places.push(folder.join("../Resources/fonts"));
    }
    // A build in the source tree: `cargo run` from the checkout, `cargo test` from a crate.
    if cfg!(debug_assertions) {
        places.extend(["rust/bfe-client/assets/fonts", "../bfe-client/assets/fonts"].map(PathBuf::from));
    }
    places.into_iter().map(|p| p.join(CJK_FILE)).find(|p| p.is_file())
}

/// The mapped collection, or none when the file is missing from this copy.
pub fn cjk() -> Option<&'static Blob<u8>> {
    static BLOB: OnceLock<Option<Blob<u8>>> = OnceLock::new();
    BLOB.get_or_init(|| {
        let Some(path) = cjk_file() else {
            eprintln!("text: {CJK_FILE} is missing; install the game again to see Chinese, Japanese and Korean");
            return None;
        };
        let mut fonts = Collection::new(CollectionOptions { shared: false, system_fonts: false });
        fonts.load_fonts_from_paths([&path]);
        // The HUD addresses all four regions by index. A broken face can leave the
        // first family readable while the collection can no longer supply the others.
        if FAMILIES.iter().any(|name| fonts.family_id(name).is_none()) {
            eprintln!("text: {} is damaged; install the game again to see Chinese, Japanese and Korean", path.display());
            return None;
        }
        let mut cache = SourceCache::default();
        let mut query = fonts.query(&mut cache);
        query.set_families([QueryFamily::Named(FAMILIES[0])]);
        query.set_attributes(Attributes::default());
        let mut found = None;
        query.matches_with(|font| {
            found = Some(font.blob.clone());
            QueryStatus::Stop
        });
        if found.is_none() {
            eprintln!("text: {} is damaged; install the game again to see Chinese, Japanese and Korean", path.display());
        }
        found
    })
    .as_ref()
}
