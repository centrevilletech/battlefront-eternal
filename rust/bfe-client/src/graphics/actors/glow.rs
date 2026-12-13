//! Mesh-based flashes and model particles use the actor vertex buffer.
//! They have a separate handle namespace from ordinary character geometry.
use super::{map, order, Actors, Blend, Draw, Vertex};
use bfe_content_native::geometry::Geometry;
use bfe_render::effects as fx;

pub(super) struct Model {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    texture: Option<usize>,
    blend: Blend,
    diffuse: usize,
    opacity: usize,
}

impl Actors {
    /// The 2004 melee strips reuse the same diffuse/opacity model records
    /// as flashes. Their geometry comes from the retained primitive bank.
    pub(crate) fn admit_strip(
        &mut self,
        handle: u32,
        mesh: &bfe_render::actor_resources::Geometry,
        texture: u32,
        [diffuse, opacity]: [usize; 2],
    ) -> Result<(), String> {
        use crate::graphics::primitive::attribute;
        let Some(catalog) = &mut self.catalog else {
            return Ok(());
        };
        let positions = attribute::<3>(mesh, "position").ok_or("missing strip positions")?;
        let uvs = attribute::<2>(mesh, "uv").ok_or("missing strip UVs")?;
        if positions.len() != mesh.facts.count || uvs.len() != mesh.facts.count {
            return Err("invalid blade strip".into());
        }
        let vertices = positions
            .into_iter()
            .zip(uvs)
            .map(|(position, uv)| Vertex {
                position,
                uv,
                ..Default::default()
            })
            .collect();
        catalog.effects.insert(
            handle,
            Model {
                vertices,
                indices: mesh.index.clone(),
                texture: catalog.images.get(&texture).copied(),
                blend: Blend::Add,
                diffuse,
                opacity,
            },
        );
        Ok(())
    }

    pub(crate) fn admit_effect(
        &mut self,
        handle: u32,
        geometry: &Geometry,
        texture: Option<usize>,
        alpha: bool,
        [diffuse, opacity]: [usize; 2],
    ) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        let vertices = match map::vertices(geometry) {
            Ok(vertices) => vertices,
            Err(reason) => {
                eprintln!("wgpu: skipping effect model {handle} ({reason})");
                return;
            }
        };
        catalog.effects.insert(
            handle,
            Model {
                vertices,
                indices: geometry.indices.clone(),
                texture,
                blend: if alpha { Blend::Alpha } else { Blend::Add },
                diffuse,
                opacity,
            },
        );
    }

    pub(crate) fn append_effects(&mut self, input: &[f64], data: &[f32], matrices: &[f64]) {
        let records = input[fx::DRAW_AT..]
            .as_chunks::<{ fx::DRAW_STRIDE }>().0.iter()
            .take(input[fx::IN_DRAWS] as usize)
            .enumerate()
            .filter(|(_, row)| row[0] == fx::KIND_MODEL as f64)
            .map(|(i, row)| (row[1] as u32, row[2] as usize, row[3] as usize, order::Effect::new(row, i)));
        self.append_models(records, data, matrices, false);
    }

    pub(crate) fn append_view_effects(&mut self, input: &[f64], data: &[f32], matrices: &[f64]) {
        use bfe_render::{actor_layout::kind::VIEW_MODEL, view};
        self.order.view_order(input);
        let records = input[view::IN_FIRST_DRAW..]
            .as_chunks::<{ view::DRAW }>().0.iter()
            .take(input[view::IN_DRAWS] as usize)
            .enumerate()
            .filter(|(_, row)| row[view::D_PROGRAM] == VIEW_MODEL as f64)
            .map(|(i, row)| {
                (
                    row[view::D_GEOMETRY] as u32,
                    row[view::D_RANGE] as usize,
                    row[view::D_RANGE + 1] as usize,
                    order::Effect::view(i),
                )
            });
        self.append_models(records, data, matrices, true);
    }

    fn append_models(
        &mut self,
        records: impl Iterator<Item = (u32, usize, usize, order::Effect)>,
        data: &[f32],
        matrices: &[f64],
        view: bool,
    ) {
        let Some(catalog) = &mut self.catalog else {
            return;
        };
        if catalog.effects.is_empty() {
            return;
        }
        for (id, matrix_at, values_at, effect) in records {
            let Some(model) = catalog.effects.get(&id) else {
                continue;
            };
            let Some(values) = data.get(values_at..) else {
                continue;
            };
            let Some(rgb) = values.get(model.diffuse..model.diffuse + 3) else {
                continue;
            };
            let Some(&opacity) = values.get(model.opacity) else {
                continue;
            };
            let Some(matrix) = matrices
                .get(matrix_at..)
                .and_then(|m| m.first_chunk::<16>())
            else {
                continue;
            };
            if opacity <= 0. || model.indices.is_empty() {
                continue;
            }
            let base = self.vertices.len() as u32;
            let start = self.indices.len() as u32;
            for mut v in model.vertices.iter().copied() {
                let [x, y, z] = v.position.map(f64::from);
                let position = bfe_render::math::transform4(matrix, [x, y, z, 1.]);
                v.position = [position[0] as f32, position[1] as f32, position[2] as f32];
                v.color = [rgb[0], rgb[1], rgb[2], opacity];
                if !self.skip_motion {
                    self.previous.push(v.position);
                }
                self.vertices.push(v);
            }
            self.indices.extend(model.indices.iter().map(|i| base + *i));
            self.draws.push(Draw {
                piece: 0,
                indices: start..self.indices.len() as u32,
                texture: model.texture,
                bump: None,
                finish: Default::default(),
                blend: model.blend,
                lighting: map::Lighting::Effect,
                view,
                near: true,
                far: false,
                caster_blend: None,
                shadow_only: false,
                side: 2,
                mirrored: bfe_render::math::mirrors(matrix),
                order: Some(self.order.effect(effect)),
            });
        }
        catalog.motion.reserve(self.vertices.len());
    }
}
