//! An online 2005 battle on the ground: its proximity doors' states, worked out
//! each tick from the soldiers the receiver holds by the rule the server's
//! simulation follows (a door opens while a soldier on foot stands within its
//! trigger's reach). The door frames they go to are what the doors are drawn
//! from and what this client's own collision follows. A local battle takes the
//! states from its simulation instead.
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use bfe_sim::space::{SpaceDoor, SpaceDoorSnapshot};

pub(crate) struct GroundDoors {
    doors: Vec<SpaceDoor>,
    /// The last tick stepped.
    tick: Option<f64>,
    feet: Vec<[f64; 3]>,
    states: Vec<SpaceDoorSnapshot>,
}

impl GroundDoors {
    /// The doors of a 2005 battle on the ground; None for any other battle or
    /// a map without doors.
    pub(crate) fn admit(content: &bfe_content::content::Content) -> Result<Option<Box<Self>>, String> {
        let Some(swbf2) = content.battle.swbf2.as_ref().filter(|_| content.collision.has_terrain) else {
            return Ok(None);
        };
        let doors = bfe_sim::battle::ground_doors::templates(&swbf2.map_admission, &[], &bfe_sim::collision::CollisionOwner::new())?;
        if doors.is_empty() {
            return Ok(None);
        }
        let states = Vec::with_capacity(doors.len());
        Ok(Some(Box::new(Self { doors, tick: None, feet: Vec::with_capacity(64), states })))
    }

    /// A new battle epoch: every door shut, no tick stepped.
    pub(crate) fn reset(&mut self) {
        self.tick = None;
        for door in &mut self.doors {
            door.open_fraction = 0.;
            door.previous_fraction = 0.;
            door.door_open = false;
            door.prev_door_open = false;
        }
    }

    /// Step the doors up to `tick` from the soldiers in `rows`; the new states
    /// when the tick advanced. A gap of many ticks is stepped once per tick up
    /// to a second's worth, with the soldiers where they are now.
    pub(crate) fn step<'a>(&mut self, tick: f64, rows: impl Iterator<Item = &'a [f64; r::STRIDE]>) -> Option<&[SpaceDoorSnapshot]> {
        let steps = match self.tick {
            Some(last) if tick <= last => return None,
            Some(last) => (tick - last).min(60.) as u32,
            None => 1,
        };
        self.tick = Some(tick);
        self.feet.clear();
        for row in rows {
            let kind = row[r::KIND] as u32;
            if !matches!(kind, k::SOLDIER | k::DROIDEKA) || row[r::DEAD] != 0. || row[r::SEAT_PRESENT] != 0. {
                continue;
            }
            self.feet.push([row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]]);
        }
        for _ in 0..steps {
            for door in &mut self.doors {
                door.previous_fraction = door.open_fraction;
                let want_open = door.wants_open(&self.feet);
                door.advance(want_open, 1. / 60.);
                door.door_open = want_open;
            }
        }
        self.states.clear();
        self.states.extend(self.doors.iter().map(SpaceDoor::snapshot));
        Some(&self.states)
    }
}
