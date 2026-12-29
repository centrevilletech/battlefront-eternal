//! A 2004 hero's cape, as the original moves it: a model of its own on one bone of the body. It
//! plays its running clip in step with the body while the body runs forward and its idle clip
//! the rest of the time, one blending into the other. There is no cloth simulation in that game.
use crate::render_bridge::Bridge;
use bfe_content_native::{capes::Moves, BattleContent};
use bfe_pose::Pose;
use bfe_render::instances as draw;
use std::{cell::Cell, rc::Rc};
use three::{Matrix4, Quaternion, Vector3};

/// Seconds for the idle and running clips to change places.
const BLEND: f64 = 0.5;
/// The part of a body's motion identity its cape takes, past any held weapon's.
const MOTION_PART: f64 = 32.;

/// One body's cape: how much of it runs, how long it has idled and when it was last drawn.
#[derive(Clone, Copy, Default, Debug)]
pub struct State {
    run: f64,
    phase: f64,
    idle: f64,
    seen: Option<f64>,
}

impl State {
    /// Up to `clock`. `stride` is how far through its run the body is, None when it does not run.
    /// A second view of the same moment changes nothing.
    fn advance(&mut self, clock: f64, stride: Option<f64>) {
        let dt = (clock - self.seen.unwrap_or(clock)).max(0.);
        self.seen = Some(clock);
        self.idle += dt;
        let change = dt / BLEND;
        self.run = (self.run + if stride.is_some() { change } else { -change }).clamp(0., 1.);
        self.phase = stride.unwrap_or(self.phase);
    }
}

/// The length of a clip a body runs forward by, and None for any other.
pub fn run_length(name: &str, seconds: f64) -> Option<f64> {
    (name.contains("_runforward") && seconds > 0.).then_some(seconds)
}

/// How far (0 to 1) through its run a body is, by the heaviest clip under it. `runs` holds the
/// length of each of its clips that run forward.
pub fn stride(layers: impl Iterator<Item = (usize, f64, f64, f64)>, runs: &[Option<f64>]) -> Option<f64> {
    let (clip, time, ..) = layers.max_by(|a, b| a.2.total_cmp(&b.2))?;
    let length = (*runs.get(clip)?)?;
    Some((time / length).rem_euclid(1.))
}

struct Rig {
    moves: Rc<Moves>,
    pose: Pose,
    world: Vec<Matrix4>,
    /// Bones with each after its parent.
    order: Vec<usize>,
}

impl Rig {
    fn new(moves: Rc<Moves>) -> Self {
        let bones = &moves.actor.bones;
        let mut order = Vec::with_capacity(bones.len());
        while order.len() < bones.len() {
            let before = order.len();
            for (i, bone) in bones.iter().enumerate() {
                let ready = bone.parent < 0. || order.contains(&(bone.parent as usize));
                if ready && !order.contains(&i) {
                    order.push(i);
                }
            }
            if order.len() == before {
                break;
            }
        }
        Self { pose: Pose::new(bones.len(), -1), world: vec![Matrix4::default(); bones.len()], order, moves }
    }

    /// Each bone's skin matrix with the cape hung at `parent`.
    fn place(&mut self, state: &State, parent: &Matrix4, out: &mut [f32]) {
        self.pose.clear();
        if let Some(run) = self.moves.run.as_ref().filter(|_| state.run > 1e-4) {
            let length = run.frames.saturating_sub(1) as f64 / run.fps;
            self.pose.add(run, state.phase * length, state.run, true);
        }
        if let Some(idle) = self.moves.idle.as_ref().filter(|_| state.run < 1. - 1e-4) {
            self.pose.add(idle, state.idle, 1. - state.run, true);
        }
        self.pose.apply_out();
        for &i in &self.order {
            let bone = &self.moves.actor.bones[i];
            let mut local = Matrix4 { elements: bone.local };
            if f64::from(self.pose.w[i]) > 1e-6 {
                let (p, scale) = (&self.pose.out[i * 7..][..7], Vector3::new(bone.scale.x, bone.scale.y, bone.scale.z));
                local.compose(&Vector3::new(p[4], p[5], p[6]), &Quaternion::new(p[0], p[1], p[2], p[3]), &scale);
            }
            let mut world = if bone.parent < 0. { *parent } else { self.world[bone.parent as usize] };
            world.multiply(&local);
            self.world[i] = world;
            let skin = world.multiply(&Matrix4 { elements: bone.inverse.elements }).elements;
            for (to, from) in out[i * 16..][..16].iter_mut().zip(skin) {
                *to = from as f32;
            }
        }
    }
}

/// What one class wears: which rig, on which bone of its body, and its record's own fields.
struct Worn {
    rig: usize,
    joint: usize,
    geometry: u32,
    groups: usize,
    textures: [f64; 4],
    bind: [f64; 16],
}

pub struct Capes {
    rigs: Vec<Rig>,
    /// By class id.
    classes: Vec<Option<Worn>>,
    /// The seconds drawn so far.
    pub clock: f64,
}

impl Capes {
    /// `body` gives the bone names, in lower case, of the body a class id draws.
    pub fn new<'a>(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        program: &str,
        body: impl Fn(usize) -> Option<&'a [String]>,
    ) -> Result<Self, String> {
        let mut this = Self { rigs: Vec::new(), classes: Vec::new(), clock: 0. };
        if content.capes.is_empty() {
            return Ok(this);
        }
        let defs = content.defs()?;
        for class in &defs.classes {
            let Some(id) = class.registry_id.map(usize::from) else { continue };
            let key = format!("{}/{}", defs.names.text(class.side), defs.names.text(class.name));
            let Some((_, cape)) = content.capes.iter().find(|(name, _)| *name == key) else { continue };
            let Some(joint) = body(id).and_then(|bones| bones.iter().position(|bone| *bone == cape.joint)) else { continue };
            if cape.mesh.textures.len() > 4 {
                continue;
            }
            let grouped = super::replicas::by_material(&cape.mesh);
            let geometry = grouped.register(&mut bridge.r, program)?;
            bridge.actors.admit(geometry, &grouped, Default::default());
            let mut maps = [-1.; 4];
            for (map, texture) in maps.iter_mut().zip(&cape.mesh.textures) {
                *map = texture.map_or(-1., |texture| f64::from(textures[texture]));
            }
            if this.classes.len() <= id {
                this.classes.resize_with(id + 1, || None);
            }
            this.classes[id] = Some(Worn {
                rig: this.rigs.len(),
                joint,
                geometry,
                groups: grouped.groups.len(),
                textures: maps,
                bind: cape.moves.actor.bind_matrix.elements,
            });
            this.rigs.push(Rig::new(cape.moves.clone()));
        }
        Ok(this)
    }

    /// The body bone a class's cape hangs from. None for a class without one.
    pub fn joint(&self, class: usize) -> Option<usize> {
        self.classes.get(class)?.as_ref().map(|worn| worn.joint)
    }

    pub fn max_bones(&self) -> usize {
        self.rigs.iter().map(|rig| rig.world.len()).max().unwrap_or(0)
    }

    /// Draw a class's cape on its body's bone at `parent`, in the light and shadow of the body's
    /// own record `body`.
    #[allow(clippy::too_many_arguments)]
    pub fn append(
        &mut self,
        bridge: &mut Bridge,
        class: usize,
        state: &Cell<State>,
        stride: Option<f64>,
        parent: &Matrix4,
        body: &[f64; draw::REC_STRIDE],
        records: usize,
        bones: usize,
    ) -> (usize, usize) {
        let Some(worn) = self.classes.get(class).and_then(Option::as_ref) else { return (records, bones) };
        let mut now = state.get();
        now.advance(self.clock, stride);
        state.set(now);
        let rig = &mut self.rigs[worn.rig];
        let count = rig.world.len();
        if records == draw::MAX_RECORDS {
            bridge.r.instances.overflow.note_record_drop(1);
            return (records, bones);
        }
        if bones + count > draw::MAX_BONES {
            bridge.r.instances.overflow.note_bone_drop(1);
            return (records, bones);
        }
        rig.place(&now, parent, &mut bridge.r.core.bones[bones * 16..(bones + count) * 16]);
        let mut row = *body;
        row[draw::REC_GEOMETRY] = f64::from(worn.geometry);
        row[draw::REC_GROUPS] = worn.groups as f64;
        row[draw::REC_TEXTURES..draw::REC_TEXTURES + 4].copy_from_slice(&worn.textures);
        row[draw::REC_BIND..draw::REC_BIND + 16].copy_from_slice(&worn.bind);
        row[draw::REC_BONES] = count as f64;
        row[draw::REC_BONE_AT] = bones as f64;
        row[draw::REC_MOTION_PART] = MOTION_PART;
        let at = draw::IN_RECORDS + records * draw::REC_STRIDE;
        bridge.r.core.input[at..at + draw::REC_STRIDE].copy_from_slice(&row);
        (records + 1, bones + count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cape_runs_in_step_with_its_body_and_idles_otherwise() {
        let runs = [None, run_length("human_rifle_stand_runforward_alert", 0.8), run_length("human_rifle_stand_idle", 2.)];
        // The heaviest clip decides, and a stride past its end starts over.
        assert_eq!(stride([(0, 1., 0.4, 1.), (1, 1., 0.6, 1.)].into_iter(), &runs), Some((1. / 0.8f64).rem_euclid(1.)));
        assert_eq!(stride([(0, 1., 0.6, 1.), (1, 1., 0.4, 1.)].into_iter(), &runs), None);
        assert_eq!(stride([(2, 1., 1., 1.)].into_iter(), &runs), None);
        assert_eq!(stride([(9, 1., 1., 1.)].into_iter(), &runs), None);

        let mut state = State::default();
        state.advance(10., Some(0.25));
        assert_eq!((state.run, state.phase, state.idle), (0., 0.25, 0.));
        state.advance(10.25, Some(0.5));
        assert_eq!((state.run, state.phase, state.idle), (0.5, 0.5, 0.25));
        // A second view of the same frame does not move it on.
        state.advance(10.25, Some(0.5));
        assert_eq!((state.run, state.idle), (0.5, 0.25));
        state.advance(12., Some(0.75));
        assert_eq!(state.run, 1.);
        // Stopping keeps the last stride while the idle clip comes back.
        state.advance(12.25, None);
        assert_eq!((state.run, state.phase), (0.5, 0.75));
        state.advance(13., None);
        assert_eq!(state.run, 0.);
    }

    #[test]
    fn a_cape_hangs_from_its_bone_and_bends_by_its_clips() {
        let def = bfe_content::json::parse(
            r#"{"parts":[],"bones":[
            {"name":"tip","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-1,0,1]},
            {"name":"root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#,
        )
        .unwrap();
        let clip = |z: f32| {
            Some(bfe_pose::Clip { frames: 1, fps: 30., root_motion: false, tracks: vec![0], data: vec![0., 0., 0., 1., 0., -1., z] })
        };
        let moves = Moves {
            actor: bfe_content::actor::build_actor(&def, &[]).unwrap(),
            idle: clip(0.),
            run: clip(-2.),
        };
        let mut rig = Rig::new(Rc::new(moves));
        assert_eq!(rig.order, [1, 0]);
        let mut ribcage = Matrix4::default();
        ribcage.elements[12..15].copy_from_slice(&[5., 1.5, 7.]);
        let mut out = [0f32; 32];
        // Where the skin takes the tip (0, -1, 0) and the root (0, 0, 0) of the model at rest.
        let mut placed = |run: f64| {
            rig.place(&State { run, ..State::default() }, &ribcage, &mut out);
            let tip = &out[..16];
            ([tip[12] - tip[4], tip[13] - tip[5], tip[14] - tip[6]], [out[28], out[29], out[30]])
        };
        assert_eq!(placed(0.), ([5., 0.5, 7.], [5., 1.5, 7.]));
        assert_eq!(placed(1.), ([5., 0.5, 5.], [5., 1.5, 7.]));
        assert_eq!(placed(0.5), ([5., 0.5, 6.], [5., 1.5, 7.]));
    }
}
