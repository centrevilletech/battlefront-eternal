//! Doors and animated map objects use the shared prop presentation clock.
use super::receiver::Receiver;
use crate::render_bridge::Bridge;
use bfe_content::{odf::num, Value};
use bfe_content_native::{placed::PosedBounds, BattleContent};
use bfe_pose::rig::hull::HullRig;
use bfe_presentation::{
    layout::{prop_frame as f, prop_input as p, prop_limits as lim, prop_output as o, trap_input as t},
    network_layout::{net_kind as k, net_record as r},
    props::{PropInput, Props, TrapDesc, TriggerInput},
};
use bfe_render::instances as draw;
use three::{Matrix4, Vector3};
struct View {
    rig: HullRig,
    inverses: Vec<Matrix4>,
    skin: Vec<f32>,
    rows: Vec<[f64; draw::REC_STRIDE]>,
    culled: Vec<PosedBounds>,
    bone: usize,
    death_camera: bool,
}
impl View {
    /// Take this view's pose from the owner's bone records.
    fn pose(&mut self, bones: &[f64]) {
        for (i, id) in self.rig.bones.iter().enumerate() {
            let row = &bones[(self.bone + i) * 7..];
            let n = self.rig.tree.node_mut(*id);
            n.quaternion.set(row[0], row[1], row[2], row[3]);
            n.position.set(row[4], row[5], row[6]);
        }
        self.rig.tree.update_matrix_world(self.rig.root, true);
        for (i, id) in self.rig.bones.iter().chain(std::iter::once(&self.rig.static_bone)).enumerate() {
            let mut m = self.rig.tree.node(*id).matrix_world;
            m.multiply(&self.inverses[i]);
            for j in 0..16 {
                self.skin[i * 16 + j] = m.elements[j] as f32;
            }
        }
    }
    /// The rows to draw, each with its bounds where the pose carries the part.
    fn drawn(&self) -> impl Iterator<Item = [f64; draw::REC_STRIDE]> + '_ {
        self.rows.iter().zip(&self.culled).map(|(recipe, culled)| {
            let mut row = *recipe;
            culled.place(&self.skin, &mut row);
            row
        })
    }
}
struct TrapView {
    building: usize,
    view: View,
    pad_rows: Vec<[f64; draw::REC_STRIDE]>,
    pad_bones: Vec<f32>,
    phase: u8,
    started: f64,
}
#[derive(Clone, Copy)]
struct Holding { id: u32, generation: u32, grab: usize, since: f64 }
struct Rider { handle: usize, birth: Option<(u32, u32, u64)> }
pub struct Animated {
    space_doors: Vec<super::space_doors::Door>,
    owner: Box<Props>,
    views: Vec<View>,
    /// The view of each animated prop the server publishes, in its order.
    published: Vec<Option<usize>>,
    traps: Vec<TrapView>,
    holds: Vec<Option<Holding>>,
    grab_clips: Vec<Vec<String>>,
    held_clips: Vec<Option<usize>>,
    riders: Vec<Option<Rider>>,
    rider_clips: std::collections::BTreeMap<usize, Vec<(String, usize, u32)>>,
}
pub(super) struct Swbf2PropSpec {
    bank: String,
    clips: Vec<String>,
    triggers: Vec<(String, String, f64, bool)>,
    idle_delay: f64,
}

fn parse_swbf2_prop_spec(pairs: &[(String, String)], default_bank: &str) -> Swbf2PropSpec {
    let mut bank: Option<String> = None;
    let mut clips = Vec::new();
    let mut triggers = Vec::new();
    let mut idle_delay = 0.0;
    for (k, v) in pairs {
        if k.eq_ignore_ascii_case("AnimationName") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                bank = Some(trimmed.to_owned());
            }
        } else if k.eq_ignore_ascii_case("Animation") {
            let trimmed = v.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && clips.len() < 5 {
                clips.push(trimmed);
            }
        } else if k.eq_ignore_ascii_case("AnimationTrigger") && triggers.len() < 3 {
            let mut tokens = v.split_ascii_whitespace();
            if let (Some(action), Some(node), Some(radius)) =
                (tokens.next(), tokens.next(), tokens.next().and_then(|s| s.parse::<f64>().ok()))
            {
                if radius.is_finite() && radius > 0.0 {
                    let has_sound = tokens.next().is_some();
                    triggers.push((action.to_ascii_lowercase(), node.to_owned(), radius, has_sound));
                }
            }
        } else if k.eq_ignore_ascii_case("IdleDelay") {
            if let Ok(d) = v.trim().parse::<f64>() {
                if d.is_finite() && d >= 0.0 {
                    idle_delay = d;
                }
            }
        }
    }
    Swbf2PropSpec {
        bank: bank.unwrap_or_else(|| default_bank.to_owned()),
        clips,
        triggers,
        idle_delay,
    }
}

fn collect_swbf2_prop_pairs(content: &BattleContent, desc: &Value) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let class = desc.get("class").and_then(Value::as_str).unwrap_or("");
    if !class.is_empty() {
        let mut found_class = false;
        if let Some(entc) = content
            .content
            .battle
            .swbf2
            .as_ref()
            .and_then(|s| s.map_admission.map_classes.as_ref())
            .and_then(|c| c.get("entc"))
            .and_then(Value::as_object)
        {
            let cls = entc.get(class).or_else(|| {
                entc.entries()
                    .find(|(n, _)| n.eq_ignore_ascii_case(class))
                    .map(|(_, v)| v)
            });
            if let Some(arr) = cls.and_then(|c| c.get("properties")).and_then(Value::as_array) {
                found_class = true;
                for item in arr {
                    if let Some(pair) = item.as_array() {
                        if let (Some(k), Some(v)) = (pair.first().and_then(Value::as_str), pair.get(1).and_then(Value::as_str)) {
                            pairs.push((k.to_owned(), v.to_owned()));
                        }
                    }
                }
            }
        }
        if !found_class {
            if let Some(classes) = content.map.get("classes").and_then(serde_json::Value::as_object) {
                let cls = classes.get(class).or_else(|| {
                    classes
                        .iter()
                        .find(|(n, _)| n.eq_ignore_ascii_case(class))
                        .map(|(_, v)| v)
                });
                if let Some(arr) = cls.and_then(|c| c.get("properties")).and_then(serde_json::Value::as_array) {
                    for item in arr {
                        if let Some(pair) = item.as_array() {
                            if let (Some(k), Some(v)) = (
                                pair.first().and_then(serde_json::Value::as_str),
                                pair.get(1).and_then(serde_json::Value::as_str),
                            ) {
                                pairs.push((k.to_owned(), v.to_owned()));
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(arr) = desc.get("properties").and_then(Value::as_array) {
        for item in arr {
            if let Some(pair) = item.as_array() {
                if let (Some(k), Some(v)) = (pair.first().and_then(Value::as_str), pair.get(1).and_then(Value::as_str)) {
                    pairs.push((k.to_owned(), v.to_owned()));
                }
            }
        }
    }
    pairs
}

pub(super) fn load_swbf2_prop_clips(
    content: &BattleContent,
    desc: &Value,
    model_name: &str,
    bone_names: &[String],
    samples: &mut Option<std::rc::Rc<[f32]>>,
) -> Result<Option<(Swbf2PropSpec, bfe_content::clips::Clips)>, String> {
    let Some(swbf2) = content.content.battle.swbf2.as_ref() else {
        return Ok(None);
    };
    let Some(meta) = swbf2.map_admission.map_anim_banks.as_ref() else {
        return Ok(None);
    };
    let pairs = collect_swbf2_prop_pairs(content, desc);
    let spec = parse_swbf2_prop_spec(&pairs, model_name);
    let has_bank = meta
        .get("banks")
        .and_then(Value::as_object)
        .is_some_and(|banks| banks.entries().any(|(k, _)| k.eq_ignore_ascii_case(&spec.bank)));
    if !has_bank || spec.clips.is_empty() {
        return Ok(None);
    }
    if samples.is_none() {
        let Some(bytes) = swbf2.map_admission.map_anim_bin.as_ref() else {
            return Ok(None);
        };
        *samples = Some(std::rc::Rc::from(
            bfe_content::bin_arrays::f32s(bytes).map_err(|e| e.to_string())?,
        ));
    }
    let mut aliases: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for clip_name in &spec.clips {
        aliases
            .entry(bfe_content::zero_hash::crc_hex(clip_name))
            .or_default()
            .push(clip_name.clone());
    }
    let (loaded, _) = bfe_content::clips::load_clips_by_crc(
        meta,
        samples.as_ref().unwrap(),
        std::slice::from_ref(&spec.bank),
        bone_names,
        &aliases,
    )?;
    if loaded.list.is_empty() {
        return Ok(None);
    }
    Ok(Some((spec, loaded)))
}

impl Animated {
    pub fn new(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
    ) -> Result<Self, String> {
        let mut owner = Box::new(Props::new());
        let space_doors = super::space_doors::Door::admit(content, bridge, textures)?;
        let mut views = Vec::new();
        let mut traps = Vec::new();
        let mut grab_clips = Vec::new();
        let is_swbf2 = content.content.battle.family == bfe_content::GameFamily::Swbf2;
        let mut swbf2_samples: Option<std::rc::Rc<[f32]>> = None;
        // A 2005 map's other animated props play here alone; a creature is the server's.
        let simulated = if is_swbf2 { bfe_sim::world::admit::rows::battle::animated::instances_swbf2(&content.content) } else { Vec::new() };
        let mut published = vec![None; simulated.len()];
        let sources = [
            (false, content.content.battle.props.as_ref()),
            (true, is_swbf2.then(|| content.attached_props.as_ref().map(|a| &a.props)).flatten()),
        ];
        for (is_attached, maybe_data) in sources {
            let Some(data) = maybe_data else { continue };
            for (source, desc) in data
                .get("instances")
                .and_then(Value::as_array)
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
            if !is_attached && space_doors.iter().any(|door| door.skin.instance == source) { continue; }
            let base = desc.get("base").and_then(Value::as_str);
            if is_swbf2 {
                if base != Some("animatedprop") {
                    continue;
                }
            } else if !matches!(base, Some("animatedprop" | "door")) {
                continue;
            }
            let Some(name) = desc.get("model").and_then(Value::as_str) else {
                continue;
            };
            let Some(model) = data.get("models").and_then(|v| v.get(name)) else {
                continue;
            };
            let def = bfe_pose::rig::content::hull_records(&Value::Null, model, &[], vec![], false);
            let creature = (!is_attached).then(|| simulated.iter().position(|i| *i == source)).flatten();
            let swbf2_loaded = if is_swbf2 && creature.is_none() {
                let bone_names: Vec<String> = def.bones.iter().map(|b| b.name.clone()).collect();
                let Some(loaded) = load_swbf2_prop_clips(content, desc, name, &bone_names, &mut swbf2_samples)? else {
                    continue;
                };
                Some(loaded)
            } else {
                None
            };
            let root = def
                .bones
                .iter()
                .position(|b| matches!(b.name.to_lowercase().as_str(), "dummyroot" | "dummy_root"))
                .unwrap_or(0);
            let mut rig = HullRig::try_new(&def)?;
            let inverses = rig
                .bones
                .iter()
                .chain(std::iter::once(&rig.static_bone))
                .map(|id| {
                    let mut m = rig.tree.node(*id).matrix_world;
                    m.invert();
                    m
                })
                .collect::<Vec<_>>();
            let initial = rig
                .bones
                .iter()
                .flat_map(|id| {
                    let n = rig.tree.node(*id);
                    [
                        n.quaternion.x,
                        n.quaternion.y,
                        n.quaternion.z,
                        n.quaternion.w,
                        n.position.x,
                        n.position.y,
                        n.position.z,
                    ]
                })
                .collect::<Vec<_>>();
            let matrix = desc
                .get("matrix")
                .and_then(Value::as_array)
                .ok_or("animated prop has no placement")?;
            for i in 0..16 {
                rig.tree.node_mut(rig.root).matrix.elements[i] = matrix[i].as_f64().unwrap_or(0.);
            }
            rig.tree.node_mut(rig.root).matrix_auto_update = false;
            rig.tree.update_matrix_world(rig.root, true);
            let anim = desc.get("animation").unwrap_or(&Value::Null);
            let names: Vec<&str> = if let Some((spec, _)) = &swbf2_loaded {
                spec.clips.iter().map(String::as_str).collect()
            } else if let Some(a) = anim.get("clips").and_then(Value::as_array) {
                a.iter().filter_map(Value::as_str).collect::<Vec<_>>()
            } else {
                [
                    anim.get("idle"),
                    anim.get("trigger").and_then(|v| v.get("action")),
                ]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect()
            };
            let bank = swbf2_loaded
                .as_ref()
                .map(|(_, loaded)| loaded)
                .or_else(|| {
                    content
                        .content
                        .prop_clips
                        .iter()
                        .find(|(n, _)| n == name)
                        .and_then(|(_, c)| c.as_ref())
                });
            let mut clips = std::collections::BTreeMap::new();
            if let Some(bank) = bank {
                for c in &bank.list {
                    clips.insert(
                        c.name.as_str(),
                        owner.load_clip(
                            c.frames_f64() as usize,
                            c.fps,
                            c.root_motion,
                            c.tracks.iter().map(|n| *n as i32).collect(),
                            c.data().to_vec(),
                        ),
                    );
                }
            }
            let slots = names
                .iter()
                .map(|n| clips.get(n).copied())
                .collect::<Vec<_>>();
            let door = desc.get("base").and_then(Value::as_str) == Some("door");
            let door_clip = if door {
                clips
                    .get("open")
                    .copied()
                    .or_else(|| slots.first().copied().flatten())
            } else {
                None
            };
            let duration = bank
                .and_then(|b| {
                    b.get("open")
                        .or_else(|| names.first().and_then(|n| b.get(n)))
                })
                .map_or(0., |c| c.duration);
            let mut points = Vec::new();
            let mut opens = false;
            if let Some((spec, _)) = &swbf2_loaded {
                for (action, node, radius, sound) in &spec.triggers {
                    let point = rig.tree.node(rig.root).matrix_world;
                    let mut at = Vector3::new(point.elements[12], point.elements[13], point.elements[14]);
                    if let Some(id) = rig.named(Some(node.as_str())) {
                        rig.tree.get_world_position(id, &mut at);
                    }
                    opens |= action == "open";
                    points.push(TriggerInput {
                        slot: names.iter().position(|n| *n == action).map_or(-1, |i| i as i32),
                        point: [at.x, at.y, at.z],
                        radius: *radius,
                        sound: *sound,
                    });
                }
            } else {
                let triggers = anim
                    .get("triggers")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().collect::<Vec<_>>())
                    .unwrap_or_else(|| anim.get("trigger").into_iter().collect());
                for trigger in triggers {
                    let point = rig.tree.node(rig.root).matrix_world;
                    let mut at =
                        Vector3::new(point.elements[12], point.elements[13], point.elements[14]);
                    if let Some(id) = rig.named(trigger.get("node").and_then(Value::as_str)) {
                        rig.tree.get_world_position(id, &mut at);
                    }
                    let action = trigger.get("action").and_then(Value::as_str).unwrap_or("");
                    opens |= action == "open";
                    points.push(TriggerInput {
                        slot: names
                            .iter()
                            .position(|n| *n == action)
                            .map_or(-1, |i| i as i32),
                        point: [at.x, at.y, at.z],
                        radius: num(trigger.get("radius"), 0.),
                        sound: trigger.get("sound").is_some_and(Value::truthy),
                    });
                }
            }
            let index = views.len();
            if let Some(place) = creature {
                published[place] = Some(index);
            } else if !is_swbf2 {
                published.push(Some(index));
            }
            let phase = (((creature.unwrap_or(index) as u64 + 1) * 2654435761) & 0xffff_ffff) as f64 / 4294967296.;
            let time = if anim.get("fromStart").is_some_and(Value::truthy) {
                0.
            } else {
                phase
                    * bank
                        .and_then(|b| names.first().and_then(|n| b.get(n)))
                        .map_or(0., |c| c.frames_f64() / c.fps)
            };
            let mut ids = vec![usize::MAX; rig.tree.nodes.len()];
            let mut nodes = Vec::new();
            super::turrets::copy_nodes(&rig.tree, rig.root, -1, &mut nodes, &mut ids);
            let grabs = if swbf2_loaded.is_some() {
                &[][..]
            } else {
                anim.get("attach").and_then(Value::as_array).unwrap_or(&[])
            };
            let idle_delay = swbf2_loaded
                .as_ref()
                .map_or_else(|| num(anim.get("idleDelay"), 0.), |(spec, _)| spec.idle_delay);
            grab_clips.push(grabs.iter().map(|g|g.get("clip").and_then(Value::as_str).unwrap_or("").to_string()).collect());
            owner.add_prop(PropInput {
                scene: bfe_presentation::scene::Input { nodes, bones: rig.bones.iter().map(|id|ids[*id as usize]).collect(), parent: None },
                root: root as i32,
                initial: initial.clone(),
                bind: initial,
                door,
                door_clip,
                door_duration: duration,
                slots,
                open_slots: names.iter().map(|n| *n == "open").collect(),
                triggers: points,
                opens,
                body: desc.get("collision").is_some_and(Value::truthy),
                idle_delay,
                grabs: !grabs.is_empty(),
                grab_nodes: grabs.iter().map(|g| rig.named(g.get("node").and_then(Value::as_str)).map_or(-1,|id|ids[id as usize] as i32)).collect(),
                time,
            });
            let look = if is_attached {
                bfe_content_native::placed::admit_attached_look(content, source)?
            } else {
                bfe_content_native::placed::admit_look(content, source, 0)?
            };
            let admission = crate::static_scene::moving_props(
                bridge,
                content,
                textures,
                look,
                bridge.shadow_cascades())?;
            views.push(View {
                death_camera: anim.get("deathCamera").is_some_and(Value::truthy),
                skin: vec![0.; inverses.len() * 16],
                rig,
                inverses,
                rows: admission.records,
                culled: admission.bounds,
                bone: owner.bone_start(false, index),
            });
            }
        }
        if let Some(data) = content.content.battle.props.as_ref() {
        for (source, desc) in data.get("instances").and_then(Value::as_array).unwrap_or(&[]).iter().enumerate() {
            if desc.get("base").and_then(Value::as_str) != Some("trap") { continue; }
            let Some(name) = desc.get("model").and_then(Value::as_str) else { continue; };
            let Some(model) = data.get("models").and_then(|m| m.get(name)) else { continue; };
            let def = bfe_pose::rig::content::hull_records(&Value::Null, model, &[], vec![], false);
            let root = def.bones.iter().position(|b| matches!(b.name.to_lowercase().as_str(), "dummyroot" | "dummy_root")).unwrap_or(0);
            let mut rig = HullRig::try_new(&def)?;
            let inverses = rig.bones.iter().chain(std::iter::once(&rig.static_bone)).map(|id| {
                let mut m = rig.tree.node(*id).matrix_world; m.invert(); m
            }).collect::<Vec<_>>();
            let initial = rig.bones.iter().flat_map(|id| {
                let n = rig.tree.node(*id);
                [n.quaternion.x,n.quaternion.y,n.quaternion.z,n.quaternion.w,n.position.x,n.position.y,n.position.z]
            }).collect();
            let matrix = desc.get("matrix").and_then(Value::as_array).ok_or("trap has no placement")?;
            for i in 0..16 { rig.tree.node_mut(rig.root).matrix.elements[i] = matrix[i].as_f64().unwrap_or(0.); }
            rig.tree.node_mut(rig.root).matrix_auto_update = false;
            let settings = desc.get("trap").unwrap_or(&Value::Null);
            let bank = content.content.prop_clips.iter().find(|(n,_)| n == name).and_then(|(_,c)| c.as_ref());
            let mut load = |key| settings.get(key).and_then(Value::as_str).and_then(|n| bank.and_then(|b| b.get(n))).map(|c| {
                (owner.load_clip(c.frames_f64() as usize,c.fps,c.root_motion,c.tracks.iter().map(|n|*n as i32).collect(),c.data().to_vec()),c.frames_f64()/30.)
            });
            let trigger = load("trigger");
            let build = load("build");
            let index = owner.add_trap(TrapDesc { scene: Default::default(), root: root as i32, initial,
                trigger_clip: trigger.map(|c|c.0), build_clip: build.map(|c|c.0), trigger_length: trigger.map_or(0.,|c|c.1) });
            let admission = crate::static_scene::moving_props(bridge,content,textures,
                bfe_content_native::placed::admit_look(content,source,0)?,bridge.shadow_cascades())?;
            let pad = crate::static_scene::moving_props(bridge,content,textures,
                bfe_content_native::placed::admit_trap_pad(content,source)?,bridge.shadow_cascades())?;
            let building = bfe_sim::world::admit::rows::props::live_sources(&content.content.battle).iter().position(|id|*id==source).ok_or("trap has no building id")?;
            traps.push(TrapView { building, view: View { death_camera: false, skin: vec![0.; inverses.len()*16], rig, inverses,
                rows: admission.records, culled: admission.bounds, bone: owner.bone_start(true,index) }, pad_rows: pad.records, pad_bones: pad.bones,
                phase: 0, started: 0. });
        }
        }
        let holds = vec![None; views.len()];
        let held_clips = vec![None; views.len()];
        Ok(Self { owner, space_doors, views, published, traps, holds, grab_clips, held_clips, riders: vec![], rider_clips: Default::default() })
    }
    pub fn bind_actor(&mut self, units: &bfe_presentation::units::Units, actor: usize, model: usize, names: &[(String, f64)]) {
        if self.grab_clips.iter().all(Vec::is_empty) { return; }
        if !self.rider_clips.contains_key(&model) {
            let mut clips = Vec::new();
            for (index, (name, _)) in names.iter().enumerate() {
                if !self.grab_clips.iter().flatten().any(|n| n == name) { continue; }
                if let Some(c) = units.rider_clip(actor, index) {
                    let handle = self.owner.load_clip(c.frames,c.fps,c.root_motion,c.tracks.clone(),c.data.clone());
                    clips.push((name.clone(),index,handle));
                }
            }
            self.rider_clips.insert(model,clips);
        }
        if let Some((skeleton, rig)) = units.rider_source(actor) {
            let handle = self.owner.add_unit_rider(skeleton,rig);
            self.riders.resize_with(self.riders.len().max(actor+1),||None);
            self.riders[actor] = Some(Rider { handle, birth: None });
        }
    }
    pub fn frame(&mut self, receiver: &Receiver, tick: f64, dt: f64, units: &bfe_presentation::units::Units,
        resolve: impl Fn(u32,u32)->Option<(usize,usize)>) {
        super::space_doors::Door::frame(&mut self.space_doors, receiver, tick);
        self.owner.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
        self.owner.input[f::DT] = dt;
        self.owner.input[f::TICK] = tick;
        let mut count = 0;
        for row in receiver
            .active()
            .filter(|v| matches!(v[r::KIND] as u32, k::SOLDIER | k::DROIDEKA) && v[r::DEAD] == 0.)
        {
            if count == lim::FEET {
                break;
            }
            let at = f::STRIDE + count * 3;
            self.owner.input[at..at + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            let at = Props::bodies_at() + count * 4;
            self.owner.input[at..at + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            self.owner.input[at + 3] = 1.;
            count += 1;
        }
        self.owner.input[f::FEET] = count as f64;
        self.owner.input[f::BODIES] = count.min(lim::BODIES) as f64;
        for field in receiver.publications.iter() {
            if field.row[r::KIND] != k::SUMMARY as f64 { continue; }
            if field.row[r::SCHEMA] == 10. {
                if let Ok(s) = serde_json::from_slice::<[f64;4]>(&field.bytes[..field.length]) {
                    if let Some(trap) = self.traps.get_mut(s[0] as usize) {
                        trap.phase = s[1] as u8;
                        trap.started = s[2];
                        let row = &mut self.owner.trap_input[s[0] as usize * t::STRIDE..];
                        row[t::PHASE] = s[1]; row[t::STARTED] = s[2];
                    }
                }
            }
            if field.row[r::SCHEMA] != 9. {
                continue;
            }
            if let Ok(s) = serde_json::from_slice::<[f64; 8]>(&field.bytes[..field.length]) {
                let Some(i) = self.published.get(s[0] as usize).copied().flatten() else { continue };
                let a = &mut self.owner.prop_input[i * p::STRIDE..];
                a[p::WORLD] = 1.;
                a[p::SLOT] = s[1];
                a[p::STARTED] = s[2];
                a[p::START_TIME] = s[3];
                self.holds[i] = (s[4] > 0. && s[6] >= 0.).then_some(Holding { id: s[4] as u32, generation: s[5] as u32, grab: s[6] as usize, since: s[7] });
            }
        }
        for (index, hold) in self.holds.iter().enumerate() {
            let row = &mut self.owner.prop_input[index*p::STRIDE..];
            row[p::VICTIM] = 0.;
            self.held_clips[index] = None;
            let Some(hold) = hold else { continue };
            let Some((actor,model)) = resolve(hold.id,hold.generation) else { continue };
            let Some(name) = self.grab_clips[index].get(hold.grab) else { continue };
            let Some((_,clip,handle)) = self.rider_clips.get(&model).and_then(|c|c.iter().find(|(n,_,_)|n==name)) else { continue };
            let Some(rider) = self.riders.get_mut(actor).and_then(Option::as_mut) else { continue };
            row[p::VICTIM] = 1.; row[p::GRAB] = hold.grab as f64; row[p::SINCE] = hold.since;
            row[p::RIDER] = rider.handle as f64; row[p::CLIP] = *handle as f64;
            self.held_clips[index] = Some(*clip);
            let birth = (hold.id,hold.generation,hold.since.to_bits());
            if rider.birth != Some(birth) {
                if let Some((_,rig)) = units.rider_source(actor) { self.owner.refresh_unit_rider(rider.handle,rig); }
                rider.birth = Some(birth);
            }
        }
        self.owner.frame();
        for view in self.views.iter_mut().chain(self.traps.iter_mut().map(|t| &mut t.view)) {
            view.pose(&self.owner.bones);
        }
    }
    pub fn held(&self, id: u32, generation: u32) -> Option<([f64;16],f64,usize)> {
        let index = self.holds.iter().position(|h|h.is_some_and(|h| h.id == id && h.generation == generation))?;
        let clip = self.held_clips[index]?;
        let row = &self.owner.prop_output[index*o::STRIDE..];
        if row[o::HELD_PLACED] == 0. { return None; }
        Some((std::array::from_fn(|i|row[o::HELD_FRAME+i]),row[o::HELD_TIME],clip))
    }
    pub fn creature_holds(&self) -> impl Iterator<Item = (usize, u32, u32, usize, f64, Option<([f64; 16], f64, usize)>)> + '_ {
        self.holds.iter().enumerate().filter_map(|(index, hold)| {
            let h = hold.as_ref()?;
            Some((index, h.id, h.generation, h.grab, h.since, self.held(h.id, h.generation)))
        })
    }
    pub fn held_camera(&self, id: u32, generation: u32) -> Option<bool> {
        let index = self.holds.iter().position(|h| h.is_some_and(|h| h.id == id && h.generation == generation))?;
        Some(self.views[index].death_camera)
    }
    pub fn max_bones(&self) -> usize {
        self.views
            .iter()
            .chain(self.traps.iter().map(|t| &t.view))
            .map(|v| v.inverses.len())
            .chain(self.traps.iter().flat_map(|t| &t.pad_rows).map(|row| row[draw::REC_BONES] as usize))
            .chain(self.space_doors.iter().map(|d|d.skin.bone_count()))
            .max()
            .unwrap_or(1)
    }
    pub fn record_budget(&self) -> usize {
        self.space_doors.iter().map(|d|d.rows.len()).sum::<usize>() + self.views.iter().map(|v| v.rows.len()).sum::<usize>() + self.traps.iter().map(|t| t.view.rows.len() + if t.phase == 0 { t.pad_rows.len() } else { 0 }).sum::<usize>()
    }
    pub fn trap_states(&self) -> impl Iterator<Item=(usize,u8,f64)> + '_ {
        self.traps.iter().enumerate().map(|(i,t)|(i,t.phase,t.started))
    }
    pub fn unbuilt(&self, building: usize) -> bool {
        self.traps.iter().any(|t|t.building==building && t.phase==0)
    }
    pub fn append(
        &self,
        bridge: &mut Bridge,
        mut records: usize,
        mut bones: usize,
    ) -> (usize, usize) {
        for view in self.views.iter().chain(self.traps.iter().map(|t| &t.view)) {
            for mut row in view.drawn() {
                let count = view.inverses.len();
                if records >= draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(1);
                    continue;
                }
                if bones + count > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                    continue;
                }
                row[draw::REC_BONES] = count as f64;
                row[draw::REC_BONE_AT] = bones as f64;
                bridge.r.core.bones[bones * 16..(bones + count) * 16].copy_from_slice(&view.skin);
                let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
                bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
                records += 1;
                bones += count;
            }
        }
        for trap in self.traps.iter().filter(|t| t.phase == 0) {
            for recipe in &trap.pad_rows {
                let count = recipe[draw::REC_BONES] as usize;
                let source = recipe[draw::REC_BONE_AT] as usize;
                if records >= draw::MAX_RECORDS {
                    bridge.r.instances.overflow.note_record_drop(1);
                    continue;
                }
                if bones + count > draw::MAX_BONES {
                    bridge.r.instances.overflow.note_bone_drop(1);
                    continue;
                }
                let mut row = *recipe;
                row[draw::REC_BONE_AT] = bones as f64;
                bridge.r.core.bones[bones*16..(bones+count)*16].copy_from_slice(&trap.pad_bones[source*16..(source+count)*16]);
                let at = draw::IN_RECORDS + records*draw::REC_STRIDE;
                bridge.r.core.input[at..at+draw::REC_STRIDE].copy_from_slice(&row);
                records += 1; bones += count;
            }
        }
        for door in &self.space_doors { (records,bones) = door.append(bridge,records,bones); }
        (records, bones)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_swbf2_animatedprop_clips_and_triggers_in_order() {
        let pairs: Vec<(String, String)> = [
            ("AnimationName", "tat3_bldg_jabba"),
            ("Animation", "Idle"),
            ("Animation", "Grab"),
            ("AnimationTrigger", "grab hp_hotspot 3.0"),
            ("IdleDelay", "1.5"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let spec = parse_swbf2_prop_spec(&pairs, "fallback");
        assert_eq!(spec.bank, "tat3_bldg_jabba");
        assert_eq!(spec.clips, vec!["idle", "grab"]);
        assert_eq!(spec.triggers, vec![("grab".to_owned(), "hp_hotspot".to_owned(), 3.0, false)]);
        assert!((spec.idle_delay - 1.5).abs() < 1e-12);
    }

    /// A creature on a turned placement whose arm reaches out and back: one part hung on the root
    /// over the arm and its hand, and one of the arm alone.
    #[test]
    fn a_reaching_creature_is_culled_where_its_clip_carries_it() {
        use bfe_render::math::sphere_to_world;
        let model = bfe_content::json::parse(r#"{"bones":[
            {"name":"dummyroot","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"name":"arm","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
            {"name":"hand","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,2,0,1]}]}"#).unwrap();
        let mut rig = HullRig::try_new(&bfe_pose::rig::content::hull_records(&Value::Null, &model, &[], vec![], false)).unwrap();
        let inverses: Vec<_> = rig.bones.iter().chain([&rig.static_bone]).map(|id| {
            let mut m = rig.tree.node(*id).matrix_world;
            m.invert();
            m
        }).collect();
        let mut world = Matrix4::default();
        world.make_rotation_y(0.7).set_position(30., 4., -90.);
        let root = rig.tree.node_mut(rig.root);
        root.matrix_auto_update = false;
        root.matrix = world;
        // The arm slides 6 m out and turns over, and the hand follows with 2 m of its own.
        let (turned, rest) = ([1_f32, 0., 0., 0.], [0_f32, 0., 0., 1.]);
        let key = |q: [f32; 4], p: [f32; 3]| [q[0], q[1], q[2], q[3], p[0], p[1], p[2]];
        let data = [
            key(rest, [0., 1., 0.]), key(turned, [6., 1., 0.]), key(rest, [0., 1., 0.]),
            key(rest, [0., 2., 0.]), key(rest, [0., 4., 0.]), key(rest, [0., 2., 0.]),
        ].concat();
        let initial = vec![0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0., 1., 0., 0., 0., 0., 1., 0., 2., 0.];
        let mut owner = Props::new();
        let clip = owner.load_clip(3, 2., false, vec![1, 2], data);
        owner.add_prop(PropInput {
            scene: Default::default(), root: 0, initial: initial.clone(), bind: initial, door: false, door_clip: None,
            door_duration: 0., slots: vec![Some(clip)], open_slots: vec![false], triggers: vec![], opens: false,
            body: false, idle_delay: 0., grabs: false, grab_nodes: vec![], time: 0.,
        });
        let mut inverse = world;
        inverse.invert();
        let part = |joints: [u16; 3]| bfe_content_native::placed::Part {
            instance: 0, attachment: None, model: String::new(), source: 0, geometry_key: String::new(), colours: None,
            matrix: world.elements, positions: vec![0., 1., 0., 0.3, 2., 0., 0., 3.5, 0.3], normals: vec![], uv: vec![], index: vec![],
            joints: joints.iter().flat_map(|&j| [j, 0, 0, 0]).collect(), weights: [1., 0., 0., 0.].repeat(3),
            bones: vec![0.; 64], bind_inverse: inverse.elements, center: [0.1, 2.2, 0.1], radius: 1.8,
        };
        let parts = [part([1, 1, 2]), part([1, 1, 1])];
        let rows = parts.iter().map(|p| {
            let mut row = [0.; draw::REC_STRIDE];
            row[draw::REC_WORLD..][..16].copy_from_slice(&p.matrix);
            row[draw::REC_BIND_INVERSE..][..16].copy_from_slice(&p.bind_inverse);
            row[draw::REC_SPHERE..][..3].copy_from_slice(&p.center);
            row[draw::REC_SPHERE + 3] = p.radius;
            row
        }).collect();
        let mut view = View {
            skin: vec![0.; 64], rig, inverses, rows, culled: parts.iter().map(PosedBounds::new).collect(),
            bone: owner.bone_start(false, 0), death_camera: false,
        };
        owner.input[f::VERSION] = bfe_presentation::layout::VERSION as f64;
        owner.input[f::DT] = 1. / 60.;
        let mut reached = 0.0_f64;
        for tick in 0..240 {
            owner.input[f::TICK] = f64::from(tick);
            owner.frame();
            let (drawn, allocations) = bfe_test_alloc::measure_thread(|| {
                view.pose(&owner.bones);
                let mut rows = view.drawn();
                [rows.next().unwrap(), rows.next().unwrap()]
            });
            assert_eq!(allocations, 0);
            for (part, row) in parts.iter().zip(drawn) {
                let sphere = |at: [f64; 3], radius| sphere_to_world(&world.elements, &at, radius);
                let (center, radius) = sphere(std::array::from_fn(|k| row[draw::REC_SPHERE + k]), row[draw::REC_SPHERE + 3]);
                let (still, _) = sphere(part.center, part.radius);
                for (v, at) in part.positions.as_chunks::<3>().0.iter().enumerate() {
                    let skin = std::array::from_fn(|k| f64::from(view.skin[usize::from(part.joints[v * 4]) * 16 + k]));
                    let (p, _) = sphere_to_world(&skin, &at.map(f64::from), 0.);
                    let away = |c: &[f64; 3]| (0..3).map(|k| (p[k] - c[k]).powi(2)).sum::<f64>().sqrt();
                    reached = reached.max(away(&still) - part.radius);
                    assert!(away(&center) < radius + 1e-4, "tick {tick}: vertex {v} is {} from a sphere of {radius}", away(&center));
                }
                assert!(radius < 4., "tick {tick}: {radius}");
            }
        }
        assert!(reached > 3., "the arm leaves its resting bounds, by {reached}");
    }
}
