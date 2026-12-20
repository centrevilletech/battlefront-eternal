//! Draw-only streams for 2005 actors. Neither the actor read by simulation nor its
//! single joint indices change when the renderer receives extra influences.
use super::{Attribute, Geometry, Library, Scalar};
use bfe_content::{battle::BodyFiles, Value as Source};
use sha2::{Digest, Sha256};

pub(super) fn read(
    g: &mut Geometry,
    body: &BodyFiles,
    library: &Library,
    stem: &str,
) -> Result<(), String> {
    let bones = body.def.get("bones").and_then(Source::as_array).unwrap_or_default().len();
    if let Some(file) = body.def.get("attributesFile").and_then(Source::as_str) {
        let (dir, _) = stem.rsplit_once('/').ok_or("invalid actor path")?;
        let bytes = library.read(&format!("{dir}/{file}"))?;
        return attributed(g, &body.def, &bytes, bones);
    }
    let path = library.path(&format!("{stem}.draw"))?;
    let limit = g.vertices.saturating_mul(52).saturating_add(1 << 20).min(512 << 20);
    let bytes = match bfe_content::files::read_file(&path, limit as u32) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result.map_err(|e| format!("{stem}.draw: {e}"))?,
    };
    apply(g, body, &bytes, bones).map_err(|e| format!("{stem}.draw: {e}"))
}

fn apply(g: &mut Geometry, body: &BodyFiles, bytes: &[u8], bones: usize) -> Result<(), String> {
    let end = bytes.iter().take(1 << 20).position(|&b| b == b'\n').ok_or("missing actor stream header")?;
    let header = bfe_content::json::parse_bytes(&bytes[..end]).map_err(|e| e.to_string())?;
    let digest = header.get("vertices").and_then(Source::as_str).ok_or("missing actor vertex digest")?;
    if digest != format!("{:x}", Sha256::digest(&body.buf)) {
        // A later mod layer replaced the actor without its own extra streams.
        return Ok(());
    }
    let counts = |v: &Source| v.get("vertexCount").and_then(Source::as_f64);
    let expected = body.def.get("parts").and_then(Source::as_array).ok_or("missing actor parts")?;
    let parts = header.get("parts").and_then(Source::as_array).ok_or("missing actor stream parts")?;
    if parts.iter().map(counts).ne(expected.iter().map(counts)) {
        return Err("actor stream part counts differ".into());
    }
    let bytes = &bytes[end + 1..];
    attributed(g, &header, bytes, bones)?;
    for (name, scalar, size) in [
        ("vertexTint", Scalar::U8, 4),
        ("tangent", Scalar::Float, 3),
        ("binormal", Scalar::Float, 3),
    ] {
        let Some(value) = header.get("attributes").and_then(|v| v.get(name)) else { continue };
        let at = value.as_f64().filter(|x| *x >= 0. && x.fract() == 0.).ok_or("invalid attribute offset")? as usize;
        let stride = size * scalar.bytes();
        let span = g.vertices.checked_mul(stride).ok_or("attribute length overflow")?;
        let data = bytes.get(at..at.checked_add(span).ok_or("attribute offset overflow")?)
            .ok_or("truncated actor attribute")?;
        if scalar == Scalar::Float && data.as_chunks::<4>().0.iter().any(|b| !f32::from_le_bytes(*b).is_finite()) {
            return Err("invalid actor tangent basis".into());
        }
        g.attributes.push(Attribute {
            name: name.into(),
            buffer: g.buffers.len(),
            size: size as u32,
            scalar,
            normalized: scalar == Scalar::U8,
            stride,
            offset: 0,
        });
        g.buffers.push(data.to_vec());
    }
    Ok(())
}

fn attributed(g: &mut Geometry, def: &Source, bytes: &[u8], bones: usize) -> Result<(), String> {
    let attrs = |name: &str| {
        g.attributes
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.buffer)
            .ok_or("missing skin attribute")
    };
    let (joints, weights) = (attrs("skinIndex")?, attrs("skinWeight")?);
    let mut vertex = 0;
    for part in def.get("parts").and_then(Source::as_array).unwrap_or(&[]) {
        let n = part
            .get("vertexCount")
            .and_then(Source::as_f64)
            .ok_or("missing vertex count")? as usize;
        if n > g.vertices.saturating_sub(vertex) {
            return Err("character stream exceeds geometry".into());
        }
        if let Some(stream) = part.get("vertexStreams") {
            let count = part
                .get("influencesPerVertex")
                .and_then(Source::as_f64)
                .unwrap_or(1.);
            if ![1., 2., 3., 4.].contains(&count) {
                return Err("invalid skin influence count".into());
            }
            let count = count as usize;
            let extent = n.checked_mul(count * 4).ok_or("skin stream too long")?;
            let payload = |key: &str| -> Result<&[u8], String> {
                let offset = stream
                    .get(key)
                    .and_then(Source::as_f64)
                    .filter(|x| x.is_finite() && *x >= 0. && x.fract() == 0.)
                    .ok_or("missing skin stream offset")? as usize;
                bytes
                    .get(offset..offset.checked_add(extent).ok_or("skin offset overflow")?)
                    .ok_or_else(|| "truncated skin stream".into())
            };
            let js = payload("joints")?;
            let ws = (count != 1).then(|| payload("weights")).transpose()?;
            for v in 0..n {
                let mut sum = 0.;
                for i in 0..4 {
                    let at = (v * count + i) * 4;
                    let (joint, weight) = if i < count {
                        (
                            u32::from_le_bytes(js[at..at + 4].try_into().unwrap()),
                            ws.map_or(1., |w| {
                                f32::from_le_bytes(w[at..at + 4].try_into().unwrap())
                            }),
                        )
                    } else {
                        (0, 0.)
                    };
                    if joint as usize >= bones
                        || joint > u16::MAX as u32
                        || !(0.0..=1.00001).contains(&weight)
                    {
                        return Err("invalid character skin influence".into());
                    }
                    let slot = (vertex + v) * 4 + i;
                    g.buffers[joints][2 * slot..2 * slot + 2]
                        .copy_from_slice(&(joint as u16).to_le_bytes());
                    g.buffers[weights][4 * slot..4 * slot + 4]
                        .copy_from_slice(&weight.to_le_bytes());
                    sum += weight;
                }
                if (sum - 1.).abs() > 1e-4 {
                    return Err("unnormalized character skin weights".into());
                }
            }
        }
        vertex += n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_weighted_influences_reach_the_gpu_attributes() {
        let attrs = [("skinIndex", Scalar::U16), ("skinWeight", Scalar::Float)];
        let mut g = Geometry {
            buffers: vec![vec![0; 8], vec![0; 16]],
            attributes: attrs
                .into_iter()
                .enumerate()
                .map(|(buffer, (name, scalar))| Attribute {
                    name: name.into(),
                    buffer,
                    size: 4,
                    scalar,
                    normalized: false,
                    stride: scalar.bytes() * 4,
                    offset: 0,
                })
                .collect(),
            vertices: 1,
            indices: vec![],
            groups: vec![],
        };
        let source=bfe_content::json::parse(r#"{"parts":[{"vertexCount":1,"influencesPerVertex":4,"vertexStreams":{"joints":0,"weights":16}}]}"#).unwrap();
        let weights = [0.125f32, 0.25, 0.375, 0.25];
        let bytes: Vec<_> = [5u32, 1, 2, 3]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .chain(weights.into_iter().flat_map(f32::to_le_bytes))
            .collect();
        attributed(&mut g, &source, &bytes, 6).unwrap();
        assert_eq!(
            g.buffers[0],
            [5u16, 1, 2, 3]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(g.buffers[1], bytes[16..]);
        assert!(attributed(&mut g, &source, &bytes, 5).is_err());
        assert!(attributed(&mut g, &source, &bytes[..31], 6).is_err());
    }

    #[test]
    fn draw_streams_keep_rigid_vertices_and_ignore_replaced_bodies() {
        let body = BodyFiles {
            def: bfe_content::json::parse(r#"{"parts":[{"vertexCount":1},{"vertexCount":1}]}"#).unwrap(),
            buf: vec![0; 72].into(),
            index_buf: vec![].into(),
        };
        let mut geometry = Geometry {
            vertices: 2, indices: vec![], groups: vec![],
            attributes: [("skinIndex", Scalar::U16), ("skinWeight", Scalar::Float)]
                .into_iter().enumerate().map(|(buffer, (name, scalar))| Attribute {
                    name: name.into(), size: 4, stride: 4 * scalar.bytes(),
                    normalized: false, offset: 0, buffer, scalar,
                }).collect(),
            buffers: vec![
                [2u16, 0, 0, 0].repeat(2).into_iter().flat_map(u16::to_le_bytes).collect(),
                [1f32, 0., 0., 0.].repeat(2).into_iter().flat_map(f32::to_le_bytes).collect(),
            ],
        };
        let header = serde_json::json!({
            "vertices": format!("{:x}", Sha256::digest(&body.buf)),
            "parts": [{"vertexCount":1},{"vertexCount":1,"influencesPerVertex":3,"vertexStreams":{"joints":0,"weights":12}}],
            "attributes": {"vertexTint":24}
        });
        let mut bytes = format!("{header}\n").into_bytes();
        bytes.extend([2u32, 0, 1].into_iter().flat_map(u32::to_le_bytes));
        bytes.extend([0.2f32, 0.5, 0.3].into_iter().flat_map(f32::to_le_bytes));
        bytes.extend([255,255,255,255,0,128,255,100]);
        let mut stale = body.clone();
        stale.buf = vec![1; 72].into();
        let original = geometry.buffers.clone();
        apply(&mut geometry, &stale, &bytes, 3).unwrap();
        assert_eq!(geometry.buffers, original);
        apply(&mut geometry, &body, &bytes, 3).unwrap();
        geometry.validate().unwrap();
        assert_eq!(&geometry.buffers[0][..8], &original[0][..8]);
        assert_eq!(&geometry.buffers[1][..16], &original[1][..16]);
        assert_eq!(&geometry.buffers[0][8..], &[2,0,0,0,1,0,0,0]);
        assert_eq!(crate::geometry::floats(&geometry.buffers[1][16..]).unwrap(), [0.2, 0.5, 0.3, 0.]);
        assert!(geometry.attributes[2].normalized);
        assert_eq!(&geometry.buffers[2][4..], &[0,128,255,100]);
        let n = bytes.len();
        bytes[n-12..n-8].copy_from_slice(&0.1f32.to_le_bytes());
        assert!(apply(&mut geometry, &body, &bytes, 3).unwrap_err().contains("unnormalized"));
    }
}
