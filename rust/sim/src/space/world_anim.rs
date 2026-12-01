//! Deterministic 60 Hz world-animation runtime for 2005 space battlefields.
//!
//! Evaluates authored `WorldAnimations` clips, groups, and parent-child
//! hierarchies using `v8math` transcendentals and pre-indexed flat tables so
//! orbiting frigates and spinning ship props advance identically across x86-64
//! and ARM64 with zero per-tick allocations.

use bfe_wide::Wide;
use super::SPACE_FIXED_DT;
use super::digest::Fnv;
use crate::collision::spheres::{box_apply_matrix4, Bounds};
use crate::collision::State as CollisionState;
use bfe_content::world_anim::{
    euler_xyz_quaternion as content_euler_xyz, sample_clip_at, WorldAnimClip, WorldAnimations,
};
use three::{Matrix4, Quaternion, Vector3};

/// One pre-resolved object driven by world animations (a parent or a hierarchy
/// child), linked directly to its collision kernel body slots and exposing its
/// previous-tick and current-tick matrices for render interpolation.
#[derive(Clone, Debug)]
pub struct AnimatedObject {
    pub name: String,
    pub prop_instance: usize,
    pub base_matrix: [f64; 16],
    pub base_inverse: [f64; 16],
    /// Authoritative transform at the previous fixed 60 Hz simulation tick
    /// (for drawing interpolation alongside `live_matrix`).
    pub prev_matrix: [f64; 16],
    pub live_matrix: [f64; 16],
    pub live_inverse: [f64; 16],
    /// Up to three collision look kernel slots `[built, destroyed, unbuilt]`
    /// and their local-space AABBs so moving bodies update in O(1).
    pub bodies: [Option<(u32, Bounds)>; 3],
}

#[derive(Clone, Debug)]
struct ResolvedBinding {
    clip_index: usize,
    object_index: usize,
}

#[derive(Clone, Debug)]
struct ResolvedGroup {
    name: String,
    active: bool,
    paused: bool,
    disable_hierarchies: bool,
    elapsed_ticks: u32,
    time_s: f64,
    /// The ticks into its clips it last placed its objects at (a paused
    /// group keeps them there).
    applied_ticks: u32,
    /// The runtime's tick it last placed them on; 0 for never.
    applied_at: u32,
    bindings: Vec<ResolvedBinding>,
}

#[derive(Clone, Debug)]
struct ResolvedHierarchy {
    parent_index: usize,
    children: Vec<usize>,
}

/// Deterministic, zero-allocation-per-tick runtime for 2005 world animations.
/// Every authored frigate or prop motion is computed as a pure function of the
/// integer 60 Hz simulation tick so collision and drawing share one clock.
#[derive(Clone, Debug, Default)]
pub struct SpaceWorldAnims {
    clips: Vec<WorldAnimClip>,
    groups: Vec<ResolvedGroup>,
    hierarchies: Vec<ResolvedHierarchy>,
    pub objects: Vec<AnimatedObject>,
    pub sim_tick: u32,
    /// Pre-allocated scratch flag per object: true when a group with
    /// `disable_hierarchies` touched that parent this tick.
    hierarchy_disabled: Vec<bool>,
    /// Pre-allocated scratch flag per object: true when animated this tick.
    touched: Vec<bool>,
    /// Pre-allocated scratch: the paused groups that place objects, in the
    /// order they apply.
    paused_order: Vec<usize>,
    /// Pre-allocated scratch: the Space record's clocks in applied form.
    record_scratch: Vec<(u16, u8, u32)>,
    /// What the last step placed, as a tick publishes it: per group that
    /// placed objects, in the order it applied, (group, state, ticks), the
    /// ticks being a playing group's age and a paused one's clip time.
    placed: Vec<(u16, u8, u32)>,
    /// Per group, the Space record's (state, ticks) of the last step (0 for
    /// a group it leaves out).
    placed_record: Vec<(u8, u32)>,
    /// Pre-allocated scratch per object: the group that placed it last this
    /// tick (`usize::MAX` for none).
    placed_by: Vec<usize>,
    /// Per group: whether a client applying the Space record's groups in
    /// their own order puts every object it binds where this tick did
    /// ([`Self::record_clock`]).
    followable: Vec<bool>,
}

/// Non-negative elapsed ticks since `origin` at fractional `tick`, using
/// signed 32-bit modular arithmetic on the integer tick part so wrapping
/// `u32::MAX -> 0` and `tick < origin` behave identically in `pose_from_clocks`
/// and `sync_from_applied`.
fn since(tick: f64, origin: u32) -> f64 {
    if !tick.is_finite() {
        return 0.0;
    }
    let whole = v8math::floor(tick);
    let frac = tick - whole;
    let at = if whole < 0.0 {
        0u32.wrapping_sub((-whole) as u32)
    } else {
        whole as u32
    };
    let delta = at.wrapping_sub(origin) as i32;
    v8math::max(0.0, f64::from(delta) + frac)
}

/// Interpolates a published pair without borrowing the simulation during drawing.
pub fn interpolate_transform(prev: [f64;16], live: [f64;16], alpha: f64) -> [f64;16] {
    let a = v8math::min(1.0, v8math::max(0.0, alpha));
    let mp = Matrix4 { elements: prev };
    let ml = Matrix4 { elements: live };
    let (mut pp, mut qp, mut sp) = (Vector3::default(), Quaternion::default(), Vector3::new(1.0, 1.0, 1.0));
    let (mut pl, mut ql, mut sl) = (Vector3::default(), Quaternion::default(), Vector3::new(1.0, 1.0, 1.0));
    mp.decompose(&mut pp, &mut qp, &mut sp);
    ml.decompose(&mut pl, &mut ql, &mut sl);
    let pos = Vector3::new(
        pp.x + (pl.x - pp.x) * a,
        pp.y + (pl.y - pp.y) * a,
        pp.z + (pl.z - pp.z) * a,
    );
    let scale = Vector3::new(
        sp.x + (sl.x - sp.x) * a,
        sp.y + (sl.y - sp.y) * a,
        sp.z + (sl.z - sp.z) * a,
    );
    let dot = qp.x * ql.x + qp.y * ql.y + qp.z * ql.z + qp.w * ql.w;
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let mut q = Quaternion {
        x: qp.x + (ql.x * sign - qp.x) * a,
        y: qp.y + (ql.y * sign - qp.y) * a,
        z: qp.z + (ql.z * sign - qp.z) * a,
        w: qp.w + (ql.w * sign - qp.w) * a,
    };
    q.normalize();
    let mut out = Matrix4::default();
    out.compose(&pos, &q, &scale);
    out.elements
}

fn euler_xyz_quaternion(angles: [f64; 3]) -> Quaternion {
    let q = content_euler_xyz(angles);
    Quaternion { x: q.x, y: q.y, z: q.z, w: q.w }
}

/// Deterministically samples `(position_delta, rotation_euler_rad)` for a clip
/// at `time_s`, delegating directly to the single shared implementation in
/// `bfe_content::world_anim::sample_clip_at`.
pub fn sample_clip_deterministic(clip: &WorldAnimClip, time_s: f64) -> ([f64; 3], [f64; 3]) {
    sample_clip_at(clip, time_s)
}

/// Checks whether a placed object name participates in any world animation
/// binding or hierarchy (parent or child), ASCII case-insensitively.
pub fn is_animated_name(anims: &WorldAnimations, name: &str) -> bool {
    if name.is_empty() || anims.is_empty() {
        return false;
    }
    for g in &anims.groups {
        if g.bindings.iter().any(|b| b.object.eq_ignore_ascii_case(name)) {
            return true;
        }
    }
    for h in &anims.hierarchies {
        if h.parent.eq_ignore_ascii_case(name)
            || h.children.iter().any(|c| c.eq_ignore_ascii_case(name))
        {
            return true;
        }
    }
    false
}

impl SpaceWorldAnims {
    /// Builds the pre-indexed animation runtime from authored `WorldAnimations`
    /// and the list of placed animated objects with their collision body slots.
    pub fn build(anims: &WorldAnimations, objects: Vec<AnimatedObject>) -> Self {
        let mut resolved_groups = Vec::with_capacity(anims.groups.len());
        for group in &anims.groups {
            let mut bindings = Vec::new();
            for b in &group.bindings {
                let Some(clip_index) = anims
                    .clips
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(&b.clip))
                else {
                    continue;
                };
                for (obj_idx, obj) in objects.iter().enumerate() {
                    if obj.name.eq_ignore_ascii_case(&b.object) {
                        bindings.push(ResolvedBinding {
                            clip_index,
                            object_index: obj_idx,
                        });
                    }
                }
            }
            resolved_groups.push(ResolvedGroup {
                name: group.name.clone(),
                active: group.default_on,
                paused: false,
                disable_hierarchies: group.disable_hierarchies,
                elapsed_ticks: 0,
                time_s: 0.0,
                applied_ticks: 0,
                applied_at: 0,
                bindings,
            });
        }

        let mut resolved_hierarchies = Vec::new();
        for h in &anims.hierarchies {
            let Some(parent_index) = objects
                .iter()
                .position(|o| o.name.eq_ignore_ascii_case(&h.parent))
            else {
                continue;
            };
            let mut children = Vec::new();
            for child_name in &h.children {
                for (obj_idx, obj) in objects.iter().enumerate() {
                    if obj.name.eq_ignore_ascii_case(child_name) && !children.contains(&obj_idx) {
                        children.push(obj_idx);
                    }
                }
            }
            if !children.is_empty() {
                resolved_hierarchies.push(ResolvedHierarchy {
                    parent_index,
                    children,
                });
            }
        }

        let n = objects.len();

        Self {
            clips: anims.clips.clone(),
            groups: resolved_groups,
            hierarchies: resolved_hierarchies,
            objects,
            sim_tick: 0,
            hierarchy_disabled: vec![false; n],
            touched: vec![false; n],
            paused_order: Vec::with_capacity(anims.groups.len()),
            record_scratch: Vec::with_capacity(anims.groups.len()),
            placed: Vec::with_capacity(anims.groups.len()),
            placed_record: Vec::with_capacity(anims.groups.len()),
            placed_by: vec![usize::MAX; n],
            followable: vec![true; anims.groups.len()],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Wire clock `(state, origin)` for group `index` at `authority_tick`:
    /// - `0` = places nothing (`origin = 0`): off, or paused before it ever
    ///   placed its objects
    /// - `1` = playing (`origin = authority_tick.wrapping_sub(elapsed_ticks)`, constant while running)
    /// - `2` = paused (`origin` = the ticks into its clips it last placed its
    ///   objects at, constant while paused, a rewind included)
    pub fn group_clock(&self, index: usize, authority_tick: u32) -> Option<(u8, u32)> {
        let g = self.groups.get(index)?;
        if !g.active || (g.paused && g.applied_at == 0) {
            Some((0, 0))
        } else if g.paused {
            Some((2, g.applied_ticks))
        } else {
            Some((1, authority_tick.wrapping_sub(g.elapsed_ticks)))
        }
    }

    /// The clock the Space record sends for group `index` at
    /// `authority_tick`, as the last step placed it. A client released before
    /// missions moved these groups applies the record's groups in their own
    /// order, paused or playing alike; so a group goes out only when, applied
    /// in that order, every object it binds ends where the step placed it
    /// (stock maps: always, their groups sharing an object bind the same
    /// objects). Any other reads as stopped, and such a client keeps what only
    /// it moves where it was placed, never where a group the server no longer
    /// applies to it would put it. A client of this build reads
    /// [`Self::applied_clocks`] (the world animation record) instead.
    pub fn record_clock(&self, index: usize, authority_tick: u32) -> Option<(u8, u32)> {
        if index >= self.groups.len() {
            return None;
        }
        Some(match self.placed_record.get(index).copied().unwrap_or((0, 0)) {
            (1, elapsed) => (1, authority_tick.wrapping_sub(elapsed)),
            (2, ticks) => (2, ticks),
            _ => (0, 0),
        })
    }

    /// Marks the groups whose clocks the Space record may send
    /// ([`Self::record_clock`]): applied in the groups' order, each object a
    /// group binds must end placed by the group that placed it last this
    /// tick, so that group is the group itself, or a later one sent too; an
    /// earlier group with `disable_hierarchies` also cannot precede a later
    /// group with `disable_hierarchies = false` on the same object, because
    /// old clients never clear that flag.
    fn mark_followable(&mut self) {
        for index in (0..self.groups.len()).rev() {
            let disables = self.groups[index].disable_hierarchies;
            let followable = self.groups[index].bindings.iter().all(|b| {
                let by = self.placed_by[b.object_index];
                by == index
                    || (by != usize::MAX
                        && by > index
                        && self.followable[by]
                        && (!disables || self.groups[by].disable_hierarchies))
            });
            self.followable[index] = followable;
        }
    }

    /// Places every object as the Space record's `(state, origin)` group
    /// clocks (in the groups' order) put them at `authority_tick`, and at the
    /// tick before in `prev_matrix`: the record's clocks in the order
    /// [`Self::clocks_from_space_record`] gives, then [`Self::sync_from_applied`].
    pub fn sync_from_clocks(
        &mut self,
        clocks: &[(u8, u32)],
        authority_tick: u32,
        collision: Option<&mut CollisionState>,
    ) {
        let mut applied = std::mem::take(&mut self.record_scratch);
        Self::clocks_from_space_record(clocks, &mut applied);
        self.sync_from_applied(&applied, authority_tick, collision);
        self.record_scratch = applied;
    }

    /// Places every object as `clocks` (from [`Self::applied_clocks`], in
    /// the order they apply) put them at `authority_tick`, and at the tick
    /// before in `prev_matrix` (drawing interpolates between them), with the
    /// same clip and hierarchy math as the server's step; moves the objects'
    /// moving bodies in `collision` with them.
    pub fn sync_from_applied(
        &mut self,
        clocks: &[(u16, u8, u32)],
        authority_tick: u32,
        collision: Option<&mut CollisionState>,
    ) {
        self.sim_tick = authority_tick;
        if self.objects.is_empty() || self.groups.is_empty() {
            return;
        }
        self.pose_from_clocks(clocks, f64::from(authority_tick.wrapping_sub(1)));
        for obj in &mut self.objects {
            obj.prev_matrix = obj.live_matrix;
        }
        self.pose_from_clocks(clocks, f64::from(authority_tick));
        if let Some(collision) = collision {
            self.move_bodies(collision);
        }
    }

    /// Moves every object's moving collision bodies to where it now stands,
    /// the ones no group placed this tick (back where they were placed)
    /// included. A body already there is left alone, so a prop that never
    /// moves costs a comparison. Never bumps `fixed_version`.
    fn move_bodies(&self, collision: &mut CollisionState) {
        for obj in &self.objects {
            for &(kernel, local_bounds) in obj.bodies.iter().flatten() {
                if let Some(body) = collision.bodies.get_mut(kernel as usize) {
                    if body.moving && body.matrix != obj.live_matrix {
                        body.bounds = box_apply_matrix4(&local_bounds, &obj.live_matrix);
                        body.matrix = obj.live_matrix;
                        body.inverse = obj.live_inverse;
                    }
                }
            }
        }
    }

    /// Starts or restarts a named animation group.
    pub fn play_group(&mut self, name: &str) -> bool {
        if let Some(g) = self.groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(name)) {
            g.active = true;
            g.paused = false;
            true
        } else {
            false
        }
    }

    /// Pauses or resumes a named animation group.
    pub fn set_group_paused(&mut self, name: &str, paused: bool) -> bool {
        if let Some(g) = self.groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(name)) {
            g.paused = paused;
            true
        } else {
            false
        }
    }

    /// Pauses a named animation group (`PauseAnimationGroup`).
    pub fn pause_group(&mut self, name: &str) -> bool {
        self.set_group_paused(name, true)
    }

    /// Looks up the live world matrix of an animated object by script name.
    pub fn live_matrix_of(&self, name: &str) -> Option<[f64; 16]> {
        self.objects
            .iter()
            .find(|o| o.name.eq_ignore_ascii_case(name))
            .map(|o| o.live_matrix)
    }

    /// Returns `(prev_matrix, live_matrix)` for placed prop `prop_instance` so
    /// the drawing layer can interpolate between consecutive fixed 60 Hz ticks
    /// without running a second clock.
    pub fn transform_pair_for_instance(
        &self,
        prop_instance: usize,
    ) -> Option<([f64; 16], [f64; 16])> {
        self.objects
            .iter()
            .find(|o| o.prop_instance == prop_instance)
            .map(|o| (o.prev_matrix, o.live_matrix))
    }

    /// Returns an interpolated column-major world matrix for `prop_instance`
    /// at render fraction `alpha` in `[0.0, 1.0]` between `prev_matrix` and
    /// `live_matrix`.
    pub fn interpolated_matrix(&self, prop_instance: usize, alpha: f64) -> Option<[f64; 16]> {
        let (prev, live) = self.transform_pair_for_instance(prop_instance)?;
        Some(interpolate_transform(prev, live, alpha))
    }

    /// Advances active world animation groups by one fixed 60 Hz simulation
    /// tick (`elapsed_ticks * SPACE_FIXED_DT`, independent of caller `dt`),
    /// snapshots `prev_matrix` for drawing interpolation, and updates all bound
    /// `moving` collision bodies in `collision`. Allocates nothing.
    pub fn step(&mut self, _dt: f64, collision: &mut CollisionState) {
        self.sim_tick = self.sim_tick.saturating_add(1);
        if self.objects.is_empty() || self.groups.is_empty() {
            return;
        }
        // Each tick places every object afresh from where it was placed, as a
        // client joining at this tick does from the clocks alone
        // (`pose_from_clocks`): an object no group places this tick (a
        // hierarchy child whose parent a group moves with the hierarchy off)
        // stands where it was placed, on the server as on the client.
        for obj in &mut self.objects {
            obj.prev_matrix = obj.live_matrix;
            obj.live_matrix = obj.base_matrix;
            obj.live_inverse = obj.base_inverse;
        }
        self.hierarchy_disabled.fill(false);
        self.touched.fill(false);
        self.placed_by.fill(usize::MAX);

        // The game's rule: each frame only the playing groups place their
        // objects, in the groups' own order, and a paused group places
        // nothing, so an object stands where the group that placed it last
        // left it. Placing afresh, the paused groups that ever placed
        // anything go first, each where it last placed its objects, the
        // earliest placed first, then the playing ones in their order.
        self.paused_order.clear();
        let groups = &self.groups;
        self.paused_order.extend((0..groups.len()).filter(|&i| groups[i].active && groups[i].paused && groups[i].applied_at != 0));
        self.paused_order.sort_unstable_by_key(|&i| (groups[i].applied_at, i));
        for at in 0..self.paused_order.len() {
            let index = self.paused_order[at];
            let t = f64::from(self.groups[index].applied_ticks) * SPACE_FIXED_DT;
            self.apply_group(index, t);
        }
        let tick = self.sim_tick;
        for index in 0..self.groups.len() {
            let group = &mut self.groups[index];
            if !group.active || group.paused {
                continue;
            }
            group.elapsed_ticks = group.elapsed_ticks.saturating_add(1);
            group.time_s = f64::from(group.elapsed_ticks) * SPACE_FIXED_DT;
            (group.applied_ticks, group.applied_at) = (group.elapsed_ticks, tick);
            let t = group.time_s;
            self.apply_group(index, t);
        }
        self.mark_followable();
        // What this tick placed is what the tick publishes, whatever its
        // tail (where a mission's calls run) does to the groups after: the
        // calls show in the next step and its publication together.
        self.placed.clear();
        self.placed_record.clear();
        self.placed_record.resize(self.groups.len(), (0, 0));
        for at in 0..self.paused_order.len() {
            let index = self.paused_order[at];
            let ticks = self.groups[index].applied_ticks;
            self.placed.push((u16::try_from(index).unwrap_or(u16::MAX), 2, ticks));
            self.placed_record[index] = (2, ticks);
        }
        for (index, group) in self.groups.iter().enumerate() {
            if group.active && !group.paused {
                self.placed.push((u16::try_from(index).unwrap_or(u16::MAX), 1, group.elapsed_ticks));
                self.placed_record[index] = (1, group.elapsed_ticks);
            }
        }
        for (record, &followable) in self.placed_record.iter_mut().zip(&self.followable) {
            if !followable {
                *record = (0, 0);
            }
        }
        self.propagate_hierarchies();
        self.move_bodies(collision);
    }

    /// Places every object group `index` binds at time `t` of its clip.
    fn apply_group(&mut self, index: usize, t: f64) {
        let group = &self.groups[index];
        for binding in &group.bindings {
            let clip = &self.clips[binding.clip_index];
            let (pos, rot) = sample_clip_deterministic(clip, t);
            let q = euler_xyz_quaternion(rot);
            let mut local_delta = Matrix4::default();
            local_delta.compose(
                &Vector3::new(pos[0], pos[1], pos[2]),
                &q,
                &Vector3::new(1.0, 1.0, 1.0),
            );
            let obj = &mut self.objects[binding.object_index];
            let base = Matrix4 { elements: obj.base_matrix };
            let mut live = Matrix4::default();
            live.multiply_matrices(&base, &local_delta);
            let mut inv = live;
            inv.invert();
            obj.live_matrix = live.elements;
            obj.live_inverse = inv.elements;
            self.touched[binding.object_index] = true;
            self.placed_by[binding.object_index] = index;
            self.hierarchy_disabled[binding.object_index] = group.disable_hierarchies;
        }
    }

    /// Carries parent motion to hierarchy children:
    /// child_world(t) = parent_world(t) * inverse(parent_base) * child_base.
    fn propagate_hierarchies(&mut self) {
        for h in &self.hierarchies {
            if self.hierarchy_disabled[h.parent_index] || !self.touched[h.parent_index] {
                continue;
            }
            let parent_live = Matrix4 { elements: self.objects[h.parent_index].live_matrix };
            let parent_base_inv = Matrix4 { elements: self.objects[h.parent_index].base_inverse };
            let mut parent_delta = Matrix4::default();
            parent_delta.multiply_matrices(&parent_live, &parent_base_inv);

            for &child_idx in &h.children {
                let child_base = Matrix4 { elements: self.objects[child_idx].base_matrix };
                let mut child_live = Matrix4::default();
                child_live.multiply_matrices(&parent_delta, &child_base);
                let mut child_inv = child_live;
                child_inv.invert();
                self.objects[child_idx].live_matrix = child_live.elements;
                self.objects[child_idx].live_inverse = child_inv.elements;
                self.touched[child_idx] = true;
            }
        }
    }

    /// The groups' names, in their own order (the clocks' group numbers).
    pub fn group_names(&self) -> impl Iterator<Item = &str> {
        self.groups.iter().map(|g| g.name.as_str())
    }

    fn group_named(&self, name: &str) -> Option<usize> {
        self.groups.iter().position(|g| g.name.eq_ignore_ascii_case(name))
    }

    /// A mission's `PlayAnimation`: the group plays on from where it stands
    /// (its start, or where a pause or rewind left it). False for a name the
    /// world has no group of.
    pub fn script_play(&mut self, name: &str) -> bool {
        let Some(index) = self.group_named(name) else { return false };
        let group = &mut self.groups[index];
        group.active = true;
        group.paused = false;
        true
    }

    /// A mission's `PauseAnimation`: a playing group stops where it stands
    /// and keeps its objects there; a group that never played stays off.
    pub fn script_pause(&mut self, name: &str) -> bool {
        let Some(index) = self.group_named(name) else { return false };
        let group = &mut self.groups[index];
        if group.active {
            group.paused = true;
        }
        true
    }

    /// A mission's `RewindAnimation`: the group goes back to the start of its
    /// clips, playing or not; a paused group leaves its objects where they
    /// stand until it plays again.
    pub fn script_rewind(&mut self, name: &str) -> bool {
        let Some(index) = self.group_named(name) else { return false };
        let group = &mut self.groups[index];
        group.elapsed_ticks = 0;
        group.time_s = 0.0;
        true
    }

    /// The clocks of the groups the last step placed objects with, `(group,
    /// state, origin)` at `authority_tick` (the tick that step made), in the
    /// order it applied them: the paused ones, the earliest to have placed
    /// their objects first, then the playing ones in the groups' order (a
    /// group that placed nothing is left out; none before a step). A call
    /// made after the step (the tick's tail) shows in the next one.
    pub fn applied_clocks(&self, authority_tick: u32, out: &mut Vec<(u16, u8, u32)>) {
        out.clear();
        out.extend(self.placed.iter().map(|&(group, state, ticks)| match state {
            1 => (group, 1, authority_tick.wrapping_sub(ticks)),
            _ => (group, state, ticks),
        }));
    }

    /// Places every object as `clocks` (from [`Self::applied_clocks`]) put
    /// them at `tick`, which may lie between ticks (drawing): each group at
    /// its time in the clocks' order (the order the server applies them
    /// in), then the hierarchies. An object no group moves stands where it
    /// was placed. Touches no collision; groups past the runtime's own are
    /// ignored.
    pub fn pose_from_clocks(&mut self, clocks: &[(u16, u8, u32)], tick: f64) {
        self.hierarchy_disabled.fill(false);
        self.touched.fill(false);
        for obj in &mut self.objects {
            obj.live_matrix = obj.base_matrix;
            obj.live_inverse = obj.base_inverse;
        }
        for &(index, state, origin) in clocks {
            let index = usize::from(index);
            if index >= self.groups.len() {
                continue;
            }
            let ticks = if state == 1 { since(tick, origin) } else { f64::from(origin) };
            self.apply_group(index, ticks * SPACE_FIXED_DT);
        }
        self.propagate_hierarchies();
    }

    /// The clocks of the Space record (`(state, origin)` per group, in the
    /// groups' order) as [`Self::applied_clocks`] gives them.
    pub fn clocks_from_space_record(record: &[(u8, u32)], out: &mut Vec<(u16, u8, u32)>) {
        out.clear();
        for wanted in [2, 1] {
            out.extend(record.iter().enumerate().filter(|(_, (state, _))| *state == wanted).map(|(index, &(state, origin))| (index as u16, state, origin)));
        }
    }

    /// The clocks of a battle whose server sends none: the groups on from the
    /// start play from tick 0, in the groups' own order.
    pub fn default_clocks(&self, out: &mut Vec<(u16, u8, u32)>) {
        out.clear();
        out.extend(self.groups.iter().enumerate().filter(|(_, g)| g.active && !g.paused).map(|(index, _)| (index as u16, 1, 0)));
    }

    /// Mixes all animated object live matrices into an FNV-1a digest.
    pub fn mix_digest(&self, hash: Wide) -> Wide {
        let mut m = Fnv::new(hash);
        for g in &self.groups {
            m.small(g.active);
            m.small(g.paused);
            m.small(g.elapsed_ticks);
            m.bits(g.time_s);
        }
        for obj in &self.objects {
            for &word in obj.live_matrix.iter().chain(&obj.prev_matrix) {
                m.bits(word);
            }
        }
        m.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::{CollisionOwner, Ray};
    use bfe_content::bvh::{build as build_bvh, Positions};
    use bfe_content::install::CollisionKernel;
    use bfe_content::world_anim::WorldAnimKey;

    #[test]
    fn orbiting_frigate_moves_collision_body_deterministically() {
        let clip = WorldAnimClip {
            name: "orbit".into(),
            duration: 10.0,
            looping: true,
            local_translation: true,
            positions: vec![
                WorldAnimKey { time: 0.0, value: [0.0, 0.0, 0.0], kind: 1, tangents: [0.0; 6] },
                WorldAnimKey { time: 10.0, value: [100.0, 0.0, 0.0], kind: 1, tangents: [0.0; 6] },
            ],
            rotations: vec![
                WorldAnimKey { time: 0.0, value: [0.0, 0.0, 0.0], kind: 1, tangents: [0.0; 6] },
                WorldAnimKey { time: 10.0, value: [0.0, 0.0, 0.0], kind: 1, tangents: [0.0; 6] },
            ],
        };
        let anims = WorldAnimations {
            clips: vec![clip],
            groups: vec![bfe_content::world_anim::WorldAnimGroup {
                name: "frig_loop".into(),
                default_on: true,
                stop_when_controlled: false,
                disable_hierarchies: false,
                bindings: vec![bfe_content::world_anim::WorldAnimBinding {
                    clip: "orbit".into(),
                    object: "orbit_frigate_a".into(),
                }],
            }],
            hierarchies: vec![],
        };

        // Create a 2m cube as a moving collision body at (0, 0, 0).
        let positions: Vec<f32> = vec![
            -1.0, -1.0, -1.0,  1.0, -1.0, -1.0,  1.0,  1.0, -1.0, -1.0,  1.0, -1.0,
            -1.0, -1.0,  1.0,  1.0, -1.0,  1.0,  1.0,  1.0,  1.0, -1.0,  1.0,  1.0,
        ];
        let indices: Vec<u32> = vec![
            0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6,
            0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3,
            0, 3, 7, 0, 7, 4, 1, 5, 6, 1, 6, 2,
        ];
        let mut coll = CollisionOwner::new();
        let pos_id = coll.positions(&positions);
        let bvh = build_bvh(Positions::F32(&positions), &indices);
        let tree = coll.tree(pos_id, &indices, &bvh);
        let empty_bvh = build_bvh(Positions::F32(&[]), &[]);
        let empty_pos = coll.positions(&[]);
        let empty_tree = coll.tree(empty_pos, &[], &empty_bvh);
        let world_id = coll.world_new(empty_tree, -1, -1) as usize;
        let body = coll.body_new(tree, 1) as u32;
        coll.state.worlds[world_id].order.push(body);
        coll.state.worlds[world_id].version += 1;

        let local_bounds = [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        let id_mat = Matrix4::default().elements;
        let obj = AnimatedObject {
            name: "orbit_frigate_a".into(),
            prop_instance: 0,
            base_matrix: id_mat,
            base_inverse: id_mat,
            prev_matrix: id_mat,
            live_matrix: id_mat,
            live_inverse: id_mat,
            bodies: [Some((body, local_bounds)), None, None],
        };
        let mut runtime = SpaceWorldAnims::build(&anims, vec![obj]);
        let fixed_before = coll.state.fixed_version;

        // Step 300 ticks at 60 Hz (5.0 s -> moved +50 m along +X).
        for _ in 0..300 {
            runtime.step(1.0 / 60.0, &mut coll.state);
        }
        // Moving body updates must never trigger fixed broadphase rebuilds.
        assert_eq!(coll.state.fixed_version, fixed_before);
        let live = runtime.live_matrix_of("orbit_frigate_a").unwrap();
        assert!((live[12] - 50.0).abs() < 1e-9, "expected x=50, got {}", live[12]);
        // Drawing interpolation uses the previous and current simulation tick matrices.
        let (prev_m, live_m) = runtime.transform_pair_for_instance(0).unwrap();
        assert!((prev_m[12] - (299.0 / 6.0)).abs() < 1e-9);
        assert!((live_m[12] - 50.0).abs() < 1e-9);
        let mid_m = runtime.interpolated_matrix(0, 0.5).unwrap();
        assert!((mid_m[12] - 0.5 * (prev_m[12] + live_m[12])).abs() < 1e-9);

        // Ray at old origin misses; ray at x=50 hits the moving frigate.
        let candidates = [0u32];
        let enabled = [1u8];
        let ray_old = Ray { ox: 0.0, oy: 10.0, oz: 0.0, dx: 0.0, dy: -1.0, dz: 0.0 };
        let (code_old, _) = crate::collision::world_cast_ray_in(&mut coll.state, world_id, &ray_old, 20.0, 0.0, &candidates, &enabled);
        assert_eq!(code_old, crate::collision::MISS);

        let ray_new = Ray { ox: 50.0, oy: 10.0, oz: 0.0, dx: 0.0, dy: -1.0, dz: 0.0 };
        let (code_new, hit) = crate::collision::world_cast_ray_in(&mut coll.state, world_id, &ray_new, 20.0, 0.0, &candidates, &enabled);
        assert_eq!(code_new, body as i32);
        assert!((hit.py - 1.0).abs() < 1e-6);
    }

    fn key3(time: f64, value: [f64; 3]) -> WorldAnimKey {
        WorldAnimKey { time, value, kind: 1, tangents: [0.0; 6] }
    }

    fn placed(name: &str, prop_instance: usize, bodies: [Option<(u32, Bounds)>; 3]) -> AnimatedObject {
        let id = Matrix4::default().elements;
        AnimatedObject { name: name.into(), prop_instance, base_matrix: id, base_inverse: id, prev_matrix: id,
            live_matrix: id, live_inverse: id, bodies }
    }

    /// A 2 m moving cube body in a fresh collision world.
    fn cube(coll: &mut CollisionOwner) -> u32 {
        let positions: Vec<f32> = vec![
            -1.0, -1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 1.0, -1.0,
            -1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0, 1.0, 1.0, -1.0, 1.0, 1.0,
        ];
        let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3, 0, 3, 7, 0, 7, 4, 1, 5, 6, 1, 6, 2];
        let pos_id = coll.positions(&positions);
        let bvh = build_bvh(Positions::F32(&positions), &indices);
        let tree = coll.tree(pos_id, &indices, &bvh);
        coll.body_new(tree, 1) as u32
    }

    const CUBE: Bounds = [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

    /// A crane as a map's world may have one: `carry` slides its arm 10 m
    /// along x over a second and the arm's hook goes with it (a hierarchy);
    /// `swing` lifts the arm 5 m and turns the hierarchy off while it does.
    fn crane(arm: Option<u32>, hook: Option<u32>) -> SpaceWorldAnims {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimGroup, WorldAnimHierarchy};
        let clip = |name: &str, to: [f64; 3]| WorldAnimClip { name: name.into(), duration: 1.0, looping: false, local_translation: false,
            positions: vec![key3(0.0, [0.0; 3]), key3(1.0, to)], rotations: vec![key3(0.0, [0.0; 3])] };
        let group = |name: &str, clip: &str, disable_hierarchies: bool| WorldAnimGroup { name: name.into(), default_on: false,
            stop_when_controlled: false, disable_hierarchies, bindings: vec![WorldAnimBinding { clip: clip.into(), object: "arm".into() }] };
        let anims = WorldAnimations {
            clips: vec![clip("slide", [10.0, 0.0, 0.0]), clip("lift", [0.0, 5.0, 0.0])],
            groups: vec![group("carry", "slide", false), group("swing", "lift", true)],
            hierarchies: vec![WorldAnimHierarchy { parent: "arm".into(), children: vec!["hook".into()] }],
        };
        let bodies = |body: Option<u32>| [body.map(|b| (b, CUBE)), None, None];
        SpaceWorldAnims::build(&anims, vec![placed("arm", 0, bodies(arm)), placed("hook", 1, bodies(hook))])
    }

    // A group that turns the hierarchy off leaves the hook where a client
    // joining then places it, and its body with it (review finding 7).
    #[test]
    fn a_server_and_a_joining_client_agree_when_a_group_turns_a_hierarchy_off() {
        let mut coll = CollisionOwner::new();
        let (arm, hook) = (cube(&mut coll), cube(&mut coll));
        let mut server = crane(Some(arm), Some(hook));
        server.script_play("carry");
        for _ in 0..90 {
            server.step(1.0 / 60.0, &mut coll.state);
        }
        assert_eq!(server.live_matrix_of("hook").unwrap()[12], 10.0, "the hook went with the arm");
        server.script_pause("carry");
        server.script_play("swing");
        let mut clocks = Vec::new();
        for tick in 91..=150u32 {
            server.step(1.0 / 60.0, &mut coll.state);
            server.applied_clocks(tick, &mut clocks);
            let mut client = crane(None, None);
            client.pose_from_clocks(&clocks, f64::from(tick));
            for name in ["arm", "hook"] {
                assert_eq!(client.live_matrix_of(name), server.live_matrix_of(name), "{name} at tick {tick}");
            }
            assert_eq!(coll.state.bodies[hook as usize].matrix, server.live_matrix_of("hook").unwrap(), "the hook's body at tick {tick}");
        }
    }

    // A client told a group stopped puts its objects' bodies back where they
    // were placed (review finding 7).
    #[test]
    fn a_client_puts_a_body_back_when_its_group_stops() {
        let mut coll = CollisionOwner::new();
        let arm = cube(&mut coll);
        let mut client = crane(Some(arm), None);
        client.sync_from_clocks(&[(1, 0), (0, 0)], 60, Some(&mut coll.state));
        assert_eq!(coll.state.bodies[arm as usize].matrix[12], 10.0);
        client.sync_from_clocks(&[(0, 0), (0, 0)], 61, Some(&mut coll.state));
        assert_eq!(client.live_matrix_of("arm"), Some(Matrix4::default().elements));
        assert_eq!(coll.state.bodies[arm as usize].matrix, Matrix4::default().elements, "the body stayed where the group left it");
    }

    /// A bridge as the Death Star's: `open` and `close` move both halves;
    /// `lamp` sways a lamp and the left half (a map that shares an object
    /// between groups binding different sets).
    fn bridge(bodies: [Option<u32>; 3]) -> SpaceWorldAnims {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimGroup};
        let clip = |name: &str, from: [f64; 3], to: [f64; 3]| WorldAnimClip { name: name.into(), duration: 2.0, looping: false,
            local_translation: false, positions: vec![key3(0.0, from), key3(2.0, to)], rotations: vec![key3(0.0, [0.0; 3])] };
        let group = |name: &str, clip: &str, objects: &[&str]| WorldAnimGroup { name: name.into(), default_on: false,
            stop_when_controlled: false, disable_hierarchies: false,
            bindings: objects.iter().map(|o| WorldAnimBinding { clip: clip.into(), object: (*o).into() }).collect() };
        let anims = WorldAnimations {
            clips: vec![clip("extend", [-4.0, 0.0, 0.0], [0.0; 3]), clip("retract", [0.0; 3], [-4.0, 0.0, 0.0]), clip("sway", [0.0; 3], [0.0, 1.0, 0.0])],
            groups: vec![group("open", "extend", &["left", "right"]), group("close", "retract", &["left", "right"]), group("lamp", "sway", &["lamp", "left"])],
            hierarchies: vec![],
        };
        let at = |body: Option<u32>| [body.map(|b| (b, CUBE)), None, None];
        SpaceWorldAnims::build(&anims, vec![placed("left", 0, at(bodies[0])), placed("right", 1, at(bodies[1])), placed("lamp", 2, at(bodies[2]))])
    }

    // The engine's phases on a tick: the animation step, then the tick's tail
    // (where a mission's PlayAnimation, PauseAnimation and RewindAnimation
    // run), then what is published. On the review's partly overlapping groups
    // (the lamp shares the left half with the bridge), every tick:
    // - a client of this build, placing from the world animation record,
    //   puts every object and its body where the server has them;
    // - a client released before (index order, paused or playing alike, from
    //   the Space record) shows each object where the server has it or where
    //   it was placed, never where a group the server no longer applies to it
    //   would put it.
    // A call in the tail shows on the wire and in the simulation on the same
    // (the next) tick (review 2, blockers 1 and 2).
    #[test]
    fn what_a_tick_publishes_places_every_client_as_the_server_whatever_the_tail_calls() {
        let mut server_coll = CollisionOwner::new();
        let server_bodies = [cube(&mut server_coll), cube(&mut server_coll), cube(&mut server_coll)];
        let mut server = bridge(server_bodies.map(Some));
        let mut client_coll = CollisionOwner::new();
        let client_bodies = [cube(&mut client_coll), cube(&mut client_coll), cube(&mut client_coll)];
        let mut client = bridge(client_bodies.map(Some));
        let calls: &[(u32, &[(&str, char)])] = &[
            (10, &[("close", 'p')]),
            (70, &[("close", 'z'), ("open", 'r'), ("open", 'p')]),
            (190, &[("lamp", 'p')]),
            (250, &[("lamp", 'z'), ("open", 'r'), ("open", 'p')]),
            (310, &[("open", 'z'), ("close", 'r'), ("close", 'p')]),
            (311, &[("close", 'z'), ("lamp", 'r'), ("lamp", 'p')]),
        ];
        let (mut applied, mut shown_old) = (Vec::new(), 0u32);
        for tick in 1..=420u32 {
            server.step(1.0 / 60.0, &mut server_coll.state);
            for (_, made) in calls.iter().filter(|(at, _)| *at == tick) {
                for &(group, call) in made.iter() {
                    match call {
                        'p' => assert!(server.script_play(group)),
                        'z' => assert!(server.script_pause(group)),
                        _ => assert!(server.script_rewind(group)),
                    }
                }
            }
            // Published at this tick.
            server.applied_clocks(tick, &mut applied);
            let record: Vec<(u8, u32)> = (0..3).map(|g| server.record_clock(g, tick).unwrap()).collect();
            client.sync_from_applied(&applied, tick, Some(&mut client_coll.state));
            let mut old = bridge([None; 3]);
            let in_order: Vec<(u16, u8, u32)> = record.iter().enumerate().filter(|(_, c)| c.0 != 0).map(|(g, &(s, o))| (g as u16, s, o)).collect();
            old.pose_from_clocks(&in_order, f64::from(tick));
            for (at, name) in ["left", "right", "lamp"].into_iter().enumerate() {
                let held = server.live_matrix_of(name).unwrap();
                assert_eq!(client.live_matrix_of(name).unwrap(), held, "{name} at tick {tick}");
                assert_eq!(client_coll.state.bodies[client_bodies[at] as usize].matrix,
                    server_coll.state.bodies[server_bodies[at] as usize].matrix, "{name}'s body at tick {tick}");
                let shown = old.live_matrix_of(name).unwrap();
                assert!(shown == held || shown == Matrix4::default().elements, "{name} at tick {tick}: an old client shows {shown:?} for {held:?}");
                shown_old += u32::from(shown == held);
            }
        }
        assert!(shown_old > 3 * 420 * 9 / 10, "an old client follows nearly every tick: {shown_old}");
    }

    #[test]
    fn world_animation_ticks_saturate_at_the_bound() {
        let key = |time: f64, x: f64| WorldAnimKey { time, value: [x, 0.0, 0.0], kind: 1, tangents: [0.0; 6] };
        let clip = WorldAnimClip {
            name: "slide".into(),
            duration: 10.0,
            looping: true,
            local_translation: true,
            positions: vec![key(0.0, 0.0), key(10.0, 10.0)],
            rotations: vec![key(0.0, 0.0), key(10.0, 0.0)],
        };
        let anims = WorldAnimations {
            clips: vec![clip],
            groups: vec![bfe_content::world_anim::WorldAnimGroup {
                name: "slider".into(),
                default_on: true,
                stop_when_controlled: false,
                disable_hierarchies: false,
                bindings: vec![bfe_content::world_anim::WorldAnimBinding { clip: "slide".into(), object: "slider_a".into() }],
            }],
            hierarchies: vec![],
        };
        let id_mat = Matrix4::default().elements;
        let obj = AnimatedObject {
            name: "slider_a".into(),
            prop_instance: 0,
            base_matrix: id_mat,
            base_inverse: id_mat,
            prev_matrix: id_mat,
            live_matrix: id_mat,
            live_inverse: id_mat,
            bodies: [None, None, None],
        };
        let mut runtime = SpaceWorldAnims::build(&anims, vec![obj]);
        runtime.sim_tick = u32::MAX - 2;
        runtime.groups[0].elapsed_ticks = u32::MAX - 2;
        let mut coll = CollisionOwner::new();
        for _ in 0..6 {
            runtime.step(1.0 / 60.0, &mut coll.state);
        }
        assert_eq!(runtime.sim_tick, u32::MAX);
        assert_eq!(runtime.groups[0].elapsed_ticks, u32::MAX);
        assert!(runtime.groups[0].time_s.is_finite());
    }

    // Non-blocker 5: a later playing group with `disable_hierarchies = false`
    // clears the flag left by a paused `disable_hierarchies = true` group, and
    // `mark_followable` omits the earlier disabling group from old Space records.
    #[test]
    fn a_later_group_clears_disable_hierarchies_and_old_clients_skip_the_earlier_group() {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimGroup, WorldAnimHierarchy};
        let clip = |name: &str, to: [f64; 3]| WorldAnimClip {
            name: name.into(),
            duration: 1.0,
            looping: false,
            local_translation: false,
            positions: vec![key3(0.0, [0.0; 3]), key3(1.0, to)],
            rotations: vec![key3(0.0, [0.0; 3])],
        };
        let group = |name: &str, clip: &str, disable_hierarchies: bool| WorldAnimGroup {
            name: name.into(),
            default_on: false,
            stop_when_controlled: false,
            disable_hierarchies,
            bindings: vec![WorldAnimBinding { clip: clip.into(), object: "arm".into() }],
        };
        // Group 0 disables hierarchies; group 1 keeps hierarchies on.
        let anims = WorldAnimations {
            clips: vec![clip("lift", [0.0, 5.0, 0.0]), clip("slide", [10.0, 0.0, 0.0])],
            groups: vec![group("swing", "lift", true), group("carry", "slide", false)],
            hierarchies: vec![WorldAnimHierarchy { parent: "arm".into(), children: vec!["hook".into()] }],
        };
        let mut coll = CollisionOwner::new();
        let mut server = SpaceWorldAnims::build(&anims, vec![placed("arm", 0, [None; 3]), placed("hook", 1, [None; 3])]);
        server.script_play("swing");
        for _ in 0..60 {
            server.step(1.0 / 60.0, &mut coll.state);
        }
        assert_eq!(server.live_matrix_of("hook").unwrap()[12], 0.0, "hierarchy disabled while swing plays");
        server.script_pause("swing");
        server.script_play("carry");
        for _ in 0..60 {
            server.step(1.0 / 60.0, &mut coll.state);
        }
        assert_eq!(server.live_matrix_of("arm").unwrap()[12], 10.0);
        assert_eq!(server.live_matrix_of("hook").unwrap()[12], 10.0, "carry clears disable_hierarchies so hook follows arm");
        let mut clocks = Vec::new();
        server.applied_clocks(120, &mut clocks);
        let mut client = SpaceWorldAnims::build(&anims, vec![placed("arm", 0, [None; 3]), placed("hook", 1, [None; 3])]);
        client.pose_from_clocks(&clocks, 120.0);
        assert_eq!(client.live_matrix_of("hook").unwrap()[12], 10.0, "new client clears disable_hierarchies too");
        // Old Space record omits group 0 (`swing`, disable_hierarchies = true) because
        // group 1 (`carry`, disable_hierarchies = false) owns `arm`.
        assert_eq!(server.record_clock(0, 120), Some((0, 0)));
        assert_eq!(server.record_clock(1, 120), Some((1, 60)));
    }

    // Non-blocker 6: wrapped u32 origins and tick-0 previous poses use one
    // consistent signed modular arithmetic rule in pose_from_clocks and sync_from_applied.
    #[test]
    fn clock_elapsed_time_stays_consistent_across_tick_wrap_and_before_origin() {
        let mut client = crane(None, None);
        // Group 0 (`carry`, +10 m over 60 ticks) started at origin = u32::MAX - 5.
        let origin = u32::MAX - 5;
        client.sync_from_applied(&[(0, 1, origin)], 0, None);
        let (prev, now) = client.transform_pair_for_instance(0).unwrap();
        assert!((prev[12] - 10.0 * (5.0 / 60.0)).abs() < 1e-9, "prev at u32::MAX is 5 ticks: {}", prev[12]);
        assert!((now[12] - 10.0 * (6.0 / 60.0)).abs() < 1e-9, "now at 0 is 6 ticks: {}", now[12]);
        client.pose_from_clocks(&[(0, 1, origin)], 0.5);
        assert!((client.live_matrix_of("arm").unwrap()[12] - 10.0 * (6.5 / 60.0)).abs() < 1e-9);
        // Origin at tick 0 evaluated at tick 0: tick before (u32::MAX) clamps to 0, not 4 billion.
        client.sync_from_applied(&[(0, 1, 0)], 0, None);
        let (prev0, now0) = client.transform_pair_for_instance(0).unwrap();
        assert_eq!(prev0[12], 0.0);
        assert_eq!(now0[12], 0.0);
    }

    // Finding 12: zero-length clips and singular (zero-determinant) base
    // matrices stay finite and NaN-free across stepping and hierarchy propagation.
    #[test]
    fn zero_length_clips_and_singular_base_matrices_stay_finite_and_nan_free() {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimGroup, WorldAnimHierarchy};
        let anims = WorldAnimations {
            clips: vec![WorldAnimClip {
                name: "instant".into(),
                duration: 0.0,
                looping: true,
                local_translation: true,
                positions: vec![key3(0.0, [3.0, 0.0, 0.0])],
                rotations: vec![key3(0.0, [0.0; 3])],
            }],
            groups: vec![WorldAnimGroup {
                name: "g".into(),
                default_on: true,
                stop_when_controlled: false,
                disable_hierarchies: false,
                bindings: vec![WorldAnimBinding { clip: "instant".into(), object: "parent".into() }],
            }],
            hierarchies: vec![WorldAnimHierarchy { parent: "parent".into(), children: vec!["child".into()] }],
        };
        let zero = [0.0; 16];
        let id = Matrix4::default().elements;
        let parent = AnimatedObject { name: "parent".into(), prop_instance: 0, base_matrix: zero, base_inverse: zero,
            prev_matrix: zero, live_matrix: zero, live_inverse: zero, bodies: [None; 3] };
        let child = AnimatedObject { name: "child".into(), prop_instance: 1, base_matrix: id, base_inverse: id,
            prev_matrix: id, live_matrix: id, live_inverse: id, bodies: [None; 3] };
        let mut runtime = SpaceWorldAnims::build(&anims, vec![parent, child]);
        let mut coll = CollisionOwner::new();
        for _ in 0..5 {
            runtime.step(1.0 / 60.0, &mut coll.state);
        }
        for name in ["parent", "child"] {
            let m = runtime.live_matrix_of(name).unwrap();
            assert!(m.iter().all(|v| v.is_finite()), "{name} matrix non-finite: {m:?}");
        }
    }
}
