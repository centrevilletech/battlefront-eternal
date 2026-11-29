//! Encode the complete images a client really assembled against the previous image
//! in its file. Loss, reordering and the server's choice of ACK baseline stay local.
use super::{bounds::Capacity, buffered::Encoder, PositionBounds};
use crate::gen::{
    WireClass, WireEntry, WireField, WireMount, WireQuaternion, WireSlot, WireSnapshot,
    WireVelocity,
};
use bfe_presentation::{network::read::session::RecordedSnapshot, network_layout::net_record as r};

struct Image {
    data: WireSnapshot,
    slots: Vec<WireSlot>,
    fields: Vec<WireField>,
}
impl Image {
    fn new(c: Capacity) -> Self {
        let slots = (0..c.slots)
            .map(|_| WireSlot {
                entry: WireEntry {
                    anim: Vec::with_capacity(5),
                    mount: WireMount {
                        seats: Vec::with_capacity(32),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            })
            .collect();
        let fields = (0..c.fields)
            .map(|_| WireField {
                payload: Vec::with_capacity(900),
                ..Default::default()
            })
            .collect();
        Self {
            data: WireSnapshot {
                slots: Vec::with_capacity(c.slots),
                world: Vec::with_capacity(c.fields),
                ..Default::default()
            },
            slots,
            fields,
        }
    }
    fn read(&mut self, frame: RecordedSnapshot<'_>) -> Result<(), &'static str> {
        self.slots.append(&mut self.data.slots);
        self.fields.append(&mut self.data.world);
        self.data.tick = frame.tick().into();
        self.data.epoch = frame.epoch().into();
        for (slot, wide, d) in frame.slots() {
            let mut row = self.slots.pop().ok_or("Replay entity capacity exceeded.")?;
            row.slot = slot.into();
            let e = &mut row.entry;
            e.cls = match d[r::KIND] as u8 {
                0 => WireClass::Soldier,
                1 => WireClass::Droideka,
                2 => WireClass::Vehicle,
                3 => WireClass::Turret,
                4 => WireClass::Item,
                5 => WireClass::Remote,
                _ => return Err("Unrecognized replay entity."),
            };
            let triple = |at: usize| [d[at], d[at + 1], d[at + 2]];
            e.entity_id = d[r::ID];
            e.generation = d[r::GENERATION];
            e.class_id = d[r::CLASS_ID];
            e.team = d[r::TEAM];
            e.disc = d[r::DISC] != 0.;
            e.pos = triple(r::POSITION);
            e.vel = WireVelocity {
                wide,
                v: triple(r::VELOCITY),
            };
            e.yaw = d[r::YAW];
            e.pitch = d[r::PITCH];
            e.health = d[r::HEALTH];
            e.posture = d[r::POSTURE];
            e.charge = d[r::CHARGE];
            e.state = d[r::STATE];
            e.weapon = d[r::WEAPON];
            e.seat_slot = d[r::SLOT];
            e.seat_index = d[r::SEAT_COUNT];
            e.fire_counter = d[r::FIRE_COUNTER];
            e.mode = d[r::MODE];
            e.reverse = d[r::REVERSE] != 0.;
            e.dead = d[r::DEAD] != 0.;
            e.shield_on = d[r::SHIELD_ON] != 0.;
            e.anim.clear();
            if e.cls == WireClass::Droideka {
                e.anim
                    .extend([d[r::TIME], d[r::ROLL], d[r::LEAN], d[r::LEGS], d[r::SHIELD]]);
            }
            e.quat = WireQuaternion {
                index: d[r::QUATERNION],
                v: triple(r::QUATERNION + 1),
            };
            e.power = d[r::POWER];
            e.gun_yaw = d[r::GUN_YAW];
            e.gun_pitch = d[r::GUN_PITCH];
            e.active = d[r::ACTIVE] != 0.;
            e.definition_id = d[r::DEFINITION_ID];
            e.up = triple(r::UP);
            e.mount.slot = (d[r::SLOT] >= 0.).then_some(d[r::SLOT]);
            e.mount.tilt = d[r::TILT];
            e.mount.roll = d[r::MOUNT_ROLL];
            e.mount.walk_phase = d[r::WALK_PHASE];
            e.mount.walk_blend = d[r::WALK_BLEND];
            e.mount.seats.clear();
            if e.cls == WireClass::Vehicle {
                let n = d[r::SEAT_COUNT] as usize;
                if n > 16 {
                    return Err("Invalid replay vehicle seats.");
                }
                e.mount.seats.extend(
                    (0..n).map(|i| [d[r::SEAT_ANGLES + i * 2], d[r::SEAT_ANGLES + i * 2 + 1]]),
                );
            }
            self.data.slots.push(row);
        }
        for (id, schema, generation, bytes) in frame.fields() {
            let mut f = self
                .fields
                .pop()
                .ok_or("Replay world field capacity exceeded.")?;
            if bytes.len() > f.payload.capacity() {
                return Err("Replay field is too large.");
            }
            f.id = id.into();
            f.schema = schema.into();
            f.generation = generation.into();
            f.payload.clear();
            f.payload.extend_from_slice(bytes);
            self.data.world.push(f);
        }
        Ok(())
    }
}

pub struct Observed {
    current: Image,
    previous: Image,
    encode: Encoder,
    bounds: PositionBounds,
}
impl Observed {
    pub fn new(family: bfe_family::GameFamily, bounds: PositionBounds) -> Self {
        let c = Capacity::for_battle(family);
        Self {
            current: Image::new(c),
            previous: Image::new(c),
            encode: Encoder::with_capacity(c.fields, c),
            bounds,
        }
    }
    pub fn encode(
        &mut self,
        frame: RecordedSnapshot<'_>,
        key: bool,
    ) -> Result<&[Vec<u8>], &'static str> {
        std::mem::swap(&mut self.current, &mut self.previous);
        self.current.read(frame)?;
        let base = (!key && self.previous.data.tick != 0.).then_some(&self.previous.data);
        let interval = (self.current.data.tick - self.previous.data.tick).clamp(1., 255.);
        self.encode
            .encode(&self.current.data, base, interval, self.bounds.width())
    }
}
