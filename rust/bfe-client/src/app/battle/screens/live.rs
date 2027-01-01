//! Presentation resources acquired once from the selected mission's family root.
use super::ScreenArt;
use crate::{app::shell::ShellHost, render_bridge::Bridge, scene::Scene};
use bfe_battle_ui::battle2::Screens;
use bfe_render::{hud_model2::catalog::{child, Catalog}, interface::Asset};
use std::{io::Read, path::Path};

pub(in crate::app::battle) struct Live {
    pub(super) flight: super::flight::FlightMap,
    /// When the player entered his ground hull and took his seat.
    pub(super) seated: super::ground::SeatMemory,
    /// The target panel the reticle last held, while it fades out.
    pub(super) target_memory: super::linger::TargetMemory,
    /// The control hints and the tick they last stepped to; whether a landing zone was in reach.
    pub(super) tips: bfe_battle_ui::battle2::Tips,
    pub(super) tips_tick: Option<u32>,
    pub(super) landable: bool,
    /// The killFeed setting: whether only the local player's kills and deaths show in the feed.
    pub(super) own_kills_only: bool,
    binding_revision: Option<u64>,
    pub screens: Screens,
    pub art: ScreenArt,
    pub(super) font_atlas: super::lettering::FontAtlas,
    pub(super) page_chat: super::chat::PageChat,
    /// The Enhanced reticle's sharp pictures, made at the sizes the HUD asks for.
    pub(super) sharp: super::SharpArt,
    /// The developer switch `BFE_RETICLE_DEMO` (the reticle's states for stills and films).
    pub(super) demo: super::sharp::Demo,
    pub weapon_icons: std::collections::HashMap<String, Vec<slint::Image>>,
    pub map_name: String,
    pub map_image: String,
    pub mode: bfe_battle_ui::battle2::Mode,
    pub team_labels: Option<[String; 2]>,
    pub(super) names: super::view::Names,
    pub end_camera: Option<crate::scene::View>,
    /// The boards' own pictures and words.
    pub board: crate::app::slint_battle_stats::BoardArt,
    /// The battle tick the battle was decided on, as first shown (the end display's clock).
    pub(super) decided: Option<u32>,
    pub(super) feed: super::launcher::Feed,
}

// Match ShellHost's straight RGBA row order, linear filtering and clamped edges.
// HudPass sees the core texture handle after HudModel resolves the logical asset ID.
fn upload_rgba(bridge: &mut Bridge, w: u32, h: u32, rgba: &[u8]) -> Result<u32, String> {
    let core = &mut bridge.r.core;
    let image = ShellHost::upload_rgba(&core.gl, w as i32, h as i32, rgba)?;
    let held = core.hold_texture(image);
    let handle = core.add_texture(held) as i32;
    bridge.hud_images.insert_clamped(handle, w, h, rgba);
    let assets = &mut bridge.hud_model.assets;
    let id = assets.len() as u32;
    assets.push(Asset {
        texture: handle,
        width: w.into(),
        height: h.into(),
        ready: true,
    });
    Ok(id)
}

fn upload(bridge: &mut Bridge, path: &Path) -> Result<(u32, u32, u32), String> {
    upload_image(bridge, &super::art::read_image(path)?)
}

fn upload_image(bridge: &mut Bridge, image: &bfe_render::texture_image::Image) -> Result<(u32, u32, u32), String> {
    let id = upload_rgba(bridge, image.width, image.height, &image.rgba)?;
    Ok((id, image.width, image.height))
}

impl Live {
    pub async fn admit(
        scene: &mut Scene,
        root: &Path,
        map: &str,
        mode: &str,
        profile: &str,
    ) -> Result<Self, String> {
        let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
        let root = canonical_root.as_path();
        let locale = bfe_render::hud_model2::catalog::message_locale().unwrap_or_default();
        let mut screens = Screens::new(bfe_render::hud_model2::catalog::Catalog::open_for_viewport(
            root, &locale, scene.size,
        ).map_err(|error| format!("battle interface: {error}"))?);
        scene.loading_step().await;
        let classes = scene.online.as_ref().map_or(&[][..], |r| r.hud.class_meta.as_slice());
        let buildings = scene.online.as_ref().map_or(&[][..], |r| r.hud.building_classes.as_slice());
        let names = super::view::Names::new(profile, classes, buildings, &screens.catalog);
        let bridge = &mut *scene.bridge;
        let (mut fonts, font_atlas) = ScreenArt::hud_fonts(root, scene.size, &screens.catalog.layout, |w, h, rgba| {
            upload_rgba(bridge, w, h, rgba)
        })?;
        bridge.hud_complete_fonts(&mut fonts, scene.size[1])?;
        let solid = upload_rgba(bridge, 1, 1, &[255; 4])?;
        let catalog = &mut screens.catalog;
        load_map_hud_catalog(root, map, catalog).map_err(|error| format!("map interface: {error}"))?;
        let mut art = ScreenArt::load_paced(catalog, fonts, solid, |path, turn, resumed| {
            if resumed { bridge.r.core.state.reset(); }
            upload_image(bridge, &super::art::read_laid(path, turn)?)
        }).await?;
        // Look up the actual strip from the mission layout, including map
        // overrides. Its transparent margins can occupy most of the image.
        catalog.tooltip_rows = catalog.layout.binding("text", "player1.tooltips")
            .and_then(|text| catalog.layout.parent(text))
            .filter(|strip| strip.kind == "BorderedBox")
            .and_then(|strip| art.handle(&strip.bitmap).or_else(|| {
                art.handle(catalog.meshes.get(&strip.bitmap)?)
            }))
            .and_then(|id| bridge.hud_model.assets.get(id as usize))
            .and_then(|asset| bridge.hud_images.visible_rows(asset.texture));
        let mut weapon_icons = std::collections::HashMap::new();
        if let Some(replicas) = &scene.online {
            let mut images = std::collections::HashMap::new();
            for class in &replicas.hud.class_meta {
                let icons = class.weapon_ids.iter().map(|&id| {
                    let (slot, channel) = replicas.hud.weapon_loadout(id)?;
                    let (path, turn) = catalog.loadout_picture(&slot.icon, &slot.icon_fallback, channel == 0)?;
                    Some(images.entry((path, turn)).or_insert_with(|| super::art::card_picture(path, turn)).clone())
                }).map(Option::unwrap_or_default).collect();
                weapon_icons.insert(class.class_name.clone(), icons);
            }
        }
        // A map's resolved picture wins. Only look for still missing, named
        // scopes in side archives, once per admitted weapon picture.
        let mut scopes = Vec::new();
        let mut wanted = std::collections::BTreeSet::from(["weapon_scope2", "weapon_scope3", "weapon_scope4"]);
        let mut sides = std::collections::BTreeSet::from(["all", "cis", "imp", "rep", "tur"]);
        if let Some(replicas) = &scene.online {
            wanted.extend(replicas.hud.scope_names().filter(|name| picture_name(name)).take(4096));
            wanted.extend(replicas.turrets.scope_names().filter(|name| picture_name(name)));
            sides.extend(classes.iter().map(|c| c.side.as_str()).filter(|side| picture_name(side)));
        }
        for scope in wanted.into_iter().filter(|name| !catalog.textures.contains_key(*name)).take(64) {
            for side in sides.iter().take(32) {
                let rel = format!("sides/{side}/textures/{scope}.png");
                if let Ok(path) = child(root, &rel) {
                    if let Ok(uploaded) = upload(bridge, &path) {
                        art.insert(scope.to_owned(), uploaded);
                        scopes.push((scope.to_owned(), path));
                        break;
                    }
                }
            }
        }
        // The Enhanced reticle's pictures come from the same prepared files, and its pieces' outlines
        // from the reticles pack where the library has it.
        let sharp = super::SharpArt::new(
            catalog.textures.iter().map(|(name, path)| (name.clone(), path.clone())).chain(scopes),
            super::sharp::read_shapes(root),
        );
        screens.reticle.look.motion = super::sharp::motion_from_env();
        let map_name = format!("mapname.name.{map}");
        let mut map_image = String::new();
        let mut map_asset = None;
        let mut flight = super::flight::FlightMap::default();
        if let Some(chart) = &scene.flight_chart {
            map_asset = Some(if let Some(file) = &chart.path {
                let path = child(root, &format!("maps/{map}/{file}"))?;
                map_image.clone_from(file);
                let mut picture = super::art::read_image(&path)?;
                chart.orient(&mut picture.rgba);
                let uploaded = upload_image(bridge, &picture)?;
                art.insert(map_image.clone(), uploaded);
                uploaded.0
            } else {
                // The hologram needs a valid image handle to draw posts and
                // selection rings. Let the plain background show through.
                upload_rgba(bridge, 1, 1, &[0; 4])?
            });
            flight.chart_extent = Some((chart.center, chart.half));
            flight.symbols = super::flight::radar_symbols(root, map, &chart.symbols, |key, path| {
                art.insert(key.to_owned(), upload(bridge, path)?);
                Ok(())
            })?;
        } else {
            let map_dir = child(root, &format!("maps/{map}/map.json"))?;
            let record: MapImages = serde_json::from_reader(std::io::BufReader::new(
                std::fs::File::open(&map_dir).map_err(|e| e.to_string())?,
            ))
            .map_err(|e| e.to_string())?;
            let world = if record.world.is_empty() { map } else { record.world.as_str() };
            let key = format!("{world}_map");
            if let Some(file) = record
                .textures
                .get(&key)
                .and_then(serde_json::Value::as_str)
            {
                let path = child(map_dir.parent().unwrap(), file)?;
                let uploaded = upload(bridge, &path)?;
                map_asset = Some(uploaded.0);
                art.insert(key.clone(), uploaded);
                map_image = key;
            }
        }
        bridge.r.core.state.reset();
        // Bind the 2005 command post icon into HudModel's FLAG slot so the shared
        // spawn hologram draws command post rings on 2005 maps too.
        let cp_icon_name = screens
            .catalog
            .layout
            .named("player1mapkey_CPIcon")
            .map_or("hud_flag_icon", |w| w.bitmap.as_str());
        if let Some(id) = art.handle(cp_icon_name).or_else(|| art.handle("hud_flag_icon")) {
            let cp_asset = scene.bridge.hud_model.asset(id);
            if cp_asset.texture >= 0
                && scene
                    .bridge
                    .hud_model
                    .asset(bfe_render::hud_model::layout::HudArt::HUD_FLAG_ICON)
                    .texture
                    < 0
            {
                scene.bridge.hud_model_asset(
                    bfe_render::hud_model::layout::HudArt::HUD_FLAG_ICON,
                    cp_asset.texture,
                    cp_asset.width,
                    cp_asset.height,
                    cp_asset.ready,
                );
            }
        }
        // The spawn launcher's hologram map draws the HUD's map with the mission's own picture.
        if let (Some(id), Some(replicas)) = (map_asset, scene.online.as_mut()) {
            eprintln!("launcher map: picture {id}, map {:?}, chart {}", replicas.hud.map, scene.flight_chart.is_some());
            match (&mut replicas.hud.map, &scene.flight_chart) {
                (Some(map), _) => map[4] = f64::from(id),
                (None, Some(chart)) => {
                    let half = chart.half[0].max(chart.half[1]);
                    replicas.hud.map = Some([
                        chart.center[0],
                        chart.center[1],
                        half,
                        bfe_battle_ui::spawn::DEFAULT_POST_MAP_SCALE,
                        f64::from(id),
                    ]);
                }
                (None, None) => {}
            }
        }
        if scene.is_space {
            screens.flag_goal = bfe_battle_ui::battle2::FLAG_GOAL_SPACE;
        }
        let mode = match mode {
            "eli" => bfe_battle_ui::battle2::Mode::HeroAssault,
            "ass" => bfe_battle_ui::battle2::Mode::SpaceAssault,
            "1flag" => bfe_battle_ui::battle2::Mode::OneFlag,
            _ => bfe_battle_ui::battle2::Mode::Other,
        };
        let board = crate::app::slint_battle_stats::BoardArt::load(&screens.catalog);
        Ok(Self {
            board,
            flight,
            seated: Default::default(),
            target_memory: Default::default(),
            tips: Default::default(),
            tips_tick: None,
            landable: false,
            own_kills_only: false,
            binding_revision: None,
            weapon_icons,
            screens,
            names,
            art,
            font_atlas,
            page_chat: Default::default(),
            sharp,
            demo: super::sharp::Demo::from_env(),
            mode,
            map_name,
            map_image,
            end_camera: None,
            decided: None,
            team_labels: None,
            feed: Default::default(),
        })
    }

    /// Keep the logical handle and replace its storage in both HUD backends.
    pub fn resize_fonts(&mut self, bridge: &mut Bridge, size: [i32; 2]) {
        self.font_atlas.resize(&mut self.art.fonts, size, |id, image| {
            let asset = &mut bridge.hud_model.assets[id as usize];
            let core = &mut bridge.r.core;
            let Some(texture) = core.sample_texture(asset.texture as u32) else { return };
            if ShellHost::write_rgba(
                &core.gl, Some(texture), image.width as i32, image.height as i32, &image.rgba,
            ).is_err() {
                return;
            }
            core.state.reset();
            bridge.hud_images.insert_clamped(asset.texture, image.width, image.height, &image.rgba);
            asset.width = image.width.into();
            asset.height = image.height.into();
        });
    }

    /// Makes the Enhanced reticle's sharp pictures the last draw asked for (a few a frame): the
    /// next frames draw them.
    pub fn make_sharp(&mut self, bridge: &mut Bridge) {
        let art = &mut self.art;
        let made = self.sharp.make(|w, h, rgba| {
            let id = upload_rgba(bridge, w, h, rgba)?;
            art.register((id, w, h));
            Ok(id)
        });
        if made {
            bridge.r.core.state.reset();
        }
    }

    pub fn refresh_language(&mut self, hud: &crate::online::hud::Hud) {
        let code = bfe_render::hud_model2::language::active().code();
        if self.screens.catalog.selected_language() == code { return; }
        self.screens.catalog.select_language(code);
        self.names.relabel(hud, &self.screens.catalog);
        self.board.refresh_words(&self.screens.catalog);
        self.team_labels = None;
        self.binding_revision = None;
        self.feed.refresh_language();
        self.target_memory = Default::default();
    }

    pub fn apply_bindings(&mut self, settings: &bfe_interface::Settings) {
        if self.binding_revision != Some(settings.revision) {
            super::refresh_screens(&mut self.screens, &mut self.tips, settings);
            self.own_kills_only = settings.get_string("killFeed") == "own";
            self.binding_revision = Some(settings.revision);
        }
    }

    pub fn prepare_team_labels(&mut self, observation: &crate::local::mission_view::Observation) {
        self.team_labels.get_or_insert_with(|| {
            std::array::from_fn(|i| {
                let name = &observation.admission.teams[i].name;
                let stem = name.to_ascii_lowercase();
                let keys = [
                    format!("common.sides.{stem}.name"),
                    format!("common.sides.{stem}s.name"),
                    format!("common.sides.{stem}es.name"),
                ];
                keys.iter()
                    .find_map(|key| self.screens.catalog.localized(key))
                    .unwrap_or_else(|| bfe_render::hud_model2::captions::caption(name))
                    .to_owned()
            })
        });
    }

}

fn picture_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

#[derive(serde::Deserialize)]
struct MapImages {
    #[serde(default)]
    world: String,
    #[serde(default)]
    textures: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct PictureFacing {
    file: String,
    rotation: Option<[f64; 3]>,
}

#[derive(serde::Deserialize)]
struct MapHudCatalog {
    #[serde(default)]
    textures: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    meshes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    bounds: std::collections::BTreeMap<String, [f64; 4]>,
    /// A projected weapon's HUD turn, or null if prepared flat. Older catalogs omit this.
    #[serde(default)]
    facings: std::collections::BTreeMap<String, PictureFacing>,
}

/// Merge per-map class/weapon HUD icons prepared in `maps/<map>/hud/catalog.json`
/// into the active battle catalog before any of its pictures are uploaded.
fn load_map_hud_catalog(
    root: &Path,
    map_id: &str,
    active: &mut Catalog,
) -> Result<(), String> {
    let rel = format!("maps/{map_id}/hud/catalog.json");
    if !root.join(&rel).try_exists().map_err(|e| e.to_string())? {
        return Ok(());
    }
    let catalog = child(root, &rel)?;
    let folder = catalog.parent().ok_or("missing map hud catalog directory")?;
    let mut bytes = Vec::new();
    std::fs::File::open(&catalog)
        .and_then(|f| f.take((1 << 20) + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1 << 20 {
        return Err("oversized map hud catalog".into());
    }
    let index: MapHudCatalog = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if index.textures.len() > 2048
        || index.meshes.len() > 4096
        || index.facings.len() > 4096
        || index.bounds.len() > 4096
        || index.bounds.values().flatten().any(|v| !v.is_finite() || v.abs() > 1e4)
    {
        return Err("oversized map hud catalog entries".into());
    }
    for (key, file) in &index.textures {
        if Path::new(file).file_name() != Some(std::ffi::OsStr::new(file)) {
            return Err("expected a map hud texture basename".into());
        }
        active.textures.insert(key.to_ascii_lowercase(), child(folder, file)?);
    }
    for (key, &extent) in &index.bounds {
        active.bounds.insert(key.to_ascii_lowercase(), extent);
    }
    for (alias, target) in &index.meshes {
        active.meshes.insert(alias.to_ascii_lowercase(), target.to_ascii_lowercase());
    }
    let mut legacy = std::collections::HashMap::new();
    for (alias, target) in &index.meshes {
        // A bitmap or shared fallback is not a projection made by this map.
        let Some(file) = index.textures.get(target) else { continue };
        if !index.bounds.contains_key(target) {
            continue;
        }
        let facing = index.facings.get(target).filter(|f| f.file == *file);
        active.lay_down(&alias.to_ascii_lowercase(), |path| match facing {
            Some(f) => f.rotation.is_none(),
            // Older preparations could already turn a skinned model. Those projections are
            // opaque, with only 2x2 sample coverage at the edges. Keep ambiguous pictures.
            None => *legacy.entry(path.to_owned()).or_insert_with(|| super::art::was_flat(path)),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_weapon_picture_standing_on_end_is_laid_along_its_row() {
        use bfe_render::hud_model2::Layout;
        let root = std::env::temp_dir().join(format!("bfe-map-hud-laid-{}", std::process::id()));
        let folder = root.join("maps/tat2/hud");
        std::fs::create_dir_all(&folder).unwrap();
        let root = root.canonicalize().unwrap();
        // Its muzzle is at the top and its sight on the right.
        let upright = [[1, 1, 1, 9], [2, 2, 2, 0], [3, 3, 3, 9], [4, 4, 4, 9], [5, 5, 5, 9], [6, 6, 6, 9]].concat();
        for name in ["reed", "fern", "tower", "drum", "stray"] {
            let mut encoder = png::Encoder::new(std::fs::File::create(folder.join(format!("{name}.png"))).unwrap(), 2, 3);
            encoder.set_color(png::ColorType::Rgba);
            let mut pixels = upright.clone();
            if name == "tower" {
                // A tall model already turned by an older preparation, with 2x2 coverage.
                for (p, alpha) in pixels.chunks_mut(4).zip([0, 64, 128, 191, 255, 255]) {
                    p[3] = alpha;
                }
            }
            encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        }
        std::fs::write(folder.join("catalog.json"), br#"{
            "textures":{"mesh.reed":"reed.png","mesh.fern":"fern.png","mesh.post":"reed.png","mesh.tower":"tower.png","mesh.pole":"tower.png","mesh.drum":"drum.png","mesh.stray":"stray.png"},
            "meshes":{"Reed":"mesh.reed","fern":"mesh.fern","post":"mesh.post","tower":"mesh.tower","pole":"mesh.pole","drum":"mesh.drum","stray":"mesh.stray"},
            "bounds":{"mesh.reed":[-0.1,-1,0.3,2],"mesh.fern":[-0.1,-1,0.3,2],"mesh.post":[-0.1,-1,0.3,2],"mesh.tower":[-0.1,-1,0.3,2],"mesh.pole":[-0.1,-1,0.3,2],
                "mesh.drum":[-0.1,-1,0.3,2],"mesh.stray":[-0.1,-1,0.3,2]},
            "facings":{"mesh.post":{"file":"reed.png","rotation":[0,90,0]},
                       "mesh.reed":{"file":"old.png","rotation":[0,90,0]},
                       "mesh.pole":{"file":"tower.png","rotation":null},
                       "mesh.tower":{"file":"other.png","rotation":null}}}"#).unwrap();
        let mut catalog = Catalog::default();
        catalog.layout = Layout::read(br#"{"file":"1playerhud","entries":[
            {"name":"Model3D","values":["player1weapon1mesh"],"children":[
                {"name":"MeshInfo","values":["reed"],"children":[{"name":"rotation","values":[0.8,90.7,359.9]}]},
                {"name":"MeshInfo","values":["pole"],"children":[{"name":"rotation","values":[0,90,0]}]},
                {"name":"MeshInfo","values":["tower"],"children":[{"name":"rotation","values":[0,90,0]}]},
                {"name":"MeshInfo","values":["post"],"children":[{"name":"rotation","values":[0,90,0]}]},
                {"name":"MeshInfo","values":["drum"],"children":[{"name":"rotation","values":[10,26,7]}]}]},
            {"name":"Model3D","values":["player1weapon2mesh"],"children":[
                {"name":"MeshInfo","values":["fern"],"children":[{"name":"rotation","values":[0,270,0]}]}]}]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice()).unwrap();
        load_map_hud_catalog(&root, "tat2", &mut catalog).unwrap();
        // The muzzle points right, or left where the placement turns the weapon the other way.
        assert_eq!(catalog.bounds["mesh.reed"], [-1., -0.1, 2., 0.3]);
        assert_eq!(catalog.bounds["mesh.fern"], [-2., -0.1, 1., 0.3]);
        let read = |name: &str| super::super::art::read_laid(&catalog.textures[name], catalog.laid.get(name).copied()).unwrap();
        let pixels = |name: &str| read(name).rgba.chunks(4).map(|p| [p[0], p[3]]).collect::<Vec<_>>();
        assert_eq!([read("mesh.reed").width, read("mesh.reed").height], [3, 2]);
        assert_eq!(pixels("mesh.reed"), [[6, 255], [4, 255], [2, 0], [5, 255], [3, 255], [1, 255]]);
        assert_eq!(pixels("mesh.fern"), [[2, 0], [4, 255], [6, 255], [1, 255], [3, 255], [5, 255]]);
        assert_eq!(catalog.loadout_picture("reed", "", true).unwrap().1, Some(true));
        assert_eq!(catalog.loadout_picture("post", "", true).unwrap().1, None);
        let mut uploads = 0;
        let art = ScreenArt::load(&catalog, Default::default(), 1, |_| {
            uploads += 1;
            Ok((uploads, 2, 3))
        }).unwrap();
        assert_ne!(art.handle("mesh.reed"), art.handle("mesh.post"));
        // A flat projection explicitly recorded as such can still turn despite opaque paint.
        assert_eq!(catalog.bounds["mesh.pole"], [-1., -0.1, 2., 0.3]);
        assert_eq!(catalog.bounds["mesh.tower"], [-0.1, -1., 0.3, 2.]);
        // A turned picture sharing a file with an upright one, a slanted one and an unplaced one stay.
        for name in ["mesh.post", "mesh.drum", "mesh.stray"] {
            assert_eq!(catalog.bounds[name], [-0.1, -1., 0.3, 2.], "{name}");
            assert_eq!(read(name).rgba, upright, "{name}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_map_hud_catalog_merges_map_meshes_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!("bfe-map-hud-cat-{}", std::process::id()));
        let folder = root.join("maps/tat2/hud");
        std::fs::create_dir_all(&folder).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(folder.join("flame.png"), []).unwrap();
        std::fs::write(
            folder.join("catalog.json"),
            br#"{"textures":{"mesh.hud_imp_flamethrower":"flame.png","other":"flame.png"},"meshes":{"hud_imp_flamethrower":"mesh.hud_imp_flamethrower"},"bounds":{"mesh.hud_imp_flamethrower":[-1.5,-0.25,2,0.5]}}"#,
        )
        .unwrap();
        let mut catalog = Catalog::default();
        let key = "mesh.hud_imp_flamethrower";
        catalog.textures.insert(key.into(), folder.join("unused.png"));
        load_map_hud_catalog(&root, "tat2", &mut catalog).unwrap();
        assert_eq!(catalog.meshes["hud_imp_flamethrower"], key);
        assert_eq!(catalog.bounds[key], [-1.5, -0.25, 2., 0.5]);

        // The override wins before decoding, and two names for the same
        // file share one texture, including the saved pixels used on resize.
        let mut uploads = Vec::new();
        let art = ScreenArt::load(&catalog, Default::default(), 1, |path| {
            uploads.push(path.to_owned());
            Ok((42, 16, 16))
        }).unwrap();
        assert_eq!(uploads, [folder.join("flame.png").canonicalize().unwrap()]);
        assert_eq!(art.handle(key), Some(42));
        assert_eq!(art.handle("other"), Some(42));
        load_map_hud_catalog(&root, "absent", &mut catalog).unwrap();
        assert_eq!(catalog.textures.len(), 2);
        // Traversal filename is rejected.
        std::fs::write(
            folder.join("catalog.json"),
            br#"{"textures":{"bad":"../flame.png"},"meshes":{}}"#,
        )
        .unwrap();
        assert!(load_map_hud_catalog(&root, "tat2", &mut catalog).is_err());
        let excess = (0..4097).map(|i| format!(r#""{i}":{{"file":"x","rotation":null}}"#))
            .collect::<Vec<_>>().join(",");
        std::fs::write(folder.join("catalog.json"), format!(r#"{{"facings":{{{excess}}}}}"#)).unwrap();
        assert_eq!(load_map_hud_catalog(&root, "tat2", &mut catalog).unwrap_err(), "oversized map hud catalog entries");
        std::fs::remove_dir_all(root).unwrap();
    }
}
