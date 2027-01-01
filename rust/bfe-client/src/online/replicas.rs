//! Native resource admission and the remote-body display batch. Snapshot
//! samples remain in the shared Rust ring; no scalar facade sits between the
//! receiver, animation phase and renderer's existing instance/bone banks.
pub mod presented;
mod avatar;
mod preview;
mod mission_flashes;
mod infantry2;
use super::index::Index;
use crate::{online::receiver::Receiver, render_bridge::Bridge};
use bfe_content_native::{
    loader::{Blend, Material, MaterialKind},
    BattleContent,
};
use bfe_presentation::{
    layout::{
        unit_command as command, unit_command_kind as kind, unit_frame as f, unit_input as i, unit_limits as lim, unit_output as o, VERSION,
    },
    network_layout::{net_kind as k, net_record as r},
    units::{Units, BODY_HEIGHT},
};
use bfe_render::instances as draw;
use three::Matrix4;
use crate::app::page_battle::appearance::{self,Appearance};
use crate::characters::near;
const POOL: usize = lim::ACTORS;
// FLASH_SCALE: the flash model's size at a muzzle.
pub(super) const FLASH_SCALE: f64 = 0.6;

/// Both mounted pose owners aim at the first surface or drawn body on
/// the gunner's sight line. Only the gunner and his own mount are omitted.
pub(super) struct MountedSight<'a> {
    pub input: &'a super::replay::History,
    collision: &'a super::replay::Collision,
    world: u32,
    ignored: i32,
    own: u32,
    targets: &'a [(u32, bfe_sim::units::shapes::HitShape)],
    pub first_person: bool,
}
impl<'a> MountedSight<'a> {
    #[cfg(test)]
    pub(super) fn for_test(
        input: &'a super::replay::History,
        collision: &'a super::replay::Collision,
        world: u32,
        own: u32,
        targets: &'a [(u32, bfe_sim::units::shapes::HitShape)],
    ) -> Self {
        Self { input, collision, world, ignored: -1, own, targets, first_person: false }
    }
    pub fn point(&self, from: three::Vector3, direction: three::Vector3) -> three::Vector3 {
        let ray = bfe_sim::collision::Ray {
            ox: from.x, oy: from.y, oz: from.z, dx: direction.x, dy: direction.y, dz: direction.z,
        };
        let reach = self.collision.borrow_mut()
            .ray_hit_masked(self.world, ray, 512., self.ignored, bfe_content::collision::mask::ORDNANCE)
            .map_or(512., |(_, hit)| hit.distance);
        sight_target(from, direction, reach, self.own, self.targets)
    }
}
fn sight_target(
    mut from: three::Vector3,
    direction: three::Vector3,
    mut reach: f64,
    own: u32,
    targets: &[(u32, bfe_sim::units::shapes::HitShape)],
) -> three::Vector3 {
    for (id, shape) in targets {
        if *id == own { continue; }
        if let Some(distance) = bfe_sim::units::shapes::segment_shape(&from, &direction, reach, shape) {
            reach = reach.min(distance);
        }
    }
    from.add_scaled_vector(&direction, reach);
    from
}

/// Select the pose and the collision exclusion from the same qualified
/// lease. A missing rig cannot borrow a different kind's matching id.
fn mounted_ray(
    gun: super::replay::MountedGun,
    vehicle: impl FnOnce() -> Option<([f64; 3], [f64; 3])>,
    turret: impl FnOnce() -> Option<([f64; 3], [f64; 3])>,
    body: impl FnOnce(u32, (u32, u32)) -> Option<u32>,
) -> Option<([f64; 3], [f64; 3], i32)> {
    let (origin, aim) = match gun.kind {
        k::VEHICLE => vehicle(),
        k::TURRET => turret(),
        _ => None,
    }?;
    let ignored = body(gun.kind, gun.identity).and_then(|b| i32::try_from(b).ok()).unwrap_or(-1);
    Some((origin, aim, ignored))
}

/// A drawn droideka's muzzle flash: on the barrel tip, of all its guns' tips
/// as drawn (`guns`: each gun's bone and its tips in that bone's frame),
/// nearest `near` (where its round left), along that gun's barrels.
fn walker_flash(units: &mut bfe_presentation::units::Units, guns: &[(usize, Vec<[f64; 3]>)], actor: usize, near: [f64; 3]) -> Option<Matrix4> {
    use bfe_presentation::layout::unit_node::{STRIDE, WORLD};
    units.refresh_actor(actor);
    let start = units.actor_node_start(actor);
    let near = three::Vector3::new(near[0], near[1], near[2]);
    // The flash's own axis turned onto the barrels' (each bone's X axis).
    let along = bfe_pose::rig::droideka_guns::Mount::new(0, -1.0).frame;
    let mut best: Option<(f64, Matrix4)> = None;
    for (bone, tips) in guns {
        let node = (start + bone + 2) * STRIDE + WORLD;
        let mut matrix = Matrix4::default();
        matrix.elements.copy_from_slice(units.nodes.get(node..node + 16)?);
        for tip in tips {
            let mut at = three::Vector3::new(tip[0], tip[1], tip[2]);
            at.apply_matrix4(&matrix);
            let distance = at.distance_to(&near);
            if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                let mut local = Matrix4::default();
                local.compose(&three::Vector3::new(tip[0], tip[1], tip[2]), &along, &three::Vector3::new(FLASH_SCALE, FLASH_SCALE, FLASH_SCALE));
                let mut placed = matrix;
                placed.multiply(&local);
                best = Some((distance, placed));
            }
        }
    }
    best.map(|(_, placed)| placed)
}
/// The renderer uses one sampler per group. Merge authored parts by material while retaining
/// each material's triangle order.
pub(super) fn by_material(mesh: &bfe_content_native::loader::ActorMesh) -> bfe_content_native::geometry::Geometry {
    let mut grouped = mesh.geometry.clone();
    grouped.indices.clear();
    grouped.groups.clear();
    for material in 0..mesh.textures.len() {
        let first = grouped.indices.len();
        for group in &mesh.geometry.groups {
            if group.material == material {
                grouped.indices.extend_from_slice(&mesh.geometry.indices[group.first..group.first + group.count]);
            }
        }
        grouped.groups.push(bfe_content_native::geometry::Group { first, count: grouped.indices.len() - first, material });
    }
    grouped
}
struct Model {
    row: [f64; draw::REC_STRIDE],
    // The preview borrows immutable GPU geometry, but owns animation clocks
    // outside every authoritative or predicted body in the live battle.
    preview: Box<Units>,
    preview_parts: Vec<Appearance>,
    // The preview's geometry and its groups (first, count, material), for a
    // class that draws this body in its own skin.
    preview_geometry: (u32, usize, Vec<(usize, usize, usize)>),
    preview_animation: preview::Animation,
    inverses: Vec<[f64; 16]>,
    content: usize,
    hand: Option<usize>,
    head: Option<usize>,
    chest: Option<usize>,
    clips: Vec<(String, f64)>,
    death_clip: f64,
    // The length of each clip that runs forward, by clip.
    runs: Vec<Option<f64>>,
    // The clip of each weapon action, by bank, posture and action.
    weapon_clips: Vec<presented::BankClips>,
    // Bone names in lower case, as a class's chunks name them, and each
    // bone's parent (-1 none).
    bones: Vec<String>,
    parents: Vec<i32>,
}
struct Slot {
    actor: usize,
    model: usize,
    identity: Option<(u32, u32)>,
    active: bool,
    weapon: Option<usize>,
    mount: Option<(u32, u32, usize)>,
    rider_resource: Option<(u8, usize)>,
    rider: (f64, bool, Option<f64>, bool),
    source: f64,
    // Latest death can precede the historical display's death sample.
    dead: bool,
    death_pending: bool,
    // A droideka's animator takes no weapon actions.
    walker: bool,
    // The registry class of the body's current life, for its chunks.
    class: usize,
    cape: std::cell::Cell<super::capes::State>,
    // The registry weapon in his hands; while a throw is under way, the
    // bank he throws with, the registry weapon thrown and whether it has
    // left his hand; and whether his state says he was blown apart.
    primary: usize,
    throwing: Option<(usize, usize, bool)>,
    // His repair state from his shot records: the tool in his hand and
    // his last repair tick, whose sparks are still to play.
    repair: presented::RepairShots,
    // A toss whose clip outlasts its throw (a dispenser that lets go at
    // once): the bank it plays in, kept with an empty hand until it ends.
    toss: Option<usize>,
    blown: bool,
    // The held model drawn in his hand this frame, if any.
    held: Option<usize>,
    // A droideka's shield bubble, with its shield's charge, whether it is
    // up and whether the droideka is rolled into a ball.
    bubble: Option<usize>,
    shield: (f64, bool, bool),
    // A droideka's mode and velocity as replicated (its rolling dust).
    roll: (f64, [f64; 3]),
    // The record's charge step of the weapon in his hands (0 to 63).
    charge: f64,
    // Unit.goUp: seconds since this life's body went up, None while drawn.
    gone: Option<f64>,
    // The muzzle flash of his last round: the registry weapon that fired,
    // the tick it fired on (negative: none), how long the flash lasts and
    // its colour and alpha.
    flash: (usize, f64, f64, [f64; 4]),
    // The tick of the round whose flash light is lit (each lit once).
    flash_lit: f64,
    // A droideka's last cast for its guns' point: what it was cast from
    // (the unit, its feet, yaw, pitch, line and the tick) and the point.
    walker_cast: ([f64; 8], Option<[f64; 3]>),
    // The charge-up glow playing at his gun, while he holds a charge.
    glow: Option<u32>,
}
/// The player's VIDEO settings that pick a look here. Each effect setting is
/// Enhanced unless it says "classic" it.
#[derive(Clone, Copy)]
pub struct Looks {
    pub arcs: bool,
    pub shields: bool,
    pub soft_particles: bool,
    pub bolts: bool,
    pub sniper: bool,
    /// jetpackEffects: Enhanced only when it says "enhanced".
    pub jetpack: bool,
    pub rain: bool,
    pub environment: bool,
    pub destruction: bool,
    /// exhaustEffects: Enhanced craft exhaust (2005 Space) only when it says "enhanced".
    pub exhaust: bool,
    /// rocketEffects: Enhanced 2005 rockets, missiles, torpedoes and bombs and their
    /// explosions only when it says "enhanced".
    pub rockets: bool,
    /// reticleEffects: the 2004 reticles drawn sharp at any size, with state motion, unless
    /// it says "classic".
    pub reticle: bool,
}
// While the headset is running the simulation still advances in its usual
// place. Only view-dependent weather rows wait for the located pair.
#[derive(Clone, Copy)]
enum WeatherDraw {
    Immediate,
    Pending,
    // The first deferred row, in case this frame needs the GL fallback.
    Tracked(usize),
}

pub struct Replicas {
    /// A Space battle's rounds, hits, explosions, thrust and damage
    /// (`combat::swbf2::space`), local or online.
    pub(crate) space_effects: Option<super::combat::swbf2::space::SpaceEffects>,
    /// A Space battle's craft (`local::flight_view`).
    pub(crate) space_fleet: Option<crate::local::flight_view::Fleet>,
    pub(crate) hidden_crew: Vec<(u32, u32)>,
    pub shot_aim: super::shot_aim::Shared,
    mounted_first_person: bool,
    pub first_person: super::first_person::Views,
    pub descriptor: serde_json::Value,
    pub(crate) wire_bounds: bfe_sim::wire::PositionBounds,
    pub turns: Vec<super::input::ClassTurn>,
    pub swbf2_turn_models: Vec<Option<bfe_sim::units::infantry::TurnModel>>,
    pub units: Box<Units>,
    pub hud: Box<super::hud::Hud>,
    pub cameras: Box<super::cameras::Cameras>,
    pub combat: Box<super::combat::Combat>,
    pub sound: Box<super::sound::Sound>,
    pub(crate) rumble_feed: crate::app::gamepad::rumble::events::BattleFeed,
    pub presented: presented::Presented,
    pub arcs: Box<super::lightning::Arcs>,
    pub(crate) jets: Box<super::jetpacks::Jetpacks>,
    near_blends: near::Blends,
    pub rain: Option<Box<super::weather::Rain>>,
    weather_draw: WeatherDraw,
    pub snow: Option<Box<super::weather::Snow>>,
    pub atmosphere: Option<Box<super::atmosphere::Atmosphere>>,
    pub steam: Option<Box<super::steam::Steam>>,
    pub fountains: Option<Box<super::fountains::Fountains>>,
    pub trails: Box<super::trails::Trails>,
    rollers: Vec<super::trails::Roller>,
    // The player's own body, whose droideka alone trails dust.
    own: (u32, u32),
    guns: super::lightning::Guns,
    soft: bool,
    // The tick of the frame being drawn.
    tick: f64,
    // The world's collision, for an arc that meets a surface.
    collision: super::replay::Collision,
    world: u32,
    pub(crate) shields: Box<super::shields::Shields>,
    pub(crate) holograms: Box<super::holograms::Holograms>,
    blades: Box<super::blades::Blades>,
    /// The frame's point lights, packed for the camera once the owners
    /// have asked for theirs.
    pub lights: Box<super::lights::SceneLights>,
    held: Vec<Option<super::models::Model>>,
    // Each held model's geometry name (a droid's blaster, thrown clear).
    held_names: Vec<String>,
    weapon_classes: Vec<Option<usize>>,
    pub replay: Option<super::replay::Replay>,
    pub hulls: Box<super::hulls::Hulls>,
    pub turrets: Box<super::turrets::Turrets>,
    pub buildings: super::buildings::Buildings,
    pub animated: super::animated_props::Animated,
    pub items: Box<super::items::Views>,
    pub flags: Box<super::flags::Flags>,
    models: Vec<Model>,
    classes: Vec<Option<usize>>,
    can_repair: Vec<bool>,
    class_names: Vec<String>,
    // By class: a class's own skin on its shared body (OverrideTexture), as
    // the body's draw textures and spawn screen preview parts.
    skins: Vec<Option<([f64; 4], Vec<Appearance>)>>,
    // lightAt for every drawn body and the first-person view.
    light: super::unit_light::UnitLight,
    // The sun's direction toward the scene, the frame's dt, the player's feet,
    // and FirstPersonView.sunSeen (eased: is the sun seen from the gun?).
    sun: [f64; 3],
    dt: f64,
    own_feet: Option<[f64; 3]>,
    sun_seen: f64,
    dive_times: Vec<f64>,
    // By class: a droideka's AnimationSpeed, the rate its mode clips play at.
    walker_rates: Vec<f64>,
    // A droideka class's guns, as its world rig hangs them: for each gun the
    // bone whose frame holds its barrel tips, and the tips (one at the
    // bone's own place for a gun with no tips found). By registry class id.
    walker_guns: Vec<Vec<(usize, Vec<[f64; 3]>)>>,
    // Each unit's Character (its roster slot) by unit id, with the life the
    // unit's state summary named it for: whose droideka is a human's.
    characters: std::collections::HashMap<u32, (u32, u16)>,
    preview_weapons: Vec<Option<usize>>,
    family: bfe_family::GameFamily,
    preview_banks: Vec<usize>,
    preview_class: usize,
    preview_highlight: crate::characters::highlight::Highlight,
    preview_skin: glow::Texture,
    preview_held: Vec<Vec<Appearance>>,
    capes: super::capes::Capes,
    slots: Vec<Slot>,
    // The first person arms' muzzle flash: the tick of the shot it is for
    // and the seconds it has left.
    eye_flash: (f64, f64),
    // Where the player's own droideka's last predicted round left (its drawn
    // barrel), for that round's muzzle flash.
    walker_flash: Option<[f64; 3]>,
    // Each registry weapon's ChargeUpEffect group, where the library has it.
    charge_effects: Vec<Option<usize>>,
    // Active 2005 Characters ChargeUpEffect glow handles: (unit, group, handle, seen).
    swbf2_glows: Vec<((u32, u32), usize, u32, bool)>,
    bound: Index,
    pub visible: usize,
    /// BFE_AI_TRACE: the drawn soldiers' census, beside the world's.
    census: Option<Box<DisplayCensus>>,
    pub refused: u64,
    frame: u64,
}
/// The program this registry's unit bodies are drawn with. A 2004 battle's are the released
/// dynamic actor program. A 2005 battle's (its walkers: the droideka) take the 2005 game's own
/// light as its soldiers do, the extended program: ambient from the map's top and bottom colours
/// and from each shade region's own, the sun scaled by the region, the second sun, the map's
/// static lights. The 2004 program knows one ambient for the whole map, and a 2005 map may leave
/// that at nothing where its regions carry the light (Coruscant: a droideka out of the sun was
/// drawn black).
pub(crate) fn unit_program_key(family: bfe_family::GameFamily, cascades: usize) -> Result<String, String> {
    // Actor geometry and programs are immutable resources. Model variants
    // share them across every prepared skeleton in the retained pool.
    let material = Material {
        extended: None,
        kind: MaterialKind::Dynamic,
        blend: Blend::Opaque,
        cutout: false,
        double_sided: false,
        flags: 1,
        far: false,
        texture: None,
        bump: None,
        detail: None,
        record: serde_json::Value::Null,
    };
    if family == bfe_family::GameFamily::Swbf2 {
        crate::static_scene::actor_key_extended(&material, cascades, true, false, false)
    } else {
        crate::static_scene::actor_key(&material, cascades, true)
    }
}
/// A registry body's light look ([sun, darken, lighten, brightness]) from the unit light at its
/// feet. The extended program reads the shade regions itself, a pixel at a time, so a 2005 body
/// keeps only the map's brightness: a region's sun scale must not be applied twice.
fn unit_look(family: bfe_family::GameFamily, light: [f64; 4]) -> [f64; 4] {
    if family == bfe_family::GameFamily::Swbf2 { [1., 0., 0., light[3]] } else { light }
}
/// First-person view lighting for a body's sampled unit light. In 2005, the
/// extended view shader evaluates shade regions per pixel and takes no static
/// world occlusion on its sun, so it keeps only the map's brightness.
fn first_person_look(family: bfe_family::GameFamily, light: [f64; 4], sun_seen: f64) -> [f64; 4] {
    let mut look = unit_look(family, light);
    if family != bfe_family::GameFamily::Swbf2 {
        look[0] *= sun_seen;
    }
    look
}
/// The entity registry a battle's client expects the server to name, from its
/// own copy of the content.
pub(crate) fn registry_descriptor(registry: &bfe_content::registry::EntityRegistry, family: bfe_family::GameFamily) -> serde_json::Value {
    let table = |names: &[String]| names.iter().enumerate().map(|(i, n)| serde_json::json!([i + 1, n])).collect::<Vec<_>>();
    serde_json::json!({"contentEpoch":1,"combatDefinitions":registry.base_combat().iter().map(|(p,_)|p).collect::<Vec<_>>(),"classes":table(&registry.classes),"weapons":table(registry.base_weapons()),"posts":table(&registry.posts),"inputCodes":crate::input_family::WireInputs::new(family).codes(),"bindingProfiles":[[0,{}]]})
}
impl Replicas {
    pub(crate) fn reserve_space_fleet(&mut self, slots: usize) {
        if let Some(fleet) = &mut self.space_fleet { fleet.reserve(slots); }
        if let Some(effects) = &mut self.space_effects { effects.reserve_fleet(slots); }
    }

    pub async fn new(
        content: &mut BattleContent,
        family: bfe_family::GameFamily,
        bridge: &mut Bridge,
        textures: &[u32],
        views: super::first_person::Prepared,
        hud: super::hud::Prepared,
        particles: super::particles::Prepared,
        sound: super::sound_data::Prepared,
        renderer: &mut crate::resources::Resources,
        solid: u32,
        size: [i32; 2],
    ) -> Result<Self, String> {
        let wire_bounds = bfe_sim::wire::bounds::for_battle(family, &content.content.battle.map_data)?;
        let shadow_cascades = bridge.shadow_cascades();
        // entityRegistryDescriptor derives ordered names from the same native
        // definitions as the server. Numeric handles resolve before frames.
        let defs = content.defs()?;
        let registry = &defs.registry;
        let mut aim_classes = vec![super::shot_aim::Class {track:[3.5;3],scale:1.,walker:None,sections:None}; registry.classes.len()+1];
        for class in &defs.classes {
            let Some(id)=class.registry_id else {continue};
            let cameras=class.record.get("cameras");
            let track=std::array::from_fn(|i| cameras.and_then(|c| c.get(["STAND","CROUCH","PRONE"][i]).or_else(||c.get("STAND")))
                .and_then(|s|s.get("TrackOffset")).and_then(bfe_content::Value::as_array)
                .and_then(|a|a.get(2)).and_then(bfe_content::Value::as_f64).unwrap_or(3.5));
            // A droideka aims from its eye height and its STAND camera, as
            // the world's droideka does (units::class::droideka_body).
            let walker=class.walker_clips.is_some().then(|| {
                let body=bfe_sim::units::class::droideka_body(&class.record,-1.,0.);
                (body.eye_height,bfe_presentation::cameras::soldier::Section {eye:[0.;3],center:body.track_center,offset:body.track_offset,tilt:body.track_tilt})
            });
            let sections=Some(bfe_sim::units::class::camera_def(&class.record).sections);
            aim_classes[id as usize]=super::shot_aim::Class {track,scale:class.record.get("CollisionRootScale").and_then(bfe_content::Value::as_f64).unwrap_or(1.),walker,sections};
        }

        let descriptor = registry_descriptor(registry, family);
        let mut units = Box::new(Units::new());
        let mut models = Vec::new();
        let mut names = Vec::new();
        let key = unit_program_key(family, shadow_cascades)?;
        let program = bridge.add_owned_program(&key)?;
        let preview_skin = unsafe {
            use glow::HasContext;
            let gl=&bridge.r.core.gl;let texture=bridge.r.core.hold_texture(gl.create_texture()?);
            gl.bind_texture(glow::TEXTURE_2D,Some(texture));
            gl.tex_image_2d(glow::TEXTURE_2D,0,glow::RGBA32F as i32,1024,4,0,glow::RGBA,glow::FLOAT,glow::PixelUnpackData::Slice(None));
            for key in [glow::TEXTURE_MIN_FILTER,glow::TEXTURE_MAG_FILTER]{gl.tex_parameter_i32(glow::TEXTURE_2D,key,glow::NEAREST as i32);}
            texture
        };
        let preview_skin_sample=bridge.r.core.add_texture(preview_skin);
        let inputs = std::mem::take(&mut content.units);
        for (name, input) in inputs {
            crate::loading_work::frame().await;
            bridge.r.core.state.reset();
            let body_key = defs.classes.iter().find_map(|c| {
                let body = c.body?;
                let source = &content.content.actors[body].0;
                (name == *source || name == format!("{}/{}", defs.names.text(c.side), defs.names.text(c.name))).then_some(source)
            });
            let Some(body_key) = body_key else {
                continue;
            };
            let Some(mesh) = content.actors.iter().find(|m| m.name == *body_key) else {
                continue;
            };
            let Some((_, actor)) = content.content.actors.iter().find(|(n, _)| n == body_key) else {
                continue;
            };
            if !drawable(&input, actor.bones.len()) {
                continue;
            }
            if mesh.textures.len() > 4 {
                return Err("actor material groups exceed native instance layout".into());
            }
            let grouped = by_material(mesh);
            let geometry = grouped.register(&mut bridge.r, &key)?;
            bridge.actors.admit(geometry, &grouped, Default::default());
            let preview_geometry=grouped.register(&mut bridge.r,"interface/model-skin")?;
            let mut preview_parts=Vec::new();
            for group in &grouped.groups {
                let map=mesh.textures.get(group.material).copied().flatten().map_or(-1,|t|textures[t]as i32);
                let mut style=appearance::style("model");style.depth_test=Some(true);style.depth_write=Some(true);style.cutoff=Some(-1.);
                let mut part=Appearance::new(bridge,preview_geometry,grouped.indices.len(),style,true,&[map,-1,preview_skin_sample as i32])?;
                part.first=group.first;part.count=group.count;preview_parts.push(part);
            }
            let mut row = [0.; draw::REC_STRIDE];
            row[draw::REC_KIND] = 1.;
            row[draw::REC_PROGRAM] = program as f64;
            row[draw::REC_GEOMETRY] = geometry as f64;
            row[draw::REC_GROUPS] = grouped.groups.len() as f64;
            row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].fill(-1.);
            for (i, texture) in mesh.textures.iter().enumerate() {
                if let Some(texture) = texture {
                    row[draw::REC_TEXTURES + i] = textures[*texture] as f64;
                }
            }
            row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&actor.bind_matrix.elements);
            row[draw::REC_SPHERE + 1] = BODY_HEIGHT;
            row[draw::REC_FLAGS] = 8.;
            row[draw::REC_RECEIVE_SHADOW] = 1.;
            row[draw::REC_LOOK] = 1.;
            row[draw::REC_LOOK + 3] = 1.;
            let inverses: Vec<[f64;16]> = actor.bones.iter().map(|b| b.inverse.elements).collect();
            let preview_animation=preview::Animation::new(&input);
            let walker = input.walker.is_some();
            let id = units.load(input);
            let mut preview = Box::new(Units::preview());
            let preview_content = preview.share(units.content(id));
            preview.actor(preview_content, &inverses);
            names.push(name);
            let bank = content.content.body_clips.iter().find(|(n, _)| n == body_key);
            models.push(Model {
                row,
                runs: bank.filter(|_| !content.capes.is_empty())
                    .map_or(vec![], |(_, c)| c.list.iter().map(|c| super::capes::run_length(&c.name, c.duration)).collect()),
                death_clip: -1.,
                weapon_clips: Vec::new(),
                bones: actor.bones.iter().map(|bone| bone.name.to_lowercase()).collect(),
                parents: actor.bones.iter().map(|bone| bone.parent as i32).collect(),
                preview,
                preview_parts,
                preview_geometry: (preview_geometry, grouped.indices.len(), grouped.groups.iter().map(|g| (g.first, g.count, g.material)).collect()),
                preview_animation,
                inverses,
                content: id,
                clips: bank
                    .map_or(vec![], |(_, c)| {
                        let own = c.list.iter().map(|c| (c.name.clone(), c.fps));
                        // A droideka has its own clips and rides in nothing.
                        let riding = content.rider_clips.iter().filter(|_| !walker).cloned();
                        own.chain(riding).collect()
                    }),
                head: actor.bone_by_name("bone_head"),
                chest: actor.bone_by_name("bone_ribcage"),
                hand: actor.attach.as_ref().and_then(|name| actor.bone_by_name(name)).map(|i| i + 2),
            });
        }
        // Soldier look limits are authored class constants, not a second
        // controller. Class registry ids are sparse and cannot index models.
        let mut turns = vec![super::input::ClassTurn::classic(2., [-0.8, 1.1]); registry.classes.len() + 1];
        let mut swbf2_turn_models = if family == bfe_family::GameFamily::Swbf2 {
            vec![None; registry.classes.len() + 1]
        } else {
            Vec::new()
        };
        // SoldierAnimator.die defaults to backward, then its generic fallback.
        // Clip names are resolved once, outside the live animation batch.
        for model in &mut models {
            model.death_clip = model
                .clips
                .iter()
                .position(|(name, _)| name == "human_rifle_stand_death_backward")
                .or_else(|| {
                    model
                        .clips
                        .iter()
                        .position(|(name, _)| name == "human_rifle_die")
                })
                .map_or(-1., |clip| clip as f64);
        }
        let mut classes = vec![None; registry.classes.len() + 1];
        let mut class_names = vec![String::new(); registry.classes.len() + 1];
        for (i, name) in registry.classes.iter().enumerate() {
            class_names[i + 1] = name.to_string();
        }
        let mut dive_times = vec![0.; classes.len()];
        let mut walker_rates = vec![1.; classes.len()];
        let mut can_repair = vec![false; classes.len()];
        for class in &defs.classes {
            let Some(id) = class.registry_id else {
                continue;
            };
            let body_constants = bfe_sim::units::class::soldier_body(&class.record, 1e6, class.getup_time, class.dive_time);
            let is_swbf2_soldier = family == bfe_family::GameFamily::Swbf2
                && class.record.get("base").and_then(bfe_content::Value::as_str) == Some("soldier");
            let swbf2 = is_swbf2_soldier
                .then(|| bfe_sim::units::infantry::turn_scales(&class.record).ok())
                .flatten();
            if is_swbf2_soldier {
                let name = defs.names.text(class.name);
                let side = defs.names.text(class.side);
                // The roll and the stand-up lock last as long as the class's
                // clips, by the rule the simulation's class table reads them.
                use bfe_sim::movement::soldier::swbf2::classes;
                let roll_frames = classes::roll_frames(&content.content, side, name, class.clips);
                let (getup_front, getup_back) = classes::getup_seconds(&content.content, side, name, class.clips);
                swbf2_turn_models[id as usize] = bfe_sim::units::infantry::turn_model(
                    &class.record,
                    side,
                    |path| content.textures.read(path).ok(),
                    roll_frames,
                    getup_front,
                    getup_back,
                    body_constants.max_speed,
                )
                .ok();
            }
            turns[id as usize] = super::input::ClassTurn {
                max_turn: body_constants.max_turn,
                pitch_limits: body_constants.pitch_limits,
                swbf2,
            };
            dive_times[id as usize] = class.dive_time;
            walker_rates[id as usize] = bfe_sim::units::class::droideka_body(&class.record, -1., 0.).speed;
            can_repair[id as usize] = class.weapons.iter().any(|w|defs.weapons[*w].record.get("base").and_then(bfe_content::Value::as_str)==Some("repair"));
            let Some(body) = class.body else {
                continue;
            };
            let key = if class.walker_clips.is_some() {
                format!("{}/{}", defs.names.text(class.side), defs.names.text(class.name))
            } else {
                content.content.actors[body].0.clone()
            };
            classes[id as usize] = names.iter().position(|n| n == &key);
        }
        let mut walker_guns = vec![Vec::new(); classes.len()];
        for class in &defs.classes {
            let (Some(id), Some(model)) = (class.registry_id, class.registry_id.and_then(|id| classes[id as usize])) else { continue };
            walker_guns[id as usize] = class.droideka_guns.iter().map(|gun| {
                let parent = models[model].parents.get(gun.bone).copied().filter(|&p| p >= 0 && gun.bone != 0);
                match (&gun.tips, parent) {
                    (Some(tips), Some(parent)) => (parent as usize, tips.iter().map(|t| [t.x, t.y, t.z]).collect()),
                    _ => (gun.bone, vec![[0.; 3]]),
                }
            }).collect();
        }
        // buildBody: a class's OverrideTexture re-skins its body.
        // A class the world can field but no body draws would fight unseen.
        // In a 2005 battle the soldiers are the 2005 character player's (this registry keeps only
        // the walkers) and the vehicles are drawn as vehicles: neither is this registry's to draw.
        let drawn_elsewhere = |class: &bfe_content::defs::ClassDef| {
            family == bfe_family::GameFamily::Swbf2
                && (class.body.is_none()
                    || class.record.get("base").and_then(bfe_content::Value::as_str) == Some("soldier"))
        };
        for class in &defs.classes {
            if let Some(id) = class.registry_id {
                if classes[id as usize].is_none() && !drawn_elsewhere(class) {
                    eprintln!("native unit admission: class {}/{} has no body model; its units would not be drawn", defs.names.text(class.side), defs.names.text(class.name));
                }
            }
        }
        let world = &content.content.battle.world;
        let lumi = world.get("lumi").and_then(|l| l.get("file")).and_then(bfe_content::Value::as_str)
            .and_then(|file| content.textures.read(&format!("maps/{}/{file}", content.content.battle.map)).ok());
        let light = if content.family == bfe_content_native::GameFamily::Swbf2 {
            super::unit_light::UnitLight::new_swbf2(world, lumi)
        } else {
            super::unit_light::UnitLight::new(world, lumi)
        };
        let sun = serde_json::from_value::<[f64; 3]>(content.map["lighting"]["sunDirection"].clone()).unwrap_or([0., -1., 0.]);
        let sun = { let n = (sun[0] * sun[0] + sun[1] * sun[1] + sun[2] * sun[2]).sqrt().max(1e-9); [sun[0] / n, sun[1] / n, sun[2] / n] };
        let mut skins: Vec<Option<([f64; 4], Vec<Appearance>)>> = (0..classes.len()).map(|_| None).collect();
        for class in &defs.classes {
            let (Some(id), Some(model)) = (class.registry_id, class.registry_id.and_then(|id| classes[id as usize])) else {
                continue;
            };
            let key = format!("{}/{}", defs.names.text(class.side), defs.names.text(class.name));
            let Some((_, skin)) = content.skins.iter().find(|(name, _)| *name == key) else {
                continue;
            };
            let mut maps = [-1.; 4];
            for (slot, texture) in skin.iter().enumerate().take(4) {
                if let Some(texture) = texture {
                    maps[slot] = textures[*texture] as f64;
                }
            }
            let (geometry, total, groups) = &models[model].preview_geometry;
            let mut parts = Vec::new();
            for &(first, count, material) in groups {
                let map = maps.get(material).copied().unwrap_or(-1.) as i32;
                let mut style = appearance::style("model");
                style.depth_test = Some(true);
                style.depth_write = Some(true);
                style.cutoff = Some(-1.);
                let mut part = Appearance::new(bridge, *geometry, *total, style, true, &[map, -1, preview_skin_sample as i32])?;
                part.first = first;
                part.count = count;
                parts.push(part);
            }
            skins[id as usize] = Some((maps, parts));
        }
        let capes = super::capes::Capes::new(content, bridge, textures, &key, |id| Some(models[(*classes.get(id)?)?].bones.as_slice()))?;
        // Units owns the generated actor/node limits. Stop cold registration
        // before either budget fills; a live refusal never creates a rig.
        let mut nodes = views.nodes;
        let first_person = views.admit(content, bridge, textures, &mut units).await?;
        let mut slots = Vec::with_capacity(POOL);
        let per_model = POOL.checked_div(models.len()).unwrap_or(0);
        // Resource creation is cold. A bounded pool lends existing skeletons
        // to later lives; packet bursts and class changes cannot allocate rigs.
        for (model, data) in models.iter().enumerate() {
            crate::loading_work::frame().await;
            bridge.r.core.state.reset();
            for _ in 0..per_model {
                let count = data.inverses.len() + 3;
                if nodes + count > lim::NODES || slots.len() == POOL {
                    break;
                }
                nodes += count;
                let actor = units.actor(data.content, &data.inverses);
                slots.push(Slot {
                    actor,
                    model,
                    identity: None,
                    active: false,
                    weapon: None,
                    mount: None,
                    rider: (-1., false, None, false),
                    rider_resource: None,
                    source: 0.,
                    dead: false,
                    death_pending: false,
                    walker: false,
                    class: 0,
                    cape: Default::default(),
                    primary: 0,
                    throwing: None,
                    repair: Default::default(),
                    toss: None,
                    held: None,
                    blown: false,
                    bubble: None,
                    shield: (0., false, false),
                    roll: (0., [0.; 3]),
                    charge: 0.,
                    gone: None,
                    flash: (0, -1., 0., [0.; 4]),
                    flash_lit: -1.,
                    walker_cast: ([f64::NAN; 8], None),
                    glow: None,
                });
            }
        }
        let mut held = Vec::new();
        let mut held_names = Vec::new();
        let mut weapon_classes = vec![None; registry.weapons.len() + 1];
        for weapon in &defs.weapons {
            crate::loading_work::frame().await;
            bridge.r.core.state.reset();
            let Some(id) = weapon.registry_id else {
                continue;
            };
            if weapon_classes[id as usize].is_some() {
                continue;
            }
            let name = weapon.geometry.map(|name| defs.names.text(name)).unwrap_or("");
            let mut model = super::models::Model::new(content, bridge, textures, name, shadow_cascades)?;
            for row in model.iter_mut().flat_map(|m| m.rows.iter_mut()) {
                row[draw::REC_RECEIVE_SHADOW] = 1.;
            }
            weapon_classes[id as usize] = Some(held.len());
            held.push(model);
            held_names.push(name.to_string());
        }
        let longest = held.iter().flatten().flat_map(|m| &m.bounds).map(super::body_reach::from_origin).fold(0., bfe_pose::js_max);
        for (name, model) in names.iter().zip(&models) {
            crate::loading_work::frame().await;
            super::body_reach::measure(content, &mut units, name, model.content, longest);
        }
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let replay = Some(super::replay::Replay::admit(content).await?);
        bridge.r.core.state.reset();
        let mut preview_held=Vec::new();
        let mut budget = crate::loading_work::Budget::new();
        for weapon in &defs.weapons {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let mut parts=Vec::new();
            if let Some(name)=weapon.geometry.map(|n|defs.names.text(n)) {
                for mesh in content.model_parts(name) {
                    let geometry=mesh.geometry.register(&mut bridge.r,"interface/model")?;
                    let map=mesh.material.texture.map_or(-1,|t|textures[t]as i32);
                    let mut style=appearance::style("model");style.depth_test=Some(true);style.depth_write=Some(true);style.cutoff=Some(-1.);
                    parts.push(Appearance::new(bridge,geometry,mesh.geometry.indices.len(),style,false,&[map])?);
                }
            }
            preview_held.push(parts);
        }
        let bank_names=content.content.battle.anim_meta.get("sets").and_then(|s|s.get("banks")).and_then(bfe_content::Value::as_object)
            .map_or_else(Vec::new,|b|b.entries().filter(|(name,_)|*name!="rifle").map(|(name,_)|name.to_string()).collect::<Vec<_>>());
        let mut preview_banks=vec![0;classes.len()];
        let mut preview_weapons = vec![None; classes.len()];
        for class in &defs.classes {
            if let Some(id) = class.registry_id {
                preview_weapons[id as usize] = class.weapons.first().copied();
                let bank=class.weapons.first().and_then(|w|defs.weapons[*w].record.get("AnimationBank")).and_then(bfe_content::Value::as_str).unwrap_or("rifle");
                preview_banks[id as usize]=bank_names.iter().position(|name|name==bank).map_or(0,|i|i+1);
            }
        }
        let resources = replay.as_ref().unwrap();
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let hulls = Box::new(super::hulls::Hulls::new(content, bridge, textures, resources.collision.clone(), resources.world).await?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let cameras = Box::new(super::cameras::Cameras::new(content, resources.collision.clone(), resources.world)?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let arc_images = particles.textures.clone();
        let mut combat = Box::new(super::combat::Combat::new(
            content,
            particles,
            bridge,
            textures,
            renderer,
            resources.collision.clone(),
            resources.world,
        ).await?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let mut sound = Box::new(super::sound::Sound::new(
            sound,
            resources.collision.clone(),
            resources.world,
        ));
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let items = Box::new(super::items::Views::new(content, bridge, textures, resources.collision.clone(), resources.world, wire_bounds).await?);
        let flags = Box::new(super::flags::Flags::new(content, family, bridge, textures, renderer)?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let turrets = Box::new(super::turrets::Turrets::new(content, bridge, textures, &combat.effect_names, registry.classes.len() + 1).await?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let buildings = super::buildings::Buildings::new(content, bridge, textures, &combat.effect_names, registry.classes.len() + 1).await?;
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let mut animated = super::animated_props::Animated::new(content, bridge, textures)?;
        for slot in &slots {
            animated.bind_actor(&units,slot.actor,slot.model,&models[slot.model].clips);
        }
        units.rider_sources.bind(&hulls.owner.sources, &turrets.owner.sources);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let mut hud = Box::new(hud.admit(bridge, textures, solid, size)?);
        hud.draw_reticles(bridge, renderer);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // The jetpacks' floats sit after the particles', before the arcs'.
        let jets_at = combat.particles.words;
        combat.particles.words += super::jetpacks::FLOATS;
        let jets = Box::new(super::jetpacks::Jetpacks::new(content, bridge, renderer, &combat.effect_names, jets_at)?);
        let arcs = Box::new(super::lightning::Arcs::new(content, bridge, textures, &arc_images, combat.particles.words)?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let guns = super::lightning::Guns::new(content)?;
        let charge_effects = guns
            .charge_effects
            .iter()
            .map(|name| {
                name.as_ref().and_then(|name| {
                    if family == bfe_family::GameFamily::Swbf2 {
                        combat.find_effect_group(name)
                    } else {
                        combat
                            .effect_names
                            .iter()
                            .find(|(known, _)| known == name)
                            .map(|(_, group)| *group)
                    }
                })
            })
            .collect();
        sound.ahead = (guns.ahead.clone(), guns.ids.clone());
        let rumble_feed = crate::app::gamepad::rumble::events::BattleFeed::new(
            family,
            &defs,
            guns.ahead.clone(),
            guns.ids.clone(),
        );
        let (collision, world) = (resources.collision.clone(), resources.world);
        let space_fleet = crate::local::flight_view::Fleet::load(
            content,
            bridge,
            textures,
            shadow_cascades,
            collision.clone(),
            world,
        )
        .await?;
        bridge.r.core.state.reset();
        crate::loading_work::checkpoint().await;
        bridge.r.core.state.reset();
        let shields = Box::new(super::shields::Shields::new(
            content,
            bridge,
            textures,
            &arc_images,
            combat.particles.words + super::lightning::FLOATS,
        )?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // Reserve one disjoint range of transforms per effect producer.
        super::effect_slots::reserve(&mut bridge.r.effects.matrices);
        let holograms = Box::new(super::holograms::Holograms::new(
            content,
            bridge,
            renderer,
            textures,
            &arc_images,
            shields.end(),
            super::effect_slots::POSTS,
        )?);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // The blades' values follow the holograms' in the effect data.
        let blades = Box::new(super::blades::Blades::new(
            content,
            bridge,
            textures,
            &arc_images,
            holograms.end(),
            super::effect_slots::BLADES,
        )?);
        bridge.r.core.state.reset();
        // The map's weather follows the melee effects.
        let rain = super::weather::Rain::new(content, bridge, renderer, resources.collision.clone(), resources.world, blades.end())?.map(Box::new);
        let snow_at = rain.as_ref().map_or(blades.end(), |r| r.end());
        let snow = super::weather::Snow::new(content, bridge, textures, renderer, resources.collision.clone(), resources.world, snow_at)?.map(Box::new);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        // The map's haze and placed clouds, their floats after the snow's.
        let atmosphere_at = snow.as_ref().map_or(snow_at, |s| s.end());
        let atmosphere = super::atmosphere::Atmosphere::new(content, bridge, textures, resources.collision.clone(), resources.world, atmosphere_at)?.map(Box::new);
        bridge.r.core.state.reset();
        let steam_at = atmosphere.as_ref().map_or(atmosphere_at, |a| a.end());
        let steam = super::steam::Steam::new(content, bridge, textures, renderer, steam_at)?.map(Box::new);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let fountains_at = steam.as_ref().map_or(steam_at, |s| s.end());
        let fountains = super::fountains::Fountains::new(content, bridge, textures, renderer, fountains_at)?.map(Box::new);
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        let trails_at = fountains.as_ref().map_or(fountains_at, |f| f.end());
        let trails = Box::new(super::trails::Trails::new(content, bridge, resources.collision.clone(), resources.world, trails_at)?);
        combat.map_effects.jets = fountains.is_some();
        crate::loading_work::frame().await;
        bridge.r.core.state.reset();
        bridge.r.core.state.reset();
        // Weapon actions resolve their clips once, per body and bank.
        let sets = content.content.battle.anim_meta.get("sets");
        fn text<'a>(weapon: &'a bfe_content::defs::WeaponDef, key: &str) -> Option<&'a str> {
            weapon.record.get(key).and_then(bfe_content::Value::as_str)
        }
        let weapon_banks = defs
            .weapons
            .iter()
            .map(|w| {
                (
                    w.registry_id.map_or(0, usize::from),
                    text(w, "AnimationBank").unwrap_or("rifle"),
                    text(w, "base").unwrap_or(""),
                    text(w, "MuzzleFlashEffect"),
                    w.record.get("ShotDelay").and_then(bfe_content::Value::as_f64).unwrap_or(0.),
                )
            });
        let presented = presented::Presented::new(sets, weapon_banks, registry.weapons.len(), &combat.effect_names);
        for model in &mut models {
            model.weapon_clips = presented.clips(sets, &model.clips);
        }
        eprintln!("native unit admission: models={} classes={} slots={} nodes={nodes}", models.len(), classes.iter().flatten().count(), slots.len());
        Ok(Self {
            shot_aim: super::shot_aim::Scene::new(collision.clone(),world,aim_classes),
            mounted_first_person: false,
            family: content.content.battle.family,
            first_person,
            descriptor,
            space_effects: if space_fleet.is_some()
                || content.content.battle.swbf2.as_ref().is_some_and(|s| !s.map_admission.has_terrain)
            {
                super::combat::swbf2::space::SpaceEffects::new(content, &mut combat)?
            } else {
                None
            },
            space_fleet,
            wire_bounds,
            turns,
            swbf2_turn_models,
            units,
            hud,
            cameras,
            combat,
            sound,
            presented,
            arcs,
            jets,
            rain,
            weather_draw: WeatherDraw::Immediate,
            snow,
            atmosphere,
            steam,
            fountains,
            trails,
            near_blends: Default::default(),
            rollers: Vec::with_capacity(16),
            hidden_crew: Vec::with_capacity(64),
            own: (0, 0),
            guns,
            rumble_feed,
            // The defaults, until the player's settings arrive.
            soft: true,
            tick: 0.,
            collision,
            world,
            shields,
            holograms,
            blades,
            lights: Box::new(super::lights::SceneLights::new()),
            held,
            held_names,
            weapon_classes,
            replay,
            hulls,
            turrets,
            buildings,
            animated,
            items,
            flags,
            models,
            classes,
            can_repair,
            class_names,
            skins,
            light,
            sun,
            dt: 0.,
            own_feet: None,
            sun_seen: 1.,
            dive_times,
            walker_rates,
            walker_guns,
            characters: std::collections::HashMap::with_capacity(256),
            preview_weapons,
            preview_banks,
            preview_class:usize::MAX,
            preview_highlight:crate::characters::highlight::Highlight::new(crate::characters::highlight::Highlight::seed()),
            preview_skin,
            preview_held,
            capes,
            slots,
            eye_flash: (-1., 0.),
            walker_flash: None,
            charge_effects,
            swbf2_glows: Vec::with_capacity(64),
            bound: Index::new(POOL),
            visible: 0,
            census: std::env::var_os("BFE_AI_TRACE").map(|_| Box::default()),
            refused: 0,
            frame: 0,
        })
    }
    pub fn frame(
        &mut self,
        receiver: &Receiver,
        tick: f64,
        dt: f64,
        eye: [f64; 3],
        prediction: &super::replay::Replay,
        history: &super::replay::History,
        bridge: &mut Bridge,
    ) {
        if let Some(census) = &mut self.census {
            census.observe(tick, receiver, &self.slots, &self.units.output, &self.units.input, &self.class_names, &self.light);
        }
        self.tick = tick;
        self.own = (receiver.own.id as u32, receiver.own.generation as u32);
        self.dt = dt;
        self.capes.clock += dt.max(0.);
        self.own_feet = None;
        self.hud.frame(bridge, receiver, prediction, dt);
        if let (Some(effects), Some(history)) = (&mut self.space_effects, &receiver.space) {
            let space = prediction.space.as_deref();
            let own = space.and_then(|s| s.override_pose.as_ref());
            // A ship gun's shot does not strike the gun itself.
            let own_gun = match own {
                Some(crate::local::flight_view::OwnSpaceOverride::Chair { chair, .. }) =>
                    prediction.built_body(chair.building).and_then(|body| i32::try_from(body).ok()).unwrap_or(-1),
                _ => -1,
            };
            let (collision, world) = (&self.collision, self.world);
            let mut cast = |from: [f64; 3], along: [f64; 3], reach: f64, shot: bool| {
                let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: along[0], dy: along[1], dz: along[2] };
                let mut collision = collision.borrow_mut();
                let hit = if shot {
                    collision.ray_hit_masked(world, ray, reach, own_gun, bfe_content::collision::mask::ORDNANCE)
                } else {
                    collision.ray_hit(world, ray, reach, -1)
                };
                hit.map(|(_, hit)| hit.distance)
            };
            effects.frame(history, receiver.clock.shown, own, space.map(|s| &s.gun), &mut cast, &mut self.combat);
        }
        self.combat.note_recon(&prediction.recon_shots);
        self.combat.frame(receiver, tick, dt);
        // The Space rounds' models, and their trails into the effects player's batch the
        // combat frame has just opened.
        if let (Some(effects), Some(history)) = (&mut self.space_effects, &receiver.space) {
            effects.round_views(history, receiver.clock.shown, &mut self.combat);
        }
        // SnapshotPresentation samples once for the whole display batch.
        // The unit links then borrow its output by identity and generation.
        receiver.network.borrow_mut().present(tick, -1., prediction.fleet.identity.map_or(-1., |p| p.0));
        {
            let scene = self.shot_aim.borrow();
            let sight = MountedSight {
                input: history,
                collision: &self.collision,
                world: self.world,
                ignored: prediction.mounted_body(receiver).and_then(|id| i32::try_from(id).ok()).unwrap_or(-1),
                own: self.own.0,
                targets: &scene.targets,
                first_person: self.mounted_first_person,
            };
            self.hulls.frame(receiver, tick, dt, &prediction.fleet, &mut self.combat.hull_fx, &sight);
            self.turrets.frame(receiver, prediction.space.as_ref().and_then(|s| s.override_pose.as_ref()), tick, dt, &mut self.combat.hull_fx, &sight);
        }
        // Mounted rounds need the *current* pose, including seat previews.
        // A missing rig leaves the authoritative launch in charge.
        let mut recoiled_slot = None;
        let mut recoiled_turret = None;
        for shot in &prediction.shots {
            if let Some(recon) = shot.recon {
                let (collision, world) = (&self.collision, self.world);
                self.combat.predict_recon(
                    &recon,
                    shot.tick,
                    &mut |from, direction, far| {
                        let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: direction[0], dy: direction[1], dz: direction[2] };
                        collision
                            .borrow_mut()
                            .ray_hit_masked(world, ray, far, -1, bfe_content::collision::mask::ORDNANCE)
                            .map(|(_, hit)| hit.distance)
                    },
                );
                continue;
            }
            let (origin, aim, ignored) = if let Some(gun) = shot.vehicle {
                let Some(ray) = mounted_ray(
                    gun,
                    || self.hulls.gun_pose(gun),
                    || {
                        let mount = prediction.mount_body(receiver, gun.kind, gun.identity).and_then(|b| i32::try_from(b).ok()).unwrap_or(-1);
                        self.turrets.gun_pose(gun, |from, along, reach| {
                            let ray = bfe_sim::collision::Ray { ox: from.x, oy: from.y, oz: from.z, dx: along.x, dy: along.y, dz: along.z };
                            let mask = bfe_content::collision::mask::ORDNANCE;
                            self.collision.borrow_mut().ray_hit_masked(self.world, ray, reach, mount, mask).is_some()
                                || self.shot_aim.borrow().targets.iter().any(|(id, shape)| {
                                    *id != self.own.0 && bfe_sim::units::shapes::segment_shape(from, along, reach, shape).is_some()
                                })
                                || self.slots.iter().any(|slot| {
                                    slot.active && slot.walker && slot.mount.is_none() && slot.identity != Some(self.own)
                                        && self.shields.blocks(Self::shield_pose(slot, &self.units.output), from, along, reach)
                                })
                        })
                    },
                    |kind, identity| prediction.mount_body(receiver, kind, identity),
                ) else {
                    shot.suppressed.set(true);
                    continue;
                };
                let weapon_id = self.guns.ids.get(shot.weapon).copied().unwrap_or(0);
                if let Some(slot) = self.hulls.kick_predicted(gun, self.own.1, weapon_id, shot.button as usize, shot.tick, tick) {
                    recoiled_slot = Some(slot);
                } else if let Some(turret) = self.turrets.kick_predicted(
                    gun,
                    receiver,
                    weapon_id,
                    shot.button as usize,
                    shot.tick,
                    tick,
                ) {
                    recoiled_turret = Some(turret);
                }
                ray
            } else {
                let basis = bfe_presentation::aim::Basis::new::<bfe_presentation::cameras::math::V8>(
                    three::Vector3::new(shot.position[0], shot.position[1], shot.position[2]),
                    shot.aim[0],
                    shot.aim[1],
                    shot.posture,
                    shot.air,
                );
                let [yaw, pitch] = shot.fire;
                let mut origin = [basis.origin.x, basis.origin.y, basis.origin.z];
                let mut aim = [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()];
                if shot.walker {
                    // As the world fires it: from the barrel its gun counter
                    // names, along that gun as it is drawn, turned toward the
                    // point under the reticle as the world's gun turns.
                    let (muzzle, feet, along) = self.walker_muzzle(receiver, shot.gun);
                    let feet = feet.unwrap_or(shot.position);
                    origin = muzzle.unwrap_or([feet[0], feet[1] + 1., feet[2]]);
                    self.walker_flash = muzzle;
                    if let Some(along) = along {
                        aim = along;
                    }
                }
                (origin, aim, -1)
            };
            // Keep the firing ray for effects even when the weapon rig is hidden.
            if shot.vehicle.is_some() || self.combat.mission_effects.is_some() {
                shot.origin.set(Some(origin));
                shot.direction.set(Some(aim));
            }
            let (collision, world) = (&self.collision, self.world);
            self.combat.predict(
                shot.weapon,
                shot.level,
                shot.tick,
                shot.button,
                origin,
                aim,
                shot.spread,
                &mut |from, direction, far| {
                    let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: direction[0], dy: direction[1], dz: direction[2] };
                    collision
                        .borrow_mut()
                        .ray_hit_masked(world, ray, far, ignored, bfe_content::collision::mask::ORDNANCE)
                        .map(|(_, hit)| hit.distance)
                },
            );
        }
        if let Some(slot) = recoiled_slot {
            self.hulls.refresh_recoil(slot, tick);
        }
        if let Some(turret) = recoiled_turret {
            self.turrets.refresh_recoil(turret, tick);
        }
        if let (Some(effects), Some(space_history)) = (&mut self.space_effects, &receiver.space) {
            effects.repose_beams(space_history, receiver.clock.shown, Some(&self.turrets), &mut *self.combat);
        }
        // In a seat the minimap's heading is the seat's or the turret's aim as this frame shows it.
        if let Some(yaw) = self.hulls.seat_yaw.or(self.turrets.gunner_yaw) {
            bridge.hud_model.input[bfe_render::hud_model::layout::HudFrame::PLAYER_YAW] = yaw;
        }
        self.hud.gunner_yaw = self.turrets.gunner_yaw;
        self.buildings.frame(receiver, dt, &mut self.combat.hull_fx);
        self.items.frame_with_recon(receiver, tick, prediction.recon);
        self.items.ride(receiver, &self.hulls, dt);
        self.items.light(&mut self.lights);
        self.items.sync_effects(receiver, &mut self.combat);
        let own = (receiver.own.alive && receiver.own.mount.is_none()).then_some(receiver.own.position);
        self.combat.map_effects.wake(dt, own);
        self.frame = self.frame.wrapping_add(1);
        self.visible = 0;
        self.units.input[f::COMMANDS] = 0.;
        // Mark survivors first, then reclaim vanished identities. A new birth
        // cannot steal a resource whose current record occurs later in a packet.
        for slot in &mut self.slots {
            slot.active = false;
        }
        for row in receiver.active() {
            let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
            if let Some(&slot) = self.bound.get(&key) {
                if self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() == Some(self.slots[slot].model) {
                    self.slots[slot].active = true;
                }
            }
        }
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if !slot.active {
                if let Some(key) = slot.identity.take() {
                    if self.bound.get(&key) == Some(&at) {
                        self.bound.remove(&key);
                    }
                    self.units.network.unbind(slot.actor);
                }
                if let Some(bubble) = slot.bubble.take() {
                    self.shields.release(bubble);
                }
            }
        }
        for row in receiver.active() {
            let kind = row[r::KIND] as u32;
            if kind != k::SOLDIER && kind != k::DROIDEKA {
                continue;
            }
            let Some(model) = self.classes.get(row[r::CLASS_ID] as usize).copied().flatten() else {
                continue;
            };
            let key = (row[r::ID] as u32, row[r::GENERATION] as u32);
            // A class change needs a matching prepared skeleton. Reusing a
            // body slot must reset animation even if generations coincide.
            let slot = if let Some(&slot) = self.bound.get(&key) {
                slot
            } else {
                let Some(slot) = self.slots.iter().position(|s| s.model == model && s.identity.is_none()) else {
                    self.refused += 1;
                    continue;
                };
                self.slots[slot].dead = false;
                self.slots[slot].death_pending = false;
                self.slots[slot].gone = None;
                self.slots[slot].flash.1 = -1.;
                self.slots[slot].cape = Default::default();
                self.slots[slot].throwing = None;
                self.slots[slot].repair.reset();
                self.slots[slot].toss = None;
                self.slots[slot].blown = false;
                self.slots[slot].mount = None;
                self.slots[slot].rider_resource = None;
                self.slots[slot].rider = (-1., false, None, false);
                self.slots[slot].identity = Some(key);
                self.slots[slot].active = true;
                // a walker with a shield look has a bubble.
                if kind == k::DROIDEKA {
                    self.slots[slot].bubble = self.shields.take(row[r::CLASS_ID] as usize);
                }
                self.bound.insert(key, slot);
                let actor = self.slots[slot].actor;
                self.units.reset_binding(actor);
                for operation in [kind::RESET, kind::PRESENTATION_RESET] {
                    let at = self.units.input[f::COMMANDS] as usize * command::STRIDE;
                    let c = &mut self.units.commands[at..at + command::STRIDE];
                    c.fill(0.);
                    c[command::ACTOR] = actor as f64;
                    c[command::KIND] = operation as f64;
                    c[command::YAW] = row[r::YAW];
                    self.units.input[f::COMMANDS] += 1.;
                }
                slot
            };
            if key.0 as f64 != receiver.own.id {
                let actor = self.slots[slot].actor;
                self.units.network.keep(actor, key.0 as f64, key.1 as f64, if kind == k::SOLDIER { 0. } else { 2. }, &receiver.network);
            }
            self.slots[slot].weapon = self.weapon_classes.get(row[r::WEAPON] as usize).copied().flatten();
            self.slots[slot].walker = kind == k::DROIDEKA;
            self.slots[slot].class = row[r::CLASS_ID] as usize;
            // Two guns can share a bank. A reload belongs to the gun that started it.
            let actor = self.slots[slot].actor;
            if self.slots[slot].primary != row[r::WEAPON] as usize
                && self.units.actor_animation(actor).and_then(|a| a.acting()) == Some(bfe_pose::display::RELOAD)
            {
                if let Some(end) = self.command(actor, kind::END_WEAPON) {
                    end[command::ACTION] = -1.;
                }
            }
            self.slots[slot].primary = row[r::WEAPON] as usize;
            self.slots[slot].charge = row[r::CHARGE];
            if kind == k::DROIDEKA {
                // Droideka.rolled: folding, rolling or unfolding (mode 11 on).
                self.slots[slot].shield = (row[r::SHIELD], row[r::SHIELD_ON] != 0., row[r::MODE] >= 11.);
                self.slots[slot].roll = (row[r::MODE], std::array::from_fn(|i| row[r::VELOCITY + i]));
            }
            let lease = super::receiver::seat_lease(row);
            let mut changed = self.slots[slot].mount != lease;
            let turret = lease.and_then(|(id, generation, _)| self.turrets.source(id as f64, generation as f64));
            let rig = lease.and_then(|(id, generation, _)| self.hulls.rig(id as f64, generation as f64));
            let resource = rig.map(|id| (1, id)).or_else(|| turret.map(|id| (2, id)));
            // Retry only while a source prerequisite changes. A missing clip
            // in an already admitted resource must not repeat name lookup
            // every frame; a late hull or turret still rebinds its rider.
            changed |= self.slots[slot].rider_resource != resource;
            if changed {
                self.slots[slot].mount = lease;
                self.slots[slot].rider_resource = resource;
                self.slots[slot].rider = (-1., false, None, false);
                self.slots[slot].source = self.hulls.owner.header[bfe_presentation::layout::vehicle_header::SOURCE_EPOCH];
                if let (Some(rig), Some((_, _, seat))) = (rig, lease) {
                    if let Some((clip, anim, nine)) = self.hulls.rider(rig, seat) {
                        let clips = &self.models[model].clips;
                        let mut pick =
                            clips.iter().position(|(name, _)| name == clip).or_else(|| clips.iter().position(|(name, _)| name == anim));
                        let mut fixed = None;
                        // Data prepared before the riders' own clips (common/riders.json).
                        if pick.is_none() {
                            let standin = match anim {
                                "man_minigun" => Some(("human_minigun_9pose", 4.)),
                                "drivesnowspeeder" | "drivesnowspeedergunner" => Some(("human_drive", 0.)),
                                _ => None,
                            };
                            if let Some((name, frame)) = standin {
                                pick = clips.iter().position(|(n, _)| n == name);
                                fixed = pick.map(|i| frame / clips[i].1);
                            }
                        }
                        self.slots[slot].rider = (pick.map_or(-1., |i| i as f64), fixed.is_some() || !nine, fixed, nine);
                    }
                }
            }
            if let Some(turret) = turret.filter(|_| changed) {
                if let Some((name, nine)) = self.turrets.rider(turret) {
                    let clips = &self.models[model].clips;
                    let pick = clips.iter().position(|(clip, _)| clip == name);
                    self.slots[slot].rider = (pick.map_or(-1., |i| i as f64), !nine, None, nine);
                }
            }
            let dead = if key.0 as f64 == receiver.own.id {
                !receiver.own.alive
            } else if kind == k::SOLDIER {
                matches!(row[r::STATE] as u32, 7 | 8)
            } else {
                row[r::DEAD] != 0.
            };
            if dead && !self.slots[slot].dead {
                self.slots[slot].death_pending = key.0 as f64 != receiver.own.id;
                if key.0 as f64 == receiver.own.id {
                    let at = self.units.input[f::COMMANDS] as usize * command::STRIDE;
                    let c = &mut self.units.commands[at..at + command::STRIDE];
                    c.fill(0.);
                    c[command::ACTOR] = self.slots[slot].actor as f64;
                    c[command::KIND] = kind::DIE as f64;
                    c[command::CLIP] = self.models[model].death_clip;
                    self.units.input[f::COMMANDS] += 1.;
                }
            }
            if !dead && self.slots[slot].dead {
                self.slots[slot].cape = Default::default();
                // The same body is alive again (a first spawn keeps the
                // generation it was admitted with): stand it up, or it
                // keeps its death pose while it walks.
                for operation in [kind::RESET, kind::PRESENTATION_RESET] {
                    let at = self.units.input[f::COMMANDS] as usize * command::STRIDE;
                    let c = &mut self.units.commands[at..at + command::STRIDE];
                    c.fill(0.);
                    c[command::ACTOR] = self.slots[slot].actor as f64;
                    c[command::KIND] = operation as f64;
                    c[command::YAW] = row[r::YAW];
                    self.units.input[f::COMMANDS] += 1.;
                }
            }
            // onDeath: a droid that comes apart, killed on its feet,
            // shorts out the Enhanced way.
            if dead && !self.slots[slot].dead && self.slots[slot].gone.is_none() && self.combat.destruction.chunked(self.slots[slot].class) {
                self.slots[slot].dead = true;
                self.units.refresh_actor(self.slots[slot].actor);
                if let Some(body) = body_of(&self.slots, &self.models, &self.units, &self.held_names, slot) {
                    let body = super::destruction::Body { visible: true, ..body };
                    self.combat.destruction.died(&body);
                }
            }
            self.slots[slot].dead = dead;
            let actor = self.slots[slot].actor;
            let input = &mut self.units.input[f::STRIDE + actor * i::STRIDE..][..i::STRIDE];
            input[i::ID] = row[r::ID];
            input[i::GENERATION] = row[r::GENERATION];
            input[i::AUTHORITATIVE_POSITION..i::AUTHORITATIVE_POSITION + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            input[i::PRESENT] = 1.;
            input[i::OWN] = (row[r::ID] == receiver.own.id) as u8 as f64;
            // RiderSources fills only rows that still name a mounted source.
            // Release its retained frame/lease flags before the next fill so
            // an exited actor cannot remain attached to the departing hull.
            input[i::RIDER] = 0.;
            input[i::LEASE_FACTS] = 0.;
            input[i::MOUNT_ENCLOSED] = 0.;
            input[i::RIDER_ANIMAL] = 0.;
            input[i::SOURCE_PROP] = -1.;
            input[i::SOURCE_TURRET] = turret.map_or(-1., |i| i as f64);
            input[i::RIDER_LIVE] = turret.is_some() as u8 as f64;
            input[i::DEATH_PENDING] = self.slots[slot].death_pending as u8 as f64;
            input[i::DEATH_CLIP] = self.models[model].death_clip;
            input[i::SOURCE_RIG] = rig.map_or(-1., |r| r as f64);
            input[i::RIDER_RESET] = changed as u8 as f64;
            input[i::MOUNT_PRESENT] = lease.is_some() as u8 as f64;
            input[i::RIDER_KIND] = if turret.is_some() {
                2.
            } else if rig.is_some() {
                1.
            } else {
                0.
            };
            input[i::SEAT] = lease.is_some() as u8 as f64;
            // SoldierAnimator scales its dive clip to the class's authored
            // duration. Prediction can override this for the owned body;
            // placement below must not replace either with a fixed duration.
            input[i::DIVE_TIME] = self.dive_times[row[r::CLASS_ID] as usize];
            // Droideka.present plays each mode clip at the class's
            // AnimationSpeed, the player's own droideka included.
            input[i::WALKER_SPEED] = self.walker_rates[row[r::CLASS_ID] as usize];
            if let Some((id, generation, seat)) = lease {
                let pick = self.slots[slot].rider;
                input[i::MOUNT_ID] = id as f64;
                input[i::MOUNT_GENERATION] = generation as f64;
                input[i::MOUNT_ALIVE] = (rig.is_some() || turret.is_some()) as u8 as f64;
                input[i::RIDER_SEAT] = seat as f64;
                input[i::RIDER_CLIP] = pick.0;
                input[i::RIDER_TIMED] = pick.1 as u8 as f64;
                input[i::RIDER_FIXED_TIME] = pick.2.is_some() as u8 as f64;
                input[i::RIDER_TIME] = pick.2.unwrap_or(0.);
                input[i::RIDER_NINE] = pick.3 as u8 as f64;
                input[i::SOURCE_VERSION] = self.slots[slot].source;
            }
            if row[r::ID] != receiver.own.id {
                // The record itself, as network-entity-game.js applies it:
                // what the body shows until (and whenever) the timeline has
                // no sample of this life, never a previous life's last pose.
                input[i::NETWORK] = 0.;
                input[i::POSITION..i::POSITION + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
                input[i::PREVIOUS_POSITION..i::PREVIOUS_POSITION + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
                input[i::VELOCITY..i::VELOCITY + 3].copy_from_slice(&row[r::VELOCITY..r::VELOCITY + 3]);
                input[i::PREVIOUS_VELOCITY..i::PREVIOUS_VELOCITY + 3].copy_from_slice(&row[r::VELOCITY..r::VELOCITY + 3]);
                input[i::YAW] = row[r::YAW];
                input[i::TICK_YAW] = 0.;
                input[i::PITCH] = row[r::PITCH];
                if kind == k::SOLDIER {
                    let state = row[r::STATE] as u32;
                    input[i::POSTURE] = row[r::POSTURE];
                    input[i::AIR] = match state { 1 => 1., 2 => 2., 3 | 8 => 3., 4 => 4., _ => 0. };
                    input[i::DIVE] = match state { 5 => 1., 6 => -1., _ => 0. };
                    input[i::DEAD] = dead as u8 as f64;
                } else {
                    input[i::WALKER_MODE] = row[r::MODE];
                    input[i::WALKER_TIME] = row[r::TIME];
                    input[i::WALKER_LEGS] = row[r::LEGS];
                    input[i::WALKER_ROLL] = row[r::ROLL];
                    input[i::WALKER_LEAN] = row[r::LEAN];
                    input[i::WALKER_REVERSE] = row[r::REVERSE];
                    input[i::DEAD] = row[r::DEAD];
                }
            }
            if row[r::ID] == receiver.own.id {
                input[i::NETWORK] = 0.;
                input[i::POSITION..i::POSITION + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
                input[i::VELOCITY..i::VELOCITY + 3].copy_from_slice(&row[r::VELOCITY..r::VELOCITY + 3]);
                input[i::YAW] = row[r::YAW];
                input[i::PITCH] = row[r::PITCH];
                input[i::POSTURE] = row[r::POSTURE];
                input[i::AIR] = row[r::STATE];
                input[i::DIVE] = receiver.own.dive;
                input[i::DEAD] = (!receiver.own.alive) as u8 as f64;
                if kind == k::DROIDEKA {
                    input[i::WALKER_MODE] = receiver.own.walker_mode as f64;
                    input[i::WALKER_REVERSE] = receiver.own.walker_reverse as u8 as f64;
                    input[i::WALKER_TIME] = receiver.own.walker_time;
                    input[i::WALKER_LEGS] = receiver.own.walker_legs;
                    input[i::WALKER_ROLL] = receiver.own.walker_roll;
                    input[i::WALKER_LEAN] = receiver.own.walker_lean;
                }
                // His own droideka between the server's corrections.
                if let Some(walker) = prediction.walker.filter(|_| kind == k::DROIDEKA) {
                    input[i::POSITION..i::POSITION + 3].copy_from_slice(&walker.position);
                    input[i::VELOCITY..i::VELOCITY + 3].copy_from_slice(&walker.velocity);
                    input[i::YAW] = prediction.view[0];
                    input[i::PITCH] = prediction.view[1];
                    input[i::WALKER_ROLL] = walker.pose[0];
                    input[i::WALKER_LEAN] = walker.pose[1];
                    input[i::WALKER_LEGS] = walker.pose[2];
                    input[i::WALKER_TIME] = walker.pose[3];
                    // The mode of the sample drawn, not of the newest correction.
                    input[i::WALKER_MODE] = walker.mode as f64;
                    input[i::WALKER_REVERSE] = walker.reverse as u8 as f64;
                }
                if let Some(body) = &prediction.displayed {
                    input[i::POSITION..i::POSITION + 3].copy_from_slice(&body.position);
                    input[i::VELOCITY..i::VELOCITY + 3].copy_from_slice(&body.velocity);
                    input[i::YAW] = body.aim_yaw;
                    input[i::PITCH] = body.aim_pitch;
                    input[i::POSTURE] = body.posture as u8 as f64;
                    input[i::AIR] = body.air.map_or(0., |air| air as u8 as f64 + 1.);
                    input[i::DIVE] = body.dive;
                    input[i::DIVE_TIME] = body.dive_time;
                }
            }
            if input[i::OWN] != 0. {
                self.own_feet = Some([input[i::POSITION], input[i::POSITION + 1], input[i::POSITION + 2]]);
            }
            self.visible += usize::from(input[i::PRESENT] != 0. && input[i::OWN] == 0.);
        }
        for field in receiver.publications.iter() {
            if field.row[r::KIND] == k::SUMMARY as f64 && field.row[r::SCHEMA] == 6. {
                if let Some((id, slot)) = super::hud_feed::unit_slot(&field.row, &field.bytes[..field.length]) {
                    self.characters.insert(id, (field.row[r::GENERATION] as u32, slot));
                }
            }
        }
        // Each drawn droideka's guns turn toward the point its aim is on: the
        // player's own as the world finds it (the reticle's line); another
        // player's by the same rule along his camera's line in third person
        // (his view is not known here); a bot's along its eye's line from its
        // published aim. Each to the first surface or body on that line (a
        // bot's guns meet at its quarry, on its line). Its guns turn only
        // while it stands, so nothing is cast for it folded, rolled,
        // unfolding or dead; and the point is cast again only when what it
        // is cast from changes, or the tick (the bodies it may meet move).
        {
            let eyes = self.first_person.enabled || receiver.own.zoom > 1.;
            let (slots, units, scene, characters) = (&mut self.slots, &mut self.units, self.shot_aim.borrow(), &self.characters);
            for slot in slots.iter_mut().filter(|slot| slot.active && slot.walker) {
                let input = &units.input[f::STRIDE + slot.actor * i::STRIDE..][..i::STRIDE];
                let feet = [input[i::POSITION], input[i::POSITION + 1], input[i::POSITION + 2]];
                let (yaw, pitch) = (input[i::YAW], input[i::PITCH]);
                let own = input[i::OWN] != 0.;
                let standing = input[i::WALKER_MODE] < f64::from(bfe_pose::rig::droideka::FOLD) && input[i::DEAD] == 0.;
                let target = match slot.identity.filter(|_| standing) {
                    None => None,
                    Some((id, life)) => {
                        let eyes = if own { eyes } else { !human(characters, &receiver.roster, id, life) };
                        let from = [f64::from(id), feet[0], feet[1], feet[2], yaw, pitch, f64::from(u8::from(eyes)), tick.floor()];
                        if slot.walker_cast.0 != from {
                            let point = if own {
                                scene.walker_target(&receiver.own, feet, yaw, pitch, eyes)
                            } else {
                                scene.walker_point(slot.class, id, feet, yaw, pitch, eyes)
                            };
                            slot.walker_cast = (from, point);
                        }
                        slot.walker_cast.1
                    }
                };
                // The player's own guns bring the barrel each fires next onto
                // the point, as the world's do (the client's gun counter).
                let barrels = match self.walker_guns.get(slot.class).filter(|_| own) {
                    Some(guns) => {
                        let counts = [0, 1].map(|g| guns.get(g).map_or(0, |(_, tips)| tips.len()));
                        bfe_pose::rig::droideka::next_barrels(prediction.walker_next_gun(receiver), &counts[..guns.len().min(2)])
                    }
                    None => [usize::MAX; 2],
                };
                units.aim_walker(slot.actor, target, barrels);
            }
        }
        // Every body of this frame is bound: show what the server said of them.
        self.present_states(receiver, prediction, tick);
        self.present_events(receiver, prediction, tick);
        if self.family != bfe_family::GameFamily::Swbf2 {
            // A bolt's shooter, if he is drawn: his gun origin as last posed.
            let (bound, slots, units) = (&self.bound, &self.slots, &self.units);
            let mut casts = super::lightning::Casts { collision: &self.collision, world: self.world };
            self.arcs.receive(
                receiver,
                |id, generation| {
                    let slot = &slots[*bound.get(&(id, generation))?];
                    let out = &units.output[slot.actor * o::STRIDE..];
                    Some((slot.active && !slot.dead && slot.mount.is_none()).then(|| std::array::from_fn(|axis| out[o::COMBAT_BASIS + axis])))
                },
                &mut casts,
            );
            self.presented.shown[5] = self.arcs.shown;
        }
        // Network-linked rows receive motion from Rust. The retained parent
        // matrices describe placement only and do not reapply network motion.
        let identity = Matrix4::default().elements;
        self.animated.frame(receiver,tick,dt,&self.units,|id,generation| {
            let slot = &self.slots[*self.bound.get(&(id,generation))?];
            (slot.active && !slot.walker).then_some((slot.actor,slot.model))
        });
        for slot in &self.slots {
            let input = &mut self.units.input[f::STRIDE + slot.actor * i::STRIDE..][..i::STRIDE];
            if !slot.active {
                input[i::PRESENT] = 0.;
            }
            // Unit.presentGone: a slot is one life, so its generation is the
            // gone body's own.
            input[i::GONE] = slot.gone.is_some() as u8 as f64;
            input[i::GONE_GENERATION] = input[i::GENERATION];
            input[i::GONE_TIME] = slot.gone.unwrap_or(0.);
            input[i::ACTOR] = slot.actor as f64;
            input[i::ALPHA] = 1.;
            input[i::HELD_CLIP] = -1.;
            input[i::HELD] = 0.;
            if let Some((matrix,time,clip)) = slot.identity.and_then(|(id,generation)|self.animated.held(id,generation)) {
                input[i::HELD] = 1.;
                input[i::HELD_MATRIX..i::HELD_MATRIX+16].copy_from_slice(&matrix);
                input[i::HELD_TIME] = time;
                input[i::HELD_CLIP] = clip as f64;
            }
            input[i::ROOT_QUATERNION + 3] = 1.;
            input[i::POSE_PARENT..i::POSE_PARENT + 16].copy_from_slice(&identity);
            input[i::ATTACHMENT_PARENT..i::ATTACHMENT_PARENT + 16].copy_from_slice(&identity);
        }
        self.units.input[f::SOURCES] = 1.;
        self.units.input[f::VERSION] = VERSION as f64;
        self.units.input[f::FRAME] = self.frame as f64;
        self.units.input[f::DT] = dt;
        self.units.input[f::ACTORS] = self.slots.len() as f64;
        self.units.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&eye);
        // Pose and placement publish skin once into the existing owner banks.
        // Renderer submission below borrows that storage synchronously.
    }
    // Unit.present uses the displayed frustum for animation LOD and the
    // camera distance for its near-only shadow. Network sampling still runs
    // every frame; skipped poses accumulate their visual time in Units.
    pub fn animation_view(&mut self, camera: &crate::scene::MapCamera) {
        self.mounted_first_person = camera.effective_first_person();
        let view = camera.snapshot();
        let projection = view.values[..16].try_into().unwrap();
        let inverse = view.values[16..32].try_into().unwrap();
        let frustum = bfe_render::math::Frustum::from_matrix(&bfe_render::math::mul(projection, inverse));
        self.units.input[f::HAS_VIEW] = 1.;
        self.units.input[f::CAMERA_POSITION..f::CAMERA_POSITION + 3].copy_from_slice(&camera.position);
        for (index, plane) in frustum.planes.iter().enumerate() {
            let at = f::FRUSTUM + index * 4;
            self.units.input[at..at + 3].copy_from_slice(&plane.n);
            self.units.input[at + 3] = plane.c;
        }
    }
    // Use the current predicted pair, with the draw sphere's margin.
    // The seated camera's final attachment still depends on this pose.
    fn pose_frame(&mut self) {
        if let Some(views) = self.combat.map_effects.tracked.as_ref() {
            self.units.pose_frame_with_visibility(Some(&|center, radius| {
                views.eyes.iter().any(|eye| eye.frustum.intersects_sphere(center, radius))
            }));
        } else {
            self.units.pose_frame();
        }
    }

    // VehicleDriver.updateCamera uses an exposed rider's posed head. Advance the
    // mounted body phase before selecting its camera, once per frame; the
    // inactive infantry view has no camera dependency while aboard a hull.
    pub fn prepare_camera(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        camera: &[f64; 16],
    ) -> Option<[f64; 3]> {
        if receiver.own.mount_kind != k::VEHICLE {
            return None;
        }
        self.first_person.frame(&mut self.units, receiver, prediction, &self.guns, camera, 0.);
        self.pose_frame();
        let identity = (receiver.own.id as u32, receiver.own.generation as u32);
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.active && slot.identity == Some(identity))?;
        let row = &self.units.output[slot.actor * o::STRIDE..];
        if row[o::SEAT_VISIBLE] != 1. {
            return None;
        }
        let head = self.models[slot.model].head?;
        let (_, rig) = self.units.rider_source(slot.actor)?;
        let matrix = &rig.tree.node(*rig.bones.get(head)?).matrix_world.elements;
        Some([matrix[12], matrix[13], matrix[14]])
    }
    // Finalize after the camera selector: FirstPersonView hangs below the
    // selected view and consumes this frame's camera-motion cue.
    pub fn finish_frame(&mut self, receiver: &Receiver, prediction: &super::replay::Replay, camera: &[f64; 16], cue: f64, profile: &mut bfe_render::profile::Profile<glow::Context>) {
        let pose_timer = profile.clock();
        // FirstPersonView.light: the player's light, with its sun scaled by
        // whether a 500 m ray from the view toward the sun is clear, eased
        // half the way per 1/30 s.
        if let Some(feet) = self.own_feet {
            if self.family != bfe_family::GameFamily::Swbf2 {
                let ray = bfe_sim::collision::Ray { ox: camera[12], oy: camera[13], oz: camera[14], dx: -self.sun[0], dy: -self.sun[1], dz: -self.sun[2] };
                let blocked = self.collision.borrow_mut().ray_hit(self.world, ray, 500., -1).is_some();
                self.sun_seen += (if blocked { 0. } else { 1. } - self.sun_seen) * (1. - 0.5f64.powf(self.dt.max(0.) * 30.));
            }
            self.first_person.look = first_person_look(self.family, self.light.at(feet), self.sun_seen);
        }
        if receiver.own.mount_kind != k::VEHICLE {
            self.first_person.frame(&mut self.units, receiver, prediction, &self.guns, camera, cue);
            self.pose_frame();
        }
        profile.cpu("unit animation", pose_timer);
        let skin_timer = profile.clock();
        self.units.attachment_frame();
        // Unit.present consumes deathPending only at the historical death.
        // Retain it through earlier samples, then retire it without replaying.
        for slot in &mut self.slots {
            let out = &self.units.output[slot.actor * o::STRIDE..];
            if slot.active && out[o::DEAD] != 0. && out[o::DEATH_PENDING] == 0. {
                slot.death_pending = false;
            }
            // Unit.presentGone keeps the body's clock; a droideka whose death
            // clip played out goes up by itself (goneUp).
            if slot.active && (slot.gone.is_some() || out[o::GONE_BIRTH] != 0.) {
                slot.gone = Some(out[o::GONE_TIME]);
            }
        }
        // Graphics.updateVisible places remote roots after the pose phase.
        // Units.frame deliberately leaves those matrices stale until this
        // draw boundary; both instance culling and rider attachments need
        // the composed root and skin, not the preceding frame's bind pose.
        let mut places = 0;
        let killer = self.cameras.killer();
        self.combat.drop_feet.clear();
        self.combat.drop_sun = self.sun;
        for slot in &self.slots {
            if !slot.active { continue; }
            let input = &self.units.input[f::STRIDE + slot.actor * i::STRIDE..];
            let out = &self.units.output[slot.actor * o::STRIDE..];
            let radius = self.units.body_radius(slot.actor);
            let visible = (0..6).all(|plane| {
                let at = f::FRUSTUM + plane * 4;
                self.units.input[at] * out[o::POSITION]
                    + self.units.input[at + 1] * (out[o::POSITION + 1] + BODY_HEIGHT)
                    + self.units.input[at + 2] * out[o::POSITION + 2]
                    + self.units.input[at + 3] >= -radius
            });
            let hidden_in_space = slot.identity.is_some_and(|id| self.hidden_crew.contains(&id));
            if visible && !hidden_in_space && slot.mount.is_none() && !slot.dead && slot.gone.is_none() && out[o::DEAD] == 0. && out[o::SHADOW_NEAR] != 0. {
                self.combat.drop_feet.push([out[o::POSITION], out[o::POSITION + 1], out[o::POSITION + 2]]);
            }
            if visible || input[i::OWN] != 0. || slot.mount.is_some() || slot.identity == killer {
                self.units.places[places] = slot.actor as u32;
                places += 1;
            }
        }
        self.units.place_actors(places);
        profile.cpu("unit placement and skin", skin_timer);

    }
    // PlayerCombat.presentCharge's glow for every body drawn: the weapon's
    // ChargeUpEffect sits at its fire point as drawn (on the first person
    // arms for the player in that view), its colour and alpha scaled by the
    // charge, and is gone at once when the charge ends or the gun is not
    // drawn.
    fn present_charges(&mut self, own: (u32, u32), prediction: &super::replay::Replay) {
        for at in 0..self.slots.len() {
            let charge = if self.slots[at].active { self.charge(at, own, prediction) } else { None };
            let slot = &self.slots[at];
            let place = charge.and_then(|(weapon, held, most)| {
                let group = self.charge_effects.get(weapon).copied().flatten()?;
                let local = self.guns.muzzles.get(weapon).copied().flatten()?;
                let hand = if slot.identity == Some(own) && self.first_person.enabled {
                    self.first_person.hand_node(&self.units)?
                } else if self.units.output[slot.actor * o::STRIDE + o::GONE] == -1. {
                    return None;
                } else {
                    self.units.actor_node_start(slot.actor) + self.models[slot.model].hand?
                };
                self.units.refresh_actor(slot.actor);
                let node = hand * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
                let mut matrix = Matrix4::default();
                matrix.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
                let mut point = Matrix4::default();
                point.make_translation(local[0], local[1], local[2]);
                matrix.multiply(&point);
                let (mut position, mut turn, mut scale) = (three::Vector3::default(), three::Quaternion::default(), three::Vector3::default());
                matrix.decompose(&mut position, &mut turn, &mut scale);
                Some((group, [position.x, position.y, position.z], [turn.x, turn.y, turn.z, turn.w], (held / if most > 0. { most } else { 1. }).min(1.)))
            });
            let glow = self.slots[at].glow.take();
            self.slots[at].glow = match (place, glow) {
                (Some((group, position, turn, tint)), glow) => self.combat.glow(glow, group, position, turn, tint),
                (None, Some(glow)) => {
                    self.combat.end_glow(glow);
                    None
                }
                (None, None) => None,
            };
        }
    }
    /// The frame's rounds, once its bodies are posed: a bolt leaves the gun
    /// of its shooter as he is drawn now (EntityGameState's `muzzle`: the
    /// fire point of the weapon of his that fires that class of round, on
    /// the first person arms for the player's own in that view; nothing for
    /// a seated or unknown shooter, whose bolt keeps its launch point).
    pub fn present_ordnance(&mut self, receiver: &Receiver, prediction: &super::replay::Replay, dt: f64, bridge: &mut Bridge) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        self.present_charges(own, prediction);
        let scoped = self.cameras.scoped_eye;
        let (bound, slots, units, models, guns, first_person) = (&self.bound, &self.slots, &mut self.units, &self.models, &self.guns, &self.first_person);
        let mut muzzle = |shooter: (u32, u32), round: usize| {
            if shooter == own && scoped {
                return None;
            }
            let slot = &slots[*bound.get(&shooter)?];
            if !slot.active || slot.mount.is_some() {
                return None;
            }
            let weapon = guns.shooters.get(round)?.iter().find(|(class, _)| *class == slot.class)?.1;
            let local = guns.muzzles.get(weapon).copied().flatten()?;
            units.refresh_actor(slot.actor);
            let hand = if shooter == own && first_person.enabled && !slot.dead {
                if units.header[bfe_presentation::layout::unit_header::FIRST_PERSON_VISIBLE] == 0. {
                    return None;
                }
                first_person.hand_node(units)?
            } else {
                units.actor_node_start(slot.actor) + models[slot.model].hand?
            };
            let node = hand * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
            let mut matrix = Matrix4::default();
            matrix.elements.copy_from_slice(&units.nodes[node..node + 16]);
            let mut point = three::Vector3::new(local[0], local[1], local[2]);
            point.apply_matrix4(&matrix);
            Some([point.x, point.y, point.z])
        };
        // The drawn bodies' hit shapes, as the frame's shot scene took them
        // (online/shot_aim.rs), but for the player's own.
        let scene = self.shot_aim.borrow();
        let strike = |from: [f64; 3], direction: [f64; 3], length: f64| {
            let (from, direction) = (three::Vector3::new(from[0], from[1], from[2]), three::Vector3::new(direction[0], direction[1], direction[2]));
            scene
                .targets
                .iter()
                .filter(|(id, _)| *id != own.0)
                .filter_map(|(_, shape)| bfe_sim::units::shapes::segment_shape(&from, &direction, length, shape))
                .fold(None, |nearest: Option<f64>, distance| Some(nearest.map_or(distance, |n| n.min(distance))))
        };
        self.combat.draw(dt, own, scoped, &mut muzzle, &strike, &mut self.lights, bridge);
        self.combat.ride(receiver, &self.hulls, dt);
    }
    /// Lightning.update, once the frame's bodies are posed. A bolt held to
    /// its shooter starts at his gun origin as he is drawn now
    /// (PlayerCombat.drawnGunOrigin: nowhere while he is dead or mounted).
    /// The Enhanced look also reads every drawn body: who is charging an
    /// arc caster, where guns and shields are, and the bones of the ones
    /// a bolt strikes. `camera` is the view's world matrix, `projection`
    /// its projection matrix and `height` the frame's height in pixels.
    pub(crate) fn present_arcs(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        dt: f64,
        camera: &Matrix4,
        projection: &[f64],
        height: f64,
        characters: Option<&mut crate::characters::Characters>,
        bridge: &mut Bridge,
    ) {
        let mut turn = three::Quaternion::default();
        turn.set_from_rotation_matrix(camera);
        let eye = [camera.elements[12], camera.elements[13], camera.elements[14]];
        // ArcLightning's view layer: with the first person arms shown, the
        // crackle on the player's own gun and a strike on his arms are
        // drawn with the arms, after them.
        let arms = self.first_person.arc_pose(&self.units, &self.guns);
        self.arcs.begin(dt, eye, [turn.x, turn.y, turn.z, turn.w], arms);
        let mut aims = 0;
        for slot in &self.slots {
            if slot.active { self.units.places[aims] = slot.actor as u32; aims += 1; }
        }
        self.units.aim_frame(aims);
        if self.arcs.reads_units() {
            let cockpit = self.hulls.cockpit();
            let own = (receiver.own.id as u32, receiver.own.generation as u32);
            // The local player's charge is his predicted weapon's; everyone
            // else's is their record's charge step (applyChargeStep: 63
            // steps of the weapon's longest hold).
            let own_hold = prediction.weapons().nth(prediction.selected()[0] as usize).filter(|weapon| weapon.charging).map(|weapon| weapon.held);
            for at in 0..self.slots.len() {
                let slot = &self.slots[at];
                if !slot.active {
                    continue;
                }
                let mine = slot.identity == Some(own);
                let caster = self.guns.casters.get(slot.class).copied().flatten();
                let color = self.guns.colors.get(slot.primary).copied().flatten();
                let most = self.guns.holds.get(slot.primary).copied().unwrap_or(0.);
                let pressed = if mine { own_hold.unwrap_or(0.) } else { slot.charge / 63. * most };
                // Arc bolts read a caster's muzzle; crackle reads a charged
                // gun. Other bodies supply their bones only if prepare asks.
                let needs_muzzle = caster.is_some() || color.is_some() && pressed > 0. || mine && self.first_person.enabled;
                if needs_muzzle { self.units.refresh_actor(slot.actor); }
                let out = &self.units.output[slot.actor * o::STRIDE..];
                // In first person the player's own gun is the arms' gun.
                let eyes = mine && self.first_person.enabled && !slot.dead;
                let hand = if !needs_muzzle { None } else if eyes { self.first_person.hand_node(&self.units) } else { self.models[slot.model].hand.map(|hand| self.units.actor_node_start(slot.actor) + hand) };
                let hand = hand.map(|hand| {
                    let node = hand * bfe_presentation::layout::unit_node::STRIDE
                        + bfe_presentation::layout::unit_node::WORLD;
                    let mut matrix = Matrix4::default();
                    matrix.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
                    matrix
                });
                // combat.firePoint: the muzzle of a gun in his hand.
                let fire_point = |weapon: usize| {
                    let local = self.guns.muzzles.get(weapon).copied().flatten()?;
                    let mut point = three::Vector3::new(local[0], local[1], local[2]);
                    point.apply_matrix4(hand.as_ref()?);
                    Some([point.x, point.y, point.z])
                };
                let seated = slot.mount.is_some();
                let hidden = out[o::SEAT_VISIBLE] == 0. || out[o::GONE] == -1. || eyes || cockpit.hides(slot.mount);
                let bubble = slot.bubble.and_then(|bubble| self.shields.shell(bubble));
                let Some(identity) = slot.identity else { continue };
                let facts = super::lightning::Unit {
                    identity,
                    held: self.units.input[f::STRIDE + slot.actor * i::STRIDE + i::HELD] != 0.,
                    dead: slot.dead,
                    mounted: seated,
                    walker: slot.walker,
                    first_person: mine && self.first_person.enabled,
                    own: mine,
                    shown: !hidden,
                    root: std::array::from_fn(|axis| out[o::POSITION + axis]),
                    origin: (!slot.dead && !seated).then(|| std::array::from_fn(|axis| out[o::COMBAT_BASIS + axis])),
                    muzzle: caster.and_then(|(weapon, _)| fire_point(weapon)),
                    current_muzzle: fire_point(slot.primary),
                    cone: caster.map(|(_, cone)| cone),
                    color,
                    charging: color.is_some() && most > 0. && pressed > 0.,
                    pressed,
                    max_pressed: if most > 0. { most } else { 1. },
                    shield: bubble,
                };
                self.arcs.list(at, &facts);
            }
        }
        let (bound, slots, units) = (&self.bound, &self.slots, &self.units);
        self.arcs.prepare(|shooter| {
            let slot = &slots[*bound.get(&shooter)?];
            let out = &units.output[slot.actor * o::STRIDE..];
            (slot.active && !slot.dead && slot.mount.is_none()).then(|| std::array::from_fn(|axis| out[o::COMBAT_BASIS + axis]))
        });
        for at in 0..self.slots.len() {
            if !self.slots[at].active || !self.arcs.wants_pose(at) {
                continue;
            }
            // Bone i is node i + 2 of the actor's posed tree.
            let slot = &self.slots[at];
            self.units.refresh_actor(slot.actor);
            let start = self.units.actor_node_start(slot.actor) + 2;
            let nodes = &self.units.nodes;
            let model = &self.models[slot.model];
            let parent = |bone: usize| usize::try_from(model.parents[bone]).ok();
            self.arcs.pose(at, &model.bones, parent, |bone| {
                let node = (start + bone) * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
                nodes[node..node + 16].try_into().unwrap()
            });
        }
        let mut casts = super::lightning::Casts { collision: &self.collision, world: self.world };
        self.arcs.finish(&mut casts, projection, height, &mut self.lights, bridge);
        self.combat.present_sniper(camera, projection, height, &mut self.lights, bridge);
        self.presented.shown[12] = self.combat.total_streaks;
        self.present_flashes(receiver, None, false, dt, bridge);
        self.present_jets(dt, characters, bridge);
    }
    /// Step 2005 emitter power bursts, bone smolders, and queued lightning bolts after
    /// 2005 characters are posed and before the frame's particle pass steps.
    pub(crate) fn present_swbf2_powers(
        &mut self,
        receiver: &Receiver,
        characters: &mut crate::characters::Characters,
        dt: f64,
    ) {
        let collision = &self.collision;
        let world = self.world;
        let mut cast = |from: [f64; 3], dir: [f64; 3], length: f64| {
            let ray = bfe_sim::collision::Ray {
                ox: from[0],
                oy: from[1],
                oz: from[2],
                dx: dir[0],
                dy: dir[1],
                dz: dir[2],
            };
            collision
                .borrow_mut()
                .ray_hit(world, ray, length, -1)
                .map(|(_, hit)| hit.distance)
        };
        self.combat
            .present_swbf2_powers(receiver, characters, dt, &mut cast);
        let lights = &mut self.lights;
        if let Some(mission) = &mut self.combat.mission_effects {
            mission.flash_blast_lights(self.tick, |position, rgb, radius, duration| lights.flash(position, rgb, radius, duration));
        }
    }
    /// Update live 2005 CTF flag models, cloth banners, and lights after 2005 characters are posed.
    pub(crate) fn present_swbf2_flags(
        &mut self,
        receiver: &Receiver,
        characters: &mut crate::characters::Characters,
        spectator: bool,
        own_first_person: bool,
        bridge: &mut Bridge,
    ) {
        self.flags.present(
            receiver,
            characters,
            &self.characters,
            &self.hud,
            &self.hulls,
            &self.light,
            &mut self.lights,
            spectator,
            own_first_person,
            bridge,
        );
    }
    /// The local player's predicted primary weapon charge state:
    /// - `Some(Some((registry_weapon, held, max_pressed)))` while holding a charge
    /// - `Some(None)` when predicted and not charging (clears immediately on fire/cancel
    ///   without falling back to a stale wire snapshot)
    /// - `None` when no predicted primary weapon is present
    pub(crate) fn predicted_primary_charge(
        &self,
        prediction: &super::replay::Replay,
    ) -> Option<Option<(usize, f64, f64)>> {
        let wanted = prediction.selected()[0];
        let mut count = 0usize;
        for weapon in prediction.weapons() {
            let channel = self.hud.weapon_channel(weapon.def.0).unwrap_or(0);
            if channel != 0 {
                continue;
            }
            if count as f64 == wanted {
                if !weapon.charging {
                    return Some(None);
                }
                let id = self
                    .presented
                    .definitions
                    .get((weapon.def.0 as usize).checked_sub(1)?)?
                    .2;
                let most = self.guns.holds.get(id).copied().unwrap_or(0.);
                let most = if most > 0. {
                    most
                } else if weapon.limit.is_finite() && weapon.limit > 0. {
                    weapon.limit
                } else {
                    return Some(None);
                };
                return Some(Some((id, weapon.held, most)));
            }
            count += 1;
        }
        None
    }
    /// Lightning arcs for a 2005 battle whose soldiers live in `Characters` rather than `Units`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn present_swbf2_arcs(
        &mut self,
        receiver: &Receiver,
        prediction: &super::replay::Replay,
        characters: &mut crate::characters::Characters,
        arms: Option<&super::first_person2::Views>,
        dt: f64,
        camera: &Matrix4,
        projection: &[f64],
        height: f64,
        bridge: &mut Bridge,
    ) {
        self.arcs.sync_epoch(receiver.epoch);
        let mut turn = three::Quaternion::default();
        turn.set_from_rotation_matrix(camera);
        let eye = [camera.elements[12], camera.elements[13], camera.elements[14]];
        let arms_visible = arms.is_some_and(|a| a.is_visible());
        self.arcs.begin(dt, eye, [turn.x, turn.y, turn.z, turn.w], arms.and_then(|a| a.arc_pose()));
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let own_charge = self.predicted_primary_charge(prediction);
        let guns = &self.guns;
        if self.arcs.reads_units() {
            let mission = self.combat.mission_effects.as_deref();
            characters.list_for_arcs(
                receiver,
                guns,
                arms,
                own_charge,
                |class| mission.and_then(|m| m.powers.class_lightning_cone(class)),
                &mut self.arcs,
            );
        }
        let mut casts = super::lightning::Casts {
            collision: &self.collision,
            world: self.world,
        };
        // The 2005 soldier lives in Characters, outside the 2004 replica
        // slot table. Bind the bolt after the current body and arms are posed.
        let mut origin = |id| {
            if !characters.is_alive(id) {
                return None;
            }
            let class = characters.class_registry(id)?;
            let caster = guns.casters.get(class).copied().flatten();
            Some(match caster {
                Some((weapon, _)) if id == own && arms_visible => {
                    arms?.fire_point_world_with_fallback(weapon, guns.muzzles[weapon])
                }
                Some((weapon, _)) => characters.weapon_fire_point_world(id, weapon, guns.muzzles[weapon]),
                None => characters.hand_world(id),
            })
        };
        self.arcs.receive(receiver, |id, life| origin((id, life)), &mut casts);
        if let Some(mission) = &mut self.combat.mission_effects {
            mission.powers.drain_bolts(&mut self.arcs, &mut casts);
        }
        self.presented.shown[5] = self.arcs.shown;
        self.arcs.prepare(|id| origin(id).flatten());
        characters.pose_for_arcs(&mut self.arcs);
        self.arcs.finish(&mut casts, projection, height, &mut self.lights, bridge);
        self.combat.present_sniper(camera, projection, height, &mut self.lights, bridge);
        self.presented.shown[12] = self.combat.total_streaks;
        self.present_flashes(receiver, Some(characters), arms_visible, dt, bridge);
        self.present_jets(dt, Some(characters), bridge);
    }
    // updateJetFlame for every body drawn: a soldier jetting and
    // alive (`soldier.air === "jet"`) burns at his ribcage as posed this
    // frame, with the Enhanced flame and wake or, in Classic, his class's
    // JetExhaust effect.
    fn present_jets(
        &mut self,
        dt: f64,
        characters: Option<&mut crate::characters::Characters>,
        bridge: &mut Bridge,
    ) {
        self.jets.begin();
        if let Some(characters) = characters {
            characters.present_jets(&mut self.jets, &mut self.combat, dt);
        }
        for at in 0..self.slots.len() {
            let slot = &self.slots[at];
            let (true, false, Some(unit), Some(chest)) = (slot.active, slot.walker, slot.identity, self.models[slot.model].chest) else {
                continue;
            };
            let out = &self.units.output[slot.actor * o::STRIDE..];
            // Air::Jet on the wire and in the own body's prediction.
            let active = out[o::AIR] == 4. && !slot.dead && out[o::GONE] != -1.;
            let velocity = std::array::from_fn(|axis| out[o::VELOCITY + axis]);
            if active { self.units.refresh_actor(slot.actor); }
            // Bone i is node i + 2 of the actor's posed tree.
            let node = (self.units.actor_node_start(slot.actor) + 2 + chest) * bfe_presentation::layout::unit_node::STRIDE
                + bfe_presentation::layout::unit_node::WORLD;
            let mut matrix = Matrix4::default();
            matrix.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
            let (mut position, mut turn, mut scale) = (three::Vector3::default(), three::Quaternion::default(), three::Vector3::default());
            matrix.decompose(&mut position, &mut turn, &mut scale);
            let position = [position.x, position.y, position.z];
            let turn = [turn.x, turn.y, turn.z, turn.w];
            let class = slot.class;
            self.jets.update(unit, class, active, position, turn, velocity, dt);
            if active && !self.jets.enhanced_for(class) {
                if let Some(group) = self.jets.classic(class) {
                    self.combat.flame(unit, group, position, velocity, turn);
                }
            }
        }
        self.jets.finish(self.soft, &mut self.lights, bridge);
        self.presented.shown[13] = self.jets.draws.saturating_add(self.combat.jets.started.into());
    }
    // updateFlashes, for every body: the flash model sits at the
    // muzzle of the gun in his hand (0.6 of its size, FLASH_SCALE) while the
    // flash lasts and that gun is the one drawn, at full alpha for the
    // first half of its time and fading through the second. The earlier build
    // counts the flash down once a simulation tick (Combat.update), the
    // first time on the tick of the shot, so a rifle's 0.025 s flash shows
    // for one tick however fast frames are drawn; the time left here is
    // counted from the ticks gone by the same way. The earlier build also lights
    // the scene from it; there are no such lights here.
    fn present_rig_flashes(&mut self, receiver: &Receiver, dt: f64, bridge: &mut Bridge) {
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let tick = self.tick.floor();
        for at in 0..self.slots.len() {
            let slot = &mut self.slots[at];
            if !slot.active || slot.flash.1 < 0. {
                continue;
            }
            let (weapon, fired, length, color) = slot.flash;
            let eyes = slot.identity == Some(own) && self.first_person.enabled && !slot.dead;
            // FirstPersonView.update counts the arms' flash down by frames:
            // whole on the frame of the shot, then less each frame's time.
            let left = if eyes {
                self.eye_flash = if self.eye_flash.0 == fired { (fired, self.eye_flash.1 - dt) } else { (fired, length) };
                self.eye_flash.1
            } else {
                length - ((tick - fired).max(0.) + 1.) / 60.
            };
            if left <= 0. {
                slot.flash.1 = -1.;
                continue;
            }
            let out = &self.units.output[slot.actor * o::STRIDE..];
            // A droideka (seen from outside) flashes at the barrel its round
            // left: its own predicted round's, another's newest launch.
            let matrix = if slot.walker && !eyes {
                let near = if slot.identity == Some(own) {
                    self.walker_flash
                } else {
                    slot.identity.and_then(|id| self.combat.latest_launch(id)).map(|(point, _)| point)
                };
                let guns = self.walker_guns.get(slot.class);
                near.zip(guns).and_then(|(near, guns)| walker_flash(&mut self.units, guns, slot.actor, near))
            } else {
                // FirstPersonView.flash: in that view the player's own flash
                // sits on the arms' gun, while the arms are shown.
                let hand = if eyes {
                    self.first_person.hand_node(&self.units).filter(|_| self.units.header[bfe_presentation::layout::unit_header::FIRST_PERSON_VISIBLE] != 0.)
                } else if out[o::GONE] == -1. || slot.held.is_none() || slot.held != self.weapon_classes.get(weapon).copied().flatten() {
                    None
                } else {
                    self.models[slot.model].hand.map(|hand| self.units.actor_node_start(slot.actor) + hand)
                };
                match (hand, self.guns.muzzles.get(weapon).copied().flatten()) {
                    (Some(hand), Some(point)) => {
                        self.units.refresh_actor(slot.actor);
                        let node = hand * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
                        let mut matrix = Matrix4::default();
                        matrix.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
                        let mut local = Matrix4::default();
                        local.compose(
                            &three::Vector3::new(point[0], point[1], point[2]),
                            &three::Quaternion::default(),
                            &three::Vector3::new(FLASH_SCALE, FLASH_SCALE, FLASH_SCALE),
                        );
                        matrix.multiply(&local);
                        Some(matrix)
                    }
                    _ => None,
                }
            };
            let Some(matrix) = matrix else {
                continue;
            };
            // Its light (`FlashLightRadius` for `FlashLightDuration`), lit
            // once for each round where the flash is.
            if slot.flash_lit != fired {
                slot.flash_lit = fired;
                if let Some((rgb, radius, duration)) = self.guns.flash_lights.get(weapon).copied().flatten() {
                    let e = &matrix.elements;
                    self.lights.flash([e[12], e[13], e[14]], rgb, radius, duration);
                }
            }
            let opacity = color[3] * (2. * left / length.max(1e-3)).min(1.);
            let shown = if eyes {
                self.combat.particles.flash_view(bridge, &matrix.elements, &color[..3], opacity)
            } else {
                self.combat.particles.flash(bridge, &matrix.elements, &color[..3], opacity)
            };
            if shown {
                self.presented.shown[10] += 1;
            }
        }
        // Mounted vehicle and turret flashes in 2004 battles (same shared flash
        // mesh and dynamic light path as infantry, for both renderers).
        let mut at = 0;
        while at < self.presented.mounted_flashes.len() {
            let entry = &mut self.presented.mounted_flashes[at];
            let mf = if entry.recon {
                self.guns.recon_flashes.get(entry.weapon).copied().flatten()
            } else {
                self.guns.mounted_flashes.get(entry.weapon).copied().flatten()
            };
            let Some(mf) = mf else {
                self.presented.mounted_flashes.swap_remove(at);
                continue;
            };
            let left = mf.length - ((tick - entry.fired).max(0.) + 1.) / 60.;
            if left <= 0. {
                self.presented.mounted_flashes.swap_remove(at);
                continue;
            }
            if !entry.lit {
                entry.lit = true;
                if let Some((rgb, radius, duration)) = mf.light {
                    self.lights.flash(entry.position, rgb, radius, duration);
                }
            }
            if mf.scale > 0. {
                let mut dir = three::Vector3::new(entry.direction[0], entry.direction[1], entry.direction[2]);
                if dir.length_sq() > 1e-8 {
                    dir.normalize();
                } else {
                    dir = three::Vector3::new(0., 0., 1.);
                }
                let mut turn = three::Quaternion::default();
                turn.set_from_unit_vectors(&three::Vector3::new(0., 0., 1.), &dir);
                let mut matrix = Matrix4::default();
                matrix.compose(
                    &three::Vector3::new(entry.position[0], entry.position[1], entry.position[2]),
                    &turn,
                    &three::Vector3::new(mf.scale, mf.scale, mf.scale),
                );
                let opacity = mf.color[3] * (2. * left / mf.length.max(1e-3)).min(1.);
                if self.combat.particles.flash(bridge, &matrix.elements, &mf.color[..3], opacity) {
                    self.presented.shown[10] += 1;
                }
            }
            at += 1;
        }
    }
    fn present_flashes(
        &mut self,
        receiver: &Receiver,
        characters: Option<&mut crate::characters::Characters>,
        arms_visible: bool,
        dt: f64,
        bridge: &mut Bridge,
    ) {
        self.present_repair_effects(receiver);
        if self.combat.mission_effects.is_none() {
            self.present_rig_flashes(receiver, dt, bridge);
            return;
        }
        self.present_mission_rig_flashes(receiver, bridge);
        self.present_swbf2_barrel_flashes(receiver, characters, arms_visible, bridge);
    }
    /// The looks the player's settings choose them.
    /// A class registry id's name ("" when unknown).
    pub fn class_name(&self, id: usize) -> &str {
        self.class_names.get(id).map_or("", String::as_str)
    }

    /// The definition-to-registry mapping and prediction policy shared with
    /// the muzzle flashes and shot sounds.
    pub(crate) fn shot_weapons(&self) -> &super::lightning::Guns {
        &self.guns
    }
    /// The own body's feet as drawn, for its footsteps (PlayerSounds.updateFeet
    /// and updateDroideka read the same bones): the heights of a soldier's
    /// two foot bones, or a droideka's three lower legs, above the body's
    /// origin. NaN where there is no posed bone.
    pub fn own_feet(&mut self, receiver: &Receiver) -> [f64; 3] {
        use bfe_presentation::layout::unit_node::{STRIDE, WORLD};
        let mut feet = [f64::NAN; 3];
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let Some(&slot) = self.bound.get(&own) else { return feet };
        let s = &self.slots[slot];
        if !s.active || s.dead {
            return feet;
        }
        // Posed even while the first-person view hides it.
        self.units.refresh_actor(s.actor);
        let bones: &[&str] = if s.walker { &["bone_l_leg2", "bone_r_leg2", "bone_b_leg2"] } else { &["bone_l_foot", "bone_r_foot"] };
        let start = self.units.actor_node_start(s.actor);
        let origin = self.units.output[s.actor * o::STRIDE + o::POSITION + 1];
        for (foot, name) in feet.iter_mut().zip(bones) {
            if let Some(bone) = self.models[s.model].bones.iter().position(|b| b == name) {
                *foot = self.units.nodes[(start + 2 + bone) * STRIDE + WORLD + 13] - origin;
            }
        }
        feet
    }
    /// The player's volumes: master, effects, ambience, music, voice, interface.
    pub fn set_volumes(&mut self, volumes: [f64; 6]) {
        self.sound.volumes = volumes;
    }
    /// The player's audio settings: SOUND, OUTPUT, DYNAMICS, MONO, CLARITY.
    pub fn set_audio(&mut self, settings: &super::sound_output::AudioSettings) {
        self.sound.set_audio(settings);
    }
    pub fn set_looks(&mut self, looks: Looks) {
        self.arcs.enhanced = looks.arcs;
        self.shields.enhanced = looks.shields;
        self.trails.enhanced = looks.shields;
        self.soft = looks.soft_particles;
        self.combat.enhanced_bolts = looks.bolts;
        self.turrets.enhanced_flashes = looks.bolts;
        self.combat.enhanced_sniper = looks.sniper;
        self.combat.enhanced_rockets = looks.rockets;
        self.jets.enhanced = looks.jetpack;
        self.hud.set_reticle_enhanced(looks.reticle);
        if let Some(rain) = &mut self.rain {
            rain.enhanced = looks.rain && !rain.own;
        }
        self.combat.map_effects.enhanced = looks.environment;
        if self.combat.destruction.enhanced && !looks.destruction {
            self.combat.destruction.clear();
        }
        self.combat.destruction.enhanced = looks.destruction;
        if let Some(mission) = &mut self.combat.mission_effects {
            mission.set_enhanced_exhaust(looks.exhaust);
            mission.set_enhanced_rockets(looks.rockets);
        }
    }
    /// The softParticles setting: particles and arcs fade where they meet
    /// the scene, which needs the frame's depth copy.
    pub fn soft_particles(&self) -> bool {
        self.soft
    }
    /// Whether the frame being prepared draws heat haze, which reads the
    /// frame's depth copy whatever the softParticles setting.
    pub fn haze_drawn(&self) -> bool {
        self.combat.particles.haze_drawn()
    }
    /// Whether the scene's colour image is half-float: the heat haze's, blur
    /// particles' and fountains' copies of the scene are made the same kind.
    /// The window's own size, for the copies that stop at it.
    pub fn set_window(&mut self, window: [i32; 2]) {
        if let Some(material) = &mut self.combat.particles.refraction {
            material.window = window;
        }
    }
    pub fn set_scene_wide(&mut self, wide: bool) {
        self.combat.particles.haze_scene_wide(wide);
        if let Some(fountains) = &mut self.fountains {
            fountains.set_scene_wide(wide);
        }
    }
    // ShieldBubble.facts for a slot's droideka, from its drawn body.
    fn shield_facts(&self, slot: usize) -> super::shields::Facts {
        Self::shield_pose(&self.slots[slot], &self.units.output)
    }
    fn shield_pose(slot: &Slot, output: &[f64]) -> super::shields::Facts {
        let out = &output[slot.actor * o::STRIDE..];
        super::shields::Facts {
            class: slot.class,
            position: std::array::from_fn(|axis| out[o::POSITION + axis]),
            yaw: out[o::YAW],
            value: slot.shield.0,
            on: slot.shield.1,
            dead: slot.dead,
            rolled: slot.shield.2,
        }
    }
    /// Weather.update once the camera is posed: the rain's draws, and its
    /// cover cache's texture when cells changed.
    /// Destruction.update: the droids it tracks as drawn now, then what it
    /// asks for (bodies to hide, lights) and its draws.
    fn present_destruction(&mut self, dt: f64, eye: [f64; 3], bridge: &mut Bridge) {
        // Off-screen skins are placed only when a visual reader needs them.
        // Active destruction effects still need their current bone positions.
        for unit in self.combat.destruction.tracked_bodies() {
            if let Some(&slot) = self.bound.get(&unit) {
                if self.slots[slot].active { self.units.refresh_actor(self.slots[slot].actor); }
            }
        }
        let (slots, models, units, names) = (&self.slots, &self.models, &self.units, &self.held_names);
        // A 2005 droid shorting out is drawn by the characters: its bones as they posed it.
        let bones = &self.presented.swbf2_bones;
        let mut lookup = |unit: (u32, u32)| {
            slots.iter().position(|s| s.active && s.identity == Some(unit)).and_then(|i| body_of(slots, models, units, names, i)).or_else(|| {
                bones.iter().find(|b| b.unit == unit).map(|b| crate::online::destruction::Body {
                    unit,
                    class: b.class,
                    walker: false,
                    dead: true,
                    visible: true,
                    position: b.position,
                    velocity: [0.; 3],
                    names: &b.names,
                    parents: &b.parents,
                    nodes: &b.world,
                    stride: 16,
                    at: 0,
                    weapon: None,
                })
            })
        };
        self.combat.destruction.stations(self.buildings.station_frames());
        for at in self.buildings.newly_wrecked() {
            self.combat.building_wrecked(at);
        }
        self.combat.destruction.frame(dt, eye, &mut lookup);
        let hidden = std::mem::take(&mut self.combat.destruction.hidden);
        for unit in &hidden {
            if let Some(slot) = self.slots.iter_mut().find(|s| s.identity == Some(*unit)) {
                slot.gone.get_or_insert(0.);
            }
        }
        self.combat.destruction.hidden = hidden;
        for (flash, position, color, radius, amount) in std::mem::take(&mut self.combat.destruction.lights) {
            if flash {
                self.lights.flash(position, color, radius, amount);
            } else {
                self.lights.add(position, color, radius, amount);
            }
        }
        for (definition, position) in std::mem::take(&mut self.combat.destruction.sounds) {
            self.sound.explosion(definition, position);
        }
        self.combat.destruction.draw(bridge);
    }
    /// Called before either mounted or on-foot pose selection.
    pub(crate) fn begin_headset_frame(&mut self, active: bool, eyes: Option<&[crate::scene::View; 2]>) {
        self.combat.map_effects.tracked = eyes.map(super::weather::tracked_views);
        self.weather_draw = if active { WeatherDraw::Pending } else { WeatherDraw::Immediate };
    }

    /// Finish a deferred gather before the renderer reads the shared rows.
    /// If wgpu fails afterwards, replace just those trailing rows for GL.
    pub(crate) fn publish_headset_weather(
        &mut self,
        eyes: Option<&[crate::scene::View; 2]>,
        gpu: &mut crate::resources::Resources,
        bridge: &mut Bridge,
    ) {
        use bfe_render::effects::IN_DRAWS;
        let first = match self.weather_draw {
            WeatherDraw::Pending => true,
            WeatherDraw::Tracked(start) if eyes.is_none() => {
                bridge.r.effects.input[IN_DRAWS] = start as f64;
                false
            }
            _ => return,
        };
        self.combat.map_effects.tracked = eyes.map(super::weather::tracked_views);
        self.weather_draw = if eyes.is_some() {
            WeatherDraw::Tracked(bridge.r.effects.input[IN_DRAWS] as usize)
        } else {
            WeatherDraw::Immediate
        };
        self.gather_weather(first, gpu, bridge);
    }

    fn gather_weather(&mut self, first: bool, gpu: &mut crate::resources::Resources, bridge: &mut Bridge) {
        let views = self.combat.map_effects.tracked.as_ref();
        if let Some(snow) = &mut self.snow {
            snow.gather(views, first, gpu, bridge);
        }
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.gather(views, first, bridge);
            if first && self.frame.is_multiple_of(600) && crate::app::bench::fx().is_some() {
                eprintln!("fx-haze fog={} clouds={} frames={}", atmosphere.drawn[0], atmosphere.drawn[1], atmosphere.frames);
            }
        }
    }

    /// Update weather after camera placement and refresh the cover texture
    /// when a cell changes.
    pub fn present_weather(&mut self, dt: f64, eye: [f64; 3], camera: &[f64], screen: [i32; 2], gpu: &mut crate::resources::Resources, bridge: &mut Bridge) {
        if let Some(material) = &mut self.combat.particles.refraction {
            material.frame(screen, camera, gpu, bridge);
        }
        self.combat.particles.haze_frame(camera, screen, gpu, bridge);
        self.present_weather_shared(dt, eye, camera, screen, gpu, bridge);
    }
    fn present_weather_shared(&mut self, dt: f64, eye: [f64; 3], camera: &[f64], screen: [i32; 2], gpu: &mut crate::resources::Resources, bridge: &mut Bridge) {
        self.present_destruction(dt, eye, bridge);
        if let Some(steam) = &mut self.steam {
            steam.frame(dt, &self.combat.map_effects.volumes, &self.combat.map_effects.wakes, screen, true, gpu, bridge);
        }
        if let Some(fountains) = &mut self.fountains {
            fountains.frame(dt, &self.combat.map_effects.fountains, &self.combat.map_effects.wakes, camera, screen, gpu, bridge);
        }
        // DroidekaTrail.update for the player's droideka (keeps one
        // trail, his own; Droideka mode 12: rolling), where it is drawn.
        self.rollers.clear();
        for slot in self.slots.iter().filter(|s| s.active && s.walker && s.identity == Some(self.own)) {
            let (Some(unit), out) = (slot.identity, &self.units.output[slot.actor * o::STRIDE..]) else {
                continue;
            };
            self.rollers.push(super::trails::Roller {
                unit,
                position: std::array::from_fn(|i| out[o::POSITION + i]),
                velocity: slot.roll.1,
                rolling: slot.roll.0 == 12.,
                dead: slot.dead,
            });
        }
        self.trails.frame(dt, &self.rollers, bridge);
        if let Some(rain) = &mut self.rain {
            rain.frame(dt, eye, gpu, bridge);
            let group = rain.ground.as_ref().and_then(|(name, _, _)| self.combat.effect_names.iter().find(|(n, _)| n == name)).map(|(_, id)| *id);
            for at in rain.splashes.drain(..) {
                if let Some(group) = group {
                    self.combat.hull_fx.once(group, at);
                }
            }
        }
        if let Some(snow) = &mut self.snow {
            snow.shown = self.rain.as_ref().is_none_or(|rain| !rain.enhanced);
            snow.advance(dt, eye, camera);
        }
        if let Some(atmosphere) = &mut self.atmosphere {
            atmosphere.advance(dt, eye, camera);
        }
        if !matches!(self.weather_draw, WeatherDraw::Pending) {
            self.gather_weather(true, gpu, bridge);
        }
        // With the bench's fx key, how often each was drawn, every 600 frames.
        if self.frame % 600 == 0 && crate::app::bench::fx().is_some() {
            eprintln!(
                "fx-weather rain={} rain-enhanced={} snow={} steam={} vents={} fountains={} dust={} jets-in-view={} item-lights={}",
                self.rain.as_ref().map_or(0, |r| r.frames),
                self.rain.as_ref().is_some_and(|r| r.enhanced),
                self.snow.as_ref().map_or(0, |s| s.frames),
                self.steam.as_ref().map_or(0, |s| s.frames),
                self.combat.map_effects.volumes.len(),
                self.fountains.as_ref().map_or(0, |f| f.frames),
                self.trails.drawn,
                self.combat.map_effects.fountains.len(),
                self.items.lit
            );
        }
    }
    /// Unit.present's bubble for every droideka drawn, once the frame's
    /// bodies are posed: updated where the body is, hidden with a body that
    /// has gone up. `camera` is the frame's projection, then view matrix.
    /// `size` is the frame's size in pixels and `depth` the renderer's
    /// texture of the opaque scene's depth, which soft particles read.
    pub fn present_shields(&mut self, dt: f64, eye: [f64; 3], camera: &[f64], size: [i32; 2], depth: u32, bridge: &mut Bridge) {
        self.combat.particles.project(bridge, camera, eye, Some((self.soft, size, depth)));
        self.combat.map_effects.view(camera, eye);
        self.combat.project(bridge, camera, size[1] as f64);
        self.presented.shown[11] = self.combat.total_blasters;
        self.shields.begin();
        self.blades.begin();
        for at in 0..self.slots.len() {
            let Some(bubble) = self.slots[at].bubble.filter(|_| self.slots[at].active) else {
                continue;
            };
            if self.units.output[self.slots[at].actor * o::STRIDE + o::GONE] == -1. {
                self.shields.hide(bubble);
                continue;
            }
            let facts = self.shield_facts(at);
            self.shields.update(bubble, &facts, dt, eye, camera, bridge);
        }
        // The summary's proof that the frame's draws reached the renderer:
        // what was handed over, and what the effect pass turned away.
        self.presented.shown[7] = self.arcs.vertices + self.arcs.capsules;
        self.presented.shown[8] = self.shields.draws;
        self.presented.shown[9] = bridge.fx_clipped() as u64;
    }
    /// The command posts' holograms, after the bubbles: each post's owner
    /// from the HUD's summary, coloured as the player's team sees it.
    /// `camera` is the frame's projection, then view matrix; `world` the
    /// camera's own matrix.
    pub fn present_holograms(
        &mut self,
        receiver: &Receiver,
        dt: f64,
        eye: [f64; 3],
        camera: &[f64],
        world: &[f64; 16],
        bridge: &mut Bridge,
    ) {
        let hud = &self.hud;
        let viewer = receiver.own.team;
        let can_repair = receiver.own.alive && self.bound.get(&(receiver.own.id as u32,receiver.own.generation as u32))
            .and_then(|slot|self.can_repair.get(self.slots[*slot].class)).copied().unwrap_or(false);
        // A 2005 mission names its teams; their symbols follow the names.
        if let Some(view) = receiver.mission_view.as_deref() {
            let teams = &view.admission.teams;
            self.holograms.name_teams(&[teams[0].name.as_str(), teams[1].name.as_str()]);
        }
        self.holograms.present(
            dt,
            eye,
            camera,
            world,
            &|name| hud.post_meta.iter().find(|post| post.name == name).map(|post| (post.team, post.active)),
            &|name, out| {
                use bfe_presentation::visual_effects_layout::{post_state as s, post_team as t};
                let Some((_, toward, progress, neutralize, teams)) = hud.post_capture(name) else { return false };
                let (team, count) = super::hud::Hud::team_count_words();
                out[s::TOWARD] = toward;
                out[s::PROGRESS] = progress;
                out[s::NEUTRALIZE] = neutralize;
                let n = teams.len().min((out.len() - s::TEAMS) / t::STRIDE);
                out[s::COUNT] = n as f64;
                for (k, row) in teams.iter().take(n).enumerate() {
                    out[s::TEAMS + k * t::STRIDE + t::TEAM] = row[team];
                    out[s::TEAMS + k * t::STRIDE + t::POPULATION] = row[count];
                }
                true
            },
            &|id| self.buildings.states().any(|(i,state,_,_,_)|i==id && state=="unbuilt") || self.animated.unbuilt(id),
            can_repair,
            &|team| hud.team_look(viewer, team),
            &mut self.lights,
            bridge,
        );
        self.presented.shown[14] = self.holograms.draws;
        // Reserve only for the primary hilt still in hand. The actual draw
        // follows the held model in append_visible, including per-view fades.
        let effects = &mut bridge.r.effects;
        for slot in &self.slots {
            if !slot.active || !self.blades.has(slot.primary) || slot.held != slot.weapon {
                continue;
            }
            let input = &self.units.input[f::STRIDE + slot.actor * i::STRIDE..];
            let output = &self.units.output[slot.actor * o::STRIDE..];
            if input[i::PRESENT] == 0. || input[i::MOUNT_PRESENT] != 0. || (input[i::OWN] != 0. && self.first_person.enabled)
                || output[o::DEAD] != 0. || output[o::GONE] == -1. || output[o::SEAT_VISIBLE] == 0.
                || self.models[slot.model].hand.is_none()
                || slot.held.and_then(|id| self.held.get(id)?.as_ref()).is_none_or(|m| m.rows.is_empty())
            {
                continue;
            }
            self.blades.reserve(&mut effects.input, &mut effects.data, slot.actor, slot.primary, camera);
        }
    }
    /// Pausing is a cold observation point; the canonical clocks and blend
    /// layers stay in Units rather than a second client animation model.
    /// The player's own body animation and its model's clip names, for telemetry.
    pub fn own_animation(&self, receiver: &Receiver) -> Option<(&bfe_pose::display::Animator, &[(String, f64)])> {
        let key = (receiver.own.id as u32, receiver.own.generation as u32);
        let slot = self.slots.iter().find(|slot| slot.active && slot.identity == Some(key))?;
        Some((self.units.actor_animation(slot.actor)?, &self.models[slot.model].clips))
    }
    pub fn log_motion(&self, receiver: &Receiver) {
        let key = (receiver.own.id as u32, receiver.own.generation as u32);
        let Some(slot) = self
            .slots
            .iter()
            .find(|slot| slot.active && slot.identity == Some(key))
        else {
            return;
        };
        let Some(animation) = self.units.actor_animation(slot.actor) else {
            return;
        };
        let clips = &self.models[slot.model].clips;
        let layers: Vec<_> = animation
            .base_layers()
            .map(|(clip, time, weight, rate)| {
                (
                    clips.get(clip).map(|clip| clip.0.as_str()),
                    time,
                    weight,
                    rate,
                )
            })
            .collect();
        eprintln!(
            "motion pose: action={:?} gait={} time={} actionTime={} layers={:?} chest={:?}",
            animation.action,
            animation.gait,
            animation.time,
            animation.action_time,
            layers,
            self.drawn_chest(receiver)
        );
        // The arms' slot, clip, clip time, blend, held weapon, visible, active.
        use bfe_presentation::layout::unit_header as header;
        eprintln!(
            "first person arms: state={:?} model={}",
            &self.units.header[header::FIRST_PERSON_STATE..header::FIRST_PERSON_STATE + 7],
            self.units.header[header::FIRST_PERSON_MODEL]
        );
    }

    // DeathShot.frame follows the dead player's ribcage bone
    // where the client draws it. The camera owner runs before this frame's pose,
    // so this is the node bank as the previous frame placed it; the shot's
    // own spring follows the point, and a body at rest does not move.
    pub fn drawn_chest(&self, receiver: &Receiver) -> Option<[f64; 3]> {
        let identity = (receiver.own.id as u32, receiver.own.generation as u32);
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.active && slot.identity == Some(identity))?;
        let chest = self.models[slot.model].chest?;
        let (_, rig) = self.units.rider_source(slot.actor)?;
        let node = *rig.bones.get(chest)? as usize;
        use bfe_presentation::layout::unit_node as node_row;
        let at = (self.units.actor_node_start(slot.actor) + node) * node_row::STRIDE + node_row::WORLD;
        let world = self.units.nodes.get(at..at + 16)?;
        Some([world[12], world[13], world[14]])
    }
    // drawnKiller reads the killer's feet from his drawn
    // actor root, not from the newest network row. Remote actors defer
    // ROOT_WORLD updates until append_visible draws them, so while an actor
    // is off-camera or newly rebound, fall back to its current posed feet
    // and require the output row to belong to the queried life.
    pub fn drawn_feet(&self, id: u32, generation: u32) -> Option<[f64; 3]> {
        let slot = self
            .slots
            .iter()
            .find(|slot| slot.active && slot.identity == Some((id, generation)))?;
        actor_feet(&self.units.output, slot.actor, generation)
    }

    // PlayerCombat.updateHud reads the displayed unit's existing aim basis.
    // Reusing it preserves posture, interpolation and the authored walker eye.
    /// The gun's origin and aim direction of the client's own soldier on foot
    /// (PlayerCombat.origin and aimDir), where the reticle's target search
    /// starts whichever view he is drawn in.
    pub fn aim_ray(&self, receiver: &Receiver, prediction: &super::replay::Replay) -> Option<([f64; 3], [f64; 3])> {
        if !receiver.own.alive || receiver.own.mount.is_some() {
            return None;
        }
        let identity = (receiver.own.id as u32, receiver.own.generation as u32);
        if let Some(slot) = self.slots.iter().find(|slot| slot.active && slot.identity == Some(identity)) {
            let row = &self.units.output[slot.actor * o::STRIDE..];
            return Some((std::array::from_fn(|k| row[o::COMBAT_BASIS + k]), std::array::from_fn(|k| row[o::COMBAT_BASIS + 12 + k])));
        }
        // Soldiers rendered through the Battlefront II character bank carry their displayed pose on prediction.
        let pose = match &prediction.displayed {
            Some(body) => (body.position, body.aim_yaw, body.aim_pitch, body.posture as usize, body.air.is_some()),
            None => (receiver.own.position, receiver.own.yaw, receiver.own.pitch, receiver.own.posture, receiver.own.air != 0),
        };
        let zoom = prediction.display_zoom(&receiver.own);
        let first = self.first_person.enabled;
        let sections = if first { None } else { self.shot_aim.borrow().classes.get(receiver.own.class).and_then(|c| c.sections) };
        Some(crosshair_ray(pose, first, zoom, sections.as_ref()))
    }
    pub fn reticle_point(&self, receiver: &Receiver, prediction: &super::replay::Replay) -> Option<[f64; 3]> {
        if !receiver.own.alive || receiver.own.mount.is_some() {
            return None;
        }
        let identity = (receiver.own.id as u32, receiver.own.generation as u32);
        if let Some(slot) = self
            .slots
            .iter()
            .find(|slot| slot.active && slot.identity == Some(identity))
        {
            let row = &self.units.output[slot.actor * o::STRIDE..];
            let origin = if self.first_person.enabled {
                o::COMBAT_EYE
            } else {
                o::COMBAT_BASIS
            };
            return Some(std::array::from_fn(|k| {
                row[origin + k] + 1024. * row[o::COMBAT_BASIS + 12 + k]
            }));
        }
        let (pos, yaw, pitch, posture, air) = match &prediction.displayed {
            Some(body) => (body.position, body.aim_yaw, body.aim_pitch, body.posture as usize, body.air.is_some()),
            None => (receiver.own.position, receiver.own.yaw, receiver.own.pitch, receiver.own.posture, receiver.own.air != 0),
        };
        Some(fallback_reticle_point(pos, yaw, pitch, posture, air, self.first_person.enabled, prediction.display_zoom(&receiver.own)))
    }

    // Static admission leaves room for every live recipe, including held
    // models and multipart hulls. Counting actors alone starves large seats.
    pub fn max_bones(&self) -> usize {
        self.models
            .iter()
            .map(|model| model.inverses.len())
            .chain(self.held.iter().flatten().flat_map(|model| {
                model.rows.iter().map(|row| row[draw::REC_BONES] as usize)
            }))
            .chain([self.capes.max_bones()])
            .chain(self.space_fleet.iter().map(|fleet| fleet.max_bones()))
            .chain([self.hulls.max_bones(), self.turrets.max_bones(), self.buildings.max_bones(), self.animated.max_bones()])
            .max()
            .unwrap_or(1)
    }
    /// The effect data following the last live presentation owner.
    pub(crate) fn effects_end(&self) -> usize { self.trails.end() }
    /// Shoreline queries share the battle's collision world.
    pub(crate) fn water_collision(&self) -> (&super::replay::Collision, u32) { (&self.collision, self.world) }
    /// The soldiers on foot this frame: unit id, feet and velocity (for the
    /// water's waders and wakes).
    pub(crate) fn soldiers_on_foot(&self, out: &mut Vec<(u32, [f64; 3], [f64; 3])>) {
        out.clear();
        for s in &self.slots {
            let Some((id, _)) = s.identity.filter(|_| s.active && !s.dead && s.mount.is_none()) else { continue };
            let row = &self.units.output[s.actor * o::STRIDE..];
            out.push((id, std::array::from_fn(|k| row[o::POSITION + k]), std::array::from_fn(|k| row[o::VELOCITY + k])));
        }
    }
    pub fn ship_record_budget(&self, bridge: &Bridge, available: usize) -> usize {
        let guns = self.turrets.record_budget();
        guns + self.buildings.visible_record_budget(bridge, available.saturating_sub(guns))
    }
    pub fn record_budget(&self, bridge: &Bridge, available: usize) -> usize {
        let actors: usize = self
            .slots
            .iter()
            .filter(|s| s.active)
            .map(|s| 1 + usize::from(self.capes.joint(s.class).is_some()) + s.held.and_then(|id| self.held.get(id)).and_then(Option::as_ref).map_or(0, |m| m.rows.len()))
            .sum();
        let ordinary = actors + self.space_fleet.as_ref().map_or(0, |f| f.budget())
            + self.animated.record_budget() + self.hulls.record_budget()
            + self.items.record_budget() + self.combat.record_budget();
        ordinary + self.ship_record_budget(bridge, available.saturating_sub(ordinary))
    }
    pub fn hidden_shadow_budget(&self) -> (usize, usize) {
        let hulls = self.hulls.hidden_shadow_budget();
        let guns = self.turrets.hidden_shadow_budget();
        (hulls.0 + guns.0, hulls.1 + guns.1)
    }
    // Enclosed eye views hide their hull's color while keeping its sun shadow.
    // These records follow the visible prefix and never enter the color pass.
    pub fn append_hidden_shadows(&self, bridge: &mut Bridge, records: usize, bones: usize) -> usize {
        let (hulls, bones) = self.hulls.append_hidden_shadow(bridge, records, bones);
        crate::shadows::limit_distance(&mut bridge.r.core.input, records, hulls, 110.);
        let (end, _) = self.turrets.append_hidden_shadow(bridge, hulls, bones);
        crate::shadows::limit_distance(&mut bridge.r.core.input, hulls, end, 70.);
        end
    }
    pub fn lamp_visible(&self,from:[f64;3],to:[f64;3])->bool{
        let d=std::array::from_fn::<_,3,_>(|i|to[i]-from[i]);let length=d.iter().map(|v|v*v).sum::<f64>().sqrt();if length<0.4{return true;}
        let ray=bfe_sim::collision::Ray{ox:from[0],oy:from[1],oz:from[2],dx:d[0]/length,dy:d[1]/length,dz:d[2]/length};self.collision.borrow_mut().ray_hit(self.world,ray,(length-0.35).max(0.),-1).is_none()
    }
    /// The live ship parts (guns and buildings, which a Space mission's capital
    /// ship sections and frigates are) and the pieces of destroyed ones after
    /// `records`, for the far scene.
    pub fn append_ship_parts(&mut self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
        let (records, bones) = self.turrets.append(bridge, records, bones);
        let (records, bones) = self.buildings.append(bridge, records, bones);
        let (records, bones) = self.combat.debris.append_drifting(bridge, records, bones);
        self.buildings.append_asteroids(bridge, records, bones, (0, 0))
    }
    /// Publish the field after all other visible actors. Only enclosed
    /// hulls and turrets may still need slots for their hidden shadows.
    pub fn append_asteroids(&self, bridge: &mut Bridge, records: usize, bones: usize, shadows: bool) -> (usize, usize) {
        if !self.buildings.has_asteroids() {
            return (records, bones);
        }
        let reserve = if shadows { self.hidden_shadow_budget() } else { (0, 0) };
        let end = self.buildings.append_asteroids(bridge, records, bones, reserve);
        if bridge.actors.ship_projection.is_some() {
            bridge.actors.asteroid_parts = records..end.0;
        }
        crate::shadows::limit_distance(&mut bridge.r.core.input, records, end.0, 70.);
        end
    }
    pub fn append(&mut self, bridge: &mut Bridge, records: usize, bones: usize) -> (usize, usize) {
        self.append_visible(bridge, records, bones, None)
    }

    // A headset and a spectator see the same animated skin, light and lifetime.
    fn body_row(&self, slot: &Slot, output: &[f64], bones: usize) -> [f64; draw::REC_STRIDE] {
        let mut row = self.models[slot.model].row;
        let (id, generation) = slot.identity.unwrap_or_default();
        row[draw::REC_MOTION_ID] = 8589934592. + f64::from(id);
        row[draw::REC_MOTION_GENERATION] = f64::from(generation);
        if let Some((maps, _)) = self.skins.get(slot.class).and_then(Option::as_ref) {
            row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].copy_from_slice(maps);
        }
        let look = unit_look(
            self.family,
            self.light.at([
                output[o::ROOT_WORLD + 12],
                output[o::ROOT_WORLD + 13],
                output[o::ROOT_WORLD + 14],
            ]),
        );
        row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&look);
        row[draw::REC_WORLD..draw::REC_WORLD + 16]
            .copy_from_slice(&output[o::ROOT_WORLD..o::ROOT_WORLD + 16]);
        row[draw::REC_BIND_INVERSE..draw::REC_BIND_INVERSE + 16]
            .copy_from_slice(&output[o::BIND_INVERSE..o::BIND_INVERSE + 16]);
        row[draw::REC_BONES] = output[o::SKIN_COUNT];
        row[draw::REC_BONE_AT] = bones as f64;
        // His cape's row is a copy of this one.
        row[draw::REC_SPHERE + 3] = self.units.body_radius(slot.actor);
        row
    }

    pub(crate) fn append_visible(
        &mut self,
        bridge: &mut Bridge,
        mut records: usize,
        mut bones: usize,
        eyes: Option<&[crate::scene::View; 2]>,
    ) -> (usize, usize) {
        self.blades.begin_view(&mut bridge.r.effects.data);
        // Drawing clips at the renderer's existing record and bone budgets.
        // Filling either leaves gameplay, transport and the next frame alive.
        let camera = near::Sight::new(&bridge.r.core.input, eyes).with_reflections(bridge.actors.reflected);
        // The 2005 characters apply the same near rule in their own pass.
        let near_rule = self.family == bfe_family::GameFamily::Swbf1 && !self.cameras.eye_view;
        let cockpit = self.hulls.cockpit();
        for (unit, slot) in self.slots.iter().enumerate() {
            if !slot.active {
                continue;
            }
            let input = &self.units.input[f::STRIDE + slot.actor * i::STRIDE..];
            if input[i::PRESENT] == 0. || (input[i::OWN] != 0. && self.first_person.enabled && input[i::DEAD] == 0.) {
                continue;
            }
            let mounted = input[i::MOUNT_PRESENT] != 0.;
            let output = &self.units.output[slot.actor * o::STRIDE..];
            // Enclosed seats hide their occupants, including their held gear.
            // A body gone up is undrawn for the rest of its life.
            if output[o::SEAT_VISIBLE] == 0. || output[o::GONE] == -1. || cockpit.hides(slot.mount) {
                continue;
            }
            // An off-camera actor retains stale bone matrices. Cull from
            // its current displayed feet, then place only an actual draw.
            let center = [output[o::POSITION], output[o::POSITION + 1] + BODY_HEIGHT, output[o::POSITION + 2]];
            if !camera.sphere(&center, self.units.body_radius(slot.actor)) { continue; }
            // A soldier's torso nearer than the near distance is not drawn,
            // gear and all; a little past it he is faded.
            let fade = match near_rule {
                true if !slot.walker && !mounted => {
                    let posture = if output[o::DIVE] != 0. { 1 } else if output[o::AIR] != 0. { 0 } else { output[o::POSTURE] as usize };
                    let feet = [output[o::POSITION], output[o::POSITION + 1], output[o::POSITION + 2]];
                    camera.fade(near::torso(feet, posture))
                }
                _ => 0.,
            };
            if fade >= 1. {
                continue;
            }
            let place_timer = bridge.r.core.profile.clock();
            self.units.refresh_actor(slot.actor);
            bridge.r.core.profile.cpu("actor place", place_timer);
            let output = &self.units.output[slot.actor * o::STRIDE..];
            let count = output[o::SKIN_COUNT] as usize;
            if records == draw::MAX_RECORDS {
                bridge.r.instances.overflow.note_record_drop(1);
                continue;
            }
            if bones + count > draw::MAX_BONES {
                bridge.r.instances.overflow.note_bone_drop(1);
                continue;
            }
            // Bind inverses and skin bases belong to this prepared model.
            // Copy one instance record, then its contiguous skin prefix.
            let mut row = self.body_row(slot, output, bones);
            let (id,generation)=slot.identity.unwrap_or((0,0));
            let shadow_flags = if output[o::SHADOW_NEAR] == 0. { draw::NO_SHADOW } else { 0 };
            row[draw::REC_FLAGS] = (row[draw::REC_FLAGS] as u32 | shadow_flags) as f64;
            let start = output[o::SKIN_START] as usize * 16;
            let skin = &mut bridge.r.core.bones[bones * 16..(bones + count) * 16];
            skin.copy_from_slice(&self.units.skin[start..start + count * 16]);
            let reaction = slot.identity.and_then(|id| self.arcs.reaction(unit, id));
            if let Some(offset) = reaction {
                offset.apply_palette(skin);
            }
            let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
            bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
            let body = records;
            records += 1;
            bones += count;
            if let Some(joint) = self.capes.joint(slot.class) {
                let node = (self.units.actor_node_start(slot.actor) + joint + 2) * bfe_presentation::layout::unit_node::STRIDE
                    + bfe_presentation::layout::unit_node::WORLD;
                let mut worn = Matrix4::default();
                worn.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
                if let Some(offset) = reaction {
                    offset.place(joint, &mut worn);
                }
                let layers = self.units.actor_animation(slot.actor).into_iter().flat_map(|a| a.base_layers());
                let stride = if mounted || slot.dead { None } else { super::capes::stride(layers, &self.models[slot.model].runs) };
                (records, bones) = self.capes.append(bridge, slot.class, &slot.cape, stride, &worn, &row, records, bones);
            }
            bridge.actors.shocks.body(body..records, || {
                slot.identity.and_then(|id| self.arcs.overlay(unit, id))
            });
            // PlayerCombat.updateHeld hides personal weapons while dead or
            // mounted, including riders visible in open gunner seats.
            let weapon = if output[o::DEAD] != 0. || mounted { None } else { slot.held };
            if let (Some(hand), Some(model)) =
                (self.models[slot.model].hand, weapon.and_then(|i| self.held.get(i)).and_then(Option::as_ref))
            {
                let node = (self.units.actor_node_start(slot.actor) + hand) * bfe_presentation::layout::unit_node::STRIDE
                    + bfe_presentation::layout::unit_node::WORLD;
                let mut matrix = [0.; 16];
                matrix.copy_from_slice(&self.units.nodes[node..node + 16]);
                if let (Some(offset), Some(bone)) = (reaction, hand.checked_sub(2)) {
                    let mut held = Matrix4 { elements: matrix };
                    offset.place(bone, &mut held);
                    matrix = held.elements;
                }
                let first=records;
                (records, bones) = model.append(bridge, &matrix, records, bones);
                for part in first..records{let row=&mut bridge.r.core.input[draw::IN_RECORDS+part*draw::REC_STRIDE..][..draw::REC_STRIDE];row[draw::REC_MOTION_ID]=8589934592.+id as f64;row[draw::REC_MOTION_GENERATION]=generation as f64;row[draw::REC_MOTION_PART]=(part-first+1)as f64;row[draw::REC_FLAGS]=(row[draw::REC_FLAGS]as u32|shadow_flags)as f64;}
                if records > first && slot.held == slot.weapon {
                    self.blades.place(bridge, slot.actor, slot.primary, &matrix, camera.midpoint(), fade);
                }
            }
            if fade > 0. {
                self.near_blends.apply(bridge, body, records, fade);
            }
        }
        let first = records;
        if let Some(fleet) = &self.space_fleet { (records, bones) = fleet.append(bridge, records, bones); }
        let (records, bones) = self.hulls.append(bridge, records, bones);
        crate::shadows::limit_distance(&mut bridge.r.core.input, first, records, 110.);
        let first = records;
        let (records, bones) = self.turrets.append(bridge, records, bones);
        let (records, bones) = self.buildings.append(bridge, records, bones);
        let (records, bones) = self.combat.debris.append_drifting(bridge, records, bones);
        // The distant space pass uses the very same poses. Animated ground
        // props, dropped items and effects belong only to the near bank.
        if bridge.actors.ship_projection.is_some() {
            bridge.actors.ship_parts = first..records;
        }
        let (records, bones) = self.animated.append(bridge, records, bones);
        crate::shadows::limit_distance(&mut bridge.r.core.input, first, records, 70.);
        let (records, bones) = self.items.append(bridge, records, bones);
        let (records, bones) = self.flags.append(bridge, records, bones, &camera);
        self.combat.append(bridge, records, bones)
    }
}

impl Replicas {
    /// Where the player's droideka's gun `gun` (its gun counter) is drawn,
    /// barrels alternating as the world's nextGun takes them, the direction
    /// that gun points along as drawn, and where its feet are drawn. None
    /// before its body is drawn.
    fn walker_muzzle(&mut self, receiver: &Receiver, gun: f64) -> (Option<[f64; 3]>, Option<[f64; 3]>, Option<[f64; 3]>) {
        use bfe_presentation::layout::unit_node::{STRIDE, WORLD};
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let Some(slot) = self.bound.get(&own).map(|&at| &self.slots[at]).filter(|slot| slot.active && slot.walker) else { return (None, None, None) };
        let row = &self.units.output[slot.actor * o::STRIDE..];
        let feet = [row[o::POSITION], row[o::POSITION + 1], row[o::POSITION + 2]];
        let Some(guns) = self.walker_guns.get(slot.class).filter(|guns| !guns.is_empty()) else { return (None, Some(feet), None) };
        let count = guns.len() as f64;
        let (bone, tips) = &guns[(gun % count) as usize];
        let tip = tips[((gun / count).floor() % tips.len() as f64) as usize];
        let actor = slot.actor;
        self.units.refresh_actor(actor);
        let node = (self.units.actor_node_start(actor) + bone + 2) * STRIDE + WORLD;
        let mut matrix = Matrix4::default();
        matrix.elements.copy_from_slice(&self.units.nodes[node..node + 16]);
        let mut point = three::Vector3::new(tip[0], tip[1], tip[2]);
        point.apply_matrix4(&matrix);
        // The blaster's barrels run along its bone's X axis.
        let mut along = three::Vector3::default();
        along.set_from_matrix_column(&matrix, 0).normalize();
        (Some([point.x, point.y, point.z]), Some(feet), Some([along.x, along.y, along.z]))
    }

    pub fn capture_shot_scene(&self, receiver: &Receiver, prediction: &super::replay::Replay, camera: &crate::scene::MapCamera) {
        match self.family {
            bfe_family::GameFamily::Swbf1 => self.capture_shot_scene_released(receiver, camera),
            bfe_family::GameFamily::Swbf2 => self.capture_shot_scene_swbf2(receiver, prediction, camera),
        }
    }

    fn capture_shot_scene_released(&self, receiver: &Receiver, camera: &crate::scene::MapCamera) {
        use bfe_sim::units::shapes::{soldier_shapes,HitPosture,HitShape,Half};
        let mut scene=self.shot_aim.borrow_mut();
        scene.camera=camera.position; scene.eye_view=self.cameras.scoped_eye;
        scene.view_projection.copy_from_slice(&camera.snapshot().values[..32]);
        scene.position=receiver.own.position; scene.targets.clear();
        for slot in &self.slots {
            if !slot.active || slot.dead || slot.mount.is_some() {continue;}
            let Some((id,_))=slot.identity else {continue};
            let row=&self.units.output[slot.actor*o::STRIDE..];
            let pos=[row[o::POSITION],row[o::POSITION+1],row[o::POSITION+2]];
            if id==receiver.own.id as u32 {scene.position=pos;}
            let scale=scene.classes.get(slot.class).map_or(1.,|c|c.scale);
            let posture=if row[o::DIVE]!=0. {1}else if row[o::AIR]!=0. {0}else{row[o::POSTURE] as usize};
            let posture=[HitPosture::Stand,HitPosture::Crouch,HitPosture::Prone][posture.min(2)];
            let (sin,cos)=row[o::YAW].sin_cos();
            if slot.walker {
                use bfe_sim::gen::{ShapeType,ShapePart};
                let rolled=slot.shield.2;
                scene.targets.push((id,HitShape {r#type:ShapeType::Sphere,part:ShapePart::Body,
                    center:[pos[0],pos[1]+0.65,pos[2]],radius:0.65,..Default::default()}));
                if !rolled {
                    scene.targets.push((id,HitShape {r#type:ShapeType::Cylinder,part:ShapePart::Body,
                        center:[pos[0]+sin*0.506,pos[1]+1.,pos[2]+cos*0.506],radius:0.8,
                        half:Half::F64(1.),..Default::default()}));
                }
                continue;
            }
            for part in soldier_shapes(posture,scale) {
                let [x,y,z]=part.at;
                if scene.targets.len()==scene.targets.capacity(){break;}
                scene.targets.push((id,HitShape {r#type:part.kind,part:part.part,
                    center:[pos[0]+cos*x+sin*z,pos[1]+y,pos[2]-sin*x+cos*z],radius:part.radius,
                    half:if part.kind==bfe_sim::gen::ShapeType::Box {Half::Vec3(part.half_box)}else{Half::F64(part.half)},
                    half_size:part.half_box,yaw:row[o::YAW],..Default::default()}));
            }
        }
    }

    fn capture_shot_scene_swbf2(&self, receiver: &Receiver, prediction: &super::replay::Replay, camera: &crate::scene::MapCamera) {
        use bfe_sim::units::shapes::{soldier_shapes,HitPosture,HitShape,Half};
        let mut scene=self.shot_aim.borrow_mut();
        scene.camera=camera.position; scene.eye_view=self.cameras.scoped_eye;
        scene.view_projection.copy_from_slice(&camera.snapshot().values[..32]);
        scene.position=prediction.displayed.as_ref().map_or(receiver.own.position, |b| b.position);
        scene.targets.clear();
        let mut any_slot = false;
        for slot in &self.slots {
            if !slot.active || slot.dead || slot.mount.is_some() {continue;}
            any_slot = true;
            let Some((id,_))=slot.identity else {continue};
            let row=&self.units.output[slot.actor*o::STRIDE..];
            let pos=[row[o::POSITION],row[o::POSITION+1],row[o::POSITION+2]];
            if id==receiver.own.id as u32 {scene.position=pos;}
            let scale=scene.classes.get(slot.class).map_or(1.,|c|c.scale);
            let posture=if row[o::DIVE]!=0. {1}else if row[o::AIR]!=0. {0}else{row[o::POSTURE] as usize};
            let posture=[HitPosture::Stand,HitPosture::Crouch,HitPosture::Prone][posture.min(2)];
            let (sin,cos)=row[o::YAW].sin_cos();
            if slot.walker {
                use bfe_sim::gen::{ShapeType,ShapePart};
                let rolled=slot.shield.2;
                scene.targets.push((id,HitShape {r#type:ShapeType::Sphere,part:ShapePart::Body,
                    center:[pos[0],pos[1]+0.65,pos[2]],radius:0.65,..Default::default()}));
                if !rolled {
                    scene.targets.push((id,HitShape {r#type:ShapeType::Cylinder,part:ShapePart::Body,
                        center:[pos[0]+sin*0.506,pos[1]+1.,pos[2]+cos*0.506],radius:0.8,
                        half:Half::F64(1.),..Default::default()}));
                }
                continue;
            }
            for part in soldier_shapes(posture,scale) {
                let [x,y,z]=part.at;
                if scene.targets.len()==scene.targets.capacity(){break;}
                scene.targets.push((id,HitShape {r#type:part.kind,part:part.part,
                    center:[pos[0]+cos*x+sin*z,pos[1]+y,pos[2]-sin*x+cos*z],radius:part.radius,
                    half:if part.kind==bfe_sim::gen::ShapeType::Box {Half::Vec3(part.half_box)}else{Half::F64(part.half)},
                    half_size:part.half_box,yaw:row[o::YAW],..Default::default()}));
            }
        }
        if !any_slot {
            for fact in receiver.active() {
                if fact[r::KIND] as u32 != k::SOLDIER || fact[r::DEAD] != 0. || fact[r::HEALTH] <= 0. || fact[r::SEAT_PRESENT] != 0. {
                    continue;
                }
                let id = fact[r::ID] as u32;
                let state = fact[r::STATE] as u32;
                if (7..=8).contains(&state) { continue; }
                let pos = [fact[r::POSITION], fact[r::POSITION + 1], fact[r::POSITION + 2]];
                let scale = scene.classes.get(fact[r::CLASS_ID] as usize).map_or(1., |c| c.scale);
                let posture = if (5..=6).contains(&state) {
                    HitPosture::Crouch
                } else if (1..=4).contains(&state) {
                    HitPosture::Stand
                } else {
                    [HitPosture::Stand, HitPosture::Crouch, HitPosture::Prone][(fact[r::POSTURE] as usize).min(2)]
                };
                let yaw = fact[r::YAW];
                let (sin, cos) = yaw.sin_cos();
                for part in soldier_shapes(posture, scale) {
                    let [x, y, z] = part.at;
                    if scene.targets.len() == scene.targets.capacity() { break; }
                    scene.targets.push((id, HitShape {
                        r#type: part.kind,
                        part: part.part,
                        center: [pos[0] + cos * x + sin * z, pos[1] + y, pos[2] - sin * x + cos * z],
                        radius: part.radius,
                        half: if part.kind == bfe_sim::gen::ShapeType::Box { Half::Vec3(part.half_box) } else { Half::F64(part.half) },
                        half_size: part.half_box,
                        yaw,
                        ..Default::default()
                    }));
                }
            }
        }
    }
}

/// Once a second, the drawn soldiers (last frame's placement): how many are
/// drawn alive, how many of those moved more than a metre since the second
/// before and how many of those walk (a gait with its clip clock running);
/// every ten seconds a
/// line on stderr to set beside the world's census.
#[derive(Default)]
struct DisplayCensus {
    last: std::collections::HashMap<(u32, u32), [f64; 3]>,
    next: f64,
    seconds: u32,
}
impl DisplayCensus {
    fn observe(&mut self, tick: f64, receiver: &Receiver, slots: &[Slot], output: &[f64], inputs: &[f64], names: &[String], light: &super::unit_light::UnitLight) {
        let own = receiver.own.id;
        if tick < self.next {
            return;
        }
        self.next = tick + 60.;
        self.seconds += 1;
        let (mut drawn, mut moving, mut walking) = (0, 0, 0);
        let mut next = std::collections::HashMap::with_capacity(self.last.len());
        for slot in slots.iter().filter(|s| s.active && !s.dead) {
            let Some(key) = slot.identity else { continue };
            if f64::from(key.0) == own {
                continue;
            }
            let out = &output[slot.actor * o::STRIDE..][..o::STRIDE];
            let at = [out[o::ROOT_WORLD + 12], out[o::ROOT_WORLD + 14], out[o::ANIMATOR]];
            drawn += 1;
            if let Some(was) = self.last.get(&key) {
                let moved = (at[0] - was[0]).hypot(at[1] - was[1]) > 1.;
                moving += usize::from(moved);
                // A moving body in a gait whose clip clock runs.
                walking += usize::from(moved && out[o::ANIMATOR + 4] != 0. && at[2] != was[2]);
            }
            next.insert(key, at);
        }
        self.last = next;
        if self.seconds % 10 == 0 {
            eprintln!("ai census display t={}s drawn={drawn} moving={moving} walking={walking}", (tick / 60.) as u64);
            // By class: living soldiers and droidekas the world publishes
            // against the bodies drawn for them (the player included).
            // A drawn body more than 3 m from where the world has it counts
            // as astray (world/drawn/astray).
            let mut by_class = std::collections::BTreeMap::<usize, (usize, usize, usize)>::new();
            let mut world = std::collections::HashMap::new();
            for row in receiver.active() {
                let kind = row[r::KIND] as u32;
                if (kind == k::SOLDIER || kind == k::DROIDEKA) && row[r::DEAD] == 0. && row[r::HEALTH] > 0. {
                    by_class.entry(row[r::CLASS_ID] as usize).or_default().0 += 1;
                    world.insert((row[r::ID] as u32, row[r::GENERATION] as u32), [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2], row[r::STATE]]);
                }
            }
            let mut astray = Vec::new();
            let (mut shaded, mut dimmed, mut far) = (0, 0, 0);
            for slot in slots.iter().filter(|s| s.active && s.identity.is_some()) {
                let out = &output[slot.actor * o::STRIDE..][..o::STRIDE];
                if slot.identity.is_some_and(|key| world.contains_key(&key)) && (out[o::DEAD] != 0. || out[o::GONE] == -1.) {
                    let input = &inputs[f::STRIDE + slot.actor * i::STRIDE..][..i::STRIDE];
                    let state = slot.identity.and_then(|key| world.get(&key)).map_or(-1., |w| w[3]);
                    astray.push(format!("hidden:{:?} class={} dead={} outdead={} gone={:?} outgone={} pending={} in:dead={} net={} present={} gen={} state={state}", slot.identity, slot.class, slot.dead, out[o::DEAD], slot.gone, out[o::GONE], slot.death_pending, input[i::DEAD], input[i::NETWORK], input[i::PRESENT], input[i::GENERATION]));
                }
                if out[o::DEAD] == 0. && out[o::GONE] != -1. {
                    let entry = by_class.entry(slot.class).or_default();
                    entry.1 += 1;
                    let look = light.at([out[o::ROOT_WORLD + 12], out[o::ROOT_WORLD + 13], out[o::ROOT_WORLD + 14]]);
                    shaded += usize::from(look[0] < 1. || look[1] > 0. || look[2] > 0.);
                    dimmed += usize::from(look[3] < 1.);
                    far += usize::from(out[o::SHADOW_NEAR] == 0.);
                    if let Some(at) = slot.identity.and_then(|key| world.get(&key)) {
                        let drawn = [out[o::ROOT_WORLD + 12], out[o::ROOT_WORLD + 13], out[o::ROOT_WORLD + 14]];
                        let off = ((drawn[0] - at[0]).powi(2) + (drawn[1] - at[1]).powi(2) + (drawn[2] - at[2]).powi(2)).sqrt();
                        if off > 3. {
                            entry.2 += 1;
                            astray.push(format!("{}{}@{:.0},{:.0},{:.0}->{:.0},{:.0},{:.0}", slot.identity.map_or(0, |k| k.0), if slot.mount.is_some() { "(seated)" } else { "" }, at[0], at[1], at[2], drawn[0], drawn[1], drawn[2]));
                        }
                    }
                }
            }
            let line = by_class.iter().map(|(c, (w, d, a))| format!("{}={w}/{d}/{a}", names.get(*c).map_or("?", String::as_str))).collect::<Vec<_>>().join(" ");
            eprintln!("units census t={}s world/drawn/astray {line} astray=[{}] light: shaded={shaded} dimmed={dimmed} unshadowed={far}", (tick / 60.) as u64, astray.join(" "));
        }
    }
}

// A droid's body as the destruction effects read it, None without one.
fn body_of<'a>(slots: &'a [Slot], models: &'a [Model], units: &'a Units, held_names: &'a [String], slot: usize) -> Option<super::destruction::Body<'a>> {
    let s = &slots[slot];
    let unit = s.identity?;
    let m = &models[s.model];
    let out = &units.output[s.actor * o::STRIDE..];
    // The weapon in his hand, where the hand is (shown or not: a dead
    // unit's is hidden, and Enhanced throws it clear).
    let weapon = s.held.zip(m.hand).and_then(|(held, hand)| {
        let name = held_names.get(held)?.as_str();
        let node = (units.actor_node_start(s.actor) + hand) * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD;
        Some((name, std::array::from_fn(|i| units.nodes[node + i])))
    });
    Some(super::destruction::Body {
        unit,
        class: s.class,
        walker: s.walker,
        dead: s.dead,
        visible: s.active && s.gone.is_none() && out[o::GONE] != -1.,
        position: std::array::from_fn(|i| out[o::POSITION + i]),
        velocity: std::array::from_fn(|i| out[o::VELOCITY + i]),
        names: &m.bones,
        parents: &m.parents,
        nodes: &units.nodes,
        stride: bfe_presentation::layout::unit_node::STRIDE,
        at: (units.actor_node_start(s.actor) + 2) * bfe_presentation::layout::unit_node::STRIDE + bfe_presentation::layout::unit_node::WORLD,
        weapon,
    })
}

/// Whether unit `id`'s life `life` is a human's: the Character its state
/// summary named for that life is a human on the roster.
fn human(characters: &std::collections::HashMap<u32, (u32, u16)>, roster: &super::roster::Roster, id: u32, life: u32) -> bool {
    characters
        .get(&id)
        .filter(|&&(named, _)| named == life)
        .and_then(|&(_, character)| roster.rows().nth(character as usize))
        .is_some_and(|(_, c)| c.human)
}

/// The line the drawn soldier's crosshair sits on (feet, yaw, pitch, posture, in the air): from his
/// eye in first person, along the chase camera of his class (`sections`) in third person.
pub(crate) fn crosshair_ray(
    (pos, yaw, pitch, posture, air): ([f64; 3], f64, f64, usize, bool),
    first: bool, zoom: f64,
    sections: Option<&[bfe_presentation::cameras::soldier::Section; 6]>,
) -> ([f64; 3], [f64; 3]) {
    use bfe_presentation::cameras::math::V8;
    let feet = three::Vector3::new(pos[0], pos[1], pos[2]);
    let basis = bfe_presentation::aim::Basis::new::<V8>(feet, yaw, pitch, posture, air);
    let eye = basis.eye(feet, feet, posture, air, zoom);
    if let Some(sections) = sections {
        let p = if air { 0 } else { posture.min(2) };
        let section = &sections[p + if zoom > 1. { 3 } else { 0 }];
        let (origin, dir) = bfe_presentation::aim::camera_line::<V8>(feet, yaw, pitch, eye, Some(section));
        return ([origin.x, origin.y, origin.z], [dir.x, dir.y, dir.z]);
    }
    let origin = if first { eye } else { basis.origin };
    ([origin.x, origin.y, origin.z], [basis.direction.x, basis.direction.y, basis.direction.z])
}

fn fallback_reticle_point(
    pos: [f64; 3],
    yaw: f64,
    pitch: f64,
    posture: usize,
    air: bool,
    first_person: bool,
    zoom: f64,
) -> [f64; 3] {
    let feet = three::Vector3::new(pos[0], pos[1], pos[2]);
    let basis = bfe_presentation::aim::Basis::new::<bfe_presentation::cameras::math::V8>(feet, yaw, pitch, posture, air);
    let origin = if first_person {
        basis.eye(feet, feet, posture, air, zoom)
    } else {
        basis.origin
    };
    [
        origin.x + 1024. * basis.direction.x,
        origin.y + 1024. * basis.direction.y,
        origin.z + 1024. * basis.direction.z,
    ]
}

/// Whether a body's pose data fits its skeleton of `bones` bones and the spawn
/// preview. A mod's body that does not is left out.
fn drawable(input: &bfe_presentation::unit_content::Input, bones: usize) -> bool {
    input.bones.len() == bones
        && (1..=Units::PREVIEW_BONES).contains(&bones)
        && input.bones.iter().any(|b| b.name.eq_ignore_ascii_case("dummyroot"))
}

#[cfg(test)]
mod preview_size_tests {
    use super::*;

    #[test]
    fn a_body_too_large_for_the_spawn_preview_is_left_out() {
        for (bones, fits) in [(Units::PREVIEW_BONES, true), (Units::PREVIEW_BONES + 1, false)] {
            let rows: Vec<_> = (0..bones).map(|n| serde_json::json!({"name":if n == 0 { "DummyRoot" } else { "arm" },
                "parent":if n == 0 { -1 } else { 0 }, "pose":[0,0,0,1, 0,0,0, 1,1,1]})).collect();
            let set = vec![None::<usize>; 9];
            let input: bfe_presentation::unit_content::Input = serde_json::from_value(serde_json::json!({"bones":rows, "clips":[], "walker":null,
                "tables":{"sets":[set, set, set], "alert":set, "transitions":[[null, null, null], [null, null, null], [null, null, null]],
                    "thrown":[[null, null, null, null], [null, null, null, null]], "upper":[]}})).unwrap();
            let shown = drawable(&input, bones);
            if shown {
                let mut preview = Units::preview();
                let content = preview.share(std::sync::Arc::new(input.load()));
                preview.actor(content, &vec![Matrix4::default().elements; bones]);
            }
            assert_eq!(shown, fits, "{bones} bones");
        }
    }
}

#[cfg(test)]
mod mounted_ray_tests {
    use super::*;
    use crate::online::replay::MountedGun;

    #[test]
    fn mounted_sight_stops_at_nearest_unit_or_wall_without_hitting_its_gunner() {
        use bfe_sim::units::shapes::{v3, HitShape, ShapePart, ShapeType};
        let sphere = |z| HitShape {
            r#type: ShapeType::Sphere, part: ShapePart::Body, center: [0., 0., z],
            radius: 1., ..Default::default()
        };
        let targets = [(5, sphere(2.)), (7, sphere(8.)), (9, sphere(6.))];
        let cast = |reach| sight_target(v3([0.; 3]), v3([0., 0., 1.]), reach, 5, &targets);
        assert!((cast(12.).z - 5.).abs() < 1e-9);
        assert_eq!(cast(3.).z, 3.);
    }

    #[test]
    fn mounted_ray_ignores_only_its_own_body_when_hull_and_turret_ids_overlap() {
        let hull = MountedGun { kind: k::VEHICLE, identity: (11, 4), seat: 0, slot: 0, barrel: 1 };
        let gun = MountedGun { kind: k::TURRET, ..hull };
        let vehicle = || Some(([1., 2., 3.], [0., 0., 1.]));
        let turret = || Some(([9., 8., 7.], [1., 0., 0.]));
        let body = |kind, identity| {
            assert_eq!(identity, (11, 4));
            Some(if kind == k::VEHICLE { 31 } else { 62 })
        };
        assert_eq!(mounted_ray(hull, vehicle, turret, body), Some(([1., 2., 3.], [0., 0., 1.], 31)));
        assert_eq!(mounted_ray(gun, vehicle, turret, body), Some(([9., 8., 7.], [1., 0., 0.], 62)));
        assert!(mounted_ray(gun, vehicle, || None, body).is_none());
        assert_eq!(mounted_ray(hull, vehicle, turret, |_, _| None).unwrap().2, -1);
    }
}

#[cfg(test)]
mod walker_aim_tests {
    use super::*;

    #[test]
    fn fallback_reticle_point_projects_along_aim_direction_without_vertical_bias() {
        let pos = [10.0, 3.0, -5.0];
        let basis = bfe_presentation::aim::Basis::new::<bfe_presentation::cameras::math::V8>(
            three::Vector3::new(pos[0], pos[1], pos[2]),
            0.0,
            0.0,
            0,
            false,
        );
        let pt = fallback_reticle_point(pos, 0.0, 0.0, 0, false, false, 1.0);
        // Zero pitch along +Z must keep y equal to the aim basis origin (not shifted vertically).
        assert!((pt[0] - basis.origin.x).abs() < 1e-6, "x={}", pt[0]);
        assert!((pt[1] - basis.origin.y).abs() < 1e-6, "y={} vs origin.y={}", pt[1], basis.origin.y);
        assert!((pt[2] - (basis.origin.z + 1024.0)).abs() < 1e-6, "z={}", pt[2]);

        // Pitched aim (+0.25 rad) must land exactly at origin + 1024 * direction.
        let pitched = bfe_presentation::aim::Basis::new::<bfe_presentation::cameras::math::V8>(
            three::Vector3::new(pos[0], pos[1], pos[2]),
            0.4,
            0.25,
            0,
            false,
        );
        let pt2 = fallback_reticle_point(pos, 0.4, 0.25, 0, false, false, 1.0);
        let expected_y = pitched.origin.y + 1024.0 * pitched.direction.y;
        assert!((pt2[1] - expected_y).abs() < 1e-6, "pitched y={} vs {expected_y}", pt2[1]);
    }

    // A droideka aims as a human's only for the life its state named a
    // human's Character: a bot's, another life's, a unit without a
    // Character (65535) or one never named keep a bot's eye line.
    #[test]
    fn a_droideka_is_a_humans_for_the_life_its_state_named() {
        // The roster's frozen schema-4 publication: a human, then a bot.
        let bytes = [
            2, 0, 0, 0, 2, 1, 1, 7, 0, 1, 0, 3, 0, 4, 0, 1, 0, 1, 6, b'P', b'l', b'a', b'y', b'e',
            b'r', 2, 0, 2, 0, 0, 0, 5, 0, 1, 0, 255, 255, 0, 3, b'B', b'o', b't',
        ];
        let mut roster = super::super::roster::Roster::default();
        assert_eq!(roster.receive(4, 70000, &bytes), Some(()));
        let characters = std::collections::HashMap::from([(7, (2, 0)), (8, (2, 1)), (9, (2, 65535))]);
        assert!(human(&characters, &roster, 7, 2));
        assert!(!human(&characters, &roster, 7, 3));
        assert!(!human(&characters, &roster, 8, 2));
        assert!(!human(&characters, &roster, 9, 2));
        assert!(!human(&characters, &roster, 10, 2));
    }

    // A 2005 map's light is also in its shade regions, and its one ambient colour may be
    // nothing (Coruscant): a 2005 battle's droideka, drawn by the 2004 game's program, was
    // black wherever the sun did not reach it. A registry body is drawn with its own game's
    // light, at every shadow setting.
    #[test]
    fn a_battle_draws_its_unit_bodies_with_its_own_games_light() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let selectors: Vec<bfe_render::actor_resources::Selector> =
            serde_json::from_str(include_str!("../../../bfe-render/src/actor-selectors.json")).unwrap();
        let extended = |key: &str| {
            let selector = selectors.iter().find(|s| s.key == key).unwrap_or_else(|| panic!("{key} is no actor program"));
            selector.defines.iter().any(|(name, _)| name == "EXTENDED_LIGHT")
        };
        // The shadow settings' cascades: off, low, medium, high and ultra.
        for cascades in [0, 2, 3, 4] {
            let released = unit_program_key(Swbf1, cascades).unwrap();
            assert!(!released.contains("-ext-"), "the 2004 game keeps its released program: {released}");
            let own = unit_program_key(Swbf2, cascades).unwrap();
            assert!(own.starts_with("actors/skinned-ext-") && extended(&own), "{cascades} cascades: {own}");
            assert_ne!(released, own);
        }
        // The extended program reads the shade regions a pixel at a time: the body's own look
        // carries the map's brightness only, or a region's sun scale would be applied twice.
        let shaded = [0.4, 0.5, 0.25, 0.7];
        assert_eq!(unit_look(Swbf1, shaded), shaded);
        assert_eq!(unit_look(Swbf2, shaded), [1., 0., 0., 0.7]);
        assert_eq!(first_person_look(Swbf1, shaded, 0.25), [0.1, 0.5, 0.25, 0.7]);
        assert_eq!(first_person_look(Swbf2, shaded, 0.0), [1., 0., 0., 0.7]);
    }

    // Remote actors defer ROOT_WORLD updates until append_visible draws them.
    // Reusing a pooled actor slot after death must never report the old life's
    // drawn position for a newly spawned or off-camera soldier.
    #[test]
    fn reused_off_camera_actor_reports_live_feet_not_previous_life_death_spot() {
        let set = vec![None::<usize>; 9];
        let input: bfe_presentation::unit_content::Input = serde_json::from_value(serde_json::json!({
            "bones": [{"name": "DummyRoot", "parent": -1, "pose": [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0]}],
            "clips": [], "walker": null,
            "tables": {
                "sets": [set, set, set], "alert": set,
                "transitions": [[null, null, null], [null, null, null], [null, null, null]],
                "thrown": [[null, null, null, null], [null, null, null, null]], "upper": []
            }
        })).unwrap();
        let mut units = Units::preview();
        let content = units.share(std::sync::Arc::new(input.load()));
        let actor = units.actor(content, &[Matrix4::default().elements]);
        let pose_remote = |units: &mut Units, generation: f64, pos: [f64; 3]| {
            units.input[f::VERSION] = VERSION as f64;
            units.input[f::FIRST_PERSON] = -1.;
            units.input[f::ACTORS] = 1.;
            units.input[f::DT] = 1. / 60.;
            let row = &mut units.input[f::STRIDE + actor * i::STRIDE..][..i::STRIDE];
            row.fill(0.);
            row[i::ACTOR] = actor as f64;
            row[i::ID] = 7.;
            row[i::GENERATION] = generation;
            row[i::PRESENT] = 1.;
            row[i::NETWORK] = 1.;
            row[i::POSITION..i::POSITION + 3].copy_from_slice(&pos);
            row[i::PREVIOUS_POSITION..i::PREVIOUS_POSITION + 3].copy_from_slice(&pos);
            units.pose_frame_with_visibility(None);
        };
        let death_spot = [12., 0., -8.];
        let spawn_spot = [-40., 0., 50.];
        let away_spot = [-55., 0., 60.];

        // Life 1 is drawn in view at death_spot, populating ROOT_WORLD.
        pose_remote(&mut units, 1., death_spot);
        units.refresh_actor(actor);
        assert_eq!(actor_feet(&units.output, actor, 1), Some(death_spot));

        // Life 1 dies and the pooled actor is rebound for life 2. Before pose_frame
        // runs for life 2, no feet exist for either life.
        units.reset_binding(actor);
        assert_eq!(actor_feet(&units.output, actor, 1), None);
        assert_eq!(actor_feet(&units.output, actor, 2), None);

        // Life 2 spawns behind cover / off-camera: pose_frame updates POSITION
        // and leaves STALE=1 while ROOT_WORLD still holds life 1's death_spot.
        pose_remote(&mut units, 2., spawn_spot);
        assert_eq!(units.output[actor * o::STRIDE + o::STALE], 1.);
        assert_eq!(units.output[actor * o::STRIDE + o::ROOT_WORLD + 12], death_spot[0]);
        assert_eq!(actor_feet(&units.output, actor, 1), None);
        assert_eq!(actor_feet(&units.output, actor, 2), Some(spawn_spot));

        // Once drawn in view, ROOT_WORLD updates; moving off-camera again still tracks live feet.
        units.refresh_actor(actor);
        assert_eq!(units.output[actor * o::STRIDE + o::STALE], 0.);
        assert_eq!(actor_feet(&units.output, actor, 2), Some(spawn_spot));
        pose_remote(&mut units, 2., away_spot);
        assert_eq!(units.output[actor * o::STRIDE + o::STALE], 1.);
        assert_eq!(actor_feet(&units.output, actor, 2), Some(away_spot));
    }
}

pub(crate) fn actor_feet(output: &[f64], actor: usize, generation: u32) -> Option<[f64; 3]> {
    let base = actor * o::STRIDE;
    let row = output.get(base..base + o::STRIDE)?;
    if row[o::GENERATION] != f64::from(generation) || row[o::GONE] == -1. {
        return None;
    }
    if row[o::STALE] == 0. {
        Some([row[o::ROOT_WORLD + 12], row[o::ROOT_WORLD + 13], row[o::ROOT_WORLD + 14]])
    } else {
        Some([row[o::POSITION], row[o::POSITION + 1], row[o::POSITION + 2]])
    }
}
