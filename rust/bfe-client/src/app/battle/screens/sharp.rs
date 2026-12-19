//! The Enhanced 2005 reticle's sharp pictures. The reticle's own pieces (its arcs, their
//! outline, the centre mark, the hit marks) are flat HUD models: their triangles come from the
//! optional reticles pack (`reticles/shapes.json`, written from the player's own copy in the
//! frame of each model's prepared picture). The bitmaps drawn with them (the rings' segments, the
//! lock-on corners, the scopes) are traced from the player's own prepared pictures
//! (`bfe_vectorize`). Each is made at the exact screen size the HUD asks for, after the frame that
//! asked, and kept for the battle; until it is made, and for any picture without outlines, the
//! HUD draws its own texture. Nothing derived from the game's art is shipped.
use bfe_render::hud_model::{Motion, LIVELY};
use bfe_vectorize::{Layer, Vectors, MAX_SIDE, UNIT};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

/// Most pictures made after one frame; the rest wait for the next.
const PER_FRAME: usize = 4;
/// Most pictures kept (their sizes change only with the window or the interface's scale).
const MOST: usize = 96;
/// The largest prepared picture read for outlines.
const MOST_BYTES: usize = 16 << 20;

/// One model's outlines as the pack gives them: its prepared picture's size and its triangles in
/// that picture's pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shape {
    pub size: [u32; 2],
    pub triangles: Vec<[f64; 6]>,
}

#[derive(Default)]
pub struct SharpArt {
    /// Each picture's prepared file, by the name the HUD draws it under.
    sources: HashMap<String, PathBuf>,
    /// The models' outlines from the reticles pack, by picture name.
    shapes: HashMap<String, Shape>,
    /// Outlines made so far; None keeps that picture's own texture.
    vectors: HashMap<String, Option<Vectors>>,
    /// Pictures made: name, screen pixels, the asset the HUD draws.
    made: Vec<(String, [u32; 2], u32)>,
    /// Pictures asked for and not made yet.
    wants: Vec<(String, [u32; 2])>,
}

/// The reticle's motion (developer switch `BFE_RETICLE_MOTION=subtle|lively|bouncy|off`, lively
/// unless set), as the 2004 reticle's.
pub fn motion_from_env() -> Option<Motion> {
    match std::env::var("BFE_RETICLE_MOTION").as_deref() {
        Ok("off") => None,
        Ok(name) => Some(Motion::named(name).unwrap_or(LIVELY)),
        Err(_) => Some(LIVELY),
    }
}

/// The developer switch `BFE_RETICLE_DEMO` for stills and films of the 2005 reticle, as for the
/// 2004 one: `none|enemy|friend` holds the aim's relation; `SECONDS` cycles it (nothing, enemy,
/// friend, enemy, nothing) with a hit at the start of each cycle and a critical hit every other.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Demo {
    #[default]
    Off,
    Hold(bfe_battle_ui::battle2::AimRelation),
    Cycle(f64),
}

impl Demo {
    pub fn from_env() -> Self {
        use bfe_battle_ui::battle2::AimRelation;
        match std::env::var("BFE_RETICLE_DEMO").as_deref() {
            Ok("none") => Self::Hold(AimRelation::None),
            Ok("enemy") => Self::Hold(AimRelation::Enemy),
            Ok("friend") => Self::Hold(AimRelation::Friendly),
            Ok(seconds) => seconds.parse::<f64>().ok().filter(|s| *s > 0.).map_or(Self::Off, Self::Cycle),
            Err(_) => Self::Off,
        }
    }

    /// The aim this frame shows at battle tick `tick`.
    pub fn apply<'a>(&self, aim: bfe_battle_ui::battle2::Aim<'a>, tick: u32) -> bfe_battle_ui::battle2::Aim<'a> {
        use bfe_battle_ui::battle2::{AimRelation, HitMarker};
        match *self {
            Self::Off => aim,
            Self::Hold(relation) => bfe_battle_ui::battle2::Aim { relation, ..aim },
            Self::Cycle(seconds) => {
                let step = (f64::from(tick) / 60. / seconds) as u32;
                let relation = [AimRelation::None, AimRelation::Enemy, AimRelation::Friendly, AimRelation::Enemy, AimRelation::None][(step % 5) as usize];
                let cycle = step / 5;
                let start = (f64::from(cycle) * 5. * seconds * 60.) as u32;
                let hit = Some(HitMarker { relation: AimRelation::Enemy, tick: start, critical: cycle % 2 == 1 });
                bfe_battle_ui::battle2::Aim { relation, hit, ..aim }
            }
        }
    }
}

/// The pack's shapes, by picture name; none without the pack (a library prepared before it, until
/// the menu's background run writes it) or from a file that cannot be read. The pack is the
/// library's: a picture an enabled mod changed has no shape, and the HUD draws the mod's own.
pub fn read_shapes(root: &Path) -> HashMap<String, Shape> {
    let Ok(path) = bfe_render::hud_model2::catalog::child(root, "reticles/shapes.json") else {
        return HashMap::new();
    };
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&path).and_then(|f| f.take((16 << 20) + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() > MOST_BYTES {
        return HashMap::new();
    }
    let mut shapes = parse_shapes(&bytes);
    let changes = bfe_content::mods_changes::ModChanges::read(root);
    shapes.retain(|name, _| {
        let own = changes.picture(name);
        if own {
            crate::online::mod_look("reticle", name);
        }
        !own
    });
    shapes
}

fn parse_shapes(bytes: &[u8]) -> HashMap<String, Shape> {
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return HashMap::new();
    };
    let mut shapes = HashMap::new();
    for (name, shape) in doc["shapes"].as_object().into_iter().flatten() {
        let size = shape["size"].as_array().and_then(|s| {
            let w = u32::try_from(s.first()?.as_u64()?).ok()?;
            let h = u32::try_from(s.get(1)?.as_u64()?).ok()?;
            (3..=MAX_SIDE).contains(&w).then_some(())?;
            (3..=MAX_SIDE).contains(&h).then_some([w, h])
        });
        let triangles: Option<Vec<[f64; 6]>> = shape["triangles"].as_array().map(|list| {
            list.iter()
                .take(4096)
                .filter_map(|t| {
                    let t = t.as_array()?;
                    let mut out = [0.; 6];
                    for (o, v) in out.iter_mut().zip(t) {
                        *o = v.as_f64().filter(|v| v.is_finite())?;
                    }
                    (t.len() == 6).then_some(out)
                })
                .collect()
        });
        if let (Some(size), Some(triangles)) = (size, triangles) {
            if !triangles.is_empty() {
                shapes.insert(name.clone(), Shape { size, triangles });
            }
        }
    }
    shapes
}

/// A model's outlines over its picture's inner frame (the picture less its one pixel margin, the
/// part the HUD draws), filled with `colour`: straight-edged curves the drawing reads as exact
/// coverage, every triangle turning the same way so that shared edges cancel.
pub fn outline_vectors(shape: &Shape, colour: [u8; 4]) -> Option<Vectors> {
    let width = shape.size[0].checked_sub(2)?;
    let height = shape.size[1].checked_sub(2)?;
    if width == 0 || height == 0 {
        return None;
    }
    let unit = f64::from(UNIT);
    let at = |x: f64, y: f64| [((x - 1.) * unit).round() as i32, ((y - 1.) * unit).round() as i32];
    let third = |a: [i32; 2], b: [i32; 2], k: i32| [a[0] + (b[0] - a[0]) * k / 3, a[1] + (b[1] - a[1]) * k / 3];
    let outlines = shape
        .triangles
        .iter()
        .map(|t| {
            let corners = [at(t[0], t[1]), at(t[2], t[3]), at(t[4], t[5])];
            (0..3)
                .map(|i| {
                    let (a, b) = (corners[i], corners[(i + 1) % 3]);
                    [a, third(a, b, 1), third(a, b, 2)]
                })
                .collect()
        })
        .collect();
    let paint = colour.repeat((width * height) as usize);
    Some(Vectors { width, height, layers: vec![Layer { outlines, paint }] })
}

fn read_picture(path: &Path) -> Option<bfe_render::texture_image::Image> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take((16 << 20) + 1).read_to_end(&mut bytes)).ok()?;
    if bytes.len() > MOST_BYTES {
        return None;
    }
    bfe_render::texture_image::decode_png(&bytes, MAX_SIDE).ok()
}

/// The colour of a picture's visible texels (the models are drawn in one colour and tinted).
fn visible_colour(rgba: &[u8]) -> [u8; 4] {
    let (mut sum, mut n) = ([0u32; 3], 0u32);
    let (pixels, _) = rgba.as_chunks::<4>();
    for px in pixels.iter().filter(|px| px[3] > 0) {
        for (s, v) in sum.iter_mut().zip(px) {
            *s += u32::from(*v);
        }
        n += 1;
    }
    if n == 0 {
        return [255; 4];
    }
    [(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]
}

impl SharpArt {
    /// The pictures of a battle: the HUD catalog's (name and prepared file) and the pack's shapes.
    pub fn new(sources: impl IntoIterator<Item = (String, PathBuf)>, shapes: HashMap<String, Shape>) -> Self {
        Self { sources: sources.into_iter().collect(), shapes, ..Self::default() }
    }

    /// A picture the HUD draws beside the catalog's (a scope).
    pub fn add_source(&mut self, name: &str, path: PathBuf) {
        self.sources.insert(name.to_owned(), path);
    }

    /// The asset of `name` made `pixels` in size, or 0 (noting it to be made) while there is none.
    pub fn wanted(&mut self, name: &str, pixels: [u32; 2]) -> u32 {
        if let Some(&(_, _, id)) = self.made.iter().find(|(n, p, _)| n == name && *p == pixels) {
            return id;
        }
        if matches!(self.vectors.get(name), Some(None)) {
            return 0;
        }
        if self.made.len() + self.wants.len() < MOST && !self.wants.iter().any(|(n, p)| n == name && *p == pixels) {
            self.wants.push((name.to_owned(), pixels));
        }
        0
    }

    /// The outlines of `name`, made once: a model's from the pack, a bitmap's traced from its
    /// prepared picture. None keeps its own texture.
    fn vectors(&mut self, name: &str) -> Option<&Vectors> {
        if !self.vectors.contains_key(name) {
            let made = match self.shapes.get(name) {
                Some(shape) => {
                    let colour = self.sources.get(name).and_then(|p| read_picture(p)).map_or([255; 4], |i| visible_colour(&i.rgba));
                    outline_vectors(shape, colour)
                }
                // A model's picture without the pack's outlines stays as prepared: tracing its hard edged
                // pixels would only give steps.
                None if name.starts_with("mesh.") => None,
                None => self.sources.get(name).and_then(|p| read_picture(p)).and_then(|image| {
                    let picture = bfe_vectorize::Picture { width: image.width, height: image.height, rgba: &image.rgba };
                    bfe_vectorize::vectorize(&picture).ok()
                }),
            };
            if made.is_none() {
                eprintln!("reticle vectors: {name} keeps its own picture");
            }
            self.vectors.insert(name.to_owned(), made);
        }
        self.vectors.get(name).and_then(Option::as_ref)
    }

    /// Makes the pictures asked for (a few per frame) and hands each to `upload` (width, height,
    /// straight RGBA), which returns the asset the HUD draws. Whether any was made.
    pub fn make(&mut self, mut upload: impl FnMut(u32, u32, &[u8]) -> Result<u32, String>) -> bool {
        if self.wants.is_empty() {
            return false;
        }
        let began = std::time::Instant::now();
        let take = self.wants.len().min(PER_FRAME);
        let wants: Vec<_> = self.wants.drain(..take).collect();
        let mut any = false;
        for (name, [w, h]) in wants {
            let Some(vectors) = self.vectors(&name) else { continue };
            let rgba = bfe_vectorize::render(vectors, w, h);
            match upload(w, h, &rgba) {
                Ok(id) => {
                    self.made.push((name, [w, h], id));
                    any = true;
                }
                Err(e) => {
                    eprintln!("reticle vectors: {name} keeps its own picture ({e})");
                    self.vectors.insert(name, None);
                }
            }
        }
        if any {
            eprintln!(
                "reticle vectors: {} pictures made, {:.1} ms",
                self.made.len(),
                began.elapsed().as_secs_f64() * 1000.
            );
        }
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A square model (two triangles, wound the same way) over a 10 by 10 picture: drawn at four
    // times its inner frame it fills the square exactly, edges included, and leaves the rest clear.
    #[test]
    fn a_models_outlines_fill_exactly_its_triangles_at_any_size() {
        let shape = Shape { size: [10, 10], triangles: vec![[3., 3., 7., 3., 7., 7.], [3., 3., 7., 7., 3., 7.]] };
        let vectors = outline_vectors(&shape, [255; 4]).unwrap();
        assert_eq!((vectors.width, vectors.height), (8, 8));
        let rgba = bfe_vectorize::render(&vectors, 32, 32);
        let alpha = |x: usize, y: usize| rgba[(y * 32 + x) * 4 + 3];
        // The square spans 2..6 of the inner frame: 8..24 at four times.
        assert_eq!(alpha(16, 16), 255);
        assert_eq!(alpha(8, 8), 255);
        assert_eq!(alpha(23, 23), 255);
        assert_eq!(alpha(7, 16), 0);
        assert_eq!(alpha(24, 16), 0);
        // No seam along the shared diagonal.
        assert!((8..24).all(|i| alpha(i, i) == 255));
    }

    #[test]
    fn the_pack_is_read_leniently_and_bounded() {
        let shapes = parse_shapes(br#"{"version":1,"shapes":{
            "mesh.a":{"size":[10,12],"triangles":[[1,1,5,1,5,5]]},
            "mesh.b":{"size":[1,12],"triangles":[[1,1,5,1,5,5]]},
            "mesh.c":{"size":[10,12],"triangles":[]},
            "mesh.d":{"size":[10,12],"triangles":[[1,1,5]]}}}"#);
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes["mesh.a"], Shape { size: [10, 12], triangles: vec![[1., 1., 5., 1., 5., 5.]] });
        assert!(parse_shapes(b"not json").is_empty());
    }

    #[test]
    fn a_picture_is_asked_for_once_and_then_drawn_from_its_asset() {
        let shape = Shape { size: [10, 10], triangles: vec![[3., 3., 7., 3., 7., 7.]] };
        let mut art = SharpArt::new([], HashMap::from([("mesh.r".to_owned(), shape)]));
        assert_eq!(art.wanted("mesh.r", [20, 20]), 0);
        assert_eq!(art.wanted("mesh.r", [20, 20]), 0);
        assert_eq!(art.wants.len(), 1);
        let mut uploads = 0;
        assert!(art.make(|w, h, rgba| {
            uploads += 1;
            assert_eq!((w, h), (20, 20));
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            // Both renderers upload these rows as given, with the top of the triangle first.
            let pixel = |x: usize, y: usize| &rgba[(y * 20 + x) * 4..][..4];
            assert_eq!(pixel(10, 6), &[255; 4]);
            assert_eq!(pixel(10, 13)[3], 0);
            Ok(77)
        }));
        assert_eq!(uploads, 1);
        assert_eq!(art.wanted("mesh.r", [20, 20]), 77);
        // A model without outlines in the pack keeps its own picture and is not asked for again.
        assert_eq!(art.wanted("mesh.other", [20, 20]), 0);
        assert!(!art.make(|_, _, _| unreachable!()));
        assert_eq!(art.wanted("mesh.other", [20, 20]), 0);
        assert!(art.wants.is_empty());
    }

    // A library without the pack, or with it cut off (a run stopped while it was written, a full
    // disk): the battle reads no shapes, makes no picture of a model, and draws each from its own.
    #[test]
    fn without_a_whole_pack_every_reticle_model_keeps_its_own_picture() {
        let root = std::env::temp_dir().join(format!("bfe-reticle-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("reticles")).unwrap();
        let pack = root.join("reticles").join("shapes.json");
        let whole: &[u8] = br#"{"version":1,"shapes":{"mesh.hud_main_reticule":{"size":[10,10],"triangles":[[3,3,7,3,7,7]]}}}"#;
        for (case, bytes) in [("absent", None), ("empty", Some(&b""[..])), ("cut", Some(&whole[..40])), ("whole", Some(whole))] {
            match bytes {
                Some(bytes) => std::fs::write(&pack, bytes).unwrap(),
                None => assert!(!pack.exists()),
            }
            let mut art = SharpArt::new([], read_shapes(&root));
            assert_eq!(art.wanted("mesh.hud_main_reticule", [40, 40]), 0);
            assert_eq!(art.make(|_, _, _| Ok(5)), case == "whole", "{case}");
            let drawn = art.wanted("mesh.hud_main_reticule", [40, 40]);
            assert_eq!(drawn, if case == "whole" { 5 } else { 0 }, "{case}: 0 keeps the model's own picture");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
