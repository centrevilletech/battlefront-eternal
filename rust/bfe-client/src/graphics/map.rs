//! Convert the battle's admitted visual content to GPU-independent, indexed meshes.
//! Nothing here opens a file, touches a graphics context or changes simulation state.
use crate::static_scene::SkyMode;
use bfe_content_native::{foliage, loader, placed, textures, BattleContent};
pub use super::compressed::Image;

mod finish;
pub(super) use finish::{highlights, Finish};
mod geometry;
pub(super) mod plants;
mod props;
mod scenery;
mod world;
#[cfg(test)]
mod tests;

pub(super) use geometry::{rows, vertices};
pub(super) use scenery::Water;

#[derive(Default)]
pub struct Map {
    pub(super) plants: plants::Plants,
    pub(super) lamps: super::world::lamps::Frame,
    pub(super) placements: super::world::placements::Frame,
    pub(super) ocean: super::world::ocean::Source,
    pub(super) traffic: super::world::traffic::Frame,
    pub meshes: Vec<Mesh>,
    pub textures: Vec<Image>,
    /// Admitted texture IDs whose horizontal sky wrap needs a mirror in Enhanced.
    pub seamed_skies: Vec<usize>,
    pub(super) water: Option<Water>,
}

/// Values passed to the WGSL material block. Opaque glow maps carry a
/// brightness mask in alpha. Cutouts and blended surfaces need it for coverage.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Lighting {
    #[default]
    Lit,
    Unlit,
    MaskedGlow,
    Glow,
    Stars = 4,
    LitWithoutShadow = 5,
    Effect = 6,
    Baked = 7,
}

impl Lighting {
    pub(super) fn new(material: &loader::Material, unlit: bool) -> Self {
        let glow = material.extended.as_ref().map_or_else(
            || {
                material.record["glow"].as_bool() == Some(true)
                    || material.record["material"]["glow"].as_bool() == Some(true)
            },
            |surface| surface.glow,
        );
        if glow {
            if Blend::from(material) == Blend::Opaque {
                Self::MaskedGlow
            } else {
                Self::Glow
            }
        } else if material.kind == loader::MaterialKind::Baked {
            Self::Baked
        } else if unlit {
            Self::Unlit
        } else {
            Self::Lit
        }
    }
}

pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Column-major transforms. Repeated placements share a single vertex and index stream.
    pub transforms: Vec<[f32; 16]>,
    pub texture: Option<usize>,
    pub bump: Option<usize>,
    pub(super) finish: Finish,
    pub terrain: Option<Terrain>,
    pub blend: Blend,
    pub sky: bool,
    pub double_sided: bool,
    /// Distant scenery can overlap the near mesh at exactly the same depth.
    pub far: bool,
    pub lighting: Lighting,
}

pub struct Terrain {
    pub(super) source: usize,
    pub(super) reduced: Vec<u32>,
    /// In weight order, the image index and authored repeat distance in world units.
    pub layers: Vec<(usize, f32)>,
    pub projection: bfe_render::static_world::TerrainProjection,
    pub detail: Option<usize>,
    /// The low-resolution image covering the entire height field.
    pub overview: Option<usize>,
    pub painted: bool,
    /// The 2004 baked light peak or the 2005 map’s weighted layer mean.
    pub baked: [f32; 3],
    pub relight: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub weights0: [u8; 4],
    pub weights1: [u8; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Blend {
    Opaque,
    Cutout,
    Alpha,
    Add,
}

impl From<&loader::Material> for Blend {
    fn from(material: &loader::Material) -> Self {
        match material.blend {
            loader::Blend::Additive => Self::Add,
            loader::Blend::Alpha => Self::Alpha,
            loader::Blend::Opaque if material.cutout => Self::Cutout,
            loader::Blend::Opaque => Self::Opaque,
        }
    }
}

const IDENTITY: [f32; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

impl Default for Vertex {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            normal: [0., 1., 0.],
            uv: [0.; 2],
            color: [1.; 4],
            weights0: [0; 4],
            weights1: [0; 4],
        }
    }
}

impl Mesh {
    fn new(
        vertices: Vec<Vertex>,
        indices: Vec<u32>,
        transform: [f32; 16],
        material: &loader::Material,
        texture: Option<usize>,
    ) -> Self {
        use loader::MaterialKind::{Baked, Sky, Unlit};
        Self {
            vertices,
            indices,
            transforms: vec![transform],
            texture,
            bump: None,
            finish: Finish::mesh(material, false),
            terrain: None,
            blend: material.into(),
            sky: material.kind == Sky,
            double_sided: material.double_sided,
            far: material.far,
            lighting: Lighting::new(material, matches!(material.kind, Sky | Baked | Unlit)),
        }
    }
}

pub(crate) fn extract(
    content: &BattleContent,
    terrain_images: (&[Vec<usize>], &[Option<usize>]),
    (sky_modes, sky_seams): (&[SkyMode], &[bool]),
    placed: &placed::Placements,
    (foliage, foliage_images, canopy_leaf): (&[foliage::Class], &[usize], Option<usize>),
    water_images: &crate::water_host::Images,
    live: bool,
) -> Result<Map, String> {
    let mut images = Images::new(&content.textures.images);
    if live {
        // Character skins and equipment can change during a battle. Dynamic
        // draws address the original image ids, including looks absent at spawn.
        for id in 0..images.sources.len() {
            images.get(id)?;
        }
    }
    let mut meshes = Vec::new();
    let mut lamps = super::world::lamps::Frame::default();
    world::append(&mut meshes, &mut images, content, terrain_images, sky_modes, &mut lamps)?;
    let props_start = meshes.len();
    let bindings = props::append(&mut meshes, &mut images, content, placed)?;
    lamps.placed(&mut meshes[props_start..]);
    let mut placements = super::world::placements::Frame::new(props_start, &meshes[props_start..], bindings);
    placements.buckets = super::world::order::Buckets::new(content);
    let plants = plants::extract(&mut images, foliage, foliage_images, canopy_leaf)?;
    let water = scenery::water(&mut images, &content.map["water"], water_images)?;
    let ocean = super::world::ocean::Source::images(water_images, |id| images.get(id))?;
    let traffic = super::world::traffic::Frame::new(content, |id| images.get(id))?;
    // Static captures compact the image table. Remap the original texture
    // classifications here, while both sets of IDs are available.
    let seamed_skies = sky_seams
        .iter()
        .zip(&images.remap)
        .filter_map(|(&seamed, &id)| id.filter(|_| seamed))
        .collect();
    Ok(Map {
        plants,
        lamps,
        placements,
        ocean,
        traffic,
        meshes,
        seamed_skies,
        textures: images.images,
        water,
    })
}

// Keep only referenced pictures. A side's unused skins and effects can be much
// larger than the map itself, and many meshes use the same image.
struct Images<'a> {
    sources: &'a [textures::Image],
    remap: Vec<Option<usize>>,
    images: Vec<Image>,
}

impl<'a> Images<'a> {
    fn new(sources: &'a [textures::Image]) -> Self {
        Self {
            sources,
            remap: vec![None; sources.len()],
            images: Vec::new(),
        }
    }

    fn get(&mut self, id: usize) -> Result<usize, String> {
        let entry = self
            .remap
            .get_mut(id)
            .ok_or_else(|| format!("Unknown map texture {id}"))?;
        if let Some(index) = *entry {
            return Ok(index);
        }
        let source = &self.sources[id];
        let image = Image::read(source).map_err(|reason| format!("{}: {reason}", source.path))?;
        let index = self.images.len();
        self.images.push(image);
        *entry = Some(index);
        Ok(index)
    }
}
