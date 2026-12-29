use super::Vertex;
use bfe_content_native::geometry::{Attribute, Geometry, Scalar};

/// World buckets can interleave tangents and colors in different orders.
/// Offsets and strides are bytes, including the independent painted-layer buffer.
pub(crate) fn rows<'a>(
    geometry: &'a Geometry,
    attr: &Attribute,
) -> Result<impl Iterator<Item = &'a [u8]>, String> {
    let width = attr.scalar.bytes() * attr.size as usize;
    let stride = if attr.stride == 0 { width } else { attr.stride };
    let data = geometry
        .buffers
        .get(attr.buffer)
        .and_then(|buf| buf.get(attr.offset..))
        .ok_or("missing attribute buffer")?;
    if width == 0
        || stride < width
        || data.len() < width
        || (data.len() - width) / stride + 1 < geometry.vertices
    {
        return Err(format!("Invalid {} stream", attr.name));
    }
    Ok(data
        .chunks(stride)
        .take(geometry.vertices)
        .map(move |row| &row[..width]))
}

fn floats<const N: usize>(bytes: &[u8]) -> [f32; N] {
    let words = bytes.as_chunks::<4>().0;
    std::array::from_fn(|i| f32::from_le_bytes(words[i]))
}

pub(crate) fn vertices(geometry: &Geometry) -> Result<Vec<Vertex>, String> {
    geometry.validate()?;
    if geometry.vertices == 0 {
        return Ok(Vec::new());
    }
    if !geometry.attributes.iter().any(|a| a.name == "position") {
        return Err("missing positions".into());
    }
    let mut vertices = vec![Vertex::default(); geometry.vertices];
    let baked = geometry.attributes.iter().any(|a| a.name == "bakedLight");
    for attr in &geometry.attributes {
        let separate_tint = baked && attr.name == "vertexTint";
        let stream = rows(geometry, attr)?;
        for (v, row) in vertices.iter_mut().zip(stream) {
            match (attr.name.as_str(), attr.scalar, attr.size) {
                ("position", Scalar::Float, 3) => v.position = floats(row),
                ("normal", Scalar::Float, 3) => v.normal = floats(row),
                ("uv", Scalar::Float, 2) => v.uv = floats(row),
                ("color", Scalar::Float, 4) => v.color = floats(row),
                ("color", Scalar::U8, 4) if attr.normalized => v.color = std::array::from_fn(|i| f32::from(row[i]) / 255.),
                ("weights0", Scalar::U8, 4) => v.weights0.copy_from_slice(row),
                ("weights1", Scalar::U8, 4) => v.weights1.copy_from_slice(row),
                ("vertexTint" | "bakedLight", Scalar::Float, 4) => {
                    v.actor_rgb(floats(row), separate_tint);
                }
                ("vertexTint" | "bakedLight", Scalar::U8, 4) if attr.normalized => {
                    let rgb = std::array::from_fn(|i| f32::from(row[i]) / 255.);
                    v.actor_rgb(rgb, separate_tint);
                }
                ("tangent" | "binormal" | "skinIndex" | "skinWeight", _, _) => break,
                _ => return Err(format!("Unsupported vertex attribute {}", attr.name)),
            }
        }
    }
    Ok(vertices)
}
