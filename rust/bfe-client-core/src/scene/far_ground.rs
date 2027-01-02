//! The far ground of a 2005 map. The game reads a map's small picture of its ground, but
//! on any graphics card with shaders it draws the far ground with the near ground's own
//! layers, so nobody ever saw that picture, and a mod's may be anything. The far scene
//! here draws one picture over the whole ground: it is painted from those layers.

use bfe_content_native::loader::{MaterialKind, Mesh};
use bfe_content_native::textures::{Image, Library};
use bfe_render::static_world::TerrainProjection;
use bfe_render::texture_format::Format;
use serde::Deserialize;

const SLOTS: usize = 8;
/// Texels along each side of the picture: about two metres each on a large map.
const SIZE: usize = 1024;

/// One layer's picture, shrunk so that a texel of it is about one of the far picture's.
struct Layer {
    side: usize,
    colors: Vec<[f32; 3]>,
    tile: [f32; 4],
}

impl Layer {
    fn new(rgba: &[u8], size: [usize; 2], tile: [f32; 4], texel: f32) -> Option<Self> {
        let [width, height] = size;
        let texels = rgba.as_chunks::<4>().0;
        if width == 0 || height == 0 || texels.len() != width * height {
            return None;
        }
        // The tile's length in metres is one over its frequency.
        let metres = 1. / tile[2].hypot(tile[3]).max(1e-6);
        let side = ((metres / texel).round() as usize).clamp(1, width.min(height));
        let mut sums = vec![([0f32; 3], 0f32); side * side];
        for (i, t) in texels.iter().take(width * height).enumerate() {
            let at = i / width * side / height * side + i % width * side / width;
            for (sum, v) in sums[at].0.iter_mut().zip(t) {
                *sum += f32::from(*v);
            }
            sums[at].1 += 1.;
        }
        Some(Self { side, colors: sums.into_iter().map(|(c, n)| c.map(|v| v / n.max(1.))).collect(), tile })
    }

    /// Blended between texels: the nearest one alone beats against the far picture's own
    /// texels, and the ground shows a coarse grid the layer does not have.
    fn at(&self, p: [f32; 3]) -> [f32; 3] {
        let [u, v, along, across] = self.tile;
        let (u, v) = (p[u as usize], p[v as usize]);
        let cell = |v: f32| {
            let v = v * self.side as f32 - 0.5;
            let low = v.floor();
            let first = (low as i32).rem_euclid(self.side as i32) as usize;
            (first, if first + 1 == self.side { 0 } else { first + 1 }, v - low)
        };
        let ((x0, x1, fx), (z0, z1, fz)) = (cell(u * along - v * across), cell(v * along + u * across));
        let texel = |x: usize, z: usize| self.colors[z * self.side + x];
        let (a, b, c, d) = (texel(x0, z0), texel(x1, z0), texel(x0, z1), texel(x1, z1));
        std::array::from_fn(|i| (a[i] * (1. - fx) + b[i] * fx) * (1. - fz) + (c[i] * (1. - fx) + d[i] * fx) * fz)
    }
}

fn positions(mesh: &Mesh) -> Option<Vec<[f32; 3]>> {
    let a = mesh.geometry.attributes.iter().find(|a| a.name == "position")?;
    let bytes = mesh.geometry.buffers.get(a.buffer)?;
    (0..mesh.geometry.vertices).map(|i| {
        let row = bytes.get(i * a.stride + a.offset..)?.as_chunks::<4>().0;
        let p = [f32::from_le_bytes(*row.first()?), f32::from_le_bytes(*row.get(1)?), f32::from_le_bytes(*row.get(2)?)];
        p.iter().all(|v| v.is_finite()).then_some(p)
    }).collect()
}

fn is_near(mesh: &Mesh) -> bool {
    mesh.material.kind == MaterialKind::Terrain && !mesh.material.far
}
fn is_far(mesh: &Mesh) -> bool {
    mesh.material.kind == MaterialKind::Terrain && mesh.material.far && mesh.name == "far-terrain"
}

/// Gives every far ground of the world the picture painted from the near ground's layers
/// (`layer_ids`, beside the meshes). Ground without paint keeps the map's own picture.
pub(super) fn paint(textures: &mut Library, world: &mut [Mesh], layer_ids: &[Vec<usize>]) {
    if let Some(picture) = picture(textures, world, layer_ids) {
        let id = textures.images.len();
        textures.images.push(picture);
        for far in world.iter_mut().filter(|m| is_far(m)) {
            far.material.texture = Some(id);
            far.material.record["lowResScale"] = 1.into();
        }
    }
}

fn picture(textures: &Library, world: &[Mesh], layer_ids: &[Vec<usize>]) -> Option<Image> {
    let own = world.iter().find(|m| is_far(m))?;
    let near: Vec<(&Mesh, &Vec<usize>)> = world.iter().zip(layer_ids).filter(|(m, _)| is_near(m)).collect();
    let grounds: Vec<Vec<[f32; 3]>> = near.iter().map(|(m, _)| positions(m)).collect::<Option<_>>()?;
    // The far picture lies over the whole height field: the bounds its palettes share, or
    // those of the only one.
    let shared = near.first()?.0.material.record["terrainBounds"].as_array()
        .and_then(|b| <[f32; 4]>::try_from(b.iter().filter_map(|v| v.as_f64().map(|v| v as f32)).collect::<Vec<_>>()).ok());
    let [x0, z0, x1, z1] = match shared {
        Some(bounds) => bounds,
        None if near.len() == 1 => grounds[0].iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
            [b[0].min(p[0]), b[1].min(p[2]), b[2].max(p[0]), b[3].max(p[2])]
        }),
        None => return None,
    };
    let span = [x1 - x0, z1 - z0];
    if !span.iter().all(|v| v.is_finite() && *v > 0.) {
        return None;
    }
    let step = span.map(|v| v / SIZE as f32);
    let mut out = vec![255u8; SIZE * SIZE * 4];
    own_picture(textures, own, &mut out);
    let mut painted = false;
    for ((mesh, ids), points) in near.iter().zip(&grounds) {
        let Some((weights, [])) = mesh.geometry.buffers.get(1).map(|w| w.as_chunks::<SLOTS>()) else { continue };
        if weights.len() < points.len() || !weights.iter().flatten().any(|w| *w != 0) {
            continue;
        }
        let record = &mesh.material.record;
        let projection = TerrainProjection::deserialize(record).unwrap_or_default();
        let layers: Vec<Layer> = ids.iter().take(SLOTS).enumerate().map(|(i, &id)| {
            let scale = record["scales"][i].as_f64().filter(|v| v.is_finite() && *v > 0.).unwrap_or(8.) as f32;
            let image = textures.images.get(id)?;
            Layer::new(&textures.cpu_pixels(id).ok()?, [image.width as usize, image.height as usize], projection.tile(i, scale), step[0].max(step[1]))
        }).collect::<Option<_>>()?;
        for t in mesh.geometry.indices.as_chunks::<3>().0 {
            let [a, b, c] = t.map(|i| i as usize);
            let (Some(&pa), Some(&pb), Some(&pc)) = (points.get(a), points.get(b), points.get(c)) else { continue };
            let grid = |p: [f32; 3]| [(p[0] - x0) / step[0] - 0.5, (p[2] - z0) / step[1] - 0.5];
            let (ga, gb, gc) = (grid(pa), grid(pb), grid(pc));
            let area = (gb[0] - ga[0]) * (gc[1] - ga[1]) - (gc[0] - ga[0]) * (gb[1] - ga[1]);
            if area == 0. {
                continue;
            }
            let range = |k: usize| {
                let (lo, hi) = (ga[k].min(gb[k]).min(gc[k]), ga[k].max(gb[k]).max(gc[k]));
                lo.ceil().max(0.) as usize..(hi.floor() + 1.).clamp(0., SIZE as f32) as usize
            };
            for z in range(1) {
                for x in range(0) {
                    let (px, pz) = (x as f32, z as f32);
                    let v = ((px - ga[0]) * (gc[1] - ga[1]) - (gc[0] - ga[0]) * (pz - ga[1])) / area;
                    let w = ((gb[0] - ga[0]) * (pz - ga[1]) - (px - ga[0]) * (gb[1] - ga[1])) / area;
                    let u = 1. - v - w;
                    // A shade over the edge, so that no texel on a seam is left out.
                    if u < -1e-3 || v < -1e-3 || w < -1e-3 {
                        continue;
                    }
                    let point = std::array::from_fn(|k| pa[k] * u + pb[k] * v + pc[k] * w);
                    let (mut color, mut total) = ([0f32; 3], 0f32);
                    for (k, layer) in layers.iter().enumerate() {
                        let weight = f32::from(weights[a][k]) * u + f32::from(weights[b][k]) * v + f32::from(weights[c][k]) * w;
                        if weight > 0.5 {
                            for (sum, v) in color.iter_mut().zip(layer.at(point)) {
                                *sum += v * weight;
                            }
                            total += weight;
                        }
                    }
                    if total > 1. {
                        painted = true;
                        let at = (z * SIZE + x) * 4;
                        for (o, v) in out[at..at + 3].iter_mut().zip(color) {
                            *o = (v / total).round() as u8;
                        }
                    }
                }
            }
        }
    }
    painted.then(|| Image {
        path: String::new(), width: SIZE as u32, height: SIZE as u32, format: Format::Rgba,
        premultiplied: false, data: out, mips: Vec::new(),
    })
}

/// The map's own picture, for ground its layers leave bare.
fn own_picture(textures: &Library, far: &Mesh, out: &mut [u8]) {
    let Some(id) = far.material.texture else { return };
    let (Some(image), Ok(rgba)) = (textures.images.get(id), textures.cpu_pixels(id)) else { return };
    let repeat = far.material.record["lowResScale"].as_f64().filter(|v| v.is_finite() && *v > 0.).unwrap_or(1.);
    let (width, height) = (image.width as usize, image.height as usize);
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return;
    }
    let at = |i: usize, size: usize| (((i as f64 + 0.5) / SIZE as f64 * repeat).rem_euclid(1.) * size as f64) as usize % size;
    for (i, texel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let from = (at(i / SIZE, height) * width + at(i % SIZE, width)) * 4;
        texel[..3].copy_from_slice(&rgba[from..from + 3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content_native::geometry::{Attribute, Geometry, Scalar};
    use bfe_content_native::loader::material_swbf2;
    use serde_json::json;

    fn image(color: [u8; 3]) -> Image {
        let data = [[color[0], color[1], color[2], 255]; 16].concat();
        Image { path: String::new(), width: 4, height: 4, format: Format::Rgba, premultiplied: false, data, mips: Vec::new() }
    }

    /// A 64 m square: sand along its near edge, rock along its far one.
    fn world(weights: Option<[[u8; 8]; 4]>) -> Vec<Mesh> {
        let record = json!({"terrain": true, "texture": "sand", "layers": ["sand", "rock"], "scales": [16., 16.]});
        let corners = [[0f32, 0., 0.], [64., 0., 0.], [0., 0., 64.], [64., 0., 64.]];
        let mut geometry = Geometry {
            buffers: vec![corners.iter().flatten().flat_map(|v| v.to_le_bytes()).collect()],
            attributes: vec![Attribute { name: "position".into(), buffer: 0, size: 3, scalar: Scalar::Float, normalized: false, stride: 12, offset: 0 }],
            indices: vec![0, 1, 2, 2, 1, 3],
            vertices: 4,
            groups: Vec::new(),
        };
        geometry.buffers.extend(weights.map(|w| w.concat()));
        let near = Mesh { name: "ground".into(), geometry: geometry.clone(), material: material_swbf2(record.clone(), MaterialKind::Terrain, 0, Some(0), None) };
        let mut far = record;
        far["far"] = true.into();
        far["lowResScale"] = 19.into();
        vec![near, Mesh { name: "far-terrain".into(), geometry, material: material_swbf2(far, MaterialKind::Terrain, 0, Some(2), None) }]
    }

    fn library() -> Library {
        let mut textures = Library::new(std::env::temp_dir(), false, 4096, 0).unwrap();
        textures.images = vec![image([200, 160, 100]), image([80, 80, 80]), image([20, 0, 220])];
        textures
    }

    #[test]
    fn the_far_ground_shows_the_near_grounds_layers_and_never_the_maps_picture_of_them() {
        let (sand, rock) = ([255, 0, 0, 0, 0, 0, 0, 0], [0, 255, 0, 0, 0, 0, 0, 0]);
        let (mut textures, mut world) = (library(), world(Some([sand, sand, rock, rock])));
        paint(&mut textures, &mut world, &[vec![0, 1], Vec::new()]);
        assert_eq!((world[0].material.texture, world[1].material.texture), (Some(0), Some(3)));
        assert_eq!(world[1].material.record["lowResScale"], 1);
        let painted = &textures.images[3];
        let texel = |x: usize, z: usize| <[u8; 3]>::try_from(&painted.data[(z * SIZE + x) * 4..][..3]).unwrap();
        assert_eq!(texel(3, 0), [200, 160, 100]);
        assert_eq!(texel(SIZE - 1, SIZE - 1), [80, 80, 80]);
        let middle = texel(500, SIZE / 2);
        assert!((138..=142).contains(&middle[0]) && (118..=122).contains(&middle[1]), "{middle:?}");
        assert!(painted.data.as_chunks::<4>().0.iter().all(|t| t[2] <= 100), "no texel of the map's blue picture");
    }

    #[test]
    fn a_layer_is_blended_between_its_texels_and_across_its_edges() {
        let rgba: Vec<u8> = (0..16).flat_map(|i| [[0, 100, 200, 100][i % 4], 0, 0, 255]).collect();
        // Four texels of a metre each.
        let layer = Layer::new(&rgba, [4, 4], [0., 2., 0.25, 0.], 1.).unwrap();
        assert_eq!(layer.side, 4);
        let red = |x: f32| layer.at([x, 0., 1.])[0];
        assert_eq!([0.5, 1., 1.5, 2.5, 4., 4.5].map(|x| red(x).round()), [0., 50., 100., 200., 50., 0.]);
        assert!((0..800).all(|i| (red(i as f32 * 0.01 + 0.01) - red(i as f32 * 0.01)).abs() < 1.1));
    }

    #[test]
    fn ground_without_paint_keeps_the_maps_picture() {
        for weights in [None, Some([[0; 8]; 4])] {
            let (mut textures, mut world) = (library(), world(weights));
            paint(&mut textures, &mut world, &[vec![0, 1], Vec::new()]);
            assert_eq!(world[1].material.texture, Some(2));
            assert_eq!(textures.images.len(), 3);
        }
        // A bare corner alone keeps it, in the picture's own repeat.
        let bare = [255, 0, 0, 0, 0, 0, 0, 0];
        let (mut textures, mut world) = (library(), world(Some([bare, bare, bare, [0; 8]])));
        paint(&mut textures, &mut world, &[vec![0, 1], Vec::new()]);
        assert_eq!(world[1].material.texture, Some(3));
        assert_eq!(textures.images[3].data[..3], [200, 160, 100]);
    }
}
