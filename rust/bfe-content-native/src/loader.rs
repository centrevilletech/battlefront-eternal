//! native asset admission: the canonical content crate owns authored
//! definitions and derived collision data; this module adds the visible mesh
//! streams and texture resources the headless content loader never needed.
use crate::{
    geometry::{asset_label, Attribute, Geometry, Group, Scalar, WorldFiles},
    textures::Library,
};
use bfe_content::{
    battle::{Battle, Loader as BattleLoader, MissionSides},
    content::Content,
    files::{DirFiles, Files},
    install::BvhTree,
    layout::family_dir,
    GameFamily, Value as Authored,
};
use bfe_render::static_world::{ExtendedBlend, ExtendedRecord, ExtendedSurface};
use serde_json::Value;
use std::{collections::BTreeMap, path::{Path, PathBuf}};

pub(crate) mod actor_draw;
mod scenery;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaterialKind {
    Lit,
    Baked,
    Unlit,
    Dynamic,
    Terrain,
    Sky,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    Opaque,
    Alpha,
    Additive,
}
#[derive(Clone)]
pub struct Material {
    pub kind: MaterialKind,
    pub extended: Option<ExtendedSurface>,
    pub blend: Blend,
    pub cutout: bool,
    pub double_sided: bool,
    pub flags: u32,
    pub far: bool,
    pub texture: Option<usize>,
    pub bump: Option<usize>,
    pub detail: Option<usize>,
    // Retain authored values for the pass's load-time uniform binder. Names
    // disappear when that binder builds the native material row.
    pub record: Value,
}
pub struct Mesh {
    pub name: String,
    pub geometry: Geometry,
    pub material: Material,
}
pub struct ActorMesh {
    pub name: String,
    pub geometry: Geometry,
    pub textures: Vec<Option<usize>>,
    /// Material slots targeted by OverrideTexture and OverrideTexture2 respectively.
    override_slots: [Vec<usize>; 2],
}
pub struct BattleContent {
    pub family: crate::GameFamily,
    pub content: Content,
    pub static_inspection: bool,
    pub mission_camera_shots: Option<Authored>,
    pub mission_bird_flock: Option<Authored>,
    /// A joined battle's team names and alliances, which its script alone declares.
    pub mission_team_sides: Option<Authored>,
    /// The fish this battle's mission puts in the water.
    pub fish: Vec<crate::placed::fish::Kind>,
    pub(crate) prop_attributes: Vec<u8>,
    pub map: Value,
    pub world: Vec<Mesh>,
    pub models: Vec<Mesh>,
    /// A 2005 battle's own map prop models: where they sit in `models` (see
    /// [`BattleContent::placed_mesh`]). None keeps the first mesh of a name.
    pub prop_meshes: Option<std::ops::Range<usize>>,
    pub sky_flyers: Option<Value>,
    pub actors: Vec<ActorMesh>,
    /// A class's own skin, by "<side>/<class>", for classes whose
    /// OverrideTexture or OverrideTexture2 re-skins a shared body: its body's
    /// material textures in the body's order, with the overrides in place.
    pub skins: Vec<(String, Vec<Option<usize>>)>,
    /// What a 2004 class wears on a bone (Dooku's and Vader's capes), by "<side>/<class>". Only
    /// drawn, from files outside the content fingerprint. Empty for 2005.
    pub capes: Vec<(String, crate::capes::Cape)>,
    pub textures: Library,
    pub texture_paths:BTreeMap<String,String>,
    pub effects: Vec<(String, crate::effects::Effects)>,
    /// The mission's visual resources are held outside the content used for network definitions.
    mission_effects: Option<Authored>,
    /// Client-only presentation choice for medal buff aura particles (`award-effects`).
    /// Never read by simulation or included in admission digests.
    pub award_effects: bool,
    /// Local hero announcements, subject to the mission's own voice gate.
    pub hero_vo: bool,
    /// The map's placed effects: each plays its (prefixed) effect group.
    pub environment_instances: Vec<EnvironmentInstance>,
    /// The fountains' basins: centre and radius.
    pub environment_basins: Vec<[f64; 4]>,
    pub first_person: Option<bfe_presentation::unit_content::FirstPersonInput>,
    pub units: Vec<(String, bfe_presentation::unit_content::Input)>,
    /// Name and frame rate of the clips each 2004 soldier in `units` has after its body's own: the
    /// ones the battle's vehicle seats name for their riders.
    pub rider_clips: Vec<(String, f64)>,
    pub buildings_bvh: BvhTree,
    pub terrain_bvh: Option<BvhTree>,
    /// The definitions derived from `content`, built once on first use.
    defs: std::cell::OnceCell<std::rc::Rc<bfe_content::defs::Defs>>,
    /// Each 2005 craft class's model as a rig with its takeoff clip (empty for
    /// 2004 and for prepared copies without `craftrigs.json`).
    pub craft_rigs: Vec<bfe_content::content::CraftRig>,
    /// A 2005 map's energy materials, from the optional `energy/<map>.json`: per texture (lower
    /// case) and material flags, the floor brightness and pulse speed bytes. Empty for 2004 and for a
    /// copy whose energy step has not run yet (those materials then draw without a pulse).
    pub energy: Vec<EnergyMaterial>,
    /// Optional 2005 drawing-only props attached to placed objects (`attached/<map>/`).
    /// Never read by simulation or included in the content fingerprint.
    pub attached_props: Option<AttachedProps>,
    /// A 2005 mod's post effects (`common/post-effects.json`, tools/zero_post_effects.py), drawn
    /// in place of the game's own bloom and soft focus. None (no such file, or one that cannot be
    /// read) draws the battle as the game does. Drawing only, outside the content fingerprint.
    pub post_effects: Option<Value>,
    /// What the enabled mods changed in this battle's content root (none for the library): the
    /// Enhanced looks step aside wherever a mod replaced what they would change.
    pub mod_changes: bfe_content::mods_changes::ModChanges,
    /// A mod's class looks from its user scripts (drawing only; none for the library).
    pub looks: crate::looks::Looks,
}

/// Optional 2005 drawing-only props attached to placed objects (`attached/<map>/`).
pub struct AttachedProps {
    pub props: Authored,
    pub models: bfe_content::models::ModelMap,
    pub attributes: Vec<u8>,
}
impl BattleContent {
    /// The mesh (geometry and material) of a placed object's part `source` of
    /// `model`. See [`placed_mesh`].
    pub fn placed_mesh(&self, model: &str, source: usize) -> Option<&Mesh> {
        placed_mesh(&self.models, self.prop_meshes.as_ref(), model, source)
    }
    /// The parts of `model`, one set. See [`model_parts`].
    pub fn model_parts(&self, model: &str) -> Vec<&Mesh> {
        model_parts(&self.models, self.prop_meshes.as_ref(), model)
    }
    pub fn visual_effects(&self) -> &Authored {
        self.mission_effects.as_ref().unwrap_or(&self.content.battle.effects)
    }
    /// `Defs::build(&self.content)`, built once: a dozen owners read it while
    /// a battle loads, each costing tens of milliseconds on a slow PC.
    pub fn defs(&self) -> Result<std::rc::Rc<bfe_content::defs::Defs>, String> {
        if let Some(defs) = self.defs.get() {
            return Ok(std::rc::Rc::clone(defs));
        }
        let defs = std::rc::Rc::new(bfe_content::defs::Defs::build(&self.content)?);
        let _ = self.defs.set(std::rc::Rc::clone(&defs));
        Ok(defs)
    }
    /// Reads the battle by a recording's own list of combat definitions. Call before any [`Self::defs`].
    pub fn follow_recorded(&mut self, named: &[&str]) -> Result<(), String> {
        let mut defs = bfe_content::defs::Defs::build(&self.content)?;
        defs.follow_recorded(named);
        self.defs = std::rc::Rc::new(defs).into();
        Ok(())
    }
}
pub struct EnvironmentInstance {
    /// An attachment in dome-local space rather than on a placed world object.
    pub sky: bool,
    pub effect: String,
    pub owner: Option<String>,
    /// Column-major world matrix, as three's Matrix4.fromArray reads it.
    pub matrix: [f64; 16],
    /// The node of its object it hangs from.
    pub hardpoint: String,
    /// Seconds after it ends before it plays again; 0: it plays once.
    pub repeat: f64,
}
pub struct Loader {
    root: PathBuf,
    family: crate::GameFamily,
    pub compressed: bool,
    pub max_texture_size: u32,
    pub texture_capabilities: u32,
    /// For a 2005 battle, the generation of the content folder an earlier
    /// reading saw (a join's offered fingerprint): its files are read as that
    /// reading saw them, found or not, and every other file from the folder.
    pub pinned: Option<std::sync::Arc<bfe_content::files::Pinned>>,
    /// The joined client's mission setup. A static preview has no live script trace.
    pub skin_requests: Option<Vec<String>>,
    pub side_reads: Option<Vec<String>>,
    pub asteroid_fills: Vec<bfe_content::asteroids::Fill>,
    /// For a 2005 battle, the two teams' factions as its mission names them:
    /// the map's craft are put on its pads for them, as the authority's
    /// admission puts them (none: no craft, as for a battle without a mission).
    pub vehicle_teams: Option<bfe_content::vehicle_swbf2::TeamSetup>,
}
impl Loader {
    /// Opens the family's own folder beneath a shared content root.
    pub fn new(root: impl Into<PathBuf>, family: crate::GameFamily) -> Self {
        Self::from_resolved_root(family_dir(&root.into(), family), family)
    }

    /// A root that already is one prepared folder: the family is read from the
    /// folder itself (a marked `swbf2/.content` is the 2005 game).
    pub fn detect(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let family = if root.ends_with("swbf2/.content") && root.join(".prepare-swbf2.json").is_file() {
            crate::GameFamily::Swbf2
        } else {
            crate::GameFamily::Swbf1
        };
        Self::from_resolved_root(root, family)
    }

    /// A qualified session or scenery selection names its family explicitly.
    /// A bare id belongs to the selected preparation root.
    pub fn for_map<'a>(root: &Path, id: &'a str) -> (Self, &'a str) {
        let (family, name) = crate::GameFamily::split_id(id);
        let loader = if name == id { Self::detect(root) } else { Self::from_resolved_root(root, family) };
        (loader, name)
    }

    /// Opens a single prepared folder whose physical location is already known.
    /// The caller selects the family together with the content root; map
    /// metadata is interpreted only after that choice.
    pub fn from_resolved_root(root: impl Into<PathBuf>, family: crate::GameFamily) -> Self {
        Self {
            root: root.into(),
            family,
            compressed: true,
            max_texture_size: 16384,
            texture_capabilities: 0,
            pinned: None,
            skin_requests: None,
            side_reads: None,
            asteroid_fills: Vec::new(),
            vehicle_teams: None,
        }
    }
    /// The prepared folder this loader reads, opened for `family`.
    pub(crate) fn files(&self, family: GameFamily) -> DirFiles {
        DirFiles::from_resolved_root(&self.root, family)
    }
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.root
    }
    /// The family selected together with the content root.
    pub fn family(&self) -> crate::GameFamily {
        self.family
    }
    pub fn load_for_family(
        &self,
        family: GameFamily,
        map: &str,
        query: &str,
    ) -> Result<BattleContent, String> {
        match family {
            GameFamily::Swbf1 => self.load(map, query),
            GameFamily::Swbf2 => self.load_swbf2(map, query, None),
        }
    }
    fn library(&self, map: &str) -> Result<Library, String> {
        if map.is_empty() || !map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err("invalid map name".into());
        }
        Library::new(&self.root, self.compressed, self.max_texture_size, self.texture_capabilities)
    }

    /// Admit the base world and optional visual layer for a developer capture.
    pub fn inspect(&self, map: &str, layer_name: Option<&str>) -> Result<BattleContent, String> {
        if self.family == crate::GameFamily::Swbf1 {
            if layer_name.is_some() { return Err("world has no selectable layer".into()); }
            return self.load(map, &format!("map={map}&seed=1"));
        }
        let textures = self.library(map)?;
        let dir = format!("maps/{map}");
        let mut metadata: Value = serde_json::from_slice(&textures.read(&format!("{dir}/map.json"))?)
            .map_err(|e| e.to_string())?;
        let layer = layer_name.map(|name| metadata["layers"].get(name).cloned()
            .ok_or_else(|| format!("unknown world layer {name}"))).transpose()?;
        let mut vertices = textures.read(&format!("{dir}/geom.bin"))?;
        let mut indices = textures.read(&format!("{dir}/index.bin"))?;
        if let Some(layer) = &layer {
            crate::inspection::append_layer(&mut metadata, layer, &textures, &dir, &mut vertices, &mut indices)?;
        }
        let battle = crate::inspection::scenery(&textures, map, &metadata, layer.as_ref())?;
        self.visuals(Content::build(battle)?, metadata, dir,
            |record| Geometry::world(record, &vertices, &indices), textures, true)
    }

    pub fn load(&self, map: &str, query: &str) -> Result<BattleContent, String> {
        let textures = self.library(map)?;
        let files = self.files(self.family);
        // Shared native loaders preserve the game's mission/side precedence,
        // model rebasing, clip remaps and collision arithmetic. Do not duplicate
        // those algorithms in a window-specific resource construction path.
        let source = CheckedFiles {
            files: &files,
            library: &textures,
        };
        let content = Content::build(Battle::load(&BattleLoader::new(&source), map, query)?)?;
        let map_path = format!("maps/{map}");
        let metadata: Value =
            serde_json::from_slice(&textures.read(&format!("{map_path}/map.json"))?)
                .map_err(|e| e.to_string())?;
        let mut files = WorldFiles::open(&textures, &map_path)?;
        self.visuals(content, metadata, map_path, |record| files.mesh(record), textures, false)
    }

    fn visuals(&self, content: Content, metadata: Value, map_path: String,
        mut geometry_for: impl FnMut(&Value) -> Result<Geometry, String>,
        mut textures: Library, static_inspection: bool) -> Result<BattleContent, String> {
        let map_table = table(&map_path, content.battle.world.get("textures"));
        let mut any = Vec::new();
        if let Some(side) = content.battle.sides.first() {
            any.push(table(&side.dir, side.units_file.get("textures")));
        }
        any.push(table("common", content.battle.common.get("textures")));
        any.push(map_table.clone());
        any.push(table(
            &content.battle.vehicle_dir,
            content
                .battle
                .vehicle_def
                .as_ref()
                .and_then(|v| v.get("textures")),
        ));
        for side in content.battle.sides.iter().skip(1) {
            any.push(table(&side.dir, side.units_file.get("textures")));
        }
        let resolve = |name: &str| {
            any.iter()
                .find_map(|t| t.get(&name.to_lowercase()).cloned())
        };
        let fish = content.battle.world.get("mission").and_then(|m| m.get("name")).and_then(Authored::as_str)
            .map(|name| mission_fish(&mut textures, &map_path, name)).unwrap_or_default();
        let mut world = Vec::new();
        for record in metadata["meshes"]
            .as_array()
            .ok_or("map has no mesh table")?
        {
            let geometry = geometry_for(record)
                .map_err(|e| format!("world {} mesh {}: {e}", asset_label(&map_path), world.len()))?;
            let texture = image(&mut textures, &map_table, record["texture"].as_str())?;
            let bump = image(&mut textures, &map_table, record["bump"].as_str())?;
            if let Some(layers) = record["layers"].as_array() {
                for layer in layers {
                    let _ = image(&mut textures, &map_table, layer.as_str())?;
                }
            }
            let flags = record["flags"].as_u64().unwrap_or(0) as u32;
            let kind = if truth(&record["sky"]) {
                MaterialKind::Sky
            } else if truth(&record["terrain"]) {
                MaterialKind::Terrain
            } else if record["colorKind"].as_str() == Some("lit") || flags & 0x40 != 0 {
                MaterialKind::Baked
            } else if flags & 1 == 0 {
                MaterialKind::Unlit
            } else if truth(&record["dynamic"]) {
                MaterialKind::Dynamic
            } else {
                MaterialKind::Lit
            };
            let mut material = material(record.clone(), kind, flags, texture, bump);
            if self.family == crate::GameFamily::Swbf2 {
                material.resolve_extended()?;
                material = material.with_reflection(&mut textures, &|name| map_table.get(name).cloned());
                material.detail = image(&mut textures, &map_table, record["material"]["detail"].as_str())?;
                if let Some(name) = material.extended.as_ref().and_then(|s| s.bump.as_deref()) {
                    material.bump = image(&mut textures, &map_table, Some(name))?;
                }
            }
            world.push(Mesh {
                name: record["texture"].as_str().unwrap_or("").into(),
                geometry,
                material,
            });
            // Painted terrain weights are byte-normalized attributes, not PNG
            // images. Admitting them here avoids a hidden browser fetch later.
            if let Some(weights) = record["weights"].as_str() {
                let mesh = world.last_mut().unwrap();
                let weights = textures.read(&format!("{map_path}/{weights}"))?;
                if weights.len()
                    != mesh
                        .geometry
                        .vertices
                        .checked_mul(8)
                        .ok_or("terrain weight extent overflow")?
                {
                    return Err("terrain weight count differs from geometry".into());
                }
                let buffer = mesh.geometry.buffers.len();
                mesh.geometry.buffers.push(weights);
                for (name, offset) in [("weights0", 0), ("weights1", 4)] {
                    mesh.geometry.attributes.push(Attribute {
                        name: name.into(),
                        buffer,
                        size: 4,
                        scalar: Scalar::U8,
                        normalized: true,
                        stride: 8,
                        offset,
                    });
                }
            }
            // buildWorld creates another ground view from the same terrain,
            // using the map's low-resolution image across its whole extent.
            // It belongs to the far scene even though no mesh row names it.
            if kind == MaterialKind::Terrain {
                let low = &metadata["distance"]["lowRes"];
                if let Some(name) = low["texture"].as_str().filter(|name| !name.is_empty()) {
                    let texture = image(&mut textures, &map_table, Some(name))?;
                    let far = far_terrain(world.last().unwrap(), name, &low["scale"], texture);
                    world.push(far);
                }
            }
        }
        if self.family == GameFamily::Swbf2 {
            crate::domes::apply(&textures, map_path.trim_start_matches("maps/"), &mut world);
        }
        // Visible-only packs are absent from the headless world's requirements:
        // common/side effects, prop extras, and ships in the far sky. They use
        // modelPack's same byte layout and remain native content, not DOM assets.
        let mut visible_packs = Vec::new();
        let mut scoped_packs = Vec::new();
        let mut extra_pack =
            |directory: &str, base: &str, records: Option<&Authored>| -> Result<(), String> {
                if records
                    .and_then(Authored::as_object)
                    .is_none_or(|o| o.entries().next().is_none())
                {
                    return Ok(());
                }
                let vertex =
                    crate::geometry::floats(&textures.read(&format!("{directory}/{base}.bin"))?)?;
                let index = crate::geometry::words(
                    &textures.read(&format!("{directory}/{base}_index.bin"))?,
                )?;
                visible_packs.push(bfe_content::models::model_pack(records, &vertex, &index)?);
                Ok(())
            };
        extra_pack("common", "fxmodels", content.battle.effects.get("models"))?;
        for side in &content.battle.sides {
            extra_pack(
                side.dir.trim_start_matches('/'),
                "fxmodels",
                side.fx.as_ref().and_then(|v| v.get("models")),
            )?;
        }
        extra_pack(
            &map_path,
            "props_extras",
            content.battle.props.as_ref().and_then(|v| v.get("extras")),
        )?;
        let mut first_person = None;
        if let Some(name) = content
            .battle
            .soldier_def
            .get("firstPerson")
            .and_then(Authored::as_str)
        {
            let folder = content
                .battle
                .sides
                .first()
                .ok_or("missing played side")?
                .dir
                .trim_start_matches('/');
            let base = format!("{folder}/firstperson/{name}");
            let path = textures.path(&format!("{base}.json"))?;
            let anim_path = textures.path("common/anims_fp.json")?;
            if path.exists() && anim_path.exists() {
                let rig = bfe_content::json::parse_bytes(&textures.read(&format!("{base}.json"))?)
                    .map_err(|e| e.to_string())?;
                let model = rig
                    .get("model")
                    .and_then(Authored::as_str)
                    .ok_or("first-person rig has no model")?;
                let records =
                    Authored::Object(std::rc::Rc::new(bfe_content::Object::from_written(vec![(
                        std::rc::Rc::from(model),
                        rig.get("parts")
                            .cloned()
                            .ok_or("first-person rig has no parts")?,
                    )])));
                let vertex = crate::geometry::floats(&textures.read(&format!("{base}.bin"))?)?;
                let index = crate::geometry::words(&textures.read(&format!("{base}_index.bin"))?)?;
                visible_packs.push(bfe_content::models::model_pack(
                    Some(&records),
                    &vertex,
                    &index,
                )?);
                let metadata =
                    bfe_content::json::parse_bytes(&textures.read("common/anims_fp.json")?)
                        .map_err(|e| e.to_string())?;
                let data = std::rc::Rc::from(crate::geometry::floats(
                    &textures.read("common/anims_fp.bin")?,
                )?);
                let bones = rig
                    .get("bones")
                    .and_then(Authored::as_array)
                    .ok_or("first-person bones missing")?
                    .iter()
                    .map(|b| {
                        b.get("name")
                            .and_then(Authored::as_str)
                            .unwrap_or("")
                            .to_string()
                    })
                    .collect::<Vec<_>>();
                let clips = bfe_content::clips::load_clips(&metadata, &data, Some(&bones))?;
                first_person = Some(crate::units::first_person(
                    &rig,
                    &clips,
                    content
                        .battle
                        .soldier_def
                        .get("base")
                        .and_then(Authored::as_str)
                        == Some("walkerdroid"),
                )?);
            }
        }
        let mut sky_flyers = None;
        let sky_file = textures.path(&format!("{map_path}/sky/flyers.json"))?;
        if sky_file.exists() {
            let sky = bfe_content::json::parse(
                &bfe_content::files::read_text(&sky_file, 32 * 1024 * 1024).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let sky_textures = table(&format!("{map_path}/sky"), sky.get("textures"));
            sky_flyers = Some(authored_json(&sky));
            // Only a declared pack is required. Older prepared maps omit sky
            // flyers entirely, which is an authored absence on both clients.
            let path = textures.path(&format!("{map_path}/sky/flyers.bin"))?;
            if path.exists() {
                let vertices = crate::geometry::floats(
                    &textures.read(&format!("{map_path}/sky/flyers.bin"))?,
                )?;
                let index = crate::geometry::words(
                    &textures.read(&format!("{map_path}/sky/flyers_index.bin"))?,
                )?;
                scoped_packs.push((
                    "sky",
                    bfe_content::models::model_pack(sky.get("models"), &vertices, &index)?,
                    sky_textures,
                ));
            }
        }
        let environment_path = textures.path(&format!("{map_path}/environment/effects.json"))?;
        let environment = if environment_path.exists() {
            Some(
                bfe_content::json::parse_bytes(
                    &textures.read(&format!("{map_path}/environment/effects.json"))?,
                )
                .map_err(|e| e.to_string())?,
            )
        } else {
            None
        };
        if let Some(data) = &environment {
            if data
                .get("models")
                .and_then(Authored::as_object)
                .is_some_and(|m| m.entries().next().is_some())
            {
                let vertex = crate::geometry::floats(
                    &textures.read(&format!("{map_path}/environment/models.bin"))?,
                )?;
                let index = crate::geometry::words(
                    &textures.read(&format!("{map_path}/environment/models_index.bin"))?,
                )?;
                scoped_packs.push((
                    "environment",
                    bfe_content::models::model_pack(data.get("models"), &vertex, &index)?,
                    table(&format!("{map_path}/environment"), data.get("textures")),
                ));
            }
        }
        let mut models = Vec::new();
        let mut packs = content
            .weapon_packs
            .iter()
            .map(|(_, pack)| pack)
            .collect::<Vec<_>>();
        packs.extend(content.vehicle_models.iter());
        packs.extend(content.vehicle_extras.iter());
        packs.extend(content.props_models.iter());
        packs.extend(visible_packs.iter());
        for pack in packs {
            append_pack_for_family(self.family, &mut models, pack, "", &resolve, &mut textures)?;
        }
        for (family, pack, table) in scoped_packs {
            let scoped = |name: &str| table.get(&name.to_lowercase()).cloned();
            append_pack_for_family(
                self.family, &mut models,
                &pack,
                &format!("{family}/"),
                &scoped,
                &mut textures,
            )?;
        }
        // a class's textures come from its own side first
        // (`side.texture(name) || anyTexture(name)`).
        let (actors, skins) = load_actors_and_skins(&content, &Default::default(), &resolve, &mut textures, true)?;
        let riders = crate::riders::Riders::read(&textures, content.battle.vehicle_def.as_ref(), &content.body_clips);
        let mut rider_clips = Vec::new();
        let mut scales = std::collections::HashMap::new();
        for side in &content.battle.sides {
            let Ok(bytes) = textures.read(&format!("{}/root-scales.json", side.dir)) else { continue };
            if let Ok(values) = bfe_content::json::parse_bytes(&bytes) {
                scales.insert(side.name.as_str(), values);
            }
        }
        let mut units: Vec<(String, bfe_presentation::unit_content::Input)> = Vec::new();
        for (name, actor) in &content.actors {
            let Some((_, clips)) = content.body_clips.iter().find(|(n, _)| n == name) else { continue };
            let mut drawn = std::rc::Rc::clone(clips);
            if let Some(riders) = &riders {
                let bones: Vec<String> = actor.bones.iter().map(|bone| bone.name.clone()).collect();
                let extra = riders.clips(&bones);
                rider_clips = extra.iter().map(|clip| (clip.name.clone(), clip.fps)).collect();
                if !extra.is_empty() {
                    std::rc::Rc::make_mut(&mut drawn).list.extend(extra);
                }
            }
            let mut input = crate::units::soldier(actor, &drawn, content.battle.anim_meta.get("sets"));
            if let Some((side, model)) = name.split_once('/') {
                if let Some(scale) = scales.get(side).and_then(|s| s.get(model)).and_then(Authored::as_f64) {
                    crate::units::scale_root(&mut input, scale);
                }
            }
            units.push((name.clone(), input));
        }
        add_walkers(&content, &mut units);
        let capes = crate::capes::load(&content, &resolve, &mut textures);
        let mut libraries = vec![
            content.battle.props.as_ref().and_then(|v| v.get("effects")),
            content.battle.effects.get("effects"),
        ];
        for side in content.battle.sides.iter().skip(1) {
            libraries.push(side.fx.as_ref().and_then(|v| v.get("effects")));
        }
        libraries.push(
            content
                .battle
                .side_fx
                .as_ref()
                .and_then(|v| v.get("effects")),
        );
        libraries.push(
            content
                .battle
                .vehicle_def
                .as_ref()
                .and_then(|v| v.get("effects")),
        );
        // The map's placed effects (torches, smoke, steam, fountains) play
        // through the same player as everything else, under names of their
        // own so a battle effect of the same name keeps its own data.
        let mut environment_instances = Vec::new();
        let environment_basins: Vec<[f64; 4]> = environment
            .as_ref()
            .and_then(|data| data.get("basins").and_then(Authored::as_array))
            .into_iter()
            .flatten()
            .map(|b| {
                let c = b.get("center").and_then(Authored::as_array);
                let at = |i: usize| c.and_then(|c| c.get(i)).and_then(Authored::as_f64).unwrap_or(0.);
                [at(0), at(1), at(2), b.get("radius").and_then(Authored::as_f64).unwrap_or(0.)]
            })
            .collect();
        let environment_library = environment.as_ref().and_then(|data| {
            for item in data.get("instances").and_then(Authored::as_array).into_iter().flatten() {
                let name = item.get("effect").and_then(Authored::as_str);
                let matrix = item.get("matrix").and_then(Authored::as_array);
                if let (Some(name), Some(matrix)) = (name, matrix.filter(|m| m.len() == 16)) {
                    environment_instances.push(EnvironmentInstance {
                        sky: false,
                        owner: None,
                        effect: format!("{}{name}", crate::effects::ENVIRONMENT),
                        matrix: std::array::from_fn(|i| matrix[i].as_f64().unwrap_or(0.)),
                        hardpoint: item.get("hardpoint").and_then(Authored::as_str).unwrap_or("").to_string(),
                        repeat: 0.,
                    });
                }
            }
            crate::effects::prefixed(data.get("effects"), crate::effects::ENVIRONMENT)
        });
        libraries.push(environment_library.as_ref());
        if let Some(data) = &environment {
            any.push(table(&format!("{map_path}/environment"), data.get("textures")));
        }
        let effects = vec![(
            "battle".into(),
            crate::effects::Effects::compile(&crate::effects::merge(libraries))?,
        )];
        let (buildings_bvh, terrain_bvh) = build_collision_bvhs(&content.collision)?;
        let texture_paths = collect_texture_paths(any);
        let prop_attributes = if self.family == crate::GameFamily::Swbf2 {
            content.battle.props.as_ref().and_then(|p| p.get("attributesFile"))
                .map(|file| {
                    let name = file.as_str().ok_or("invalid placed attribute filename")?;
                    textures.read(&format!("{map_path}/{name}"))
                }).transpose()?.unwrap_or_default()
        } else { Vec::new() };
        Ok(BattleContent {
            prop_attributes,
            family: self.family,
            static_inspection,
            mission_camera_shots: None,
            mission_bird_flock: None,
            mission_team_sides: None,
            fish,
            content,
            map: metadata,
            world,
            models,
            prop_meshes: None,
            sky_flyers,
            actors,
            skins,
            capes,
            textures,
            texture_paths,
            units,
            rider_clips,
            first_person,
            effects,
            mission_effects: None,
            award_effects: true,
            hero_vo: true,
            environment_instances,
            environment_basins,
            buildings_bvh,
            terrain_bvh,
            defs: Default::default(),
            craft_rigs: Vec::new(),
            energy: Vec::new(),
            attached_props: None,
            post_effects: None,
            mod_changes: bfe_content::mods_changes::ModChanges::read(&self.root),
            looks: Default::default(),
        })
    }
    /// Load display resources with the team, class and spawn policy resolved by the mission authority.
    pub fn load_scripted_mission(&self, map: &str, query: &str, mission: &str) -> Result<BattleContent, String> {
        let resolved = bfe_content::json::parse_bytes(mission.as_bytes()).map_err(|e| e.to_string())?;
        self.load_swbf2(map, query, Some(resolved))
    }

    fn load_swbf2(&self, map: &str, query: &str, mission: Option<bfe_content::Value>) -> Result<BattleContent, String> {
        if map.is_empty() || !map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err("invalid map name".into());
        }
        let mut textures = Library::new(
            &self.root,
            self.compressed,
            self.max_texture_size,
            self.texture_capabilities,
        )?;
        let files = self.files(GameFamily::Swbf2);
        let files = bfe_content::files::PinnedFiles::new(self.pinned.as_deref(), &files);
        let source = CheckedFiles {
            files: &files,
            library: &textures,
        };
        let local_fills: Option<Vec<bfe_content::asteroids::Fill>> = mission.as_ref()
            .and_then(|m| m.get("asteroidFills"))
            .map(|v| serde_json::from_value(authored_json(v)))
            .transpose().map_err(|e| format!("invalid mission asteroid fields: {e}"))?;
        let sides = if let Some(resolved) = &mission {
            MissionSides::Admitted(resolved.get("sides").and_then(Authored::as_array).unwrap_or(&[]))
        } else if let Some(reads) = &self.side_reads {
            MissionSides::Reads(reads)
        } else {
            MissionSides::Recorded
        };
        let mut battle = Battle::load_swbf2_with_sides(
            &BattleLoader::new(&source), map, query, local_fills.as_deref().unwrap_or(&self.asteroid_fills),
            sides,
        )?;
        if let Some(teams) = &self.vehicle_teams {
            bfe_content::vehicle_swbf2::attach(&mut battle, teams)?;
        }
        // A scripted mission with no requests must not fall back to a preview's defaults.
        let local_requests: Option<Vec<String>> = mission.as_ref().map(|m| {
            m.get("skinRequests").map_or_else(|| Ok(Vec::new()), |v| serde_json::from_value(authored_json(v)))
        }).transpose().map_err(|e| format!("invalid mission skin requests: {e}"))?;
        let skin_requests = local_requests.as_deref().or(self.skin_requests.as_deref());
        let mission_camera_shots = mission.as_ref().and_then(|m| m.get("cameraShots")).cloned();
        let mission_bird_flock = mission.as_ref().and_then(|m| m.get("birdFlock")).cloned();
        if let Some(mission) = mission {
            battle.policy = bfe_content::mission::spawn_policy(&battle.query, Some(&mission));
            if battle.policy.class_name != battle.unit {
                return Err("mission scene class differs from the authority".into());
            }
            // The pads' vehicles for the teams' factions, as the world's admission
            // gives them to its battle (the admitted mission names each team), so
            // the scene has the vehicle templates its hulls are drawn from.
            let factions = [1, 2].map(|team| {
                mission.get("teams").and_then(|t| t.get(&team.to_string())).and_then(|t| t.get("name"))
                    .and_then(bfe_content::Value::as_str).map(str::to_string)
            });
            let mut world = battle.world.as_object().cloned().ok_or("invalid mission world")?;
            world.set("mission".into(), mission);
            battle.world = bfe_content::Value::Object(world.into());
            bfe_content::vehicle_swbf2::attach(&mut battle, &bfe_content::vehicle_swbf2::TeamSetup { factions })?;
        }
        let content = Content::build(battle)?;
        let admission = &content
            .battle
            .swbf2
            .as_ref()
            .ok_or("2005 battle payload missing")?
            .map_admission;
        let map_path = format!("maps/{map}");
        let mission = admission.mission_name.as_deref().ok_or("missing effect mission id")?;
        let presentation = bfe_content::mod_rules::battle::Presentation::read(&source);
        let mut looks = crate::looks::Looks::read(&source, &content.battle, mission, skin_requests);
        if !looks.classes.is_empty() {
            let unbound = crate::animation2::unbound_looks(&content, &|path| textures.read(path), &looks)?;
            looks.step_aside(&unbound);
        }
        if !mission.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
            return Err("invalid effect mission id".into());
        }
        let directory = format!("{map_path}/effects/{mission}");
        let (mission_effects, library) = match crate::effects::swbf2::read(&textures, &directory) {
            Some((pack, library)) => (Some(pack), library),
            None => (None, crate::effects::swbf2::compile(&crate::effects::merge([
                content.battle.effects.get("effects"),
            ]))?),
        };
        let pack = mission_effects.as_ref().unwrap_or(&content.battle.effects);
        let environment_instances = crate::effects::swbf2::instances(pack);
        let effect_models = crate::effects::swbf2::models(&textures, &directory, pack).unwrap_or_else(|e| {
            eprintln!("Skipping mission effect meshes: {e}");
            Default::default()
        });
        let mut effect_textures = table(&directory, pack.get("textures"));
        effect_textures.retain(|name, path| match textures.load(path) {
            Ok(_) => true,
            Err(e) => {
                eprintln!("Skipping mission effect texture {name}: {e}");
                false
            }
        });
        let mut metadata = authored_json(&content.battle.world);
        scenery::active_foliage(&mut metadata, &admission.active_layers);
        if let Some(water) = metadata.get_mut("water") {
            crate::water::whole_numbers(water);
        }
        // A world whose water has no terrain grid beside it (Jabba's Palace's cistern, Kamino's
        // sea) has it in its own record, from an optional preparation step. It is drawn and heard
        // from here; the battle's world, which the simulation reads, stays as prepared.
        if metadata.get("water").is_none_or(Value::is_null) {
            if let Some(water) = crate::water::standalone(|path| textures.read(path), map) {
                metadata["water"] = water;
            }
        }
        // The map's haze from its optional drawing-only pack (haze/<map>/): drawn only, never
        // read by the battle or hashed by the fingerprint. Its textures join the texture table.
        // The sky's fog by height goes beside the map's lighting (its colour is the sky's FogColor).
        let mut haze_textures = BTreeMap::new();
        if metadata.get("atmosphere").is_none_or(Value::is_null) {
            let layers = content.battle.swbf2.as_ref().map_or(&[][..], |s| s.map_admission.active_layers.as_slice());
            if let Some(pack) = crate::haze::read(|path| textures.read(path), map, layers) {
                if let Some(haze) = pack.atmosphere {
                    metadata["atmosphere"] = haze;
                }
                if let (Some(height), Some(lighting)) = (pack.fog_height, metadata.get_mut("lighting").filter(|l| l.is_object())) {
                    lighting["fogHeight"] = serde_json::json!(height);
                }
                haze_textures = pack.textures;
            }
        }
        if let Some(path) = pack.get("spaceDust").and_then(|d| d.get("Texture")).and_then(Authored::as_str).and_then(|name| effect_textures.get(name)) {
            match textures.load(path) {
                Ok(image) => metadata["spaceDustImage"] = image.into(),
                Err(e) => eprintln!("Skipping mission space dust image: {e}"),
            }
        }
        if pack.get("beams").and_then(Authored::as_object).is_some_and(|beams| !beams.is_empty()) {
            match textures.load(&format!("{directory}/beam.png")) {
                Ok(image) => metadata["lightBeamImage"] = image.into(),
                Err(e) => eprintln!("Skipping mission beam image: {e}"),
            }
        }
        let map_table = table(&map_path, content.battle.world.get("textures"));
        // Preserve the shared fallback order, but a pack's own image always
        // wins. Different archives can use the same name for unrelated atlases.
        let mut any = Vec::new();
        let mut owners = BTreeMap::new();
        if let Some(side) = content.battle.sides.first() {
            owners.insert(side.name.as_str(), any.len());
            any.push(table(&side.dir, side.units_file.get("textures")));
        }
        any.push(table("common", content.battle.common.get("textures")));
        any.push(map_table.clone());
        for side in content.battle.sides.iter().skip(1) {
            owners.insert(side.name.as_str(), any.len());
            any.push(table(&side.dir, side.units_file.get("textures")));
        }
        let empty = BTreeMap::new();
        let side_table = |side: &str| owners.get(side).map_or(&empty, |&i| &any[i]);
        let resolve = |name: &str| {
            let key = name.to_lowercase();
            any.iter().find_map(|t| t.get(&key).cloned())
        };
        let world =
            crate::map::build_world_meshes(admission, &metadata, &mut textures, &map_table)?;

        let mut models = Vec::new();
        let mut prop_meshes = append_battle_packs_swbf2(
            &mut models,
            content.weapon_packs.iter().map(|(side, pack)| (pack, side_table(side))),
            content.props_models.as_ref().map(|pack| (pack, &map_table)),
            &resolve,
            &mut textures,
        )?;
        // Optional drawing-only props attached to placed objects (attached/<map>/):
        // never read by simulation or hashed by the fingerprint. A missing or damaged
        // pack is skipped with a log line so the battle still loads cleanly.
        let active_layers = content
            .battle
            .swbf2
            .as_ref()
            .map_or(&[][..], |s| s.map_admission.active_layers.as_slice());
        let live = content.battle.props.as_ref().and_then(|p| p.get("instances")).and_then(Authored::as_array).unwrap_or(&[]);
        let mut attached_props = None;
        match read_attached_pack(&textures, map, active_layers, live) {
            Ok(Some((pack, own))) => {
                let resolve_attached =
                    |name: &str| own.get(&name.to_lowercase()).cloned().or_else(|| resolve(name));
                // Its placements keep the pack's own models; a part's mesh is the map's
                // where the map has a model of that name (see placed_mesh), so only the
                // models the battle lacks are added.
                let (lacking, left) = models_lacking(&model_names(&models), &pack.models);
                if !left.is_empty() {
                    eprintln!("battle loading: the {map} attached props leave {} model(s) to the battle's own copy: {}", left.len(), left.join(" "));
                }
                let mut meshes = Vec::new();
                match append_pack_swbf2(&mut meshes, &lacking, "", &resolve_attached, &mut textures) {
                    Ok(()) => {
                        models.extend(meshes);
                        prop_meshes.end = models.len();
                        attached_props = Some(pack);
                    }
                    Err(e) => eprintln!("Skipping the {map} attached props: {e}"),
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("Skipping the {map} attached props: {e}"),
        }
        // Load the same craft rigs used to measure parked contact at admission.
        let mut craft_rigs = Vec::new();
        let mut hulls = std::collections::BTreeSet::new();
        for side in &content.battle.sides {
            let file = |name: &str| textures.read(&format!("sides/{}/{name}", side.name));
            if let (Ok(rigs), Ok(buf), Ok(index)) = (file("craftrigs.json"), file("craftrigs.bin"), file("craftrigs_index.bin")) {
                let rigs = bfe_content::json::parse_bytes(&rigs).map_err(|e| format!("sides/{}/craftrigs.json: {e}", side.name))?;
                let side_rigs = bfe_content::content::craft_rigs(&content.battle, &side.name, &rigs, &buf, &index)?;
                // Draw the entire rig. Keep the first copy of each hull and
                // its original part order for the skinned material batches.
                let mut pack = bfe_content::models::ModelMap::default();
                for rig in &side_rigs {
                    let name = bfe_content::content::CraftRig::hull_name(&rig.model);
                    if hulls.insert(name.clone()) {
                        pack.set(&name, std::rc::Rc::new(rig.parts.clone()));
                    }
                }
                append_scoped_pack(&mut models, (&pack, side_table(&side.name)), &resolve, &mut textures)?;
                craft_rigs.extend(side_rigs);
            }
        }
        // Piece exports omit images already supplied by their own side.
        append_piece_packs(&mut models, content.battle.sides.iter().map(|side| side.name.as_str()),
            &|side, name| side_table(side).get(&name.to_lowercase()).cloned().or_else(|| resolve(name)), &mut textures);

        append_pack_swbf2(&mut models, &effect_models, "effects/", &|name| {
            effect_textures.get(&name.to_lowercase()).cloned()
        }, &mut textures)?;
        let fish = mission_fish(&mut textures, &map_path, mission);
        let sky_flyers = scenery::sky(&mut textures, &map_path, mission, &mut models).unwrap_or_else(|e| {
            eprintln!("Skipping the {map} sky traffic: {e}");
            None
        });

        let (actors, skins) = load_actors_and_skins(&content, &looks, &resolve, &mut textures, false)?;

        let swbf2_battle = content
            .battle
            .swbf2
            .as_ref()
            .ok_or("2005 battle payload missing")?;
        let mut units: Vec<(String, bfe_presentation::unit_content::Input)> = content
            .actors
            .iter()
            .filter_map(|(name, actor)| {
                let matching_unit = content.battle.sides.iter().find_map(|side| {
                    let (sname, model) = name.split_once('/')?;
                    if side.name != sname {
                        return None;
                    }
                    side.units.as_object()?.entries().find_map(|(cls, def)| {
                        (def.get("model").and_then(Authored::as_str) == Some(model))
                            .then(|| (format!("{sname}/{cls}"), def))
                    })
                });
                let prefixes = match matching_unit {
                    Some((unit_key, def)) => {
                        let unit_banks = swbf2_battle
                            .unit_anim_banks
                            .iter()
                            .find(|(k, _)| *k == unit_key)
                            .map(|(_, list)| list.as_slice())
                            .unwrap_or(&[]);
                        crate::units::swbf2_slot_prefixes(Some(def), unit_banks)
                    }
                    None => crate::units::swbf2_slot_prefixes(None, &[]),
                };
                content
                    .body_clips
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, clips)| {
                        (
                            name.clone(),
                            crate::units::soldier_swbf2(actor, clips, None, &prefixes),
                        )
                    })
            })
            .collect();
        for (unit_key, clips) in &content.unit_clips {
            let Some((side_name, class_name)) = unit_key.split_once('/') else {
                continue;
            };
            let Some(side) = content.battle.sides.iter().find(|s| s.name == side_name) else {
                continue;
            };
            let Some(def) = side.units.get(class_name) else {
                continue;
            };
            let model = def.get("model").and_then(Authored::as_str).unwrap_or("");
            let actor_key = format!("{side_name}/{model}");
            let unit_banks = swbf2_battle
                .unit_anim_banks
                .iter()
                .find(|(k, _)| k == unit_key)
                .map(|(_, list)| list.as_slice())
                .unwrap_or(&[]);
            let prefixes = crate::units::swbf2_slot_prefixes(Some(def), unit_banks);
            if let Some((_, actor)) = content.actors.iter().find(|(n, _)| n == &actor_key) {
                units.push((
                    unit_key.clone(),
                    crate::units::soldier_swbf2(actor, clips, None, &prefixes),
                ));
            }
        }

        add_walkers(&content, &mut units);

        let effects = vec![("battle".into(), library)];

        let (buildings_bvh, terrain_bvh) = build_collision_bvhs(&content.collision)?;
        any.push(effect_textures);
        any.push(haze_textures);
        let texture_paths = collect_texture_paths(any);
        let mut mod_changes = bfe_content::mods_changes::ModChanges::read(&self.root);
        mod_changes.select_effects(&directory, &texture_paths, pack);
        // The optional energy step's file: a copy without it (or with a damaged one) draws no pulse.
        let energy = textures.read(&format!("energy/{map}.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .map(|json| energy_materials(&json)).unwrap_or_default();
        // A mod's post effects, when its settings were prepared (none for the game itself).
        let post_effects = textures.read("common/post-effects.json").ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|json| json["version"].as_f64() == Some(1.0));
        let prop_attributes = swbf2_battle.map_admission.props_attributes_buf.as_deref()
            .map(<[u8]>::to_vec).unwrap_or_default();
        Ok(BattleContent {
            prop_attributes,
            family: GameFamily::Swbf2,
            static_inspection: false,
            mission_camera_shots,
            mission_bird_flock,
            mission_team_sides: None,
            fish,
            content,
            map: metadata,
            world,
            models,
            prop_meshes: Some(prop_meshes),
            sky_flyers,
            actors,
            skins,
            capes: Vec::new(),
            textures,
            texture_paths,
            units,
            rider_clips: Vec::new(),
            first_person: None,
            effects,
            mission_effects,
            award_effects: presentation.award_effects,
            hero_vo: presentation.hero_vo,
            environment_instances,
            environment_basins: Vec::new(),
            buildings_bvh,
            terrain_bvh,
            defs: Default::default(),
            craft_rigs,
            energy,
            attached_props,
            post_effects,
            mod_changes,
            looks,
        })
    }
}

/// Resolve the visual award auras alongside the other local battle settings.
pub fn award_effects_from_json(mod_options: Option<&[u8]>, interface_scripts: Option<&[u8]>) -> bool {
    bfe_content::mod_rules::battle::Presentation::from_json(mod_options, interface_scripts).award_effects
}

/// Read a local player's choice from a library or an already resolved family root.
pub fn read_award_effects_enabled(root: &Path) -> bool {
    let files = DirFiles::from_resolved_root(crate::mod_play::swbf2_folder(root), GameFamily::Swbf2);
    bfe_content::mod_rules::battle::Presentation::read(&files).award_effects
}

type SkinOverrides = Vec<(String, Vec<Option<usize>>)>;

/// Both games pose a walker with its own mode clips and aim its blasters at the target.
fn add_walkers(content: &Content, units: &mut Vec<(String, bfe_presentation::unit_content::Input)>) {
    for (class, clips) in &content.walker_clips {
        let Some((side_name, class_name)) = class.split_once('/') else {
            continue;
        };
        let Some(side) = content.battle.sides.iter().find(|s| s.name == side_name) else {
            continue;
        };
        let Some(def) = side.units.get(class_name) else {
            continue;
        };
        let model = def.get("model").and_then(Authored::as_str).unwrap_or("");
        if let Some((_, actor)) = content
            .actors
            .iter()
            .find(|(name, _)| name == &format!("{side_name}/{model}"))
        {
            // Its guns turn as the world's do: each aimer's parent bone
            // (the blaster) by the class's aimer.
            let guns = bfe_content::derived::droideka_guns(actor, def.get("weapons"));
            let blasters = guns
                .iter()
                .filter_map(|gun| usize::try_from(actor.bones.get(gun.bone)?.parent as i32).ok())
                .collect();
            // Where each gun's rounds leave, in its blaster's frame: the
            // barrel tips found on its mesh, else its aimer's own place.
            let tips = guns
                .iter()
                .map(|gun| match &gun.tips {
                    Some(tips) => tips.iter().map(|t| [t.x, t.y, t.z]).collect(),
                    None => actor.bones.get(gun.bone).map(|b| vec![[b.local[12], b.local[13], b.local[14]]]).unwrap_or_default(),
                })
                .collect();
            let a = bfe_pose::rig::droideka_guns::aimer_of(def);
            units.push((
                class.clone(),
                crate::units::walker(
                    actor,
                    clips,
                    def.get("BallRadius")
                        .and_then(Authored::as_f64)
                        .unwrap_or(bfe_pose::rig::droideka::BALL_CENTER),
                    blasters,
                    [a.yaw_rate, a.pitch_rate, a.yaw[0], a.yaw[1], a.pitch[0], a.pitch[1]],
                    tips,
                ),
            ));
        }
    }
}

fn load_actors_and_skins(
    content: &Content,
    looks: &crate::looks::Looks,
    resolve: &impl Fn(&str) -> Option<String>,
    textures: &mut Library,
    warn_missing_skin: bool,
) -> Result<(Vec<ActorMesh>, SkinOverrides), String> {
    let side_tables: Vec<(String, BTreeMap<String, String>)> = content
        .battle
        .sides
        .iter()
        .map(|side| (side.name.clone(), table(&side.dir, side.units_file.get("textures"))))
        .collect();
    let side_resolve = |side: &str, name: &str| {
        side_tables
            .iter()
            .find(|(n, _)| n == side)
            .and_then(|(_, t)| t.get(&name.to_lowercase()).cloned())
            .or_else(|| resolve(name))
    };
    let mut actors = Vec::new();
    for (name, body) in &content.battle.bodies {
        let (side, model) = name.split_once('/').unwrap_or(("", name));
        actors.push(actor_mesh(
            name,
            &format!("sides/{side}/actors/{model}"),
            body,
            content.battle.family,
            &|t: &str| side_resolve(side, t),
            textures,
        )?);
    }
    // A mod's look bodies, their pictures that mod's own first (the game reads its look archives
    // before the armies).
    let look_resolve = |dir: &str, side: &str, name: &str| looks.texture(dir, name).cloned().or_else(|| side_resolve(side, name));
    for body in &looks.bodies {
        actors.push(actor_mesh(
            &body.key,
            &body.stem,
            &body.files,
            content.battle.family,
            &|t: &str| look_resolve(&body.dir, &body.side, t),
            textures,
        )?);
    }
    let mut skins = Vec::new();
    for side in &content.battle.sides {
        for (class, def) in side.units.as_object().into_iter().flat_map(|u| u.entries()) {
            let look = looks.class(&side.name, class);
            let def = look.map_or(def, |l| &l.def);
            let wanted = ["OverrideTexture", "OverrideTexture2"].map(|key| {
                def.get(key)
                    .and_then(Authored::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            if wanted.iter().all(Option::is_none) {
                continue;
            }
            let model = def.get("model").and_then(Authored::as_str).unwrap_or("");
            let key = look.and_then(|l| l.body.clone()).unwrap_or_else(|| format!("{}/{model}", side.name));
            let Some(mesh) = actors.iter().find(|a| a.name == key) else {
                continue;
            };
            let mut skin = mesh.textures.clone();
            for (slots, name) in mesh.override_slots.iter().zip(wanted) {
                let Some(name) = name else { continue };
                if slots.is_empty() {
                    continue;
                }
                let found = match look {
                    Some(look) => look_resolve(&look.dir, &side.name, name),
                    None => side_resolve(&side.name, name),
                };
                match found {
                    Some(path) => {
                        let texture = match textures.load(&path) {
                            Ok(texture) => texture,
                            Err(error) if look.is_some() => {
                                eprintln!("mod looks: {class} keeps its body's texture: {error}");
                                continue;
                            }
                            Err(error) => return Err(error),
                        };
                        for &slot in slots {
                            skin[slot] = Some(texture);
                        }
                    }
                    None if warn_missing_skin || look.is_some() => eprintln!(
                        "native unit admission: class {}/{class} skin {name} has no texture; it keeps its body's",
                        side.name
                    ),
                    None => {}
                }
            }
            if skin != mesh.textures {
                skins.push((format!("{}/{class}", side.name), skin));
            }
        }
    }
    Ok((actors, skins))
}
pub(crate) fn build_collision_bvhs(
    collision: &bfe_content::collision::MapCollision,
) -> Result<(BvhTree, Option<BvhTree>), String> {
    validate_triangles(&collision.positions, &collision.indices)?;
    validate_triangles(&collision.terrain_positions, &collision.terrain_indices)?;
    let buildings_bvh = bfe_content::bvh::build(
        bfe_content::bvh::Positions::F32(&collision.positions),
        &collision.indices,
    );
    let terrain_bvh = (!collision.terrain_indices.is_empty()).then(|| {
        bfe_content::bvh::build(
            bfe_content::bvh::Positions::F32(&collision.terrain_positions),
            &collision.terrain_indices,
        )
    });
    Ok((buildings_bvh, terrain_bvh))
}
fn collect_texture_paths(tables: Vec<BTreeMap<String, String>>) -> BTreeMap<String, String> {
    let mut texture_paths = BTreeMap::new();
    for table in tables {
        for (name, path) in table {
            texture_paths.entry(name).or_insert(path);
        }
    }
    texture_paths
}
pub(crate) fn material(
    record: Value,
    kind: MaterialKind,
    flags: u32,
    texture: Option<usize>,
    bump: Option<usize>,
) -> Material {
    Material {
        kind,
        extended: None,
        blend: if flags & 0x80 != 0 {
            Blend::Additive
        } else if flags & 4 != 0 && flags & 2 == 0 {
            Blend::Alpha
        } else {
            Blend::Opaque
        },
        cutout: flags & 2 != 0,
        double_sided: flags & 0x86 != 0,
        far: truth(&record["far"]),
        flags,
        texture,
        bump,
        detail: None,
        record,
    }
}
/// 2005 material builder: reads explicit `material.{blendMode, alphaCutout,
/// doubleSided, textureMode, sourceTexture}` authoritatively when present
/// (falling back to legacy flag promotion only when explicit blend/cutout
/// fields are absent) and promotes top-level fields binders inspect.
pub fn material_swbf2(
    mut record: Value,
    kind: MaterialKind,
    mut flags: u32,
    texture: Option<usize>,
    bump: Option<usize>,
) -> Material {
    let mut double_sided_legacy = record.get("doubleSided").is_some_and(truth);
    let mut explicit_blend: Option<Blend> = None;
    let mut explicit_cutout: Option<bool> = None;
    let mut explicit_double_sided: Option<bool> = None;
    if let Some(mat) = record.get("material").and_then(Value::as_object).cloned() {
        if let Some(v) = mat.get("doubleSided") {
            let ds = truth(v);
            explicit_double_sided = Some(ds);
            if ds {
                double_sided_legacy = true;
            }
        }
        if let Some(v) = mat.get("alphaCutout") {
            explicit_cutout = Some(match v {
                Value::Null => false,
                Value::Bool(b) => *b,
                Value::Number(n) => n.as_f64().is_some_and(|x| x.is_finite() && x > 0.0),
                _ => false,
            });
        }
        if let Some(b) = mat.get("blendMode").and_then(Value::as_str) {
            explicit_blend = match b.to_ascii_lowercase().as_str() {
                "opaque" => Some(Blend::Opaque),
                "alpha" => Some(Blend::Alpha),
                "additive" => Some(Blend::Additive),
                _ => None,
            };
        }
        if let Some(obj) = record.as_object_mut() {
            for key in [
                "scroll",
                "diffuse",
                "specular",
                "glow",
                "attachedLight",
                "missingTexture",
                "missingBump",
                "swbf2Flags",
                "doubleSided",
                "blendMode",
                "alphaCutout",
                "textureMode",
                "sourceTexture",
            ] {
                if !obj.contains_key(key) {
                    if let Some(val) = mat.get(key) {
                        obj.insert(key.into(), val.clone());
                    }
                }
            }
        }
    }
    if explicit_blend.is_none()
        && explicit_cutout.is_none()
        && double_sided_legacy
        && flags & (2 | 0x80) == 0
    {
        flags |= 4;
    }
    let cutout = explicit_cutout.unwrap_or(flags & 2 != 0);
    let blend = explicit_blend.unwrap_or(if flags & 0x80 != 0 {
        Blend::Additive
    } else if flags & 4 != 0 && !cutout {
        Blend::Alpha
    } else {
        Blend::Opaque
    });
    // When 2005 prepared data provides an explicit `material.doubleSided`
    // boolean, treat it as authoritative rather than OR-ing legacy flags.
    let double_sided = explicit_double_sided.unwrap_or(flags & 0x86 != 0);
    Material {
        kind,
        extended: None,
        blend,
        cutout,
        double_sided,
        far: truth(&record["far"]),
        flags,
        texture,
        bump,
        detail: None,
        record,
    }
}
impl Material {
    /// A held copy can refer to the same material as a placed model. Keep
    /// its normal admission rules if the optional reflection is unavailable.
    pub fn with_reflection(mut self, textures: &mut Library, resolve: &impl Fn(&str) -> Option<String>) -> Self {
        self.bind_reflection(textures, resolve);
        self
    }

    pub fn bind_reflection(&mut self, textures: &mut Library, resolve: &impl Fn(&str) -> Option<String>) {
        if self.extended.is_none() && self.record["material"]["environmentAtlas"].is_string() {
            self.extended = extended_surface(&self.record, self.flags).ok();
        }
        if let Some(surface) = &mut self.extended {
            surface.reflection.image = surface.reflection.atlas().and_then(|atlas| {
                let path = resolve(atlas)?;
                let (dir, file) = path.rsplit_once('/')?;
                if file != atlas { return None; }
                textures.reflection(dir, file)
            });
        }
    }

    pub fn environment(&self) -> Option<usize> {
        self.extended.as_ref()?.reflection.image
    }

    pub fn with_detail(mut self, detail: Option<usize>) -> Self {
        self.detail = detail;
        self
    }

    pub fn model_uv(&self) -> [f32; 3] {
        if let Some(surface) = &self.extended {
            return surface.model_uv.shader_values(self.detail.is_some());
        }
        // Body and view-model parts retain their authored material directly.
        if self.detail.is_none() && self.record["material"]["atlas"].is_null() {
            return [0.; 3];
        }
        use bfe_render::static_world::ModelUv;
        use serde::Deserialize;
        ModelUv::deserialize(&self.record["material"])
            .unwrap_or_default()
            .shader_values(self.detail.is_some())
    }

    fn resolve_extended(&mut self) -> Result<(), String> {
        let surface = extended_surface(&self.record, self.flags)?;
        self.apply_extended(surface);
        Ok(())
    }
    /// The resolved 2005 surface decides flags, blending, cutout and culling.
    pub(crate) fn apply_extended(&mut self, surface: ExtendedSurface) {
        self.flags = surface.flags;
        self.blend = match surface.blend_mode {
            ExtendedBlend::Opaque => Blend::Opaque,
            ExtendedBlend::Alpha => Blend::Alpha,
            ExtendedBlend::Additive => Blend::Additive,
        };
        self.cutout = surface.cutout;
        self.double_sided = surface.double_sided;
        self.extended = Some(surface);
    }
}

/// Resolve a 2005 surface from a material record as it was prepared.
/// Geometry counts in model packs use the content reader's f64 numbers.
/// Read only the material's original fields before interpreting any flag.
pub(crate) fn extended_surface(record: &Value, flags: u32) -> Result<ExtendedSurface, String> {
    let mut fields = serde_json::Map::new();
    fields.insert("flags".into(), flags.into());
    for key in ["material", "terrain", "glow", "bump", "scroll", "specular"] {
        if let Some(v) = record.get(key) { fields.insert(key.into(), v.clone()); }
    }
    let descriptor: ExtendedRecord = serde_json::from_value(Value::Object(fields)).map_err(|e| e.to_string())?;
    ExtendedSurface::resolve(&descriptor)
}

/// The 2005 world, prop and effect packs keep the field promotions of
/// [`material_swbf2`] and take their surface from the record as prepared.
pub(crate) fn material_swbf2_extended(
    record: Value,
    kind: MaterialKind,
    flags: u32,
    texture: Option<usize>,
    bump: Option<usize>,
) -> Result<Material, String> {
    let surface = extended_surface(&record, flags)?;
    let mut material = material_swbf2(record, kind, flags, texture, bump);
    material.apply_extended(surface);
    Ok(material)
}

pub(crate) fn truth(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false)) && value.as_f64() != Some(0.0)
}
/// A map's optional attached set pieces and their own texture table (name to path).
pub(crate) type AttachedPackLoad = (AttachedProps, BTreeMap<String, String>);

/// Whether `hung` is the drawing-only copy of a creature the battle itself plays (`placed`, whose
/// record has a grab): preparation writes both from one hardpoint, so their matrices are the same.
fn same_creature(placed: &Authored, hung: &Authored) -> bool {
    let model = |v: &Authored| v.get("model").and_then(Authored::as_str).map(str::to_ascii_lowercase);
    let matrix = |v: &Authored| v.get("matrix").and_then(Authored::as_array).map(|m| m.iter().map(Authored::as_f64).collect::<Vec<_>>());
    placed.get("animation").and_then(|a| a.get("attach")).is_some_and(Authored::truthy)
        && model(placed) == model(hung) && matrix(placed) == matrix(hung)
}

/// One map's optional drawing-only attached props pack (`attached/<map>/`), without the creatures
/// among the battle's `live` props:
/// normalized rig/instance JSON, decoded meshes, optional skinning attributes,
/// and its own texture table. None when absent or empty; an error when damaged,
/// which the loader logs and skips so the battle still loads.
pub(crate) fn read_attached_pack(
    textures: &Library,
    map: &str,
    active_layers: &[String],
    live: &[Authored],
) -> Result<Option<AttachedPackLoad>, String> {
    let dir = format!("attached/{map}");
    let file = |name: &str| textures.read(&format!("{dir}/{name}"));
    let Ok(json) = file("props.json") else {
        return Ok(None);
    };
    let source = format!("{dir}/props.json");
    let records = bfe_content::json::parse_bytes(&json).map_err(|e| format!("{source}: {e}"))?;
    let Some(raw_models) = records.get("models").and_then(Authored::as_object) else {
        return Ok(None);
    };
    let Some(raw_instances) = records.get("instances").and_then(Authored::as_array) else {
        return Ok(None);
    };
    if raw_models.is_empty() || raw_instances.is_empty() {
        return Ok(None);
    }
    let mut instances = Vec::new();
    for (idx, inst) in raw_instances.iter().enumerate() {
        let Some(obj) = inst.as_object() else {
            return Err(format!("{source}: instance[{idx}] is not an object"));
        };
        if let Some(layer) = obj.get("layer").and_then(Authored::as_str) {
            if !active_layers.iter().any(|a| a.eq_ignore_ascii_case(layer)) {
                continue;
            }
        }
        let Some(matrix) = obj.get("matrix").and_then(Authored::as_array) else {
            return Err(format!("{source}: instance[{idx}] missing matrix"));
        };
        if matrix.len() != 16 || matrix.iter().any(|v| !v.as_f64().is_some_and(f64::is_finite)) {
            return Err(format!("{source}: instance[{idx}] invalid matrix"));
        }
        if !live.iter().any(|placed| same_creature(placed, inst)) {
            instances.push(inst.clone());
        }
    }
    if instances.is_empty() {
        return Ok(None);
    }
    let buf = file("props.bin").map_err(|e| format!("{dir}/props.bin: {e}"))?;
    let index = file("props_index.bin").map_err(|e| format!("{dir}/props_index.bin: {e}"))?;
    let floats = bfe_content::bin_arrays::f32s(&buf).map_err(|e| format!("{source}: {e}"))?;
    let indices = bfe_content::bin_arrays::u32s(&index).map_err(|e| format!("{source}: {e}"))?;
    let pack = bfe_content::models::model_pack_swbf2(records.get("models"), &floats, &indices, &source)?;
    let attributes = match records.get("attributesFile").and_then(Authored::as_str) {
        Some(name) if !name.is_empty() => {
            if name.contains('/') || name.contains('\\') || name == ".." || name == "." {
                return Err(format!("{source}: invalid attributesFile '{name}'"));
            }
            file(name).map_err(|e| format!("{dir}/{name}: {e}"))?
        }
        _ => Vec::new(),
    };
    let raw_skels = records.get("skeletons").and_then(Authored::as_object);
    let mut rig_entries = Vec::with_capacity(raw_models.len());
    for (name, _) in raw_models.entries() {
        let skel = raw_skels
            .and_then(|s| {
                s.get(name).or_else(|| {
                    s.entries()
                        .find(|(k, _)| k.eq_ignore_ascii_case(name))
                        .map(|(_, v)| v)
                })
            })
            .cloned();
        let bones = match skel {
            Some(v) => {
                let arr = v
                    .as_array()
                    .ok_or_else(|| format!("{source}: skeletons.{name} is not an array"))?;
                bfe_content::derived::validate_bone_parents(arr.len(), |i| {
                    arr[i].get("parent").and_then(Authored::as_f64).unwrap_or(f64::NAN)
                })
                .map_err(|e| format!("{source}: skeletons.{name}: {e}"))?;
                v
            }
            None => {
                let identity: Vec<Authored> = [
                    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                ]
                .into_iter()
                .map(Authored::Number)
                .collect();
                let bone = Authored::Object(std::rc::Rc::new(
                    bfe_content::value::Object::from_written(vec![
                        (std::rc::Rc::from("name"), Authored::str(name)),
                        (std::rc::Rc::from("parent"), Authored::Number(-1.0)),
                        (std::rc::Rc::from("local"), Authored::Array(std::rc::Rc::new(identity))),
                    ]),
                ));
                Authored::Array(std::rc::Rc::new(vec![bone]))
            }
        };
        let rig = Authored::Object(std::rc::Rc::new(bfe_content::value::Object::from_written(vec![
            (std::rc::Rc::from("bones"), bones),
        ])));
        rig_entries.push((std::rc::Rc::from(name), rig));
    }
    let props = Authored::Object(std::rc::Rc::new(bfe_content::value::Object::from_written(vec![
        (
            std::rc::Rc::from("models"),
            Authored::Object(std::rc::Rc::new(bfe_content::value::Object::from_written(rig_entries))),
        ),
        (std::rc::Rc::from("instances"), Authored::Array(std::rc::Rc::new(instances))),
    ])));
    Ok(Some((
        AttachedProps { props, models: pack, attributes },
        table(&dir, records.get("textures")),
    )))
}

/// The names of the models `models` holds (a mesh is part `<model>/<part>`).
fn model_names(models: &[Mesh]) -> std::collections::BTreeSet<String> {
    models.iter().filter_map(|m| m.name.rsplit_once('/')).map(|(model, _)| model.to_string()).collect()
}

/// The models of an optional pack the battle does not have yet, and the names it has already.
/// A model is ONE set of parts: a pack adds what the battle lacks, and a model the battle has
/// (the map's own, a side's) stays that copy. A second set appended under the same name made
/// every reader that gathers a model's parts by name count each part twice.
fn models_lacking<'p>(
    had: &std::collections::BTreeSet<String>,
    pack: &'p bfe_content::models::ModelMap,
) -> (bfe_content::models::ModelMap, Vec<&'p str>) {
    let mut fresh = bfe_content::models::ModelMap::default();
    let mut left = Vec::new();
    for (name, parts) in pack.iter() {
        if had.contains(name) {
            left.push(name);
        } else {
            fresh.set(name, parts.clone());
        }
    }
    (fresh, left)
}

/// The pieces droids, droidekas and hulls come apart in (presentation only,
/// each side's in pieces/<side>/ with its own textures; none for a copy whose
/// pieces are not built yet, when nothing is thrown), appended to `models`.
/// A side's pack that cannot be read or drawn (damaged, cut short) is left
/// out with a line in the log: that side throws no pieces, the battle loads.
/// A piece the battle has already (a turret's pieces are the map's own models
/// in the Space battles) is drawn from the battle's copy; one that two sides'
/// packs both have is taken from the earlier side.
pub(crate) fn append_piece_packs<'a>(
    models: &mut Vec<Mesh>,
    sides: impl Iterator<Item = &'a str>,
    resolve: &impl Fn(&str, &str) -> Option<String>,
    textures: &mut Library,
) {
    let had = model_names(models);
    let mut seen = std::collections::BTreeSet::new();
    for side in sides {
        let (pack, own) = match read_piece_pack(textures, side) {
            Ok(Some(found)) => found,
            Ok(None) => continue,
            Err(e) => {
                eprintln!("Skipping the {side} pieces: {e}");
                continue;
            }
        };
        let (lacking, left) = models_lacking(&had, &pack);
        if !left.is_empty() {
            eprintln!("battle loading: the {side} pieces leave {} model(s) to the battle's own copy: {}", left.len(), left.join(" "));
        }
        let mut fresh = bfe_content::models::ModelMap::default();
        for (name, parts) in lacking.iter() {
            if !seen.contains(name) {
                fresh.set(name, parts.clone());
            }
        }
        let mut meshes = Vec::new();
        match append_scoped_pack(&mut meshes, (&fresh, &own), &|name| resolve(side, name), textures) {
            Ok(()) => {
                seen.extend(fresh.iter().map(|(name, _)| name.to_string()));
                models.extend(meshes);
            }
            Err(e) => eprintln!("Skipping the {side} pieces: {e}"),
        }
    }
}

/// A side's pieces: its models and its own texture table (name to path).
pub(crate) type PiecePack = (bfe_content::models::ModelMap, BTreeMap<String, String>);

/// One side's pieces pack (`pieces/<side>/`): its models and its own texture
/// table. None when the side has none (no `chunks.json`, or no models); an
/// error when the pack is there but damaged, which the loader logs and skips.
pub(crate) fn read_piece_pack(
    textures: &Library,
    side: &str,
) -> Result<Option<PiecePack>, String> {
    let dir = format!("pieces/{side}");
    let file = |name: &str| textures.read(&format!("{dir}/{name}"));
    let Ok(json) = file("chunks.json") else { return Ok(None) };
    let source = format!("{dir}/chunks.json");
    let records = bfe_content::json::parse_bytes(&json).map_err(|e| format!("{source}: {e}"))?;
    if records.get("models").and_then(Authored::as_object).is_none_or(|m| m.is_empty()) {
        return Ok(None);
    }
    let buf = file("chunks.bin").map_err(|e| format!("{dir}/chunks.bin: {e}"))?;
    let index = file("chunks_index.bin").map_err(|e| format!("{dir}/chunks_index.bin: {e}"))?;
    let floats = bfe_content::bin_arrays::f32s(&buf).map_err(|e| format!("{source}: {e}"))?;
    let indices = bfe_content::bin_arrays::u32s(&index).map_err(|e| format!("{source}: {e}"))?;
    let pack = bfe_content::models::model_pack_swbf2(records.get("models"), &floats, &indices, &source)?;
    Ok(Some((pack, table(&dir, records.get("textures")))))
}

/// Missing or damaged optional drawings never prevent a battle from loading.
fn mission_fish(textures: &mut Library, map: &str, name: &str) -> Vec<crate::placed::fish::Kind> {
    let Ok(bytes) = textures.read(&format!("{map}/fish/fish.json")) else { return Vec::new() };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else { return Vec::new() };
    data["missions"][name].as_array().into_iter().flatten().take(3).filter_map(|kind| {
        let size = kind["size"].as_f64().filter(|s| (0.000001..=20.).contains(s))?;
        let key = kind["texture"].as_str()?;
        let file = data["textures"][key].as_str()?;
        let texture = textures.load(&format!("{map}/fish/{file}")).ok()?;
        Some(crate::placed::fish::Kind { size, texture })
    }).collect()
}

pub(crate) fn table(directory: &str, value: Option<&Authored>) -> BTreeMap<String, String> {
    value
        .and_then(Authored::as_object)
        .map(|v| {
            v.entries()
                .filter_map(|(name, value)| {
                    value.as_str().map(|p| {
                        (
                            name.to_lowercase(),
                            format!("{}/{p}", directory.trim_start_matches('/')),
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}
pub(crate) fn image(
    library: &mut Library,
    table: &BTreeMap<String, String>,
    name: Option<&str>,
) -> Result<Option<usize>, String> {
    name.and_then(|n| table.get(&n.to_lowercase()))
        .map(|p| library.load(p))
        .transpose()
}
pub(crate) fn validate_triangles(positions: &[f32], indices: &[u32]) -> Result<(), String> {
    if !positions.len().is_multiple_of(3)
        || !indices.len().is_multiple_of(3)
        || indices.iter().any(|&i| i as usize >= positions.len() / 3)
    {
        return Err("collision triangle extent is invalid".into());
    }
    Ok(())
}
// The canonical Files trait intentionally accepts a URL-shaped path. Keep the
// native directory trust boundary outside it, including symlink resolution.
pub(crate) struct CheckedFiles<'a> {
    pub(crate) files: &'a dyn Files,
    pub(crate) library: &'a Library,
}
impl Files for CheckedFiles<'_> {
    fn read(&self, path: &str) -> Option<std::rc::Rc<[u8]>> {
        self.library.path(path).ok()?;
        self.files.read(path)
    }
}

fn part_texture(part: &Authored) -> &str {
    part.get("texture").and_then(Authored::as_str).unwrap_or("")
}

/// A 2005 segment's MNAM selects either class override (1 or 2) or neither (0).
/// Only an old army with no metadata can use the ranking heuristic. A broken or
/// missing modern sidecar leaves every material on its own original sheet.
fn read_skin_channels(stem: &str, count: usize, library: &Library) -> Option<Vec<u8>> {
    let path = library.path(&format!("{stem}.skin"));
    if let Ok(path) = path {
        match bfe_content::files::read_file(&path, u32::try_from(count).unwrap_or(u32::MAX)) {
            Ok(bytes) if bytes.len() == count && bytes.iter().all(|&n| n <= 2) => return Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && stem.starts_with("sides/")
                && !path.with_file_name("skin.version").exists() => {
                eprintln!("legacy actor {stem}: missing channel data, using original sheet ranking");
                return None;
            }
            _ => {}
        }
    }
    eprintln!("invalid or missing {stem}.skin: keeping the actor's original materials");
    Some(vec![0; count])
}

fn legacy_skin_channels(name: &str, family: GameFamily, parts: &[Authored]) -> Vec<u8> {
    if family == GameFamily::Swbf2 {
        // Older preparations discarded MNAM. These stock bodies have no override
        // materials despite the classes' texture properties. Match the original
        // sheet too so a replacement body can still supply its own skin.
        let fixed = match name {
            "all/all_inf_engineer" => "all_inf_engineer",
            "wok/wok_inf_wookiewarrior" => "wok_inf_wookiewarrior",
            "ewk/ewk_inf2" => "Ewok",
            _ => "",
        };
        if !fixed.is_empty() && parts.iter().all(|part| part_texture(part).eq_ignore_ascii_case(fixed)) {
            return vec![0; parts.len()];
        }
    }
    // 2004 and older 2005 bodies rank sheets by total vertex count, ties in first-use order.
    let mut names: Vec<(&str, f64)> = Vec::new();
    for part in parts {
        let texture = part_texture(part);
        let count = part.get("vertexCount").and_then(Authored::as_f64).unwrap_or(0.0);
        match names.iter_mut().find(|(n, _)| *n == texture) {
            Some((_, n)) => *n += count,
            None => names.push((texture, count)),
        }
    }
    names.sort_by(|a, b| b.1.total_cmp(&a.1));
    parts
        .iter()
        .map(|part| {
            let texture = part_texture(part);
            names.iter().take(2).position(|&(n, _)| n == texture).map_or(0, |i| i as u8 + 1)
        })
        .collect()
}

#[cfg(test)]
#[test]
fn skin_channels_never_rank_a_corrupt_or_missing_modern_sheet() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("bfe-skin-channels-{}", std::process::id()));
    let folder = dir.join("sides/test/actors");
    fs::create_dir_all(&folder).unwrap();
    let library = Library::new(&dir, false, 128, 0).unwrap();
    let read = || read_skin_channels("sides/test/actors/body", 3, &library);
    assert_eq!(read(), None);
    fs::write(folder.join("skin.version"), "1\n").unwrap();
    assert_eq!(read(), Some(vec![0; 3]));
    assert_eq!(read_skin_channels("skins/a/actors/body", 3, &library), Some(vec![0; 3]));
    for bytes in [&[1, 2][..], &[1, 2, 3], &[1, 2, 0, 1], &[0, 0, 0]] {
        fs::write(folder.join("body.skin"), bytes).unwrap();
        assert_eq!(read(), Some(vec![0; 3]));
    }
    fs::write(folder.join("body.skin"), [2, 0, 1]).unwrap();
    assert_eq!(read(), Some(vec![2, 0, 1]));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(test)]
#[test]
fn older_bodies_keep_fixed_materials_and_rank_the_other_sheets_by_total_use() {
    let parts = bfe_content::json::parse(r#"[
        {"texture":"all_inf_engineer","vertexCount":6},
        {"texture":"all_inf_engineer","vertexCount":9}
    ]"#).unwrap();
    let channels = |name, family| legacy_skin_channels(name, family, parts.as_array().unwrap());
    assert_eq!(channels("all/all_inf_engineer", GameFamily::Swbf2), [0, 0]);
    assert_eq!(channels("all/all_inf_engineer", GameFamily::Swbf1), [1, 1]);
    assert_eq!(channels("skins/pack/all_inf_engineer", GameFamily::Swbf2), [1, 1]);
    let parts = bfe_content::json::parse(r#"[
        {"texture":"face","vertexCount":8},
        {"texture":"coat","vertexCount":5},
        {"texture":"coat","vertexCount":5}
    ]"#).unwrap();
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        assert_eq!(legacy_skin_channels("all/all_inf_engineer", family, parts.as_array().unwrap()), [2, 1, 1]);
    }
}

/// Shared vertex streams for a body or a separately mounted actor, with up to
/// four draw influences and one simulation joint per vertex.
pub fn actor_mesh(
    name: &str,
    stem: &str,
    body: &bfe_content::battle::BodyFiles,
    family: GameFamily,
    resolve: &impl Fn(&str) -> Option<String>,
    library: &mut Library,
) -> Result<ActorMesh, String> {
    let vertex = crate::geometry::floats(&body.buf)?;
    let indices = crate::geometry::words(&body.index_buf)?;
    let parts = body
        .def
        .get("parts")
        .and_then(Authored::as_array)
        .ok_or("actor has no parts")?;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uv = Vec::new();
    let mut bones = Vec::new();
    let mut weights = Vec::new();
    let mut index = Vec::new();
    let mut groups = Vec::new();
    let mut material_names = Vec::new();
    let mut textures = Vec::new();
    let mut override_slots = [Vec::new(), Vec::new()];
    let channels = match family {
        GameFamily::Swbf2 => read_skin_channels(stem, parts.len(), library),
        GameFamily::Swbf1 => None,
    }
    .unwrap_or_else(|| legacy_skin_channels(name, family, parts));
    for (part, channel) in parts.iter().zip(channels) {
        let number = |key: &str| -> Result<usize, String> {
            let n = part
                .get(key)
                .and_then(Authored::as_f64)
                .ok_or_else(|| format!("actor has no {key}"))?;
            if n < 0.0 || n.fract() != 0.0 || n > usize::MAX as f64 {
                return Err(format!("invalid actor {key}"));
            }
            Ok(n as usize)
        };
        let first = number("vertexOffset")?;
        if first % 4 != 0 {
            return Err("actor vertex offset is misaligned".into());
        }
        let first = first / 4;
        let count = number("vertexCount")?;
        let end = first
            .checked_add(count.checked_mul(9).ok_or("actor vertex extent overflow")?)
            .ok_or("actor vertex extent overflow")?;
        let source = vertex
            .get(first..end)
            .ok_or("actor vertices exceed storage")?;
        for v in source.as_chunks::<9>().0 {
            positions.extend_from_slice(&v[..3]);
            normals.extend_from_slice(&v[3..6]);
            uv.extend_from_slice(&v[6..8]);
            if !v[8].is_finite() || v[8] < 0.0 || v[8] > u16::MAX as f32 {
                return Err("actor bone index exceeds its format".into());
            }
            bones.extend([v[8] as u16, 0, 0, 0]);
            weights.extend([1.0f32, 0.0, 0.0, 0.0]);
        }
        // Two parts can start with the same picture and accept different overrides.
        let texture = part_texture(part);
        let material = match material_names.iter().position(|&key| key == (texture, channel)) {
            Some(id) => id,
            None => {
                let slot = textures.len();
                if channel != 0 {
                    override_slots[usize::from(channel - 1)].push(slot);
                }
                material_names.push((texture, channel));
                textures.push(resolve(texture).map(|p| library.load(&p)).transpose()?);
                slot
            }
        };
        let at = number("indexOffset")?;
        if at % 4 != 0 {
            return Err("actor index offset is misaligned".into());
        }
        let at = at / 4;
        let count = number("indexCount")?;
        let end = at.checked_add(count).ok_or("actor index extent overflow")?;
        groups.push(Group {
            first: index.len(),
            count,
            material,
        });
        index.extend_from_slice(indices.get(at..end).ok_or("actor indices exceed storage")?);
    }
    let vertices = positions.len() / 3;
    let buffers = vec![
        positions.iter().flat_map(|f| f.to_le_bytes()).collect(),
        normals.iter().flat_map(|f| f.to_le_bytes()).collect(),
        uv.iter().flat_map(|f| f.to_le_bytes()).collect(),
        bones.iter().flat_map(|i| i.to_le_bytes()).collect(),
        weights.iter().flat_map(|f| f.to_le_bytes()).collect(),
    ];
    let attributes = [
        ("position", 3, Scalar::Float),
        ("normal", 3, Scalar::Float),
        ("uv", 2, Scalar::Float),
        ("skinIndex", 4, Scalar::U16),
        ("skinWeight", 4, Scalar::Float),
    ]
    .into_iter()
    .enumerate()
    .map(|(buffer, (name, size, scalar))| Attribute {
        name: name.into(),
        buffer,
        size,
        scalar,
        normalized: false,
        stride: size as usize * scalar.bytes(),
        offset: 0,
    })
    .collect();
    let mut geometry = Geometry {
        buffers,
        attributes,
        indices: index,
        vertices,
        groups,
    };
    if family == GameFamily::Swbf2 {
        actor_draw::read(&mut geometry, body, library, stem)?;
    }
    geometry.validate().map_err(|e| format!("actor {}: {e}", asset_label(stem)))?;
    Ok(ActorMesh {
        name: name.into(),
        geometry,
        textures,
        override_slots,
    })
}

pub fn authored_json(value: &Authored) -> Value {
    match value {
        Authored::Null => Value::Null,
        Authored::Bool(v) => Value::Bool(*v),
        Authored::Number(v) => serde_json::json!(v),
        Authored::String(v) => Value::String(v.to_string()),
        Authored::Array(v) => v.iter().map(authored_json).collect(),
        Authored::Object(v) => v
            .entries()
            .map(|(n, v)| (n.into(), authored_json(v)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
    }
}

// modelPack is shared by held weapons, FX, sky ships and environment models.
// A scoped pack keeps its own texture resolver; a same-named common bitmap
// must not replace an environment or sky texture during native admission.
pub fn append_pack(
    out: &mut Vec<Mesh>,
    pack: &bfe_content::models::ModelMap,
    prefix: &str,
    resolve: &impl Fn(&str) -> Option<String>,
    textures: &mut Library,
) -> Result<(), String> {
    for (name, parts) in pack.iter() {
        for (part, source) in parts.iter().enumerate() {
            let texture_name = source.field("texture").and_then(Authored::as_str);
            let texture = texture_name
                .and_then(resolve)
                .map(|p| textures.load(&p))
                .transpose()?;
            let flags = source
                .field("flags")
                .and_then(Authored::as_f64)
                .unwrap_or(1.0) as u32;
            let record = authored_json(&source.record);
            let geometry = Geometry {
                buffers: vec![source.data.iter().flat_map(|f| f.to_le_bytes()).collect()],
                attributes: [("position", 3, 0), ("normal", 3, 12), ("uv", 2, 24)]
                    .into_iter()
                    .map(|(name, size, offset)| Attribute {
                        name: name.into(),
                        buffer: 0,
                        size,
                        scalar: Scalar::Float,
                        normalized: false,
                        stride: 32,
                        offset,
                    })
                    .collect(),
                indices: source.index.clone(),
                vertices: source.data.len() / 8,
                groups: vec![Group {
                    first: 0,
                    count: source.index.len(),
                    material: 0,
                }],
            };
            geometry.validate()?;
            out.push(Mesh {
                name: format!("{prefix}{name}/{part}"),
                geometry,
                material: material(
                    record,
                    if flags & 1 != 0 {
                        MaterialKind::Dynamic
                    } else {
                        MaterialKind::Unlit
                    },
                    flags,
                    texture,
                    None,
                ),
            });
        }
    }
    Ok(())
}

/// 2005 variant of [`append_pack`]: resolves optional prop bump maps and builds
/// materials via [`material_swbf2`], leaving the 2004 [`append_pack`] untouched.
pub(crate) fn append_pack_swbf2(
    out: &mut Vec<Mesh>,
    pack: &bfe_content::models::ModelMap,
    prefix: &str,
    resolve: &impl Fn(&str) -> Option<String>,
    textures: &mut Library,
) -> Result<(), String> {
    for (name, parts) in pack.iter() {
        for (part, source) in parts.iter().enumerate() {
            let texture_name = source.field("texture").and_then(Authored::as_str);
            let texture = texture_name
                .and_then(resolve)
                .map(|p| textures.load(&p))
                .transpose()?;
            let bump_name = source
                .field("bump")
                .and_then(Authored::as_str)
                .or_else(|| {
                    source
                        .field("material")
                        .and_then(|m| m.get("bump"))
                        .and_then(Authored::as_str)
                });
            let detail = source.field("material")
                .and_then(|m| m.get("detail"))
                .and_then(Authored::as_str)
                .and_then(resolve)
                .map(|p| textures.load(&p))
                .transpose()?;
            let bump = bump_name
                .and_then(resolve)
                .map(|p| textures.load(&p))
                .transpose()?;
            let flags = source
                .field("flags")
                .and_then(Authored::as_f64)
                .unwrap_or(1.0) as u32;
            let record = authored_json(&source.record);
            let geometry = Geometry {
                buffers: vec![source.data.iter().flat_map(|f| f.to_le_bytes()).collect()],
                attributes: [("position", 3, 0), ("normal", 3, 12), ("uv", 2, 24)]
                    .into_iter()
                    .map(|(name, size, offset)| Attribute {
                        name: name.into(),
                        buffer: 0,
                        size,
                        scalar: Scalar::Float,
                        normalized: false,
                        stride: 32,
                        offset,
                    })
                    .collect(),
                indices: source.index.clone(),
                vertices: source.data.len() / 8,
                groups: vec![Group {
                    first: 0,
                    count: source.index.len(),
                    material: 0,
                }],
            };
            geometry.validate()
                .map_err(|e| format!("model {} part {part}: {e}", asset_label(name)))?;
            out.push(Mesh {
                name: format!("{prefix}{name}/{part}"),
                geometry,
                material: material_swbf2_extended(
                    record,
                    if flags & 1 != 0 {
                        MaterialKind::Dynamic
                    } else {
                        MaterialKind::Unlit
                    },
                    flags,
                    texture,
                    bump,
                )?.with_detail(detail).with_reflection(textures, resolve),
            });
        }
    }
    Ok(())
}

type ScopedPack<'a> = (&'a bfe_content::models::ModelMap, &'a BTreeMap<String, String>);

fn append_scoped_pack(
    out: &mut Vec<Mesh>,
    (pack, own): ScopedPack<'_>,
    fallback: &impl Fn(&str) -> Option<String>,
    textures: &mut Library,
) -> Result<(), String> {
    let resolve = |name: &str| own.get(&name.to_lowercase()).cloned().or_else(|| fallback(name));
    append_pack_swbf2(out, pack, "", &resolve, textures)
}

/// A 2005 battle's side weapon packs, then the map's own prop models, in that
/// order; returns where the map's prop models sit in `out`.
pub(crate) fn append_battle_packs_swbf2<'a>(
    out: &mut Vec<Mesh>,
    side_packs: impl Iterator<Item = ScopedPack<'a>>,
    props: Option<ScopedPack<'a>>,
    resolve: &impl Fn(&str) -> Option<String>,
    textures: &mut Library,
) -> Result<std::ops::Range<usize>, String> {
    for pack in side_packs {
        append_scoped_pack(out, pack, resolve, textures)?;
    }
    let first = out.len();
    if let Some(pack) = props {
        append_scoped_pack(out, pack, resolve, textures)?;
    }
    Ok(first..out.len())
}

/// The mesh of part `source` of placed model `model`. A placed object's
/// geometry comes from the map's prop models, so its material does too where
/// the map has that model (`props`): a side can carry a copy of the same model
/// whose parts name no texture, the texture being in the map's files only, and
/// that copy comes first in `models`. Otherwise the first mesh of that name.
pub fn placed_mesh<'a>(
    models: &'a [Mesh],
    props: Option<&std::ops::Range<usize>>,
    model: &str,
    source: usize,
) -> Option<&'a Mesh> {
    let name = format!("{model}/{source}");
    props
        .and_then(|range| models.get(range.clone()))
        .and_then(|own| own.iter().find(|m| m.name == name))
        .or_else(|| models.iter().find(|m| m.name == name))
}

/// The parts of model `model`, part 0 first, each the mesh [`placed_mesh`]
/// gives for its index: ONE set however many packs carry a model of that name.
/// A model built from them never counts a part twice, and every part index it
/// keeps names the mesh the renderer draws for that part.
pub fn model_parts<'a>(
    models: &'a [Mesh],
    props: Option<&std::ops::Range<usize>>,
    model: &str,
) -> Vec<&'a Mesh> {
    let mut parts = Vec::new();
    while let Some(mesh) = placed_mesh(models, props, model, parts.len()) {
        parts.push(mesh);
    }
    parts
}

/// One 2005 energy material: the game pulses its colour between `floor` / 255 and full, `speed`
/// setting the pace (both the material's own bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct EnergyMaterial {
    pub texture: String,
    pub flags: u32,
    pub floor: f64,
    pub speed: f64,
}

/// The rows of an `energy/<map>.json` (version 1) the game can use: a texture, its flags and two bytes.
pub fn energy_materials(json: &serde_json::Value) -> Vec<EnergyMaterial> {
    if json.get("version").and_then(serde_json::Value::as_u64) != Some(1) {
        return Vec::new();
    }
    let rows = json.get("materials").and_then(serde_json::Value::as_array).map(Vec::as_slice).unwrap_or_default();
    // A map's world names a few (the stock ones at most 4): a file with more
    // than any map has is not a map's, and none of it pulses.
    if rows.len() > MAX_ENERGY_MATERIALS {
        eprintln!("battle loading: {} energy materials, more than the {MAX_ENERGY_MATERIALS} a map may have; none pulse", rows.len());
        return Vec::new();
    }
    rows.iter().filter_map(|row| {
        let byte = |key: &str| row.get(key).and_then(serde_json::Value::as_u64).filter(|v| *v <= 255).map(|v| v as f64);
        Some(EnergyMaterial {
            texture: row.get("texture")?.as_str()?.to_ascii_lowercase(),
            flags: u32::try_from(row.get("flags")?.as_u64()?).ok()?,
            floor: byte("floor")?,
            speed: byte("speed")?,
        })
    }).collect()
}

/// The most energy materials a map's file may name.
pub const MAX_ENERGY_MATERIALS: usize = 4096;

/// The 2005 energy pulse: the colour's scale at `seconds` for a material's `floor` and `speed`
/// bytes, between floor / 255 and 1: w + (floor / 255)(1 - w), w = 0.5 + 0.5 sin(speed x 2 pi x 10 / 255 x seconds).
pub fn energy_pulse(floor: f64, speed: f64, seconds: f64) -> f64 {
    let w = 0.5 + 0.5 * v8math::sin(speed * std::f64::consts::TAU * 10. / 255. * seconds);
    w + floor / 255. * (1. - w)
}

#[cfg(test)]
mod placed_mesh_tests {
    use super::*;

    #[test]
    fn only_drawable_fish_of_the_selected_mission_load() {
        let root = std::env::temp_dir().join(format!("bfe-fish-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let dir = root.join("pond/fish");
        std::fs::create_dir_all(&dir).unwrap();
        let mut encoder = png::Encoder::new(std::fs::File::create(dir.join("0.png")).unwrap(), 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&[7, 8, 9, 255]).unwrap();
        std::fs::write(dir.join("fish.json"), r#"{"textures":{"good":"0.png","gone":"1.png"},
            "missions":{"a":[{"size":-1,"texture":"good"},{"size":1,"texture":"gone"},{"size":0.5,"texture":"good"}]}}"#).unwrap();
        let mut library = Library::new(&root, false, 4096, 0).unwrap();
        assert!(mission_fish(&mut library, "pond", "b").is_empty());
        let kinds = mission_fish(&mut library, "pond", "a");
        assert_eq!(kinds.len(), 1);
        assert_eq!(kinds[0].size, 0.5);
        std::fs::write(dir.join("fish.json"), "{").unwrap();
        assert!(mission_fish(&mut library, "pond", "a").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mission_asteroid_counts_survive_the_authority_display_journal() {
        use bfe_content::asteroids::Fill;
        let fill = Fill {
            source: "field".into(), class: "rock".into(), count: 25,
            offset: Some(12.5), min: [-1., 0., -1.], max: [1., 2., 1.],
        };
        let bytes = serde_json::to_vec(&serde_json::json!({"asteroidFills": [&fill]})).unwrap();
        let journal = bfe_content::json::parse_bytes(&bytes).unwrap();
        let mut data = authored_json(journal.get("asteroidFills").unwrap());
        assert_eq!(serde_json::from_value::<Vec<Fill>>(data.clone()).unwrap(), [fill]);
        for bad in [serde_json::json!(-1), serde_json::json!(2.5), serde_json::json!(513),
                    serde_json::json!("25"), serde_json::Value::Null] {
            data[0]["count"] = bad;
            assert!(serde_json::from_value::<Vec<Fill>>(data.clone()).is_err());
        }
    }

    fn pack(texture: &str) -> bfe_content::models::ModelMap {
        let records = bfe_content::json::parse(&format!(
            r#"{{"post_gun":[{{"texture":"{texture}","material":{{"flags":1}},"flags":1,
                "vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}}]}}"#
        ))
        .unwrap();
        let floats = [0f32, 0., 0., 0., 1., 0., 0., 0., 2., 0., 0., 0., 1., 0., 1., 0., 0., 0., 3., 0., 1., 0., 0., 1.];
        bfe_content::models::model_pack_swbf2(Some(&records), &floats, &[0, 1, 2], "test").unwrap()
    }

    // A side copy of a placed model that names no texture comes before the
    // A damaged pieces pack is an error for its side (the loader logs it and
    // goes on); a side with none, or with an empty list, has nothing to read.
    #[test]
    fn a_damaged_pieces_pack_is_an_error_for_its_side_only() {
        let dir = std::env::temp_dir().join(format!("bfe-pieces-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        for side in ["cut", "torn", "empty"] {
            std::fs::create_dir_all(dir.join("pieces").join(side)).unwrap();
        }
        // Models listed, buffers missing; a record that is not JSON; no models at all.
        std::fs::write(dir.join("pieces/cut/chunks.json"), r#"{"models":{"piece":[]}}"#).unwrap();
        std::fs::write(dir.join("pieces/torn/chunks.json"), "{\"models\":").unwrap();
        std::fs::write(dir.join("pieces/empty/chunks.json"), r#"{"models":{},"textures":{}}"#).unwrap();
        let library = Library::new(&dir, true, 4096, 0).unwrap();
        assert!(read_piece_pack(&library, "cut").is_err());
        assert!(read_piece_pack(&library, "torn").is_err());
        assert!(matches!(read_piece_pack(&library, "empty"), Ok(None)));
        assert!(matches!(read_piece_pack(&library, "absent"), Ok(None)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_attached_pack_is_an_error_for_its_map_only() {
        let dir = std::env::temp_dir().join(format!("bfe-attached-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        for map in ["cut", "torn", "empty", "badmat", "valid"] {
            std::fs::create_dir_all(dir.join("attached").join(map)).unwrap();
        }
        let id = "[1,0,0,0,0,1,0,0,0,0,1,0,1,2,3,1]";
        std::fs::write(
            dir.join("attached/cut/props.json"),
            format!(r#"{{"models":{{"jabba":[]}},"instances":[{{"model":"jabba","matrix":{id}}}]}}"#),
        )
        .unwrap();
        std::fs::write(dir.join("attached/torn/props.json"), "{\"models\":").unwrap();
        std::fs::write(dir.join("attached/empty/props.json"), r#"{"models":{},"instances":[],"textures":{}}"#).unwrap();
        std::fs::write(
            dir.join("attached/badmat/props.json"),
            r#"{"models":{"jabba":[]},"instances":[{"model":"jabba","matrix":[1,2]}]}"#,
        )
        .unwrap();
        let verts: [f32; 24] = [0., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 1., 0., 0., 1., 0., 0., 1., 0., 0., 1.];
        let vbytes: Vec<u8> = verts.iter().flat_map(|v| v.to_le_bytes()).collect();
        let ibytes: Vec<u8> = [0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
        std::fs::write(dir.join("attached/valid/props.bin"), &vbytes).unwrap();
        std::fs::write(dir.join("attached/valid/props_index.bin"), &ibytes).unwrap();
        std::fs::write(
            dir.join("attached/valid/props.json"),
            format!(
                r#"{{"models":{{"jabba":[{{"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"flags":1,"texture":"skin"}}]}},"skeletons":{{"jabba":[{{"name":"root","parent":-1,"local":{id}}}]}},"textures":{{"skin":"textures/skin.png"}},"instances":[{{"base":"animatedprop","model":"jabba","matrix":{id}}},{{"base":"prop","model":"jabba","layer":"ctf","matrix":{id}}}]}}"#
            ),
        )
        .unwrap();
        let library = Library::new(&dir, true, 4096, 0).unwrap();
        assert!(read_attached_pack(&library, "cut", &[], &[]).is_err());
        assert!(read_attached_pack(&library, "torn", &[], &[]).is_err());
        assert!(read_attached_pack(&library, "badmat", &[], &[]).is_err());
        assert!(matches!(read_attached_pack(&library, "empty", &[], &[]), Ok(None)));
        assert!(matches!(read_attached_pack(&library, "absent", &[], &[]), Ok(None)));
        let (pack, own) = read_attached_pack(&library, "valid", &[], &[]).unwrap().unwrap();
        assert_eq!(pack.props.get("instances").and_then(Authored::as_array).map(<[Authored]>::len), Some(1));
        assert_eq!(own.get("skin").map(String::as_str), Some("attached/valid/textures/skin.png"));
        let (pack_ctf, _) = read_attached_pack(&library, "valid", &["ctf".into()], &[]).unwrap().unwrap();
        assert_eq!(pack_ctf.props.get("instances").and_then(Authored::as_array).map(<[Authored]>::len), Some(2));
        // A creature the battle plays is not drawn a second time; the same model without a grab still is.
        let placed = |animation: &str| bfe_content::json::parse(&format!(
            r#"[{{"base":"animatedprop","model":"Jabba","matrix":{id},"animation":{animation}}}]"#)).unwrap();
        let live = placed(r#"{"attach":[{"clip":"held"}]}"#);
        assert!(matches!(read_attached_pack(&library, "valid", &[], live.as_array().unwrap()), Ok(None)));
        let idle = placed("{}");
        assert!(matches!(read_attached_pack(&library, "valid", &[], idle.as_array().unwrap()), Ok(Some(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // map's own copy: the placed part takes the map's, with its texture.
    #[test]
    fn a_placed_part_takes_the_maps_own_model_before_a_side_copy() {
        let dir = std::env::temp_dir().join(format!("bfe-placed-mesh-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(dir.join("maps/yard/textures")).unwrap();
        let mut encoded = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut encoded, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header().unwrap().write_image_data(&[200, 150, 90, 255]).unwrap();
        }
        std::fs::write(dir.join("maps/yard/textures/yard_paint.png"), encoded).unwrap();
        let mut library = Library::new(&dir, true, 4096, 0).unwrap();
        let resolve = |name: &str| name.eq_ignore_ascii_case("Yard_Paint").then(|| "maps/yard/textures/yard_paint.png".to_string());
        let mut models = Vec::new();
        let side = pack("");
        let map = pack("Yard_Paint");
        let empty = BTreeMap::new();
        let props = append_battle_packs_swbf2(&mut models, [(&side, &empty)].into_iter(), Some((&map, &empty)), &resolve, &mut library).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(props, 1..2);
        assert_eq!(models[0].material.texture, None, "the side copy names no texture");
        let texture = models[1].material.texture;
        assert!(texture.is_some());
        assert_eq!(placed_mesh(&models, Some(&props), "post_gun", 0).unwrap().material.texture, texture);
        // Without the map's range (the 2004 game) the first mesh of the name stays.
        assert_eq!(placed_mesh(&models, None, "post_gun", 0).unwrap().material.texture, None);
        assert!(placed_mesh(&models, Some(&props), "post_gun", 1).is_none());
        // The model's parts are one set, the map's, though the side has a copy too.
        let parts = model_parts(&models, Some(&props), "post_gun");
        assert_eq!(parts.len(), 1);
        assert!(std::ptr::eq(parts[0], &models[1]));
    }

    const PART: &str = r#"{"material":{"flags":1},"flags":1,"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}"#;
    const TRIANGLE: [f32; 24] = [0., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 1., 0., 0., 1., 0., 0., 1., 0., 0., 1.];

    #[test]
    fn model_uv_battle_packs_prefer_local_images_for_each_slot_and_keep_shared_fallbacks() {
        let dir = std::env::temp_dir().join(format!("bfe-uv-{}-{:?}", std::process::id(), std::thread::current().id()));
        let make = |owner: &str, red| {
            let mut paths = BTreeMap::new();
            std::fs::create_dir_all(dir.join(owner)).unwrap();
            for name in ["animated1", "overlay", "normal"] {
                let path = format!("{owner}/{name}.png");
                let mut encoder = png::Encoder::new(std::fs::File::create(dir.join(&path)).unwrap(), 1, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder.set_depth(png::BitDepth::Eight);
                encoder.write_header().unwrap().write_image_data(&[red, 0, 0, 255]).unwrap();
                paths.insert(name.to_owned(), path);
            }
            paths
        };
        let side = make("side", 32);
        let mut map = make("map", 64);
        map.remove("normal");
        let records = bfe_content::json::parse(r#"{"panel":[{"flags":1,"texture":"ANIMATED1","bump":"normal",
            "material":{"detail":"Overlay","atlas":[16,10]},"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}]}"#).unwrap();
        let pack = bfe_content::models::model_pack_swbf2(Some(&records), &TRIANGLE, &[0, 1, 2], "pack").unwrap();
        let mut library = Library::new(&dir, true, 4096, 0).unwrap();
        let mut models = Vec::new();
        let fallback = |name: &str| side.get(&name.to_lowercase()).cloned();
        let props = append_battle_packs_swbf2(&mut models, [(&pack, &side)].into_iter(),
            Some((&pack, &map)), &fallback, &mut library).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(props, 1..2);
        for (mesh, owner) in models.iter().zip(["side", "map"]) {
            let mat = &mesh.material;
            assert_eq!(library.images[mat.texture.unwrap()].path, format!("{owner}/animated1.png"));
            assert_eq!(library.images[mat.detail.unwrap()].path, format!("{owner}/overlay.png"));
            assert_eq!(library.images[mat.bump.unwrap()].path, "side/normal.png");
            assert_eq!(mat.model_uv(), [1., 4., 10.]);
        }
    }

    // Space Yavin and Space Tatooine were refused ("missing placed model resource") once the
    // turrets' optional pieces pack was built: the map and the pack both export a turret chunk
    // of two parts, the pack's set was appended beside the map's, and the chunk's draw model,
    // gathering its parts by name, held four and asked the renderer for a third.
    #[test]
    fn a_pieces_pack_adds_only_the_models_the_battle_lacks() {
        let dir = std::env::temp_dir().join(format!("bfe-pieces-once-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vbytes: Vec<u8> = TRIANGLE.iter().flat_map(|v| v.to_le_bytes()).collect();
        let ibytes: Vec<u8> = [0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()).collect();
        for side in ["tur", "imp"] {
            let pack = dir.join("pieces").join(side);
            std::fs::create_dir_all(&pack).unwrap();
            std::fs::write(pack.join("chunks.bin"), &vbytes).unwrap();
            std::fs::write(pack.join("chunks_index.bin"), &ibytes).unwrap();
            std::fs::write(
                pack.join("chunks.json"),
                format!(r#"{{"models":{{"turret_chunk":[{PART},{PART}],"{side}_chunk":[{PART}],"shared_chunk":[{PART}]}},"textures":{{}}}}"#),
            )
            .unwrap();
        }
        let mut library = Library::new(&dir, true, 4096, 0).unwrap();
        let records = bfe_content::json::parse(&format!(r#"{{"turret_chunk":[{PART},{PART}]}}"#)).unwrap();
        let map = bfe_content::models::model_pack_swbf2(Some(&records), &TRIANGLE, &[0, 1, 2], "map").unwrap();
        let mut models = Vec::new();
        let none = |_: &str| None;
        let props = append_battle_packs_swbf2(&mut models, std::iter::empty(), Some((&map, &BTreeMap::new())), &none, &mut library).unwrap();
        append_piece_packs(&mut models, ["tur", "imp"].into_iter(), &|_, _| None, &mut library);
        let _ = std::fs::remove_dir_all(&dir);
        let mut names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        // The map's chunk once, each side's own piece, the piece both sides have once.
        assert_eq!(names, ["imp_chunk/0", "shared_chunk/0", "tur_chunk/0", "turret_chunk/0", "turret_chunk/1"]);
        let parts = model_parts(&models, Some(&props), "turret_chunk");
        assert_eq!(parts.len(), 2);
        assert!(std::ptr::eq(parts[0], &models[0]) && std::ptr::eq(parts[1], &models[1]));
    }

    // However many packs carry a model of one name, its parts are one set: each the mesh the
    // renderer finds for that part's index.
    #[test]
    fn a_models_parts_are_one_set_whatever_carries_its_name() {
        let dir = std::env::temp_dir().join(format!("bfe-parts-once-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut library = Library::new(&dir, true, 4096, 0).unwrap();
        let records = bfe_content::json::parse(&format!(r#"{{"chunk":[{PART},{PART}]}}"#)).unwrap();
        let pack = bfe_content::models::model_pack_swbf2(Some(&records), &TRIANGLE, &[0, 1, 2], "pack").unwrap();
        let none = |_: &str| None;
        let mut models = Vec::new();
        let empty = BTreeMap::new();
        let props = append_battle_packs_swbf2(&mut models, [(&pack, &empty)].into_iter(), Some((&pack, &empty)), &none, &mut library).unwrap();
        append_pack_swbf2(&mut models, &pack, "", &none, &mut library).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(models.len(), 6);
        for range in [Some(&props), None] {
            let parts = model_parts(&models, range, "chunk");
            assert_eq!(parts.len(), 2);
            for (i, part) in parts.iter().enumerate() {
                assert!(std::ptr::eq(*part, placed_mesh(&models, range, "chunk", i).unwrap()));
            }
        }
        assert!(model_parts(&models, Some(&props), "absent").is_empty());
    }
}

/// A 2005 model part retains its original nested descriptor even when its
/// geometry came through the shared held, prop, or first-person model pack.
pub fn append_pack_for_family(
    family: crate::GameFamily, out: &mut Vec<Mesh>, pack: &bfe_content::models::ModelMap,
    prefix: &str, resolve: &impl Fn(&str) -> Option<String>, textures: &mut Library,
) -> Result<(), String> {
    if family == crate::GameFamily::Swbf2 {
        append_pack_swbf2(out, pack, prefix, resolve, textures)
    } else {
        append_pack(out, pack, prefix, resolve, textures)
    }
}

// The far view keeps authored geometry and baked colour but replaces the
// near layer maps; retaining them would overwrite the low-resolution sampler.
pub(crate) fn far_terrain(near: &Mesh, name: &str, scale: &Value, texture: Option<usize>) -> Mesh {
    let mut record = near.material.record.clone();
    record["far"] = Value::Bool(true);
    record["texture"] = Value::String(name.into());
    record["lowResScale"] = scale.clone();
    if let Some(fields) = record.as_object_mut() {
        for key in ["layers", "detail", "weights"] {
            fields.remove(key);
        }
    }
    let mut material = material(record, MaterialKind::Terrain, near.material.flags, texture, None);
    material.extended = near.material.extended.clone();
    Mesh { name: "far-terrain".into(), geometry: near.geometry.clone(), material }
}

#[cfg(test)]
mod far_terrain_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn far_ground_keeps_the_height_field_and_uses_its_own_map() {
        let record = json!({
            "terrain": true,
            "texture": "near",
            "layers": ["grass", "soil"],
            "detail": "grain",
            "weights": "weights.bin",
            "vertexCount": 3,
            "stride": 3,
            "attributes": ["position"],
            "vertexOffset": 0,
            "indexOffset": 0,
            "indexCount": 3
        });
        let vertices: Vec<u8> = [0f32, 0., 0., 4., 1., 0., 0., 2., 4.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let indices: Vec<u8> = [0u32, 1, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let near = Mesh {
            name: "ground".into(),
            geometry: Geometry::world(&record, &vertices, &indices).unwrap(),
            material: material(record, MaterialKind::Terrain, 1, Some(3), None),
        };
        let far = far_terrain(&near, "overview", &json!(2), Some(7));
        assert!(far.material.far);
        assert_eq!(far.material.kind, MaterialKind::Terrain);
        assert_eq!(far.material.texture, Some(7));
        assert_eq!(far.material.record["lowResScale"], 2);
        assert!(far.material.record.get("layers").is_none());
        assert!(far.material.record.get("detail").is_none());
        assert_eq!(far.geometry.buffers, near.geometry.buffers);
        assert_eq!(far.geometry.indices, near.geometry.indices);
        assert!(!near.material.far);
    }
}

#[cfg(test)]
mod energy_tests {
    use super::*;

    #[test]
    fn energy_rows_read_whole_and_the_pulse_stays_between_the_floor_and_full() {
        let json = serde_json::json!({"version": 1, "materials": [
            {"texture": "DEA1_Bldg_Over_Bridge_Comp", "flags": 33554448, "floor": 64, "speed": 25},
            {"texture": "bad", "flags": 1, "floor": 300, "speed": 1},
            {"flags": 1, "floor": 1, "speed": 1}]});
        let rows = energy_materials(&json);
        assert_eq!(rows, vec![EnergyMaterial { texture: "dea1_bldg_over_bridge_comp".into(), flags: 33554448, floor: 64., speed: 25. }]);
        assert!(energy_materials(&serde_json::json!({"version": 2, "materials": []})).is_empty());
        // Speed 25 is about one pulse a second (25 x 10 / 255 Hz); never below 64 / 255, never above 1.
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for tick in 0..600 {
            let b = energy_pulse(64., 25., f64::from(tick) / 60.);
            low = low.min(b);
            high = high.max(b);
        }
        assert!((low - 64. / 255.).abs() < 1e-3 && (high - 1.).abs() < 1e-3, "{low} {high}");
        // Floor 255: no pulse at all.
        assert_eq!(energy_pulse(255., 25., 0.3), 1.);
        // Speed 0: the brightness the sine's zero gives, for good.
        assert!((energy_pulse(0., 0., 7.) - 0.5).abs() < 1e-12);
    }

    // A file naming more materials than any map has is refused whole, not
    // read row by row.
    #[test]
    fn an_energy_file_past_the_limit_is_refused_whole() {
        let row = serde_json::json!({"texture": "t", "flags": 33554448, "floor": 64, "speed": 25});
        let file = |count: usize| serde_json::json!({"version": 1, "materials": vec![row.clone(); count]});
        assert_eq!(energy_materials(&file(MAX_ENERGY_MATERIALS)).len(), MAX_ENERGY_MATERIALS);
        assert!(energy_materials(&file(MAX_ENERGY_MATERIALS + 1)).is_empty());
    }

    #[test]
    fn award_effects_reads_mod_options_over_interface_defaults() {
        assert!(award_effects_from_json(None, None));
        let iface_off = br#"{"version":1,"defaults":{"awardEffects":false,"awardWeapons":true}}"#;
        assert!(!award_effects_from_json(None, Some(iface_off)));
        let mod_on = br#"{"mods":{"pack-a":{"enabled":true,"choices":{"award-effects":"on"}}}}"#;
        assert!(award_effects_from_json(Some(mod_on), Some(iface_off)));
        let mod_off = br#"{"mods":{"pack-a":{"enabled":true,"choices":{"award-effects":"off"}}}}"#;
        assert!(!award_effects_from_json(Some(mod_off), None));
        let flat_off = br#"{"choices":{"award-effects":"off"},"flagFiles":[]}"#;
        assert!(!award_effects_from_json(Some(flat_off), None));
        let disabled_ignored = br#"{"mods":{"pack-a":{"enabled":false,"choices":{"award-effects":"off"}}}}"#;
        assert!(award_effects_from_json(Some(disabled_ignored), None));
        let mixed_enabled = br#"{"mods":{"pack-a":{"enabled":true,"choices":{"award-effects":"on"}},"pack-b":{"enabled":false,"choices":{"award-effects":"off"}}}}"#;
        assert!(award_effects_from_json(Some(mixed_enabled), Some(iface_off)));
        let enabled_list = br#"{"enabled":["pack-b"],"mods":{"pack-a":{"choices":{"award-effects":"off"}},"pack-b":{"choices":{"award-effects":"on"}}}}"#;
        assert!(award_effects_from_json(Some(enabled_list), Some(iface_off)));
        // Two mods set it: the one that loads last wins, whatever the alphabet says.
        let b_last = br#"{"order":["pack-a","pack-b"],"mods":{"pack-a":{"choices":{"award-effects":"off"}},"pack-b":{"choices":{"award-effects":"on"}}}}"#;
        assert!(award_effects_from_json(Some(b_last), None));
        let a_last = br#"{"order":["pack-b","pack-a"],"mods":{"pack-a":{"choices":{"award-effects":"off"}},"pack-b":{"choices":{"award-effects":"on"}}}}"#;
        assert!(!award_effects_from_json(Some(a_last), None));
    }
}
