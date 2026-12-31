//! TextureLibrary.prepare/load without fetch, DOM images or a worker heap.
//! PNG, lossless WebP and KTX2 use the same Rust decoders and GPU format policy
//! as the client. The compressed twins are optional: one that is missing or
//! damaged, or a list of them that is, leaves its textures to their PNGs.
use bfe_render::texture_format::{Capabilities, Format};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

mod spelling;

/// A second consumer requires whole 4x4 base blocks and a complete
/// chain. Keep partial chains in RGBA so it can filter the missing tail.
pub const BLOCK_ALIGNED_MIPS: u32 = 1 << 7;

#[derive(Clone, Debug)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub level: u32,
    pub layer: u32,
    pub face: u32,
    pub offset: usize,
    pub length: usize,
}
pub struct Image {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub format: Format,
    pub premultiplied: bool,
    pub data: Vec<u8>,
    pub mips: Vec<Mip>,
}
// Samplers are separate descriptors: a repeated or clamped clone shares the
// decoded pixels, just as RenderResources separates Source and Texture.
#[derive(Clone, Copy, Debug)]
pub struct Sampler {
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub min_filter: u32,
    pub mag_filter: u32,
    pub anisotropy: f32,
    pub generate_mipmaps: bool,
}
impl Default for Sampler {
    fn default() -> Self {
        Self {
            wrap_s: glow::REPEAT,
            wrap_t: glow::REPEAT,
            min_filter: glow::LINEAR_MIPMAP_LINEAR,
            mag_filter: glow::LINEAR,
            anisotropy: 1.0,
            generate_mipmaps: true,
        }
    }
}
pub struct Library {
    root: PathBuf,
    spelling: spelling::Index,
    compressed: bool,
    max_size: u32,
    capabilities: u32,
    folders: BTreeMap<String, BTreeMap<String, String>>,
    ids: BTreeMap<String, usize>,
    pub images: Vec<Image>,
}
impl Library {
    pub fn new(
        root: impl Into<PathBuf>,
        compressed: bool,
        max_size: u32,
        capabilities: u32,
    ) -> Result<Self, String> {
        let root = root
            .into()
            .canonicalize()
            .map_err(|e| format!("content directory: {e}"))?;
        if max_size == 0 {
            return Err("texture device limit is zero".into());
        }
        Ok(Self {
            root,
            spelling: spelling::Index::default(),
            compressed,
            max_size,
            capabilities,
            folders: BTreeMap::new(),
            ids: BTreeMap::new(),
            images: Vec::new(),
        })
    }
    /// Canonical content root directory for this library.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Optional SWBF2 cube faces, tiled 3 by 2. A malformed or missing
    /// image leaves the ordinary specular path available.
    pub fn reflection(&mut self, dir: &str, name: &str) -> Option<usize> {
        let digest = name.strip_prefix("env-")?.strip_suffix(".png")?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let id = self.load(&format!("{dir}/{name}")).ok()?;
        let image = &self.images[id];
        (image.width.is_multiple_of(3) && image.height.is_multiple_of(2)
            && image.width / 3 == image.height / 2).then_some(id)
    }

    /// Prepared paths are content-relative names. Query strings are a client
    /// cache detail; traversal and external schemes are never asset identifiers.
    pub fn path(&self, name: &str) -> Result<PathBuf, String> {
        let name = name
            .split('?')
            .next()
            .unwrap_or(name)
            .trim_start_matches('/');
        if name.contains(':')
            || name.contains('\\')
            || Path::new(name)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("invalid content-relative path".into());
        }
        let path = self.root.join(name);
        match path.canonicalize() {
            Ok(resolved) if !resolved.starts_with(&self.root) => {
                Err("content path escapes its directory".into())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(self.spelling.find(&self.root, &path)?.unwrap_or(path))
            }
            _ => Ok(path),
        }
    }
    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        bfe_content::files::read_file(&self.path(name)?, 512 * 1024 * 1024).map_err(|e| format!("asset {name}: {e}"))
    }
    fn twins(&mut self, folder: &str) -> Result<(), String> {
        if self.folders.contains_key(folder) {
            return Ok(());
        }
        let mut entries = BTreeMap::new();
        if self.compressed {
            let read = self
                .path(&format!("{folder}/ktx2.json"))
                .map_err(std::io::Error::other)
                .and_then(|path| bfe_content::files::read_file(&path, 32 * 1024 * 1024));
            match read {
                Ok(bytes) => {
                    let manifest: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                    match manifest["files"].as_object() {
                        Some(files) => entries.extend(files.iter().filter_map(|(png, record)| {
                            // A twin is the file of the PNG's own name beside it.
                            let twin = record["ktx2"].as_str()?;
                            let name = png.to_ascii_lowercase();
                            let stem = name.strip_suffix(".png").filter(|s| !s.ends_with("_bump") && !s.contains(['/', '\\']))?;
                            twin.eq_ignore_ascii_case(&format!("{stem}.ktx2")).then(|| (png.clone(), twin.to_string()))
                        })),
                        None => eprintln!("{folder}/ktx2.json: not a list of KTX2 files, the PNGs are used"),
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => eprintln!("{folder}/ktx2.json: {error}, the PNGs are used"),
            }
        }
        self.folders.insert(folder.into(), entries);
        Ok(())
    }
    pub fn load(&mut self, requested: &str) -> Result<usize, String> {
        let requested = requested.trim_start_matches('/');
        if let Some(&id) = self.ids.get(requested) {
            return Ok(id);
        }
        let (folder, file) = requested
            .rsplit_once('/')
            .ok_or("texture has no content folder")?;
        self.twins(folder)?;
        let image = match self.folders[folder].get(file).map(|twin| format!("{folder}/{twin}")) {
            Some(twin) => self.image(twin).or_else(|error| {
                let image = self.image(requested.into()).map_err(|png| format!("{error}; {png}"))?;
                eprintln!("{error}; the PNG is used");
                Ok::<_, String>(image)
            })?,
            None => self.image(requested.into())?,
        };
        let id = self.images.len();
        self.images.push(image);
        self.ids.insert(requested.into(), id);
        Ok(id)
    }
    fn image(&self, path: String) -> Result<Image, String> {
        let bytes = self.read(&path)?;
        Ok(if path.to_ascii_lowercase().ends_with(".ktx2") {
            let named = |error: String| format!("{path}: {error}");
            let mut decoder = basis_transcode::Decoder::new(bytes, self.max_size).map_err(named)?;
            let info = decoder.info();
            if info.faces != 1 || info.layers > 1 {
                return Err(
                    "KTX2 texture arrays and cubes are not supported by TextureLibrary".into(),
                );
            }
            let mut capabilities = self.capabilities;
            if capabilities & BLOCK_ALIGNED_MIPS != 0
                && (!info.width.is_multiple_of(4)
                    || !info.height.is_multiple_of(4)
                    || info.levels != 1 + info.width.max(info.height).ilog2())
            {
                capabilities = 0;
            }
            let format = bfe_render::texture_format::choose(
                Capabilities::from_bits(capabilities),
                info.uastc,
                info.alpha,
                info.width,
                info.height,
                capabilities & 64 != 0,
            );
            let decoded = decoder.transcode(format.transcode()).map_err(named)?;
            Image {
                path,
                width: info.width,
                height: info.height,
                format,
                premultiplied: info.premultiplied,
                mips: decoded
                    .mips
                    .iter()
                    .map(|m| Mip {
                        width: m.width,
                        height: m.height,
                        level: m.level,
                        layer: m.layer,
                        face: m.face,
                        offset: m.bytes.start,
                        length: m.bytes.len(),
                    })
                    .collect(),
                data: decoded.data,
            }
        } else {
            // Straight authored bytes are used on the GPU. Canvas alpha/gamma
            // conversion belongs only to explicit CPU colour queries.
            let decoded = bfe_render::texture_image::decode_image(&bytes, self.max_size)?;
            let length = decoded.rgba.len();
            Image {
                path,
                width: decoded.width,
                height: decoded.height,
                format: Format::Rgba,
                premultiplied: false,
                data: decoded.rgba,
                mips: vec![Mip {
                    width: decoded.width,
                    height: decoded.height,
                    level: 0,
                    layer: 0,
                    face: 0,
                    offset: 0,
                    length,
                }],
            }
        })
    }
    pub fn cpu_source(&self,id:usize)->Result<PathBuf,String>{
        let original=self.ids.iter().find(|(path,source)|**source==id&&!path.to_ascii_lowercase().ends_with(".ktx2")).map(|(path,_)|path).ok_or("missing original CPU texture")?;
        self.path(original)
    }
    // CPU colour queries read the original image while GPU samples stay compressed.
    pub fn cpu_pixels(&self,id:usize)->Result<std::borrow::Cow<'_,[u8]>,String>{
        let image=self.images.get(id).ok_or("unknown CPU texture")?;
        if image.format==Format::Rgba{
            let length=image.width as usize*image.height as usize*4;
            return image.data.get(..length).map(std::borrow::Cow::Borrowed).ok_or_else(||"invalid RGBA texture extent".into());
        }
        let original=self.ids.iter().find(|(path,source)|**source==id&&!path.to_ascii_lowercase().ends_with(".ktx2")).map(|(path,_)|path).ok_or("missing original CPU texture")?;
        let decoded=bfe_render::texture_image::decode_image(&self.read(original)?,self.max_size)?;
        Ok(std::borrow::Cow::Owned(decoded.rgba))
    }

}
