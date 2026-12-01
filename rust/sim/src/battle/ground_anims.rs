//! The world animations of a 2005 battle on the ground: the props its world
//! file animates (Utapau's fans, the Death Star's bridges and trash
//! compactor walls, Kashyyyk's sea gate, Mustafar's lava platform, Tantive
//! IV's engine turbines) and the groups that move them. The groups on from
//! the start play from the battle's first tick; the others wait for the
//! mission script's `PlayAnimation`, `PauseAnimation` and `RewindAnimation`.
//! Each tick places the props by the groups' clocks and moves their
//! collision bodies with them, so a soldier is blocked, pushed and carried
//! by a prop where it is drawn. The groups' clocks are part of the battle:
//! every client draws the props from them (`wire::world_anim`). A 2004
//! battle and a Space battle (its own runtime) have none.
use crate::space::world_anim::SpaceWorldAnims;
use crate::world::owner::World;

pub(crate) struct GroundAnims {
    pub(crate) anims: SpaceWorldAnims,
}

/// A mission script's call on an animation group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationCall {
    Play,
    Pause,
    Rewind,
}

impl GroundAnims {
    /// The world animations of a battle, bound to its props' collision
    /// bodies; None when the map animates nothing that is placed.
    pub(crate) fn admit(
        battle: &bfe_content::battle::Battle,
        prop_kernels: &[(usize, u8, u32)],
        prop_local_bounds: &[(u32, crate::collision::spheres::Bounds)],
    ) -> Option<Box<Self>> {
        let (anims, _) = crate::space::build_space_world_anims(battle, prop_kernels, prop_local_bounds);
        (!anims.is_empty()).then(|| Box::new(Self { anims }))
    }

    /// A mission's call by group name; false for a name the map has no group of.
    pub(crate) fn call(&mut self, name: &str, call: AnimationCall) -> bool {
        match call {
            AnimationCall::Play => self.anims.script_play(name),
            AnimationCall::Pause => self.anims.script_pause(name),
            AnimationCall::Rewind => self.anims.script_rewind(name),
        }
    }
}

impl crate::abi::context::Context {
    /// A local battle's world animation clocks at its current tick, as
    /// [`SpaceWorldAnims::applied_clocks`] gives them; `out` None for a
    /// battle with none. Keeps `out`'s storage.
    pub fn world_anim_clocks_into(&self, out: &mut Option<Vec<(u16, u8, u32)>>) -> Result<(), crate::abi::context::Error> {
        self.world(|w| match w.battle.ground_anims.as_deref() {
            Some(ground) => {
                let clocks = out.get_or_insert_with(|| Vec::with_capacity(64));
                ground.anims.applied_clocks(ground.anims.sim_tick, clocks);
            }
            None => *out = None,
        })
    }
}

/// The tick's world animation step of a 2005 ground battle; nothing for any other.
pub(crate) fn step_in(world: &mut World, dt: f64) {
    let Some(ground) = world.battle.ground_anims.as_mut() else { return };
    ground.anims.step(dt, &mut world.collision.state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::world_anim::AnimatedObject;
    use bfe_content::world_anim::{WorldAnimBinding, WorldAnimClip, WorldAnimGroup, WorldAnimKey, WorldAnimations};
    use three::Matrix4;

    fn key(time: f64, y: f64) -> WorldAnimKey {
        WorldAnimKey { time, value: [0.0, y, 0.0], kind: 1, tangents: [0.0; 6] }
    }
    fn group(name: &str, clip: &str) -> WorldAnimGroup {
        WorldAnimGroup { name: name.into(), default_on: false, stop_when_controlled: false, disable_hierarchies: false,
            bindings: vec![WorldAnimBinding { clip: clip.into(), object: "lavatrap".into() }] }
    }
    fn still() -> Vec<WorldAnimKey> { vec![WorldAnimKey { time: 0.0, value: [0.0; 3], kind: 1, tangents: [0.0; 6] }] }

    /// Mustafar's lava platform as its world file has it: `lava_bridge_raise`
    /// lifts it 7 m over 4 s, `lava_bridge_drop` lowers it over 3 s, both
    /// binding the one platform; the mission plays one after pausing the other.
    fn platform() -> SpaceWorldAnims {
        let anims = WorldAnimations {
            clips: vec![
                WorldAnimClip { name: "bridge_raise".into(), duration: 4.0, looping: false, local_translation: false,
                    positions: vec![key(0.0, -7.0), key(4.0, 0.0)], rotations: still() },
                WorldAnimClip { name: "bridge_drop".into(), duration: 3.0, looping: false, local_translation: false,
                    positions: vec![key(0.0, 0.0), key(3.0, -7.0)], rotations: still() },
            ],
            groups: vec![group("lava_bridge_raise", "bridge_raise"), group("lava_bridge_drop", "bridge_drop")],
            hierarchies: vec![],
        };
        let id = Matrix4::default().elements;
        let object = AnimatedObject { name: "LavaTrap".into(), prop_instance: 0, base_matrix: id, base_inverse: id,
            prev_matrix: id, live_matrix: id, live_inverse: id, bodies: [None; 3] };
        SpaceWorldAnims::build(&anims, vec![object])
    }

    fn height(anims: &SpaceWorldAnims) -> f64 { anims.live_matrix_of("lavatrap").unwrap()[13] }

    #[test]
    fn the_mission_raises_and_drops_the_platform_and_the_newer_group_places_it() {
        let mut ground = GroundAnims { anims: platform() };
        let mut collision = crate::collision::CollisionOwner::new();
        // Nothing plays until the mission says so: the platform stands where it was placed.
        for _ in 0..30 { ground.anims.step(1.0 / 60.0, &mut collision.state); }
        assert_eq!(height(&ground.anims), 0.0);
        // Mustafar's PlayAnimRise, names spelt as the script spells them.
        assert!(ground.call("LAVA_BRIDGE_DROP", AnimationCall::Pause));
        assert!(ground.call("lava_bridge_raise", AnimationCall::Rewind));
        assert!(ground.call("lava_bridge_raise", AnimationCall::Play));
        assert!(!ground.call("no_such_group", AnimationCall::Play));
        for _ in 0..120 { ground.anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&ground.anims) - -3.5).abs() < 1e-9, "half way up after 2 s: {}", height(&ground.anims));
        for _ in 0..300 { ground.anims.step(1.0 / 60.0, &mut collision.state); }
        assert!(height(&ground.anims).abs() < 1e-9, "risen and held at the top");
        // PlayAnimDrop: the drop group is newer, so it places the platform
        // although the paused raise group still binds it.
        ground.call("lava_bridge_raise", AnimationCall::Pause);
        ground.call("lava_bridge_drop", AnimationCall::Rewind);
        ground.call("lava_bridge_drop", AnimationCall::Play);
        for _ in 0..90 { ground.anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&ground.anims) - -3.5).abs() < 1e-9, "half way down after 1.5 s");
        for _ in 0..200 { ground.anims.step(1.0 / 60.0, &mut collision.state); }
        assert!((height(&ground.anims) - -7.0).abs() < 1e-9, "dropped and held at the bottom");
    }

    #[test]
    fn a_client_places_the_props_from_the_clocks_alone_at_any_tick() {
        // The server's runtime, stepped through the mission's calls, and a
        // client's, built cold from the same data, which knows only the
        // clocks the server sends at one tick (a client joining then).
        let mut server = platform();
        let mut collision = crate::collision::CollisionOwner::new();
        let mut clocks = Vec::new();
        for tick in 1..=900u32 {
            server.step(1.0 / 60.0, &mut collision.state);
            if tick == 200 {
                server.script_pause("lava_bridge_drop");
                server.script_rewind("lava_bridge_raise");
                server.script_play("lava_bridge_raise");
            }
            if tick == 500 {
                server.script_pause("lava_bridge_raise");
                server.script_rewind("lava_bridge_drop");
                server.script_play("lava_bridge_drop");
            }
            // A call takes effect on the next tick's step: the clocks of the
            // calls' own tick are compared one tick on.
            if tick % 50 == 7 || tick == 201 || tick == 501 {
                server.applied_clocks(tick, &mut clocks);
                let mut client = platform();
                client.pose_from_clocks(&clocks, f64::from(tick));
                assert_eq!(client.live_matrix_of("lavatrap"), server.live_matrix_of("lavatrap"), "tick {tick}");
            }
        }
        // Between ticks a client draws a place between the two.
        server.applied_clocks(900, &mut clocks);
        let mut client = platform();
        client.pose_from_clocks(&[(1, 1, 500)], 501.5);
        let mid = height(&client);
        client.pose_from_clocks(&[(1, 1, 500)], 501.0);
        let before = height(&client);
        client.pose_from_clocks(&[(1, 1, 500)], 502.0);
        assert!(before > mid && mid > height(&client));
        // A battle whose server sends no clocks: the groups on from the start, none here.
        let mut defaults = vec![(9, 9, 9)];
        platform().default_clocks(&mut defaults);
        assert!(defaults.is_empty());
    }
}
