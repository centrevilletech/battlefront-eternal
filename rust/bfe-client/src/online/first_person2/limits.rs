use super::{parse_usize_bound, Value, MAX_INDICES_PER_PART, MAX_PARTS_PER_RIG, MAX_VERTICES_PER_PART};
use bfe_content_native::textures::Library;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;

pub(super) struct Budget {
    bytes: usize,
    texels: usize,
    textures_left: usize,
    reflections: HashMap<String, Option<[u32; 2]>>,
}

impl Budget {
    pub fn new() -> Self {
        Self {
            bytes: 192 << 20,
            texels: 32 << 20,
            textures_left: 256,
            reflections: HashMap::new(),
        }
    }

    pub fn spend(&mut self, size: usize) -> Result<(), String> {
        self.bytes = self
            .bytes
            .checked_sub(size)
            .ok_or("first-person: aggregate resource budget exceeded")?;
        Ok(())
    }

    fn open(&self, library: &Library, name: &str, max: usize) -> Result<(File, usize), String> {
        if name.contains(['?', ':', '\\'])
            || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err("first-person: invalid resource path".into());
        }
        let path = library.path(&format!("firstperson/{name}"))?;
        let info = std::fs::metadata(&path).map_err(|e| format!("first-person {name}: {e}"))?;
        let size = usize::try_from(info.len())
            .map_err(|_| format!("first-person {name}: invalid file type or size"))?;
        if !info.is_file() || size > max.min(self.bytes) {
            return Err(format!("first-person {name}: invalid file type or size"));
        }
        Ok((
            File::open(path).map_err(|e| format!("first-person {name}: {e}"))?,
            size,
        ))
    }

    pub fn read(&mut self, library: &Library, name: &str, max: usize) -> Result<Vec<u8>, String> {
        let (mut file, size) = self.open(library, name, max)?;
        self.spend(size)?;
        let mut bytes = Vec::with_capacity(size);
        let mut chunk = [0u8; 8192];
        loop {
            let n = file.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if bytes.len().saturating_add(n) > size {
                return Err(format!("first-person {name}: file size changed"));
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        if bytes.len() != size {
            return Err(format!("first-person {name}: file size changed"));
        }
        Ok(bytes)
    }

    pub fn texture(&mut self, library: &Library, name: &str) -> Result<[u32; 2], String> {
        if self.textures_left == 0 {
            return Err("first-person: too many textures".into());
        }
        let (mut file, size) = self.open(library, name, 16 << 20)?;
        let mut header = [0; 24];
        file.read_exact(&mut header).map_err(|e| e.to_string())?;
        let width = u32::from_be_bytes(header[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(header[20..24].try_into().unwrap());
        if &header[..8] != b"\x89PNG\r\n\x1a\n"
            || &header[12..16] != b"IHDR"
            || !(1..=4096).contains(&width)
            || !(1..=4096).contains(&height)
        {
            return Err(format!("first-person: invalid PNG dimensions in {name}"));
        }
        self.texels = self
            .texels
            .checked_sub(width as usize * height as usize)
            .ok_or("first-person: texture pixel budget exceeded")?;
        self.spend(size)?;
        self.textures_left -= 1;
        Ok([width, height])
    }

    pub fn cockpit_texture(&mut self, library: &mut Library, name: &str) -> Result<usize, String> {
        // Check the source before allocating, then verify the actual library
        // image as well. The library may resolve a compressed twin.
        let expected = self.texture(library, name)?;
        let id = library.load(&format!("firstperson/{name}"))?;
        let image = &library.images[id];
        if expected != [image.width, image.height] {
            return Err(format!("first-person: cockpit texture dimensions changed for {name}"));
        }
        Ok(id)
    }

    /// Charge optional atlases once per budget, and only when an admitted rig uses them.
    pub fn bind_reflections(
        &mut self, library: &mut Library, manifest: &Value, parts: &mut [super::PreparedPart],
    ) -> Result<(), String> {
        for part in parts {
            let Some(name) = part.material.record["material"]["environmentAtlas"].as_str() else { continue };
            let Some(path) = manifest["textures"][name].as_str().filter(|s| s.starts_with("reflections/")) else {
                continue;
            };
            let expected = match self.reflections.get(path) {
                Some(size) => *size,
                None => {
                    let size = self.texture(library, path).ok();
                    self.reflections.insert(path.to_owned(), size);
                    size
                }
            };
            let Some(expected) = expected else { continue };
            part.material.bind_reflection(library, &|_| Some(format!("firstperson/{path}")));
            if let Some(id) = part.material.environment() {
                let image = &library.images[id];
                if expected != [image.width, image.height] {
                    return Err(format!("first-person: reflection dimensions changed for {path}"));
                }
            }
        }
        Ok(())
    }

    pub fn rig(&mut self, rig: &Value) -> Result<(), String> {
        let parts = rig["parts"]
            .as_array()
            .filter(|p| p.len() <= MAX_PARTS_PER_RIG)
            .ok_or("first-person: invalid rig parts")?;
        if rig["version"].as_f64() != Some(2.0) || rig["stride"].as_f64() != Some(32.0) {
            return Err("first-person: unsupported rig format".into());
        }
        for part in parts {
            let v = parse_usize_bound(&part["vertexCount"], MAX_VERTICES_PER_PART, "vertex count")?;
            let i = parse_usize_bound(&part["indexCount"], MAX_INDICES_PER_PART, "index count")?;
            let stride = if part.get("joints").is_some() { 56 } else { 32 };
            self.spend(v * stride + i * 4)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cockpit_textures_have_an_independent_limit_and_match_the_decoded_image() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("firstperson");
        std::fs::create_dir(&dir).unwrap();
        {
            let mut encoder = png::Encoder::new(File::create(dir.join("panel.png")).unwrap(), 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.write_header().unwrap().write_image_data(&[255; 8]).unwrap();
        }
        let mut library = Library::new(temp.path(), false, 4096, 0).unwrap();
        let mut arms = Budget::new();
        let mut cockpit = Budget { texels: 2, ..Budget::new() };
        let id = cockpit.cockpit_texture(&mut library, "panel.png").unwrap();
        assert!(cockpit.cockpit_texture(&mut library, "panel.png").unwrap_err().contains("pixel budget"));
        assert_eq!(arms.texture(&library, "panel.png").unwrap(), [2, 1]);

        // Simulate a cached compressed twin whose size differs from the PNG.
        library.images[id].width = 3;
        let error = Budget::new().cockpit_texture(&mut library, "panel.png").unwrap_err();
        assert!(error.contains("dimensions changed"));
    }

    #[test]
    fn parts_referencing_the_same_buffer_still_spend_the_geometry_budget() {
        let mut budget = Budget {
            bytes: 129,
            texels: 1,
            ..Budget::new()
        };
        let rig = serde_json::json!({"version":2,"stride":32,"parts":[{"vertexCount":3,"indexCount":3}]});
        assert!(budget.rig(&rig).is_ok());
        assert!(budget.rig(&rig).is_err());
    }
}
