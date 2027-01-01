//! The proximity doors of a 2005 battle on the ground (the corridors of Polis
//! Massa, the halls of Mustafar, the pod rooms of Kamino): each opens while a
//! soldier on foot stands within its `AnimationTrigger` reach of the trigger
//! node, and closes when none does, over its opening clip, unless `IsLocked`
//! keeps it shut. It is the rule the space battlefield's hangar doors follow,
//! and the door's collision body follows it the same way, so soldiers pass an
//! open door and the 2005 navigation, which plans through surveyed doors and
//! waits at a closed one, walks on once it clears. A 2004 battle and a space
//! battle have none of these.
use crate::space::SpaceDoor;
use crate::world::owner::World;

pub(crate) struct GroundDoors {
    doors: Vec<SpaceDoor>,
    collision_world: usize,
    /// Where each soldier on foot stands this tick, kept between ticks.
    feet: Vec<[f64; 3]>,
}

impl GroundDoors {
    /// The doors of a battle, each bound to its trigger and opening clip; None
    /// when the map places none.
    pub(crate) fn admit(
        world: &World,
        map: &bfe_content::map::MapAdmission,
        prop_kernels: &[(usize, u8, u32)],
        collision_world: usize,
        soldiers: usize,
    ) -> Result<Option<Box<Self>>, String> {
        let doors = templates(map, prop_kernels, &world.collision)?;
        if doors.is_empty() {
            return Ok(None);
        }
        Ok(Some(Box::new(Self { doors, collision_world, feet: Vec::with_capacity(soldiers) })))
    }

    pub(crate) fn len(&self) -> usize {
        self.doors.len()
    }

    pub(super) fn contains(&self, instance: usize) -> bool {
        self.doors.iter().any(|d| d.instance == instance)
    }

    pub(super) fn set_locked(&mut self, instance: usize, locked: bool,
        collision: &mut crate::collision::CollisionOwner, flags: &mut [u8]) -> bool {
        let Some(door) = self.doors.iter_mut().find(|d| d.instance == instance) else { return false };
        door.locked = locked;
        if locked { door.door_open = false; }
        door.sync_collision(collision, self.collision_world, flags);
        true
    }

    /// Would a soldier at this step open the shutter on this collision body?
    pub(crate) fn opens_at(&self, body: u32, feet: [f64; 3]) -> bool {
        self.doors.iter().any(|door| door.body == Some(body) && door.wants_open(&[feet]))
    }

    /// Each door's state this tick, as the space doors publish theirs.
    pub(crate) fn snapshots(&self) -> impl Iterator<Item = crate::space::SpaceDoorSnapshot> + '_ {
        self.doors.iter().map(SpaceDoor::snapshot)
    }

    /// One fixed tick: who stands near each door decides whether it opens.
    fn step(&mut self, world: &mut World, dt: f64) {
        self.feet.clear();
        for (_, unit) in world.sim.store.unit.iter() {
            if !unit.alive || unit.combat.dead || unit.removed || unit.seat.is_some() {
                continue;
            }
            self.feet.push(match &unit.soldier {
                crate::gen::UnitBody::Soldier(s) => s.position,
                crate::gen::UnitBody::Droideka(d) => d.position,
            });
        }
        for door in &mut self.doors {
            let was_blocked = door.passage_blocked();
            door.previous_fraction = door.open_fraction;
            door.prev_door_open = door.door_open;
            let want_open = door.wants_open(&self.feet);
            door.advance(want_open, dt);
            if was_blocked != door.passage_blocked() {
                door.sync_collision(&mut world.collision, self.collision_world, world.movement.flags_mut());
            }
            door.door_open = want_open;
        }
    }
}

/// A map's proximity doors, each bound to its trigger node, reach and opening
/// clip, with its collision body when `prop_kernels` names one (a client that
/// keeps its own collision passes none).
pub fn templates(
    map: &bfe_content::map::MapAdmission,
    prop_kernels: &[(usize, u8, u32)],
    collision: &crate::collision::CollisionOwner,
) -> Result<Vec<SpaceDoor>, String> {
    let mut doors = crate::space::objects::build_space_attachments_and_doors(
        &map.placed,
        &[],
        map.map_classes.as_ref(),
        None,
        prop_kernels,
        &[],
        collision,
    )
    .doors;
    if !doors.is_empty() {
        crate::space::door_animation::attach(&mut doors, crate::space::door_animation::load(map)?);
    }
    Ok(doors)
}

/// The tick's door step of a 2005 ground battle; nothing for any other.
pub(crate) fn step_in(world: &mut World, dt: f64) {
    let Some(mut doors) = world.battle.ground_doors.take() else { return };
    doors.step(world, dt);
    world.battle.ground_doors = Some(doors);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn panels(count: usize) -> Box<GroundDoors> {
        let doors = (0..count).map(|instance| SpaceDoor { id: instance, instance, ..door(false) }).collect();
        Box::new(GroundDoors { doors, collision_world: 0, feet: Vec::new() })
    }

    fn door(locked: bool) -> SpaceDoor {
        SpaceDoor {
            id: 0,
            instance: 0,
            name: "hatch".into(),
            class: "made_up_hatch".into(),
            body: None,
            matrix: [0.; 16],
            position: [10., 2., -4.],
            center: [10., 3., -4.],
            door_trigger_radius: 2.5,
            trigger_position: [10., 2., -4.],
            opening_clip: None,
            door_open: false,
            prev_door_open: false,
            previous_fraction: 0.,
            open_fraction: 0.,
            locked,
            collidable: true,
            visible: true,
        }
    }

    pub(crate) fn shutter(body: u32, at: [f64; 3], locked: bool) -> Box<GroundDoors> {
        let mut doors = panels(1);
        doors.doors[0].body = Some(body);
        doors.doors[0].trigger_position = at;
        doors.doors[0].locked = locked;
        doors
    }

    #[test]
    fn a_door_opens_while_a_soldier_stands_within_its_reach_and_closes_after() {
        let mut d = door(false);
        assert!(d.wants_open(&[[11.5, 2., -5.]]));
        assert!(!d.wants_open(&[[13.0, 2., -4.]]));
        assert!(!d.wants_open(&[]));
        // The provisional travel opens it in under half a second at 60 ticks a second.
        let mut ticks = 0;
        while d.passage_blocked() {
            d.advance(true, 1. / 60.);
            ticks += 1;
        }
        assert!(ticks > 1 && ticks <= 30, "{ticks}");
        for _ in 0..60 {
            d.advance(true, 1. / 60.);
        }
        assert_eq!(d.open_fraction, 1.0);
        for _ in 0..60 {
            d.advance(false, 1. / 60.);
        }
        assert_eq!(d.open_fraction, 0.0);
        assert!(d.passage_blocked());
    }

    #[test]
    fn a_locked_door_stays_shut_whoever_stands_by_it() {
        let d = door(true);
        assert!(!d.wants_open(&[[10., 2., -4.]]));
        assert!(d.passage_blocked());
        let mut open = door(true);
        open.open_fraction = 1.0;
        assert!(open.passage_blocked(), "a locked door blocks even when its panel stands open");
    }
}
