//! Map-owned meshes and material bindings. One small uniform row is shared
//! by both depth banks, the spray batch and both eyes.
use super::{
    pipelines::{filtered, image, sampler, Material},
    probe::Probe,
    Frame, Look, Mode, Pipelines, Source,
};
use crate::graphics::world::{self, buffer, materials, Materials, Pipeline};
use bfe_render::{effect_resources::Descriptor, ocean_resources, pixel_math::V8};
use wgpu::*;

struct Mesh {
    positions: Buffer,
    indices: Buffer,
    count: u32,
}

impl Mesh {
    fn new(device: &Device, vertices: &[f32], indices: &[u32]) -> Self {
        Self {
            positions: buffer(
                device,
                "sea positions",
                bytemuck::cast_slice(vertices),
                BufferUsages::VERTEX,
            ),
            indices: buffer(
                device,
                "sea triangles",
                bytemuck::cast_slice(indices),
                BufferUsages::INDEX,
            ),
            count: indices.len() as u32,
        }
    }

    fn draw(&self, pass: &mut RenderPass<'_>, instances: u32) {
        pass.set_vertex_buffer(0, self.positions.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..self.count, 0, 0..instances);
    }
}

struct Spray {
    plane: Mesh,
    seeds: Buffer,
    count: u32,
}

impl Spray {
    fn new(device: &Device) -> Self {
        let seeds = ocean_resources::spray_seeds();
        // Ocean spray uses the unscaled 2 x 2 plane. Its UV is exactly
        // position.xy * .5 + .5, so only the position stream is needed.
        let (plane, indices) = Descriptor::plane_geometry();
        Self {
            plane: Mesh::new(device, &plane[..12], &indices.map(u32::from)),
            seeds: buffer(
                device,
                "sea crest seeds",
                bytemuck::cast_slice(&seeds),
                BufferUsages::VERTEX,
            ),
            count: (seeds.len() / 4) as u32,
        }
    }
}

fn clouds(device: &Device, material: &Material, view: &TextureView) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("reflected storm"),
        layout: &material.layout,
        entries: &[sampler(1, &material.sampler), image(5, view)],
    })
}

/// MainTexture and FoamTexture follow the map's trilinear filter. The mask,
/// sky probe and storm panorama have their own immutable sampling policies.
struct Classic {
    images: [TextureView; 2],
    binding: Option<(u16, BindGroup)>,
}

impl Classic {
    fn prepare(&mut self, device: &Device, material: &Material, anisotropy: u16) {
        if self
            .binding
            .as_ref()
            .is_some_and(|(old, _)| *old == anisotropy)
        {
            return;
        }
        let linear = if anisotropy == 1 {
            material.sampler.clone()
        } else {
            use AddressMode::Repeat;
            filtered(device, "classic sea", Repeat, Repeat, anisotropy)
        };
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("classic sea"),
            layout: &material.layout,
            entries: &[
                sampler(1, &linear),
                image(2, &self.images[0]),
                image(3, &self.images[1]),
            ],
        });
        self.binding = Some((anisotropy, group));
    }
}

pub(in crate::graphics::world) struct Resident {
    look: Look,
    mode: Option<Mode>,
    data: Buffer,
    shared: BindGroup,
    classic: Classic,
    surfaces: [Mesh; 2],
    haze: Option<Mesh>,
    spray: Spray,
    probe: Option<Box<Probe>>,
    clouds: Option<(TextureView, BindGroup)>,
}

impl Resident {
    pub(in crate::graphics::world) fn upload(
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        materials: &Materials,
        source: Source,
    ) -> Result<Option<Self>, String> {
        let Some(surface) = source.surface else {
            return Ok(None);
        };
        let grid = surface.grid;
        if grid > device.limits().max_texture_dimension_2d {
            return Err("ocean occupancy exceeds texture limit".into());
        }
        let programs = pipes.load(device);
        let mask = materials::texture(
            device,
            "ocean occupancy",
            [grid; 2],
            TextureFormat::R8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            1,
        );
        queue.write_texture(
            mask.as_image_copy(),
            &surface.mask,
            TexelCopyBufferLayout {
                bytes_per_row: Some(grid),
                ..Default::default()
            },
            mask.size(),
        );
        let look = surface.look;
        let data = buffer(
            device,
            "ocean values",
            bytemuck::bytes_of(&look.params),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let shared = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ocean surface and spray"),
            layout: &programs.shared,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: data.as_entire_binding(),
                },
                image(1, &mask.create_view(&Default::default())),
            ],
        });
        // A missing GL sampler returns black. An absent foam texture first
        // falls back to the main image, exactly as in Ocean::new.
        let empty = std::cell::OnceCell::new();
        let texture = |id: Option<usize>| match id {
            Some(i) => materials.images.get(i).ok_or("unregistered sea texture"),
            None => Ok(empty.get_or_init(|| {
                materials::texture(
                    device,
                    "missing sea texture",
                    [1; 2],
                    world::COLOR,
                    TextureUsages::TEXTURE_BINDING,
                    1,
                )
                .create_view(&Default::default())
            })),
        };
        let classic = Classic {
            images: [texture(source.main)?.clone(), texture(source.foam)?.clone()],
            binding: None,
        };
        let [classic_mesh, rings, sphere] = ocean_resources::geometry::<V8>();
        let surfaces = [classic_mesh, rings].map(|g| Mesh::new(device, &g.vertices, &g.index));
        let haze = look
            .stormy
            .then(|| Mesh::new(device, &sphere.vertices, &sphere.index));
        let clouds = look.stormy.then(|| {
            // A mod-owned sky deliberately has no panorama. The material's
            // ready flag selects the procedural reflection in that case.
            (
                materials.white.clone(),
                clouds(device, &programs.storm, &materials.white),
            )
        });
        Ok(Some(Self {
            look,
            mode: None,
            data,
            shared,
            classic,
            surfaces,
            haze,
            spray: Spray::new(device),
            probe: None,
            clouds,
        }))
    }

    pub(in crate::graphics::world) fn prepare(
        &mut self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipelines,
        frame: Option<&Frame>,
        panorama: Option<&TextureView>,
        light: [f32; 4],
    ) {
        let Some(frame) = frame else {
            self.mode = None;
            return;
        };
        let mode = self.look.mode(frame.enhanced);
        let continuous =
            self.mode == Some(mode) && frame.seconds as f32 >= self.look.params.origin_time[3];
        if mode == Mode::Classic {
            self.classic
                .prepare(device, &pipes.loaded().classic, frame.anisotropy);
        } else if mode == Mode::Dry {
            let probe = self
                .probe
                .get_or_insert_with(|| Box::new(Probe::new(device, pipes)));
            if !continuous {
                probe.invalidate();
            }
        }
        let panorama = panorama.filter(|_| mode == Mode::Storm);
        if let Some(view) = panorama {
            if self.clouds.as_ref().is_none_or(|(bound, _)| bound != view) {
                let bind = clouds(device, &pipes.loaded().storm, view);
                self.clouds = Some((view.clone(), bind));
            }
        }
        let mut next = self.look.params;
        next.publish(frame, continuous, panorama.is_some(), light);
        if self.look.params != next {
            queue.write_buffer(&self.data, 0, bytemuck::bytes_of(&next));
            self.look.params = next;
        }
        self.mode = Some(mode);
    }

    pub(in crate::graphics::world) fn capture(
        &self,
        device: &Device,
        queue: &Queue,
        pipes: &Pipeline,
        world: &world::Resident,
        frame: &Frame,
    ) {
        if let Some(probe) = self.dry_probe() {
            probe.capture_sky(
                device,
                queue,
                &frame.view,
                frame.seconds,
                |pass, frustum| {
                    pass.set_bind_group(2, &world.shadows.receiver, &[]);
                    pass.set_bind_group(3, world.lamps.group(&pipes.lamps), &[]);
                    pipes.draw_sky(pass, world, false, frustum);
                },
            );
        }
    }

    pub(super) fn dry_probe(&self) -> Option<&Probe> {
        self.probe
            .as_deref()
            .filter(|_| self.mode == Some(Mode::Dry))
    }

    pub(in crate::graphics::world) fn active(&self) -> bool {
        self.mode.is_some()
    }

    pub(in crate::graphics::world) fn has_spray(&self) -> bool {
        matches!(self.mode, Some(Mode::Dry | Mode::Storm))
    }

    pub(in crate::graphics::world) fn stormy(&self) -> bool {
        self.mode == Some(Mode::Storm)
    }

    pub(in crate::graphics::world) fn haze(&self) -> Option<(&Buffer, &Buffer, u32)> {
        self.haze
            .as_ref()
            .filter(|_| self.stormy())
            .map(|mesh| (&mesh.positions, &mesh.indices, mesh.count))
    }

    pub(in crate::graphics::world) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
    ) -> usize {
        let Some(mode) = self.mode else { return 0 };
        let p = pipes.loaded();
        let (material, bind) = match mode {
            Mode::Classic => (
                &p.classic,
                &self.classic.binding.as_ref().expect("prepared sea").1,
            ),
            Mode::Dry => (&p.dry, &self.probe.as_ref().expect("prepared dry sky").bind),
            Mode::Storm => (&p.storm, &self.clouds.as_ref().expect("storm defaults").1),
        };
        pass.set_pipeline(&material.variants[usize::from(wide)]);
        pass.set_bind_group(1, &self.shared, &[]);
        pass.set_bind_group(2, bind, &[]);
        self.surfaces[usize::from(mode != Mode::Classic)].draw(pass, 1);
        1
    }

    pub(in crate::graphics::world) fn draw_spray(
        &self,
        pass: &mut RenderPass<'_>,
        pipes: &Pipelines,
        wide: bool,
        depth: &BindGroup,
    ) -> usize {
        if !self.has_spray() {
            return 0;
        }
        pass.set_pipeline(&pipes.loaded().spray[usize::from(wide)]);
        pass.set_bind_group(1, &self.shared, &[]);
        pass.set_bind_group(2, depth, &[]);
        pass.set_vertex_buffer(1, self.spray.seeds.slice(..));
        self.spray.plane.draw(pass, self.spray.count);
        1
    }
}
