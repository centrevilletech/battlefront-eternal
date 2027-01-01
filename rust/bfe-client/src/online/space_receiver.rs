//! Online Space Assault wire receiver (`0x0211`..`0x0215`, `0x91`) and 60 Hz own-craft
//! and chair-turret prediction with smooth error correction.
//!
//! Feeds the exact same `local::space::History` -> `local::flight_view::Fleet` +
//! `online::combat::swbf2::space::SpaceEffects` + `app::battle::screens::flight::FlightMap`
//! pipeline used by local Space battles.
use crate::local::{
    flight_view::OwnSpaceOverride,
    space::{
        instruments::{
            Cockpit, CockpitInput, CockpitLockInput, CockpitTargetFacts, CockpitWeaponInput, GunInput,
            ContactName, Names,
        },
        Aim, Chair, Counts, Destruction, Frame, History, Hull, Moving, Pose,
    },
};
use crate::online::{input::Sender, mission::Mission, receiver::Receiver, replay::Collision};
use audio_control::swbf2::zero_hash;
use bfe_content::defs::Defs;
use bfe_sim::{
    collision::CollisionOwner,
    space::{
        bounds::SpaceBounds,
        flight::{
            SpaceFlightProfile, SpaceFlightState, SpaceFighter, SpaceLockTargetKind, SpaceTrick,
            SpaceVehiclePad,
        },
        local::{
            advance_gunner_aim, advance_pilot_stick, PilotControls,
        },
        observations::{Contact, Round},
        world_anim::SpaceWorldAnims,
        SpaceClientData, SpaceDoorSnapshot,
    },
    wire::{
        revisions::split_revision,
        space::{
            decode_pos_u24, decode_turret_angle, decode_vel, quantize_pilot_controls,
            read_fighter_field_into, read_frigates_into, read_ordnance_field_into, read_own_body,
            read_props_field_into, restore_fighter_from_own, unpack_oct_normal, unpack_quat,
            DeathSnap, DoorSnap, EventsSnap, FighterFieldKind, FighterSnap, GuidedSnap, ImpactSnap,
            LaunchSnap, OrdnanceFieldKind,
            OwnChairState, OwnPilotState, OwnSpaceBody, PropsFieldKind, SeatEntry, FIGHTER_SCHEMA,
            FIGHTERS_PER_CHUNK, FRIGATES_SCHEMA, MAX_ANIM_GROUPS, MAX_DEATHS, MAX_DOORS,
            MAX_FIGHTERS, MAX_GUIDED, MAX_IMPACTS, MAX_LAUNCHES, MAX_SEATS, MAX_TURRETS,
            ORDNANCE_SCHEMA, PROPS_SCHEMA, REVISION,
        },
        PositionBounds,
    },
};
use std::{collections::BTreeMap, sync::Arc};
use super::ship_gun::ShipGun;
use three::{Matrix4, Quaternion, Vector3};

/// A gunner sight evaluated without a step: no seat limit applies.
const NO_AIM_LIMITS: [f64; 4] = [f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY];

const STEP_DT: f64 = 1.0 / 60.0;
const AIR_TAU: f64 = 0.08;
const LANDED_TAU: f64 = 0.05;
const CHAIR_TAU: f64 = 0.06;
const ROT_SNAP_RAD: f64 = 35.0 * std::f64::consts::PI / 180.0;
const CHAIR_SNAP_RAD: f64 = 30.0 * std::f64::consts::PI / 180.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct TurretMeta {
    pub chair: Chair,
}

/// Static Space battle metadata loaded once on admission from the same `BattleContent`
/// parsers the server uses.
pub struct SpaceClientMeta {
    pub data: SpaceClientData,
    pub profile_hashes: Vec<u32>,
    pub building_hashes: Vec<u32>,
    pub(crate) names: Arc<Names>,
    pub counts: Counts,
    pub radar: [f64; 3],
    pub(crate) turrets_by_building: BTreeMap<usize, TurretMeta>,
    pub building_by_index: BTreeMap<usize, usize>,
    pub pad_for_profile: Vec<SpaceVehiclePad>,
}

impl SpaceClientMeta {
    pub fn build(
        battle: &bfe_content::battle::Battle,
        defs: Option<&Defs>,
        collision: &mut CollisionOwner,
        collision_world: usize,
    ) -> Option<Arc<Self>> {
        let data = SpaceClientData::from_battle(battle, collision, collision_world)?;
        Some(Self::from_client_data(data, defs))
    }

    pub fn from_client_data(data: SpaceClientData, defs: Option<&Defs>) -> Arc<Self> {
        let profile_hashes: Vec<u32> = data
            .profiles
            .iter()
            .map(|p| zero_hash(&p.class_name))
            .collect();
        let building_hashes: Vec<u32> = data
            .buildings
            .iter()
            .map(|b| zero_hash(&b.class))
            .collect();
        let names = Arc::new(Names::from_parts(&data.profiles, &data.buildings, defs));
        let counts = Counts::from_client_data(&data);
        let b = &data.bounds;
        let radar = [
            b.center[0],
            b.center[2],
            ((b.max[0] - b.min[0]).max(b.max[2] - b.min[2]) * 0.5).max(1.0),
        ];
        let mut turrets_by_building = BTreeMap::new();
        let mut building_by_index = BTreeMap::new();
        for (slot, bld) in data.buildings.iter().enumerate() {
            building_by_index.insert(bld.building_index, slot);
            if bld.turret.is_some() {
                turrets_by_building.insert(
                    bld.building_index,
                    TurretMeta {
                        chair: Chair {
                            instance: bld.instance,
                            building: bld.building_index,
                            class: zero_hash(&bld.class),
                            matrix: bld.matrix,
                            center: bld.local_center_offset,
                            radius: bld.radius,
                        },
                    },
                );
            }
        }
        let pad_for_profile = (0..data.profiles.len())
            .map(|pi| {
                data.pads
                    .iter()
                    .find(|p| p.profile_index == pi)
                    .cloned()
                    .unwrap_or_else(|| SpaceVehiclePad {
                        name: String::new(),
                        team: 0,
                        profile_index: pi,
                        control_zone: String::new(),
                        position: [0.0; 3],
                        yaw: 0.0,
                        matrix: [
                            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                        ],
                        spawn_count: 1,
                        spawn_time: 8.0,
                        expire_time_enemy: 20.0,
                        expire_time_field: 40.0,
                        decay_time: 10.0,
                        respawn_timer: 8.0,
                        floor_y: 0.0,
                    })
            })
            .collect();
        Arc::new(Self {
            data,
            profile_hashes,
            building_hashes,
            names,
            counts,
            radar,
            turrets_by_building,
            building_by_index,
            pad_for_profile,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct FighterWireState {
    generation: u32,
    profile: usize,
    team: u8,
    state: SpaceFlightState,
    mobile_spawn: bool,
    thrusting: bool,
    pose: Pose,
    velocity: [f64; 3],
    health: f64,
    max_health: f64,
    min_speed: f64,
    max_speed: f64,
}

#[derive(Clone, Copy, Debug)]
struct BuildingWireState {
    alive: bool,
    /// The look that stands: 0 built, 1 destroyed, 2 unbuilt (its body is the one that collides).
    look: u8,
    team: u8,
    health: f32,
    max_health: f32,
}

/// Online Space snapshot assembler owned by [`Receiver`].
pub struct OnlineSpace {
    pub meta: Arc<SpaceClientMeta>,
    bounds: PositionBounds,
    world_anims: SpaceWorldAnims,
    frigate_clocks: Vec<(u8, u32)>,
    /// The clocks the props are placed from, in the order they apply: the
    /// world animation record's when the server names it, else the Space
    /// record's (`Receiver` gives them); `anim_heard` once any arrived.
    anim_clocks: Vec<(u16, u8, u32)>,
    anim_heard: bool,
    anim_published: bool,
    prev_prop_matrices: Vec<[f64; 16]>,
    fighters: Vec<Option<FighterWireState>>,
    prev_fighters: Vec<Option<(u32, Pose, u32)>>,
    seated: [Option<(u8, u8)>; 512],
    turret_aims: Vec<[f64; 2]>,
    prev_turret_aims: Vec<[f64; 2]>,
    pilots: [Option<u32>; MAX_FIGHTERS],
    chair_guns: Vec<Option<usize>>,
    occupied_guns: [bool; MAX_TURRETS],
    turret_weapons: Vec<u32>,
    simultaneous_rounds: Vec<u32>,
    turrets_scratch: Vec<[i16; 2]>,
    doors_scratch: Vec<DoorSnap>,
    door_hashes: Vec<u32>,
    doors_seen: bool,
    pending_door_events: Vec<audio_control::swbf2::vehicles::DoorEvent>,
    building_states: Vec<Option<BuildingWireState>>,
    pub door_states: Vec<SpaceDoorSnapshot>,
    guided: Vec<GuidedSnap>,
    prev_guided: Vec<(u16, [f64; 3])>,
    next_guided: Vec<(u16, [f64; 3])>,
    pending_events: EventsSnap,
    has_pending_events: bool,
    /// The snapshot tick `pending_events` came with (0: the next published one).
    pending_tick: u32,
    /// Events of snapshots whose parts arrived but which never completed (a
    /// part or the own datagram was lost), each with its own snapshot tick,
    /// drawn with the next published frame: the carry in the next snapshot
    /// then only has to cover a lost events part.
    held_launches: Vec<(u32, LaunchSnap)>,
    held_impacts: Vec<(u32, ImpactSnap)>,
    held_deaths: Vec<DeathSnap>,
    seen_launches: [u16; 128],
    seen_launch_len: usize,
    seen_launch_at: usize,
    seen_impacts: [u16; 128],
    seen_impact_len: usize,
    seen_impact_at: usize,
    seen_deaths: [Option<SeenDeath>; 64],
    seen_death_len: usize,
    seen_death_at: usize,
    pub own_body: Option<OwnSpaceBody>,
    pub own_ack_seq: u32,
    pub own_ack_tick: u32,
    pub own_revision: u32,
    last_pub_tick: u32,
    dirty_fields: bool,
    scratch: Frame,
}

fn mark_seen_u16(ring: &mut [u16; 128], len: &mut usize, at: &mut usize, key: u16) -> bool {
    if ring[..*len].contains(&key) {
        return false;
    }
    ring[*at] = key;
    *at = (*at + 1) % ring.len();
    if *len < ring.len() {
        *len += 1;
    }
    true
}

/// Server carry-over repeats a Space death for at most 5 ticks across adjacent
/// snapshots. Deduplicate only within this short window so rebuilt turrets and
/// respawned buildings emit their destruction effects again on later deaths.
const DEATH_DEDUP_TICKS: u32 = 12;

#[derive(Clone, Copy)]
struct SeenDeath {
    is_building: bool,
    class_idx: u16,
    pos: [u32; 3],
    tick: u32,
}

fn mark_seen_death(
    ring: &mut [Option<SeenDeath>; 64],
    len: &mut usize,
    at: &mut usize,
    death: SeenDeath,
) -> bool {
    if let Some(Some(seen)) = ring[..*len].iter_mut().find(|slot| {
        slot.is_some_and(|s| s.is_building == death.is_building && s.class_idx == death.class_idx && s.pos == death.pos)
    }) {
        if death.tick.saturating_sub(seen.tick) <= DEATH_DEDUP_TICKS {
            return false;
        }
        seen.tick = death.tick;
        return true;
    }
    ring[*at] = Some(death);
    *at = (*at + 1) % ring.len();
    if *len < ring.len() {
        *len += 1;
    }
    true
}

impl OnlineSpace {
    pub fn new(meta: Arc<SpaceClientMeta>, bounds: PositionBounds) -> Self {
        let world_anims = meta.data.world_anims.clone();
        let prev_prop_matrices = world_anims.objects.iter().map(|o| o.base_matrix).collect();
        let slot_cap = meta.counts.fighters.max(MAX_FIGHTERS);
        let turret_count = meta.data.turret_buildings.len();
        // The seat packet indexes terminals and turrets independently, both in
        // placement order. Keep empty terminal links so later seats stay aligned.
        let chair_guns = meta.data.buildings.iter().filter_map(|b| b.terminal.as_ref())
            .map(|t| t.remote_turret.and_then(|gun| meta.data.turret_buildings.iter().position(|&b| b == gun)))
            .collect();
        let guns = meta.data.buildings.iter().filter_map(|b| b.turret.as_ref());
        let turret_weapons = guns.clone().map(|t| zero_hash(&t.weapon.name)).collect();
        let mut simultaneous_rounds = vec![1; meta.data.weapon_hashes.len()];
        for w in meta.data.profiles.iter().flat_map(|p| &p.weapons).chain(guns.map(|t| &t.weapon)) {
            if let Ok(i) = meta.data.weapon_hashes.binary_search(&zero_hash(&w.name)) {
                let salvos = if w.salvo_delay_max == 0. && w.salvo_delay == 0. { w.salvo_count.max(1) } else { 1 };
                simultaneous_rounds[i] = w.shots_per_salvo.max(1).saturating_mul(salvos);
            }
        }
        let door_hashes = meta.data.doors.iter().map(|d| zero_hash(&d.class)).collect();
        let building_count = meta.data.buildings.len();
        let door_states = meta
            .data
            .doors
            .iter()
            .map(|d| SpaceDoorSnapshot {
                id: d.id,
                instance: d.instance,
                previous_fraction: 0.0,
                open_fraction: 0.0,
                locked: d.locked,
                visible: d.visible,
                collidable: bfe_sim::space::objects::SpaceDoor::is_blocking(
                    d.collidable,
                    d.locked,
                    0.0,
                ),
                prev_door_open: d.door_open,
                door_open: d.door_open,
                position: d.trigger_position,
            })
            .collect();
        let scratch = Frame::reserved(meta.counts);
        Self {
            meta,
            bounds,
            world_anims,
            frigate_clocks: Vec::with_capacity(MAX_ANIM_GROUPS),
            anim_clocks: Vec::with_capacity(bfe_sim::wire::world_anim::MAX_GROUPS),
            anim_heard: false,
            anim_published: false,
            prev_prop_matrices,
            fighters: vec![None; slot_cap],
            prev_fighters: vec![None; slot_cap],
            seated: [None; 512],
            turret_aims: vec![[0.0; 2]; turret_count],
            prev_turret_aims: vec![[0.0; 2]; turret_count],
            pilots: [None; MAX_FIGHTERS],
            chair_guns,
            occupied_guns: [false; MAX_TURRETS],
            turret_weapons,
            simultaneous_rounds,
            turrets_scratch: Vec::with_capacity(MAX_TURRETS),
            doors_scratch: Vec::with_capacity(MAX_DOORS),
            door_hashes,
            doors_seen: false,
            pending_door_events: Vec::with_capacity(MAX_DOORS),
            building_states: vec![None; building_count],
            door_states,
            guided: Vec::with_capacity(MAX_GUIDED),
            prev_guided: Vec::with_capacity(MAX_GUIDED),
            next_guided: Vec::with_capacity(MAX_GUIDED),
            pending_events: EventsSnap {
                launches: Vec::with_capacity(MAX_LAUNCHES),
                impacts: Vec::with_capacity(MAX_IMPACTS),
                deaths: Vec::with_capacity(MAX_DEATHS),
            },
            has_pending_events: false,
            pending_tick: 0,
            held_launches: Vec::with_capacity(2 * MAX_LAUNCHES),
            held_impacts: Vec::with_capacity(2 * MAX_IMPACTS),
            held_deaths: Vec::with_capacity(2 * MAX_DEATHS),
            seen_launches: [0; 128],
            seen_launch_len: 0,
            seen_launch_at: 0,
            seen_impacts: [0; 128],
            seen_impact_len: 0,
            seen_impact_at: 0,
            seen_deaths: [None; 64],
            seen_death_len: 0,
            seen_death_at: 0,
            own_body: None,
            own_ack_seq: 0,
            own_ack_tick: 0,
            own_revision: 0,
            last_pub_tick: 0,
            dirty_fields: false,
            scratch,
        }
    }

    pub fn carries(schema: u16) -> bool {
        matches!(
            schema,
            FIGHTER_SCHEMA | FRIGATES_SCHEMA | ORDNANCE_SCHEMA | PROPS_SCHEMA
        )
    }

    pub fn reset(&mut self) {
        self.world_anims = self.meta.data.world_anims.clone();
        self.frigate_clocks.clear();
        self.anim_clocks.clear();
        self.anim_heard = false;
        self.anim_published = false;
        self.prev_prop_matrices.clear();
        self.prev_prop_matrices
            .extend(self.world_anims.objects.iter().map(|o| o.base_matrix));
        self.fighters.fill(None);
        self.prev_fighters.fill(None);
        self.clear_seats();
        self.turret_aims.fill([0.0; 2]);
        self.prev_turret_aims.fill([0.0; 2]);
        self.building_states.fill(None);
        self.doors_seen = false;
        self.pending_door_events.clear();
        for (dst, src) in self.door_states.iter_mut().zip(&self.meta.data.doors) {
            dst.previous_fraction = 0.0;
            dst.open_fraction = 0.0;
            dst.locked = src.locked;
            dst.collidable = bfe_sim::space::objects::SpaceDoor::is_blocking(
                src.collidable,
                src.locked,
                0.0,
            );
            dst.prev_door_open = src.door_open;
            dst.door_open = src.door_open;
        }
        self.guided.clear();
        self.prev_guided.clear();
        self.next_guided.clear();
        self.pending_events.launches.clear();
        self.pending_events.impacts.clear();
        self.pending_events.deaths.clear();
        self.has_pending_events = false;
        self.pending_tick = 0;
        self.held_launches.clear();
        self.held_impacts.clear();
        self.held_deaths.clear();
        self.seen_launch_len = 0;
        self.seen_launch_at = 0;
        self.seen_impact_len = 0;
        self.seen_impact_at = 0;
        self.seen_deaths.fill(None);
        self.seen_death_len = 0;
        self.seen_death_at = 0;
        self.own_body = None;
        self.own_ack_seq = 0;
        self.own_ack_tick = 0;
        self.own_revision = self.own_revision.wrapping_add(1);
        self.last_pub_tick = 0;
        self.dirty_fields = false;
    }

    fn clear_seats(&mut self) {
        self.seated.fill(None);
        self.pilots.fill(None);
        self.occupied_guns.fill(false);
    }

    /// Whether the soldier in unit slot `unit_slot` holds a craft's seat (a
    /// pilot or a gunner; a remote chair's operator is not seated in a craft).
    #[inline]
    pub fn is_seated(&self, unit_slot: u32) -> bool {
        self.craft_seat(unit_slot).is_some()
    }

    /// The published craft and seat index of a unit, excluding remote chairs.
    pub(crate) fn craft_seat(&self, unit_slot: u32) -> Option<(u8, u8)> {
        self.seated.get(unit_slot as usize).copied().flatten()
    }

    /// The radius of the sphere round the model of the craft class with this name hash.
    pub(crate) fn craft_radius(&self, class: u32) -> Option<f64> {
        let at = self.meta.profile_hashes.iter().position(|hash| *hash == class)?;
        self.meta.data.profiles.get(at).map(|profile| profile.sphere[3]).filter(|radius| *radius > 0.)
    }

    /// Each live craft as the latest record has it: its slot, profile, whether it rests landed, place and rotation.
    pub(crate) fn live_craft(&self) -> impl Iterator<Item = (usize, usize, bool, [f64; 3], [f64; 4])> + '_ {
        self.fighters.iter().enumerate().filter_map(|(slot, craft)| {
            craft.as_ref().map(|c| (slot, c.profile, c.state == SpaceFlightState::Landed, c.pose.position, c.pose.rotation))
        })
    }

    /// Processes one validated Space world field (`0x0211`, `0x0213`, `0x0214`, `0x0215`)
    /// with zero heap allocations on steady updates.
    /// Returns `Ok(true)` if door states were updated and should be published into `DoorFrames`.
    pub fn receive_field(
        &mut self,
        schema: u16,
        id: u32,
        payload: &[u8],
    ) -> Result<bool, &'static str> {
        self.receive_field_at(0, schema, id, payload)
    }

    /// [`Self::receive_field`] for a field of the snapshot at authority `tick`
    /// (0: the next published one). Events still pending from an earlier
    /// snapshot that never completed are kept, with their own tick, for the
    /// next published frame instead of being replaced.
    pub fn receive_field_at(
        &mut self,
        tick: u32,
        schema: u16,
        id: u32,
        payload: &[u8],
    ) -> Result<bool, &'static str> {
        self.dirty_fields = true;
        if schema == ORDNANCE_SCHEMA && id == 1 {
            self.hold_unpublished_events(tick);
            self.pending_tick = tick;
        }
        if payload.is_empty() {
            match schema {
                FIGHTER_SCHEMA if id == 256 => self.clear_seats(),
                FIGHTER_SCHEMA if (id as usize) < 16 => {
                    let base = (id as usize) * FIGHTERS_PER_CHUNK;
                    for slot in base..(base + FIGHTERS_PER_CHUNK).min(self.fighters.len()) {
                        self.fighters[slot] = None;
                    }
                }
                ORDNANCE_SCHEMA if id == 0 => self.guided.clear(),
                ORDNANCE_SCHEMA if id == 1 => {
                    self.has_pending_events = false;
                    self.pending_events.launches.clear();
                    self.pending_events.impacts.clear();
                    self.pending_events.deaths.clear();
                }
                _ => {}
            }
            return Ok(false);
        }
        let (rev, body) = split_revision(payload)?;
        if rev != REVISION {
            return Err("invalid Battlefront II space record");
        }
        let mut doors_updated = false;
        match schema {
            FIGHTER_SCHEMA => {
                let mut chunk_buf = [FighterSnap::default(); FIGHTERS_PER_CHUNK];
                let mut seats_buf = [SeatEntry::default(); MAX_SEATS];
                match read_fighter_field_into(id, body, &mut chunk_buf, &mut seats_buf)? {
                    FighterFieldKind::Chunk { chunk, alive_mask, count } => {
                        let base = usize::from(chunk) * FIGHTERS_PER_CHUNK;
                        for b in 0..FIGHTERS_PER_CHUNK {
                            let slot = base + b;
                            if slot < self.fighters.len() && (alive_mask & (1 << b)) == 0 {
                                self.fighters[slot] = None;
                            }
                        }
                        for snap in &chunk_buf[..count] {
                            let slot = base + usize::from(snap.slot_in_chunk);
                            let prof_idx = usize::from(snap.profile);
                            let Some(profile) = self.meta.data.profiles.get(prof_idx) else {
                                return Err("invalid space fighter profile index");
                            };
                            if slot >= self.fighters.len() {
                                continue;
                            }
                            let pos = decode_pos_u24(&self.bounds, snap.pos);
                            let vel = decode_vel(snap.vel, 32.0);
                            let rot = unpack_quat(snap.quat)?;
                            let state = match snap.state {
                                0 => SpaceFlightState::Landed,
                                1 => SpaceFlightState::TakingOff,
                                2 => SpaceFlightState::Flying,
                                _ => SpaceFlightState::Landing,
                            };
                            let health = f64::from(snap.health);
                            let bank = f64::from(snap.bank) / 127.0 * (std::f64::consts::PI * 0.5);
                            let gear = f64::from(snap.gear) / 255.0;
                            self.fighters[slot] = Some(FighterWireState {
                                generation: u32::from(snap.generation),
                                profile: prof_idx,
                                team: snap.team,
                                state,
                                mobile_spawn: snap.mobile_spawn,
                                thrusting: snap.thrusting || snap.boosting,
                                pose: Pose {
                                    position: pos,
                                    rotation: rot,
                                    bank,
                                    gear,
                                },
                                velocity: vel,
                                health,
                                max_health: profile.max_health,
                                min_speed: profile.min_speed,
                                max_speed: profile.max_speed,
                            });
                        }
                    }
                    FighterFieldKind::Seats(count) => {
                        self.clear_seats();
                        for s in &seats_buf[..count] {
                            let mount = usize::from(s.mount_index);
                            if s.is_chair {
                                if let Some(held) = self.chair_guns.get(mount).copied().flatten()
                                    .and_then(|gun| self.occupied_guns.get_mut(gun))
                                {
                                    *held = true;
                                }
                                continue;
                            }
                            if s.seat == 0 {
                                self.pilots[mount] = Some(s.unit_slot.into());
                            }
                            let idx = usize::from(s.unit_slot);
                            if idx < self.seated.len() {
                                self.seated[idx] = Some((s.mount_index, s.seat));
                            }
                        }
                    }
                }
            }
            FRIGATES_SCHEMA => {
                read_frigates_into(id, body, &mut self.frigate_clocks)?;
            }
            ORDNANCE_SCHEMA => match read_ordnance_field_into(
                id,
                body,
                &mut self.guided,
                &mut self.pending_events,
            )? {
                OrdnanceFieldKind::Guided => {}
                OrdnanceFieldKind::Events => {
                    self.has_pending_events = true;
                }
            },
            PROPS_SCHEMA => match read_props_field_into(
                id,
                body,
                &mut self.turrets_scratch,
                &mut self.doors_scratch,
            )? {
                PropsFieldKind::Turrets => {
                    for (dst, &[qy, qp]) in
                        self.turret_aims.iter_mut().zip(self.turrets_scratch.iter())
                    {
                        *dst = [decode_turret_angle(qy), decode_turret_angle(qp)];
                    }
                }
                PropsFieldKind::Doors => {
                    for (idx, (dst, d)) in
                        self.door_states.iter_mut().zip(self.doors_scratch.iter()).enumerate()
                    {
                        let was_open = dst.door_open;
                        let was_locked = dst.locked;
                        dst.previous_fraction = dst.open_fraction;
                        dst.open_fraction = f64::from(d.open) / 255.0;
                        dst.prev_door_open = was_open;
                        dst.door_open = d.opening;
                        dst.locked = d.locked;
                        if self.doors_seen
                            && (was_open != dst.door_open || (!was_locked && dst.locked))
                            && self.pending_door_events.len() < self.pending_door_events.capacity()
                        {
                            let class_hash = self.door_hashes.get(idx).copied().unwrap_or(0);
                            if class_hash != 0 {
                                use audio_control::swbf2::vehicles::DoorEvent;
                                let position = self.meta.data.doors[idx].position;
                                let ev = if dst.door_open {
                                    DoorEvent::Open { class_hash, position }
                                } else if dst.locked {
                                    DoorEvent::Locked { class_hash, position }
                                } else {
                                    DoorEvent::Close { class_hash, position }
                                };
                                self.pending_door_events.push(ev);
                            }
                        }
                        let base_collidable = self
                            .meta
                            .data
                            .doors
                            .get(idx)
                            .is_none_or(|m| m.collidable);
                        dst.collidable = bfe_sim::space::objects::SpaceDoor::is_blocking(
                            base_collidable,
                            dst.locked,
                            dst.open_fraction,
                        );
                    }
                    self.doors_seen = true;
                    doors_updated = !self.door_states.is_empty();
                }
            },
            _ => {}
        }
        Ok(doors_updated)
    }

    /// Moves pending events of an earlier, unpublished snapshot into the held
    /// lists (allocation free: the lists keep their admitted capacity, and a
    /// serial or burst already held is not held twice).
    fn hold_unpublished_events(&mut self, tick: u32) {
        if !self.has_pending_events || self.pending_tick == 0 || self.pending_tick == tick {
            return;
        }
        let at = self.pending_tick;
        for l in &self.pending_events.launches {
            if self.held_launches.len() < self.held_launches.capacity()
                && !self.held_launches.iter().any(|(_, h)| h.serial == l.serial)
            {
                self.held_launches.push((at, *l));
            }
        }
        for i in &self.pending_events.impacts {
            if self.held_impacts.len() < self.held_impacts.capacity()
                && !self.held_impacts.iter().any(|(_, h)| h.serial == i.serial)
            {
                self.held_impacts.push((at, *i));
            }
        }
        for d in &self.pending_events.deaths {
            if self.held_deaths.len() < self.held_deaths.capacity() && !self.held_deaths.contains(d) {
                self.held_deaths.push(*d);
            }
        }
        self.has_pending_events = false;
    }

    /// The look the server says stands for the building in client slot `slot`
    /// (0 built, 1 destroyed, 2 unbuilt), once its summary has arrived.
    pub fn building_look(&self, slot: usize) -> Option<u8> {
        self.building_states.get(slot).copied().flatten().map(|b| b.look)
    }

    pub fn receive_building_summary(&mut self, id: u32, payload: &[u8]) {
        let Some(bidx) = id.checked_sub(super::hud_feed::BUILDING_STATE_ID).map(|v| v as usize) else {
            return;
        };
        let Some(&slot) = self.meta.building_by_index.get(&bidx) else {
            return;
        };
        use serde::de::IgnoredAny as Rest;
        type State<'a> = (usize, &'a str, Option<f64>, Option<f64>, Rest, Rest, Rest, Rest, Rest, Rest, Rest);
        let Ok(state) = serde_json::from_slice::<State>(payload) else {
            return;
        };
        if state.0 != bidx {
            return;
        }
        let Some(look) = ["built", "destroyed", "unbuilt"].iter().position(|name| *name == state.1) else {
            return;
        };
        let health = state.2.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0) as f32;
        let team = state
            .3
            .filter(|v| v.is_finite() && (0.0..=255.0).contains(v))
            .map_or(0u8, |v| v as u8);
        self.note_building(slot, bidx, look as u8, team, health);
    }

    /// A gun's own record: the server sends no building summary for a gun, so
    /// this says whether it stands (`state` 0 unbuilt, 1 built, 2 destroyed).
    pub fn receive_gun(&mut self, building: usize, state: f64, team: f64, health: f64) {
        let Some(&slot) = self.meta.building_by_index.get(&building) else { return };
        let look = match state as u32 { 1 => 0, 2 => 1, _ => 2 };
        let team = if (0.0..=255.0).contains(&team) { team as u8 } else { 0 };
        let health = if health.is_finite() { health.max(0.0) as f32 } else { 0.0 };
        self.note_building(slot, building, look, team, health);
    }

    fn note_building(&mut self, slot: usize, building: usize, look: u8, team: u8, health: f32) {
        let alive = look == 0;
        let Some(entry) = self.building_states.get_mut(slot) else { return };
        let prev_max = entry.map_or(0.0, |b| b.max_health);
        *entry = Some(BuildingWireState { alive, look, team, health, max_health: prev_max.max(health).max(1.0) });
        if let Some(bidx_u16) = alive.then(|| u16::try_from(building).ok()).flatten() {
            for seen in &mut self.seen_deaths[..self.seen_death_len] {
                if seen.is_some_and(|s| s.is_building && s.class_idx == bidx_u16) {
                    *seen = None;
                }
            }
        }
    }

    pub fn receive_own(
        &mut self,
        body_bytes: &[u8],
        ack_seq: u32,
        ack_tick: u32,
    ) -> Result<OwnSpaceBody, &'static str> {
        let (rev, body) = split_revision(body_bytes)?;
        if rev != REVISION {
            return Err("invalid Battlefront II space own body");
        }
        let parsed = read_own_body(body)?;
        self.own_body = Some(parsed);
        self.own_ack_seq = ack_seq;
        self.own_ack_tick = ack_tick;
        self.own_revision = self.own_revision.wrapping_add(1);
        Ok(parsed)
    }

    pub fn clear_own(&mut self) {
        if self.own_body.is_some() {
            self.own_body = None;
            self.own_revision = self.own_revision.wrapping_add(1);
        }
    }

    /// The world animation clocks the Space record last brought: `(state, origin)` per group.
    pub fn frigate_clocks(&self) -> &[(u8, u32)] {
        &self.frigate_clocks
    }

    /// The clocks to place the animated props from (applied form, in the
    /// order they apply), from `Receiver`.
    pub(crate) fn set_anim_clocks(&mut self, clocks: &[(u16, u8, u32)]) {
        self.anim_clocks.clear();
        self.anim_clocks.extend_from_slice(clocks);
        self.anim_heard = true;
        self.dirty_fields = true;
    }

    pub fn world_anim_matrix(&self, instance: usize) -> Option<([f64; 16], [f64; 16])> {
        // build_space_world_anims visits the placed rows in instance order.
        let objects = &self.world_anims.objects;
        let index = objects.binary_search_by_key(&instance, |o| o.prop_instance).ok()?;
        let object = &objects[index];
        Some((object.live_matrix, object.live_inverse))
    }

    fn build_own_fields(
        &self,
        own_team: u8,
        mission: Option<&Mission>,
        tick: u32,
        previous: Option<&Frame>,
    ) -> (
        Option<usize>,
        Option<Chair>,
        Option<Cockpit>,
        Option<(usize, u32, u8, f64)>,
        Option<[[f64; 3]; 2]>,
    ) {
        match &self.own_body {
            Some(OwnSpaceBody::Pilot(p)) => {
                let slot = usize::from(p.fighter_id);
                let prof_idx = usize::from(p.profile);
                let profile = self.meta.data.profiles.get(prof_idx);
                let mut cockpit = profile.map(|prof| self.cockpit_from_own(p, prof, own_team, mission));
                let mut fighter_lock = profile.and_then(|prof| {
                    let lock = p.lock.as_ref()?;
                    if lock.kind != SpaceLockTargetKind::Fighter as u8 {
                        return None;
                    }
                    let widx = usize::from(lock.weapon_idx);
                    if !SpaceFighter::weapon_selected(&prof.weapons, p.seat, p.selected_weapon, widx) {
                        return None;
                    }
                    let w = prof.weapons.get(widx)?;
                    let progress = if lock.locked {
                        1.0
                    } else if w.lock_time > 0.0 {
                        (f64::from(lock.progress) / w.lock_time).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    Some((
                        usize::from(lock.target_idx),
                        lock.target_gen,
                        w.channel,
                        progress,
                    ))
                });
                // A pilot correction can precede the rest of its snapshot. Show a
                // new, dropped or restarted target at once, but never advance an
                // older frame's launcher. It keeps that frame's own progress on the
                // same target, or none.
                if let Some(now) = cockpit.as_mut().filter(|_| self.own_ack_tick > tick) {
                    let weapons = |c: &Cockpit| c.weapons.map(|slot| slot.map(|w| w.index));
                    let seat = |c: &Cockpit| (c.mount, c.slot, c.generation, c.seat, weapons(c));
                    let old = previous.filter(|frame| frame.tick <= tick).and_then(|frame| frame.cockpit)
                        .filter(|old| seat(old) == seat(now)).and_then(|old| old.target);
                    if let Some(target) = now.target.as_mut() {
                        let (launcher, locked, fraction) = old.filter(|old| {
                            (old.id, old.life, old.name) == (target.id, target.life, target.name)
                                && (!old.locked || target.locked)
                                && old.fraction <= target.fraction
                        }).map_or((None, false, 0.), |old| (old.launcher, old.locked, old.fraction));
                        (target.launcher, target.locked, target.fraction) = (launcher, locked, fraction);
                        if let Some(lock) = fighter_lock.as_mut() { lock.3 = fraction.into(); }
                    }
                }
                let gunner_aim = if p.is_gunner {
                    let q = Quaternion::new(
                        p.quaternion[0],
                        p.quaternion[1],
                        p.quaternion[2],
                        p.quaternion[3],
                    );
                    let mut m = Matrix4::default();
                    m.make_rotation_from_quaternion(&q);
                    let e = m.elements;
                    let right = [e[0], e[1], e[2]];
                    let up = [e[4], e[5], e[6]];
                    let forward = [e[8], e[9], e[10]];
                    let mut angles = p.gunner_angles;
                    let dir = advance_gunner_aim(
                        &mut angles,
                        Default::default(),
                        NO_AIM_LIMITS,
                        forward,
                        right,
                        up,
                        0.0,
                    );
                    Some([dir, dir])
                } else {
                    None
                };
                (Some(slot), None, cockpit, fighter_lock, gunner_aim)
            }
            Some(OwnSpaceBody::Chair(c)) => {
                let chair = self
                    .meta
                    .turrets_by_building
                    .get(&usize::from(c.turret_building))
                    .map(|t| t.chair);
                (None, chair, self.gun_from_own(c, own_team, mission), None, None)
            }
            None => (None, None, None, None, None),
        }
    }

    fn cockpit_from_own(
        &self,
        own: &OwnPilotState,
        profile: &SpaceFlightProfile,
        own_team: u8,
        mission: Option<&Mission>,
    ) -> Cockpit {
        let mut weapon_inputs = [CockpitWeaponInput {
            index: 0,
            selected: false,
            ammo_in_clip: 0,
            heat: 0.0,
        }; 5];
        let mut wcount = 0usize;
        let own_weapons = own.weapons();
        let count = own_weapons.len().min(profile.weapons.len()).min(5);
        for (i, rt) in own_weapons.iter().enumerate().take(count) {
            if profile.weapons[i].seat != own.seat {
                continue;
            }
            weapon_inputs[wcount] = CockpitWeaponInput {
                index: i,
                selected: SpaceFighter::weapon_selected(
                    &profile.weapons,
                    own.seat,
                    own.selected_weapon,
                    i,
                ),
                ammo_in_clip: u32::from(rt.ammo_in_clip),
                heat: rt.heat,
            };
            wcount += 1;
        }
        let lock_gen = own.lock.as_ref().map_or(0, |l| l.target_gen);
        let lock = own.lock.as_ref().and_then(|l| {
            let kind = match l.kind {
                1 => SpaceLockTargetKind::Fighter,
                2 => SpaceLockTargetKind::Object,
                _ => return None,
            };
            Some(CockpitLockInput {
                kind,
                weapon_index: usize::from(l.weapon_idx),
                target_index: usize::from(l.target_idx),
                progress: f64::from(l.progress),
                locked: l.locked,
            })
        });
        Cockpit::build(
            CockpitInput {
                slot: usize::from(own.fighter_id),
                generation: own.fighter_gen,
                seat: own.seat,
                can_land: own.can_land,
                flight_state: own.state,
                team: own_team,
                profile_index: usize::from(own.profile),
                profile,
                hull: own.health as f32,
                hull_max: profile.max_health as f32,
                speed: own.airspeed as f32,
                energy: own.energy as f32,
                weapons: &weapon_inputs[..wcount],
                lock,
            },
            |kind, idx| self.target_facts(kind, idx, lock_gen, mission),
        )
    }

    /// What a held target is now, from the last word on that craft or object.
    fn target_facts(&self, kind: SpaceLockTargetKind, idx: usize, lock_gen: u32, mission: Option<&Mission>) -> Option<CockpitTargetFacts> {
        match kind {
            SpaceLockTargetKind::Fighter => {
                let f = self.fighters.get(idx).and_then(Option::as_ref)?;
                if f.health <= 0.0 || (f.generation & 0xffff) != (lock_gen & 0xffff) {
                    return None;
                }
                let p = self.meta.data.profiles.get(f.profile)?;
                Some(CockpitTargetFacts {
                    id: idx as u32,
                    life: f.generation,
                    team: f.team,
                    name: ContactName::Craft(f.profile),
                    hp: f.health as f32,
                    max_hp: f.max_health as f32,
                    position: f.pose.position,
                    radius: (p.bounds_max[0] - p.bounds_min[0]).abs() * 0.5,
                })
            }
            SpaceLockTargetKind::Object => {
                let slot = *self.meta.building_by_index.get(&idx)?;
                let b = &self.meta.data.buildings[slot];
                if let Some(sys) = mission.and_then(|m| m.system_for_building(idx)) {
                    if !sys.state.alive {
                        return None;
                    }
                    let [hp, max_hp] = sys.state.health?;
                    return Some(CockpitTargetFacts {
                        id: idx as u32,
                        life: lock_gen,
                        team: sys.state.team,
                        name: ContactName::Building(slot),
                        hp,
                        max_hp,
                        position: b.center,
                        radius: b.radius,
                    });
                }
                let state = self.building_states.get(slot).and_then(|s| *s)?;
                if !state.alive {
                    return None;
                }
                Some(CockpitTargetFacts {
                    id: idx as u32,
                    life: lock_gen,
                    team: state.team,
                    name: ContactName::Building(slot),
                    hp: state.health,
                    max_hp: state.max_health,
                    position: b.center,
                    radius: b.radius,
                })
            }
            SpaceLockTargetKind::None => None,
        }
    }

    /// The gun an own chair works, as `Cockpit::read` gives a local one.
    fn gun_from_own(&self, own: &OwnChairState, own_team: u8, mission: Option<&Mission>) -> Option<Cockpit> {
        let building = usize::from(own.turret_building);
        let slot = *self.meta.building_by_index.get(&building)?;
        let gun = self.target_facts(SpaceLockTargetKind::Object, building, 0, mission);
        let target = own.target.as_ref().and_then(|t| {
            let kind = match t.kind {
                1 => SpaceLockTargetKind::Fighter,
                2 => SpaceLockTargetKind::Object,
                _ => return None,
            };
            self.target_facts(kind, usize::from(t.target_idx), t.target_gen, mission)
        });
        Some(Cockpit::gun(
            GunInput {
                slot,
                building,
                generation: 0,
                team: own_team,
                hull: gun.map_or(0., |g| g.hp),
                hull_max: gun.map_or(0., |g| g.max_hp),
                weapon: &self.meta.data.buildings[slot].turret.as_ref()?.weapon,
                heat: f64::from(own.heat),
                overheated: own.overheated,
                cooldown: f64::from(own.cooldown),
            },
            target,
        ))
    }

    /// Immediately updates the latest published frame's own mount/chair/cockpit when a `0x91`
    /// correction arrives, without waiting for the next 20 Hz `BNS1` snapshot.
    pub(crate) fn apply_own_to_latest(
        &self,
        own_team: u8,
        mission: Option<&Mission>,
        history: &mut History,
    ) {
        let Some(frame) = history.latest_mut() else {
            return;
        };
        let (mount, chair, cockpit, fighter_lock, gunner_aim) =
            self.build_own_fields(own_team, mission, frame.tick, Some(frame));
        frame.mount = mount;
        frame.chair = chair;
        frame.cockpit = cockpit;
        frame.fighter_lock = fighter_lock;
        frame.gunner_aim = gunner_aim;
    }

    /// Publishes one complete Space snapshot without a `Mission` view (used by
    /// headless allocation and receiver tests).
    pub fn publish_snapshot_headless(&mut self, tick: u32, own_team: u8, history: &mut History) {
        self.publish_snapshot(tick, own_team, None, history);
    }

    /// Publishes one complete Space snapshot at authority `tick` into the shared [`History`].
    pub(crate) fn publish_snapshot(
        &mut self,
        tick: u32,
        own_team: u8,
        mission: Option<&Mission>,
        history: &mut History,
    ) {
        if tick == 0 || (tick <= self.last_pub_tick && !self.dirty_fields) {
            return;
        }
        self.dirty_fields = false;
        let prev_tick = if self.last_pub_tick > 0 && self.last_pub_tick < tick {
            self.last_pub_tick
        } else {
            tick.saturating_sub(1)
        };
        // Even before the first authored clock arrives, the snapshot tick
        // places the asteroid field and sets the time to restore after prediction.
        self.world_anims.sync_from_applied(&self.anim_clocks, tick, None);

        let (mount, chair, cockpit, fighter_lock, gunner_aim) =
            self.build_own_fields(own_team, mission, tick, history.latest());
        let frame = &mut self.scratch;
        frame.tick = tick.into();
        frame.prev_tick = Some(prev_tick.into());
        frame.labels = Some(self.meta.names.clone());
        frame.radar = self.meta.radar;
        frame.points_visible = mission.map_or([false; 2], Mission::points_shown);
        frame.mission = mission.and_then(|m| m.score(tick.into()));
        frame.mount = mount;
        frame.chair = chair;
        frame.cockpit = cockpit;
        frame.fighter_lock = fighter_lock;
        frame.gunner_aim = gunner_aim;
        frame.systems.clear();

        // 1. Fighters in slot order (`0x0211`).
        frame.hulls.clear();
        let mut gunners = [false; MAX_FIGHTERS];
        for &(mount, seat) in self.seated.iter().flatten() {
            if seat != 0 {
                gunners[usize::from(mount)] = true;
            }
        }
        for (slot, entry) in self.fighters.iter().enumerate() {
            let Some(f) = entry else {
                self.prev_fighters[slot] = None;
                continue;
            };
            let (previous, map_fire_until) = match self.prev_fighters[slot] {
                Some((gen, prev_pose, until)) if gen == f.generation => (prev_pose, until),
                _ => (f.pose, 0),
            };
            let piloted = self.pilots[slot].is_some() || (mount == Some(slot) && cockpit.is_some_and(|c| c.seat == 0));
            frame.hulls.push(Hull {
                id: slot,
                generation: f.generation,
                class: self.meta.profile_hashes[f.profile],
                team: f.team,
                previous,
                current: f.pose,
                health: f.health,
                max_health: f.max_health,
                min_speed: f.min_speed,
                max_speed: f.max_speed,
                boost_speed: self.meta.data.profiles[f.profile].boost_speed,
                thrusting: f.thrusting,
                piloted,
                has_gunner: gunners[slot],
                map_fire_until,
                pilot_unit: self.pilots[slot],
                velocity: f.velocity,
                state: f.state,
                mobile_spawn: f.mobile_spawn,
                // The trick is not on the wire (the own craft's comes with its prediction).
                ..Default::default()
            });
        }

        // 2. Animated frigate / world-anim props (`0x0213`).
        frame.props.clear();
        for (i, obj) in self.world_anims.objects.iter().enumerate() {
            // The opening animated snapshot (join, epoch reset, or replay seek)
            // moves from the tick before as the clocks place it, never sliding
            // from base_matrix even if an earlier snapshot published before
            // the clocks arrived.
            let continuous = self.last_pub_tick > 0 && self.last_pub_tick < tick
                && (self.anim_published || self.world_anims.has_asteroid_motion(i));
            let prev = if continuous {
                self.prev_prop_matrices[i]
            } else {
                obj.prev_matrix
            };
            if let Some(slot) = self.prev_prop_matrices.get_mut(i) {
                *slot = obj.live_matrix;
            }
            frame.props.push(Moving {
                instance: obj.prop_instance,
                previous: prev,
                current: obj.live_matrix,
            });
        }
        self.anim_published = self.anim_heard || self.world_anims.group_count() == 0;
        frame.props.sort_unstable_by_key(|p| p.instance);

        // 3. Ship turret aims (`0x0215` tag 0).
        frame.turrets.clear();
        for (i, &bidx) in self.meta.data.turret_buildings.iter().enumerate() {
            let cur = self.turret_aims[i];
            let prev = self.prev_turret_aims[i];
            self.prev_turret_aims[i] = cur;
            let Some(&slot) = self.meta.building_by_index.get(&bidx) else { continue };
            let building = &self.meta.data.buildings[slot];
            let Some(turret) = &building.turret else { continue };
            let state = self.building_states[slot];
            let alive = state.map_or(true, |s| s.alive);
            use bfe_sim::space::objects::SpaceTurretPilotType;
            let held = alive && match turret.pilot_type {
                SpaceTurretPilotType::SelfPiloted => true,
                SpaceTurretPilotType::Remote => chair.is_some_and(|c| c.building == bidx)
                    || self.occupied_guns.get(i).copied().unwrap_or(false),
                SpaceTurretPilotType::Player => false,
            };
            frame.turrets.push(Aim {
                building: bidx,
                class: self.meta.building_hashes[slot],
                weapon: self.turret_weapons[i],
                position: building.center,
                previous: prev,
                current: cur,
                yaw_rate: turret.turn_rate as f32,
                pitch_rate: turret.pitch_rate as f32,
                alive,
                health: state.map(|s| s.health),
                held,
                ..Default::default()
            });
        }
        frame.turrets.sort_unstable_by_key(|t| t.building);

        // 4. Ordnance guided rounds + launches / impacts / deaths (`0x0214`) + doors (`0x0215`).
        frame.rounds.clear();
        frame.launches.clear();
        frame.deaths.clear();
        frame.door_events.clear();
        for ev in self.pending_door_events.drain(..) {
            if frame.door_events.len() < frame.door_events.capacity() {
                frame.door_events.push(ev);
            }
        }
        self.next_guided.clear();
        for g in &self.guided {
            let Some(&weapon) = self.meta.data.weapon_hashes.get(usize::from(g.weapon_idx)) else {
                continue;
            };
            let pos = decode_pos_u24(&self.bounds, g.pos);
            let vel = decode_vel(g.vel, 8.0);
            let prev = self
                .prev_guided
                .iter()
                .find(|(serial, _)| *serial == g.serial)
                .map_or(pos, |(_, p)| *p);
            self.next_guided.push((g.serial, pos));
            frame.rounds.push((
                usize::from(g.slot),
                Round {
                    serial: g.serial.into(),
                    weapon,
                    team: 0,
                    born: 0,
                    tick: tick.into(),
                    origin: pos,
                    previous: prev,
                    position: pos,
                    initial_velocity: vel,
                    velocity: vel,
                    active: true,
                    contact: None,
                    blast: false,
                    source_body: None,
                    barrel: None,
                    ..Default::default()
                },
            ));
        }
        std::mem::swap(&mut self.prev_guided, &mut self.next_guided);

        if self.has_pending_events
            || !self.held_launches.is_empty()
            || !self.held_impacts.is_empty()
            || !self.held_deaths.is_empty()
        {
            // Held events first (each with its own snapshot tick), then this
            // snapshot's; the rings drop what an earlier frame already drew.
            let live = self.has_pending_events;
            self.has_pending_events = false;
            let pending_at = if self.pending_tick == 0 { tick } else { self.pending_tick };
            let launches = self.held_launches.iter().copied().chain(
                self.pending_events.launches.iter().filter(|_| live).map(|l| (pending_at, *l)),
            );
            // The wire sends one launch per projectile. Local audio fires once per
            // weapon tick. Fold contiguous rounds up to the authored salvo size.
            let mut following = None;
            for (field_tick, l) in launches {
                if !mark_seen_u16(
                    &mut self.seen_launches,
                    &mut self.seen_launch_len,
                    &mut self.seen_launch_at,
                    l.serial,
                ) {
                    continue;
                }
                let Some(&weapon) = self.meta.data.weapon_hashes.get(usize::from(l.weapon_idx))
                else {
                    continue;
                };
                // Every fresh launch belongs to this snapshot window; clamp `born`
                // into `(prev_tick, tick]` so `SpaceEffects` never skips boundary-tick shots.
                let fired_at = field_tick.saturating_sub(u32::from(l.tick_offset));
                let born = fired_at.clamp(prev_tick.saturating_add(1), tick);
                let origin = decode_pos_u24(&self.bounds, l.origin);
                let vel = decode_vel(l.vel, 8.0);
                let key = (fired_at, l.weapon_idx, l.team, l.serial);
                let remaining = match following {
                    Some((expected, left)) if expected == key => left,
                    _ => {
                        frame.launches.push((weapon, origin));
                        mark_map_shot(frame, &self.fighters, &self.meta.data.profiles, l.team, weapon, origin, fired_at);
                        self.simultaneous_rounds[usize::from(l.weapon_idx)]
                    }
                };
                following = (remaining > 1).then_some((
                    (fired_at, l.weapon_idx, l.team, l.serial.wrapping_add(1)), remaining - 1,
                ));
                let serial = l.serial.into();
                if let Some((_, existing)) = frame.rounds.iter_mut().find(|(_, r)| r.serial == serial)
                {
                    existing.born = born.into();
                    existing.origin = origin;
                    existing.initial_velocity = vel;
                } else {
                    frame.rounds.push((
                        (l.serial as usize) % bfe_sim::space::combat::MAX_SPACE_PROJECTILES,
                        Round {
                            serial,
                            weapon,
                            team: i32::from(l.team),
                            born: born.into(),
                            tick: tick.into(),
                            origin,
                            previous: origin,
                            position: origin,
                            initial_velocity: vel,
                            velocity: vel,
                            active: true,
                            contact: None,
                            blast: false,
                            source_body: None,
                            barrel: None,
                            ..Default::default()
                        },
                    ));
                }
            }
            let impacts = self.held_impacts.iter().copied().chain(
                self.pending_events.impacts.iter().filter(|_| live).map(|i| (pending_at, *i)),
            );
            for (field_tick, imp) in impacts {
                if !mark_seen_u16(
                    &mut self.seen_impacts,
                    &mut self.seen_impact_len,
                    &mut self.seen_impact_at,
                    imp.serial,
                ) {
                    continue;
                }
                let Some(&weapon) = self.meta.data.weapon_hashes.get(usize::from(imp.weapon_idx))
                else {
                    continue;
                };
                let hit_tick = field_tick.saturating_sub(u32::from(imp.tick_offset));
                let pos = decode_pos_u24(&self.bounds, imp.pos);
                let normal = imp.oct_normal.map(unpack_oct_normal);
                let serial = imp.serial.into();
                frame.rounds.push((
                    (imp.serial as usize) % bfe_sim::space::combat::MAX_SPACE_PROJECTILES,
                    Round {
                        serial,
                        weapon,
                        team: 0,
                        born: 0,
                        tick: hit_tick.into(),
                        origin: pos,
                        previous: pos,
                        position: pos,
                        initial_velocity: [0.0; 3],
                        velocity: [0.0; 3],
                        active: false,
                        contact: Some(Contact {
                            shield: imp.shield,
                            rigid: imp.rigid,
                            normal,
                            fighter: None,
                            building: None,
                        }),
                        blast: imp.blast,
                        source_body: None,
                        barrel: None,
                        ..Default::default()
                    },
                ));
            }
            let deaths = self.held_deaths.iter().chain(self.pending_events.deaths.iter().filter(|_| live));
            for d in deaths {
                if !mark_seen_death(
                    &mut self.seen_deaths,
                    &mut self.seen_death_len,
                    &mut self.seen_death_at,
                    SeenDeath { is_building: d.is_building, class_idx: d.class_idx, pos: d.pos, tick },
                ) {
                    continue;
                }
                let class = if d.is_building {
                    self.meta
                        .building_by_index
                        .get(&usize::from(d.class_idx))
                        .and_then(|&slot| self.meta.building_hashes.get(slot))
                        .copied()
                } else {
                    self.meta
                        .profile_hashes
                        .get(usize::from(d.class_idx))
                        .copied()
                };
                // A building's own name, as a local frame names it; a craft has none.
                let name = d.is_building.then(|| self.meta.building_by_index.get(&usize::from(d.class_idx)))
                    .flatten()
                    .and_then(|&slot| self.meta.data.buildings.get(slot))
                    .map_or(0, |b| audio_control::swbf2::zero_hash(&b.name));
                if let Some(class) = class {
                    frame.deaths.push(Destruction {
                        class,
                        name,
                        position: decode_pos_u24(&self.bounds, d.pos),
                    });
                }
            }
            self.pending_events.launches.clear();
            self.pending_events.impacts.clear();
            self.pending_events.deaths.clear();
            self.held_launches.clear();
            self.held_impacts.clear();
            self.held_deaths.clear();
            self.pending_tick = 0;
        }

        for h in &frame.hulls {
            self.prev_fighters[h.id] = Some((h.generation, h.current, h.map_fire_until));
        }
        history.publish(&mut self.scratch);
        self.last_pub_tick = tick;
    }
}

/// Launches carry no shooter ID. Use the closest occupied craft of that
/// team with that weapon, within reach of a muzzle at the time of the shot.
fn mark_map_shot(
    frame: &mut Frame, fighters: &[Option<FighterWireState>], profiles: &[SpaceFlightProfile],
    team: u8, weapon: u32, origin: [f64; 3], fired_at: u32,
) {
    use bfe_sim::space::{
        combat::PROVISIONAL_MIN_MUZZLE_DISTANCE,
        flight::{PROVISIONAL_DEFAULT_MUZZLE_PAD, PROVISIONAL_MIN_SHOT_INTERVAL},
        SPACE_FIXED_DT,
    };
    let elapsed = f64::from(frame.tick.saturating_sub(fired_at)) * SPACE_FIXED_DT;
    let source = frame.hulls.iter_mut().filter_map(|h| {
        if h.team != team || !(h.piloted || h.has_gunner) { return None; }
        let profile = profiles.get(fighters.get(h.id)?.as_ref()?.profile)?;
        let gun = profile.weapons.iter().find(|w| zero_hash(&w.name) == weapon)?;
        let delay = (gun.shot_delay.max(PROVISIONAL_MIN_SHOT_INTERVAL) / SPACE_FIXED_DT).ceil() as u32;
        let distance_sq = (0..3)
            .map(|i| (h.current.position[i] - h.velocity[i] * elapsed - origin[i]).powi(2))
            .sum::<f64>();
        let radius = gun.muzzles.iter().map(|p| p.iter().map(|x| x * x).sum::<f64>().sqrt())
            .fold((profile.bounds_max[2] + PROVISIONAL_DEFAULT_MUZZLE_PAD).max(PROVISIONAL_MIN_MUZZLE_DISTANCE), f64::max);
        // Launch and hull can be sampled a movement tick apart.
        let reach = radius + profile.boost_speed.max(profile.max_speed) * SPACE_FIXED_DT;
        (distance_sq <= reach * reach).then_some((distance_sq, h, delay))
    }).min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, h, delay)) = source {
        h.map_fire_until = h.map_fire_until.max(fired_at.saturating_add(delay));
    }
}

/// 60 Hz client-side own-craft and chair-turret predictor with smooth exponential
/// error correction. Runs on [`Replay`] using the exact same `SpaceFighter::step_tick`,
/// `advance_pilot_stick` and `advance_gunner_aim` as the server, and its [`ShipGun`]
/// for the gun of a chair.
pub struct SpacePredictor {
    pub meta: Arc<SpaceClientMeta>,
    flight_bounds: Option<SpaceBounds>,
    collision: Collision,
    world: usize,
    flags: Vec<u8>,
    pending_scratch: Vec<(u32, u32, u32, PilotControls)>,
    /// Scratch poses for craft prediction and the local bodies they move
    /// (object, body, local box). The receiver keeps the shown poses intact.
    anims: SpaceWorldAnims,
    anim_bodies: Vec<(usize, u32, [f64; 3], [f64; 3])>,
    active_pilot: Option<(u16, u32, u8, u32)>,
    prev_pose: Pose,
    cur_pose: Pose,
    pos_offset: [f64; 3],
    rot_offset: Quaternion,
    prev_gunner_aim: Option<[f64; 3]>,
    gunner_aim: Option<[f64; 3]>,
    airspeed: f64,
    velocity: [f64; 3],
    flight_state: SpaceFlightState,
    trick: SpaceTrick,
    active_chair: Option<(u16, Chair)>,
    prev_chair_aim: [f64; 2],
    cur_chair_aim: [f64; 2],
    chair_offset: [f64; 2],
    pub(crate) gun: ShipGun,
    last_own_rev: u32,
    last_replayed_seq: u32,
    last_replayed_tick: u32,
    pub(crate) override_pose: Option<OwnSpaceOverride>,
    pub corrections: u32,
    pub worst_error: f64,
    pub snaps: u32,
}

fn pose_of_fighter(f: &SpaceFighter) -> Pose {
    Pose {
        position: f.position,
        rotation: f.quaternion,
        bank: f.bank,
        gear: f.gear,
    }
}

fn quat_from_arr(q: [f64; 4]) -> Quaternion {
    Quaternion::new(q[0], q[1], q[2], q[3])
}

fn quat_angle(a: &Quaternion, b: &Quaternion) -> f64 {
    let dot = (a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w).abs().min(1.0);
    2.0 * dot.acos()
}

/// Each sweep needs both ends of this tick. Start each reconciliation afresh
/// because a correction can rewind or change the clocks. Within one replay
/// the preceding tick's pose is already exact, including hierarchy overrides.
fn replay_animated_tick(anims: &mut SpaceWorldAnims, space: &OnlineSpace, tick: u32, first: bool) {
    let previous = tick.wrapping_sub(1);
    if first && previous != 0 && previous == space.world_anims.sim_tick && !space.dirty_fields {
        for (object, shown) in anims.objects.iter_mut().zip(&space.world_anims.objects) {
            object.prev_matrix = shown.live_matrix;
        }
    } else {
        if first {
            anims.pose_from_clocks(&space.anim_clocks, f64::from(previous));
        }
        for object in &mut anims.objects {
            object.prev_matrix = object.live_matrix;
        }
    }
    anims.pose_from_clocks(&space.anim_clocks, f64::from(tick));
    anims.sim_tick = tick;
}

/// Apply an already evaluated pose, leaving stationary bodies alone.
fn place_animated(
    anims: &SpaceWorldAnims,
    bodies: &[(usize, u32, [f64; 3], [f64; 3])],
    collision: &mut bfe_sim::collision::State,
) {
    for &(object, kernel, lo, hi) in bodies {
        let (Some(o), Some(body)) = (anims.objects.get(object), collision.bodies.get_mut(kernel as usize)) else { continue };
        if body.matrix == o.live_matrix {
            continue;
        }
        body.bounds = crate::online::props::transform_aabb(lo, hi, &o.live_matrix);
        body.matrix = o.live_matrix;
        body.inverse = o.live_inverse;
    }
}

fn vec_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

impl SpacePredictor {
    pub fn new(meta: Arc<SpaceClientMeta>, collision: Collision, world: usize) -> Self {
        let flags_len = collision
            .borrow()
            .state
            .worlds
            .get(world)
            .map_or(64, |w| w.order.len().max(64));
        Self {
            gun: ShipGun::new(&meta),
            meta,
            flight_bounds: None,
            collision,
            world,
            flags: vec![0u8; flags_len],
            pending_scratch: Vec::with_capacity(128),
            anims: SpaceWorldAnims::default(),
            anim_bodies: Vec::new(),
            active_pilot: None,
            prev_pose: Pose::default(),
            cur_pose: Pose::default(),
            pos_offset: [0.0; 3],
            rot_offset: Quaternion::default(),
            prev_gunner_aim: None,
            gunner_aim: None,
            airspeed: 0.0,
            velocity: [0.0; 3],
            flight_state: SpaceFlightState::Landed,
            trick: SpaceTrick::None,
            active_chair: None,
            prev_chair_aim: [0.0; 2],
            cur_chair_aim: [0.0; 2],
            chair_offset: [0.0; 2],
            last_own_rev: 0,
            last_replayed_seq: 0,
            last_replayed_tick: 0,
            override_pose: None,
            corrections: 0,
            worst_error: 0.0,
            snaps: 0,
        }
    }

    pub fn reset(&mut self) {
        self.active_pilot = None;
        self.active_chair = None;
        self.gun.leave();
        self.pos_offset = [0.0; 3];
        self.rot_offset = Quaternion::default();
        self.prev_gunner_aim = None;
        self.gunner_aim = None;
        self.chair_offset = [0.0; 2];
        self.override_pose = None;
        self.last_own_rev = 0;
        self.last_replayed_seq = 0;
        self.last_replayed_tick = 0;
    }

    /// Reconciles against the latest `0x91` correction and replays all unacknowledged
    /// commands in `sender.history` on the server's tick schedule through the exact
    /// server flight/terminal math and quantized `PILOT` wire controls.
    /// The bodies of the world-animated buildings, so a replayed craft meets
    /// a frigate where it is at each replayed tick, as the server's does.
    /// The battle's Space buildings' prop instances, in building order.
    pub fn building_instances(&self) -> impl Iterator<Item = usize> + '_ {
        self.meta.data.buildings.iter().map(|b| b.instance)
    }

    pub fn attach_animated_bodies(&mut self, bodies: &[crate::online::props::AnimatedBodies]) {
        self.anims = self.meta.data.world_anims.clone();
        self.anim_bodies.clear();
        for (instance, looks) in bodies {
            let Some(object) = self.anims.objects.iter().position(|o| o.prop_instance == *instance) else { continue };
            // Replay uses local collision slots, which can differ from the server's.
            self.anims.objects[object].bodies = looks.map(|look| look.map(|(body, lo, hi)| {
                (body, [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])
            }));
            self.anim_bodies.extend(looks.iter().flatten().map(|&(body, lo, hi)| (object, body, lo, hi)));
        }
    }

    /// Only the mission can designate landing regions. Reuse the map's own
    /// oriented boxes and the same static deck probe as the authority.
    pub(super) fn set_landing_regions(&mut self, indices: &[usize]) -> Result<(), &'static str> {
        let mut bounds = self.meta.data.bounds.clone();
        bounds.landing_zones.clear();
        for (slot, &index) in indices.iter().enumerate() {
            let region = bounds.authored_regions.get(index).ok_or("unknown Space landing region")?.clone();
            if bounds.add_landing_region(region) != slot {
                return Err("duplicate Space landing region");
            }
        }
        let mut collision = self.collision.borrow_mut();
        for slot in 0..indices.len() {
            bounds.sample_landing_zone_floor(slot, &self.meta.data.pads, &mut collision, self.world);
        }
        self.flight_bounds = Some(bounds);
        Ok(())
    }

    pub fn frame(&mut self, receiver: &Receiver, sender: &Sender) {
        let Some(space) = receiver.space_online.as_deref() else {
            self.override_pose = None;
            return;
        };
        let Some(own_body) = &space.own_body else {
            self.active_pilot = None;
            self.active_chair = None;
            self.gun.leave();
            self.override_pose = None;
            return;
        };
        let newest_seq = sender.history.newest_sequence();
        let new_correction = space.own_revision != self.last_own_rev;
        if !new_correction && newest_seq == self.last_replayed_seq && self.override_pose.is_some() {
            return;
        }
        let own_gen = receiver.own.generation.max(0.0) as u32;
        let held_pilot = sender
            .history
            .held_pilot(space.own_ack_seq, receiver.own.generation);
        let mut pending = std::mem::take(&mut self.pending_scratch);
        pending.clear();
        pending.extend(sender.history.space_pending(space.own_ack_seq));
        match own_body {
            OwnSpaceBody::Pilot(own) => {
                self.reconcile_pilot(
                    own,
                    i32::from(receiver.own.team),
                    own_gen,
                    space,
                    held_pilot,
                    new_correction,
                    &pending,
                );
            }
            OwnSpaceBody::Chair(chair) => {
                self.reconcile_chair(
                    chair,
                    own_gen,
                    space.own_ack_seq,
                    space.own_ack_tick,
                    held_pilot,
                    new_correction,
                    &pending,
                );
            }
        }
        self.pending_scratch = pending;
        self.last_own_rev = space.own_revision;
        self.last_replayed_seq = newest_seq;
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_pilot(
        &mut self,
        own: &OwnPilotState,
        team: i32,
        own_gen: u32,
        space: &OnlineSpace,
        held_pilot: PilotControls,
        new_correction: bool,
        pending: &[(u32, u32, u32, PilotControls)],
    ) {
        let (ack_seq, ack_tick) = (space.own_ack_seq, space.own_ack_tick);
        let prof_idx = usize::from(own.profile);
        let pad = self
            .meta
            .data
            .fighter_pad_indices
            .get(usize::from(own.fighter_id))
            .and_then(|&pi| self.meta.data.pads.get(pi))
            .or_else(|| self.meta.pad_for_profile.get(prof_idx));
        let (Some(profile), Some(pad), Some(&class_hash)) = (
            self.meta.data.profiles.get(prof_idx),
            pad,
            self.meta.profile_hashes.get(prof_idx),
        ) else {
            return;
        };
        let identity = (own.fighter_id, own.fighter_gen, own.seat, class_hash);
        let same_craft = self.active_pilot == Some(identity);
        let compare_tick = self.last_replayed_tick;
        let old_visual = same_craft.then(|| {
            let old_pos = std::array::from_fn(|i| self.cur_pose.position[i] + self.pos_offset[i]);
            let mut old_rot = self.rot_offset;
            old_rot.multiply(&quat_from_arr(self.cur_pose.rotation));
            (old_pos, old_rot, self.flight_state)
        });
        self.active_chair = None;
        self.gun.leave();

        let mut fighter = restore_fighter_from_own(own, profile, pad, team);
        let mut stick = own.stick;
        let mut boarding_use = own.boarding_use;
        // The double taps go on from the authority's at the acknowledged tick.
        let mut taps = own.taps;
        let mut gunner_angles = own.gunner_angles;
        let mut prev_pose = pose_of_fighter(&fighter);
        // An acknowledgement can overtake the last prediction. Compare
        // at the same tick even then: counting ordinary forward travel as
        // error repeatedly drags a fast craft back toward its old position.
        let mut at_old_tick = (same_craft && compare_tick != 0 && ack_tick >= compare_tick).then(|| {
            let elapsed = if fighter.state == SpaceFlightState::Flying {
                f64::from((ack_tick - compare_tick).min(9)) * STEP_DT
            } else {
                0.
            };
            (
                std::array::from_fn(|i| fighter.position[i] - fighter.velocity[i] * elapsed),
                quat_from_arr(fighter.quaternion),
                fighter.state,
            )
        });
        let mut last_seq = ack_seq;
        let mut gunner_dir = if own.is_gunner {
            let mut tmp = gunner_angles;
            Some(advance_gunner_aim(
                &mut tmp,
                Default::default(),
                NO_AIM_LIMITS,
                fighter.forward(),
                fighter.right(),
                fighter.up(),
                0.0,
            ))
        } else {
            None
        };

        let mut prev_gunner_dir = gunner_dir;
        let mut has_mine = false;
        let mut max_cmd_tick = ack_tick;
        for &(cmd_tick, _seq, cmd_gen, _) in pending {
            if cmd_gen == own_gen {
                has_mine = true;
                max_cmd_tick = max_cmd_tick.max(cmd_tick);
            }
        }
        let end_tick = if has_mine {
            max_cmd_tick
                .max(ack_tick.saturating_add(1))
                .min(ack_tick.saturating_add(120))
        } else {
            ack_tick
        };

        let mut collision = self.collision.borrow_mut();
        let needed = collision
            .state
            .worlds
            .get(self.world)
            .map_or(0, |w| w.order.len());
        if self.flags.len() < needed {
            self.flags.resize(needed, 0);
        }
        collision.body_flags_u8(self.world as u32, &mut self.flags[..needed]);

        let mut held = quantize_pilot_controls(held_pilot);
        let mut cursor = 0usize;
        let mut moved_bodies = false;
        for tick in ack_tick.saturating_add(1)..=end_tick {
            held.clear_edges();
            while cursor < pending.len() && pending[cursor].0 <= tick {
                let (_cmd_tick, seq, cmd_gen, raw_controls) = pending[cursor];
                cursor += 1;
                if cmd_gen != own_gen {
                    continue;
                }
                let mut c = quantize_pilot_controls(raw_controls);
                c.carry_edges(held);
                held = c;
                last_seq = seq;
            }
            (prev_pose, prev_gunner_dir) = (pose_of_fighter(&fighter), gunner_dir);
            let flying = own.seat == 0 && fighter.state == SpaceFlightState::Flying;
            let fl = advance_pilot_stick(&mut stick, &mut boarding_use, &mut taps, flying, held, STEP_DT);
            if own.seat == 0 {
                // The server moves frigates and asteroids before the craft step.
                if !self.anim_bodies.is_empty() {
                    replay_animated_tick(&mut self.anims, space, tick, !moved_bodies);
                    place_animated(&self.anims, &self.anim_bodies, &mut collision.state);
                    moved_bodies = true;
                }
                fighter.pending_input = fl;
                fighter.step_tick_with_motion(
                    STEP_DT,
                    profile,
                    pad,
                    self.flight_bounds.as_ref().unwrap_or(&self.meta.data.bounds),
                    &mut collision,
                    self.world,
                    &mut self.flags,
                    &self.anims,
                );
            } else {
                fighter.extrapolate_attitude(STEP_DT);
                // Left at the server's last word, the hull would lurch at each new one.
                let velocity = fighter.velocity;
                for (at, v) in fighter.position.iter_mut().zip(velocity) {
                    *at += v * STEP_DT;
                }
                gunner_dir = Some(advance_gunner_aim(
                    &mut gunner_angles,
                    fl,
                    profile.seat_aim_limits[usize::from(own.seat).min(5)],
                    fighter.forward(),
                    fighter.right(),
                    fighter.up(),
                    STEP_DT,
                ));
            }
            if same_craft && compare_tick != 0 && tick == compare_tick {
                at_old_tick = Some((
                    fighter.position,
                    quat_from_arr(fighter.quaternion),
                    fighter.state,
                ));
            }
        }
        if space.world_anims.sim_tick == 0 && !self.anim_bodies.is_empty() {
            // An own correction can precede the first complete snapshot.
            self.anims.pose_from_clocks(&space.anim_clocks, f64::from(ack_tick));
            place_animated(&self.anims, &self.anim_bodies, &mut collision.state);
        } else if moved_bodies {
            // The receiver already evaluated the snapshot the frame shows.
            place_animated(&space.world_anims, &self.anim_bodies, &mut collision.state);
        }
        drop(collision);

        let cur_pose = pose_of_fighter(&fighter);
        if new_correction {
            if let Some((old_pos, old_rot, old_state)) = old_visual {
                let (ref_pos, ref_rot, ref_state) = at_old_tick.unwrap_or((
                    cur_pose.position,
                    quat_from_arr(cur_pose.rotation),
                    fighter.state,
                ));
                let err = vec_dist(old_pos, ref_pos);
                let ang = quat_angle(&old_rot, &ref_rot);
                let state_jump = (old_state == SpaceFlightState::Landed)
                    != (ref_state == SpaceFlightState::Landed);
                if state_jump || err > 1e-4 || ang > 1e-4 {
                    self.corrections += 1;
                    self.worst_error = self.worst_error.max(err);
                }
                let snap_m = if ref_state == SpaceFlightState::Flying {
                    super::hull_replay::flight_snap_distance(fighter.airspeed)
                } else {
                    8.0
                };
                if state_jump || err > snap_m || ang > ROT_SNAP_RAD {
                    self.pos_offset = [0.0; 3];
                    self.rot_offset = Quaternion::default();
                    self.snaps += 1;
                } else if err > 1e-4 || ang > 1e-4 {
                    self.pos_offset = std::array::from_fn(|i| old_pos[i] - ref_pos[i]);
                    let mut inv = ref_rot;
                    inv.invert();
                    let mut delta = old_rot;
                    delta.multiply(&inv);
                    self.rot_offset = delta;
                } else {
                    self.pos_offset = [0.0; 3];
                    self.rot_offset = Quaternion::default();
                }
            } else {
                self.pos_offset = [0.0; 3];
                self.rot_offset = Quaternion::default();
            }
        } else if !same_craft {
            self.pos_offset = [0.0; 3];
            self.rot_offset = Quaternion::default();
        }
        self.active_pilot = Some(identity);
        self.last_replayed_seq = last_seq;
        self.last_replayed_tick = end_tick;
        self.prev_pose = prev_pose;
        self.cur_pose = cur_pose;
        self.prev_gunner_aim = prev_gunner_dir;
        self.gunner_aim = gunner_dir;
        self.airspeed = fighter.airspeed;
        self.velocity = fighter.velocity;
        self.flight_state = fighter.state;
        self.trick = fighter.trick;
    }

    #[allow(clippy::too_many_arguments)]
    fn reconcile_chair(
        &mut self,
        chair_state: &OwnChairState,
        own_gen: u32,
        ack_seq: u32,
        ack_tick: u32,
        held_pilot: PilotControls,
        new_correction: bool,
        pending: &[(u32, u32, u32, PilotControls)],
    ) {
        let Some(tmeta) = self
            .meta
            .turrets_by_building
            .get(&usize::from(chair_state.turret_building))
        else {
            return;
        };
        let same_chair = self
            .active_chair
            .is_some_and(|(tb, _)| tb == chair_state.turret_building);
        let compare_tick = self.last_replayed_tick;
        let old_visual = same_chair.then(|| {
            [
                self.cur_chair_aim[0] + self.chair_offset[0],
                self.cur_chair_aim[1] + self.chair_offset[1],
            ]
        });
        self.active_pilot = None;
        self.pos_offset = [0.0; 3];
        self.rot_offset = Quaternion::default();

        // The gun turns after the gunner's aim at its own speed, as the server's
        // does: his view follows the gun his shots leave.
        self.gun.confirm(chair_state, own_gen, ack_tick);
        let mut wish = chair_state.aim;
        let mut aim = [chair_state.turret_yaw, chair_state.turret_pitch];
        let mut prev_aim = aim;
        let mut at_old_tick =
            (same_chair && compare_tick != 0 && ack_tick == compare_tick).then_some(aim);
        let mut has_mine = false;
        let mut max_cmd_tick = ack_tick;
        for &(cmd_tick, _seq, cmd_gen, _) in pending {
            if cmd_gen == own_gen {
                has_mine = true;
                max_cmd_tick = max_cmd_tick.max(cmd_tick);
            }
        }
        let end_tick = if has_mine {
            max_cmd_tick
                .max(ack_tick.saturating_add(1))
                .min(ack_tick.saturating_add(120))
        } else {
            ack_tick
        };

        let mut held = quantize_pilot_controls(held_pilot);
        let mut cursor = 0usize;
        let mut last_seq = ack_seq;
        for tick in ack_tick.saturating_add(1)..=end_tick {
            held.clear_edges();
            while cursor < pending.len() && pending[cursor].0 <= tick {
                let (_cmd_tick, seq, cmd_gen, raw_controls) = pending[cursor];
                cursor += 1;
                if cmd_gen != own_gen {
                    continue;
                }
                let mut c = quantize_pilot_controls(raw_controls);
                c.carry_edges(held);
                held = c;
                last_seq = seq;
            }
            self.gun.step(tick, &mut wish, &held, STEP_DT);
            [prev_aim, aim] = self.gun.turn().unwrap_or([aim; 2]);
            if same_chair && compare_tick != 0 && tick == compare_tick {
                at_old_tick = Some(aim);
            }
        }
        if new_correction {
            if let Some(old) = old_visual {
                let ref_aim = at_old_tick.unwrap_or(aim);
                let dy = (old[0] - ref_aim[0]).sin().atan2((old[0] - ref_aim[0]).cos());
                let dp = old[1] - ref_aim[1];
                if dy.abs() > CHAIR_SNAP_RAD || dp.abs() > CHAIR_SNAP_RAD {
                    self.chair_offset = [0.0; 2];
                    self.snaps += 1;
                    self.corrections += 1;
                } else if dy.abs() > 1e-4 || dp.abs() > 1e-4 {
                    self.chair_offset = [dy, dp];
                    self.corrections += 1;
                } else {
                    self.chair_offset = [0.0; 2];
                }
            } else {
                self.chair_offset = [0.0; 2];
            }
        } else if !same_chair {
            self.chair_offset = [0.0; 2];
        }
        self.active_chair = Some((chair_state.turret_building, tmeta.chair));
        self.last_replayed_seq = last_seq;
        self.last_replayed_tick = end_tick;
        self.prev_chair_aim = prev_aim;
        self.cur_chair_aim = aim;
    }

    /// Exponentially decays visual correction offsets and publishes the interpolated
    /// display override for [`crate::local::flight_view::Fleet::sample`].
    pub fn present(&mut self, alpha: f64, dt: f64) {
        let dt = dt.clamp(0.0, 0.25);
        if let Some((fighter_id, _gen, seat, class)) = self.active_pilot {
            let tau = if self.flight_state == SpaceFlightState::Flying {
                AIR_TAU
            } else {
                LANDED_TAU
            };
            let decay = (-dt / tau).exp();
            for c in &mut self.pos_offset {
                *c *= decay;
                if c.abs() < 1e-5 {
                    *c = 0.0;
                }
            }
            let ident = Quaternion::default();
            self.rot_offset.slerp(&ident, 1.0 - decay);

            let mut rot = quat_from_arr(self.prev_pose.rotation);
            rot.slerp(&quat_from_arr(self.cur_pose.rotation), alpha);
            let mut smoothed_rot = self.rot_offset;
            smoothed_rot.multiply(&rot);
            let bank = self.prev_pose.bank + alpha * (self.cur_pose.bank - self.prev_pose.bank);
            let mut visual = Quaternion::default();
            visual.set_from_axis_angle(&Vector3::new(0., 0., 1.), bank);
            smoothed_rot.multiply(&visual);

            let pos: [f64; 3] = std::array::from_fn(|i| {
                self.prev_pose.position[i]
                    + alpha * (self.cur_pose.position[i] - self.prev_pose.position[i])
                    + self.pos_offset[i]
            });
            let mut matrix = Matrix4::default();
            matrix.compose(
                &Vector3::new(pos[0], pos[1], pos[2]),
                &smoothed_rot,
                &Vector3::new(1., 1., 1.),
            );
            // As the hull goes: between the last two ticks, and eased into a correction.
            let gunner_aim = self.prev_gunner_aim.zip(self.gunner_aim).map(|(from, to)| {
                let [x, y, z] = std::array::from_fn(|i| from[i] + alpha * (to[i] - from[i]));
                let mut aim = Vector3::new(x, y, z);
                aim.apply_quaternion(&self.rot_offset);
                [aim.x, aim.y, aim.z]
            });
            self.override_pose = Some(OwnSpaceOverride::Pilot {
                fighter_id: usize::from(fighter_id),
                seat,
                class,
                matrix,
                bank,
                velocity: self.velocity,
                trick: self.trick,
                gunner_aim,
            });
        } else if let Some((_tb, chair)) = self.active_chair {
            let decay = (-dt / CHAIR_TAU).exp();
            for c in &mut self.chair_offset {
                *c *= decay;
                if c.abs() < 1e-5 {
                    *c = 0.0;
                }
            }
            let turret_aim = std::array::from_fn(|i| {
                self.prev_chair_aim[i]
                    + alpha * (self.cur_chair_aim[i] - self.prev_chair_aim[i])
                    + self.chair_offset[i]
            });
            self.override_pose = Some(OwnSpaceOverride::Chair { chair, turret_aim });
        } else {
            self.override_pose = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn predicted_pilot_state(&self) -> Option<(u32, [f64; 3], SpaceFlightState)> {
        self.active_pilot
            .map(|_| (self.last_replayed_tick, self.cur_pose.position, self.flight_state))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bfe_sim::space::local::DoubleTapDetector;
    use bfe_sim::space::{
        combat::{SpaceDamageCategory, SpaceKick, SpaceShotClock},
        flight::{SpaceFlightProfile, SpacePilotInput, SpaceWeaponSpec},
        objects::{
            SpaceBuildingAttachment, SpaceTurretPilotType, SpaceTurretState, TurretTargetFilter,
        },
        SpaceClientData,
    };
    use bfe_sim::wire::space::write_own_pilot;
    use std::{cell::RefCell, rc::Rc};

    pub(crate) fn test_meta() -> (Arc<SpaceClientMeta>, Collision) {
        let mut profile = SpaceFlightProfile::default();
        profile.class_name = "test_fighter".into();
        profile.max_health = 1000.0;
        profile.max_speed = 105.0;
        profile.boost_speed = 170.0;
        profile.min_speed = 35.0;
        profile.acceleration = 50.0;
        profile.boost_acceleration = 80.0;
        profile.energy_bar = 100.0;
        profile.energy_auto_restore = 10.0;
        profile.energy_boost_drain = 15.0;
        profile.turn_rate = 1.25;
        profile.pitch_rate = 1.25;
        profile.roll_rate = 2.0;

        let pad = SpaceVehiclePad {
            name: "pad0".into(),
            team: 1,
            profile_index: 0,
            control_zone: String::new(),
            position: [0.0, 0.0, 0.0],
            yaw: 0.0,
            matrix: [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
            ],
            spawn_count: 1,
            spawn_time: 8.0,
            expire_time_enemy: 20.0,
            expire_time_field: 40.0,
            decay_time: 10.0,
            respawn_timer: 8.0,
            floor_y: 0.0,
        };

        let turret = SpaceTurretState {
            pilot_type: SpaceTurretPilotType::Remote,
            weapon: SpaceWeaponSpec::default(),
            filter: TurretTargetFilter::default(),
            yaw: 0.0,
            pitch: 0.0,
            prev_yaw: 0.0,
            prev_pitch: 0.0,
            yaw_min: -1.5,
            yaw_max: 1.5,
            pitch_min: -0.6,
            pitch_max: 0.8,
            turn_rate: 1.2,
            pitch_rate: 1.0,
            clock: SpaceShotClock::default(),
            barrage_remaining: 0,
            barrage_timer: 0.0,
            warm_up: 0.0,
            heat: 0.0,
            overheated: false,
            shots_fired: 0,
            muzzle_offsets: Vec::new(),
            muzzle_pivot: [0.0; 3],
            remote_operator: None,
            pending_remote_aim: None,
            pending_remote_fire: false,
            pending_remote_spread_scale: None,
            kick: SpaceKick::default(),
            trigger_was_held: false,
        };

        let bld = SpaceBuildingAttachment {
            building_index: 7,
            name: "turret0".into(),
            class: "test_turret".into(),
            base: "armedbuilding".into(),
            instance: 7,
            bodies: [None; 3],
            animated_index: None,
            matrix: [
                1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 10., 5., -20., 1.,
            ],
            position: [10., 5., -20.],
            center: [10., 5., -20.],
            local_center_offset: [0., 1., 0.],
            radius: 3.0,
            sphere: None,
            visible: true,
            lock_on_enabled: false,
            ai_damage_threshold: 0.0,
            damage_category: SpaceDamageCategory::Building,
            death_explosion: None,
            last_life: None,
            last_alive: true,
            turret: Some(turret),
            terminal: None,
        };

        let mut bounds = SpaceBounds::from_world_json(&bfe_content::Value::Null);
        bounds.min = [-4000.0; 3];
        bounds.max = [4000.0; 3];

        let data = SpaceClientData {
            bounds,
            world_anims: SpaceWorldAnims::default(),
            profiles: vec![profile.clone()],
            pads: vec![pad.clone()],
            fighter_pad_indices: vec![0],
            fighter_slots: 1,
            buildings: vec![bld],
            turret_buildings: vec![7],
            doors: Vec::new(),
            weapon_hashes: Vec::new(),
        };
        let names = Arc::new(Names::from_parts(&data.profiles, &data.buildings, None));
        let counts = Counts::from_client_data(&data);
        let mut turrets_by_building = BTreeMap::new();
        let b = &data.buildings[0];
        turrets_by_building.insert(
            7,
            TurretMeta {
                chair: Chair {
                    instance: 7,
                    building: 7,
                    class: zero_hash(&b.class),
                    matrix: b.matrix,
                    center: b.local_center_offset,
                    radius: b.radius,
                },
            },
        );
        let mut building_by_index = BTreeMap::new();
        building_by_index.insert(7, 0);
        let meta = Arc::new(SpaceClientMeta {
            profile_hashes: vec![zero_hash(&data.profiles[0].class_name)],
            building_hashes: vec![zero_hash(&data.buildings[0].class)],
            names,
            counts,
            radar: [0., 0., 4000.],
            turrets_by_building,
            building_by_index,
            pad_for_profile: vec![pad],
            data,
        });
        let mut col = Box::new(CollisionOwner::new());
        let _ = make_empty_world(&mut col);
        (meta, Rc::new(RefCell::new(col)))
    }

    fn make_empty_world(coll: &mut CollisionOwner) -> usize {
        use bfe_content::install::CollisionKernel;
        let empty_bvh =
            bfe_content::bvh::build(bfe_content::bvh::Positions::F32(&[]), &[]);
        let empty_pos = coll.positions(&[]);
        let empty_tree = coll.tree(empty_pos, &[], &empty_bvh);
        coll.world_new(empty_tree, -1, -1) as usize
    }

    #[test]
    fn space_transport_spawn_flag_survives_the_fighter_snapshot_until_takeoff_or_loss() {
        let (meta, _) = test_meta();
        let bounds = PositionBounds::default();
        let mut online = OnlineSpace::new(meta.clone(), bounds);
        let mut history = History::new(meta.counts);
        let mut craft = SpaceFighter::spawned_on_pad(0, 1, 0, &meta.data.pads[0], 0, &meta.data.profiles[0], 0., Some(0), None);
        for (tick, active, alive) in [(1, true, true), (2, false, true), (3, true, true), (4, false, false)] {
            craft.mobile_spawn_active = active;
            craft.alive = alive;
            craft.state = if active { SpaceFlightState::Landed } else { SpaceFlightState::TakingOff };
            let mut payload = REVISION.to_le_bytes().to_vec();
            bfe_sim::wire::space::write_fighter_chunk(0, std::slice::from_ref(&craft), &bounds, &mut payload).unwrap();
            online.receive_field(FIGHTER_SCHEMA, 0, &payload).unwrap();
            online.publish_snapshot_headless(tick, 1, &mut history);
            let hulls = &history.latest().unwrap().hulls;
            assert_eq!(hulls.len(), usize::from(alive));
            assert_eq!(hulls.first().map(|h| (h.id, h.team, h.state, h.mobile_spawn)),
                alive.then_some((0, 1, craft.state, active)));
        }
    }

    #[test]
    fn clean_rtt_flight_prediction_matches_server_to_zero_error() {
        for (rtt_ticks, boost, hangar) in [(6usize, false, false), (12, true, false), (8, false, true)] {
            let (mut meta, collision) = test_meta();
            if hangar {
                Arc::get_mut(&mut meta).unwrap().data.bounds = SpaceBounds::from_world_json(
                    &bfe_content::json::parse(r#"{"regions":[
                        {"name":"other","type":"box","size":[100,100,100],"position":[0,0,100]},
                        {"name":"bay","type":"box","size":[40,20,30],"position":[0,0,0]}
                    ]}"#).unwrap()
                );
            }
            let mut server_bounds = meta.data.bounds.clone();
            let mut predictor = SpacePredictor::new(meta.clone(), collision.clone(), 0);
            let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
            if hangar {
                assert!(predictor.set_landing_regions(&[1, 1]).is_err());
                assert!(predictor.set_landing_regions(&[2]).is_err());
                assert!(predictor.flight_bounds.is_none());
                assert_eq!(server_bounds.register_landing_region("BAY"), Some(0));
                predictor.set_landing_regions(&server_bounds.landing_region_indices()).unwrap();
            }
            let profile = &meta.data.profiles[0];
            let pad = &meta.data.pads[0];

            // Authoritative server fighter starts flying at 105 m/s (or 170 m/s under boost).
            let mut server_f =
                SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
            server_f.state = SpaceFlightState::Flying;
            server_f.airspeed = if boost { 170.0 } else { 105.0 };
            server_f.velocity = [0.0, 0.0, server_f.airspeed];
            server_f.pilot = Some(bfe_sim::space::flight::SpacePilotId {
                owner: bfe_sim::store::Ref::new(0, 1),
                team: 1,
                is_human: true,
                repair_capable: false,
            });
            let mut server_stick = [0.0; 2];
            let mut server_boarding_use = false;
            let mut srv_col = CollisionOwner::new();
            let _ = make_empty_world(&mut srv_col);
            let mut srv_flags = vec![0u8; 8];

            let mut history: Vec<(u32, u32, u32, PilotControls)> = Vec::new();
            let mut wire_queue: Vec<(u32, u32, PilotControls, OwnPilotState)> = Vec::new();

            for tick in 1..=90u32 {
                let controls = PilotControls {
                    mouse: [0.08 * (f64::from(tick) * 0.1).sin(), 0.04],
                    flight: SpacePilotInput {
                        throttle: 1.0,
                        roll: 0.4,
                        boost,
                        fire_primary: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                history.push((tick, tick, 1, controls));

                // Server executes wire-quantized controls immediately and queues 0x91 snapshot delayed by RTT.
                let server_controls = quantize_pilot_controls(controls);
                let fl = advance_pilot_stick(
                    &mut server_stick,
                    &mut server_boarding_use,
                    &mut DoubleTapDetector::default(),
                    false,
                    server_controls,
                    STEP_DT,
                );
                server_f.pending_input = fl;
                let notice = server_f.step_tick(
                    STEP_DT,
                    profile,
                    pad,
                    &server_bounds,
                    &mut srv_col,
                    0,
                    &mut srv_flags,
                );
                if tick == 1 || tick == 90 {
                    assert_eq!(notice.fire_primary, !hangar || tick == 90);
                }
                let mut buf = Vec::new();
                write_own_pilot(
                    &server_f,
                    profile,
                    0,
                    None,
                    server_stick,
                    server_boarding_use,
                    [0.0; 2],
                    false,
                    &bfe_sim::space::local::DoubleTapDetector::default(),
                    &mut buf,
                )
                .unwrap();
                let (_, body) = split_revision(&buf).unwrap();
                let OwnSpaceBody::Pilot(own) = read_own_body(body).unwrap() else {
                    unreachable!()
                };
                wire_queue.push((tick, tick, controls, own));

                if wire_queue.len() > rtt_ticks {
                    let (ack_tick, ack_seq, ack_controls, delivered) = wire_queue.remove(0);
                    let pending: Vec<_> = history
                        .iter()
                        .copied()
                        .filter(|(_, s, _, _)| *s > ack_seq)
                        .collect();
                    space.own_ack_seq = ack_seq;
                    space.own_ack_tick = ack_tick;
                    predictor.reconcile_pilot(
                        &delivered,
                        1,
                        1,
                        &space,
                        ack_controls,
                        true,
                        &pending,
                    );
                    predictor.present(1.0, STEP_DT);
                    let err = vec_dist(predictor.cur_pose.position, server_f.position);
                    assert!(
                        err < 1e-6,
                        "RTT={rtt_ticks} boost={boost} tick={tick}: predicted error {err} m must be 0"
                    );
                }
            }
            assert_eq!(predictor.snaps, 0);
            assert_eq!(predictor.corrections, 0);
            assert!(predictor.worst_error < 1e-6);
        }
    }

    /// Feed the local chase the pose that fired each shot. A bolt's velocity
    /// gives its direction without the parallax of its muzzle position.
    #[test]
    fn the_chase_reticle_follows_fired_bolts_through_a_turnaround_and_loop_recovery() {
        use crate::local::flight_view::{tests::synthetic_fighter_def, Fleet};
        use bfe_sim::space::combat::{try_fire_fighter_weapon, SpaceOrdnancePool, SpaceRng};

        let (meta, collision) = test_meta();
        let pad = &meta.data.pads[0];
        let mut profile = meta.data.profiles[0].clone();
        // A straight gun without spread, aim assist or wingtip convergence.
        profile.weapons = vec![SpaceWeaponSpec::default()];
        for (flip, roll, size) in [[1440, 1080], [1920, 1080], [5120, 2160], [5120, 1440]]
            .into_iter().flat_map(|size| [(2, 0), (1, 0), (0, -1), (0, 1)].map(|(flip, roll)| (flip, roll, size)))
        {
            let class = meta.profile_hashes[0];
            let mut fleet = Fleet::of_one(class, &synthetic_fighter_def(), collision.clone(), 0);
            let mut camera = crate::scene::MapCamera::new([0.; 3], size).unwrap();
            let mut history = History::new(meta.counts);
            let mut frame = Frame::reserved(meta.counts);
            let mut ship = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, &profile, 0., None, None);
            ship.state = SpaceFlightState::Flying;
            ship.airspeed = profile.mid_speed;
            ship.velocity = [0., 0., ship.airspeed];
            ship.pilot = Some(bfe_sim::space::flight::SpacePilotId {
                owner: bfe_sim::store::Ref::new(0, 1), team: 1, is_human: true, repair_capable: false,
            });
            let mut rng = SpaceRng::new(bfe_wide::Wide::from_u32(7));
            let mut rounds = SpaceOrdnancePool::new(1);
            let mut off_centre = false;
            let mut detached = false;
            for tick in 1..=360 {
                let previous = pose_of_fighter(&ship);
                ship.pending_input = SpacePilotInput {
                    fire_primary: true,
                    trick_flip: if tick == 180 { flip } else { 0 },
                    trick_roll: if tick == 180 { roll } else { 0 },
                    stick_x: if flip == 1 && tick > 180 && ship.trick == SpaceTrick::None { 0.6 } else { 0. },
                    ..Default::default()
                };
                let notice = ship.step_tick(
                    STEP_DT, &profile, pad, &meta.data.bounds, &mut collision.borrow_mut(), 0, &mut [0; 8],
                );
                frame.tick = tick;
                frame.mount = Some(ship.id);
                frame.hulls.clear();
                frame.hulls.push(Hull {
                    id: ship.id, generation: ship.generation, class, previous, current: pose_of_fighter(&ship),
                    velocity: ship.velocity, max_speed: profile.max_speed, boost_speed: profile.boost_speed,
                    trick: ship.trick, state: ship.state, ..Default::default()
                });
                history.publish(&mut frame);
                let (aim, allocations) = bfe_test_alloc::measure_thread(|| {
                    fleet.sample(&history, f64::from(tick), &mut camera, STEP_DT, None, None);
                    fleet.pilot_aim(&camera).unwrap()
                });
                if tick > 1 { assert_eq!(allocations, 0); }

                detached |= aim.detached_pilot;
                rounds.slots[0].active = false;
                let nose = ship.forward();
                let target = std::array::from_fn(|i| ship.position[i] + nose[i] * bfe_sim::space::PROVISIONAL_RETICLE_RANGE);
                let (fired, _, _) = try_fire_fighter_weapon(
                    &mut ship, &profile, 0, STEP_DT, notice.fire_primary, false, target, &[], &mut rng, &mut rounds,
                );
                if fired == 0 { continue; }
                let values = &camera.snapshot().values;
                let view = Matrix4 { elements: std::array::from_fn(|i| values[16 + i]) };
                let [vx, vy, vz] = rounds.slots[0].velocity;
                let mut bolt = Vector3::new(vx, vy, vz);
                bolt.transform_direction(&view);
                if bolt.z >= 0. || (bolt.x * values[0]).abs() > -bolt.z || (bolt.y * values[5]).abs() > -bolt.z {
                    continue;
                }
                let dx = 0.5 * f64::from(size[0]) * values[0] * bolt.x / -bolt.z;
                let dy = 0.5 * f64::from(size[1]) * values[5] * bolt.y / bolt.z;
                let [ax, ay] = aim.anchor(camera.snapshot(), true).unwrap();
                assert_eq!(aim.anchor(camera.snapshot(), false), Some([0.5, ay]));
                let x = (ax - 0.5) * f64::from(size[0]);
                let y = (ay - 0.5) * f64::from(size[1]);
                assert!((x - dx).abs() < 0.01 && (y - dy).abs() < 0.01,
                    "{size:?} flip {flip} tick {tick}: sight ({x}, {y}), bolt ({dx}, {dy})");
                off_centre |= dx.abs() > 1.;
            }
            assert!(detached, "expected a detached chase during flip {flip}, roll {roll}");
            assert!(roll != 0 || off_centre, "expected a visible shot away from the middle during flip {flip}");
        }
    }

    /// The reversing craft stays in the online pilot's picture: his own
    /// prediction carries the manoeuvre the fighter snapshots leave out.
    #[test]
    fn an_online_immelmann_keeps_the_predicted_craft_in_frame() {
        use crate::local::flight_view::{tests::synthetic_fighter_def, Fleet};
        const DELAY: usize = 8;
        let (meta, collision) = test_meta();
        let (profile, pad) = (&meta.data.profiles[0], &meta.data.pads[0]);
        let mut predictor = SpacePredictor::new(meta.clone(), collision.clone(), 0);
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);
        let mut fleet = Fleet::of_one(meta.profile_hashes[0], &synthetic_fighter_def(), collision, 0);
        let mut camera = crate::scene::MapCamera::new([0.0; 3], [1280, 720]).unwrap();

        let mut server = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        server.state = SpaceFlightState::Flying;
        server.airspeed = 72.0;
        server.velocity = [0.0, 0.0, 72.0];
        server.pilot = Some(bfe_sim::space::flight::SpacePilotId {
            owner: bfe_sim::store::Ref::new(0, 1),
            team: 1,
            is_human: true,
            repair_capable: false,
        });
        let mut col = CollisionOwner::new();
        let _ = make_empty_world(&mut col);
        let (mut flags, mut stick, mut boarding, mut taps) = (vec![0u8; 8], [0.0; 2], false, DoubleTapDetector::default());
        let mut sent = Vec::new();
        let mut delayed = std::collections::VecDeque::new();
        let (mut turned, mut reversing) = (false, 0);
        for tick in 1..=360u32 {
            let controls = PilotControls {
                flight: SpacePilotInput { trick_flip: if tick == 180 { 2 } else { 0 }, ..Default::default() },
                ..Default::default()
            };
            sent.push((tick, tick, 1, controls));
            let controls = quantize_pilot_controls(controls);
            server.pending_input = advance_pilot_stick(&mut stick, &mut boarding, &mut taps, true, controls, STEP_DT);
            server.step_tick(STEP_DT, profile, pad, &meta.data.bounds, &mut col, 0, &mut flags);
            let mut own = Vec::new();
            write_own_pilot(&server, profile, 0, None, stick, boarding, [0.0; 2], false, &taps, &mut own).unwrap();
            let mut craft = REVISION.to_le_bytes().to_vec();
            bfe_sim::wire::space::write_fighter_chunk(0, std::slice::from_ref(&server), &PositionBounds::default(), &mut craft).unwrap();
            delayed.push_back((tick, controls, own, craft));
            if delayed.len() <= DELAY {
                continue;
            }
            let (ack, held, own, craft) = delayed.pop_front().unwrap();
            let OwnSpaceBody::Pilot(own) = space.receive_own(&own, ack, ack).unwrap() else { unreachable!() };
            // Snapshots of the whole battle come every third tick.
            if ack % 3 == 1 {
                space.receive_field(FIGHTER_SCHEMA, 0, &craft).unwrap();
                space.publish_snapshot_headless(ack, 1, &mut history);
            }
            predictor.reconcile_pilot(&own, 1, 1, &space, held, true, &sent[ack as usize..]);
            predictor.present(1.0, STEP_DT);
            assert_eq!(predictor.trick, server.trick, "tick {tick}");
            fleet.sample(&history, f64::from(ack), &mut camera, STEP_DT, predictor.override_pose.as_ref(), None);
            if tick < 180 {
                continue;
            }
            reversing += u32::from(server.trick == SpaceTrick::Immelmann);
            turned |= server.forward()[2] < -0.99;
            let values = &camera.snapshot().values;
            let Some(OwnSpaceOverride::Pilot { matrix, .. }) = predictor.override_pose else { unreachable!() };
            for corner in 0..8 {
                let side = |bit: usize, reach: f64| if corner >> bit & 1 == 0 { -reach } else { reach };
                let mut point = Vector3::new(side(0, 3.0), side(1, 2.0), side(2, 4.0));
                point.apply_matrix4(&matrix);
                let view = Matrix4 { elements: std::array::from_fn(|i| values[16 + i]) };
                point.apply_matrix4(&view);
                assert!(-point.z > 0.3 && (point.x * values[0]).abs() < -point.z && (point.y * values[5]).abs() < -point.z,
                    "tick {tick}: the hull left the picture at {point:?}");
            }
        }
        assert!(turned && reversing > 30, "the craft never reversed");
    }

    /// A joined pilot weaves his craft, and his picture of its wingtips is the one a local
    /// pilot has: the camera hangs from the craft as predicted, not as the last snapshot had it,
    /// and both measure its speed against the class's boost speed.
    #[test]
    fn a_joined_pilots_craft_sits_in_his_view_as_a_local_pilots_does() {
        use crate::local::flight_view::{tests::synthetic_fighter_def, Fleet};
        use crate::local::space::{Frame, Hull};
        const DELAY: usize = 8;
        const DRAWN: usize = 2;
        let (meta, collision) = test_meta();
        let (profile, pad) = (&meta.data.profiles[0], &meta.data.pads[0]);
        let class = meta.profile_hashes[0];
        let mut predictor = SpacePredictor::new(meta.clone(), collision.clone(), 0);
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut histories = [History::new(meta.counts), History::new(meta.counts)];
        let mut fleets = [(); 2].map(|()| Fleet::of_one(class, &synthetic_fighter_def(), collision.clone(), 0));
        let mut cameras = [(); 2].map(|()| crate::scene::MapCamera::new([0.0; 3], [1280, 720]).unwrap());

        let mut server = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        server.state = SpaceFlightState::Flying;
        server.airspeed = 72.0;
        server.velocity = [0.0, 0.0, 72.0];
        server.pilot = Some(bfe_sim::space::flight::SpacePilotId {
            owner: bfe_sim::store::Ref::new(0, 1),
            team: 1,
            is_human: true,
            repair_capable: false,
        });
        let mut col = CollisionOwner::new();
        let _ = make_empty_world(&mut col);
        let (mut flags, mut stick, mut boarding, mut taps) = (vec![0u8; 8], [0.0; 2], false, DoubleTapDetector::default());
        let mut sent = Vec::new();
        let mut delayed = std::collections::VecDeque::new();
        let mut tips: [Vec<[f64; 2]>; 2] = Default::default();
        let mut steepest = 0.0f64;
        for tick in 1..=600u32 {
            let controls = PilotControls {
                flight: SpacePilotInput {
                    stick_x: if tick / 40 % 2 == 0 { 1.0 } else { -1.0 },
                    throttle: if tick / 90 % 2 == 0 { 1.0 } else { -1.0 },
                    ..Default::default()
                },
                ..Default::default()
            };
            sent.push((tick, tick, 1, controls));
            let controls = quantize_pilot_controls(controls);
            server.pending_input = advance_pilot_stick(&mut stick, &mut boarding, &mut taps, true, controls, STEP_DT);
            let previous = pose_of_fighter(&server);
            server.step_tick(STEP_DT, profile, pad, &meta.data.bounds, &mut col, 0, &mut flags);
            let mut frame = Frame { tick, mount: Some(0), ..Default::default() };
            frame.hulls.push(Hull {
                class,
                previous,
                current: pose_of_fighter(&server),
                max_speed: profile.max_speed,
                boost_speed: profile.boost_speed,
                velocity: server.velocity,
                state: server.state,
                ..Default::default()
            });
            histories[0].publish(&mut frame);

            let mut own = Vec::new();
            write_own_pilot(&server, profile, 0, None, stick, boarding, [0.0; 2], false, &taps, &mut own).unwrap();
            let mut craft = REVISION.to_le_bytes().to_vec();
            bfe_sim::wire::space::write_fighter_chunk(0, std::slice::from_ref(&server), &PositionBounds::default(), &mut craft).unwrap();
            delayed.push_back((tick, controls, own, craft));
            if delayed.len() <= DELAY {
                continue;
            }
            let (ack, held, own, craft) = delayed.pop_front().unwrap();
            let OwnSpaceBody::Pilot(own) = space.receive_own(&own, ack, ack).unwrap() else { unreachable!() };
            // Snapshots of the whole battle come every third tick.
            if ack % 3 == 1 {
                space.receive_field(FIGHTER_SCHEMA, 0, &craft).unwrap();
                space.publish_snapshot_headless(ack, 1, &mut histories[1]);
            }
            predictor.reconcile_pilot(&own, 1, 1, &space, held, true, &sent[ack as usize..]);
            for part in 1..=DRAWN {
                let (alpha, dt) = (part as f64 / DRAWN as f64, STEP_DT / DRAWN as f64);
                predictor.present(alpha, dt);
                let Some(own @ OwnSpaceOverride::Pilot { matrix, .. }) = &predictor.override_pose else { unreachable!() };
                let shown = [f64::from(tick) - 1.0 + alpha, f64::from(ack) - 4.0 + alpha];
                fleets[0].sample(&histories[0], shown[0], &mut cameras[0], dt, None, None);
                fleets[1].sample(&histories[1], shown[1], &mut cameras[1], dt, Some(own), None);
                let (frame, at) = histories[0].sample(shown[0]).unwrap();
                let hulls = [frame.hulls[0].previous.matrix(&frame.hulls[0].current, at), *matrix];
                if tick < 60 {
                    continue;
                }
                steepest = steepest.max(server.bank.abs());
                for ((hull, camera), tips) in hulls.iter().zip(&cameras).zip(&mut tips) {
                    let values = &camera.snapshot().values;
                    for x in [-5.0, 5.0] {
                        let mut tip = Vector3::new(x, 0.0, 0.0);
                        tip.apply_matrix4(hull);
                        tip.apply_matrix4(&Matrix4 { elements: std::array::from_fn(|i| values[16 + i]) });
                        // Pixels of a 1280x720 picture.
                        tips.push([tip.x * values[0] / -tip.z * 640.0, tip.y * values[5] / -tip.z * 360.0]);
                    }
                }
            }
        }
        let apart = tips[0].iter().zip(&tips[1]).map(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1])).fold(0.0, f64::max);
        assert!(steepest > 0.15, "the craft never leaned");
        assert!(apart < 1.0, "the joined pilot's craft is {apart} pixels from where a local pilot sees his");
    }

    /// A joined gunner's craft turns and moves evenly from one drawn frame to the next, and his
    /// aim turns with it, though the server's word is old and comes only every third tick.
    #[test]
    fn a_joined_gunners_craft_turns_and_moves_evenly() {
        const DELAY: usize = 12;
        const DRAWN: u32 = 4;
        let (meta, collision) = test_meta();
        let (profile, pad) = (&meta.data.profiles[0], &meta.data.pads[0]);
        let mut predictor = SpacePredictor::new(meta.clone(), collision, 0);
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut server = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        server.state = SpaceFlightState::Flying;
        server.yaw_rate = 1.0;
        server.velocity = [0.0, 0.0, 90.0];
        let sent: Vec<_> = (1..=120u32).map(|t| (t, t, 1, PilotControls::default())).collect();
        let (mut own, mut ack) = (None, 0);
        let mut last: Option<[f64; 3]> = None;
        for tick in 1..=100usize {
            server.extrapolate_attitude(STEP_DT);
            server.position[2] += server.velocity[2] * STEP_DT;
            let fresh = tick % 3 == 1;
            if fresh {
                let mut body = Vec::new();
                write_own_pilot(&server, profile, 1, None, [0.0; 2], false, [0.0; 2], false, &DoubleTapDetector::default(), &mut body).unwrap();
                let OwnSpaceBody::Pilot(body) = space.receive_own(&body, tick as u32, tick as u32).unwrap() else { unreachable!() };
                (own, ack) = (Some(body), tick);
            }
            predictor.reconcile_pilot(own.as_ref().unwrap(), 1, 1, &space, PilotControls::default(), fresh, &sent[ack..tick + DELAY]);
            for part in 1..=DRAWN {
                let dt = STEP_DT / f64::from(DRAWN);
                predictor.present(f64::from(part) / f64::from(DRAWN), dt);
                let Some(OwnSpaceOverride::Pilot { matrix, gunner_aim: Some(aim), .. }) = &predictor.override_pose else { unreachable!() };
                let shown = [matrix.elements[8].atan2(matrix.elements[10]), aim[0].atan2(aim[2]), matrix.elements[14]];
                if let Some(last) = last {
                    for ((now, last), rate) in shown.into_iter().zip(last).zip([1.0, 1.0, 90.0]) {
                        let moved = (now - last) / dt / rate;
                        assert!((moved - 1.0).abs() < 0.01, "tick {tick}, part {part}: {moved} of the even step in {shown:?}");
                    }
                }
                last = Some(shown);
            }
        }
    }

    #[test]
    fn dropped_packet_smooths_without_snap_and_large_discontinuity_snaps() {
        let (meta, collision) = test_meta();
        let mut predictor = SpacePredictor::new(meta.clone(), collision, 0);
        let profile = &meta.data.profiles[0];
        let pad = &meta.data.pads[0];
        let mut f = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        f.state = SpaceFlightState::Flying;
        f.airspeed = 170.0;
        f.position = [100.0, 20.0, 300.0];

        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut correct = |predictor: &mut SpacePredictor, f: &SpaceFighter, tick: u32| {
            let mut buf = Vec::new();
            write_own_pilot(f, profile, 0, None, [0.0; 2], false, [0.0; 2], false, &bfe_sim::space::local::DoubleTapDetector::default(), &mut buf)
                .unwrap();
            let OwnSpaceBody::Pilot(own) = space.receive_own(&buf, tick, tick).unwrap() else {
                unreachable!()
            };
            predictor.reconcile_pilot(&own, 1, 1, &space, PilotControls::default(), true, &[]);
        };

        correct(&mut predictor, &f, 1);
        predictor.present(1.0, STEP_DT);

        // The acknowledgement overtakes the prediction by two ticks
        // during steady flight. That travel is not a correction.
        f.velocity = [0., 0., 120.];
        f.position[2] += 4.;
        correct(&mut predictor, &f, 3);
        assert_eq!(predictor.pos_offset, [0.; 3]);
        f.velocity = [0.; 3];

        // 4 m discrepancy at 170 m/s (< 25.5 m dynamic threshold) smooths without snapping.
        f.position[0] += 4.0;
        correct(&mut predictor, &f, 4);
        assert_eq!(predictor.snaps, 0);
        assert!((predictor.pos_offset[0] + 4.0).abs() < 1e-6);
        for _ in 0..18 {
            predictor.present(1.0, STEP_DT);
        }
        assert!(predictor.pos_offset[0].abs() < 0.25);

        // 40 m teleport (> 30 m ceiling) triggers an immediate hard snap.
        f.position[0] += 40.0;
        correct(&mut predictor, &f, 5);
        assert_eq!(predictor.snaps, 1);
        assert_eq!(predictor.pos_offset, [0.0; 3]);
    }

    #[test]
    fn remote_chair_prediction_and_camera_cross_the_rear_both_ways() {
        use std::f64::consts::PI;

        for sign in [-1., 1.] {
            let (mut meta, collision) = test_meta();
            let gun = Arc::get_mut(&mut meta).unwrap().data.buildings[0].turret.as_mut().unwrap();
            (gun.yaw_min, gun.yaw_max) = (-PI, PI);
            let half_step = sign * gun.turn_rate * STEP_DT * 0.5;
            let start = sign * PI - half_step;
            let mut predictor = SpacePredictor::new(meta, collision, 0);
            let mut state = OwnChairState {
                chair_building: 6,
                turret_building: 7,
                aim: [start, 0.],
                feet: [0.; 3],
                turret_yaw: start,
                turret_pitch: 0.,
                cooldown: 0.,
                heat: 0.,
                overheated: false,
                shots_fired: 0,
                target: None,
            };
            let held = PilotControls { turret_turn: sign, ..Default::default() };
            predictor.reconcile_chair(&state, 1, 10, 10, held, true, &[(11, 11, 1, held)]);
            assert!((predictor.cur_chair_aim[0] + start).abs() < 1e-12);
            predictor.present(0.5, STEP_DT);
            let Some(OwnSpaceOverride::Chair { turret_aim, .. }) = predictor.override_pose else {
                panic!("missing predicted chair");
            };
            assert!((turret_aim[0].abs() - PI).abs() < 1e-12);

            // The server confirms the crossing while the next turn is pending.
            state.aim[0] = -start;
            state.turret_yaw = -start;
            predictor.reconcile_chair(&state, 1, 11, 11, held, true, &[(12, 12, 1, held)]);
            assert!((predictor.cur_chair_aim[0] + start - 2. * half_step).abs() < 1e-12);
            assert_eq!((predictor.corrections, predictor.snaps), (0, 0));
        }
    }

    #[test]
    fn fast_remote_chair_sweeps_keep_turning_and_replay_the_remaining_lead() {
        use crate::generated_input::{ClientCommand, ClientLook};
        use bfe_sim::space::{local::terminal::{advance_chair_aim, chair_aim_direction}, objects::aim_turret_toward};
        use std::f64::consts::{PI, TAU};

        let command = ClientCommand { mouse_scale: 1., ..Default::default() };
        for (sign, flick, delay) in [(-1., false, 3), (1., false, 6), (-1., true, 12), (1., true, 15)] {
            let (mut meta, collision) = test_meta();
            let gun = Arc::get_mut(&mut meta).unwrap().data.buildings[0].turret.as_mut().unwrap();
            (gun.yaw_min, gun.yaw_max) = (-PI, PI);
            let mut gun = gun.clone();
            let mount = meta.turrets_by_building[&7];
            let mut predictor = SpacePredictor::new(meta, collision, 0);
            let mut request = [0.; 2];
            let mut total = 0.;
            let mut pending = Vec::new();
            let mut held = PilotControls::default();
            // Over three complete turns of fast mouse input, with and
            // without a first flick over half a turn. Then let the gun settle.
            for ack in (1u32..1201).step_by(delay) {
                let state = OwnChairState {
                    chair_building: 6, turret_building: 7, aim: request,
                    feet: [0.; 3], turret_yaw: gun.yaw, turret_pitch: gun.pitch,
                    cooldown: 0., heat: 0., overheated: false, shots_fired: 0, target: None,
                };
                let mut bytes = Vec::new();
                bfe_sim::wire::space::write_own_chair(&state, &mut bytes).unwrap();
                let OwnSpaceBody::Chair(state) = read_own_body(&bytes[2..]).unwrap() else { panic!("chair") };
                let code = bfe_sim::wire::space::encode_turret_angle(state.turret_yaw);
                let error = decode_turret_angle(code) - gun.yaw;
                assert!(error.sin().atan2(error.cos()).abs() <= PI / 65534.);
                pending.clear();
                for tick in ack + 1..=ack + delay as u32 {
                    let counts = match tick {
                        2 if flick => 6000.,
                        ..=1001 => 200.,
                        _ => 0.,
                    };
                    let look = ClientLook { x: -sign * counts, y: 0. };
                    let raw = crate::local::space::controls(&command, &look, &Default::default(), Default::default());
                    pending.push((tick, tick, 1, raw));
                    let target = advance_chair_aim(
                        &mut request, gun.yaw, &quantize_pilot_controls(raw),
                        [gun.yaw_min, gun.yaw_max], [gun.pitch_min, gun.pitch_max], [gun.turn_rate, gun.pitch_rate], STEP_DT,
                    );
                    let direction = chair_aim_direction(target, &mount.chair.matrix);
                    aim_turret_toward(&mut gun, &mount.chair.matrix, direction, STEP_DT);
                    let mut step = sign * (gun.yaw - gun.prev_yaw);
                    if step.abs() > PI {
                        step -= TAU.copysign(step);
                    }
                    if counts > 0. {
                        assert!((step - gun.turn_rate * STEP_DT).abs() < 1e-12, "tick {tick}: {step}");
                    }
                    assert!(step >= -1e-12, "reversed on tick {tick}");
                    total += step;
                }
                predictor.reconcile_chair(&state, 1, ack, ack, held, true, &pending);
                assert!((predictor.cur_chair_aim[0] - gun.yaw).abs() < 1e-10, "ack {ack}");
                held = pending.last().unwrap().3;
            }
            assert!(total > 3. * TAU);
            assert!((request[0] - gun.yaw).abs() < 1e-10);
            assert_eq!((predictor.corrections, predictor.snaps), (0, 0));
        }
    }

    #[test]
    fn a_late_overheat_stops_predicted_fire() {
        let (mut meta, collision) = test_meta();
        Arc::get_mut(&mut meta).unwrap().data.buildings[0].turret.as_mut().unwrap().weapon.heat_per_shot = 0.2;
        let mut predictor = SpacePredictor::new(meta, collision, 0);
        let mut st = OwnChairState {
            chair_building: 6, turret_building: 7, aim: [0.; 2], feet: [0.; 3],
            turret_yaw: 0., turret_pitch: 0., cooldown: 0., heat: 0.9,
            overheated: false, shots_fired: 0, target: None,
        };
        let mut controls = PilotControls::default();
        let mut pending = vec![];
        // A release reaches the server late. It fired once more and overheated.
        for tick in 101..=110 {
            pending.push((tick, tick, 1, controls));
        }
        predictor.reconcile_chair(&st, 1, 100, 100, controls, true, &pending);
        st.overheated = true;
        st.heat = 0.98;
        st.shots_fired = 1;
        controls.flight.fire_primary = true;
        pending.push((111, 111, 1, controls));
        predictor.reconcile_chair(&st, 1, 105, 105, PilotControls::default(), true, &pending[5..]);
        predictor.present(1., STEP_DT);
        let frame = Frame::default();
        let gun = predictor.gun.placed(predictor.override_pose.as_ref(), &frame, 1.).unwrap();
        assert_eq!(gun.since(0).count(), 0, "the server says the gun is still overheated");

        // After a new life the server refuses a shot that would have overheated
        // the gun. The next press must work, even with one tick still pending.
        predictor.reset();
        st.overheated = false;
        st.heat = 0.9;
        let up = PilotControls::default();
        let inputs = [(121, 121, 2, controls), (122, 122, 2, up), (123, 123, 2, controls)];
        predictor.reconcile_chair(&st, 2, 120, 120, up, true, &inputs[..2]);
        predictor.reconcile_chair(&st, 2, 121, 121, up, true, &inputs[1..]);
        predictor.present(1., STEP_DT);
        let gun = predictor.gun.placed(predictor.override_pose.as_ref(), &frame, 1.).unwrap();
        assert_eq!(gun.since(0).map(|(shot, ..)| shot.tick).collect::<Vec<_>>(), [121, 123]);
        predictor.reset();
        assert!(predictor.gun.placed(None, &frame, 1.).is_none());
    }

    /// A gunner 12 ticks from his server swings his gun faster than it turns and
    /// holds the trigger: his view, his gun and each of his shots must be what the
    /// server makes of the same commands, at the tick he gives them.
    #[test]
    fn a_joined_gunners_view_and_shots_are_the_servers_gun() {
        check_joined_gunner(false, 12, 0.);
    }

    #[test]
    fn joined_gunner_with_lost_and_late_snapshots() {
        check_joined_gunner(true, 12, 0.);
    }

    #[test]
    fn joined_gunner_fires_through_the_rear_at_different_delays() {
        for delay in [3, 6, 9, 12, 15] {
            for sign in [-1., 1.] {
                check_joined_gunner(false, delay, sign);
            }
        }
    }

    fn check_joined_gunner(loss: bool, delay: u32, sign: f64) {
        use bfe_sim::space::{combat::{SpaceOrdnancePool, SpaceRng}, objects::{aim_turret_toward, step_turret_fire}};
        use bfe_sim::space::local::terminal::{advance_chair_aim, chair_aim_direction};
        let (mut meta, collision) = test_meta();
        let class = Arc::get_mut(&mut meta).unwrap().data.buildings[0].turret.as_mut().unwrap();
        if sign != 0. {
            use std::f64::consts::PI;
            (class.yaw_min, class.yaw_max, class.yaw) = (-PI, PI, sign * (PI - 0.55));
        }
        (class.muzzle_offsets, class.weapon.heat_per_shot) = (vec![[-1., 1., 4.], [1., 1., 4.]], 0.15);
        let mut predictor = SpacePredictor::new(meta.clone(), collision, 0);
        let building = &meta.data.buildings[0];
        let mut gun = building.turret.clone().unwrap();
        let (mut rng, mut pool) = (SpaceRng::new(Default::default()), SpaceOrdnancePool::new(8));
        let mut wish = [gun.yaw, 0.0];
        let (mut history, mut queue, mut fired, mut aims) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for tick in 1..=90u32 {
            let mut controls = PilotControls { turret_look: [if tick % 30 < 6 { 0.09 } else { -0.012 }, -0.005], ..Default::default() };
            if sign != 0. {
                controls.turret_look[0] = sign * 0.35;
            }
            controls.flight.fire_primary = tick % 40 > 9;
            history.push((tick, tick, 1u32, controls));
            let c = quantize_pilot_controls(controls);
            let target = advance_chair_aim(&mut wish, gun.yaw, &c, [gun.yaw_min, gun.yaw_max],
                [gun.pitch_min, gun.pitch_max], [gun.turn_rate, gun.pitch_rate], STEP_DT);
            let (_, along) = aim_turret_toward(&mut gun, &building.matrix, chair_aim_direction(target, &building.matrix), STEP_DT);
            step_turret_fire(&mut gun, &building.matrix, building.center, along, 1, None, None, None, false,
                c.flight.fire_primary, STEP_DT, &mut rng, &mut pool);
            for round in pool.slots.iter_mut().filter(|r| r.active) {
                round.active = false;
                fired.push((tick, round.position, round.velocity));
            }
            aims.push([gun.yaw, gun.pitch]);
            queue.push((tick, controls, OwnChairState {
                chair_building: 6,
                turret_building: 7,
                aim: wish,
                feet: [0.0; 3],
                turret_yaw: gun.yaw,
                turret_pitch: gun.pitch,
                cooldown: gun.clock.cooldown as f32,
                heat: gun.heat as f32,
                overheated: gun.overheated,
                shots_fired: gun.shots_fired as u16,
                target: None,
            }));
            // Either a fixed delay, or 20 Hz reports with every fourth lost,
            // 6 to 12 ticks of delay and stale arrivals discarded.
            let Some((ack, held, state)) = queue.iter().copied().rev().find(|(t, ..)| {
                if loss {
                    t % 3 == 0 && t % 12 != 0 && t + 6 + (t * 5) % 9 <= tick
                } else {
                    t + delay <= tick
                }
            }) else { continue };
            let pending: Vec<_> = history.iter().copied().filter(|(_, seq, ..)| *seq > ack).collect();
            predictor.reconcile_chair(&state, 1, ack, ack, held, true, &pending);
            predictor.present(1.0, STEP_DT);
            let Some(OwnSpaceOverride::Chair { turret_aim, .. }) = predictor.override_pose else { panic!("no chair view") };
            for (shown, server) in turret_aim.iter().zip(aims[tick as usize - 1]) {
                assert!((shown - server).abs() < 1e-9, "tick {tick}: view {turret_aim:?}, gun {:?}", aims[tick as usize - 1]);
            }
        }
        assert_eq!((predictor.snaps, predictor.corrections), (0, 0));
        let frame = Frame::default();
        let placed = predictor.gun.placed(predictor.override_pose.as_ref(), &frame, 1.0).unwrap();
        let start = delay + 1;
        let shown: Vec<_> = placed.since(0).filter(|(shot, ..)| shot.tick > start).collect();
        fired.retain(|(tick, ..)| *tick > start);
        if sign != 0. {
            assert!(gun.yaw * sign < 0.);
        }
        assert!(fired.len() > 5, "{fired:?}");
        assert_eq!(shown.iter().map(|(shot, ..)| shot.tick).collect::<Vec<_>>(), fired.iter().map(|f| f.0).collect::<Vec<_>>());
        let mut reports = crate::online::ship_gun::Reports::default();
        for ((shot, origin, velocity), (tick, at, along)) in shown.iter().zip(&fired) {
            for k in 0..3 {
                assert!((origin[k] - at[k]).abs() < 1e-6 && (velocity[k] - along[k]).abs() < 1e-6, "tick {tick}: {origin:?} {velocity:?}, server {at:?} {along:?}");
            }
            reports.remember(*shot, *origin);
            assert_eq!(reports.take(shot.weapon, [*tick; 2], [900., 0., 0.]), None);
            assert_eq!(reports.take(shot.weapon, [*tick; 2], *at), Some(shot.serial));
            assert_eq!(reports.take(shot.weapon, [*tick; 2], *at), None);
        }
    }

    #[test]
    fn tick_scheduled_prediction_handles_gaps_merges_quantization_and_gunner_turn() {
        let (meta, collision) = test_meta();
        let mut predictor = SpacePredictor::new(meta.clone(), collision, 0);
        let profile = &meta.data.profiles[0];
        let pad = &meta.data.pads[0];

        // Server fighter starts flying; simulate a 6-tick window with:
        // - tick 11: gap (no command stamped -> repeats held_pilot without edges)
        // - tick 12: TWO commands stamped for tick 12 (merged via carry_edges, oversized mouse > 4 clamped)
        // - tick 13: gap (repeats tick 12's held throttle/roll without edges)
        // - tick 14: normal single command
        let mut srv = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        srv.state = SpaceFlightState::Flying;
        srv.airspeed = 100.0;
        srv.velocity = [0.0, 0.0, 100.0];
        srv.pilot = Some(bfe_sim::space::flight::SpacePilotId {
            owner: bfe_sim::store::Ref::new(0, 1),
            team: 1,
            is_human: true,
            repair_capable: false,
        });
        let mut buf = Vec::new();
        write_own_pilot(&srv, profile, 0, None, [0.0; 2], false, [0.0; 2], false, &bfe_sim::space::local::DoubleTapDetector::default(), &mut buf).unwrap();
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let OwnSpaceBody::Pilot(own0) = space.receive_own(&buf, 10, 10).unwrap() else {
            unreachable!()
        };

        let held_ack = PilotControls {
            mouse: [0.5, 0.0], // edge from tick 10: must NOT repeat on gap tick 11
            flight: SpacePilotInput {
                throttle: 0.75,
                roll: 0.25,
                ..Default::default()
            },
            ..Default::default()
        };
        let cmd12a = PilotControls {
            mouse: [6.0, -0.2], // > 4.0: clamped to 4.0 by PILOT wire codec!
            flight: SpacePilotInput {
                throttle: 0.5,
                trick_roll: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let cmd12b = PilotControls {
            mouse: [0.1, 0.0],
            flight: SpacePilotInput {
                throttle: 1.0,
                roll: -0.3,
                ..Default::default()
            },
            ..Default::default()
        };
        let cmd14 = PilotControls {
            flight: SpacePilotInput {
                throttle: 0.9,
                stick_x: 0.4,
                stick_y: -0.2,
                ..Default::default()
            },
            ..Default::default()
        };
        let pending = vec![
            (12u32, 11u32, 1u32, cmd12a),
            (12u32, 12u32, 1u32, cmd12b),
            (14u32, 13u32, 1u32, cmd14),
        ];

        // Step authoritative server using exact InputMailbox::take / Mailbox::take_command schedule.
        let mut srv_col = CollisionOwner::new();
        let _ = make_empty_world(&mut srv_col);
        let mut srv_flags = vec![0u8; 8];
        let mut srv_stick = [0.0; 2];
        let mut srv_boarding = false;
        let mut cur = quantize_pilot_controls(held_ack);
        for tick in 11..=14u32 {
            cur.clear_edges();
            for &(t, _, _, raw) in &pending {
                if t == tick {
                    let mut q = quantize_pilot_controls(raw);
                    q.carry_edges(cur);
                    cur = q;
                }
            }
            let fl = advance_pilot_stick(&mut srv_stick, &mut srv_boarding, &mut DoubleTapDetector::default(), false, cur, STEP_DT);
            srv.pending_input = fl;
            srv.step_tick(STEP_DT, profile, pad, &meta.data.bounds, &mut srv_col, 0, &mut srv_flags);
        }

        predictor.reconcile_pilot(&own0, 1, 1, &space, held_ack, true, &pending);
        let err = vec_dist(predictor.cur_pose.position, srv.position);
        assert!(err < 1e-9, "tick-scheduled replay diverged by {err} m");

        // Gunner seat: craft yawing at 1.0 rad/s rotates gunner world-space aim across RTT.
        let mut gun_own = own0;
        gun_own.is_gunner = true;
        gun_own.seat = 1;
        gun_own.yaw_rate = 1.0;
        let gun_pending: Vec<_> = (11..=22u32)
            .map(|t| (t, t, 1u32, PilotControls::default()))
            .collect();
        predictor.reset();
        predictor.reconcile_pilot(&gun_own, 1, 1, &space, PilotControls::default(), true, &gun_pending);
        let aim = predictor.gunner_aim.expect("gunner world aim");
        // Without attitude extrapolation, forward is [0,0,1]; with yaw_rate=1.0 for 0.2s, x rotates away from 0.
        assert!(aim[0].abs() > 0.15, "gunner aim {aim:?} did not follow turning craft");
        // The seat is shown with its aim, and goes with it when he takes the helm.
        for own in [gun_own, own0] {
            predictor.reconcile_pilot(&own, 1, 1, &space, PilotControls::default(), true, &gun_pending);
            predictor.present(1., STEP_DT);
            let Some(OwnSpaceOverride::Pilot { seat, gunner_aim, .. }) = predictor.override_pose else { panic!("no craft view") };
            assert_eq!((seat, gunner_aim.is_some()), (own.seat, own.is_gunner));
        }
    }

    /// A joined battle's seat snapshot: one unit, in a craft or at a chair.
    pub(crate) fn seat_unit(receiver: &mut Receiver, unit_slot: u16, is_chair: bool) {
        let online = receiver.space_online
            .get_or_insert_with(|| Box::new(OnlineSpace::new(test_meta().0, PositionBounds::default())));
        let mut payload = REVISION.to_le_bytes().to_vec();
        bfe_sim::wire::space::write_seats(&[SeatEntry { unit_slot, is_chair, seat: 0, mount_index: 2 }], &mut payload).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 256, &payload).unwrap();
    }

    #[test]
    fn a_craft_seat_is_seated_and_a_chair_operator_is_not() {
        let (meta, _) = test_meta();
        let mut online = OnlineSpace::new(meta, PositionBounds::default());
        let seat = |unit_slot, is_chair| SeatEntry { unit_slot, is_chair, seat: 0, mount_index: 2 };
        let mut payload = REVISION.to_le_bytes().to_vec();
        bfe_sim::wire::space::write_seats(&[seat(4, false), seat(9, true)], &mut payload).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 256, &payload).unwrap();
        assert!(online.is_seated(4) && !online.is_seated(9) && !online.is_seated(5));
        assert_eq!(online.craft_seat(4), Some((2, 0)));
        assert_eq!(online.craft_seat(9), None);
        online.receive_field(FIGHTER_SCHEMA, 256, &[]).unwrap();
        assert!(!online.is_seated(4));
    }

    #[test]
    fn online_door_collision_matches_server_passage_blocked_rule() {
        use bfe_sim::space::objects::SpaceDoor;
        let (base_meta, _) = test_meta();
        let mut meta_owned = Arc::try_unwrap(base_meta).ok().unwrap();
        meta_owned.data.doors = vec![
            SpaceDoor {
                id: 0,
                instance: 10,
                name: "door_solid".into(),
                class: "door_class".into(),
                body: None,
                matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.],
                position: [0.; 3],
                center: [0.; 3],
                door_trigger_radius: 4.0,
                trigger_position: [0.; 3],
                opening_clip: None,
                door_open: false,
                prev_door_open: false,
                previous_fraction: 0.0,
                open_fraction: 0.0,
                locked: false,
                collidable: true,
                visible: true,
            },
            SpaceDoor {
                id: 1,
                instance: 11,
                name: "door_noncollidable".into(),
                class: "door_class".into(),
                body: None,
                matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.],
                position: [0.; 3],
                center: [0.; 3],
                door_trigger_radius: 4.0,
                trigger_position: [0.; 3],
                opening_clip: None,
                door_open: false,
                prev_door_open: false,
                previous_fraction: 0.0,
                open_fraction: 0.0,
                locked: false,
                collidable: false,
                visible: true,
            },
        ];
        let meta = Arc::new(meta_owned);
        let mut online = OnlineSpace::new(meta, PositionBounds::default());

        let send_doors = |online: &mut OnlineSpace, d0: (u8, u8), d1: (u8, u8)| {
            let mut payload = REVISION.to_le_bytes().to_vec();
            payload.extend([1u8, 2u8, d0.0, d0.1, d1.0, d1.1]);
            assert!(online.receive_field(PROPS_SCHEMA, 1, &payload).unwrap());
        };

        // Opening door at 0.25 (64/255, flags=0x02 opening) STILL blocks passage (< 0.5).
        send_doors(&mut online, (64, 0x02), (0, 0x01));
        assert!(online.door_states[0].collidable, "opening door below 0.5 must block");
        assert!(!online.door_states[1].collidable, "non-collidable door must never block");

        // Locked door at 0.75 (192/255, flags=0x01 locked) STILL blocks passage.
        send_doors(&mut online, (192, 0x01), (64, 0x03));
        assert!(online.door_states[0].collidable, "locked door above 0.5 must block");
        assert!(!online.door_states[1].collidable);

        // Unlocked door at 0.75 (192/255, flags=0x02 opening) clears passage.
        send_doors(&mut online, (192, 0x02), (192, 0x00));
        assert!(!online.door_states[0].collidable, "unlocked door above 0.5 must clear");
    }

    #[test]
    fn space_lock_marks_follow_the_confirmation_tick_when_the_pilot_update_arrives_first() {
        use bfe_sim::space::flight::{SpaceLockState, SpaceOrdnanceKind};

        let mut data = Arc::try_unwrap(test_meta().0).ok().unwrap().data;
        data.fighter_slots = 2;
        data.fighter_pad_indices.push(0);
        data.profiles[0].weapons = vec![SpaceWeaponSpec {
            channel: 1, launcher: true, ordnance_kind: SpaceOrdnanceKind::Missile, lock_time: 0.125,
            ..Default::default()
        }];
        let meta = SpaceClientMeta::from_client_data(data, None);
        let bounds = PositionBounds::default();
        let mut online = OnlineSpace::new(meta.clone(), bounds);
        let mut history = History::new(meta.counts);
        let profile = &meta.data.profiles[0];
        let mut ships = [0, 1].map(|id| {
            SpaceFighter::spawned_on_pad(id, 1, 0, &meta.data.pads[0], 0, profile, 0., None, None)
        });
        ships[1].team = 2;
        let mut chunk = REVISION.to_le_bytes().to_vec();
        bfe_sim::wire::space::write_fighter_chunk(0, &ships, &bounds, &mut chunk).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 0, &chunk).unwrap();

        for (tick, progress, locked) in [(10, 0.0625, false), (14, 0.125, true)] {
            ships[0].weapon_locks[0] = SpaceLockState {
                kind: SpaceLockTargetKind::Fighter, target_index: 1, target_generation: 1,
                progress, locked, ..Default::default()
            };
            let mut own = Vec::new();
            write_own_pilot(&ships[0], profile, 0, None, [0.; 2], false, [0.; 2], false, &DoubleTapDetector::default(), &mut own).unwrap();
            online.receive_own(&own, tick, tick).unwrap();
            online.apply_own_to_latest(1, None, &mut history);
            if tick == 14 {
                // A delayed world update completes after a newer pilot correction.
                online.publish_snapshot_headless(12, 1, &mut history);
            }
            online.publish_snapshot_headless(tick, 1, &mut history);
        }
        for frame in [history.previous(12).unwrap(), history.previous(14).unwrap()] {
            let before = frame.cockpit.unwrap().target.unwrap();
            assert_eq!((before.id, before.fraction, before.locked), (1, 0.5, false));
            assert_eq!(frame.fighter_lock, Some((1, 1, 1, 0.5)));
        }
        let after = history.latest().unwrap().cockpit.unwrap().target.unwrap();
        assert_eq!((after.id, after.fraction, after.locked), (1, 1., true));

        // A restarted lock, a lost target and a new pick need not wait for a
        // complete world update. The pick itself stays while its lock restarts.
        for (tick, picked) in [(16, true), (18, false), (20, true)] {
            ships[0].weapon_locks[0] = if picked {
                SpaceLockState {
                    kind: SpaceLockTargetKind::Fighter, target_index: 1, target_generation: 1, progress: 0.03125,
                    ..Default::default()
                }
            } else { SpaceLockState::default() };
            let mut own = Vec::new();
            write_own_pilot(&ships[0], profile, 0, None, [0.; 2], false, [0.; 2], false, &DoubleTapDetector::default(), &mut own).unwrap();
            online.receive_own(&own, tick, tick).unwrap();
            online.apply_own_to_latest(1, None, &mut history);
            let frame = history.latest().unwrap();
            assert_eq!(frame.tick, 14);
            let target = frame.cockpit.unwrap().target.map(|t| (t.id, t.launcher, t.locked, t.fraction));
            assert_eq!(target, picked.then_some((1, None, false, 0.)), "tick {tick}");
            assert_eq!(frame.fighter_lock, picked.then_some((1, 1, 1, 0.)));
        }
    }

    #[test]
    fn online_cockpit_uses_shared_builder_for_ship_object_health_team_and_craft_life() {
        use bfe_sim::space::flight::{SpaceLockState, SpaceLockTargetKind};
        use bfe_sim::wire::mission as wire_m;
        let (base_meta, _) = test_meta();
        let mut meta_owned = Arc::try_unwrap(base_meta).ok().unwrap();
        meta_owned.data.profiles[0].weapons = vec![
            SpaceWeaponSpec {
                name: "w_primary".into(),
                seat: 0,
                channel: 0,
                lock_time: 1.0,
                ..Default::default()
            },
            SpaceWeaponSpec {
                name: "w_missile".into(),
                seat: 0,
                channel: 1,
                lock_time: 2.0,
                ..Default::default()
            },
        ];
        meta_owned.names = Arc::new(Names::from_parts(
            &meta_owned.data.profiles,
            &meta_owned.data.buildings,
            None,
        ));
        let meta = Arc::new(meta_owned);
        let mut online = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);

        // Install a replicated critical system on building index 7 with real HP & team 2.
        let roster = wire_m::Roster {
            teams: [
                wire_m::Team { name: "t1".into(), icons: vec![], classes: vec![] },
                wire_m::Team { name: "t2".into(), icons: vec![], classes: vec![] },
            ],
        };
        let mut mission = Mission::new(&roster, |_| None);
        let mut sys_payload = wire_m::REVISION.to_le_bytes().to_vec();
        wire_m::write_system(
            &wire_m::System {
                index: 0,
                alive: true,
                marker: true,
                team: 2,
                placed: wire_m::Placed::Building(7),
                points: 20,
                health: Some([450.0, 1200.0]),
                shield: None,
                hud: None,
                link: None,
                name: "sys0",
            },
            &mut sys_payload,
        );
        mission.install(wire_m::SYSTEM_SCHEMA, 0, &sys_payload).unwrap();

        let profile = &meta.data.profiles[0];
        let pad = &meta.data.pads[0];
        let mut f = SpaceFighter::spawned_on_pad(0, 1, 0, pad, 0, profile, 0.0, None, None);
        f.weapon_locks[1] = SpaceLockState {
            weapon_index: 1,
            kind: SpaceLockTargetKind::Object,
            target_index: 7,
            target_generation: 3,
            progress: 1.0,
            locked: false,
            lost_los_time: 0.0,
            ..Default::default()
        };
        let mut own_buf = Vec::new();
        write_own_pilot(&f, profile, 0, Some(1), [0.; 2], false, [0.; 2], false, &bfe_sim::space::local::DoubleTapDetector::default(), &mut own_buf).unwrap();
        online.receive_own(&own_buf, 1, 10).unwrap();
        online.publish_snapshot(10, 1, Some(&mission), &mut history);
        assert_eq!(history.latest().unwrap().cockpit.unwrap().target.unwrap().launcher, None, "no launcher in this seat");
        let target = history.latest().unwrap().cockpit.unwrap().target.expect("ship-object target");
        assert_eq!(target.team, 2);
        assert_eq!((target.hp, target.max_hp), (450.0, 1200.0));
        assert!((target.fraction - 0.5).abs() < 1e-5);

        // Once the ship object is destroyed, the cockpit target clears.
        let mut dead_sys = wire_m::REVISION.to_le_bytes().to_vec();
        wire_m::write_system(
            &wire_m::System {
                index: 0,
                alive: false,
                marker: true,
                team: 2,
                placed: wire_m::Placed::Building(7),
                points: 20,
                health: Some([0.0, 1200.0]),
                shield: None,
                hud: None,
                link: None,
                name: "sys0",
            },
            &mut dead_sys,
        );
        mission.install(wire_m::SYSTEM_SCHEMA, 0, &dead_sys).unwrap();
        online.dirty_fields = true;
        online.publish_snapshot(13, 1, Some(&mission), &mut history);
        assert!(history.latest().unwrap().cockpit.unwrap().target.is_none());

        // Craft lock checks fighter liveness and generation match.
        online.fighters[0] = Some(FighterWireState {
            generation: 5,
            profile: 0,
            team: 2,
            state: SpaceFlightState::Flying,
            mobile_spawn: false,
            thrusting: true,
            pose: Pose::default(),
            velocity: [0.; 3],
            health: 250.0,
            max_health: 1000.0,
            min_speed: 35.0,
            max_speed: 105.0,
        });
        f.weapon_locks[1] = SpaceLockState {
            weapon_index: 1,
            kind: SpaceLockTargetKind::Fighter,
            target_index: 0,
            target_generation: 99, // wrong life!
            progress: 2.0,
            locked: true,
            lost_los_time: 0.0,
            ..Default::default()
        };
        own_buf.clear();
        write_own_pilot(&f, profile, 0, Some(1), [0.; 2], false, [0.; 2], false, &bfe_sim::space::local::DoubleTapDetector::default(), &mut own_buf).unwrap();
        online.receive_own(&own_buf, 2, 16).unwrap();
        online.dirty_fields = true;
        online.publish_snapshot(16, 1, Some(&mission), &mut history);
        assert!(
            history.latest().unwrap().cockpit.unwrap().target.is_none(),
            "stale fighter generation must not resolve as a live cockpit target"
        );
    }

    #[test]
    fn two_window_space_events_survive_lost_snapshot_and_deduplicate_clean_stream() {
        let (base_meta, _) = test_meta();
        let mut meta_owned = Arc::try_unwrap(base_meta).ok().unwrap();
        meta_owned.data.weapon_hashes = vec![0x1234_5678];
        let meta = Arc::new(meta_owned);
        let bounds = PositionBounds::default();

        // Build one 0x0214 tag 1 event payload with 1 launch (tick_offset=2), 1 impact (tick_offset=1), and 1 fighter death.
        let make_events = |launch_off: u8, impact_off: u8| {
            let mut payload = REVISION.to_le_bytes().to_vec();
            payload.extend([1u8, 1, 1, 1]); // tag=1, launches=1, impacts=1, deaths=1
            // Launch: serial=42, weapon_idx=0, flags=tick_offset | team 1 (1<<4), origin=[0,0,0], vel=[0,0,100]
            payload.extend(42u16.to_le_bytes());
            payload.extend([0u8, (launch_off & 7) | (1u8 << 4)]);
            payload.extend([0u8; 9]); // origin u24*3
            payload.extend([0i16, 0, 800].into_iter().flat_map(i16::to_le_bytes));
            // Impact: serial=42, weapon_idx=0, flags=tick_offset | blast (1<<6), pos=[0,0,0]
            payload.extend(42u16.to_le_bytes());
            payload.extend([0u8, (impact_off & 7) | (1u8 << 6)]);
            payload.extend([0u8; 9]);
            // Death: class_idx=0, is_building=0, pos=[1,2,3]
            payload.extend(0u16.to_le_bytes());
            payload.push(0u8);
            payload.extend([1u8, 0, 0, 2, 0, 0, 3, 0, 0]);
            payload
        };
        let payload_pub1 = make_events(2, 1);
        let payload_pub2 = make_events(5, 4);

        // Clean stream receiving the carried-over event in two consecutive publications
        // emits each launch, impact, and death ONCE (deduplicated on the second window).
        let mut clean = OnlineSpace::new(meta.clone(), bounds);
        let mut clean_hist = History::new(meta.counts);
        clean.publish_snapshot(7, 1, None, &mut clean_hist);
        clean.receive_field(ORDNANCE_SCHEMA, 1, &payload_pub1).unwrap();
        clean.publish_snapshot(10, 1, None, &mut clean_hist);
        let f1 = clean_hist.latest().unwrap();
        assert_eq!(f1.rounds.len(), 2, "first publication must emit 1 launch + 1 impact");
        assert_eq!(f1.deaths.len(), 1, "first publication must emit 1 death");
        assert_eq!(f1.rounds[0].1.born, 8);
        assert_eq!(f1.rounds[1].1.tick, 9);

        clean.receive_field(ORDNANCE_SCHEMA, 1, &payload_pub2).unwrap();
        clean.publish_snapshot(13, 1, None, &mut clean_hist);
        let f2 = clean_hist.latest().unwrap();
        assert_eq!(f2.rounds.len(), 0, "carried-over launch/impact must not duplicate");
        assert_eq!(f2.deaths.len(), 0, "carried-over death must not duplicate");

        // Lossy stream dropping publication 1 still receives the entire event on publication 2
        // with its exact birth/impact tick reconstructed via 0..=5 tick_offset.
        let mut lossy = OnlineSpace::new(meta.clone(), bounds);
        let mut lossy_hist = History::new(meta.counts);
        lossy.publish_snapshot(7, 1, None, &mut lossy_hist);
        lossy.receive_field(ORDNANCE_SCHEMA, 1, &payload_pub2).unwrap();
        lossy.publish_snapshot(13, 1, None, &mut lossy_hist);
        let recovered = lossy_hist.latest().unwrap();
        assert_eq!(recovered.rounds.len(), 2, "dropped first snapshot must recover launch + impact");
        assert_eq!(recovered.rounds[0].1.born, 8, "carried launch tick_offset=5 must reconstruct exact tick 8");
        assert_eq!(recovered.rounds[1].1.tick, 9, "carried impact tick_offset=4 must reconstruct exact tick 9");
        assert_eq!(recovered.deaths.len(), 1, "dropped first snapshot must recover death");
    }

    #[test]
    fn rebuilt_turret_emits_destruction_on_second_death_while_carryover_still_dedups() {
        let (mut meta, _) = test_meta();
        let meta_owned = Arc::get_mut(&mut meta).unwrap();
        meta_owned.building_by_index.insert(20, 0);
        meta_owned.building_hashes = vec![0x88b9_53ee];
        meta_owned.counts.buildings = 1;

        let bldg_death_payload = || {
            let mut payload = REVISION.to_le_bytes().to_vec();
            payload.extend([1u8, 0, 0, 1]);
            // Building death: class_idx=20, is_building=1, fixed pos=[100,200,300]
            payload.extend(20u16.to_le_bytes());
            payload.push(1u8);
            payload.extend([100u8, 0, 0, 200, 0, 0, 44, 1, 0]);
            payload
        };
        let mut online = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut hist = History::new(meta.counts);
        online.publish_snapshot(7, 1, None, &mut hist);

        // First death at tick 10 -> emitted once.
        online.receive_field(ORDNANCE_SCHEMA, 1, &bldg_death_payload()).unwrap();
        online.publish_snapshot(10, 1, None, &mut hist);
        assert_eq!(hist.latest().unwrap().deaths.len(), 1, "first turret death must emit");

        // Carried-over repeat 3 ticks later -> still deduplicated.
        online.receive_field(ORDNANCE_SCHEMA, 1, &bldg_death_payload()).unwrap();
        online.publish_snapshot(13, 1, None, &mut hist);
        assert_eq!(hist.latest().unwrap().deaths.len(), 0, "carried-over repeat within window must dedup");

        // Rebuilt turret destroyed again 50 ticks later at the exact same fixed position -> must emit!
        online.receive_field(ORDNANCE_SCHEMA, 1, &bldg_death_payload()).unwrap();
        online.publish_snapshot(63, 1, None, &mut hist);
        assert_eq!(hist.latest().unwrap().deaths.len(), 1, "second destruction of rebuilt turret must emit");
    }

    #[test]
    fn events_of_snapshots_that_never_complete_are_drawn_once_with_their_own_tick() {
        let (base_meta, _) = test_meta();
        let mut meta_owned = Arc::try_unwrap(base_meta).ok().unwrap();
        meta_owned.data.weapon_hashes = vec![0x0bad_cafe];
        let meta = Arc::new(meta_owned);
        // One events field: launches and impacts as (serial, tick offset),
        // destruction bursts by their first position code.
        let field = |launches: &[(u16, u8)], impacts: &[(u16, u8)], deaths: &[u8]| {
            let mut payload = REVISION.to_le_bytes().to_vec();
            payload.extend([1u8, launches.len() as u8, impacts.len() as u8, deaths.len() as u8]);
            for &(serial, off) in launches {
                payload.extend(serial.to_le_bytes());
                payload.extend([0u8, off | (2u8 << 4)]);
                payload.extend([0u8; 9]);
                payload.extend([0i16, 120, 0].into_iter().flat_map(i16::to_le_bytes));
            }
            for &(serial, off) in impacts {
                payload.extend(serial.to_le_bytes());
                payload.extend([0u8, off]);
                payload.extend([0u8; 9]);
            }
            for &at in deaths {
                payload.extend(0u16.to_le_bytes());
                payload.push(0u8);
                payload.extend([at, 0, 0, 0, 0, 0, 0, 0, 0]);
            }
            payload
        };
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);
        space.publish_snapshot(7, 1, None, &mut history);
        // Snapshots 10 and 13 deliver their events part but never complete
        // (another part or the own datagram is lost); 16 completes.
        space.receive_field_at(10, ORDNANCE_SCHEMA, 1, &field(&[(50, 1)], &[(50, 0)], &[3])).unwrap();
        space.receive_field_at(13, ORDNANCE_SCHEMA, 1, &field(&[(50, 4), (51, 2)], &[(50, 3), (51, 1)], &[3])).unwrap();
        space.receive_field_at(16, ORDNANCE_SCHEMA, 1, &field(&[(51, 5), (52, 0)], &[(51, 4)], &[9])).unwrap();
        space.publish_snapshot(16, 1, None, &mut history);
        let frame = history.latest().unwrap();
        let launch = |serial: u32| {
            let found: Vec<_> = frame.rounds.iter().filter(|(_, r)| r.active && r.serial as u32 == serial).collect();
            assert_eq!(found.len(), 1, "launch {serial} drawn once");
            found[0].1.born
        };
        let impact = |serial: u32| {
            let found: Vec<_> = frame.rounds.iter().filter(|(_, r)| !r.active && r.serial as u32 == serial).collect();
            assert_eq!(found.len(), 1, "impact {serial} drawn once");
            found[0].1.tick
        };
        assert_eq!([launch(50), launch(51), launch(52)], [9, 11, 16]);
        assert_eq!([impact(50), impact(51)], [10, 12]);
        assert_eq!(frame.deaths.len(), 2, "each burst drawn once");
        assert_eq!(frame.launches.len(), 3, "carried launches sound once each");
        // Nothing is held for the next frame.
        space.publish_snapshot(19, 1, None, &mut history);
        let next = history.latest().unwrap();
        assert!(next.rounds.is_empty() && next.deaths.is_empty());
    }

    #[test]
    fn a_gun_can_only_be_targeted_while_it_stands() {
        let (meta, _) = test_meta();
        let mut space = OnlineSpace::new(meta, PositionBounds::default());
        for (state, health) in [(1., 200.), (2., 0.), (0., 0.), (1., 150.)] {
            space.receive_gun(7, state, 1., health);
            let target = space.target_facts(SpaceLockTargetKind::Object, 7, 1, None);
            assert_eq!(target.map(|t| (t.team, t.hp, t.max_hp)), (state == 1.).then_some((1, health as f32, 200.)));
        }
    }

    #[test]
    fn online_turret_aim_reflects_building_destruction_and_rebuild_summary() {
        let (meta, _) = test_meta();
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);
        // Before any building summary arrives, turret defaults alive with unknown health.
        space.publish_snapshot(1, 1, None, &mut history);
        let t0 = history.latest().unwrap().turrets[0];
        assert_eq!((t0.building, t0.alive, t0.health), (7, true, None));
        // Server publishes building 7 destroyed (id = 200_000 + 7).
        let dead = br#"[7,"destroyed",0.0,1,null,0,0,0,0,false,false]"#;
        space.receive_building_summary(200_007, dead);
        space.publish_snapshot(4, 1, None, &mut history);
        let t1 = history.latest().unwrap().turrets[0];
        assert_eq!((t1.building, t1.alive, t1.health), (7, false, Some(0.0)));
        // Server publishes building 7 rebuilt at 120 HP.
        let rebuilt = br#"[7,"built",120.0,1,null,0,0,0,0,false,false]"#;
        space.receive_building_summary(200_007, rebuilt);
        space.publish_snapshot(7, 1, None, &mut history);
        let t2 = history.latest().unwrap().turrets[0];
        assert_eq!((t2.building, t2.alive, t2.health), (7, true, Some(120.0)));
    }

    #[test]
    fn a_join_and_a_reset_place_debris_without_animation_records() {
        use bfe_sim::space::world_anim::AnimatedObject;
        let id = Matrix4::default().elements;
        let debris = AnimatedObject {
            name: "debris".into(), prop_instance: 10,
            base_matrix: id, base_inverse: id, prev_matrix: id,
            live_matrix: id, live_inverse: id, bodies: [None; 3],
        };
        let (mut meta, _) = test_meta();
        let owned = Arc::get_mut(&mut meta).unwrap();
        owned.data.world_anims = SpaceWorldAnims::build_with_asteroids(
            &Default::default(), vec![debris], &[(0, [1., 0., 0., 0., 0., 0.])],
        );
        owned.counts.props = 1;
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        for tick in [180, 60] {
            let mut history = History::new(meta.counts);
            space.publish_snapshot(tick, 1, None, &mut history);
            let p = &history.latest().unwrap().props[0];
            assert_eq!(p.current[12], f64::from(tick) / 60.);
            assert!((p.previous[12] - f64::from(tick - 1) / 60.).abs() < 1e-12);
            assert_eq!(space.world_anim_matrix(10).unwrap().0, p.current);
            space.reset();
        }
    }

    fn animated_meta() -> (Arc<SpaceClientMeta>, Collision) {
        use bfe_content::world_anim::{WorldAnimBinding, WorldAnimClip, WorldAnimGroup, WorldAnimKey, WorldAnimations};
        use bfe_sim::space::world_anim::AnimatedObject;

        let key = |time: f64, value: [f64; 3]| WorldAnimKey { time, value, kind: 1, tangents: [0.0; 6] };
        let clip = |name: &str, from: [f64; 3], to: [f64; 3]| WorldAnimClip {
            name: name.into(),
            duration: 2.0,
            looping: false,
            local_translation: false,
            positions: vec![key(0.0, from), key(2.0, to)],
            rotations: vec![key(0.0, [0.0; 3])],
        };
        let group = |name: &str, clip: &str, objs: &[&str]| WorldAnimGroup {
            name: name.into(),
            default_on: false,
            stop_when_controlled: false,
            disable_hierarchies: false,
            bindings: objs.iter().map(|o| WorldAnimBinding { clip: clip.into(), object: (*o).into() }).collect(),
        };
        let anims = WorldAnimations {
            clips: vec![
                clip("extend", [-4.0, 0.0, 0.0], [0.0; 3]),
                clip("sway", [0.0; 3], [0.0, 2.0, 0.0]),
            ],
            groups: vec![
                group("open", "extend", &["left", "right"]),
                group("lamp", "sway", &["lamp", "left"]),
            ],
            hierarchies: vec![],
        };
        let id = Matrix4::default().elements;
        let obj = |name: &str, prop_instance: usize| AnimatedObject {
            name: name.into(),
            prop_instance,
            base_matrix: id,
            base_inverse: id,
            prev_matrix: id,
            live_matrix: id,
            live_inverse: id,
            bodies: [None; 3],
        };
        let (mut meta, collision) = test_meta();
        let meta_owned = Arc::get_mut(&mut meta).unwrap();
        meta_owned.data.world_anims = SpaceWorldAnims::build_with_asteroids(
            &anims, vec![obj("left", 10), obj("right", 11), obj("lamp", 12), obj("rock", 13)],
            &[(3, [6., 0., 0., 0., 0.3, -0.2])],
        );
        meta_owned.counts.props = 4;
        (meta, collision)
    }

    #[test]
    fn replay_sweeps_match_full_poses_across_clock_changes_and_rewinds() {
        let (meta, _) = animated_meta();
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);
        space.set_anim_clocks(&[(1, 2, 60), (0, 1, 40)]);
        space.publish_snapshot_headless(60, 1, &mut history);
        let mut predicted = meta.data.world_anims.clone();
        let mut expected = predicted.clone();

        // The next replay rewinds with a newer clock record pending. The last
        // starts before the most recent complete snapshot.
        for (ack, count, changed) in [(60, 120, false), (60, 9, true), (47, 3, false)] {
            if changed {
                space.set_anim_clocks(&[(0, 2, 12), (1, 1, 15)]);
            }
            for tick in ack + 1..=ack + count {
                replay_animated_tick(&mut predicted, &space, tick, tick == ack + 1);
                expected.sync_from_applied(&space.anim_clocks, tick, None);
                for (a, b) in predicted.objects.iter().zip(&expected.objects) {
                    assert_eq!(a.prev_matrix, b.prev_matrix, "sweep start at {tick}");
                    assert_eq!(a.live_matrix, b.live_matrix, "sweep end at {tick}");
                    assert_eq!(a.live_inverse, b.live_inverse, "inverse at {tick}");
                }
            }
        }
    }

    #[test]
    fn pilot_replay_restores_shown_rock_collision_or_the_first_correction() {
        let (meta, collision) = animated_meta();
        let mut predictor = SpacePredictor::new(meta.clone(), collision.clone(), 0);
        let kernel = collision.borrow_mut().body_new(0, 1) as u32;
        let (lo, hi) = ([-1.; 3], [2.; 3]);
        predictor.attach_animated_bodies(&[(13, [Some((kernel, lo, hi)), None, None])]);
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);
        let profile = &meta.data.profiles[0];
        let mut f = SpaceFighter::spawned_on_pad(0, 1, 0, &meta.data.pads[0], 0, profile, 0., None, None);
        f.state = SpaceFlightState::Flying;
        f.position = [100., 200., 300.];
        let mut buf = Vec::new();
        write_own_pilot(&f, profile, 0, None, [0.; 2], false, [0.; 2], false, &DoubleTapDetector::default(), &mut buf).unwrap();
        for (shown, ack) in [(0, 15), (45, 45), (51, 48), (54, 60)] {
            if shown != 0 {
                space.publish_snapshot_headless(shown, 1, &mut history);
            }
            let OwnSpaceBody::Pilot(own) = space.receive_own(&buf, ack, ack).unwrap() else { unreachable!() };
            let pending = [(ack + 9, ack + 1, 1, PilotControls::default())];
            predictor.reconcile_pilot(&own, 1, 1, &space, PilotControls::default(), true, &pending);
            assert_eq!(predictor.last_replayed_tick, ack + 9);
            let mut expected = meta.data.world_anims.clone();
            expected.sync_from_applied(&[], if shown == 0 { ack } else { shown }, None);
            let rock = &expected.objects[3];
            let bodies = collision.borrow();
            let body = &bodies.state.bodies[kernel as usize];
            assert_eq!(body.matrix, rock.live_matrix);
            assert_eq!(body.inverse, rock.live_inverse);
            assert_eq!(body.bounds, crate::online::props::transform_aabb(lo, hi, &rock.live_matrix));
        }
    }

    // On a non-terrain map with partly overlapping
    // groups (`open` binds [left, right], `lamp` binds [lamp, left]), when the
    // server omits `lamp` from the filtered Space record (`FRIGATES`), a client
    // of this build takes pose AND collision (`world_anim_matrix`) from
    // `WORLD_ANIM` (`set_anim_clocks`), and even if an earlier snapshot already
    // published before clocks arrived, the opening animated snapshot seeds
    // `previous` from `obj.prev_matrix` rather than sliding from `base_matrix`.
    #[test]
    fn world_anim_record_overrides_filtered_frigates_for_pose_collision_and_opening_frame() {
        let (meta, _) = animated_meta();
        let mut space = OnlineSpace::new(meta.clone(), PositionBounds::default());
        let mut history = History::new(meta.counts);

        // An early snapshot arrives at tick 10 before any animation clocks.
        space.publish_snapshot(10, 1, None, &mut history);
        assert_eq!(space.last_pub_tick, 10);
        assert_eq!(space.world_anims.sim_tick, 10);
        assert_eq!(space.world_anim_matrix(13).unwrap().0[12], 1.);
        space.publish_snapshot(40, 1, None, &mut history);
        let before = history.latest().unwrap().props.iter().find(|p| p.instance == 13).unwrap();
        assert_eq!((before.previous[12], before.current[12]), (1., 4.));

        // At tick 100: group 1 (`lamp`) paused at 60 ticks (y = +1.0 m), group 0
        // (`open`) playing from origin 40 (60 ticks in -> x = -2.0 m).
        // Filtered FRIGATES drops group 1 to (0, 0), while WORLD_ANIM sends both
        // in application order [(1, 2, 60), (0, 1, 40)].
        let mut frigates = REVISION.to_le_bytes().to_vec();
        frigates.extend([2u8, 1u8]);
        frigates.extend(40u32.to_le_bytes());
        frigates.push(0u8);
        frigates.extend(0u32.to_le_bytes());
        space.receive_field(FRIGATES_SCHEMA, 0, &frigates).unwrap();
        space.set_anim_clocks(&[(1, 2, 60), (0, 1, 40)]);
        space.publish_snapshot(100, 1, None, &mut history);

        let frame = history.latest().unwrap();
        let left = frame.props.iter().find(|p| p.instance == 10).unwrap();
        let right = frame.props.iter().find(|p| p.instance == 11).unwrap();
        let lamp = frame.props.iter().find(|p| p.instance == 12).unwrap();
        let rock = frame.props.iter().find(|p| p.instance == 13).unwrap();
        assert_eq!((frame.prev_tick, rock.previous[12], rock.current[12]), (Some(40), 4., 10.));
        assert_eq!(space.world_anim_matrix(13).unwrap().0, rock.current);
        assert!((left.current[12] - -2.0).abs() < 1e-9, "left posed by open: {}", left.current[12]);
        assert!((right.current[12] - -2.0).abs() < 1e-9, "right posed by open: {}", right.current[12]);
        assert!((lamp.current[13] - 1.0).abs() < 1e-9, "lamp posed by WORLD_ANIM despite omitted from FRIGATES: {}", lamp.current[13]);
        // Collision pose matches visual pose for every prop including `lamp`.
        assert!((space.world_anim_matrix(12).unwrap().0[13] - 1.0).abs() < 1e-9);
        assert!((space.world_anim_matrix(10).unwrap().0[12] - -2.0).abs() < 1e-9);
        // Opening animated snapshot does not slide from base_matrix (0.0) even though tick 10 already published.
        let expected_prev_x = -4.0 + 4.0 * (59.0 / 120.0);
        assert!((left.previous[12] - expected_prev_x).abs() < 1e-9, "opening animated previous={}", left.previous[12]);
        assert!((lamp.previous[13] - 1.0).abs() < 1e-9, "paused lamp previous={}", lamp.previous[13]);
    }

    #[test]
    fn online_space_snapshot_populates_piloted_turret_audio_launches_and_doors() {
        use bfe_sim::space::objects::SpaceDoor;
        use bfe_sim::wire::space::write_fighter_chunk;

        let (mut meta, _) = test_meta();
        let meta_owned = Arc::get_mut(&mut meta).unwrap();
        let weapon_hash = zero_hash("wpn_space_synth");
        meta_owned.data.weapon_hashes = vec![weapon_hash];
        meta_owned.data.profiles[0].weapons.push(SpaceWeaponSpec {
            name: "wpn_space_synth".into(),
            shots_per_salvo: 2,
            ..Default::default()
        });
        meta_owned.data.buildings[0].terminal = Some(bfe_sim::space::objects::SpaceTerminalState {
            remote_turret: Some(7),
            ..Default::default()
        });
        meta_owned.data.doors = vec![SpaceDoor {
            id: 0,
            instance: 20,
            name: "door_hangar".into(),
            class: "door_synth".into(),
            body: None,
            matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 40., 5., -10., 1.],
            position: [40., 5., -10.],
            center: [40., 5., -10.],
            door_trigger_radius: 4.0,
            trigger_position: [40., 5., -10.],
            opening_clip: None,
            door_open: false,
            prev_door_open: false,
            previous_fraction: 0.0,
            open_fraction: 0.0,
            locked: false,
            collidable: true,
            visible: true,
        }];
        let bounds = PositionBounds::default();
        let mut online = OnlineSpace::new(meta.clone(), bounds);
        let mut history = History::new(meta.counts);

        // Seat zero operates the fighter. The chair is occupied independently.
        let mut craft = SpaceFighter::spawned_on_pad(
            0, 1, 0, &meta.data.pads[0], 0, &meta.data.profiles[0], 0., None, None,
        );
        craft.state = SpaceFlightState::Flying;
        craft.position = [120., 15., -30.];
        let mut f_payload = REVISION.to_le_bytes().to_vec();
        write_fighter_chunk(0, std::slice::from_ref(&craft), &bounds, &mut f_payload).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 0, &f_payload).unwrap();

        let mut seats = REVISION.to_le_bytes().to_vec();
        bfe_sim::wire::space::write_seats(&[
            SeatEntry { unit_slot: 1, is_chair: false, seat: 0, mount_index: 0 },
            SeatEntry { unit_slot: 2, is_chair: true, seat: 0, mount_index: 0 },
        ], &mut seats).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 256, &seats).unwrap();

        // 2. Baseline closed door (tick 1) -> no initial join spam; then opening door (tick 2) -> DoorEvent::Open.
        let mut d_closed = REVISION.to_le_bytes().to_vec();
        d_closed.extend([1u8, 1u8, 0u8, 0x00]);
        online.receive_field(PROPS_SCHEMA, 1, &d_closed).unwrap();
        online.publish_snapshot_headless(1, 1, &mut history);
        assert!(
            history.latest().unwrap().door_events.is_empty(),
            "first door snapshot on join must seed state without spurious door audio"
        );

        let mut d_open = REVISION.to_le_bytes().to_vec();
        d_open.extend([1u8, 1u8, 128u8, 0x02]);
        online.receive_field(PROPS_SCHEMA, 1, &d_open).unwrap();

        // 3. Weapon launch event -> `frame.launches` carries `(weapon_hash, origin)`.
        let origin = bfe_sim::wire::space::encode_pos_u24(&bounds, [120., 15., -30.]);
        let vel = bfe_sim::wire::space::encode_vel([0., 0., 200.], 8.0);
        let mut ev_payload = REVISION.to_le_bytes().to_vec();
        // Two rounds in one salvo, carried again in the next snapshot.
        ev_payload.extend([1u8, 2, 0, 0]);
        for serial in [42u16, 43] {
            ev_payload.extend(serial.to_le_bytes());
            ev_payload.extend([0, 1 << 4]);
            for c in origin {
                ev_payload.extend(&c.to_le_bytes()[..3]);
            }
            for v in vel {
                ev_payload.extend(v.to_le_bytes());
            }
        }
        online.receive_field(ORDNANCE_SCHEMA, 1, &ev_payload).unwrap();

        // 4. Turret aim update -> `Aim` carries class, weapon, position, rates, and held state.
        let mut aim_payload = REVISION.to_le_bytes().to_vec();
        aim_payload.extend([0u8, 1u8]);
        aim_payload.extend(1000i16.to_le_bytes());
        aim_payload.extend((-200i16).to_le_bytes());
        online.receive_field(PROPS_SCHEMA, 0, &aim_payload).unwrap();

        online.publish_snapshot_headless(2, 1, &mut history);
        let frame = history.latest().unwrap();

        assert_eq!(frame.hulls.len(), 1);
        assert!(frame.hulls[0].piloted, "flying online fighter must be marked piloted for engine audio");

        assert_eq!(frame.turrets.len(), 1);
        let tur = &frame.turrets[0];
        assert_eq!(tur.class, zero_hash(&meta.data.buildings[0].class));
        assert_eq!(tur.weapon, zero_hash(&meta.data.buildings[0].turret.as_ref().unwrap().weapon.name));
        assert_eq!(tur.position, meta.data.buildings[0].center);
        assert!(tur.yaw_rate > 0.0 && tur.pitch_rate > 0.0);
        assert!(tur.held, "turning remote turret must be marked held for whir audio");

        assert_eq!(frame.launches.len(), 1);
        let until = frame.hulls[0].map_fire_until;
        assert!(until > frame.tick, "the launch reveals this fighter");
        assert_eq!(frame.launches[0].0, weapon_hash);
        assert!((frame.launches[0].1[0] - 120.0).abs() < 1.0);

        assert_eq!(frame.door_events.len(), 1);
        assert!(matches!(
            frame.door_events[0],
            audio_control::swbf2::vehicles::DoorEvent::Open { class_hash, position }
                if class_hash == zero_hash("door_synth") && position == [40., 5., -10.]
        ));

        online.receive_field(ORDNANCE_SCHEMA, 1, &ev_payload).unwrap();
        online.receive_field(PROPS_SCHEMA, 1, &d_open).unwrap();
        online.publish_snapshot_headless(3, 1, &mut history);
        let frame = history.latest().unwrap();
        assert!(frame.turrets[0].held, "an occupied gun remains held at rest");
        assert!(frame.launches.is_empty() && frame.door_events.is_empty());
        assert_eq!(frame.hulls[0].map_fire_until, until, "a repeated launch cannot extend detection");

        online.receive_field(FIGHTER_SCHEMA, 256, &[]).unwrap();
        online.publish_snapshot_headless(4, 1, &mut history);
        let frame = history.latest().unwrap();
        assert!(!frame.turrets[0].held);
        assert!(!frame.hulls[0].piloted, "flight state alone does not imply occupancy");

        craft.generation += 1;
        let mut next = REVISION.to_le_bytes().to_vec();
        write_fighter_chunk(0, &[craft], &bounds, &mut next).unwrap();
        online.receive_field(FIGHTER_SCHEMA, 0, &next).unwrap();
        online.publish_snapshot_headless(5, 1, &mut history);
        assert_eq!(history.latest().unwrap().hulls[0].map_fire_until, 0);

        online.reset();
        history.reset();
        online.receive_field(PROPS_SCHEMA, 1, &d_open).unwrap();
        online.publish_snapshot_headless(1, 1, &mut history);
        assert!(history.latest().unwrap().door_events.is_empty());
    }
}
