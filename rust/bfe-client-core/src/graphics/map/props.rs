//! Placed models already use the battle reader's selected look and rig batches.
//! A rigid bind pose can share geometry across every placement of that look.
use super::super::actors::{fold_bone, skin};
use super::super::world::placements::Binding;
use super::{Images, Mesh, Vertex, IDENTITY};
use bfe_content_native::{
    placed::{Part, Placements},
    BattleContent,
};
use std::collections::HashMap;
use std::rc::Rc;

pub(super) fn append(
    meshes: &mut Vec<Mesh>,
    images: &mut Images<'_>,
    content: &BattleContent,
    placed: &Placements,
) -> Result<Vec<Vec<Binding>>, String> {
    let mut rigid: HashMap<_, (&Part, usize)> = HashMap::new();
    let start = meshes.len();
    let mut bindings: Vec<Vec<Binding>> = Vec::new();
    let mut next_record = 0;
    for part in &placed.parts {
        // Static scene admission consumes a record for each resolved part,
        // even for an empty index stream. Keep that exact numbering while
        // grouping copies of a mesh in a different order on the GPU.
        let Some(source) = content.placed_mesh(&part.model, part.source) else {
            continue;
        };
        let record = next_record;
        next_record += 1;
        if part.index.is_empty() {
            continue;
        }
        let transform = rigid_transform(part);
        let binding = Binding::new(record, part, transform);
        let key = (part.model.as_str(), part.source, part.geometry_key.as_str());
        if let (Some(transform), Some(&(first, index))) = (transform, rigid.get(&key)) {
            if same_batch(first, part) {
                let mesh: &mut Mesh = &mut meshes[index];
                mesh.transforms.push(transform);
                bindings[index - start].push(binding);
                continue;
            }
        }
        let material = &source.material;
        let texture = material.texture.map(|id| images.get(id)).transpose()?;
        let vertices = build_vertices(part, transform.is_none())
            .map_err(|e| format!("Placed model {}: {e}", part.model))?;
        let mut mesh = Mesh::new(
            vertices,
            part.index.clone(),
            transform.unwrap_or_else(|| part.matrix.map(|e| e as f32)),
            material,
            texture,
        );
        mesh.bump = material.bump.map(|id| images.get(id)).transpose()?;
        if matches!(mesh.lighting, super::Lighting::Lit | super::Lighting::Unlit)
            && part.colours.as_ref().is_some_and(|c| !c.light.is_empty())
        {
            mesh.lighting = super::Lighting::Baked;
        }
        mesh.finish = super::Finish::mesh(material, true)
            .actor_points(material.flags & 1 != 0, mesh.lighting == super::Lighting::Baked);
        mesh.finish.model_images(material, images)?;
        if transform.is_some() {
            rigid.insert(key, (part, meshes.len()));
        }
        meshes.push(mesh);
        bindings.push(vec![binding]);
    }
    Ok(bindings)
}

fn same_batch(a: &Part, b: &Part) -> bool {
    let colors_match = match (&a.colours, &b.colours) {
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    colors_match
        && a.positions == b.positions
        && a.normals == b.normals
        && a.uv == b.uv
        && a.index == b.index
}

fn rigid_transform(part: &Part) -> Option<[f32; 16]> {
    if part.weights.is_empty() {
        return Some(part.matrix.map(|e| e as f32));
    }
    // Bone rows include placement. If they coincide, bind_inverse cancels
    // the attached part's world matrix and the one bone row is the instance.
    let (bones, tail) = part.bones.as_chunks::<16>();
    let first = *bones.first()?;
    (tail.is_empty() && bones.iter().all(|bone| *bone == first)).then_some(first)
}

fn build_vertices(part: &Part, posed: bool) -> Result<Vec<Vertex>, &'static str> {
    let (positions, tail) = part.positions.as_chunks::<3>();
    let normals = part.normals.as_chunks::<3>().0;
    let uvs = part.uv.as_chunks::<2>().0;
    if !tail.is_empty() || part.index.iter().any(|&i| i as usize >= positions.len()) {
        return Err("invalid position or index stream");
    }
    let mut vertices: Vec<Vertex> = positions
        .iter()
        .enumerate()
        .map(|(i, &position)| Vertex {
            position,
            normal: normals.get(i).copied().unwrap_or([0., 1., 0.]),
            uv: uvs.get(i).copied().unwrap_or_default(),
            ..Vertex::default()
        })
        .collect();
    if posed {
        let bind = IDENTITY.map(f64::from);
        let palette: Vec<_> = part
            .bones
            .as_chunks::<16>()
            .0
            .iter()
            .map(|bone| fold_bone(&part.bind_inverse, bone, &bind))
            .collect();
        let joints = part.joints.as_chunks::<4>().0;
        let weights = part.weights.as_chunks::<4>().0;
        if weights.len() != vertices.len() || joints.len() != vertices.len() {
            return Err("invalid skin streams");
        }
        for (i, v) in vertices.iter_mut().enumerate() {
            (v.position, v.normal) = skin(v.position, v.normal, joints[i], weights[i], &palette)
                .ok_or("joint outside palette")?;
        }
    }
    if let Some(colors) = &part.colours {
        let baked = !colors.light.is_empty();
        for (stream, separate_tint) in [(&colors.tint, baked), (&colors.light, false)] {
            if stream.is_empty() {
                continue;
            }
            let (rgba, tail) = stream.as_chunks::<16>();
            if !tail.is_empty() || rgba.len() != vertices.len() {
                return Err("invalid color stream");
            }
            for (v, channels) in vertices.iter_mut().zip(rgba) {
                let words = channels.as_chunks::<4>().0;
                let rgb = std::array::from_fn(|i| f32::from_le_bytes(words[i]));
                v.actor_rgb(rgb, separate_tint);
            }
        }
    }
    Ok(vertices)
}
