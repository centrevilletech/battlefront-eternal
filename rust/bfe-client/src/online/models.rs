//! Immutable model recipes for held weapons, items and projectile meshes.
//! The shared rig batch builder owns packing and bounds. A live view lends
//! only its published matrix to the existing instance and skin banks.
use crate::render_bridge::Bridge;
use bfe_content_native::{
    loader::authored_json,
    placed::{Part, Placements, PosedBounds},
    BattleContent,
};
use bfe_render::instances as draw;
use serde_json::{json, Value};
use three::{Box3, Matrix4, Vector3};
#[derive(Clone)]
pub struct Model {
    pub rows: Vec<[f64; draw::REC_STRIDE]>,
    pub radius: f64,
    pub bounds: Vec<Box3>,
    /// The culling bounds of a craft's rows as its rig moves. A rigid model keeps its rows' own.
    pub culled: Vec<PosedBounds>,
}
fn bounds(positions: &[f32]) -> Box3 {
    let mut bounds = Box3::default();
    for p in positions.chunks_exact(3) {
        bounds.expand_by_point(&Vector3::new(p[0] as f64, p[1] as f64, p[2] as f64));
    }
    bounds
}
fn array<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}
impl Model {
    pub fn new(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], name: &str, cascades: usize) -> Result<Option<Self>, String> {
        let key = (name.to_string(), cascades);
        if let Some(model) = bridge.models.get(&key) {
            return Ok(model.clone());
        }
        let model = Self::build(content, bridge, textures, name, cascades, false)?;
        bridge.models.insert(key, model.clone());
        Ok(model)
    }
    /// The model on the released drawing whatever the battle's game, for a look only that
    /// drawing's programs have (the heated twin of a destroyed droid's pieces: `heated`). Built
    /// each time it is asked for: its one user registers a shape once.
    pub fn released(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], name: &str, cascades: usize) -> Result<Option<Self>, String> {
        Self::build(content, bridge, textures, name, cascades, true)
    }
    fn build(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], name: &str, cascades: usize, released: bool) -> Result<Option<Self>, String> {
        let parts: Vec<_> = if let Some(parts) = content.content.weapon_models.get(name) { parts
            .iter()
            .map(|p| {
                let mut r = authored_json(&p.record);
                r["data"] = json!(p.data);
                r["index"] = json!(p.index);
                r
            })
            .collect() } else {
                // Placed buildings' chunks live in the map's visible extras pack. One set of
                // parts, as the renderer finds them by index, whatever else carries the name.
                content.model_parts(name).into_iter().map(|mesh| {
                    let mut record = mesh.material.record.clone();
                    let data = mesh.geometry.buffers[0].chunks_exact(4)
                        .map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect::<Vec<_>>();
                    record["data"] = json!(data);
                    record["index"] = json!(mesh.geometry.indices);
                    record
                }).collect()
            };
        if parts.is_empty() { return Ok(None); }
        let bytes = bfe_pose::rig::construction::batches(
            &serde_json::to_vec(&super::hulls::integers(json!({"rig":{"bones":[]},"parts":parts,"separate":[]})))
                .map_err(|e| e.to_string())?,
        )?;
        let batches: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut placed = Placements { parts: vec![], deferred: 0 };
        let mut radius: f64 = 0.;
        for b in batches.as_array().ok_or("invalid rigid model batches")? {
            let r: f64 = array(&b["radius"])?;
            radius = radius.max(r);
            placed.parts.push(Part {
                instance: 0,
                attachment: None,
                model: name.into(),
                source: array(&b["part"])?,
                colours: None,
                geometry_key: format!("{name}/{}", b["part"]),
                matrix: Matrix4::default().elements,
                positions: array(&b["positions"])?,
                normals: array(&b["normals"])?,
                uv: array(&b["uv"])?,
                index: array(&b["indices"])?,
                joints: array(&b["joints"])?,
                weights: array(&b["weights"])?,
                bones: vec![0.; 16],
                bind_inverse: Matrix4::default().elements,
                center: array(&b["center"])?,
                radius: r,
            });
        }
        let bounds = placed.parts.iter().map(|p| bounds(&p.positions)).collect();
        let admitted = if released {
            crate::static_scene::props(bridge, content, textures, placed, cascades, false)?
        } else {
            crate::static_scene::moving_props(bridge, content, textures, placed, cascades)?
        };
        Ok(Some(Self { rows: admitted.records, radius, bounds, culled: Vec::new() }))
    }
    /// Bind the entire rig in model space, keeping each vertex's joint.
    pub fn from_craft(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        craft: &bfe_content::content::CraftRig,
        cascades: usize,
    ) -> Result<Option<Self>, String> {
        let parts = &craft.parts;
        if parts.is_empty() {
            return Ok(None);
        }
        let key = bfe_content::content::CraftRig::hull_name(&craft.model);
        let count = craft.bones.as_array().map_or(0, |a| a.len()) + 1;
        let records: Vec<_> = parts
            .iter()
            .map(|p| {
                let mut r = authored_json(&p.record);
                r["data"] = json!(p.data);
                r["index"] = json!(p.index);
                r
            })
            .collect();
        let bytes = bfe_pose::rig::construction::batches_with_materials(
            &serde_json::to_vec(&super::hulls::integers(json!({
                "rig":{"bones":authored_json(&craft.bones)}, "parts":records, "separate":[]
            }))).map_err(|e| e.to_string())?,
            &(0..parts.len()).collect::<Vec<_>>(),
        )?;
        let batches: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut placed = Placements { parts: vec![], deferred: 0 };
        let mut radius: f64 = 0.;
        for b in batches.as_array().ok_or("invalid craft rig batches")? {
            let r: f64 = array(&b["radius"])?;
            radius = radius.max(r);
            placed.parts.push(Part {
                instance: 0,
                attachment: None,
                model: key.clone(),
                source: array(&b["part"])?,
                colours: None,
                geometry_key: format!("{key}/{}", b["part"]),
                matrix: Matrix4::default().elements,
                positions: array(&b["positions"])?,
                normals: array(&b["normals"])?,
                uv: array(&b["uv"])?,
                index: array(&b["indices"])?,
                joints: array(&b["joints"])?,
                weights: array(&b["weights"])?,
                bones: vec![0.; count * 16],
                bind_inverse: Matrix4::default().elements,
                center: array(&b["center"])?,
                radius: r,
            });
        }
        let bounds = placed.parts.iter().map(|p| bounds(&p.positions)).collect();
        let admitted = crate::static_scene::moving_props(bridge, content, textures, placed, cascades)?;
        Ok(Some(Self { rows: admitted.records, radius, bounds, culled: admitted.bounds }))
    }
    // A one-bone rigid model uses the same attached skin convention as all
    // other instance rows. No geometry or material is constructed at draw.
    /// The same rows drawn with each program's HEATED twin (an Enhanced
    /// droid's pieces, destruction.rs); None when one has no twin.
    pub fn heated(&self, bridge: &mut Bridge) -> Option<Self> {
        let mut rows = self.rows.clone();
        for row in &mut rows {
            let key = bridge.r.core.program_key(row[draw::REC_PROGRAM] as usize)?.to_string();
            let heated = bfe_render::actor_resources::heated(&key)?;
            row[draw::REC_PROGRAM] = bridge.add_owned_program(&heated).ok()? as f64;
            if bridge.actors.enabled() {
                bridge.actors.pieces.admit(row[draw::REC_PROGRAM] as u32);
            }
        }
        Some(Self { rows, radius: self.radius, bounds: self.bounds.clone(), culled: self.culled.clone() })
    }
    pub fn append(&self, bridge: &mut Bridge, matrix: &[f64; 16], records: usize, bones: usize) -> (usize, usize) {
        self.append_look(bridge, matrix, records, bones, None)
    }
    /// As append, with the instance's light ([sun, darken, lighten, brightness], unit_light.rs) when given.
    pub fn append_look(&self, bridge: &mut Bridge, matrix: &[f64; 16], records: usize, bones: usize, look: Option<[f64; 4]>) -> (usize, usize) {
        self.append_skin(bridge, matrix, &[Matrix4 { elements: *matrix }], records, bones, look)
    }

    pub fn append_skin(
        &self, bridge: &mut Bridge, matrix: &[f64; 16], skin: &[Matrix4],
        mut records: usize, mut bones: usize, look: Option<[f64; 4]>,
    ) -> (usize, usize) {
        let mut inverse = Matrix4 { elements: *matrix };
        inverse.invert();
        let identity = Matrix4::default().elements;
        for (part, template) in self.rows.iter().enumerate() {
            if records == draw::MAX_RECORDS {
                bridge.r.instances.overflow.note_record_drop(1);
                continue;
            }
            if bones + skin.len() > draw::MAX_BONES {
                bridge.r.instances.overflow.note_bone_drop(1);
                continue;
            }
            let mut row = *template;
            row[draw::REC_WORLD..draw::REC_WORLD + 16].copy_from_slice(matrix);
            row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
            row[draw::REC_BONES] = skin.len() as f64;
            row[draw::REC_BONE_AT] = bones as f64;
            for (i, bone) in skin.iter().enumerate() {
                let at = (bones + i) * 16;
                bridge.r.core.bones[at..at + 16].copy_from_slice(&bone.elements.map(|v| v as f32));
            }
            row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&identity);
            if let Some(culled) = self.culled.get(part) {
                culled.place(&bridge.r.core.bones[bones * 16..(bones + skin.len()) * 16], &mut row);
            }
            if let Some(look) = look {
                row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&look);
            }
            let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
            bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
            records += 1;
            bones += skin.len();
        }
        (records, bones)
    }
}
impl Model {
    /// Rigid parts of the first-person rig use the same admission as held
    /// meshes. Read their original interleaved bytes without repacking JSON.
    pub fn part(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], index: usize) -> Result<Self, String> {
        let mesh = &content.models[index];
        let (model, source) = mesh.name.rsplit_once('/').ok_or("invalid model part name")?;
        let source = source.parse::<usize>().map_err(|e| e.to_string())?;
        let attribute = |name: &str| -> Result<Vec<f32>, String> {
            let a = mesh.geometry.attributes.iter().find(|a| a.name == name).ok_or("missing rigid attribute")?;
            if a.scalar != bfe_content_native::geometry::Scalar::Float {
                return Err("rigid attribute is not float".into());
            }
            let mut out = Vec::new();
            let stride = if a.stride == 0 { a.size as usize * 4 } else { a.stride };
            let bytes = &mesh.geometry.buffers[a.buffer];
            for vertex in 0..mesh.geometry.vertices {
                for k in 0..a.size as usize {
                    let at = a.offset + vertex * stride + k * 4;
                    let b = bytes.get(at..at + 4).ok_or("rigid attribute exceeds buffer")?;
                    out.push(f32::from_le_bytes(b.try_into().unwrap()));
                }
            }
            Ok(out)
        };
        let count = mesh.geometry.vertices;
        let mut joints = vec![0u16; count * 4];
        let mut weights = vec![0.; count * 4];
        for i in 0..count {
            joints[i * 4] = 0;
            weights[i * 4] = 1.;
        }
        let part = Part {
            instance: 0,
            attachment: None,
            model: model.into(),
            source,
            colours: None,
            geometry_key: mesh.name.clone(),
            matrix: Matrix4::default().elements,
            positions: attribute("position")?,
            normals: attribute("normal")?,
            uv: attribute("uv")?,
            index: mesh.geometry.indices.clone(),
            joints,
            weights,
            bones: vec![0.; 16],
            bind_inverse: Matrix4::default().elements,
            center: [0.; 3],
            radius: 2.,
        };
        let bounds = vec![bounds(&part.positions)];
        let admitted = crate::static_scene::moving_props(bridge, content, textures, Placements { parts: vec![part], deferred: 0 }, 0)?;
        Ok(Self { rows: admitted.records, radius: 2., bounds, culled: Vec::new() })
    }
}
