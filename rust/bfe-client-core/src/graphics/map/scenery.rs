//! Remap the water patch geometry and the surface texture sequences.
use super::Images;
use serde_json::Value;

/// The water program reads the native position/UV stream directly. Its
/// texture sequences refer to the same remapped library as the other meshes.
pub(in crate::graphics) struct Water {
    pub surface: bfe_content_native::water::Surface,
    pub main: Option<usize>,
    pub frames: [Vec<usize>; 3],
    pub look: Look,
}

/// Aligned with Look in world/water.wgsl.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(in crate::graphics) struct Look {
    pub tint: [f32; 4],
    pub tile_velocity: [f32; 4],
    pub mask_tile_velocity: [f32; 4],
    pub reflection: [f32; 4],
    pub rates: [f32; 4],
    pub available: [f32; 4],
}

pub(super) fn water(
    images: &mut Images<'_>,
    data: &Value,
    source: &crate::water_host::Images,
) -> Result<Option<Water>, String> {
    if ["cells", "patches"]
        .iter()
        .all(|field| data[field].as_array().is_none_or(Vec::is_empty))
    {
        return Ok(None);
    }
    // The water level moves uniformly, so a single quad per flat cell is
    // enough. The content reader appends shorelines with their original UVs.
    let surface = bfe_content_native::water::surface(data, 1, 1)?;
    if surface.index.is_empty() {
        return Ok(None);
    }
    let look = &data["look"];
    let scale = data["scale"].as_f64().filter(|s| *s != 0.).unwrap_or(1.);
    // As in water_resources::defaults, a one-component property applies
    // to both axes. Velocities are measured before tiling.
    let pair = |key: &str, default: [f64; 2]| {
        let Some(a) = look[key][0].as_f64() else {
            return default;
        };
        [a, look[key][1].as_f64().unwrap_or(a)]
    };
    let flow = |tile: &str, scroll: &str| {
        let [u, v] = pair(tile, [1.; 2]);
        let [x, y] = pair(scroll, [0.; 2]);
        [u * scale, v * scale, x / scale, y / scale].map(|n| n as f32)
    };
    let [min, max] = pair("FresnelMinMax", [0.2, 0.9]);
    let rate = |key: &str| look[key][2].as_f64().unwrap_or(0.) as f32;
    let main = source.main.map(|id| images.get(id)).transpose()?;
    let mut sequence = |ids: &[usize]| -> Result<Vec<_>, String> {
        ids.iter().map(|&id| images.get(id)).collect()
    };
    let frames = [
        sequence(&source.normals)?,
        sequence(&source.bumps)?,
        sequence(&source.masks)?,
    ];
    let look = Look {
        tint: std::array::from_fn(|i| {
            (look["RefractionColor"][i].as_f64().unwrap_or(255.) / 255.) as f32
        }),
        tile_velocity: flow("Tile", "Velocity"),
        mask_tile_velocity: flow("SpecularMaskTile", "SpecularMaskScrollSpeed"),
        reflection: [
            min as f32,
            max as f32,
            (look["ReflectionColor"][3].as_f64().unwrap_or(255.) / 255.) as f32,
            f32::from(look["OscillationEnable"][0].as_f64().unwrap_or(1.) > 0.),
        ],
        rates: [
            rate("NormalMapTextures"),
            rate("BumpMapTextures"),
            rate("SpecularMaskTextures"),
            0.,
        ],
        available: [
            f32::from(!frames[0].is_empty()),
            f32::from(!frames[1].is_empty()),
            f32::from(!frames[2].is_empty()),
            f32::from(main.is_some()),
        ],
    };
    Ok(Some(Water {
        surface,
        main,
        frames,
        look,
    }))
}

#[cfg(test)]
#[test]
fn water_preserves_shore_uvs_and_scaled_look_when_frames_are_missing() {
    let data = serde_json::json!({
        "cell": 4., "height": 0., "offset": [0.,0.], "scale": 2.,
        "cells": [[0,0,1]],
        "patches":[{"positions":[[1,0,1],[1,0,2],[2,0,1]],
                    "uvs":[[0.25,0.25],[0.25,0.5],[0.5,0.25]],"indices":[0,1,2]}],
        "look": {
            "Tile":[3], "Velocity":[0.75,-0.5], "SpecularMaskTile":[1,2],
            "SpecularMaskScrollSpeed":[0.5], "FresnelMinMax":[0.1,0.8],
            "OscillationEnable":[0], "ReflectionColor":[255,255,255,102],
            "NormalMapTextures":["absent",5,12]
        }
    });
    let mut images = Images::new(&[]);
    let source = Default::default();
    assert!(water(&mut images, &Value::Null, &source).unwrap().is_none());
    let w = water(&mut images, &data, &source).unwrap().unwrap();
    assert_eq!(w.surface.index, [0, 1, 2]);
    assert_eq!(w.surface.vertices[5..10], [1., 0., 2., 0.25, 0.5]);
    assert_eq!(w.look.tile_velocity, [6., 6., 0.375, -0.25]);
    assert_eq!(w.look.mask_tile_velocity, [2., 4., 0.25, 0.25]);
    assert_eq!(w.look.reflection, [0.1, 0.8, 0.4, 0.]);
    assert_eq!(w.look.available, [0.; 4]);
    assert_eq!(w.look.rates, [12., 0., 0., 0.]);
}
