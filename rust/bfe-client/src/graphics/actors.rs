//! Publish the battle's current instance records to the independent world pass.
//! A bridge owns its mesh catalog for one battle. Only live wgpu scenes enable
//! capture, so OpenGL keeps its existing resource lifetime and allocation cost.
use super::map::{self, Blend, Vertex};
use super::world::order;
use bfe_content_native::{
    geometry::{Geometry, Group},
    loader,
};
use bfe_presentation::cameras::lens::Arms;
use bfe_render::{cameras::layout::shader_frame as frame, instances as draw, math};
use std::{collections::HashMap, ops::Range};

mod avatar;
mod glow;
mod motion;
mod pose;
mod skin;
pub(crate) mod sleeve;
mod source;
mod stream;
#[cfg(test)]
mod tests;

pub(super) use skin::{fold_bone, skin};

type Row = [f64; draw::REC_STRIDE];

/// Material properties absent from the live instance records. A record can
/// still change an opaque part to alpha blending as it fades near the camera.
#[derive(Clone, Copy, Default)]
pub(crate) struct Surface {
    lighting: map::Lighting,
    additive: bool,
    highlights: bool,
    no_points: bool,
    single_pass: bool,
}

impl From<&loader::Material> for Surface {
    fn from(material: &loader::Material) -> Self {
        Self {
            lighting: map::Lighting::new(material, material.flags & 1 == 0),
            additive: material.blend == loader::Blend::Additive,
            highlights: map::highlights(material),
            no_points: material.flags & 1 == 0,
            single_pass: false,
        }
    }
}

impl Surface {
    /// Classic props and cloth use a single unculled pass for authored
    /// blends. A later fade of an opaque actor has its own pass policy.
    pub(crate) fn single_pass(material: &loader::Material) -> Self {
        Self { single_pass: material.blend != loader::Blend::Opaque, ..Self::from(material) }
    }

    fn pass_blend(self, row: &Row) -> Blend {
        if matches!(
            row[draw::REC_KIND],
            draw::KIND_BLENDED | draw::KIND_BLENDED_RIGID
        ) {
            if self.additive {
                Blend::Add
            } else {
                Blend::Alpha
            }
        } else {
            solid(row[draw::REC_FLAGS] as u32)
        }
    }
}

fn solid(flags: u32) -> Blend {
    if flags & 4 != 0 {
        Blend::Cutout
    } else {
        Blend::Opaque
    }
}

enum Batch<'a> {
    World,
    WithShadows { visible: usize },
    FirstPerson,
    Avatar(&'a avatar::Body),
}

#[derive(Clone)]
pub(super) struct Draw {
    pub piece: u32,
    pub indices: Range<u32>,
    pub texture: Option<usize>,
    pub bump: Option<usize>,
    pub finish: map::Finish,
    // The original program's coverage. A solid with an order key draws
    // through the sorted list with alpha blending and depth writes.
    pub blend: Blend,
    pub lighting: map::Lighting,
    pub view: bool,
    pub near: bool,
    pub far: bool,
    // A fading cutout can still use its original mask in the depth pass.
    pub caster_blend: Option<Blend>,
    pub shadow_only: bool,
    pub side: u8,
    pub mirrored: bool,
    pub order: Option<u32>,
}

/// The arms pass has a separate depth buffer. The games' near plane cuts
/// across the forearm on wide lenses and as a headset leans in.
/// Use the same lens here for CPU visibility and for both raster matrices.
#[derive(Clone, Copy)]
pub(super) enum ViewLens {
    Desktop(Arms),
    Headset,
}

impl ViewLens {
    const FAR: f64 = 10.;

    pub(super) fn projection(self, source: &[f64]) -> [f64; 16] {
        let (near, scale) = match self {
            Self::Desktop(arms) => (arms.near(), arms.scale),
            Self::Headset => (0.03, 1.),
        };
        let far = Self::FAR;
        let mut result = [0.; 16];
        result[0] = source[0] * scale;
        result[5] = source[5] * scale;
        result[8] = source[8];
        result[9] = source[9];
        result[10] = -(far + near) / (far - near);
        result[11] = -1.;
        result[14] = -2. * near * far / (far - near);
        result
    }
}

#[derive(Default)]
struct Catalog {
    geometry: HashMap<u32, source::Source>,
    effects: HashMap<u32, glow::Model>,
    fades: HashMap<u32, Blend>,
    images: HashMap<u32, usize>,
    /// The instance bank samples transparent black for an invalid handle.
    /// A deliberately untextured prop has its own opaque white sampler.
    empty_image: Option<usize>,
    content_images: usize,
    extra_images: HashMap<usize, usize>,
    generated: Vec<map::Image>,
    palette: pose::Palette,
    motion: motion::History,
}

#[derive(Default)]
pub(crate) struct Actors {
    pub(super) lamps: super::world::lamps::Rows,
    pub(crate) pieces: super::world::heat::Pieces,
    pub(crate) shocks: super::world::shock::Publication,
    catalog: Option<Box<Catalog>>,
    pub(super) missing_geometry: usize,
    pub(super) missing_textures: usize,
    pub(super) unknown_samplers: usize,
    pub(super) bad_palette: usize,
    pub(super) vertices: Vec<Vertex>,
    /// Direct offscreen draws retain motion by default. Desktop and XR
    /// explicitly opt out for a single-frame reconstruction.
    skip_motion: bool,
    pub(super) previous: Vec<[f32; 3]>,
    pub(super) indices: Vec<u32>,
    pub(super) draws: Vec<Draw>,
    pub(super) order: order::Publication,
    pub(super) arms: Arms,
    pub(crate) cockpit: bool,
    /// The Short scenery setting leaves live actors on the normal near band.
    pub(crate) fade: Option<[f64; 2]>,
    pub(crate) ship_projection: Option<[f64; 2]>,
    pub(crate) ship_parts: Range<usize>,
    pub(crate) asteroid_parts: Range<usize>,
    pub(crate) reflected: Option<[math::Frustum; 2]>,
    pub(crate) shadow_region: Option<bfe_render::static_depth::Region>,
    eyes: Option<[pose::Lens; 2]>,
    shoulders: Option<[[f64; 3]; 2]>,
    avatar: avatar::Scratch,
}

/// The ship lenses used before filling the shared instance bank. GL sets
/// one projection per pass. The modern renderer shares one list between
/// the near and distant passes, including both headset views.
pub(crate) struct ShipSight {
    near: pose::Culling,
    far: Option<pose::Culling>,
    reflected: Option<[math::Frustum; 2]>,
}

impl ShipSight {
    pub(crate) fn visible(&self, center: [f64; 3], radius: f64) -> bool {
        self.near.depth_with_mirror(center, radius, self.reflected.as_ref()).is_some()
            || self.far.as_ref().is_some_and(|far| far.depth(center, radius).is_some())
    }
}

impl Actors {
    pub(crate) fn ship_sight(&self, input: &[f64]) -> ShipSight {
        // GL's far bank retains the near pass's fade uniforms. Use the
        // actual far clipping plane for that bank, as for distant ships.
        let fade = if self.ship_projection.is_some() { self.fade } else { Some([0.; 2]) };
        ShipSight {
            near: pose::Culling::new(input, None, self.eyes.as_ref(), fade),
            far: self.ship_projection.map(|zw| pose::Culling::distant(input, zw, self.eyes.as_ref())),
            reflected: self.reflected,
        }
    }

    pub(crate) fn set_views(&mut self, eyes: Option<&[crate::scene::View; 2]>) {
        self.eyes = eyes.map(|pair| pair.each_ref().map(|v| pose::Lens::read(&v.values)));
    }

    /// Whether this frame is drawn for a headset's two eyes.
    pub(crate) fn stereo(&self) -> bool {
        self.eyes.is_some()
    }

    pub(crate) fn enabled(&self) -> bool {
        self.catalog.is_some()
    }

    /// Remember the original mask when near::Blends creates a depth-writing
    /// blend and disables alpha-to-coverage. Key by blend handle because a
    /// pooled cloth mesh can wear a different material next frame.
    pub(crate) fn admit_fade(&mut self, id: u32, flags: u32) {
        if let Some(catalog) = &mut self.catalog {
            catalog.fades.insert(id, solid(flags));
        }
    }

    pub(super) fn motion_counts(&self) -> ([usize; 7], usize) {
        self.catalog.as_ref().map(|c| c.motion.counts()).unwrap_or_default()
    }

    /// Live maps retain content image indices. Reverse the instance bank's
    /// sampler handles, including gaps for fallback textures and sky mirrors.
    pub(crate) fn enable(&mut self, textures: &[u32]) {
        let images = textures
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, id)| id != u32::MAX)
            .map(|(image, id)| (id, image))
            .collect();
        self.catalog = Some(Box::new(Catalog {
            images,
            content_images: textures.len(),
            ..Default::default()
        }));
    }

    /// Mirror the three one-pixel images created beside the map samplers.
    /// Their handles belong to this scene, just like the packed texture IDs.
    pub(crate) fn fallbacks(&mut self, empty: u32, neutral: u32, white: Option<u32>) {
        let Some(catalog) = &mut self.catalog else { return };
        catalog.empty_image = Some(catalog.content_images + catalog.generated.len());
        self.generated_image(empty, 1, 1, &[0; 4]);
        self.generated_image(neutral, 1, 1, &[128, 128, 128, 255]);
        if let Some(white) = white {
            self.generated_image(white, 1, 1, &[255; 4]);
        }
    }

    /// Common banner images may be loaded after the original map samplers.
    /// Keep authored mip levels and share one copy across sampler aliases.
    pub(crate) fn content_image(
        &mut self,
        handle: u32,
        source: usize,
        image: &bfe_content_native::textures::Image,
    ) -> Result<(), &'static str> {
        let Some(catalog) = &mut self.catalog else { return Ok(()) };
        let index = if source < catalog.content_images {
            source
        } else if let Some(&i) = catalog.extra_images.get(&source) {
            i
        } else {
            let i = catalog.content_images + catalog.generated.len();
            catalog.generated.push(map::Image::read(image)?);
            catalog.extra_images.insert(source, i);
            i
        };
        catalog.images.insert(handle, index);
        Ok(())
    }

    /// Procedural character textures follow the packed images in the
    /// battle's material bank. Keep the original sampler-to-image mapping.
    pub(crate) fn generated_image(&mut self, id: u32, width: u32, height: u32, pixels: &[u8]) {
        if let Some(catalog) = &mut self.catalog {
            let index = catalog.content_images + catalog.generated.len();
            catalog.images.insert(id, index);
            catalog.generated.push(map::Image::rgba(width, height, pixels.to_vec()));
        }
    }

    pub(super) fn finish_images(&mut self, images: &mut Vec<map::Image>) -> Result<(), String> {
        if let Some(catalog) = &mut self.catalog {
            if !catalog.generated.is_empty() {
                if catalog.content_images != images.len() {
                    return Err("mismatched character texture bank".into());
                }
                images.append(&mut catalog.generated);
            }
        }
        Ok(())
    }

    pub(crate) fn admit(&mut self, id: u32, mesh: &Geometry, surface: Surface) {
        let whole = Group {
            first: 0,
            count: mesh.indices.len(),
            material: 0,
        };
        let groups = if mesh.groups.is_empty() {
            std::slice::from_ref(&whole)
        } else {
            &mesh.groups
        };
        self.admit_groups(id, mesh, surface, groups.iter().copied());
    }

    /// The 2005 body builder batches ranges by program. Its texture slots are
    /// in batch order and can differ from the authored material numbers.
    pub(crate) fn admit_groups(
        &mut self,
        id: u32,
        mesh: &Geometry,
        surface: Surface,
        groups: impl Iterator<Item = Group>,
    ) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        match source::Source::new(mesh, surface, groups) {
            Ok(source) => {
                if catalog.geometry.insert(id, source).is_some() {
                    // The same ID can now have an entirely different topology.
                    self.reset_motion();
                }
            }
            Err(reason) => eprintln!("wgpu: skipping actor geometry {id} ({reason})"),
        }
    }

    /// Changing reconstruction in a live match invalidates the old poses.
    /// Never match against a frame that predates a stretch of native draws.
    pub(super) fn track_motion(&mut self, enabled: bool) {
        let skip = !enabled;
        if self.skip_motion != skip {
            self.skip_motion = skip;
            self.previous.clear();
            if let Some(catalog) = &mut self.catalog {
                catalog.motion.reset();
            }
        }
    }

    /// Discard history on a camera cut or temporal reset. Also works when the
    /// current pose has already been published but has not yet been uploaded.
    pub(crate) fn reset_motion(&mut self) {
        if self.skip_motion {
            return;
        }
        if let Some(catalog) = &mut self.catalog {
            catalog.motion.reset();
            self.previous.clear();
            self.previous
                .extend(self.vertices.iter().map(|v| v.position));
        }
    }

    /// Publish the dynamic records before the renderer reuses the banks for
    /// the first-person view. Both eyes share this pose.
    pub(crate) fn pose(&mut self, input: &[f64], bones: &[f32], records: Range<usize>) {
        self.begin_pose();
        self.append(input, bones, records, Batch::World);
    }

    /// A hidden vehicle hull or a part just outside the eye frustum can
    /// still cast a visible shadow. Pose each part at most once, keeping
    /// the extra records out of both the color list and motion history.
    pub(crate) fn pose_with_shadows(
        &mut self,
        input: &[f64],
        bones: &[f32],
        visible: usize,
        total: usize,
    ) {
        self.begin_pose();
        self.append(input, bones, 0..total, Batch::WithShadows { visible });
    }

    fn begin_pose(&mut self) {
        self.shoulders = None;
        self.lamps.clear();
        self.pieces.clear();
        self.shocks.prepare();
        self.missing_geometry = 0;
        self.missing_textures = 0;
        self.unknown_samplers = 0;
        self.bad_palette = 0;
        if !self.skip_motion {
            if let Some(catalog) = &mut self.catalog {
                catalog.motion.begin(&self.vertices);
            }
        }
        self.vertices.clear();
        self.previous.clear();
        self.indices.clear();
        self.draws.clear();
        self.order.clear();
        self.arms = Arms::OWN;
        self.cockpit = false;
    }

    /// The first-person producer reuses bone and record offset zero. Append
    /// its output without overwriting any world-space triangles already posed.
    pub(crate) fn append_view(
        &mut self,
        input: &[f64],
        bones: &[f32],
        count: usize,
        arms: Arms,
    ) {
        self.order.begin_view();
        if count != 0 {
            self.arms = arms;
            self.append(input, bones, 0..count, Batch::FirstPerson);
        }
    }

    fn append(&mut self, input: &[f64], bones: &[f32], records: Range<usize>, batch: Batch<'_>) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        let first_person = matches!(batch, Batch::FirstPerson);
        let body = match batch {
            Batch::Avatar(rig) => Some(rig),
            _ => None,
        };
        catalog.palette.begin_bank();
        let first_record = records.start;
        let Some(rows) = input
            .get(draw::IN_RECORDS..)
            .and_then(|bank| bank.as_chunks::<{ draw::REC_STRIDE }>().0.get(records))
        else {
            return;
        };
        let culling = pose::Culling::new(
            input,
            (first_person && !self.cockpit).then_some(self.arms),
            self.eyes.as_ref(),
            self.fade,
        );
        let far = self.ship_projection.filter(|_| !first_person && body.is_none()
            && (!self.ship_parts.is_empty() || !self.asteroid_parts.is_empty()))
            .map(|zw| pose::Culling::distant(input, zw, self.eyes.as_ref()));
        for (index, row) in rows.iter().enumerate() {
            if first_person {
                self.order.view_row(row);
            }
            let Some(source) = catalog.geometry.get(&(row[draw::REC_GEOMETRY] as u32)) else {
                self.missing_geometry += 1;
                continue;
            };
            if source.indices.is_empty() || row[draw::REC_FADE] >= 1. {
                continue;
            }
            if body.is_some() && (source.skin.is_empty() || row[draw::REC_KIND] != 1.) {
                continue;
            }
            let world = pose::matrix(row, draw::REC_WORLD);
            let sphere = &row[draw::REC_SPHERE..];
            let (center, radius) =
                math::sphere_to_world(&world, &[sphere[0], sphere[1], sphere[2]], sphere[3]);
            // A tracked eye can see the upper sleeve even with the original
            // forearm outside the lens. Both eyes share the same posed mesh.
            let sleeve = source.sleeve.as_deref().filter(|_| first_person && self.eyes.is_some());
            let radius = radius + sleeve.map_or(0., |_| {
                if self.shoulders.is_some() { sleeve::ATTACHED_REACH } else { sleeve::REACH }
            });
            let hidden = matches!(batch, Batch::WithShadows { visible } if index >= visible);
            let reflected = self.reflected.as_ref().filter(|_| !first_person);
            let near_depth = culling.depth_with_mirror(center, radius, reflected).filter(|_| !hidden);
            let far_depth = far.as_ref()
                .filter(|_| !hidden && (self.ship_parts.contains(&index) || self.asteroid_parts.contains(&index)))
                .and_then(|camera| camera.depth(center, radius));
            let flags = row[draw::REC_FLAGS] as u32;
            let mirrored = math::mirrors(&world);
            let cast_shadow = matches!(batch, Batch::WithShadows { .. })
                && flags & draw::NO_SHADOW == 0
                && (1. ..=4.).contains(&row[draw::REC_KIND])
                && self.shadow_region.as_ref().is_none_or(|region| region.instance(row));
            let shadow_only = near_depth.is_none() && far_depth.is_none();
            if shadow_only && !cast_shadow {
                continue;
            }
            let base = self.vertices.len();
            if base.saturating_add(source.vertices.len()) > u32::MAX as usize
                || self.indices.len().saturating_add(source.indices.len()) > u32::MAX as usize
            {
                continue;
            }
            if catalog
                .palette
                .append(
                    &mut self.vertices,
                    source,
                    pose::Pose {
                        row,
                        bones,
                        world: &world,
                        time: input[frame::TIME] as f32,
                    },
                    &mut self.lamps,
                )
                .is_none()
            {
                // A stale joint range cannot invalidate another actor's draw.
                self.bad_palette += 1;
                self.vertices.truncate(base);
                continue;
            }
            if let Some(body) = body {
                self.avatar.fit(body, source, &mut self.vertices[base..]);
            }
            let extension = sleeve.and_then(|s| {
                s.extend(&mut self.vertices, base, input, self.shoulders, self.indices.len() + source.indices.len())
            });
            if !self.skip_motion {
                if shadow_only {
                    // Motion vertices use the same base indices as the color mesh.
                    self.previous
                        .extend(self.vertices[base..].iter().map(|v| v.position));
                } else {
                    catalog
                        .motion
                        .append(row, first_person || body.is_some(), &self.vertices, &mut self.previous);
                }
            }
            let pass = source.surface.pass_blend(row);
            let blend = if pass == Blend::Alpha && row[draw::REC_FADE] > 0. {
                catalog
                    .fades
                    .get(&(row[draw::REC_BLEND] as u32))
                    .copied()
                    .unwrap_or(pass)
            } else {
                pass
            };
            let masked = blend == Blend::Cutout || flags & 4 != 0;
            let detail = (row[draw::REC_DETAIL] as u32)
                .checked_sub(1)
                .and_then(|id| catalog.images.get(&id).copied());
            let bump = (row[draw::REC_BUMP] as u32)
                .checked_sub(1)
                .and_then(|id| catalog.images.get(&id).copied());
            let mut lighting = source.surface.lighting;
            let mut finish = if source.surface.highlights {
                let environment = (row[draw::REC_ENVIRONMENT] as u32)
                    .checked_sub(2)
                    .and_then(|id| catalog.images.get(&id).copied());
                map::Finish::actor(std::array::from_fn(|i| row[draw::REC_SPECULAR + i]))
                    .reflection(environment, row[draw::REC_CONSTANT_GLOSS] > 0.5)
            } else {
                map::Finish::default()
            }.actor_points(!source.surface.no_points, lighting == map::Lighting::Baked)
                .actor_uv(row, detail);
            finish.blended_cutout = masked && matches!(blend, Blend::Alpha | Blend::Add);
            if lighting == map::Lighting::Lit && row[draw::REC_RECEIVE_SHADOW] <= 0.5 {
                lighting = map::Lighting::LitWithoutShadow;
            }
            let count = (row[draw::REC_GROUPS] as usize).min(4);
            let whole = 0..source.indices.len();
            let groups = if count == 0 {
                std::slice::from_ref(&whole)
            } else {
                &source.groups[..count.min(source.groups.len())]
            };
            let piece = if first_person || shadow_only || body.is_some() { 0 } else { self.pieces.append(row) };
            let order = self.order.actor(row, center, pass, source.surface.single_pass);
            let first_index = self.indices.len() as u32;
            for (slot, range) in groups.iter().enumerate() {
                if range.is_empty() {
                    continue;
                }
                let sampler = row[draw::REC_TEXTURES + slot];
                let texture = if sampler >= 0. && sampler < f64::from(u32::MAX) {
                    catalog.images.get(&(sampler as u32)).copied().or_else(|| {
                        self.unknown_samplers += 1;
                        catalog.empty_image
                    })
                } else {
                    self.missing_textures += 1;
                    catalog.empty_image
                };
                let start = self.indices.len() as u32;
                let indices = &source.indices[range.clone()];
                let split = if body.is_some() {
                    Some(self.avatar.append(&mut self.indices, base as u32, indices))
                } else {
                    self.indices.extend(indices.iter().map(|&v| base as u32 + v));
                    None
                };
                if let Some((start, triangles)) = extension {
                    self.indices.extend(triangles.iter().map(|i| start + i));
                }
                let draw = Draw {
                    piece,
                    indices: start..self.indices.len() as u32,
                    texture,
                    bump,
                    finish,
                    blend,
                    lighting,
                    view: first_person,
                    near: near_depth.is_some(),
                    far: far_depth.is_some(),
                    caster_blend: cast_shadow.then_some(if masked && texture.is_some() {
                        Blend::Cutout
                    } else {
                        Blend::Opaque
                    }),
                    shadow_only,
                    side: (flags & 3) as u8,
                    mirrored,
                    order,
                };
                if let Some(split) = split {
                    avatar::submit(draw, split, &mut self.draws);
                } else {
                    self.draws.push(draw);
                }
            }
            if !first_person && body.is_none() && near_depth.is_some() && !source.skin.is_empty() {
                self.shocks.append(
                    first_record + index,
                    row[draw::REC_FADE],
                    &source.vertices,
                    base,
                    first_index..self.indices.len() as u32,
                    center,
                    mirrored,
                );
            }
        }
        catalog.motion.reserve(self.vertices.len());
    }
}
