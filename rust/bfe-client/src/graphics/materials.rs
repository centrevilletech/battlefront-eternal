//! Native material bindings. Images live once per battle, including textures
//! shared between static geometry, terrain tiles and animated actors.
use super::compressed::MipFilter;
use super::map::{Blend, Finish, Image, Lighting, Terrain};
use std::collections::HashMap;
use wgpu::{util::DeviceExt, *};

pub(super) const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;
const DETAIL: usize = 8;
// Terrain has no normal map. Keep the texture count within the device
// limit by sharing this slot with the terrain overview.
const BUMP_OR_OVERVIEW: usize = 9;
const TEXTURES: usize = 10;
const BINDINGS: usize = TEXTURES + 2;

pub(super) fn texture(
    device: &Device,
    label: &str,
    [width, height]: [u32; 2],
    format: TextureFormat,
    usage: TextureUsages,
    mip_level_count: u32,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

pub(super) fn write(queue: &Queue, image: &Texture, pixels: &[u8]) {
    write_level(queue, image, 0, pixels);
}

fn write_level(queue: &Queue, image: &Texture, level: u32, pixels: &[u8]) {
    let mut destination = image.as_image_copy();
    destination.mip_level = level;
    let size = Extent3d {
        width: (image.width() >> level).max(1),
        height: (image.height() >> level).max(1),
        depth_or_array_layers: 1,
    };
    queue.write_texture(
        destination,
        pixels,
        TexelCopyBufferLayout {
            bytes_per_row: Some(4 * size.width),
            ..Default::default()
        },
        size,
    );
}

pub(super) fn layout(device: &Device) -> BindGroupLayout {
    let entries: [_; BINDINGS] = std::array::from_fn(|i| BindGroupLayoutEntry {
        binding: i as u32,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        count: None,
        ty: match i {
            0 => BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            1 => BindingType::Sampler(SamplerBindingType::Filtering),
            _ => BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
        },
    });
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("material layout"),
        entries: &entries,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key {
    images: [Option<usize>; TEXTURES],
    tiles: [[u32; 4]; 8],
    finish: Finish,
    baked: [u32; 3],
    painted: bool,
    relight: bool,
    layers: usize,
    pub blend: Blend,
    pub faded_solid: bool,
    pub sky: bool,
    side: u8,
    mirrored: bool,
    lighting: Lighting,
}
impl Key {
    pub fn new(
        image: Option<usize>,
        blend: Blend,
        lighting: Lighting,
        sky: bool,
        terrain: Option<&Terrain>,
    ) -> Self {
        let mut key = Self {
            images: [None; TEXTURES],
            tiles: [[0; 4]; 8],
            finish: Finish::default(),
            baked: [0; 3],
            painted: false,
            relight: false,
            layers: 0,
            blend,
            faded_solid: false,
            lighting,
            sky,
            side: 2,
            mirrored: false,
        };
        key.images[0] = image;
        if let Some(terrain) = terrain {
            key.images[DETAIL] = terrain.detail;
            key.images[BUMP_OR_OVERVIEW] = terrain.overview;
            key.baked = terrain.baked.map(f32::to_bits);
            key.painted = terrain.painted;
            key.relight = terrain.relight;
            for (i, &(id, scale)) in terrain.layers.iter().take(8).enumerate() {
                key.images[i] = Some(id);
                let scale = if scale.is_finite() && scale > 0. { scale } else { 8. };
                key.tiles[i] = terrain.projection.tile(i, scale).map(f32::to_bits);
                key.layers += 1;
            }
        }
        key
    }

    pub fn with_bump(mut self, bump: Option<usize>) -> Self {
        if self.layers == 0 {
            self.images[BUMP_OR_OVERVIEW] = bump;
        }
        self
    }

    pub fn with_finish(mut self, finish: Finish) -> Self {
        if self.layers == 0 && !finish.terrain {
            self.images[DETAIL] = finish.detail;
        }
        if self.sky {
            // Sky scroll travels with the vertex. Only copy the atlas and detail.
            self.finish.model_uv = finish.model_uv;
        } else if self.layers == 0 {
            // The actor program reuses layer1 for its six-face environment.
            self.images[1] = finish.environment;
            self.finish = finish;
        }
        self
    }

    // Posed actors have identity instance matrices, so retain the
    // original transform's winding alongside their authored cull side.
    pub fn with_raster(mut self, side: u8, mirrored: bool) -> Self {
        self.side = side;
        self.mirrored = mirrored;
        self
    }

    pub fn overview(self) -> bool {
        self.layers > 0 && self.images[BUMP_OR_OVERVIEW].is_some()
    }

    pub fn casts_shadow(self) -> bool {
        // The height field receives the building and unit maps. Writing its
        // own triangles into them leaves a regular grid on sloping ground.
        !self.sky
            && self.layers == 0
            && !self.finish.terrain
            && matches!(self.blend, Blend::Cutout | Blend::Opaque)
    }

    // Matches Surface in world.wgsl and the depth program in sun.wgsl.
    fn parameters(self) -> [f32; 64] {
        let mut data = [0f32; 64];
        data[0] = if !self.sky {
            0.
        } else if matches!(self.blend, Blend::Alpha | Blend::Add) {
            2.
        } else {
            1.
        };
        data[1] = f32::from(self.lighting as u8);
        data[2] = if self.blend == Blend::Cutout || self.finish.blended_cutout { 0.5 } else { 0. };
        data[3] = self.layers as f32;
        if self.layers == 0 {
            data[4..7].copy_from_slice(&self.finish.model_uv.map(f32::from_bits));
        }
        for (slot, tile) in data[32..].as_chunks_mut::<4>().0.iter_mut().zip(self.tiles) {
            slot.copy_from_slice(&tile.map(f32::from_bits));
        }
        data[12..15].copy_from_slice(&self.baked.map(f32::from_bits));
        data[15] = f32::from(self.relight);
        data[16] = f32::from(self.images[DETAIL].is_some());
        data[17] = f32::from(self.painted);
        data[18] = f32::from(self.layers == 0 && self.images[BUMP_OR_OVERVIEW].is_some());
        data[19] = f32::from(self.blend == Blend::Add);
        data[20] = f32::from(self.side);
        data[21] = f32::from(self.mirrored);
        data[22] = f32::from(self.overview());
        data[23] = if self.faded_solid {
            -1.
        } else {
            f32::from(matches!(self.blend, Blend::Alpha | Blend::Add))
        };
        self.finish.write(&mut data[24..32]);
        data
    }
}

pub(super) struct Materials {
    pub(super) images: Vec<TextureView>,
    pub(super) white: TextureView,
    sampler: Sampler,
    sky_sampler: Option<Sampler>,
    seamed_skies: Vec<usize>,
    anisotropy: u16,
    groups: HashMap<Key, BindGroup>,
}

pub(super) fn upload_image(
    device: &Device,
    queue: &Queue,
    encoder: &mut CommandEncoder,
    filter: &MipFilter,
    image: Image,
) -> Result<TextureView, String> {
    image.upload(device, queue, encoder, filter)
}

impl Materials {
    fn sampler(device: &Device, anisotropy: u16, address_mode_u: AddressMode) -> Sampler {
        device.create_sampler(&SamplerDescriptor {
            label: Some("map trilinear"),
            address_mode_u,
            address_mode_v: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: MipmapFilterMode::Linear,
            anisotropy_clamp: anisotropy,
            ..Default::default()
        })
    }
    pub fn set_sampling(&mut self, device: &Device, anisotropy: u16, join_sky: bool) -> bool {
        let value = anisotropy.clamp(1, 16);
        let mirror = join_sky && !self.seamed_skies.is_empty();
        if value == self.anisotropy && mirror == self.sky_sampler.is_some() {
            return false;
        }
        if value != self.anisotropy {
            self.anisotropy = value;
            self.sampler = Self::sampler(device, value, AddressMode::Repeat);
            self.groups.clear();
        } else {
            self.groups.retain(|key, _| !key.sky);
        }
        self.sky_sampler = mirror.then(|| Self::sampler(device, value, AddressMode::MirrorRepeat));
        true
    }

    pub fn new(
        device: &Device,
        queue: &Queue,
        images: Vec<Image>,
        seamed_skies: Vec<usize>,
    ) -> Result<Self, String> {
        let white = texture(
            device,
            "untextured",
            [1, 1],
            COLOR,
            TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            1,
        );
        write(queue, &white, &[255; 4]);
        let white = white.create_view(&Default::default());
        let filter = MipFilter::new(device);
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut views = Vec::with_capacity(images.len());
        let mut queued = 0;
        for image in images {
            if image.base.is_empty() {
                views.push(white.clone());
                continue;
            }
            queued += image.bytes();
            views.push(upload_image(device, queue, &mut encoder, &filter, image)?);
            if queued >= 16 * 1024 * 1024 {
                queue.submit([encoder.finish()]);
                encoder = device.create_command_encoder(&Default::default());
                queued = 0;
            }
        }
        queue.submit([encoder.finish()]);
        Ok(Self {
            images: views,
            white,
            sampler: Self::sampler(device, 1, AddressMode::Repeat),
            sky_sampler: None,
            seamed_skies,
            anisotropy: 1,
            groups: HashMap::new(),
        })
    }

    pub fn group(&mut self, device: &Device, layout: &BindGroupLayout, key: Key) -> &BindGroup {
        self.groups.entry(key).or_insert_with(|| {
            let data = key.parameters();
            let params = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("surface parameters"),
                contents: bytemuck::cast_slice(&data),
                usage: BufferUsages::UNIFORM,
            });
            // Only the classified domes are mirrored. Another surface
            // referencing the same image must keep ordinary wrap modes.
            let sampler = self
                .sky_sampler
                .as_ref()
                .filter(|_| {
                    key.sky && key.images[0].is_some_and(|id| self.seamed_skies.contains(&id))
                })
                .unwrap_or(&self.sampler);
            let entries: [_; BINDINGS] = std::array::from_fn(|i| BindGroupEntry {
                binding: i as u32,
                resource: match i {
                    0 => params.as_entire_binding(),
                    1 => BindingResource::Sampler(sampler),
                    _ => BindingResource::TextureView(
                        key.images[i - 2]
                            .and_then(|id| self.images.get(id))
                            .unwrap_or(&self.white),
                    ),
                },
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("battle material"),
                layout,
                entries: &entries,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_mode_and_actor_winding_are_distinct_materials() {
        let key = |blend, sky| Key::new(None, blend, Lighting::Unlit, sky, None);
        let opaque = key(Blend::Opaque, false);
        let mirrored = opaque.with_raster(0, true);
        assert!(mirrored != opaque.with_raster(0, false));
        assert!(mirrored != opaque.with_raster(1, true));
        assert_eq!(mirrored.parameters()[20..22], [0., 1.]);
        assert_eq!(opaque.parameters()[0], 0.);
        assert_eq!(key(Blend::Cutout, true).parameters()[0], 1.);
        assert_eq!(key(Blend::Alpha, true).parameters()[0], 2.);
    }

    #[test]
    fn blended_cutouts_keep_placed_props_distinct_from_plain_additive_props() {
        use bfe_content_native::loader::{material_swbf2, MaterialKind};
        let key = |flags, placed| {
            let material = material_swbf2(serde_json::json!({}), MaterialKind::Unlit, flags, Some(3), None);
            Key::new(material.texture, (&material).into(), Lighting::Unlit, false, None)
                .with_finish(Finish::mesh(&material, placed))
        };
        let masked = key(0x82, true);
        let plain = key(0x80, true);
        assert!(masked != plain);
        assert_eq!((masked.blend, plain.blend), (Blend::Add, Blend::Add));
        assert_eq!((masked.parameters()[2], plain.parameters()[2]), (0.5, 0.));
        assert!(!masked.casts_shadow());
        assert_eq!(key(0x82, false).parameters()[2], 0.);
    }

    #[test]
    fn untextured_ground_still_receives_without_casting() {
        use bfe_content_native::loader::{self, MaterialKind};
        let mut surface = loader::Material {
            kind: MaterialKind::Terrain,
            extended: None,
            blend: loader::Blend::Opaque,
            cutout: false,
            double_sided: false,
            flags: 1,
            far: false,
            texture: None,
            bump: None,
            detail: None,
            record: serde_json::Value::Null,
        };
        let key = Key::new(None, Blend::Opaque, Lighting::Lit, false, None);
        let ground = key.with_finish(Finish::mesh(&surface, false));
        assert!(!ground.casts_shadow());
        surface.kind = MaterialKind::Lit;
        assert!(key.with_finish(Finish::mesh(&surface, false)).casts_shadow());
    }

    #[test]
    fn detail_and_bump_do_not_displace_any_painted_layer() {
        let mut terrain = Terrain {
            source: 0,
            reduced: Vec::new(),
            projection: Default::default(),
            layers: (0..8).map(|i| (i, 8.)).collect(),
            detail: Some(11),
            overview: None,
            painted: true,
            baked: [0.4, 0.3, 0.2],
            relight: true,
        };
        let key =
            |ground: Option<&Terrain>| Key::new(None, Blend::Opaque, Lighting::Lit, false, ground);
        let full = key(Some(&terrain));
        assert_eq!(full.images[7], Some(7));
        assert_eq!(full.images[DETAIL], Some(11));
        assert_eq!(full.parameters()[3], 8.);
        assert!(!full.casts_shadow());
        assert_eq!(full.parameters()[60..64], [0., 2., 0.125, 0.]);
        terrain.projection.axes = vec![3];
        assert!(full != key(Some(&terrain)));
        assert_eq!(key(Some(&terrain)).parameters()[32..36], [2., 0., 0.125, 0.]);
        terrain.projection.axes.clear();
        terrain.projection.rotations = vec![1.];
        assert!(full != key(Some(&terrain)));
        terrain.projection.rotations.clear();
        assert_eq!(full.parameters()[12..19], [0.4, 0.3, 0.2, 1., 1., 1., 0.]);
        terrain.overview = Some(23);
        let distant = key(Some(&terrain)).with_bump(None);
        assert!(distant.overview());
        assert_eq!(distant.images[BUMP_OR_OVERVIEW], Some(23));
        assert_eq!(distant.parameters()[18], 0.);
        assert_eq!(distant.parameters()[22], 1.);
        terrain.overview = None;
        terrain.detail = None;
        assert!(full != key(Some(&terrain)));
        let plain = key(None);
        let bumped = plain.with_bump(Some(0));
        assert!(plain != bumped);
        assert_eq!(bumped.images[BUMP_OR_OVERVIEW], Some(0));
        assert_eq!(bumped.parameters()[16..19], [0., 0., 1.]);
    }
}
