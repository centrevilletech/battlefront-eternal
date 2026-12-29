use super::{vertices, Blend, Images, Lighting, Mesh, SkyMode, Terrain, Vertex, IDENTITY};
use bfe_content_native::{
    loader::{Material, MaterialKind},
    BattleContent, GameFamily,
};

pub(super) fn append(
    meshes: &mut Vec<Mesh>,
    images: &mut Images<'_>,
    content: &BattleContent,
    (layer_ids, details): (&[Vec<usize>], &[Option<usize>]),
    sky_modes: &[SkyMode],
    lamps: &mut crate::graphics::world::lamps::Frame,
) -> Result<(), String> {
    let second = content.family == GameFamily::Swbf2;
    let distance = &content.map["distance"];
    let space = second
        && distance["lowRes"].is_null()
        && distance["nearScene"][3]
            .as_f64()
            .is_some_and(|v| v >= 1000.);
    let mut sky = Vec::new();
    for (index, source) in content.world.iter().enumerate() {
        let geometry = &source.geometry;
        let material = &source.material;
        if geometry.vertices == 0 || geometry.indices.is_empty() {
            continue;
        }
        // The loader puts the far material directly after its height field.
        // Reuse that mesh's buffers and placement bounds in both passes.
        if material.kind == MaterialKind::Terrain && material.far && source.name == "far-terrain" {
            continue;
        }
        let mut vertices =
            vertices(geometry).map_err(|err| format!("World mesh {index}: {err}"))?;
        let layers = layer_ids.get(index).map_or(&[][..], Vec::as_slice);
        let terrain = if material.kind == MaterialKind::Terrain {
            let detail = details.get(index).copied().flatten();
            let mut ground = ground(&mut vertices, material, layers, detail, images, second, index)?;
            if let (Some(ground), Some(far)) = (&mut ground, content.world.get(index + 1)) {
                if far.material.far && far.name == "far-terrain" {
                    if let Some(texture) = far.material.texture {
                        let repeat =
                            far.material.record["lowResScale"].as_f64().unwrap_or(1.) as f32;
                        if overview_uv(&mut vertices, repeat, ground.projection.terrain_bounds) {
                            ground.overview = Some(images.get(texture)?);
                        }
                    }
                }
            }
            ground
        } else {
            // GL tests the texture alone for cutouts. The fourth channel of
            // baked light or tint is only opacity on blended surfaces. Keep
            // both the colour and caster masks independent of it.
            if Blend::from(material) == Blend::Cutout
                && geometry.attributes.iter().any(|a| a.name == "color")
            {
                for v in &mut vertices {
                    v.color[3] = 1.;
                }
            }
            None
        };
        let texture = match terrain.as_ref() {
            Some(ground) => Some(ground.layers[0].0),
            None => material.texture.map(|id| images.get(id)).transpose()?,
        };
        let mut mesh = Mesh::new(
            vertices,
            geometry.indices.clone(),
            IDENTITY,
            material,
            texture,
        );
        if material.kind != MaterialKind::Terrain {
            mesh.bump = material.bump.map(|id| images.get(id)).transpose()?;
            mesh.finish.model_images(material, images)?;
        }
        mesh.terrain = terrain;
        lamps.world_mesh(&mut mesh, index, material.kind, material.flags);
        super::plants::tag(&mut mesh, &source.name, &material.record, &content.map["treeCanopies"])?;
        if mesh.sky {
            let layer = material.record["skyLayer"].as_f64().unwrap_or(0.);
            if space {
                for i in [0, 5, 10] {
                    mesh.transforms[0][i] = 100.;
                }
            }
            let mode = sky_modes.get(index).copied().unwrap_or(SkyMode::Opaque);
            mesh.double_sided = mode != SkyMode::Opaque;
            mesh.blend = match mode {
                SkyMode::Stars => {
                    mesh.lighting = Lighting::Stars;
                    Blend::Opaque
                }
                SkyMode::AlphaTest => Blend::Cutout,
                SkyMode::Blended if mesh.blend == Blend::Add => Blend::Add,
                SkyMode::Blended => Blend::Alpha,
                SkyMode::Opaque => Blend::Opaque,
            };
            // The layer's height rule and texture scroll travel in the vertex
            // colour, so layers sharing a picture can move independently in
            // each eye. The colour itself moves to the unused paint weights.
            let pair = |v: &serde_json::Value| {
                let pair: [f32; 2] = [v[0].as_f64()? as f32, v[1].as_f64()? as f32];
                pair.iter().all(|x| x.is_finite()).then_some(pair)
            };
            let record = &material.record;
            let [follow, height] = pair(&record["skyFollow"]).unwrap_or([1., 0.]);
            let [u, v] = if second && mode == SkyMode::Blended {
                pair(&record["scroll"])
                    .or_else(|| pair(&record["material"]["scroll"]))
                    .unwrap_or_default()
            } else {
                [0., 0.]
            };
            for vertex in &mut mesh.vertices {
                vertex.weights0 = if second { vertex.color.map(|c| (c * 255.).round() as u8) } else { [255; 4] };
                vertex.color = [follow, height, u, v];
            }
            sky.push((layer, mesh));
        } else {
            meshes.push(mesh);
        }
    }
    sky.sort_by(|a, b| a.0.total_cmp(&b.0));
    meshes.splice(..0, sky.into_iter().map(|(_, mesh)| mesh));
    Ok(())
}

/// The overview is aligned to this terrain's XZ bounds. Painted layers
/// sample in world space, leaving the mesh UV available for the overview.
pub(super) fn overview_uv(vertices: &mut [Vertex], repeat: f32, bounds: Option<[f32; 4]>) -> bool {
    let repeat = if repeat.is_finite() && repeat > 0. {
        repeat
    } else {
        1.
    };
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    for v in vertices.iter() {
        for axis in 0..2 {
            let p = v.position[axis * 2];
            lo[axis] = lo[axis].min(p);
            hi[axis] = hi[axis].max(p);
        }
    }
    if let Some([x0, z0, x1, z1]) = bounds {
        if x0 <= lo[0] && z0 <= lo[1] && x1 >= hi[0] && z1 >= hi[1] {
            lo = [x0, z0];
            hi = [x1, z1];
        }
    }
    let span = [hi[0] - lo[0], hi[1] - lo[1]];
    if !span.iter().all(|s| s.is_finite() && *s > 0.) {
        return false;
    }
    for v in vertices {
        v.uv = std::array::from_fn(|i| (v.position[i * 2] - lo[i]) / span[i] * repeat);
    }
    true
}

fn ground(
    vertices: &mut [Vertex],
    material: &Material,
    ids: &[usize],
    detail: Option<usize>,
    images: &mut Images<'_>,
    second: bool,
    source: usize,
) -> Result<Option<Terrain>, String> {
    let scale = |i: usize| {
        material.record["scales"][i]
            .as_f64()
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value > 0.)
            .unwrap_or(8.)
    };
    let first_scale = scale(0);
    let mut layers = Vec::new();
    for (i, id) in ids.iter().take(8).enumerate() {
        layers.push((images.get(*id)?, scale(i)));
    }
    if layers.is_empty() {
        if let Some(id) = material.texture {
            layers.push((images.get(id)?, first_scale));
        }
    }
    // As in terrain_layer_mask, an entirely absent/empty paint stream uses
    // the original two-layer material. A zero in one row is still paint.
    let painted = vertices.iter().any(|v| {
        v.weights0
            .iter()
            .chain(&v.weights1)
            .take(layers.len())
            .any(|&w| w != 0)
    });
    let mut baked = [0f32; 3];
    for vertex in &mut *vertices {
        let [x, _, z] = vertex.position;
        vertex.uv = [x / first_scale, z / first_scale];
        let mut weights = [0; 8];
        weights[..4].copy_from_slice(&vertex.weights0);
        weights[4..].copy_from_slice(&vertex.weights1);
        weights[layers.len()..].fill(0);
        if !painted && !layers.is_empty() {
            // Older two-layer maps store the blend in the baked color's alpha.
            let second = if layers.len() > 1 {
                (vertex.color[3].clamp(0., 1.) * 255.).round() as u8
            } else {
                0
            };
            weights[0] = 255 - second;
            weights[1] = second;
        }
        vertex.weights0.copy_from_slice(&weights[..4]);
        vertex.weights1.copy_from_slice(&weights[4..]);
        vertex.color[3] = 1.;
        if !second {
            for (peak, channel) in baked.iter_mut().zip(vertex.color) {
                *peak = peak.max(channel);
            }
        }
    }
    if layers.is_empty() {
        return Ok(None);
    }
    // Match the material compiler's TERRAIN_RELIGHT threshold for terrain
    // with no slope shading baked into its vertex colours.
    let relight = !second
        && vertices
            .iter()
            .filter(|v| {
                baked
                    .iter()
                    .zip(v.color)
                    .all(|(&peak, channel)| (peak - channel).abs() < 0.02)
            })
            .count() as f64
            > vertices.len() as f64 * 0.85;
    Ok(Some(Terrain {
        source,
        reduced: Vec::new(),
        projection: serde_json::from_value(material.record.clone())
            .map_err(|e| format!("invalid terrain projection: {e}"))?,
        layers,
        detail: detail.map(|id| images.get(id)).transpose()?,
        overview: None,
        painted,
        baked,
        relight,
    }))
}
