//! Opaque near scenery can rely on hardware face culling and skip all
//! fragment discards. On tile GPUs this allows hidden surfaces to be
//! removed before material evaluation. Masks and fades that leave holes
//! still use the general shader.
use super::{geometry_pipeline, Blend, GeometryPass, IDENTITY, SOLID};
use crate::graphics::{
    bloom,
    map::{plants::TREE_TAG, Mesh},
    materials::COLOR,
};
use std::cell::OnceCell;
use wgpu::{Device, Face, PipelineLayout, RenderPipeline, ShaderModule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Solid {
    pub ground: bool,
    two_sided: bool,
}

impl Solid {
    pub(super) fn classify(mesh: &Mesh, placed: bool) -> Option<Self> {
        if mesh.sky || mesh.far || mesh.blend != Blend::Opaque {
            return None;
        }
        // Posed placements can change winding within a single draw.
        if !mesh.double_sided && (placed || mesh.transforms.as_slice() != [IDENTITY]) {
            return None;
        }
        let ground = mesh.terrain.as_ref().is_some_and(|t| !t.layers.is_empty());
        // Tree replacement uses the original group's per-pixel fade.
        if mesh
            .vertices
            .iter()
            .any(|v| v.color[3] < 0. || (!ground && v.weights0[2..] == TREE_TAG))
        {
            return None;
        }
        Some(Self {
            ground,
            two_sided: mesh.double_sided,
        })
    }

    pub(super) fn cull(self) -> Option<Face> {
        (!self.two_sided).then_some(Face::Back)
    }
}

/// Construct a variant only if the admitted map actually needs it.
pub(super) struct Programs {
    layout: PipelineLayout,
    scene: ShaderModule,
    slots: [[[OnceCell<RenderPipeline>; 2]; 2]; 2],
}

impl Programs {
    pub(super) fn new(layout: &PipelineLayout, scene: &ShaderModule) -> Self {
        Self {
            layout: layout.clone(),
            scene: scene.clone(),
            slots: Default::default(),
        }
    }

    pub(super) fn get(&self, device: &Device, wide: bool, solid: Solid) -> &RenderPipeline {
        self.slots[wide as usize][solid.ground as usize][solid.two_sided as usize].get_or_init(
            || {
                geometry_pipeline(
                    device,
                    &self.layout,
                    &self.scene,
                    if wide { bloom::WIDE } else { COLOR },
                    GeometryPass {
                        animated: 0,
                        phase: SOLID,
                        samples: 1,
                        opaque: Some(solid),
                    },
                )
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::map::{Lighting, Terrain, Vertex};

    fn mesh() -> Mesh {
        Mesh {
            vertices: vec![Vertex::default(); 3],
            indices: vec![0, 1, 2],
            transforms: vec![IDENTITY],
            texture: None,
            bump: None,
            finish: Default::default(),
            terrain: None,
            blend: Blend::Opaque,
            sky: false,
            double_sided: false,
            far: false,
            lighting: Lighting::Lit,
        }
    }

    #[test]
    fn cull_only_when_instance_winding_is_known() {
        let mut m = mesh();
        let solid = Solid::classify(&m, false).unwrap();
        assert_eq!(solid.cull(), Some(Face::Back));
        assert!(!solid.ground);
        assert_eq!(Solid::classify(&m, true), None);
        let mut reflected = IDENTITY;
        reflected[0] = -1.;
        m.transforms.push(reflected);
        assert_eq!(Solid::classify(&m, false), None);
        m.double_sided = true;
        assert_eq!(Solid::classify(&m, true).unwrap().cull(), None);
    }

    #[test]
    fn only_solid_near_surfaces_can_skip_discard() {
        let mut m = mesh();
        for blend in [Blend::Alpha, Blend::Cutout, Blend::Add] {
            m.blend = blend;
            assert_eq!(Solid::classify(&m, false), None);
        }
        m.blend = Blend::Opaque;
        m.sky = true;
        assert_eq!(Solid::classify(&m, false), None);
        m.sky = false;
        m.far = true;
        assert_eq!(Solid::classify(&m, false), None);
        m.far = false;
        m.vertices[2].color[3] = -0.01;
        assert_eq!(Solid::classify(&m, false), None);
    }

    #[test]
    fn tree_fade_tags_have_no_meaning_in_terrain_layer_weights() {
        let mut m = mesh();
        m.vertices[1].weights0 = [3, 0, 0x54, 0x43];
        assert_eq!(Solid::classify(&m, false), None);
        m.terrain = Some(Terrain {
            source: 0,
            reduced: vec![],
            projection: Default::default(),
            layers: vec![(0, 1.)],
            detail: None,
            overview: None,
            painted: true,
            baked: [1.; 3],
            relight: false,
        });
        assert!(Solid::classify(&m, false).unwrap().ground);
        m.terrain.as_mut().unwrap().layers.clear();
        assert_eq!(Solid::classify(&m, false), None);
    }
}
