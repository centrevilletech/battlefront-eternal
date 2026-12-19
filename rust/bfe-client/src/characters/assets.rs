//! Prepared character parts enter the same geometry and material banks as other battle objects.
use bfe_content::{battle::SideFiles, Value as Source};
use bfe_content_native::{
    animation2::{self, Class},
    geometry::{Geometry, Group},
    loader::{authored_json, Material, MaterialKind},
    BattleContent,
};
use serde_json::Value;
use three::Matrix4;

/// What the Enhanced saber glow and trail are drawn from (bfe_content::mods_changes).
const SABER_LOOK: &[&str] = &["base", "LightSaberTexture", "LightSaberTrailColor", "LightSaberLength", "LightSaberWidth"];

pub struct Part {
    pub geometry: Geometry,
    pub material: Material,
}
pub struct Edge {
    pub emitter: super::saber::Emitter,
    pub color: [u8; 4],
    pub trail: Option<[u8; 4]>,
    pub turn_on_time: f64,
    pub texture: Option<usize>,
    /// An enabled mod changed the blade's look: the Enhanced glow and trail step aside for it.
    pub own: bool,
}
pub struct Mount {
    pub joint: usize,
    pub parts: Vec<Part>,
    pub edges: Vec<Edge>,
}
pub struct Loadout {
    pub registry: usize,
    pub mounts: Vec<Mount>,
    pub fire_point: Option<[f64; 3]>,
}
pub struct Model {
    pub class: Class,
    pub registry: usize,
    pub bone_names: Vec<String>,
    pub attach_joint: Option<usize>,
    pub geometry: Geometry,
    pub materials: Vec<(Group, Material)>,
    /// Cloth pieces: the rest surface drawn skinned, and beside each what moves it.
    pub parts: Vec<Part>,
    pub(super) cloth: Vec<super::cloth::Piece>,
    pub gear: Vec<Loadout>,
}
pub struct Prepared {
    pub light: crate::online::unit_light::UnitLight,
    pub models: Vec<Model>,
    pub chairs: Vec<super::rider::ChairSeat>,
    /// Shared lightsaber outer halo texture (`lightsabreglow`) when present in prepared content.
    pub saber_glow: Option<usize>,
}
// Repeated weapon properties follow blade order. A single property is a
// weapon-wide default; a missing per-blade override leaves other blades intact.
fn blade_property<'a>(weapon: &'a Value, key: &str, index: usize) -> Option<&'a str> {
    let mut values = weapon["properties"].as_array()?.iter().filter_map(|row| {
        (row.get(0)?.as_str()?.eq_ignore_ascii_case(key))
            .then(|| row.get(1)?.as_str())
            .flatten()
    });
    let first = values.next()?;
    if index == 0 {
        return Some(first);
    }
    if values.clone().next().is_none() {
        Some(first)
    } else {
        values.nth(index - 1)
    }
}
// Solid melee weapons can retain the hilt and socket with the beam disabled.
fn hidden_blade(blade: &Value) -> bool {
    blade["length"].as_f64() == Some(0.) && blade["width"].as_f64() == Some(0.)
}

fn dimension(
    blade: &Value,
    key: &str,
    property: Option<&str>,
    default: f64,
) -> Result<f64, String> {
    let value = match blade.get(key).filter(|v| !v.is_null()) {
        Some(v) => v.as_f64(),
        None => property.map_or(Some(default), |v| v.parse().ok()),
    };
    value
        .filter(|n| n.is_finite() && *n > 0.)
        .ok_or_else(|| format!("invalid blade {key}"))
}
fn blade_color(blade: &Value, key: &str) -> Result<[u8; 4], String> {
    let channels = blade[key].as_array().filter(|v| v.len() == 4)
        .ok_or_else(|| format!("invalid {key}"))?;
    let mut result = [0; 4];
    for (dst, channel) in result.iter_mut().zip(channels) {
        // A mod's 256 (one past a byte, meant as full) is read as full; anything else out of
        // range or not whole is refused.
        let value = channel.as_f64()
            .filter(|n| (0.0..=256.0).contains(n) && n.fract() == 0.)
            .ok_or_else(|| format!("invalid {key} channel"))?;
        *dst = value.min(255.) as u8;
    }
    Ok(result)
}

fn trail_color(blade: &Value, fallback: Option<&str>) -> Result<Option<[u8; 4]>, String> {
    if blade.get("trailColor").is_some_and(|v| !v.is_null()) {
        return blade_color(blade, "trailColor").map(Some);
    }
    fallback
        .map(|s| {
            let mut values = s.split_whitespace();
            let mut rgba = [0; 4];
            for c in &mut rgba {
                *c = values
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("invalid trail color")?;
            }
            if values.next().is_some() {
                return Err("invalid trail color".into());
            }
            Ok(rgba)
        })
        .transpose()
}

fn texture_path_in_side(s: &SideFiles, name: &str) -> Option<String> {
    let path = s
        .units_file
        .get("textures")
        .and_then(Source::as_object)
        .and_then(|o| {
            o.get(name).or_else(|| {
                o.entries()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|p| p.1)
            })
        })
        .and_then(Source::as_str)?;
    Some(format!("{}/{}", s.dir.trim_start_matches('/'), path))
}

pub(super) fn image(
    s: &SideFiles,
    name: &str,
    library: &mut bfe_content_native::textures::Library,
) -> Result<Option<usize>, String> {
    if name.is_empty() {
        return Ok(None);
    }
    texture_path_in_side(s, name)
        .map(|p| library.load(&p))
        .transpose()
}

fn resolve_texture_path(
    s: &SideFiles,
    all_sides: &[SideFiles],
    texture_paths: &std::collections::BTreeMap<String, String>,
    name: &str,
) -> Option<String> {
    let direct = |candidate: &str| {
        texture_path_in_side(s, candidate)
            .or_else(|| all_sides.iter().find_map(|other| texture_path_in_side(other, candidate)))
            .or_else(|| texture_paths.get(&candidate.to_ascii_lowercase()).cloned())
    };
    if let Some(p) = direct(name) {
        return Some(p);
    }
    let lower = name.to_ascii_lowercase();
    // Some third-person weapon meshes reference `<side>_weap_*` when only the
    // matching `<side>_1st_weap_*` sheet was shipped in that side archive.
    if !lower.contains("_1st_") {
        if let Some(idx) = lower.find("_weap_") {
            let hi = format!("{}_1st{}", &lower[..idx], &lower[idx..]);
            if let Some(p) = direct(&hi) {
                return Some(p);
            }
        }
    }
    // Native sides can share a weapon mesh whose missing texture names another
    // side's prefix while the owning side ships the same stem under its own name.
    if let Some((_, stem)) = lower.split_once('_') {
        let local = format!("{}_{stem}", s.name.to_ascii_lowercase());
        if local != lower {
            if let Some(p) = direct(&local) {
                return Some(p);
            }
        }
    }
    None
}

fn image_with_fallback(
    s: &SideFiles,
    all_sides: &[SideFiles],
    texture_paths: &std::collections::BTreeMap<String, String>,
    primary: &str,
    fallback: &str,
    library: &mut bfe_content_native::textures::Library,
) -> Result<Option<usize>, String> {
    let name = if !primary.is_empty() { primary } else { fallback };
    if name.is_empty() {
        return Ok(None);
    }
    resolve_texture_path(s, all_sides, texture_paths, name)
        .map(|p| library.load(&p))
        .transpose()
}
fn material(rec: Value, diffuse: Option<usize>, bump: Option<usize>) -> Material {
    let flags = rec["material"]["flags"]
        .as_f64()
        .or_else(|| rec["flags"].as_f64())
        .unwrap_or(1.) as u32;
    bfe_content_native::loader::material_swbf2(rec, MaterialKind::Dynamic, flags, diffuse, bump)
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
fn find_rigid_records<'a>(
    s: &'a SideFiles,
    all_sides: &'a [SideFiles],
    name: &str,
) -> Option<(&'a SideFiles, &'a [Source])> {
    let lookup = |side: &'a SideFiles| -> Option<&'a [Source]> {
        let models = side.weapons.get("models")?.as_object()?;
        models
            .get(name)
            .or_else(|| {
                models
                    .entries()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|p| p.1)
            })?
            .as_array()
    };
    if let Some(records) = lookup(s) {
        return Some((s, records));
    }
    all_sides
        .iter()
        .find_map(|other| lookup(other).map(|records| (other, records)))
}

fn weapon_property<'a>(raw: &'a Value, key: &str) -> &'a str {
    raw[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            raw["properties"]
                .as_array()?
                .iter()
                .rev()
                .find(|p| {
                    p.get(0)
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.eq_ignore_ascii_case(key))
                })?
                .get(1)?
                .as_str()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("")
}

fn weapon_geometry_name(raw: &Value) -> &str {
    weapon_property(raw, "GeometryName")
}

fn weapon_hires_geometry_name(raw: &Value) -> &str {
    weapon_property(raw, "HighResGeometry")
}

fn weapon_fire_point(
    side: &SideFiles,
    all_sides: &[SideFiles],
    geom: &str,
    hires: &str,
) -> Option<[f64; 3]> {
    let lookup_in = |s: &SideFiles, name: &str| -> Option<[f64; 3]> {
        if name.is_empty() {
            return None;
        }
        let fps = s.weapons.get("firePoints")?.as_object()?;
        let arr = fps
            .get(name)
            .or_else(|| {
                fps.entries()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|p| p.1)
            })?
            .as_array()?;
        if arr.len() < 3 {
            return None;
        }
        let v = [arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?];
        v.iter().all(|x| x.is_finite()).then_some(v)
    };
    let lookup = |name: &str| {
        lookup_in(side, name).or_else(|| all_sides.iter().find_map(|other| lookup_in(other, name)))
    };
    lookup(geom).or_else(|| lookup(hires))
}

fn rigid(
    s: &SideFiles,
    all_sides: &[SideFiles],
    texture_paths: &std::collections::BTreeMap<String, String>,
    name: &str,
    library: &mut bfe_content_native::textures::Library,
) -> Result<Vec<Part>, String> {
    if name.is_empty() {
        return Ok(Vec::new());
    }
    let Some((owner, records)) = find_rigid_records(s, all_sides, name) else {
        return Ok(Vec::new());
    };
    records
        .iter()
        .map(|source| {
            let mut rec = authored_json(source);
            for key in ["vertexOffset", "vertexCount", "indexOffset", "indexCount"] {
                let n = rec[key]
                    .as_f64()
                    .filter(|n| {
                        n.is_finite() && *n >= 0. && n.fract() == 0. && *n <= u32::MAX as f64
                    })
                    .ok_or_else(|| format!("invalid held model {key}"))?;
                rec[key] = Value::from(n as u32);
            }
            let geometry = Geometry::model(&rec, &owner.weapon_buf, &owner.weapon_index_buf)
                .map_err(|e| format!("{name}: {e}"))?;
            let missing = rec["material"]["missingTexture"].as_str().unwrap_or("");
            let diffuse = image_with_fallback(
                owner,
                all_sides,
                texture_paths,
                rec["texture"].as_str().unwrap_or(""),
                missing,
                library,
            )?;
            let bump = image_with_fallback(
                owner,
                all_sides,
                texture_paths,
                rec["bump"].as_str().unwrap_or(""),
                "",
                library,
            )?;
            Ok(Part {
                geometry,
                material: material(rec, diffuse, bump),
            })
        })
        .collect()
}
pub fn prepare(c: &mut BattleContent) -> Result<Option<Prepared>, String> {
    if c.content.battle.swbf2.is_none() {
        return Ok(None);
    }
    let classes = animation2::admit(c)?;
    let defs = c.defs()?;
    let mut models = Vec::new();
    for class in classes {
        let side = c
            .content
            .battle
            .sides
            .iter()
            .find(|s| s.name == class.side)
            .ok_or("missing soldier side")?;
        let source = side
            .units
            .get(&class.name)
            .ok_or("missing soldier definition")?;
        // A mod's look: its definition (pictures, no cloth of another body) and body's folder.
        let look = c.looks.class(&class.side, &class.name);
        let source = look.map_or(source, |l| &l.def);
        let registry = defs
            .registry
            .classes
            .iter()
            .position(|n| n.eq_ignore_ascii_case(&class.name))
            .map_or(0, |n| n + 1);
        let (body, actors_dir) = match c.content.battle.bodies.iter().find(|(n, _)| n == &class.model) {
            Some((_, body)) => (body, format!("sides/{}/actors", side.name)),
            None => {
                let body = c.looks.body(&class.model).ok_or("missing soldier mesh")?;
                (&body.files, format!("{}/actors", body.dir))
            }
        };
        let mesh = c
            .actors
            .iter()
            .find(|m| m.name == class.model)
            .ok_or("missing character geometry")?;
        let mut geometry = mesh.geometry.clone();
        if let Some(file) = body.def.get("attributesFile").and_then(Source::as_str) {
            let bytes = c
                .textures
                .read(&format!("{actors_dir}/{file}"))?;
            attributed(
                &mut geometry,
                &body.def,
                &bytes,
                class.animation.rig.mesh_joints,
            )?;
        }
        let skin = c
            .skins
            .iter()
            .find(|(n, _)| *n == format!("{}/{}", class.side, class.name))
            .map_or(&mesh.textures, |v| &v.1);
        let mut materials = Vec::new();
        for (rec, group) in body
            .def
            .get("parts")
            .and_then(Source::as_array)
            .unwrap_or(&[])
            .iter()
            .zip(&geometry.groups)
        {
            let rec = authored_json(rec);
            let diffuse = skin.get(group.material).copied().flatten();
            let bump_name = rec["bump"].as_str().unwrap_or("");
            let bump = match look.and_then(|l| c.looks.texture(&l.dir, bump_name)) {
                Some(path) => Some(c.textures.load(path)?),
                None => image(side, bump_name, &mut c.textures)?,
            };
            materials.push((*group, material(rec, diffuse, bump)));
        }
        let mut parts = Vec::new();
        let mut cloth = Vec::new();
        super::drape::admit(
            side,
            source,
            &class.animation.rig,
            &mut c.textures,
            &mut parts,
            &mut cloth,
        )?;
        let attach_joint = body
            .def
            .get("attach")
            .and_then(Source::as_str)
            .and_then(|n| class.animation.rig.joint(n))
            .or_else(|| class.animation.rig.joint("hp_weapons"));
        let mut gear = Vec::new();
        let class_weapons = source
            .get("weapons")
            .and_then(Source::as_array)
            .unwrap_or(&[])
            .iter()
            .chain(source.get("awardWeapons").and_then(Source::as_array).unwrap_or(&[]));
        for w in class_weapons {
            let raw = authored_json(w);
            let mut blade_number = 0;
            let mut mounts = Vec::new();
            let geom = weapon_geometry_name(&raw);
            let hires = weapon_hires_geometry_name(&raw);
            let fire_point = weapon_fire_point(side, &c.content.battle.sides, geom, hires);
            if let Some(hilts) = raw["saberHilts"].as_array().filter(|h| !h.is_empty()) {
                for h in hilts {
                    let a = &h["attachment"];
                    let name = a["name"]
                        .as_str()
                        .or_else(|| a["bone"].as_str())
                        .unwrap_or("");
                    let joint = class
                        .animation
                        .rig
                        .joint(name)
                        .or_else(|| {
                            a["boneCrc"]
                                .as_str()
                                .and_then(|s| u32::from_str_radix(s, 16).ok())
                                .and_then(|h| {
                                    class.animation.rig.joints.iter().position(|j| j.crc == h)
                                })
                        })
                        .ok_or_else(|| format!("{}: missing hilt attachment {name}", class.name))?;
                    let parts = rigid(
                        side,
                        &c.content.battle.sides,
                        &c.texture_paths,
                        h["model"].as_str().ok_or("missing hilt model")?,
                        &mut c.textures,
                    )?;
                    let mut edges = Vec::new();
                    for b in h["blades"].as_array().ok_or("missing hilt edges")? {
                        if hidden_blade(b) {
                            blade_number += 1;
                            continue;
                        }
                        // The Enhanced glow and trail are drawn from the blade's look: a blade an enabled mod
                        // changed (its class's saber properties or its picture) keeps the mod's.
                        let own = raw["class"].as_str().is_some_and(|weapon| c.mod_changes.class_look("wpnc", weapon, SABER_LOOK))
                            || c.mod_changes.picture(b["texture"].as_str().unwrap_or(""));
                        if own {
                            crate::online::mod_look("lightsaber", raw["class"].as_str().unwrap_or(""));
                        }
                        edges.push(Edge {
                            own,
                            color: blade_color(b, "color")?,
                            trail: trail_color(
                                b,
                                blade_property(&raw, "LightSaberTrailColor", blade_number),
                            )?,
                            emitter: super::saber::Emitter {
                                socket: Matrix4 {
                                    elements: serde_json::from_value(b["transform"].clone())
                                        .map_err(|e| e.to_string())?,
                                },
                                length: dimension(
                                    b,
                                    "length",
                                    blade_property(&raw, "LightSaberLength", blade_number),
                                    1.,
                                )?,
                                width: dimension(
                                    b,
                                    "width",
                                    blade_property(&raw, "LightSaberWidth", blade_number),
                                    super::saber::DEFAULT_WIDTH,
                                )?,
                            },
                            turn_on_time: dimension(
                                b,
                                "turnOnTime",
                                blade_property(&raw, "TurnOnTime", blade_number),
                                super::saber::DEFAULT_TURN_ON_TIME,
                            )?,

                            texture: image(
                                side,
                                b["texture"].as_str().unwrap_or(""),
                                &mut c.textures,
                            )?,
                        });
                        blade_number += 1;
                    }
                    mounts.push(Mount {
                        joint,
                        parts,
                        edges,
                    });
                }
            } else if let Some(joint) = attach_joint {
                let parts = rigid(
                    side,
                    &c.content.battle.sides,
                    &c.texture_paths,
                    geom,
                    &mut c.textures,
                )?;
                if !parts.is_empty() {
                    mounts.push(Mount {
                        joint,
                        parts,
                        edges: Vec::new(),
                    });
                }
            }
            let name = raw["class"]
                .as_str()
                .or(raw["weapon"].as_str())
                .unwrap_or("");
            let registry = defs
                .registry
                .weapons
                .iter()
                .position(|n| n.eq_ignore_ascii_case(name))
                .map_or(0, |i| i + 1);
            gear.push(Loadout {
                registry,
                mounts,
                fire_point,
            });
        }
        let bone_names = body
            .def
            .get("bones")
            .and_then(Source::as_array)
            .unwrap_or(&[])
            .iter()
            .map(|b| {
                b.get("name")
                    .and_then(Source::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase()
            })
            .collect();
        models.push(Model {
            geometry,
            materials,
            class,
            registry,
            bone_names,
            attach_joint,
            parts,
            cloth,
            gear,
        });
    }
    let world = &c.content.battle.world;
    let lumi = world
        .get("lumi")
        .and_then(|v| v.get("file"))
        .and_then(Source::as_str)
        .map(|file| {
            c.textures
                .read(&format!("maps/{}/{file}", c.content.battle.map))
        })
        .transpose()?;
    let light = crate::online::unit_light::UnitLight::new(world, lumi);
    let chairs = super::rider::chair_seats(c);
    let saber_glow = c
        .content
        .battle
        .sides
        .iter()
        .find_map(|side| texture_path_in_side(side, "lightsabreglow"))
        .or_else(|| c.texture_paths.get("lightsabreglow").cloned())
        .map(|path| c.textures.load(&path))
        .transpose()?;
    Ok(Some(Prepared { models, light, chairs, saber_glow }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content_native::geometry::{Attribute, Scalar};

    #[test]
    #[ignore = "requires stock 2005 content in BFE_SWBF2_PREPARED"]
    fn stock_soldier_materials_and_live_and_dead_class_selection() {
        use crate::{characters::Characters, online::receiver::Receiver};
        use bfe_content_native::{GameFamily, Loader};
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        let root = std::env::var_os("BFE_SWBF2_PREPARED").unwrap();
        let family = GameFamily::Swbf2;
        let loader = Loader::from_resolved_root(root, family);
        let load = |map: &str, era: &str, side: &str| {
            let query = format!("?map={map}&mission={map}{era}_con&side={side}");
            let mut content = loader.load_for_family(family, map, &query).unwrap();
            let assets = prepare(&mut content).unwrap().unwrap();
            (content, assets)
        };
        let check = |content: &BattleContent, assets: &Prepared, class: &str, expected: &[&str]| {
            let model = assets.models.iter().find(|m| m.class.name == class).expect(class);
            let mut textures: Vec<_> = model.materials.iter().map(|(_, material)| {
                let image = &content.textures.images[material.texture.expect(class)];
                std::path::Path::new(&image.path).file_stem().unwrap().to_str().unwrap()
            }).collect();
            textures.dedup();
            assert_eq!(textures, expected, "{class}");
            model.registry
        };
        let (content, assets) = load("hot1", "g", "all");
        let id = check(&content, &assets, "all_inf_engineer_snow", &["all_inf_engineer"]);
        check(&content, &assets, "all_inf_rocketeer_snow", &["Rebel_face02", "all_inf_vanguard_hoth"]);
        check(&content, &assets, "all_inf_rifleman_snow", &["Rebel_face01", "all_inf_soldier_hoth"]);
        check(&content, &assets, "all_inf_wookiee_snow", &["all_inf_wookie_snow"]);
        drop(content);

        // Feed the shared presenter first an Instant Action player, then a remote soldier.
        let mut characters = Characters::headless(assets).unwrap();
        for local in [true, false] {
            let mut receiver = Receiver::new(Value::Null);
            receiver.control_family = family;
            if local {
                receiver.enable_local_infantry_view();
                receiver.own.id = 7.;
                receiver.own.generation = 1.;
            }
            let life = if local { (7, 1) } else { (8, 1) };
            for (tick, health) in [(1., 100.), (2., 0.)] {
                receiver.own.tick = tick;
                let mut row = [0.; r::STRIDE];
                row[r::KIND] = k::SOLDIER as f64;
                row[r::ID] = f64::from(life.0);
                row[r::GENERATION] = f64::from(life.1);
                row[r::CLASS_ID] = id as f64;
                row[r::TICK] = tick;
                row[r::HEALTH] = health;
                receiver.insert_fact(k::SOLDIER, row);
                characters.present_records(&receiver, None, None, false);
                characters.at(tick);
                assert_eq!(characters.class_registry(life), Some(id));
                assert_eq!(characters.is_alive(life), health > 0.);
            }
            assert!(characters.dead().iter().any(|&(owner, class, _)| owner == life && class == id));
        }
        for (map, era, side, classes, expected) in [
            ("kas2", "g", "all", &["wok_inf_mechanic", "wok_inf_rocketeer"][..], "wok_inf_wookiewarrior"),
            ("end1", "g", "all", &["ewk_inf_repair", "ewk_inf_scout"], "Ewok"),
            ("kam1", "g", "all", &["all_inf_rifleman_urban"], "all_inf_soldierurban"),
            ("geo1", "c", "cis", &["cis_inf_engineer"], "cis_inf_battledroid_orange"),
        ] {
            let (content, assets) = load(map, era, side);
            for class in classes {
                check(&content, &assets, class, &[expected]);
            }
        }
    }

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
}

#[cfg(test)]
mod blade_defaults {
    use super::*;
    use serde_json::json;
    #[test]
    fn optional_blade_properties_and_weapon_defaults() {
        let w = json!({"properties":[["LightSaberLength","0.8"],["LightSaberWidth","0.04"],["LightSaberWidth","0.07"]]});
        let b = json!({});
        assert_eq!(
            dimension(&b, "length", blade_property(&w, "LightSaberLength", 1), 1.).unwrap(),
            0.8
        );
        assert_eq!(
            dimension(&b, "width", blade_property(&w, "LightSaberWidth", 1), 0.06).unwrap(),
            0.07
        );
        assert_eq!(trail_color(&b, None).unwrap(), None);
        assert!(trail_color(&json!({"trailColor":[0, 0, 0, 1.5]}), None).is_err());
        assert_eq!(
            trail_color(&json!({"trailColor":[3.0,5.0,7.0,9.0]}), None).unwrap(),
            Some([3, 5, 7, 9])
        );
        assert_eq!(
            trail_color(&b, Some("3 5 7 9")).unwrap(),
            Some([3, 5, 7, 9])
        );
        assert!(hidden_blade(&json!({"length":0,"width":0})));
        assert!(!hidden_blade(&json!({"length":1,"width":0})));
        assert!(!hidden_blade(&json!({"width":0})));
        assert!(dimension(&json!({"width":-1}), "width", None, 0.06).is_err());
    }

    #[test]
    fn weapon_geometry_is_case_insensitive_last_wins_and_falls_back_across_sides() {
        let raw = json!({
            "properties": [
                ["geometryname", "proto_old_carbine"],
                ["GEOMETRYNAME", "proto_new_carbine"]
            ]
        });
        assert_eq!(weapon_geometry_name(&raw), "proto_new_carbine");

        let empty = bfe_content::json::parse(r#"{}"#).unwrap();
        let side_a = SideFiles {
            name: "alpha".into(),
            dir: "/sides/alpha".into(),
            units_file: bfe_content::json::parse(r#"{"textures":{}}"#).unwrap(),
            units: empty.clone(),
            items: empty.clone(),
            fire_points: empty.clone(),
            weapons: bfe_content::json::parse(r#"{"models":{}}"#).unwrap(),
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let side_b = SideFiles {
            name: "beta".into(),
            dir: "/sides/beta".into(),
            units_file: bfe_content::json::parse(r#"{"textures":{"Proto_Tex":"textures/proto.png"}}"#).unwrap(),
            units: empty.clone(),
            items: empty.clone(),
            fire_points: empty.clone(),
            weapons: bfe_content::json::parse(r#"{"models":{"Proto_New_Carbine":[{"vertexCount":3}]}}"#).unwrap(),
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let sides = [side_a.clone(), side_b];
        let (owner, records) = find_rigid_records(&sides[0], &sides, "proto_new_carbine").unwrap();
        assert_eq!(owner.name, "beta");
        assert_eq!(records.len(), 1);
        assert_eq!(
            texture_path_in_side(&sides[1], "proto_tex").as_deref(),
            Some("sides/beta/textures/proto.png")
        );

        let local_variants = SideFiles {
            name: "alpha".into(),
            dir: "/sides/alpha".into(),
            units_file: bfe_content::json::parse(
                r#"{"textures":{"alpha_1st_weap_inf_tube":"textures/alpha_1st_weap_inf_tube.png","alpha_1st_weap_inf_bow":"textures/alpha_1st_weap_inf_bow.png"}}"#,
            )
            .unwrap(),
            units: empty.clone(),
            items: empty.clone(),
            fire_points: empty.clone(),
            weapons: empty,
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let empty_paths = std::collections::BTreeMap::new();
        assert_eq!(
            resolve_texture_path(&local_variants, &[], &empty_paths, "alpha_weap_inf_tube").as_deref(),
            Some("sides/alpha/textures/alpha_1st_weap_inf_tube.png")
        );
        assert_eq!(
            resolve_texture_path(&local_variants, &[], &empty_paths, "beta_1st_weap_inf_bow").as_deref(),
            Some("sides/alpha/textures/alpha_1st_weap_inf_bow.png")
        );

        let side_fp = SideFiles {
            name: "gamma".into(),
            dir: "/sides/gamma".into(),
            units_file: bfe_content::json::parse(r#"{"textures":{}}"#).unwrap(),
            units: bfe_content::json::parse(r#"{}"#).unwrap(),
            items: bfe_content::json::parse(r#"{}"#).unwrap(),
            fire_points: bfe_content::json::parse(r#"{}"#).unwrap(),
            weapons: bfe_content::json::parse(
                r#"{"firePoints":{"Proto_Carbine":[0.05,0.12,0.48],"Proto_HiRes":[0.01,0.02,0.33]}}"#,
            )
            .unwrap(),
            weapon_buf: Vec::new().into(),
            weapon_index_buf: Vec::new().into(),
            fx: None,
        };
        let fp_sides = [local_variants, side_fp];
        assert_eq!(
            weapon_fire_point(&fp_sides[0], &fp_sides, "proto_carbine", "proto_hires"),
            Some([0.05, 0.12, 0.48])
        );
        assert_eq!(
            weapon_fire_point(&fp_sides[0], &fp_sides, "missing_3p", "proto_hires"),
            Some([0.01, 0.02, 0.33])
        );
    }
}
