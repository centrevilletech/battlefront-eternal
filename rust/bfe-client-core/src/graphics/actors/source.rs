//! Cold actor mesh admission. Ranges in a character batch can be disjoint,
//! and several batches may refer to the same authored vertex buffers.
use super::{map, Surface, Vertex};
use bfe_content_native::geometry::{Geometry, Group, Scalar};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct Influences {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

fn influences(mesh: &Geometry) -> Result<Vec<Influences>, String> {
    let find = |name| mesh.attributes.iter().find(|a| a.name == name);
    let (indices, weights) = match (find("skinIndex"), find("skinWeight")) {
        (None, None) => return Ok(Vec::new()),
        (Some(i), Some(w))
            if i.scalar == Scalar::U16
                && i.size == 4
                && w.scalar == Scalar::Float
                && w.size == 4 =>
        {
            (map::rows(mesh, i)?, map::rows(mesh, w)?)
        }
        _ => return Err("invalid actor joint and weight streams".into()),
    };
    indices
        .zip(weights)
        .map(|(i, w)| {
            let joints = std::array::from_fn(|k| u16::from_le_bytes(i.as_chunks::<2>().0[k]));
            let weights = std::array::from_fn(|k| f32::from_le_bytes(w.as_chunks::<4>().0[k]));
            if !weights.iter().all(|v| v.is_finite()) {
                return Err("non-finite actor weights".into());
            }
            Ok(Influences { joints, weights })
        })
        .collect()
}

pub(super) struct Source {
    pub vertices: Vec<Vertex>,
    pub skin: Vec<Influences>,
    pub indices: Vec<u32>,
    pub groups: Vec<Range<usize>>,
    pub sleeve: Option<Box<super::sleeve::Sleeve>>,
    pub surface: Surface,
}

impl Source {
    pub fn new(
        mesh: &Geometry,
        mut surface: Surface,
        groups: impl Iterator<Item = Group>,
    ) -> Result<Self, String> {
        let vertices = map::vertices(mesh)?;
        let skin = influences(mesh)?;
        // A baked part with bit zero clear selects BAKED + NO_POINT.
        // Glow keeps its own material even when it also has baked light.
        if matches!(surface.lighting, map::Lighting::Lit | map::Lighting::Unlit)
            && mesh.attributes.iter().any(|a| a.name == "bakedLight")
        {
            surface.lighting = map::Lighting::Baked;
        }
        let mut source = Self {
            vertices: Vec::new(),
            skin: Vec::new(),
            indices: Vec::new(),
            groups: Vec::new(),
            sleeve: None,
            surface,
        };
        // Skin only vertices referenced by this batch. Preserve triangle and
        // group order, including empty groups that still consume a texture slot.
        let mut remap = vec![u32::MAX; vertices.len()];
        for group in groups {
            let span = mesh
                .indices
                .get(group.first..)
                .and_then(|tail| tail.get(..group.count))
                .ok_or("actor group exceeds index storage")?;
            let start = source.indices.len();
            for &index in span {
                let original = index as usize;
                let target = &mut remap[original];
                if *target == u32::MAX {
                    *target =
                        u32::try_from(source.vertices.len()).map_err(|_| "actor vertex count")?;
                    source.vertices.push(vertices[original]);
                    if !skin.is_empty() {
                        source.skin.push(skin[original]);
                    }
                }
                source.indices.push(*target);
            }
            source.groups.push(start..source.indices.len());
        }
        Ok(source)
    }
}
