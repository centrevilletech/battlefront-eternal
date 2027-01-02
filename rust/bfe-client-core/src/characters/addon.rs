//! A soldier's GeometryAddon has its own bind pose and hangs from the final
//! body's AddonAttachJoint. It stays with the body when a weapon is hidden.
use super::{assets, body, environment, Bridge, Row};
use bfe_content::{
    actor::{build_actor, Actor},
    battle::{swbf2_body, SideFiles, Swbf2Battle},
    files::Files,
    Value,
};
use bfe_content_native::{
    animation2::{array, field, player::ClipFrame, Archive, Character, Class, Local, Mask, MAX_JOINTS},
    geometry::{Geometry, Group},
    loader::{actor_mesh, authored_json, Material},
    looks::Looks,
    textures::Library,
    GameFamily,
};
use three::Matrix4;

pub(super) struct Prepared {
    pub geometry: Geometry,
    pub materials: Vec<(Group, Material, Option<usize>)>,
    mount: Mount,
}

pub(super) struct Mount {
    pub joint: usize,
    pub rows: Vec<Row>,
    animation: Character,
    named: Option<usize>,
}

impl Prepared {
    pub fn joint(&self) -> usize {
        self.mount.joint
    }

    pub fn register(self, bridge: &mut Bridge, textures: &[u32]) -> Result<Mount, String> {
        let rows = body::register(bridge, textures, &self.geometry, self.materials)?;
        Ok(Mount { rows, ..self.mount })
    }
}

// Restrict the canonical body reader to the library's checked, content-relative paths.
struct AssetFiles<'a>(&'a Library);
impl Files for AssetFiles<'_> {
    fn read(&self, path: &str) -> Option<std::rc::Rc<[u8]>> {
        self.0.read(path).ok().map(Into::into)
    }
}

fn property<'a>(source: &'a Value, key: &str) -> &'a str {
    source.swbf2_field(key).and_then(Value::as_str).unwrap_or("").trim()
}

#[derive(Debug, PartialEq)]
pub(super) enum Surface {
    Cloth,
    Accessory { replaces: Vec<usize> },
}

/// The Wookiee head accessory and the four numbered cloth strands share
/// the same four sets of attachment points. Use all four moving surfaces
/// together, or fall back to the complete accessory if any strand is absent.
pub(super) fn surface(source: &Value, admitted: &[String]) -> Surface {
    let mut replaces = Vec::new();
    if property(source, "AnimatedAddon").eq_ignore_ascii_case("dreads")
        && property(source, "AddonAttachJoint").eq_ignore_ascii_case("bone_head")
        && property(source, "GeometryAddon").to_ascii_lowercase().ends_with("_wookiedreads")
    {
        let model = source.get("clothModel").and_then(Value::as_str).unwrap_or_else(|| field(source, "model"));
        let prefix = format!("{}_dreads", model.to_ascii_lowercase());
        let mut found = [false; 4];
        for (index, name) in admitted.iter().enumerate() {
            let lower = name.to_ascii_lowercase();
            if let Some([n @ b'1'..=b'4']) = lower.strip_prefix(&prefix).map(str::as_bytes) {
                found[usize::from(*n - b'1')] = true;
                replaces.push(index);
            }
        }
        if found == [true; 4] {
            return Surface::Cloth;
        }
    }
    Surface::Accessory { replaces }
}

fn stem(source: &Value, side_dir: &str, look: Option<&str>) -> Result<Option<String>, String> {
    let model = property(source, "GeometryAddon");
    if model.is_empty() || model.eq_ignore_ascii_case("rep_addon_blank") {
        return Ok(None);
    }
    if let Some(path) = source.get("addonActor").and_then(Value::as_str) {
        if path.is_empty() {
            return Ok(None);
        }
        let dir = look.ok_or("accessory without a look")?;
        let stem = path.strip_suffix(".json").ok_or("invalid accessory file")?;
        let file = stem.strip_prefix(&format!("{dir}/actors/")).unwrap_or_default();
        if matches!(file, "" | "." | "..") || file.contains(['/', '\\', ':', '?']) {
            return Err("accessory outside the selected look".into());
        }
        return Ok(Some(stem.to_string()));
    }
    if model.contains(['/', '\\', ':', '?']) || matches!(model, "." | "..") {
        return Err("invalid accessory model".into());
    }
    Ok(Some(format!("{side_dir}/addons/{}", model.to_ascii_lowercase())))
}

pub(super) fn prepare(
    source: &Value,
    side: &SideFiles,
    class: &Class,
    looks: &Looks,
    battle: &Swbf2Battle,
    library: &mut Library,
) -> Result<Option<Prepared>, String> {
    if field(source, "base") != "soldier" {
        return Ok(None);
    }
    let look = looks.class(&side.name, &class.name).map(|l| l.dir.as_str());
    let Some(stem) = stem(source, &side.dir, look)? else { return Ok(None) };
    let parent = property(source, "AddonAttachJoint");
    let joint = class.animation.rig.joint(parent)
        .filter(|_| !parent.is_empty()).ok_or_else(|| format!("missing accessory joint {parent:?}"))?;
    let resolve = |name: &str| {
        look.filter(|_| source.get("addonActor").is_some())
            .and_then(|dir| looks.texture(dir, name)).cloned()
            .or_else(|| assets::texture_path_in_side(side, name))
    };
    let (_, meta, bytes) = battle.side_anim_banks.iter()
        .find(|(name, _, _)| name == &side.name).ok_or("missing accessory animation source")?;
    let archives = [(meta, bytes.as_ref()), (&battle.common_anim_banks, battle.common_anim_bin.as_ref())];
    load(&stem, source, joint, archives, &resolve, library).map(Some)
}

fn load(
    stem: &str,
    source: &Value,
    joint: usize,
    archives: [(&Value, &[u8]); 2],
    resolve: &impl Fn(&str) -> Option<String>,
    library: &mut Library,
) -> Result<Prepared, String> {
    let body = swbf2_body(&AssetFiles(library), stem)?;
    let floats = bfe_content::bin_arrays::f32s(&body.buf).map_err(|e| e.to_string())?;
    let actor = build_actor(&body.def, &floats)?;
    if actor.bones.is_empty() || actor.skin_index.as_chunks::<4>().0.iter().any(|j| usize::from(j[0]) >= actor.bones.len()) {
        return Err("invalid accessory skin".into());
    }
    let mesh = actor_mesh(stem, stem, &body, GameFamily::Swbf2, resolve, library)?;
    let reflections = environment::load(library, stem, mesh.geometry.groups.len());
    let mut materials = Vec::new();
    for (part, group) in array(&body.def, "parts").iter().zip(&mesh.geometry.groups) {
        let diffuse = mesh.textures[group.material];
        let bump = resolve(field(part, "bump")).map(|p| library.load(&p)).transpose()?;
        let detail = part.get("material").and_then(|v| v.get("detail")).and_then(Value::as_str)
            .and_then(resolve).map(|p| library.load(&p)).transpose()?;
        let environment = reflections.get(materials.len()).copied().flatten();
        materials.push((*group, assets::material(authored_json(part), diffuse, bump).with_detail(detail), environment));
    }
    let mount = Mount::bind(joint, &actor, source, archives)?;
    Ok(Prepared { geometry: mesh.geometry, materials, mount })
}

impl Mount {
    fn bind(joint: usize, actor: &Actor, source: &Value, archives: [(&Value, &[u8]); 2]) -> Result<Self, String> {
        let animation_name = property(source, "AnimationAddon");
        let kind = property(source, "AnimatedAddon");
        let model = property(source, "GeometryAddon");
        // Only an authored addon bank can pose this mesh. Its bone_root is
        // local to the attachment and must never receive the soldier's root motion.
        let bank = [animation_name, kind].into_iter().filter(|s| !s.is_empty()).find_map(|name| {
            archives.iter().find_map(|&(meta, bytes)| {
                meta.get("banks")?.swbf2_field(name)?;
                Some((meta, bytes, name))
            })
        });
        let (meta, bytes, banks) = match bank {
            Some((meta, bytes, name)) => (meta, bytes, vec![name.to_string()]),
            None => (archives[0].0, &[][..], Vec::new()),
        };
        let archive = Archive::new(meta, bytes)?;
        let animation = Character::bind(model, &Value::Null, &banks, actor, &archive, &archive)?;
        let named = animation.named_clip(animation_name)
            .or_else(|| (animation.clips.len() == 1).then_some(0));
        Ok(Self { joint, rows: Vec::new(), animation, named })
    }

    pub fn count(&self) -> usize {
        self.animation.rig.mesh_joints
    }

    /// The same world-space skin matrices feed the battle and the stage.
    pub fn palette(&self, parent: Matrix4, frame: Option<ClipFrame>, shown: f64, out: &mut [[f32; 16]]) {
        let rig = &self.animation.rig;
        let action = frame.and_then(|frame| {
            self.animation.clips.iter().position(|c| c.crc == frame.crc).map(|i| (i, frame.time, false))
        });
        let Some((index, time, repeat)) = action.or_else(|| self.named.map(|i| (i, shown / 60., true))) else {
            // At rest, each joint times its inverse bind is identity.
            out.fill(parent.elements.map(|v| v as f32));
            return;
        };
        let mut local = [Local::default(); MAX_JOINTS];
        let mut world = [Matrix4::default(); MAX_JOINTS];
        for (p, joint) in local.iter_mut().zip(&rig.joints) {
            *p = joint.bind;
        }
        self.animation.clips[index].apply(rig, time, repeat, Mask::All, &mut local);
        for &i in &rig.order {
            let joint = &rig.joints[i];
            let mut transform = Matrix4::default();
            transform.compose(&local[i].position, &local[i].rotation, &joint.scale);
            let mut placed = joint.parent.map_or(parent, |p| world[p]);
            placed.multiply(&transform);
            world[i] = placed;
            if i < rig.mesh_joints {
                out[i] = placed.multiply(&joint.inverse).elements.map(|v| v as f32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::zero_hash::crc_hex;
    use serde_json::json;

    fn value(data: serde_json::Value) -> Value {
        bfe_content::json::parse(&data.to_string()).unwrap()
    }

    #[test]
    fn only_four_distinct_admitted_strands_replace_the_matching_head_accessory() {
        let source = |gear| value(json!({
            "model":"old", "clothModel":"wok_inf_wookiewarrior",
            "GeometryAddon":gear, "AnimatedAddon":"DREADS", "AddonAttachJoint":"bone_head"
        }));
        let dreads = source("wok_inf_wookiedreads");
        let strand = |n| format!("wok_inf_wookiewarrior_dreads{n}");
        let mut admitted = vec![strand(3), "kama".to_owned(), strand(1), strand(2), "old_dreads4".to_owned()];
        assert_eq!(surface(&dreads, &[]), Surface::Accessory { replaces: vec![] });
        assert_eq!(surface(&dreads, &admitted), Surface::Accessory { replaces: vec![0, 2, 3] });
        admitted.push(strand(1));
        assert_eq!(surface(&dreads, &admitted), Surface::Accessory { replaces: vec![0, 2, 3, 5] });
        admitted.push(strand(4).to_uppercase());
        assert_eq!(surface(&dreads, &admitted), Surface::Cloth);
        assert_eq!(surface(&source("replacement_pack"), &admitted), Surface::Accessory { replaces: vec![] });
    }

    #[test]
    fn class_look_mounts_replaces_or_clears_the_side_model() {
        let selected = |s| stem(&value(s), "sides/crew", Some("skins/user"));
        let own = selected(json!({"geometryADDON":" Pack "})).unwrap();
        assert_eq!(own.as_deref(), Some("sides/crew/addons/pack"));
        let other = selected(json!({"GeometryAddon":"Pack","addonActor":"skins/user/actors/alt.json"})).unwrap();
        assert_eq!(other.as_deref(), Some("skins/user/actors/alt"));
        assert_eq!(selected(json!({"GeometryAddon":"","addonActor":""})).unwrap(), None);
        assert_eq!(selected(json!({"GeometryAddon":"rep_addon_blank"})).unwrap(), None);
        assert!(selected(json!({"GeometryAddon":"../other"})).is_err());
        assert!(selected(json!({"GeometryAddon":"Pack","addonActor":"skins/other/actors/alt.json"})).is_err());
        assert!(selected(json!({"GeometryAddon":"Pack","addonActor":"skins/user/actors/../alt.json"})).is_err());
    }

    #[test]
    fn mounted_mesh_reads_its_own_material_and_weight_streams() {
        use sha2::{Digest, Sha256};
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("skins/user/actors");
        fs::create_dir_all(&dir).unwrap();
        let mut png = png::Encoder::new(fs::File::create(dir.join("gear.png")).unwrap(), 1, 1);
        png.set_color(png::ColorType::Rgba);
        png.write_header().unwrap().write_image_data(&[255; 4]).unwrap();
        let def = json!({
            "bones": [
                {"name":"base","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
                {"name":"tip", "parent":0, "local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]}
            ],
            "parts":[{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,
                      "texture":"radio","material":{"flags":1}}]
        });
        let vertices: Vec<_> = [0f32,0.,0.,0.,1.,0.,0.,0.,0.].repeat(3)
            .into_iter().flat_map(f32::to_le_bytes).collect();
        fs::write(dir.join("alt.json"), def.to_string()).unwrap();
        fs::write(dir.join("alt.bin"), &vertices).unwrap();
        fs::write(dir.join("alt.skin"), [0]).unwrap();
        fs::write(dir.join("alt_index.bin"), [0u32, 1, 2].into_iter().flat_map(u32::to_le_bytes).collect::<Vec<_>>()).unwrap();
        let header = json!({
            "vertices":format!("{:x}", Sha256::digest(&vertices)),
            "parts":[{"vertexCount":3,"influencesPerVertex":3,"vertexStreams":{"joints":0,"weights":36}}]
        });
        let mut extra = format!("{header}\n").into_bytes();
        extra.extend([0u32, 1, 0].repeat(3).into_iter().flat_map(u32::to_le_bytes));
        extra.extend([0.75f32, 0.25, 0.].repeat(3).into_iter().flat_map(f32::to_le_bytes));
        fs::write(dir.join("alt.draw"), extra).unwrap();
        let mut library = Library::new(root.path(), false, 512, 0).unwrap();
        let source = value(json!({"GeometryAddon":"pack", "addonActor":"skins/user/actors/alt.json"}));
        let stem = stem(&source, "/sides/crew", Some("skins/user")).unwrap().unwrap();
        let banks = value(json!({"fps":30, "banks":{}}));
        let resolve = |name: &str| (name == "radio").then(|| "skins/user/actors/gear.png".to_owned());
        let pack = load(&stem, &source, 8, [(&banks, &[]); 2], &resolve, &mut library).unwrap();
        assert_eq!(pack.mount.joint, 8);
        assert_eq!(pack.mount.count(), 2);
        assert_eq!(pack.materials[0].1.texture, Some(0));
        let weights = pack.geometry.attributes.iter().find(|a| a.name == "skinWeight").unwrap();
        let values = bfe_content_native::geometry::floats(&pack.geometry.buffers[weights.buffer]).unwrap();
        assert_eq!(values, [0.75, 0.25, 0., 0.].repeat(3));
    }

    #[test]
    fn local_animation_and_rigid_bind_follow_the_same_moving_parent() {
        let actor = build_actor(&value(json!({"bones":[
            {"name":"tip","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,2,0,1]},
            {"name":"base","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,1,0,0,1]}
        ],"parts":[]})), &[]).unwrap();
        let meta = value(json!({"fps":30,"banks":{"streamer":{"clips":[{
            "crc":crc_hex("swing"),"flags":0,"offset":0,"frames":2,"tracks":[crc_hex("tip")]
        }]}}}));
        let samples: Vec<_> = [0f32,0.,0.,1.,0.,2.,0., 0.,0.,0.,1.,0.,4.,0.]
            .into_iter().flat_map(f32::to_le_bytes).collect();
        let archives = [(&meta, samples.as_slice()); 2];
        let animated = Mount::bind(5, &actor, &value(json!({
            "GeometryAddon":"model","AnimatedAddon":"STREAMER","AnimationAddon":"swing"
        })), archives).unwrap();
        let rigid = Mount::bind(5, &actor, &value(json!({
            "GeometryAddon":"model","AnimatedAddon":"static"
        })), archives).unwrap();
        let mut palette = [[0.; 16]; 2];
        let mut parent = Matrix4::default();
        parent.elements[12] = 3.;
        animated.palette(parent, None, 0., &mut palette);
        assert_eq!(palette, [parent.elements.map(|e| e as f32); 2]);
        parent.elements[12] = 8.;
        animated.palette(parent, None, 1., &mut palette);
        assert_eq!(palette[0][12..15], [8., 1., 0.]);
        assert_eq!(palette[1][12..15], [8., 0., 0.]);
        rigid.palette(parent, None, 1., &mut palette);
        assert_eq!(palette, [parent.elements.map(|e| e as f32); 2]);
    }
}
