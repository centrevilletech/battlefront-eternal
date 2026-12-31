//! Unit.present and SoldierPresentation.update as a batched frame owner.
//! Inputs are snapshots and ordered scalar commands. Poses, interpolation
//! clocks, world matrices, inverse binds, and skin records stay in Rust.
use crate::layout::{
    unit_command as c, unit_command_kind as k, unit_frame as f, unit_header as h, unit_input as i,
    unit_node as n, unit_output as o, unit_weapon as w, VERSION,
};
use crate::unit_content::{Content, FirstPersonInput, Input};
use bfe_pose::display::{Action, Animator, DisplayRig, Gunning, SoldierState, NONE};
use bfe_pose::first_person::{FirstPerson, Rig as FirstRig, Tables as FirstTables, Weapon};
use bfe_pose::{js_max as max, js_min as min};
use serde::Deserialize;
use three::{Matrix4, NodeId, Quaternion, TransformNode, TransformTree, Vector3};

use crate::layout::unit_limits::{
    ACTORS as MAX_ACTORS, COMMANDS as MAX_COMMANDS, NODES as MAX_NODES, WEAPONS as MAX_WEAPONS,
};

/// A WEAPON command's column saying the action plays on the whole body (a clip borrowed
/// from the standing posture); the turn column is unused by that kind.
pub const WEAPON_WHOLE_BODY: usize = c::TURN;

#[derive(Deserialize)]
pub struct Attachment {
    pub parent: u32,
    pub pose: [f64; 10],
}

/// A drawn droideka's guns, turning toward the point its aim is on by the
/// world's aimer (the client gives each frame's point: `aim_walker`).
struct WalkerGuns {
    guns: bfe_pose::rig::droideka_guns::Guns,
    aims: [[f64; 2]; 2],
    aimer: bfe_pose::rig::droideka_guns::Aimer,
    target: Option<Vector3>,
    /// The barrel each gun fires next where the client knows it (the
    /// player's own droideka), else past the gun's barrels.
    barrels: [usize; 2],
}

impl WalkerGuns {
    /// Another life: the guns start on the clip's line, not where the last
    /// life left them, and turn toward the point the client gives this one
    /// (the first person arms take that turn from the next pose).
    fn restart(&mut self) {
        self.aims = [[0.0; 2]; 2];
        self.target = None;
        self.barrels = [usize::MAX; 2];
    }
}

/// Another life, or the same body alive again: nothing of the last
/// droideka's pose carries over (the simulation resets its hidden rig at a
/// spawn too).
fn restart_walker(walker: &mut bfe_pose::rig::droideka::DroidekaAnimator) {
    walker.mode = -1;
    walker.transition = 0.0;
    walker.went_up_rolled = false;
    walker.unfold_turn = 0.0;
}

/// The sphere a soldier is culled by: over his feet and how wide (metres). It holds every pose but one: a blast
/// turns him about his pelvis, as far as his body and clips reach (`Units::set_thrown_radius`).
pub const BODY_HEIGHT: f64 = 0.9;
pub const BODY_RADIUS: f64 = 2.2;

struct Actor {
    content: usize,
    rig: DisplayRig,
    animator: Animator,
    walker: Option<bfe_pose::rig::droideka::DroidekaAnimator>,
    guns: Option<WalkerGuns>,
    pelvis: Option<usize>,
    chest: Option<usize>,
    generation: f64,
    pose_clock: f64,
    /// Seconds until this actor's next LOD pose is due: the LOD cadence is a
    /// rate in time, so slow frames pose as often per second as fast ones.
    pose_wait: f64,
    step_offset: f64,
    last_step: f64,
    network: bool,
    fire_epoch: f64,
    fire_generation: f64,
    fire_tick: f64,
    fire_counter: f64,
    rider_lean: f64,
    // Idle animation clocks do not change a gun basis. Retain its pose key
    // independently of skin/bone dirtiness and preserve signed-zero bits.
    aim_key: [u64; 10],
    /// presentRiders keeps a hidden crewman's corpse hidden for this life.
    enclosed: bool,
    vanished: bool,
    mount_generation: f64,
    mount_id: f64,
    rider_seat: f64,
    /// Aboard on a seat whose clip he lacks: he stands on the deck.
    on_deck: bool,
    node_start: usize,
    skin_start: usize,
    inverses: Vec<Matrix4>,
    /// Whether the bones' local matrices must be composed at placement.
    compose: bool,
    /// The root place and parent matrix this actor was last placed with:
    /// a retained pose under the same place needs no new world matrices.
    placed_key: [f64; 26],
    placed: bool,
    /// Posed but not yet placed: its world matrices, skin and node records
    /// wait for `place_actors` or `refresh_actor`.
    stale: bool,
}
struct View {
    rig: FirstRig,
    animator: FirstPerson,
    tables: FirstTables,
    clips: Vec<bfe_pose::display::DisplayClip>,
    node_start: usize,
    /// A droideka's first person guns (its arms), turned as the player's
    /// own droideka's guns are turned (`own_gun_aims`).
    guns: Option<bfe_pose::rig::droideka_guns::Guns>,
}

/// Fixed exchange storage. Resource registration may allocate; frame() never
/// grows a collection, including when all actors change pose in one frame.
pub struct Units {
    /// The player's own droideka's gun turns as last posed, which its first
    /// person arms take.
    own_gun_aims: [[f64; 2]; 2],
    pub scene_pose:crate::scene_pose::Publisher,
    pub collision:crate::unit_collision::Collision,
    pub rider_sources:crate::rider_sources::Bindings,
    pub network:crate::network::Bindings,
    pub input: Vec<f64>,
    pub commands: Vec<f64>,
    pub output: Vec<f64>,
    pub nodes: Vec<f64>,
    pub changed: Vec<u32>,
    /// Actor ids for `place_actors`, written by the host.
    pub places: Vec<u32>,
    pub skin: Vec<f32>,
    pub header: [f64; h::STRIDE],
    pub weapon_input: Vec<f64>,
    contents: Vec<std::sync::Arc<Content>>,
    /// By content, the sphere of a thrown body.
    thrown: Vec<f64>,
    actors: Vec<Actor>,
    views: Vec<View>,
    weapons: [Weapon; MAX_WEAPONS],
    weapon_revisions: [f64; MAX_WEAPONS],
    node_count: usize,
    skin_count: usize,
}
impl Default for Units {
    fn default() -> Self {
        Self::new()
    }
}
const PREVIEW_NODES: usize = 1024;
impl Units {
    /// The most bones a preview holds: a rig has three nodes that are none.
    pub const PREVIEW_BONES: usize = PREVIEW_NODES - 3;

    pub fn new() -> Self {
        Self::with_capacity(MAX_ACTORS, MAX_NODES, MAX_COMMANDS, MAX_WEAPONS)
    }
    /// A menu owns a small instance of the same kernel; it does not reserve
    /// a battle's exchange buffers for its single class preview.
    pub fn preview() -> Self {
        Self::with_capacity(1, PREVIEW_NODES, 64, MAX_WEAPONS)
    }
    fn with_capacity(actors: usize, nodes: usize, commands: usize, weapons: usize) -> Self {
        Self {
            own_gun_aims: [[0.0; 2]; 2],
            scene_pose:crate::scene_pose::Publisher::new(nodes),
            network:Default::default(),
            rider_sources:Default::default(),
            collision:Default::default(),
            input: vec![0.0; f::STRIDE + actors * i::STRIDE],
            commands: vec![0.0; commands * c::STRIDE],
            output: vec![0.0; actors * o::STRIDE],
            nodes: vec![0.0; nodes * n::STRIDE],
            changed: vec![0; nodes],
            places: vec![0; actors],
            skin: vec![0.0; nodes * 16],
            header: [0.0; h::STRIDE],
            weapon_input: vec![0.0; weapons * w::STRIDE],
            contents: Vec::new(),
            thrown: Vec::new(),
            actors: Vec::with_capacity(actors),
            views: Vec::new(),
            weapons: [Weapon::default(); MAX_WEAPONS],
            weapon_revisions: [-1.0; MAX_WEAPONS],
            node_count: 0,
            skin_count: 0,
        }
    }
    pub fn load(&mut self, input: Input) -> usize {
        self.share(std::sync::Arc::new(input.load()))
    }
    /// The same loaded content in another owner (the spawn screen's preview
    /// shows the class the battle loaded), without a second copy.
    pub fn share(&mut self, content: std::sync::Arc<Content>) -> usize {
        let id = self.contents.len();
        self.contents.push(content);
        self.thrown.push(BODY_RADIUS);
        id
    }
    pub fn content(&self, id: usize) -> std::sync::Arc<Content> {
        self.contents[id].clone()
    }
    /// The sphere the bodies of `content` have while a blast throws them.
    pub fn set_thrown_radius(&mut self, content: usize, radius: f64) {
        self.thrown[content] = max(radius, BODY_RADIUS);
    }
    /// The radius of the sphere, `BODY_HEIGHT` over his feet, that holds this soldier as he is posed now. Every
    /// view, shadow and reflection culls him by it.
    pub fn body_radius(&self, actor: usize) -> f64 {
        let a = &self.actors[actor];
        body_radius(a, self.output[actor * o::STRIDE + o::AIR], self.thrown[a.content])
    }
    pub fn actor(&mut self, content: usize, inverses: &[[f64; 16]]) -> usize {
        assert!(
            self.actors.len() < self.output.len() / o::STRIDE,
            "unit capacity"
        );
        let data = &self.contents[content];
        let rig = DisplayRig::new(&data.skeleton);
        let animator = Animator::new(&rig, data.clips.len());
        let id = self.actors.len();
        let node_start = self.node_count;
        self.node_count += rig.tree.nodes.len();
        self.skin_count += rig.bones.len();
        assert!(
            self.node_count <= self.nodes.len() / n::STRIDE
                && self.skin_count <= self.skin.len() / 16,
            "unit node capacity"
        );
        assert_eq!(inverses.len(), rig.bones.len(), "bone inverse count");
        let pelvis = data.skeleton.by_name("bone_pelvis");
        let chest = data.skeleton.by_name("bone_ribcage");
        let guns = data.walker.as_ref().filter(|w| !w.blasters.is_empty()).and_then(|w| {
            let bind: Vec<_> = data.skeleton.bind.iter().map(|b| b.quaternion).collect();
            let mounts = bfe_pose::rig::droideka_guns::mounts(&w.blasters, &data.skeleton.parents, &bind);
            let [yaw_rate, pitch_rate, yaw_low, yaw_high, pitch_low, pitch_high] = w.aimer;
            (mounts.len() == w.blasters.len()).then(|| {
                let mut guns = bfe_pose::rig::droideka_guns::Guns::new(mounts);
                if w.tips.len() == w.blasters.len() {
                    guns.tips = w.tips.iter().map(|tips| tips.iter().map(|t| Vector3::new(t[0], t[1], t[2])).collect()).collect();
                }
                WalkerGuns {
                    guns,
                    aims: [[0.0; 2]; 2],
                    aimer: bfe_pose::rig::droideka_guns::Aimer {
                        yaw_rate, pitch_rate, yaw: [yaw_low, yaw_high], pitch: [pitch_low, pitch_high],
                    },
                    target: None,
                    barrels: [usize::MAX; 2],
                }
            })
        });
        let walker = data.walker.as_ref().map(|w| {
            let mut rig = bfe_pose::rig::droideka::DroidekaRig::new(
                &data.skeleton,
                &[],
                Vector3::new(w.roll_center[0], w.roll_center[1], w.roll_center[2]),
            );
            rig.animator.pivot = Vector3::new(w.pivot[0], w.pivot[1], w.pivot[2]);
            rig.animator
        });
        let inverses: Vec<_> = inverses
            .iter()
            .map(|a| {
                let mut m = Matrix4::default();
                m.from_array(a, 0);
                m
            })
            .collect();
        self.rider_sources.reserve(self.actors.len()+1);
        self.collision.actor(&data.skeleton);
        self.actors.push(Actor {
            content,
            rig,
            animator,
            walker,
            guns,
            pelvis,
            chest,
            generation: -1.0,
            pose_clock: 0.0,
            pose_wait: (self.actors.len() % 6) as f64 / 60.0,
            step_offset: 0.0,
            last_step: 0.0,
            network: false,
            fire_epoch: -1.0,
            fire_generation: -1.0,
            fire_tick: -1.0,
            fire_counter: 0.0,
            rider_lean: 0.0,
            aim_key: [u64::MAX; 10],
            enclosed: false,
            vanished: false,
            mount_generation: -1.0,
            mount_id: -1.0,
            rider_seat: -1.0,
            on_deck: false,
            node_start,
            skin_start: self.skin_count - inverses.len(),
            inverses,
            compose: true,
            placed_key: [0.; 26],
            placed: false,
            stale: false,
        });
        let actor=&self.actors[id];
        for (skin,&node) in actor.rig.bones.iter().enumerate(){self.scene_pose.bone(actor.node_start+node as usize,actor.skin_start+skin);}
        id
    }
    // The phase has completed its original lazy placement before packing.
    pub fn publish_scene_pose(&mut self){self.scene_pose.publish(&self.nodes,&self.changed,self.header[h::CHANGED] as usize,&self.skin,&self.output);}
    /// Native resource pools can lend a skeleton to another identity whose
    /// generation happens to equal the previous body's. Force the ordinary
    /// life-boundary path without constructing another rig or animator.
    pub fn reset_binding(&mut self, id: usize) {
        if let Some(actor) = self.actors.get_mut(id) {
            actor.generation = -1.0;
            actor.placed = false;
            actor.stale = true;
        }
        if let Some(out) = self.output.get_mut(id * o::STRIDE..(id + 1) * o::STRIDE) {
            out[o::GENERATION] = -1.0;
            out[o::STALE] = 1.0;
        }
    }
    /// Held sampling snapshots the native local pose at first seizure.
    /// Immutable bind lengths remain the class's; unkeyed joints keep the
    /// current pose, as riderPoints read them without another JS bone copy.
    pub fn rider_source(&self, actor:usize)->Option<(&bfe_pose::rig::skeleton::Skeleton,&DisplayRig)> {
        let actor=self.actors.get(actor)?;
        Some((&self.contents.get(actor.content)?.skeleton,&actor.rig))
    }
    pub fn rider_clip(&self, actor: usize, clip: usize) -> Option<&bfe_pose::Clip> {
        let actor = self.actors.get(actor)?;
        Some(&self.contents.get(actor.content)?.clips.get(clip)?.sample)
    }
    /// Attachments are load-time rigid nodes: guns, muzzle markers, shadow
    /// proxies, and their children. Only the newest actor can grow its range.
    pub fn attach(&mut self, actor: usize, attachments: &[Attachment]) {
        assert_eq!(
            actor + 1,
            self.actors.len(),
            "register complete actor before next actor"
        );
        let a = &mut self.actors[actor];
        assert_eq!(
            a.node_start + a.rig.tree.nodes.len(),
            self.node_count,
            "actor node range"
        );
        for d in attachments {
            let node = a.rig.tree.add_node(attachment_node(d.pose));
            a.rig.tree.add_child(d.parent, node);
            self.node_count += 1;
        }
        assert!(
            self.node_count <= self.nodes.len() / n::STRIDE,
            "unit node capacity"
        );
    }
    pub fn view(&mut self, input: FirstPersonInput) -> usize {
        let gun_bones = input.guns.clone();
        let (rig, tables, clips) = input.load();
        // Its arms' frames rest on the model's own at bind (Z ahead, Y up).
        let guns = (!gun_bones.is_empty()).then(|| {
            let parents: Vec<i32> = rig.bones.iter()
                .map(|&b| rig.tree.node(b).parent.and_then(|p| rig.bones.iter().position(|&x| x == p)).map_or(-1, |p| p as i32))
                .collect();
            let bind: Vec<_> = rig.bones.iter().map(|&b| rig.tree.node(b).quaternion).collect();
            bfe_pose::rig::droideka_guns::Guns::new(bfe_pose::rig::droideka_guns::body_mounts(&gun_bones, &parents, &bind))
        });
        let animator = FirstPerson::new(&rig);
        let node_start = self.node_count;
        self.node_count += rig.tree.nodes.len();
        assert!(
            self.node_count <= self.nodes.len() / n::STRIDE,
            "view node capacity"
        );
        let id = self.views.len();
        self.views.push(View {
            rig,
            tables,
            clips,
            animator,
            node_start,
            guns,
        });
        id
    }
    pub fn view_attach(&mut self, view: usize, attachments: &[Attachment]) {
        let a = &mut self.views[view];
        assert_eq!(
            a.node_start + a.rig.tree.nodes.len(),
            self.node_count,
            "view node range"
        );
        for d in attachments {
            let id = a.rig.tree.add_node(attachment_node(d.pose));
            a.rig.tree.add_child(d.parent, id);
            self.node_count += 1;
        }
        assert!(
            self.node_count <= self.nodes.len() / n::STRIDE,
            "view node capacity"
        );
    }
    /// Inspect the retained animator without sampling or advancing the rig.
    pub fn actor_animation(&self, id: usize) -> Option<&Animator> {
        self.actors.get(id).map(|actor| &actor.animator)
    }

    /// The point a drawn droideka's guns turn toward from its next pose
    /// (None: back to the clip's line), and the barrel each gun fires next
    /// where that is known (`usize::MAX` where not): that barrel's line is
    /// the one brought onto the point.
    pub fn aim_walker(&mut self, id: usize, target: Option<[f64; 3]>, barrels: [usize; 2]) {
        if let Some(g) = self.actors.get_mut(id).and_then(|a| a.guns.as_mut()) {
            g.target = target.map(|t| Vector3::new(t[0], t[1], t[2]));
            g.barrels = barrels;
        }
    }

    pub fn actor_node_start(&self, id: usize) -> usize {
        self.actors[id].node_start
    }
    pub fn actor_skin_start(&self, id: usize) -> usize {
        self.actors[id].skin_start
    }
    pub fn view_node_start(&self, id: usize) -> usize {
        self.views[id].node_start
    }

    /// Unit.updateSpheres observes only the requested, stale actor prefix.
    /// Drawn frames never consume or advance a collision cache stamp.
    pub fn collision_frame(&mut self,count:usize){
        for n in 0..count.min(self.collision.actors.len()) {
            let id=self.collision.actors[n] as usize;
            let Some(actor)=self.actors.get(id)else{continue};
            self.collision.observe(id,&self.contents[actor.content],&actor.rig,&self.rider_sources);
        }
    }

    /// PlayerCombat.drawnGunOrigin is used only by active arc effects.
    /// One requested batch prepares remote bases without advancing any pose.
    pub fn aim_frame(&mut self,count:usize) {
        for n in 0..count.min(self.places.len()) {
            let row=self.places[n] as usize;
            if row>=self.actor_rows() {continue;}
            let input=&self.input[f::STRIDE+row*i::STRIDE..][..i::STRIDE];
            if input[i::PRESENT]==0.0||input[i::REMOVED]!=0.0 {continue;}
            let id=input[i::ACTOR] as usize;
            let Some(actor)=self.actors.get_mut(id) else {continue};
            let out=&mut self.output[id*o::STRIDE..][..o::STRIDE];
            if out[o::GONE]!=-1.0 {combat_aim(actor,input,out);}
        }
    }

    /// One presented frame, in original command order. Invalid counts fail
    /// explicitly and retain the previous outputs rather than running JS.
    pub fn frame(&mut self) {
        self.pose_frame();
        self.attachment_frame();
    }

    /// Unit poses and their persistent clocks. The web host consumes this
    /// batch before its camera phase; a native replay already has both sets
    /// of inputs and calls frame() to execute the same two phases together.
    pub fn pose_frame(&mut self) {
        self.pose_frame_with_visibility(None);
    }

    /// Extra visibility affects only the off-screen pose cadence. The base
    /// camera still owns distance LOD, near shadows and all gameplay inputs.
    pub fn pose_frame_with_visibility(&mut self, extra: Option<&Sees>) {
        self.rider_sources.fill(&mut self.input);
        self.network.units(&mut self.input);
        self.header.fill(0.0);
        self.header[h::VERSION] = VERSION as f64;
        // A mismatched host is a build error. Counts beyond the stores are
        // clamped: a frame never fails because a queue filled.
        if self.input[f::VERSION] != VERSION as f64 {
            self.header[h::STATUS] = 1.0;
            return;
        }
        let actors = self.actor_rows();
        let commands = (self.input[f::COMMANDS] as usize).min(self.commands.len() / c::STRIDE);
        for (at, weapon) in self.weapons.iter_mut().enumerate() {
            let p = at * w::STRIDE;
            if p >= self.weapon_input.len() {
                break;
            }
            let revision = self.weapon_input[p + w::REVISION];
            if self.weapon_revisions[at] == revision {
                continue;
            }
            self.weapon_revisions[at] = revision;
            weapon.set = self.weapon_input[p + w::SET] as usize;
            weapon.reloading = self.weapon_input[p + w::RELOADING] != 0.0;
            weapon.hand_empty = self.weapon_input[p + w::HAND_EMPTY] != 0.0;
            weapon.model = index(self.weapon_input[p + w::MODEL]);
        }
        let view_id = index(self.input[f::FIRST_PERSON]);
        // A droideka's first person arms carry its guns' turn on the pose
        // drawn last. It comes off before this frame's animation, which may
        // crossfade from that pose (another clip, a throw, a landing), and
        // goes on again after it, so it does not count twice.
        if let Some(v) = self.views.get_mut(view_id) {
            if let Some(guns) = &v.guns {
                guns.unturn(&mut v.rig.tree, &v.rig.bones);
            }
        }
        for at in 0..commands {
            let cmd = &self.commands[at * c::STRIDE..][..c::STRIDE];
            let kind = cmd[c::KIND] as u32;
            if kind == k::FIRST_PERSON_PLAY || kind == k::FIRST_PERSON_CUE {
                if let Some(v) = self.views.get_mut(view_id) {
                    if kind == k::FIRST_PERSON_PLAY {
                        v.animator.play(
                            cmd[c::ACTION] as u32,
                            index(cmd[c::WEAPON]),
                            &v.rig,
                            &v.tables,
                            &v.clips,
                            &self.weapons,
                        );
                    } else {
                        v.animator
                            .cue(cmd[c::SECONDS], &v.rig, &v.tables, &self.weapons);
                    }
                }
                continue;
            }
            // A command for an actor this kernel never registered is dropped.
            let Some(a) = self.actors.get_mut(cmd[c::ACTOR] as usize) else {
                continue;
            };
            match kind {
                k::RESET => a.animator.reset(cmd[c::YAW]),
                k::DIE => a.animator.die(index(cmd[c::CLIP])),
                k::BANK => a.animator.set_bank(cmd[c::BANK] as usize),
                k::FIRE => a.animator.fire(),
                k::HOLD_ALERT => a.animator.hold_alert(),
                k::WEAPON => a.animator.weapon_action(
                    cmd[c::ACTION] as u32,
                    index(cmd[c::CLIP]),
                    cmd[c::SHOOTING] != 0.0,
                    cmd[WEAPON_WHOLE_BODY] != 0.0,
                ),
                k::END_WEAPON => a.animator.end_weapon_action(if cmd[c::ACTION] < 0.0 {
                    None
                } else {
                    Some(cmd[c::ACTION] as u32)
                }),
                k::GUNNER => a.animator.gunner(if cmd[c::CLIP] < 0.0 {
                    None
                } else {
                    Some(Gunning {
                        clip: cmd[c::CLIP] as usize,
                        pitch: cmd[c::PITCH],
                        turn: cmd[c::TURN],
                        time: if cmd[c::HAS_TIME] != 0.0 {
                            Some(cmd[c::TIME])
                        } else {
                            None
                        },
                        seat: if cmd[c::HAS_SEAT] != 0.0 {
                            Some(quaternion(cmd, c::SEAT_QUATERNION))
                        } else {
                            None
                        },
                    })
                }),
                k::FIDGET => a.animator.start(Action::Fidget, index(cmd[c::CLIP])),
                k::END_FIDGET => {
                    if a.animator.action == Action::Fidget {
                        a.animator.action = Action::Loco;
                    }
                }
                k::PRESENTATION_RESET => {
                    // The same body alive again keeps its generation.
                    if let Some(g) = &mut a.guns {
                        g.restart();
                    }
                    if let Some(walker) = &mut a.walker {
                        restart_walker(walker);
                    }
                    a.step_offset = 0.0;
                    a.last_step = cmd[c::TIME];
                    a.network = false;
                    a.fire_epoch = -1.0;
                    a.fire_generation = -1.0;
                    a.fire_tick = -1.0;
                }
                _ => {}
            }
        }
        let dt = self.input[f::DT];
        let mut own_state = SoldierState::default();
        let mut changed = 0;
        for row in 0..actors {
            let start = f::STRIDE + row * i::STRIDE;
            let input = &self.input[start..start + i::STRIDE];
            let id = input[i::ACTOR] as usize;
            let Some(a) = self.actors.get_mut(id) else {
                continue;
            };
            if input[i::PRESENT] == 0.0 || input[i::REMOVED] != 0.0 {
                continue;
            }
            let out = &mut self.output[id * o::STRIDE..][..o::STRIDE];
            let previous: [f64; o::STRIDE] = (&*out).try_into().unwrap();
            out[o::LEASE_BIRTH] = 0.0;
            out[o::CHANGED] = 0.0;
            a.rig.set_parent(if input[i::HAS_POSE_PARENT] != 0.0 {
                Some(matrix(input, i::POSE_PARENT))
            } else {
                None
            });
            let content = &self.contents[a.content];
            if a.generation != input[i::GENERATION] {
                a.generation = input[i::GENERATION];
                a.placed = false;
                a.pose_clock = 0.0;
                if let Some(g) = &mut a.guns {
                    g.restart();
                }
                a.rider_lean = 0.0;
                a.enclosed = false;
                a.vanished = false;
                a.mount_generation = -1.0;
                a.mount_id = -1.0;
                a.rider_seat = -1.0;
                a.on_deck = false;
                a.step_offset = 0.0;
                a.last_step = input[i::PREVIOUS_STEP];
                a.network = false;
                a.fire_tick = -1.0;
                if let Some(walker) = &mut a.walker {
                    restart_walker(walker);
                }
            }
            // presentRiders: death may release a lease before this frame.
            // Its last enclosed mount still decides whether the corpse shows.
            if a.enclosed && input[i::MOUNT_ALIVE] == 0.0
                && a.mount_generation == input[i::MOUNT_GENERATION] && a.mount_id == input[i::MOUNT_ID] {
                a.vanished = true;
            }
            let seated = input[i::MOUNT_PRESENT] != 0.0;
            let was_seated = a.rider_seat >= 0.0;
            if seated && (a.rider_seat != input[i::RIDER_SEAT]
                || a.mount_generation != input[i::MOUNT_GENERATION] || a.mount_id != input[i::MOUNT_ID]) {
                a.rider_lean = 0.0;
            }
            a.enclosed = seated && input[i::RIDER_KIND] == 1.0 && input[i::MOUNT_ENCLOSED] != 0.0;
            a.mount_generation = input[i::MOUNT_GENERATION];
            a.mount_id = input[i::MOUNT_ID];
            a.rider_seat = if seated { input[i::RIDER_SEAT] } else { -1.0 };
            out[o::SEAT_VISIBLE] = if a.vanished || seated && input[i::MOUNT_ENCLOSED] != 0.0 { 0.0 }
                else if seated && input[i::DEAD] == 0.0 { 1.0 } else { -1.0 };
            out[o::GONE] = 0.0;
            out[o::GONE_BIRTH] = 0.0;
            if input[i::GONE] != 0.0 && input[i::GONE_GENERATION] != input[i::GENERATION] {
                out[o::GONE] = -2.0;
            } else {
                let birth = a.walker.is_some()
                    && input[i::DEAD] != 0.0
                    && input[i::WALKER_MODE] == 4.0
                    && input[i::GONE] == 0.0;
                if input[i::GONE] != 0.0 || birth {
                    let time = if birth { 0.0 } else { input[i::GONE_TIME] } + max(dt, 0.0);
                    out[o::GONE_TIME] = time;
                    out[o::GONE_BIRTH] = if birth { 1.0 } else { 0.0 };
                    out[o::GONE] = if a.walker.is_none() || time >= 0.5 {
                        -1.0
                    } else {
                        max(time / 0.5, 1e-3)
                    };
                    if out[o::GONE] == -1.0 {
                        mark_changed(&previous, out);
                        continue;
                    }
                }
            }
            if input[i::OWN] != 0.0 {
                write_vector(out, o::POSITION, vector(input, i::POSITION));
                write_vector(out, o::VELOCITY, vector(input, i::VELOCITY));
                out[o::YAW] = input[i::YAW];
                out[o::PITCH] = input[i::PITCH];
                out[o::POSTURE] = input[i::POSTURE];
                out[o::AIR] = input[i::AIR];
                out[o::DIVE] = input[i::DIVE];
                out[o::DEAD] = input[i::DEAD];
                out[o::NETWORK_FIRED] = 0.0;
                out[o::DEATH_PENDING] = input[i::DEATH_PENDING];
            } else {
                interpolate(a, input, dt, out);
            }
            // poseRider's birth snapshot predates this frame's hull animation.
            // It also resets interpolation history without resetting body clips.
            let live_turret=input[i::OWN]!=0.0 || input[i::RIDER_LIVE]!=0.0;
            let turret_birth=input[i::RIDER_KIND]==2.0 && !live_turret;
            let hull_birth=input[i::RIDER_KIND]==1.0 && input[i::RIDER_RESET]!=0.0 && input[i::LEASE_FACTS]!=0.0;
            let lease_birth=hull_birth||turret_birth;
            if lease_birth {
                out[o::LEASE_BIRTH]=1.0;
                let mut p=if turret_birth {let m=matrix(input,i::RIDER_MATRIX);Vector3::new(m.elements[12],m.elements[13],m.elements[14])} else {vector(input,i::LEASE_POSITION)};
                if hull_birth {p.y+=input[i::LEASE_HEIGHT]*0.5;}
                write_vector(out,o::POSITION,p);write_vector(out,o::VELOCITY,if turret_birth {Vector3::default()} else {vector(input,i::LEASE_VELOCITY)});
                out[o::YAW]=if turret_birth {let m=matrix(input,i::RIDER_MATRIX);v8math::atan2(m.elements[8],m.elements[10])} else {input[i::RIDER_YAW]};
                out[o::PITCH]=input[i::RIDER_PITCH];
                a.step_offset=0.0;a.last_step=input[i::PREVIOUS_STEP];a.network=false;
                a.fire_epoch = -1.0;a.fire_generation = -1.0;a.fire_tick = -1.0;
            }
            let mut walker = [
                input[i::WALKER_ROLL],
                input[i::WALKER_LEAN],
                input[i::WALKER_LEGS],
                input[i::WALKER_TIME],
            ];
            if a.walker.is_some() && input[i::NETWORK] == 0.0 && input[i::OWN] == 0.0 {
                let alpha = max(0.0, min(1.0, input[i::ALPHA]));
                for key in 0..4 {
                    let previous = input[i::PREVIOUS_WALKER_POSE + key];
                    let current = walker[key];
                    let same = input[i::PREVIOUS_WALKER_MODE] == input[i::WALKER_MODE]
                        && previous.is_finite()
                        && current.is_finite();
                    let restart = key == 3
                        && if input[i::WALKER_REVERSE] != 0.0 {
                            current > previous
                        } else {
                            current < previous
                        };
                    if same && !restart {
                        walker[key] = (1.0 - alpha) * previous + alpha * current;
                    }
                }
            }
            out[o::WALKER_POSE..o::WALKER_POSE + 4].copy_from_slice(&walker);
            let mut state = SoldierState {
                yaw: out[o::YAW] + if lease_birth {0.0} else {input[i::YAW_OFFSET]},
                pitch: out[o::PITCH] + if lease_birth {0.0} else {input[i::PITCH_OFFSET]},
                velocity: vector(out, o::VELOCITY),
                posture: out[o::POSTURE] as usize,
                air: out[o::AIR] as u32,
                dive: out[o::DIVE],
                dive_time: input[i::DIVE_TIME],
            };
            out[o::YAW] = state.yaw;
            out[o::PITCH] = state.pitch;
            // presentRider, riderSample and TurretSeats.placeReplica select
            // the pose from lease records before the single animation batch.
            if input[i::RIDER_KIND] == 2.0 || input[i::RIDER_KIND] == 1.0 && input[i::RIDER_RESET] != 0.0 {
                rider_sample(a, input, &mut state, out, content.clips.len());
            }
            let held = input[i::HELD] != 0.0;
            // Out of a seat (placeOnFoot, unseatBody) or a
            // creature's hold (Unit.letGo) the body takes its own clips
            // again; a live soldier leaving a seat starts standing, facing
            // his aim. Nothing else clears a seat's pose, and a pooled body
            // keeps its animator from one life to the next.
            if !seated && !held && a.animator.gunning.is_some() {
                a.animator.gunner(None);
                if was_seated && out[o::DEAD] == 0.0 {
                    a.animator.reset(state.yaw);
                }
            }
            if held {
                let m = matrix(input, i::HELD_MATRIX);
                a.rig
                    .tree
                    .node_mut(a.rig.root)
                    .position
                    .set_from_matrix_position(&m);
                let p = a.rig.tree.node(a.rig.root).position;
                write_vector(out, o::POSITION, p);
                a.animator.gunner(if input[i::HELD_CLIP] < 0.0 {
                    None
                } else {
                    Some(Gunning {
                        clip: input[i::HELD_CLIP] as usize,
                        pitch: 0.0,
                        turn: 0.0,
                        time: Some(input[i::HELD_TIME]),
                        seat: None,
                    })
                });
            }
            // A seat that shows its rider but whose pilot animation the banks
            // lack (the gunship passenger's `standing`) leaves him his own
            // clips. He stands still on the deck: the velocity he carries is
            // the hull's, and its turns are not his to follow on foot.
            let on_deck = seated && !held
                && input[i::RIDER_KIND] == 1.0
                && input[i::RIDER] != 0.0
                && out[o::DEAD] == 0.0
                && a.walker.is_none()
                && a.animator.gunning.is_none();
            // Boarding drops the gait he came at; leaving, he faces his aim.
            if on_deck != a.on_deck && out[o::DEAD] == 0.0 {
                a.animator.reset(state.yaw);
            }
            a.on_deck = on_deck;
            let stance = if on_deck {
                // The seat's frame turns the root (place_rider). The animator
                // keeps that heading, so his body falls the way he stood.
                let deck = v8math::atan2(input[i::RIDER_MATRIX + 8], input[i::RIDER_MATRIX + 10]);
                a.animator.facing = deck;
                a.animator.legs = 0.0;
                SoldierState { yaw: deck, ..SoldierState::default() }
            } else {
                state
            };
            if input[i::OWN] == 0.0
                && out[o::NETWORK_FIRED] != 0.0
                && out[o::DEAD] == 0.0
                && input[i::SEAT] == 0.0
            {
                a.animator.hold_alert();
            }
            if input[i::OWN] == 0.0 && out[o::DEATH_PENDING] != 0.0 && out[o::DEAD] != 0.0 {
                out[o::DEATH_PENDING] = 0.0;
                a.animator.die(index(input[i::DEATH_CLIP]));
            }
            let mut position = vector(out, o::POSITION);
            if !lease_birth { position.add(&vector(input, i::CORRECTION)); }
            a.rig.tree.node_mut(a.rig.root).position = position;
            // Distant animation uses accumulated visual dt. Interpolation and
            // birth/death edge recovery still run on every presented frame.
            a.pose_clock += dt;
            let every =
                if input[i::OWN] != 0.0 || a.walker.is_some() || self.input[f::HAS_VIEW] == 0.0 {
                    1
                } else {
                    let radius = body_radius(a, out[o::AIR], self.thrown[a.content]);
                    lod(&self.input, input, position, radius, extra)
                };
            let d2 = vector(input, i::AUTHORITATIVE_POSITION)
                .distance_to_squared(&vector(&self.input, f::CAMERA_POSITION));
            out[o::SHADOW_NEAR] =
                if out[o::GONE] <= 0.0 && (self.input[f::HAS_VIEW] == 0.0 || d2 < 70.0 * 70.0) {
                    1.0
                } else {
                    0.0
                };
            // The LOD cadence is a rate in time (every 1/30 or 1/10 of a
            // second), not a frame count: at slow frame rates a distant
            // soldier still poses as often per second, and at fast ones no
            // oftener. Actors keep their own phase within the period.
            a.pose_wait -= dt;
            let posed = every == 1 || a.pose_wait <= 0.0;
            if posed && every > 1 {
                a.pose_wait = (a.pose_wait + every as f64 / 60.0).max(0.0);
            }
            if posed {
                // The animator turns the root from the host's rotation (a
                // seat or a hold may have left a tilt on it). A frame that
                // skips the animation keeps the heading last drawn: taking
                // the host's rotation there too would show a distant body
                // facing the host's way on every frame between two poses.
                // Recopying an unchanged quaternion would spuriously synchronize
                // its Euler (including signed zero), unlike the original frame.
                let q = quaternion(input, i::ROOT_QUATERNION);
                let root = a.rig.tree.node_mut(a.rig.root);
                if root.quaternion.x != q.x
                    || root.quaternion.y != q.y
                    || root.quaternion.z != q.z
                    || root.quaternion.w != q.w
                {
                    root.copy_quaternion(&q);
                }
                if let (Some(anim), Some(w)) = (&mut a.walker, &content.walker) {
                    let clips = bfe_pose::rig::droideka::DroidekaClips {
                        by_mode: w.by_mode.map(|id| id.map(|i| &content.clips[i].sample)),
                    };
                    let d = bfe_pose::rig::droideka::DroidekaState {
                        mode: input[i::WALKER_MODE] as i32,
                        time: walker[3],
                        dead: input[i::DEAD] != 0.0,
                        legs: walker[2],
                        aim_pitch: state.pitch,
                        aim_yaw: state.yaw,
                        roll: walker[0],
                        lean: walker[1],
                        speed: input[i::WALKER_SPEED],
                        position,
                    };
                    // The guns' turn comes off before the pose and goes on
                    // again after it, so the fold's blend from the pose drawn
                    // last does not carry it twice.
                    if let Some(g) = &a.guns {
                        g.guns.unturn(&mut a.rig.tree, &a.rig.bones);
                    }
                    bfe_pose::rig::droideka::update_display(
                        anim,
                        &mut a.rig.tree,
                        &a.rig.bones,
                        a.rig.root,
                        a.pose_clock,
                        &d,
                        &clips,
                    );
                    // Its guns turn toward the point its aim is on, back to
                    // the clip's line while it folds, rolls, unfolds or dies.
                    if let Some(g) = &mut a.guns {
                        g.guns.pose(&mut a.rig.tree, &a.rig.bones, &g.aims);
                        let target = g.target.filter(|_| d.mode < bfe_pose::rig::droideka::FOLD && !d.dead);
                        g.guns.aim(&mut a.rig.tree, &a.rig.bones, &mut g.aims, &g.barrels, target.as_ref(), a.pose_clock, &g.aimer);
                        if input[i::OWN] != 0.0 {
                            self.own_gun_aims = g.aims;
                        }
                    }
                } else {
                    a.animator.update(
                        a.pose_clock,
                        &stance,
                        &mut a.rig,
                        &content.tables,
                        &content.clips,
                    );
                }
                a.pose_clock = 0.0;
            }
            if held {
                let m = matrix(input, i::HELD_MATRIX);
                let mut p = Vector3::default();
                let mut q = Quaternion::default();
                let mut scale = Vector3::default();
                m.decompose(&mut p, &mut q, &mut scale);
                let root = a.rig.tree.node_mut(a.rig.root);
                root.position = p;
                root.copy_quaternion(&q);
            }
            if input[i::RIDER] != 0.0 {
                place_rider(a, input, dt);
            }
            // A new pose, or a root placed from a held/rider matrix, needs
            // its bones composed again. Unit.present's LOD skip otherwise
            // retains every bone's local pose and its local matrices.
            if posed || held || input[i::RIDER] != 0.0 {
                a.compose = true;
            }
            out[o::POSE_CLOCK] = a.pose_clock;
            out[o::RIDER_LEAN] = a.rider_lean;
            out[o::GENERATION] = a.generation;
            out[o::NODE_START] = a.node_start as f64;
            out[o::NODE_COUNT] = a.rig.tree.nodes.len() as f64;
            out[o::SKIN_START] = a.skin_start as f64;
            out[o::SKIN_COUNT] = a.rig.bones.len() as f64;
            out[o::ACTION] = a.animator.action as u32 as f64;
            let anim = &a.animator;
            out[o::ANIMATOR..o::ANIMATOR + 9].copy_from_slice(&[
                anim.time,
                anim.facing,
                anim.legs,
                anim.action_time,
                anim.gait as f64,
                anim.posture as f64,
                anim.alert,
                anim.aim_yaw,
                anim.aim_pitch,
            ]);
            // Graphics.updateVisible places a soldier's bones only when it is
            // drawn: it skips hidden roots (pooled soldiers, hidden gunners)
            // and, through cullOffView, soldiers out of the camera's view. A
            // remote actor is therefore placed after the camera, by
            // place_actors for the drawn ones or by refresh_actor when a
            // matrix is asked of it. The own body feeds the camera: placed now.
            if input[i::OWN] != 0.0 {
                changed = place(
                    a,
                    id,
                    out,
                    &mut self.skin,
                    &mut self.nodes,
                    &mut self.changed,
                    changed,
                );
            } else {
                a.stale = true;
                out[o::STALE] = 1.0;
                out[o::SKIN_CHANGED] = 0.0;
                publish_root(&mut a.rig.tree, a.rig.root, a.node_start, &mut self.nodes);
            }
            // Only the viewpoint's HUD/eye consumes a basis every frame.
            // Remote gun origins are prepared together when effects ask.
            if input[i::OWN]!=0.0 {combat_aim(a,input,out);}
            mark_changed(&previous, out);
            if input[i::OWN] != 0.0 {
                state.yaw = out[o::YAW];
                state.pitch = out[o::PITCH];
                own_state = state;
            }
        }
        if let Some(v) = self.views.get_mut(view_id) {
            v.animator.update(
                dt,
                self.input[f::FIRST_PERSON_ACTIVE] != 0.0,
                self.input[f::FIRST_PERSON_ZOOMED] != 0.0,
                &own_state,
                index(self.input[f::FIRST_PERSON_SHOWN]),
                &mut v.rig,
                &v.tables,
                &v.clips,
                &self.weapons,
            );
            // A droideka's first person arms turn as its world guns turn:
            // the model is drawn below the view, not where those guns are,
            // so it takes their turn rather than aiming at the point itself.
            if let Some(guns) = &mut v.guns {
                let aims = if self.input[f::FIRST_PERSON_ACTIVE] != 0.0 { self.own_gun_aims } else { [[0.0; 2]; 2] };
                guns.pose(&mut v.rig.tree, &v.rig.bones, &aims);
            }
            let a = &v.animator;
            self.header[h::FIRST_PERSON_HOLDING] = number(a.holding);
            self.header[h::FIRST_PERSON_MODEL] = number(a.model);
            self.header[h::FIRST_PERSON_VISIBLE] = if a.visible { 1.0 } else { 0.0 };
            self.header[h::FIRST_PERSON_STATE..h::FIRST_PERSON_STATE + 7].copy_from_slice(&[
                number(a.slot),
                number(a.clip),
                a.time,
                a.blend,
                number(a.holding),
                if a.visible { 1.0 } else { 0.0 },
                if a.was_active { 1.0 } else { 0.0 },
            ]);
        }
        self.header[h::CHANGED] = changed as f64;
    }
    /// First-person world matrices and attachments. The input camera is the
    /// current pre-shake camera, supplied after it consumed the body output.
    /// No animation clock or event is advanced in this phase.
    pub fn attachment_frame(&mut self) {
        if self.header[h::STATUS] != 0.0 {
            return;
        }
        // The interface may place a preview after its pose phase. Refresh
        // only that parent-dependent world chain; clocks remain untouched.
        let mut changed = 0;
        for row in 0..self.actor_rows() {
            let input = &self.input[f::STRIDE + row * i::STRIDE..][..i::STRIDE];
            if input[i::PRESENT] == 0.0 || input[i::REMOVED] != 0.0 {
                continue;
            }
            let id = input[i::ACTOR] as usize;
            let Some(a) = self.actors.get_mut(id) else {
                continue;
            };
            let parent = if input[i::HAS_ATTACHMENT_PARENT] != 0.0 {
                Some(matrix(input, i::ATTACHMENT_PARENT))
            } else {
                None
            };
            let out = &mut self.output[id * o::STRIDE..][..o::STRIDE];
            out[o::CHANGED] = 0.0;
            // A deferred actor keeps the new parent for its placement.
            if !a.rig.set_parent(parent) || a.stale {
                continue;
            }
            a.rig.tree.update_matrix_world(a.rig.root, true);
            publish_skin(a, out, &mut self.skin);
            out[o::CHANGED] = 1.0;
            changed = publish_nodes(
                &mut a.rig.tree,
                a.node_start,
                id,
                &mut self.nodes,
                &mut self.changed,
                changed,
            );
        }
        self.header[h::CHANGED] = changed as f64;
        let view_id = index(self.input[f::FIRST_PERSON]);
        if let Some(v) = self.views.get_mut(view_id) {
            if v.animator.was_active {
                v.rig
                    .place_camera(&matrix(&self.input, f::FIRST_PERSON_CAMERA));
            }
            self.header[h::CHANGED] = publish_nodes(
                &mut v.rig.tree,
                v.node_start,
                MAX_ACTORS + view_id,
                &mut self.nodes,
                &mut self.changed,
                self.header[h::CHANGED] as usize,
            ) as f64;
        }
    }
    /// Places the deferred actors listed in `places`: the soldiers the
    /// scene update will draw this frame. Their clocks and poses do not
    /// advance; an actor placed since its phase is passed over.
    pub fn place_actors(&mut self, count: usize) {
        self.header[h::CHANGED] = 0.0;
        let mut changed = 0;
        for k in 0..count.min(self.places.len()) {
            let id = self.places[k] as usize;
            let Some(a) = self.actors.get_mut(id) else {
                continue;
            };
            if a.stale {
                let out = &mut self.output[id * o::STRIDE..][..o::STRIDE];
                changed = place(
                    a,
                    id,
                    out,
                    &mut self.skin,
                    &mut self.nodes,
                    &mut self.changed,
                    changed,
                );
            }
        }
        self.header[h::CHANGED] = changed as f64;
    }
    /// One deferred actor asked for a matrix before the scene update.
    pub fn refresh_actor(&mut self, id: usize) {
        if self.places.is_empty() {
            return;
        }
        self.places[0] = id.min(u32::MAX as usize) as u32;
        self.place_actors(1);
    }
    /// The batch's actor rows, clamped to the input and output stores.
    fn actor_rows(&self) -> usize {
        (self.input[f::ACTORS] as usize)
            .min((self.input.len() - f::STRIDE) / i::STRIDE)
            .min(self.output.len() / o::STRIDE)
    }
}
// A deferred actor's root local record. Hosts read a soldier's root place
// every frame (culling, sound, labels); its matrices only once it is drawn.
fn publish_root(tree: &mut TransformTree, root: NodeId, start: usize, nodes: &mut [f64]) {
    let node = tree.node_mut(root);
    let row = &mut nodes[(start + root as usize) * n::STRIDE..][..n::STRIDE];
    let (p, q, s) = (node.position, node.quaternion, node.scale);
    let same = [p.x, p.y, p.z, q.x, q.y, q.z, q.w, s.x, s.y, s.z]
        .iter()
        .zip(&row[n::POSITION..n::SCALE + 3])
        .all(|(a, b)| a.to_bits() == b.to_bits());
    if same && row[n::LOCAL_VERSION] != 0.0 {
        return;
    }
    row[n::LOCAL_VERSION] += 1.0;
    row[n::EULER_SYNC] = if node.euler_sync { 1.0 } else { 0.0 };
    if node.euler_sync {
        let rotation = node.rotation();
        row[n::EULER..n::EULER + 3].copy_from_slice(&[rotation.x, rotation.y, rotation.z]);
    }
    row[n::POSITION..n::SCALE + 3]
        .copy_from_slice(&[p.x, p.y, p.z, q.x, q.y, q.z, q.w, s.x, s.y, s.z]);
}
/// Where an actor's root stands for placement: its own place and its
/// parent's world matrix (zeroes unattached), the whole input a retained
/// pose's world matrices follow from.
fn place_key(a: &Actor) -> [f64; 26] {
    let root = a.rig.tree.node(a.rig.root);
    let (p, q, s) = (root.position, root.quaternion, root.scale);
    let mut key = [0.; 26];
    key[..10].copy_from_slice(&[p.x, p.y, p.z, q.x, q.y, q.z, q.w, s.x, s.y, s.z]);
    if let Some(parent) = root.parent {
        key[10..].copy_from_slice(&a.rig.tree.node(parent).matrix_world.elements);
    }
    key
}
// Graphics.updateVisible over one actor's tree: world matrices from the pose
// and parent of its last phase, then its skin and node records.
fn place(
    a: &mut Actor,
    id: usize,
    out: &mut [f64],
    skin: &mut [f32],
    nodes: &mut [f64],
    changed: &mut [u32],
    count: usize,
) -> usize {
    // Without a new pose the local matrices already hold the bones' pose;
    // only their world chain follows the root.
    let retained = !a.compose;
    // A retained pose under the same root place and parent recomputes the
    // same world matrices, skin and node records: keep last frame's.
    if retained && a.placed {
        let key = place_key(a);
        if key.iter().zip(a.placed_key).all(|(x, y)| x.to_bits() == y.to_bits()) {
            a.stale = false;
            out[o::STALE] = 0.0;
            out[o::SKIN_CHANGED] = 0.0;
            return count;
        }
    }
    if retained {
        for &bone in &a.rig.bones {
            a.rig.tree.node_mut(bone).matrix_auto_update = false;
        }
    }
    a.rig.tree.update_matrix_world(a.rig.root, true);
    if retained {
        for &bone in &a.rig.bones {
            a.rig.tree.node_mut(bone).matrix_auto_update = true;
        }
    }
    a.compose = false;
    a.stale = false;
    a.placed_key = place_key(a);
    a.placed = true;
    out[o::STALE] = 0.0;
    publish_skin(a, out, skin);
    publish_nodes(&mut a.rig.tree, a.node_start, id, nodes, changed, count)
}
// buildActor's attached skin binding and Skeleton.update. Preserve f32
// rounding per lane; only changed matrices dirty the host's bone texture.
fn publish_skin(a: &Actor, out: &mut [f64], skin: &mut [f32]) {
    let root = a.rig.tree.node(a.rig.root).matrix_world;
    out[o::ROOT_WORLD..o::ROOT_WORLD + 16].copy_from_slice(&root.elements);
    let mut inverse = a.rig.tree.node(a.rig.body).matrix_world;
    inverse.invert();
    out[o::BIND_INVERSE..o::BIND_INVERSE + 16].copy_from_slice(&inverse.elements);
    let mut skin_changed = false;
    for (bone, &node) in a.rig.bones.iter().enumerate() {
        let mut m = Matrix4::default();
        m.multiply_matrices(&a.rig.tree.node(node).matrix_world, &a.inverses[bone]);
        let at = (a.skin_start + bone) * 16;
        for k in 0..16 {
            let next = m.elements[k] as f32;
            // One changed lane already dirties the whole skeleton. Later
            // lanes keep their exact f32 values without repeating the test.
            if !skin_changed && skin[at + k].to_bits() != next.to_bits() {
                skin_changed = true;
            }
            skin[at + k] = next;
        }
    }
    out[o::SKIN_CHANGED] = if skin_changed { 1.0 } else { 0.0 };
}

fn combat_aim(a:&mut Actor,input:&[f64],out:&mut [f64]) {
    // PlayerCombat.aimBasis and eye read the displayed pose. Animation time
    // alone never invalidates these values; retain signed-zero distinctions.
    let key=[out[o::POSITION],out[o::POSITION+1],out[o::POSITION+2],
        out[o::YAW],out[o::PITCH],out[o::POSTURE],out[o::AIR],
        input[i::COMBAT_ZOOM],input[i::EYE_HEIGHT],input[i::WALKER_MODE]].map(f64::to_bits);
    if a.aim_key==key {return;}
    a.aim_key=key;
    let position=vector(out,o::POSITION);
    let mut basis=crate::aim::Basis::new::<crate::cameras::math::V8>(position,
        out[o::YAW],out[o::PITCH],out[o::POSTURE] as usize,out[o::AIR]!=0.0);
    // A deployed walker sees from its authored height; rolled, from its ball.
    let eye=if a.walker.is_some(){
        basis.origin=Vector3::new(position.x,position.y+if input[i::WALKER_MODE]>=11.0{1.0}else{input[i::EYE_HEIGHT]},position.z);
        basis.origin
    }else{basis.eye(position,position,out[o::POSTURE] as usize,out[o::AIR]!=0.0,input[i::COMBAT_ZOOM])};
    out[o::COMBAT_BASIS..o::COMBAT_BASIS+15].copy_from_slice(&basis.words());
    write_vector(out,o::COMBAT_EYE,eye);
    out[o::COMBAT_REVISION]+=1.0;
}

// Only a touched mirror is copied by the web host. The change marker itself
// is transient, so a previously changed row can become unchanged at dt=0.
fn mark_changed(previous: &[f64], out: &mut [f64]) {
    for i in (0..o::CHANGED).chain(o::COMBAT_BASIS..o::STRIDE) {
        if previous[i].to_bits() != out[i].to_bits() {
            out[o::CHANGED] = 1.0;
            return;
        }
    }
}

fn index(x: f64) -> usize {
    if x < 0.0 {
        NONE
    } else {
        x as usize
    }
}
fn number(x: usize) -> f64 {
    if x == NONE {
        -1.0
    } else {
        x as f64
    }
}
fn vector(a: &[f64], o: usize) -> Vector3 {
    Vector3::new(a[o], a[o + 1], a[o + 2])
}
fn quaternion(a: &[f64], o: usize) -> Quaternion {
    Quaternion::new(a[o], a[o + 1], a[o + 2], a[o + 3])
}
fn matrix(a: &[f64], o: usize) -> Matrix4 {
    let mut m = Matrix4::default();
    m.from_array(a, o);
    m
}
fn write_vector(a: &mut [f64], o: usize, p: Vector3) {
    a[o] = p.x;
    a[o + 1] = p.y;
    a[o + 2] = p.z;
}
fn node(p: [f64; 10]) -> TransformNode {
    let mut n = TransformNode::placed(
        Vector3::new(p[0], p[1], p[2]),
        Vector3::new(p[7], p[8], p[9]),
    );
    n.set_quaternion(p[3], p[4], p[5], p[6]);
    n
}
// Rigid gun/model attachments retain their authored local pose. Their
// world matrices still update with the animated parent, as Object3D does.
fn attachment_node(p: [f64; 10]) -> TransformNode {
    let mut n = node(p);
    n.update_matrix();
    n.matrix_auto_update = false;
    n
}

/// SoldierPresentation.update. Network samples have already selected their
/// historical timestamp, so world alpha must never interpolate them again.
fn interpolate(a: &mut Actor, input: &[f64], dt: f64, out: &mut [f64]) {
    out[o::NETWORK_FIRED] = 0.0;
    out[o::DEATH_PENDING] = input[i::DEATH_PENDING];
    if input[i::NETWORK] != 0.0 {
        write_vector(out, o::POSITION, vector(input, i::POSITION));
        write_vector(out, o::VELOCITY, vector(input, i::VELOCITY));
        out[o::YAW] = input[i::YAW];
        out[o::PITCH] = input[i::PITCH];
        let epoch = input[i::NETWORK_EPOCH];
        let generation = input[i::NETWORK_GENERATION];
        let tick = input[i::NETWORK_TICK];
        let counter = input[i::FIRE_COUNTER];
        if tick.is_finite() && tick >= 0.0 {
            if !a.network || epoch != a.fire_epoch || generation != a.fire_generation {
                a.fire_epoch = epoch;
                a.fire_generation = generation;
                a.fire_tick = tick;
                a.fire_counter = counter;
            } else if tick > a.fire_tick {
                let shots = counter - a.fire_counter;
                out[o::NETWORK_FIRED] = if (1.0..=3.0).contains(&shots) {
                    1.0
                } else {
                    0.0
                };
                a.fire_tick = tick;
                a.fire_counter = max(a.fire_counter, counter);
            }
        }
        a.network = true;
        a.step_offset = 0.0;
    } else {
        let alpha = max(0.0, min(1.0, input[i::ALPHA]));
        let mut p = vector(input, i::POSITION);
        let mut v = vector(input, i::VELOCITY);
        if !a.network {
            p.lerp_vectors(
                &vector(input, i::PREVIOUS_POSITION),
                &vector(input, i::POSITION),
                alpha,
            );
            v.lerp_vectors(
                &vector(input, i::PREVIOUS_VELOCITY),
                &vector(input, i::VELOCITY),
                alpha,
            );
        }
        a.network = false;
        a.fire_tick = -1.0;
        out[o::YAW] = input[i::YAW] - input[i::TICK_YAW] * (1.0 - alpha);
        out[o::PITCH] = input[i::PITCH];
        let step = (1.0 - alpha) * input[i::PREVIOUS_STEP] + alpha * input[i::GROUND_STEP];
        a.step_offset = max(-0.45, min(0.45, a.step_offset + step - a.last_step));
        a.last_step = step;
        a.step_offset *= v8math::exp(-max(dt, 0.0) / 0.075);
        p.y -= a.step_offset;
        write_vector(out, o::POSITION, p);
        write_vector(out, o::VELOCITY, v);
    }
    out[o::POSTURE] = input[i::POSTURE];
    out[o::AIR] = input[i::AIR];
    out[o::DIVE] = input[i::DIVE];
    out[o::DEAD] = input[i::DEAD];
}

/// Whether another view sees a sphere.
pub type Sees<'a> = dyn Fn(&Vector3, f64) -> bool + 'a;

/// A throw keeps the wider sphere until he is up again or lies still: getting up takes a tall body out of the
/// usual one too. His state can be some frames newer than his pose, so either is enough.
fn body_radius(a: &Actor, air: f64, thrown: f64) -> f64 {
    if a.walker.is_none() && (air == 3.0 || a.animator.tossed()) { thrown } else { BODY_RADIUS }
}

/// Unit.present's frustum sphere, centered over the drawn feet. The original lets an ordinary body's poses rest
/// a little before it is out of the picture; a wider body's never do while any of it can show.
fn lod(frame: &[f64], input: &[f64], position: Vector3, radius: f64, extra: Option<&Sees>) -> u32 {
    for plane in 0..6 {
        let p = f::FRUSTUM + plane * 4;
        let distance = frame[p] * position.x
            + frame[p + 1] * (position.y + BODY_HEIGHT)
            + frame[p + 2] * position.z
            + frame[p + 3];
        if distance < -(if radius > BODY_RADIUS { radius } else { 1.5 }) {
            if extra.is_some_and(|sees| sees(&Vector3::new(position.x, position.y + BODY_HEIGHT, position.z), radius)) {
                break;
            }
            return 6;
        }
    }
    if vector(frame, f::CAMERA_POSITION)
        .distance_to_squared(&vector(input, i::AUTHORITATIVE_POSITION))
        > 120.0 * 120.0
    {
        2
    } else {
        1
    }
}

#[test]
fn extra_view_only_removes_the_offscreen_pose_penalty() {
    let mut frame = [0.; f::STRIDE];
    let mut actor = [0.; i::STRIDE];
    frame[f::FRUSTUM + 2] = -1.;
    let feet = Vector3::new(0., 1., 15.);
    let tracked = |center: &Vector3, radius: f64| *center == Vector3::new(0., 1.9, 15.) && radius == BODY_RADIUS;
    assert_eq!(lod(&frame, &actor, feet, BODY_RADIUS, None), 6);
    assert_eq!(lod(&frame, &actor, feet, BODY_RADIUS, Some(&|_, _| false)), 6);
    actor[i::AUTHORITATIVE_POSITION + 2] = 120.;
    assert_eq!(lod(&frame, &actor, feet, BODY_RADIUS, Some(&tracked)), 1);
    actor[i::AUTHORITATIVE_POSITION + 2] = 121.;
    assert_eq!(lod(&frame, &actor, feet, BODY_RADIUS, Some(&tracked)), 2);
    assert_eq!(lod(&frame, &actor, feet, BODY_RADIUS, None), 6);
    assert_eq!(lod(&frame, &actor, Vector3::new(0., 0., -1.), BODY_RADIUS, Some(&|_, _| panic!())), 2);
}

/// riderSample/ninePose and props.js Turret.riderSample. Clip
/// aliases have already resolved at resource registration, including missing
/// clips and the held-frame stand-ins. A timed clip retains JS loop behavior.
fn rider_sample(a: &mut Actor, input: &[f64], state: &mut SoldierState, out: &mut [f64], clips: usize) {
    // Hull samples are retained at lease birth, including a timed stand-in.
    // TurretSeats.placeReplica resets remote interpolation and samples the
    // current drum every displayed frame, just as the own Gunner does.
    let turret = input[i::RIDER_KIND] == 2.0;
    let mut pitch = 0.0;
    let mut turn = 0.0;
    let timed = input[i::RIDER_TIMED] != 0.0;
    let mut seat = None;
    if turret {
        // Gunner orientation is the whole seat frame, including a placed
        // turret's slope. Its heading alone supplies soldier aimYaw.
        let matrix = matrix(input, i::RIDER_MATRIX);
        let mut p = Vector3::default();
        let mut q = Quaternion::default();
        let mut scale = Vector3::default();
        matrix.decompose(&mut p, &mut q, &mut scale);
        seat = Some(q);
        state.yaw = v8math::atan2(matrix.elements[8], matrix.elements[10]);
        state.pitch = input[i::RIDER_PITCH];
        out[o::YAW] = state.yaw;
        out[o::PITCH] = state.pitch;
        // Gunner.poseBody placed only the own root. Its prediction position
        // still feeds lighting and view helpers; replica placement resets
        // that source position as well. Keep these two publications apart.
        if input[i::OWN]==0.0 && input[i::RIDER_LIVE]==0.0 {write_vector(out, o::POSITION, p);}
        if !timed {
            pitch = -state.pitch / std::f64::consts::FRAC_PI_4;
            let rate = input[i::RIDER_TURN_RATE];
            turn = if rate == 0.0 { 0.0 } else { input[i::RIDER_YAW_RATE] / rate };
        }
    } else if !timed && input[i::RIDER_NINE] != 0.0 {
        // The hull's pilot uses its direct pitch scale. Other seats spread
        // the 9-pose over their own arcs, or over angular speed when free.
        if input[i::RIDER_SEAT] == 0.0 { pitch = -input[i::RIDER_PITCH] / 0.7; }
        else {
            let (low, high) = (input[i::RIDER_PITCH_LIMITS], input[i::RIDER_PITCH_LIMITS + 1]);
            pitch = if high > low { three::clamp(2.0 * ((high - input[i::RIDER_PITCH]) / (high - low) - 0.5), -1.0, 1.0) } else { 0.0 };
            let (low, high) = (input[i::RIDER_YAW_LIMITS], input[i::RIDER_YAW_LIMITS + 1]);
            turn = if input[i::RIDER_HAS_YAW_LIMITS] != 0.0 && high - low < 1.5 * std::f64::consts::PI {
                let mut yaw = v8math::atan2(v8math::sin(input[i::RIDER_YAW]-input[i::RIDER_HULL_YAW]), v8math::cos(input[i::RIDER_YAW]-input[i::RIDER_HULL_YAW]));
                if input[i::RIDER_WRAP_YAW] != 0.0 && yaw < 0.0 { yaw += 2.0 * std::f64::consts::PI; }
                if high > low { three::clamp(2.0 * ((yaw - low) / (high - low) - 0.5), -1.0, 1.0) } else { 0.0 }
            } else { three::clamp(input[i::RIDER_SAMPLE_YAW_RATE] / max(input[i::RIDER_TURN_RATE], 1e-3), -1.0, 1.0) };
        }
    }
    let clip = input[i::RIDER_CLIP];
    a.animator.gunner((clip >= 0.0 && clip.is_finite() && (clip as usize) < clips).then_some(Gunning {
        clip: clip as usize, pitch, turn, time: timed.then_some(input[i::RIDER_TIME]), seat,
    }));
}

/// seatRider. The current hull's rider matrix is an
/// input; body and pelvis matrices are resolved here after animation.
fn place_rider(a: &mut Actor, input: &[f64], dt: f64) {
    let seat = matrix(input, i::RIDER_MATRIX);
    if input[i::RIDER_RESET] != 0.0 {
        a.rider_lean = input[i::RIDER_LEAN];
    }
    if input[i::RIDER_ANIMAL] == 0.0 {
        let mut p = Vector3::default();
        let mut q = Quaternion::default();
        let mut s = Vector3::default();
        seat.decompose(&mut p, &mut q, &mut s);
        let root = a.rig.tree.node_mut(a.rig.root);
        root.position = p;
        root.copy_quaternion(&q);
        return;
    }
    // Bone handles are resolved at registration, including optional saddle
    // chest/pelvis controls; no name lookup belongs on this frame path.
    let Some(pelvis) = a.pelvis.map(|i| a.rig.bones[i]) else {
        return;
    };
    a.rig
        .tree
        .node_mut(a.rig.root)
        .copy_quaternion(&quaternion(input, i::RIDER_QUATERNION));
    let amount = min(
        1.0,
        vector(input, i::RIDER_VELOCITY).length() / max(1.0, input[i::RIDER_SPEED]),
    );
    a.rider_lean +=
        (-input[i::RIDER_YAW_RATE] * amount * 0.08 - a.rider_lean) * (1.0 - v8math::exp(-6.0 * dt));
    let breath = v8math::sin(input[i::RIDER_AGE] * 2.2 + input[i::RIDER_HOVER_PHASE]);
    if let Some(chest) = a.chest {
        let mut q = Quaternion::default();
        q.set_from_axis_angle(
            &Vector3::new(1.0, 0.0, 0.0),
            breath * 0.008 + amount * 0.018,
        );
        let bone = a.rig.tree.node_mut(a.rig.bones[chest]);
        bone.with_quaternion(|b| {
            b.multiply(&q);
        });
        q.set_from_axis_angle(&Vector3::new(0.0, 1.0, 0.0), a.rider_lean);
        bone.with_quaternion(|b| {
            b.multiply(&q);
        });
    }
    a.rig.tree.update_matrix_world(a.rig.root, true);
    let mut offset = Vector3::default();
    a.rig.tree.get_world_position(pelvis, &mut offset);
    offset.sub(&a.rig.tree.node(a.rig.root).position);
    let mut position = Vector3::default();
    position.set_from_matrix_position(&seat).sub(&offset);
    a.rig.tree.node_mut(a.rig.root).position = position;
}

/// Publish canonical local/Euler and world records for the host's views,
/// without a second scene-graph update. Local versions distinguish parent
/// movement from changed local transforms. Each phase owns one bounded
/// changed-node list. Matrix and scalar readers share the same published
/// storage until the next phase.
fn publish_nodes(
    tree: &mut TransformTree,
    start: usize,
    actor: usize,
    out: &mut [f64],
    changed: &mut [u32],
    mut count: usize,
) -> usize {
    for (index, node) in tree.nodes.iter_mut().enumerate() {
        let at = (start + index) * n::STRIDE;
        let row = &mut out[at..at + n::STRIDE];
        // Most moving bones differ in the first lane. Stop each comparison
        // there; the publication below still copies the complete matrix.
        let world_changed =
            (0..16).any(|k| row[n::WORLD + k].to_bits() != node.matrix_world.elements[k].to_bits());
        let mut local_changed =
            (0..16).any(|k| row[n::MATRIX + k].to_bits() != node.matrix.elements[k].to_bits());
        let q = node.quaternion;
        if row[n::QUATERNION].to_bits() != q.x.to_bits()
            || row[n::QUATERNION + 1].to_bits() != q.y.to_bits()
            || row[n::QUATERNION + 2].to_bits() != q.z.to_bits()
            || row[n::QUATERNION + 3].to_bits() != q.w.to_bits()
        {
            local_changed = true;
        }
        if !world_changed && !local_changed {
            continue;
        }
        if local_changed {
            row[n::LOCAL_VERSION] += 1.0;
        }
        row[n::EULER_SYNC] = if node.euler_sync { 1.0 } else { 0.0 };
        if node.euler_sync {
            let rotation = node.rotation();
            row[n::EULER..n::EULER + 3].copy_from_slice(&[rotation.x, rotation.y, rotation.z]);
        }
        row[n::ACTOR] = actor as f64;
        row[n::INDEX] = index as f64;
        if local_changed {
            write_vector(row, n::POSITION, node.position);
            row[n::QUATERNION..n::QUATERNION + 4].copy_from_slice(&[
                node.quaternion.x,
                node.quaternion.y,
                node.quaternion.z,
                node.quaternion.w,
            ]);
            write_vector(row, n::SCALE, node.scale);
            row[n::MATRIX..n::MATRIX + 16].copy_from_slice(&node.matrix.elements);
        }
        if world_changed {
            row[n::WORLD_VERSION] += 1.0;
            row[n::WORLD..n::WORLD + 16].copy_from_slice(&node.matrix_world.elements);
        }
        changed[count] = (start + index) as u32;
        count += 1;
    }
    count
}
