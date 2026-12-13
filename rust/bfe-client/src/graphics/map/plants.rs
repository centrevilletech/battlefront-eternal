//! Preserve the admitted atlas vertices and patch records. Both renderers
//! start from the same replayed cards, orientations and baked patch colours.
use super::{Images, Mesh};
use bfe_content_native::foliage::Class;
use bfe_render::{
    foliage::{BOUNDS, ROW},
    static_cards::{Cards, Definition},
    static_world::{Geometry, Record},
};
use serde::Deserialize;
use serde_json::Value;

/// High bytes of the tagged group ID read by tree_selected in mask.wgsl.
pub(in crate::graphics) const TREE_TAG: [u8; 2] = [0x54, 0x43];

#[derive(Default)]
pub(in crate::graphics) struct Plants {
    pub classes: Vec<Batch>,
    pub canopy: Option<usize>,
}

pub(in crate::graphics) struct Batch {
    pub cards: Cards,
    pub texture: usize,
    pub grass: bool,
    pub rows: Vec<[f32; ROW]>,
    pub bounds: Vec<[f64; BOUNDS]>,
}

impl Batch {
    fn new(class: &Class, texture: usize) -> Result<Self, String> {
        let (rows, extra_rows) = class.rows.as_chunks::<ROW>();
        let (bounds, extra_bounds) = class.bounds.as_chunks::<BOUNDS>();
        if !extra_rows.is_empty() || !extra_bounds.is_empty() || rows.len() != bounds.len() {
            return Err(format!("Invalid foliage placements for {}", class.name));
        }
        let definition = Definition::deserialize(&class.definition).map_err(|e| e.to_string())?;
        let cards = Cards::new(class.grass, &class.cards, &definition)?;
        Ok(Self {
            cards,
            texture,
            grass: class.grass,
            rows: rows.to_vec(),
            bounds: bounds.to_vec(),
        })
    }
}

pub(super) fn extract(
    images: &mut Images<'_>,
    classes: &[Class],
    textures: &[usize],
    canopy: Option<usize>,
) -> Result<Plants, String> {
    let mut batches = Vec::new();
    for (id, class) in classes.iter().enumerate() {
        if class.cards.is_empty() || class.rows.is_empty() {
            continue;
        }
        let texture = images.get(*textures.get(id).ok_or("missing foliage texture")?)?;
        batches.push(Batch::new(class, texture)?);
    }
    Ok(Plants {
        classes: batches,
        canopy: canopy.map(|image| images.get(image)).transpose()?,
    })
}

// The ordinary world shader still draws the original billboards. The shared
// compiler labels connected pieces in local canopy footprints, leaving small
// bushes and unattached pieces alone. Only non-terrain weights0 is available:
// lamps already own weights1, and tint/alpha remain material inputs.
pub(super) fn tag(
    mesh: &mut Mesh,
    name: &str,
    material: &Value,
    canopy: &Value,
) -> Result<(), String> {
    if mesh.sky
        || mesh.terrain.is_some()
        || canopy["instances"].as_array().is_none_or(Vec::is_empty)
    {
        return Ok(());
    }
    let name = name.to_ascii_lowercase();
    if !name.contains("treebillboard") && !name.contains("bush") {
        return Ok(());
    }
    let record = Record {
        vertex_count: mesh.vertices.len(),
        stride: 3,
        attributes: vec!["position".into()],
        texture: material["texture"].as_str().unwrap_or_default().into(),
        tree_canopies: Some(Deserialize::deserialize(canopy).map_err(|e| e.to_string())?),
        ..Default::default()
    };
    let positions: Vec<_> = mesh.vertices.iter().flat_map(|v| v.position).collect();
    let geometry = Geometry::new(&record, &positions, &mesh.indices)?;
    if let Some(ids) = geometry.tree_groups {
        for (vertex, id) in mesh.vertices.iter_mut().zip(ids) {
            if id >= 0. {
                // Two signature bytes distinguish the full 16-bit group ID,
                // including zero, from untagged and custom map attributes.
                let [lo, hi] = (id as u16).to_le_bytes();
                vertex.weights0 = [lo, hi, TREE_TAG[0], TREE_TAG[1]];
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::map::{Blend, Lighting, Vertex, IDENTITY};
    use serde_json::json;

    fn ferns() -> Vec<Class> {
        let data = json!({
            "classes":{"fern":{"base":"leafpatch","NumParticles":1,"Texture":"leaf",
                "MinSize":1.5,"MaxSize":1.5,"BoxSize":[0.,0.,0.],"HeightScale":2.,
                "WiggleAmount":0.23,"WiggleSpeed":1.7,"Alpha":0.3}},
            "instances":[
                {"class":"fern","matrix":IDENTITY,"terrain":true,"distance":42.,"tint":[1.,0.,0.]},
                {"class":"fern","matrix":IDENTITY,"terrain":true,"distance":98.,"tint":[0.,1.,0.]}
            ]
        });
        bfe_content_native::foliage::admit(
            &data,
            &["fern".into()],
            three::Vector3::default(),
            &mut || 0.5,
        )
        .unwrap()
    }

    #[test]
    fn one_card_keeps_its_atlas_wind_and_distinct_patch_records() {
        let mut classes = ferns();
        let class = &mut classes[0];
        let batch = Batch::new(class, 8).unwrap();
        assert_eq!(batch.cards.index, [0, 2, 1, 1, 2, 3]);
        assert_eq!(batch.cards.wiggle, 0.23);
        assert_eq!(batch.cards.vertices[6..9], [0.3, 0., 1.]);
        assert_eq!(batch.cards.vertices[11..13], [1.5, 3.]);
        assert_eq!(batch.cards.vertices[15], 1.7);
        assert_eq!(batch.rows[0][3..6], [1., 0., 0.]);
        assert_eq!(batch.rows[1][3..6], [0., 1., 0.]);
        assert_eq!([batch.rows[0][15], batch.rows[1][15]], [42., 98.]);
        assert_eq!(batch.bounds.as_flattened(), class.bounds);
        class.bounds.pop();
        assert!(Batch::new(class, 8).is_err());
        class.bounds.push(98.);
        class.rows.truncate(ROW);
        assert!(Batch::new(class, 8).is_err());
        class.rows.pop();
        assert!(Batch::new(class, 8).is_err());
    }

    #[test]
    fn admitted_image_ids_survive_compaction_and_shared_mod_overrides() {
        let sources = [1, 2, 3].map(|shade| bfe_content_native::textures::Image {
            path: format!("mod/ferns-{shade}"),
            width: 1,
            height: 1,
            format: bfe_render::texture_format::Format::Rgba,
            premultiplied: false,
            data: vec![shade, 0, 0, 255],
            mips: vec![],
        });
        let classes = ferns();
        let mut images = Images::new(&sources);
        let plants = extract(&mut images, &classes, &[2], Some(0)).unwrap();
        assert_eq!(plants.classes[0].texture, 0);
        assert_eq!(plants.canopy, Some(1));
        assert_eq!(images.images[0].base[0], 3);
        assert_eq!(images.images[1].base[0], 1);
        let shared = extract(&mut images, &classes, &[2], Some(2)).unwrap();
        assert_eq!(shared.canopy, Some(shared.classes[0].texture));
        assert_eq!(images.images.len(), 2);
        assert!(extract(&mut images, &classes, &[], None).is_err());
        assert!(extract(&mut images, &classes, &[2], Some(3)).is_err());
    }

    #[test]
    fn only_a_matching_connected_large_bush_gets_a_tree_mask() {
        let mut mesh = Mesh {
            vertices: [0., 1., 20.]
                .into_iter()
                .zip([7., 1., 7.])
                .flat_map(|(x, size)| {
                    [[x, 0., -5.], [x + size, 0., -5.], [x, size, -5.]].map(|position| Vertex {
                        position,
                        weights1: [4, 3, 2, 1],
                        ..Default::default()
                    })
                })
                .collect(),
            indices: (0..9).collect(),
            transforms: vec![IDENTITY],
            texture: Some(1),
            bump: None,
            finish: Default::default(),
            terrain: None,
            blend: Blend::Cutout,
            sky: false,
            double_sided: true,
            far: false,
            lighting: Lighting::Unlit,
        };
        let trees =
            json!({"instances":[{"matrix": IDENTITY, "bounds":[[-1., -1., -7.],[10., 10., -3.]]}]});
        let record = json!({"texture":"jungle_BUSH"});
        tag(&mut mesh, "unrelated", &record, &trees).unwrap();
        assert!(mesh.vertices.iter().all(|v| v.weights0 == [0; 4]));
        tag(&mut mesh, "BUSH", &record, &trees).unwrap();
        assert!(mesh.vertices[..3]
            .iter()
            .all(|v| v.weights0 == [0, 0, 0x54, 0x43]));
        assert!(mesh.vertices[3..].iter().all(|v| v.weights0 == [0; 4]));
        assert!(mesh.vertices.iter().all(|v| v.weights1 == [4, 3, 2, 1]));
    }
}
