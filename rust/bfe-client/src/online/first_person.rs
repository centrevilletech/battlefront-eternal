//! FirstPersonView's cold rig and rigid-part admission. Units owns its pose,
//! clip selection and held model; the renderer's view phase owns the depth
//! clear and separate lens. No native animation controller is introduced.
use super::{models::Model, receiver::Receiver, replay::Replay, seat_cockpit::{Body, Cockpits, Seat}};
use crate::graphics::actors::{sleeve::{self, ArmEnd, Cuff}, Surface};
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_content_native::{loader::authored_json, BattleContent};
use bfe_presentation::{
    layout::{unit_command as c, unit_command_kind as kind, unit_frame as f, unit_header as h, unit_node as n, unit_weapon as w},
    network_layout::{net_kind as k, net_record as r},
    unit_content::FirstPersonInput,
    units::Units,
};
use bfe_render::instances as draw;

mod admission;
pub mod cockpits;
// FirstPersonView resource identity is the source rig, not its class id.
// Classes which share a rig also share immutable geometry and clip data.
// A separate numeric view handle retains mutable clip and attachment clocks;
// the class table merely selects which prepared handle receives facts.
struct Resource {
    source: String,
    input: FirstPersonInput,
    model: String,
    classes: Vec<usize>,
}
#[derive(Default)]
pub struct Prepared {
    resources: Vec<Resource>,
    pub nodes: usize,
    cockpits: Cockpits<String>,
}
struct View {
    id: usize,
    hand: usize,
    wrist: Option<usize>,
    parts: Vec<(usize, Model)>,
    /// What continues the open arm ends in a view wider than the game's own.
    ends: Vec<ArmEnd>,
    closes: bool,
    classes: Vec<usize>,
}
pub struct Views {
    views: Vec<View>,
    weapons: Vec<Option<Model>>,
    // Each weapon definition's animation bank, as a record names it.
    banks: Vec<String>,
    // Each weapon definition's: whether it is thrown (a grenade, a
    // dispenser or a remote), so the hand holds it for its throw.
    thrown: Vec<bool>,
    // Each registry weapon id's definition, as a shot names its weapon.
    by_id: Vec<Option<usize>>,
    // Last predicted own throw `(epoch, id, generation, weapon, throw_time)` so
    // first-person wind-up starts on press without repeating across frames.
    predicted_throw: Option<(f64, f64, f64, usize, f64)>,
    pub active: Option<usize>,
    pub enabled: bool,
    pub pause_steps: bool,
    pub frames: u64,
    /// FirstPersonView.light: the player's light, its sun seen from the gun.
    pub look: [f64; 4],
    /// The view of the vehicle's or turret's seat the player holds.
    cockpits: Cockpits<Vec<Model>>,
}
impl Prepared {
    pub fn new(content: &mut BattleContent) -> Result<Self, String> {
        let defs = content.defs()?;
        let metadata = bfe_content::json::parse_bytes(&content.textures.read("common/anims_fp.json")?).map_err(|e| e.to_string())?;
        let data = std::rc::Rc::from(bfe_content_native::geometry::floats(&content.textures.read("common/anims_fp.bin")?)?);
        let mut resources = Vec::<Resource>::new();
        let mut nodes = 0;
        // First-person resources must precede texture upload and frame-bank
        // reservation. Loading an unseen class after a spawn would otherwise
        // allocate geometry or grow the renderer while drawing that frame.
        // This pass admits every available class, including another side.
        for class in &defs.classes {
            let (Some(id), Some(name)) = (class.registry_id, class.record.get("firstPerson").and_then(Value::as_str)) else {
                continue;
            };
            let side = defs.names.text(class.side);
            let Some(side) = content.content.battle.sides.iter().find(|s| s.name == side) else {
                continue;
            };
            let base = format!("{}/firstperson/{name}", side.dir.trim_start_matches('/'));
            if let Some(resource) = resources.iter_mut().find(|r| r.source == base) {
                resource.classes.push(id as usize);
                continue;
            }
            let rig = bfe_content::json::parse_bytes(&content.textures.read(&format!("{base}.json"))?).map_err(|e| e.to_string())?;
            let model = rig.get("model").and_then(Value::as_str).ok_or("first-person rig has no model")?;
            let records = Value::Object(std::rc::Rc::new(bfe_content::Object::from_written(vec![(
                std::rc::Rc::from(model),
                rig.get("parts").cloned().ok_or("missing first-person parts")?,
            )])));
            let vertices = bfe_content_native::geometry::floats(&content.textures.read(&format!("{base}.bin"))?)?;
            let indices = bfe_content_native::geometry::words(&content.textures.read(&format!("{base}_index.bin"))?)?;
            let pack = bfe_content::models::model_pack(Some(&records), &vertices, &indices)?;
            let paths = content.texture_paths.clone();
            bfe_content_native::loader::append_pack_for_family(
                content.family,
                &mut content.models,
                &pack,
                &format!("{base}/"),
                &|name| paths.get(&name.to_lowercase()).cloned(),
                &mut content.textures,
            )?;
            let bones = rig
                .get("bones")
                .and_then(Value::as_array)
                .ok_or("first-person bones missing")?
                .iter()
                .map(|b| b.get("name").and_then(Value::as_str).unwrap_or("").to_string())
                .collect::<Vec<_>>();
            let clips = bfe_content::clips::load_clips(&metadata, &data, Some(&bones))?;
            let input = bfe_content_native::units::first_person(&rig, &clips, class.walker_clips.is_some())?;
            nodes += input.bones.len() + 1;
            resources.push(Resource { source: base.clone(), input, model: format!("{base}/{model}"), classes: vec![id as usize] });
        }
        let cockpits = cockpits::prepare(content);
        Ok(Self { resources, nodes, cockpits })
    }
    pub async fn admit(self, content: &BattleContent, bridge: &mut Bridge, textures: &[u32], units: &mut Units) -> Result<Views, String> {
        let mut views = Vec::new();
        let mut budget = crate::loading_work::Budget::new();
        for resource in self.resources {
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let id = units.view(bfe_content_native::units::copy_first_person(&resource.input));
            let hand = resource.input.bones.iter().position(|b| b.name.eq_ignore_ascii_case("hp_weapons")).map_or(0, |i| i + 1);
            let mut parts = Vec::new();
            let mut ends = Vec::<ArmEnd>::new();
            let mut arms = Vec::new();
            for (index, mesh) in
                content.models.iter().enumerate().filter(|(_, m)| m.name.rsplit_once('/').is_some_and(|(model, _)| model == resource.model))
            {
                let bone = mesh.material.record["bone"].as_str().unwrap_or("");
                let node = resource.input.bones.iter().position(|b| b.name.eq_ignore_ascii_case(bone)).map_or(0, |i| i + 1);
                let part = Model::part(content, bridge, textures, index)?;
                for row in &part.rows {
                    bridge.actors.admit_arm(bone, row);
                }
                let end = part.rows.first().zip(Cuff::admit(&mesh.geometry, bone));
                arms.push((bone, end.is_some()));
                if let Some((row, (cuff, sleeve))) = end {
                    let key = bridge.r.core.program_key(row[draw::REC_PROGRAM] as usize).ok_or("missing arm program")?.to_string();
                    let geometry = sleeve.register(&mut bridge.r, &key)?;
                    bridge.actors.admit(geometry, &sleeve, Surface::single_pass(&mesh.material));
                    let mut row = *row;
                    row[draw::REC_GEOMETRY] = geometry as f64;
                    ends.push(ArmEnd::new(cuff, node, row, false));
                }
                parts.push((node, part));
            }
            let wrist = resource.input.bones.iter().position(|bone| {
                let name = bone.name.to_ascii_lowercase();
                name.contains("l_wrist") || name.contains("l_hand")
            }).map(|i| i + 1);
            let closes = sleeve::closes(arms.into_iter());
            views.push(View { id, hand, wrist, parts, ends, closes, classes: resource.classes });
        }
        let cockpits = cockpits::admit_or_none(self.cockpits, content, bridge, textures).await;
        let defs = content.defs()?;
        let mut weapons = Vec::new();
        let mut banks = Vec::new();
        let mut thrown = Vec::new();
        let mut by_id = vec![None; defs.registry.weapons.len() + 1];
        for (id, weapon) in defs.weapons.iter().enumerate() {
            if id >= units.weapon_input.len() / w::STRIDE {
                break;
            }
            if budget.tick().await {
                bridge.r.core.state.reset();
            }
            let def = authored_json(&weapon.record);
            let bank = def["AnimationBank"].as_str().unwrap_or("rifle");
            let set = match bank {
                "grenade" => 2.,
                "bazooka" => 3.,
                "pistol" | "tool" | "lightsabre" | "sbdroid" => 1.,
                _ => 0.,
            };
            units.weapon_input[id * w::STRIDE + w::SET] = set;
            units.weapon_input[id * w::STRIDE + w::MODEL] = id as f64;
            let name = def["HighResGeometry"].as_str().or_else(|| def["GeometryName"].as_str()).unwrap_or("");
            weapons.push(Model::new(content, bridge, textures, name, 0)?);
            banks.push(bank.to_string());
            thrown.push(matches!(def["base"].as_str(), Some("grenade" | "dispenser" | "remote")));
            if let Some(slot) = weapon.registry_id.and_then(|registry| by_id.get_mut(usize::from(registry))) {
                *slot = Some(id);
            }
        }
        Ok(Views {
            views,
            weapons,
            banks,
            thrown,
            by_id,
            predicted_throw: None,
            active: None,
            enabled: false,
            pause_steps: false,
            frames: 0,
            look: [1., 0., 0., 1.],
            cockpits,
        })
    }
}
impl Views {
    /// The seat the player looks out of, none on foot or in the chase view, the camera's place and the walker's
    /// body whose steps move its cockpit.
    pub(crate) fn select_cockpit(&mut self, seat: Option<Seat>, camera: &three::Matrix4, wide: f64, dt: f64, body: Option<Body>) {
        self.cockpits.select(seat, camera, wide, dt);
        self.cockpits.step(body, self.pause_steps);
    }

    pub(crate) fn cockpit_active(&self) -> bool {
        self.cockpits.current().is_some()
    }

    /// The definition of a registry weapon in the grenade bank.
    fn grenade_bank(&self, registry: usize) -> Option<usize> {
        self.by_id.get(registry).copied().flatten().filter(|&index| self.banks.get(index).is_some_and(|bank| bank == "grenade"))
    }
    /// Whether the class's arms can be drawn wider than the game's own picture shows them.
    pub(crate) fn arms_close(&self, class: usize) -> bool {
        self.views.iter().any(|view| view.closes && view.classes.contains(&class))
    }
    /// Whether the weapon in the hand is held like a launcher. Reads the same
    /// shown index the drawn model follows, so the two change together.
    pub(crate) fn drawn_is_bazooka(&self, units: &Units) -> bool {
        self.banks
            .get(units.input[f::FIRST_PERSON_SHOWN] as usize)
            .is_some_and(|bank| bank == "bazooka")
    }
    /// Where the view's hand (hp_weapons) is in the units' node bank, while
    /// a class with a view is played.
    pub fn hand_node(&self, units: &Units) -> Option<usize> {
        let view = &self.views[self.active?];
        Some(units.view_node_start(view.id) + view.hand)
    }
    pub(super) fn arc_pose(&self, units: &Units, guns: &super::lightning::Guns) -> Option<super::lightning::ArmPose> {
        let view = &self.views[self.active?];
        if !self.enabled || units.header[h::FIRST_PERSON_VISIBLE] == 0. || view.hand == 0 {
            return None;
        }
        let world = |node: usize| {
            let at = (units.view_node_start(view.id) + node) * n::STRIDE + n::WORLD;
            units.nodes.get(at..at + 16)?.first_chunk::<16>()
        };
        let wrist = view.wrist.and_then(world).map(|m| [m[12], m[13], m[14]]);
        let model = units.header[h::FIRST_PERSON_MODEL];
        let local = (model >= 0. && model.fract() == 0.).then_some(model as usize)
            .filter(|&i| self.weapons.get(i).is_some_and(Option::is_some))
            .and_then(|i| guns.ids.get(i)).and_then(|&id| guns.muzzles.get(id)).copied().flatten();
        if view.parts.is_empty() && local.is_none() { return None; }
        super::lightning::ArmPose::new(world(view.hand)?, wrist, local)
    }
    // FirstPersonView receives the current private arsenal and body facts.
    // The units owner selects clips, samples bones and places its attachment
    // beneath the view camera. Neither weapon timers nor animation time is
    // advanced by the native resource shell.
    pub fn frame(&mut self, units: &mut Units, receiver: &Receiver, prediction: &Replay, guns: &super::lightning::Guns, camera: &[f64; 16], cue: f64) {
        self.active = self.views.iter().position(|view| view.classes.contains(&receiver.own.class));
        let index = self.active.map_or(-1., |i| self.views[i].id as f64);
        units.input[f::FIRST_PERSON] = index;
        units.input[f::FIRST_PERSON_ACTIVE] = (self.enabled && receiver.own.alive && receiver.own.mount.is_none()) as u8 as f64;
        units.input[f::FIRST_PERSON_ZOOMED] = (prediction.display_zoom(&receiver.own) > 1.) as u8 as f64;
        units.input[f::FIRST_PERSON_CAMERA..f::FIRST_PERSON_CAMERA + 16].copy_from_slice(camera);
        units.input[f::FIRST_PERSON_SHOWN] = -1.;
        if cue > 0. {
            let at = units.input[f::COMMANDS] as usize * c::STRIDE;
            if let Some(row) = units.commands.get_mut(at..at + c::STRIDE) {
                row.fill(0.);
                row[c::KIND] = kind::FIRST_PERSON_CUE as f64;
                row[c::SECONDS] = cue;
                units.input[f::COMMANDS] += 1.;
            }
        }
        // The weapon in the hand (PlayerCombat.updateHeld): a thrown weapon
        // for the whole of its throw, its model gone once it has left the
        // hand, a repair tool while it works, otherwise the primary. Every
        // weapon's row is kept current, the thrown one's too.
        let selected = prediction.selected();
        let (mut primary, mut shown, mut throwing) = (0, None, None);
        for weapon in prediction.weapons() {
            let index = weapon.def.0.saturating_sub(1) as usize;
            if index >= self.weapons.len() {
                continue;
            }
            let row = &mut units.weapon_input[index * w::STRIDE..][..w::STRIDE];
            row[w::REVISION] = self.frames as f64;
            row[w::RELOADING] = (weapon.reload_left > 0.) as u8 as f64;
            row[w::HAND_EMPTY] = weapon.hand_empty() as u8 as f64;
            if self.thrown[index] && weapon.busy() {
                throwing.get_or_insert((index, weapon.throw_time));
            }
            if shown.is_none() && primary as f64 == selected[0] {
                shown = Some(index);
            }
            primary += 1;
        }
        // The replayed arsenal cannot say a repair tool is at work (it
        // replays with no repair target): the restored one does.
        let repairing = prediction.restored_repair(&receiver.own).filter(|&index| index < self.weapons.len());
        if let Some(index) = in_hand_weapon(throwing.map(|(i, _)| i), repairing, shown) {
            units.input[f::FIRST_PERSON_SHOWN] = index as f64;
        }
        if let Some(index) = note_predicted_throw(
            &mut self.predicted_throw,
            prediction.ahead(),
            (receiver.epoch, receiver.own.id, receiver.own.generation),
            throwing,
        ) {
            let at = units.input[f::COMMANDS] as usize * c::STRIDE;
            if at + c::STRIDE <= units.commands.len() {
                let row = &mut units.commands[at..at + c::STRIDE];
                row.fill(0.);
                row[c::KIND] = kind::FIRST_PERSON_PLAY as f64;
                row[c::WEAPON] = index as f64;
                row[c::ACTION] = 2.;
                units.input[f::COMMANDS] += 1.;
            }
        }
        // PredictedShots.fire: `combat.view?.play('shoot', weapon)` (or `'throw'`
        // for a grenade-bank weapon) on the tick the player's weapon fires in
        // the client's replay. The world's record of the same shot is then not
        // played again.
        let ahead = |weapon: usize| guns.ahead.get(weapon) == Some(&true);
        for shot in &prediction.shots {
            if shot.vehicle.is_some() || shot.recon.is_some() { continue; }
            let at = units.input[f::COMMANDS] as usize * c::STRIDE;
            if !ahead(guns.ids.get(shot.weapon).copied().unwrap_or(0)) || at + c::STRIDE > units.commands.len() {
                continue;
            }
            let grenade = self.banks.get(shot.weapon).is_some_and(|bank| bank == "grenade");
            let row = &mut units.commands[at..at + c::STRIDE];
            row.fill(0.);
            row[c::KIND] = kind::FIRST_PERSON_PLAY as f64;
            row[c::WEAPON] = if grenade { shot.weapon as f64 } else { units.input[f::FIRST_PERSON_SHOWN] };
            row[c::ACTION] = if grenade { 1. } else { 0. };
            row[c::SHOOTING] = (!grenade) as u8 as f64;
            units.input[f::COMMANDS] += 1.;
        }
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::COMBAT as f64 || field.row[r::SCHEMA] != 8. {
                continue;
            }
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Event<'a> {
                kind: &'a str,
                #[serde(default)]
                weapon_id: usize,
                #[serde(default)]
                repair: bool,
                #[serde(default)]
                melee: bool,
                #[serde(default)]
                owner_id: u32,
                #[serde(default)]
                owner_generation: u32,
                #[serde(default)]
                bank: Option<&'a str>,
                #[serde(default)]
                prepare: bool,
            }
            let Ok(event) = serde_json::from_slice::<Event>(&field.bytes[..field.length]) else {
                continue;
            };
            if event.owner_id as f64 != receiver.own.id || event.owner_generation as f64 != receiver.own.generation {
                continue;
            }
            // presentEntityEvent "weaponAction" with `prepare`: the player's
            // own throw starts its windup in the first-person arms, with the
            // busy weapon of the record's bank in hand
            // (`weapons.find(w => w.bank === event.bank && w.busy)`). The
            // view ignores it while it is not the one shown. When the client
            // already predicted the throw start/release from its own arsenal,
            // skip the delayed server copy so the clip never plays twice.
            let (weapon, action) = match (event.kind, self.grenade_bank(event.weapon_id)) {
                ("shot", Some(_)) if prediction.shots_ahead() && !event.repair && !event.melee && ahead(event.weapon_id) => continue,
                // presentProjectileShot: the arms play the shot of the weapon
                // that fired it, a throw for the grenade bank (a grenade or
                // a dispenser letting go), not the gun in the other hand.
                ("shot", Some(thrown)) => (thrown as f64, 1.),
                // A repair tick fires the tool the same way: the arms play
                // the tool's own shoot clip on the tool, not on the gun.
                ("shot", _) if event.repair => match repair_clip_weapon(repairing, &guns.ids, event.weapon_id) {
                    Some(tool) => (tool as f64, 0.),
                    None => continue,
                },
                ("shot", _) if prediction.shots_ahead() && !event.repair && !event.melee && ahead(event.weapon_id) => continue,
                ("shot", _) => (units.input[f::FIRST_PERSON_SHOWN], 0.),
                ("weaponAction", _) if event.prepare => {
                    if prediction.ahead()
                        && self.thrown.iter().enumerate().any(|(i, &is_thrown)| {
                            is_thrown && self.banks.get(i).map(String::as_str) == event.bank
                        })
                    {
                        continue;
                    }
                    let held = prediction
                        .weapons()
                        .filter(|weapon| weapon.busy())
                        .map(|weapon| weapon.def.0.saturating_sub(1) as usize)
                        .find(|index| self.banks.get(*index).map(String::as_str) == event.bank);
                    let Some(held) = held else {
                        continue;
                    };
                    (held as f64, 2.)
                }
                _ => continue,
            };
            let at = units.input[f::COMMANDS] as usize * c::STRIDE;
            if at + c::STRIDE > units.commands.len() {
                break;
            }
            let row = &mut units.commands[at..at + c::STRIDE];
            row.fill(0.);
            row[c::KIND] = kind::FIRST_PERSON_PLAY as f64;
            row[c::WEAPON] = weapon;
            row[c::ACTION] = action;
            row[c::SHOOTING] = (action == 0.) as u8 as f64;
            units.input[f::COMMANDS] += 1.;
        }
        self.frames += 1;
    }
    // First-person instances have their own lens and depth-cleared view pass.
    // Their matrices are already in the units node bank, so submission only
    // copies prepared model rows. They cannot consume the world pass's live
    // hull budget or overwrite a later transparent effect's instance data.
    // `sleeves`: the view is not the game's own, so the arms' open ends are closed.
    pub fn append(&self, units: &Units, bridge: &mut Bridge, sleeves: bool) -> (usize, usize) {
        if let Some(drawn) = cockpits::append(&self.cockpits, bridge, self.look) {
            return drawn;
        }
        let Some(index) = self.active else {
            return (0, 0);
        };
        if units.header[h::FIRST_PERSON_VISIBLE] == 0. {
            return (0, 0);
        }
        let view = &self.views[index];
        let start = units.view_node_start(view.id);
        let mut records = 0;
        let mut bones = 0;
        for (node, model) in &view.parts {
            let at = (start + node) * n::STRIDE + n::WORLD;
            let matrix: [f64; 16] = units.nodes[at..at + 16].try_into().unwrap();
            (records, bones) = model.append_look(bridge, &matrix, records, bones, Some(self.look));
        }
        // A hand with nothing in it is -1, which `as usize` would turn into
        // weapon 0 (the rifle drawn in an empty throwing hand).
        let model = units.header[h::FIRST_PERSON_MODEL];
        if let Some(model) = (model >= 0.).then(|| self.weapons.get(model as usize)).flatten().and_then(Option::as_ref) {
            let at = (start + view.hand) * n::STRIDE + n::WORLD;
            let matrix: [f64; 16] = units.nodes[at..at + 16].try_into().unwrap();
            (records, bones) = model.append_look(bridge, &matrix, records, bones, Some(self.look));
        }
        // A headset closes the ends itself, from its own tracked shoulders.
        if sleeves && !bridge.actors.stereo() {
            for end in &view.ends {
                if records == draw::MAX_RECORDS || bones + Cuff::JOINTS > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_record_drop(1);
                    break;
                }
                let at = (start + end.at) * n::STRIDE + n::WORLD;
                let matrix: [f64; 16] = units.nodes[at..at + 16].try_into().unwrap();
                let mut row = end.place(&matrix, &bridge.r.core.input, &mut bridge.r.core.bones, bones);
                row[draw::REC_LOOK..draw::REC_LOOK + 4].copy_from_slice(&self.look);
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
                bones += Cuff::JOINTS;
            }
        }
        (records, bones)
    }
}

/// The weapon in the hand: a thrown weapon for its throw, then a repair
/// tool while it works, otherwise the primary.
pub(crate) fn in_hand_weapon(thrown: Option<usize>, repairing: Option<usize>, primary: Option<usize>) -> Option<usize> {
    thrown.or(repairing).or(primary)
}

/// Which definition plays a repair tick's clip: the tool in the hand
/// (`repairing`, the player's own class's entry), when the record names
/// that same registry weapon. Classes sharing one cutter share its
/// registry id but not its index, so compare ids, never look the id up
/// in a per-class table. No tool in hand (a record arriving just after
/// he let go) plays nothing.
pub(crate) fn repair_clip_weapon(repairing: Option<usize>, ids: &[usize], event_weapon: usize) -> Option<usize> {
    repairing.filter(|&index| ids.get(index) == Some(&event_weapon))
}

fn note_predicted_throw(
    state: &mut Option<(f64, f64, f64, usize, f64)>,
    active: bool,
    life: (f64, f64, f64),
    throwing: Option<(usize, f64)>,
) -> Option<usize> {
    if !active {
        *state = None;
        return None;
    }
    let Some((index, throw_time)) = throwing else {
        *state = None;
        return None;
    };
    let started = match *state {
        Some((epoch, id, generation, prev_idx, prev_time))
            if epoch == life.0 && id == life.1 && generation == life.2 && prev_idx == index =>
        {
            prev_time - throw_time > 0.05
        }
        _ => true,
    };
    *state = Some((life.0, life.1, life.2, index, throw_time));
    started.then_some(index)
}

#[cfg(test)]
mod throw_tests {
    use super::*;

    #[test]
    fn a_repair_tick_plays_on_the_tool_in_the_hand_not_a_sharing_class() {
        // Two classes share cutter registry id 5 at indexes 1 and 3; the
        // player is the first sharer, so his tick plays on index 1, not
        // the other class's entry. With no tool in hand, nothing plays.
        let ids = [1, 5, 2, 5];
        assert_eq!(repair_clip_weapon(Some(1), &ids, 5), Some(1));
        assert_eq!(repair_clip_weapon(Some(3), &ids, 5), Some(3));
        assert_eq!(repair_clip_weapon(None, &ids, 5), None);
        assert_eq!(repair_clip_weapon(Some(1), &ids, 2), None);
    }

    #[test]
    fn a_busy_repair_tool_is_the_weapon_in_the_hand() {
        // A throw in flight wins, then a repair tool at work, else the gun.
        assert_eq!(in_hand_weapon(Some(3), Some(2), Some(0)), Some(3));
        assert_eq!(in_hand_weapon(None, Some(2), Some(0)), Some(2));
        assert_eq!(in_hand_weapon(None, None, Some(0)), Some(0));
        assert_eq!(in_hand_weapon(None, None, None), None);
    }

    #[test]
    fn predicted_throw_starts_once_tolerates_small_rollback_and_rearms_for_next_throw() {
        let mut state = None;
        let life = (1., 7., 2.);
        assert_eq!(note_predicted_throw(&mut state, false, life, Some((3, 0.))), None);
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.))), Some(3));
        // Advancing throw_time or a 1-tick rollback must not re-trigger wind-up.
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.05))), None);
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.03))), None);
        // Back-to-back throw resetting throw_time back to 0 starts again.
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.25))), None);
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.))), Some(3));
        // Finishing a throw clears state so the next throw fires cleanly.
        assert_eq!(note_predicted_throw(&mut state, true, life, None), None);
        assert_eq!(note_predicted_throw(&mut state, true, life, Some((3, 0.))), Some(3));
    }
}
