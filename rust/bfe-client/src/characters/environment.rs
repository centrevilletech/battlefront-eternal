//! The active actor's optional six-face maps, independent of diffuse overrides.
use bfe_content_native::textures::Library;

#[derive(serde::Deserialize)]
struct Reflections {
    version: u32,
    parts: Vec<Option<Binding>>,
}

#[derive(serde::Deserialize)]
struct Binding {
    atlas: Option<String>,
}

/// Older installs and missing optional surfaces keep ordinary specular lighting.
pub(super) fn load(library: &mut Library, stem: &str, count: usize) -> Vec<Option<usize>> {
    let Some((dir, _)) = stem.rsplit_once('/') else { return Vec::new() };
    let Some(data) = library.path(&format!("{stem}.env.json")).ok()
        .and_then(|path| bfe_content::files::read_file(&path, 1 << 20).ok())
    else { return Vec::new() };
    let Ok(sidecar) = serde_json::from_slice::<Reflections>(&data) else { return Vec::new() };
    if sidecar.version != 1 || sidecar.parts.len() != count {
        return Vec::new();
    }
    sidecar.parts.into_iter().map(|part| library.reflection(dir, &part?.atlas?)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn actor_reflection_follows_the_selected_stem_and_rejects_incomplete_overrides() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skins/pack/actors");
        fs::create_dir_all(&dir).unwrap();
        let stem = "skins/pack/actors/alternate";
        let valid = format!("env-{}.png", "a".repeat(64));
        let invalid = format!("env-{}.png", "b".repeat(64));
        for (name, height) in [(&valid, 2), (&invalid, 1)] {
            let file = fs::File::create(dir.join(name)).unwrap();
            let mut encoder = png::Encoder::new(file, 3, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.write_header().unwrap().write_image_data(&vec![255; 12 * height as usize]).unwrap();
        }
        let mut library = Library::new(root.path(), false, 128, 0).unwrap();
        let write = |version| {
            let data = json!({"version": version, "parts": [
                null, {"atlas":valid}, {"atlas":invalid}, {"atlas":format!("../actors/{valid}")}, {"slot3":"missing"}
            ]});
            fs::write(dir.join("alternate.env.json"), data.to_string()).unwrap();
        };
        assert!(load(&mut library, stem, 5).is_empty());
        write(2);
        assert!(load(&mut library, stem, 5).is_empty());
        write(1);
        assert!(load(&mut library, stem, 4).is_empty());
        assert_eq!(load(&mut library, stem, 5), [None, Some(0), None, None, None]);
    }
}
