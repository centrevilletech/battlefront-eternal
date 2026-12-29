//! The vertex colours of a 2005 map's sky models, from its optional drawing-only pack
//! (`domes/<map>/colors.json`). A cloud layer fades out over its planet, and a landmass into
//! it, by the alpha its model gives each vertex. The world's own mesh records, which the
//! fingerprint hashes, stay as prepared; a copy prepared before the pack existed draws the
//! layers' textures alone.
use crate::geometry::{Attribute, Geometry, Scalar};
use serde::Deserialize;

#[derive(Deserialize)]
struct Pack {
    /// One entry per sky mesh, in the map's mesh order: rgba bytes, or none for plain white.
    meshes: Vec<Option<Vec<u8>>>,
}

/// The colours of the map's `skies` sky meshes, or nothing when the pack is absent, damaged or
/// made for another sky.
pub(crate) fn read(
    read: impl Fn(&str) -> Result<Vec<u8>, String>,
    map_path: &str,
    skies: usize,
) -> Vec<Option<Vec<u8>>> {
    let path = format!("domes/{}/colors.json", map_path.trim_start_matches("maps/"));
    let Ok(bytes) = read(&path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Pack>(&bytes) {
        Ok(pack) if pack.meshes.len() == skies => pack.meshes,
        Ok(_) => {
            eprintln!("{path}: made for another sky, left out");
            Vec::new()
        }
        Err(e) => {
            eprintln!("{path}: {e}");
            Vec::new()
        }
    }
}

/// Gives a sky mesh its colours. Those of other geometry are left out.
pub(crate) fn tint(geometry: &mut Geometry, colors: Vec<u8>) {
    if geometry.vertices.checked_mul(4) != Some(colors.len())
        || geometry.attributes.iter().any(|a| a.name == "color")
    {
        return;
    }
    geometry.attributes.push(Attribute {
        name: "color".into(),
        buffer: geometry.buffers.len(),
        size: 4,
        scalar: Scalar::U8,
        normalized: true,
        stride: 4,
        offset: 0,
    });
    geometry.buffers.push(colors);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sky_mesh_takes_only_colors_made_for_it() {
        let stored = |path: &str| match path {
            "domes/orbit/colors.json" => Ok(br#"{"meshes":[null,[255,255,255,0,128,64,0,255]]}"#.to_vec()),
            "domes/torn/colors.json" => Ok(b"{".to_vec()),
            _ => Err("missing".to_string()),
        };
        let colors = read(stored, "maps/orbit", 2);
        assert_eq!(colors, [None, Some(vec![255, 255, 255, 0, 128, 64, 0, 255])]);
        assert!(read(stored, "maps/orbit", 3).is_empty(), "another sky's");
        assert!(read(stored, "maps/torn", 1).is_empty());
        assert!(read(stored, "maps/older", 1).is_empty());

        let positions = Attribute {
            name: "position".into(),
            buffer: 0,
            size: 3,
            scalar: Scalar::Float,
            normalized: false,
            stride: 12,
            offset: 0,
        };
        let mut mesh = Geometry {
            vertices: 2,
            buffers: vec![vec![0; 24]],
            attributes: vec![positions],
            indices: Vec::new(),
            groups: Vec::new(),
        };
        tint(&mut mesh, vec![255; 4]);
        assert_eq!(mesh.attributes.len(), 1, "one vertex's colours do not fit two");
        tint(&mut mesh, colors[1].clone().unwrap());
        mesh.validate().unwrap();
        let color = &mesh.attributes[1];
        assert_eq!((color.name.as_str(), color.size, color.normalized), ("color", 4, true));
        assert_eq!(mesh.buffers[color.buffer][4..], [128, 64, 0, 255]);
    }
}
