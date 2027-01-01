//! Dedicated connections use multiplayer-world.js addPlayer and SnapshotHost.addClient.
//! The content and construction receipts survive admission so later clients can
//! prepare their own class stock without reconstructing a second definition space.
use super::{rows::*, session, *};
use crate::{
    abi::context::{Context, Error},
    gen::*,
    world::owner::World,
};
use bfe_content::{content::Content, defs::Defs, files::Files};

/// The flight ceiling a network-admitted world's soldiers were built with.
pub fn flight_ceiling(world: &World) -> Option<f64> {
    world.network.as_ref().map(|network| bodies::mission_ceiling(&network.content.battle.world))
}

/// The dedicated Battlefront II host sends one notice for the rounds of an infantry blast.
pub(crate) fn group_infantry_fire(world: &World) -> bool {
    world.network.as_ref().is_some_and(|network| network.options.family == bfe_family::GameFamily::Swbf2)
}

/// The most registry ids the battle's bodies may take so far.
#[cfg(test)]
pub(crate) fn body_ids(world: &World) -> Option<u32> {
    world.network.as_ref()?.ids.battle.as_ref()?.construction_limit
}

pub(crate) struct Network {
    content: Content,
    defs: Defs,
    options: Options,
    ids: Ids,
    definitions: Definitions,
    holders: Vec<bodies::Holder>,
    bindings: session::PlayerBindings,
    handles: Handles,
    recon_keys: Vec<String>,
}

fn admit_network_content(w: &mut World, mut content: Content, files: &dyn Files, options: &Options, army_size: Option<f64>) -> Result<Admitted, AdmitError> {
    let defs = Defs::build(&content).map_err(failure)?;
    let doors = sequence::doors_of(&content)?;
    if options.family == bfe_family::GameFamily::Swbf2 {
        sequence::register_classes(w, &content, &defs)?;
    }
    let mut cx = Cx::new(&content, &defs, files, options, w.sim.strings.clone());
    cx.connection_capacity = 256;
    // Dedicated world-worker.js supplies armySize 32; LocalServer's
    // null choice retains the smaller authored offline populations.
    cx.army_size = army_size;
    let admitted = sequence::construct(w, &content, &defs, files, &mut cx, &mut Rows::default(), doors)?;
    if w.space.is_some() {
        crate::wire::store_source::publish_space(w, admitted.handles.store_source, admitted.wire_bounds);
    }
    let state = (cx.ids, cx.definitions, cx.holders, cx.player);
    // The local admission exercises the shared construction path, but its
    // Character is released before a network client can claim a slot.
    let setup = w
        .input
        .players
        .pool
        .get(admitted.handles.player as usize)
        .ok_or_else(|| failure("missing local player".into()))?;
    let character = setup.character.clone();
    let recon_key = setup.recon_key;
    retire_recon(w, character.as_ref(), recon_key);
    crate::players::module::players_drop_in(w, admitted.handles.player);
    if let Some(character) = character {
        release(w, character);
    }
    crate::wire::host::wire_host_op_in(w, admitted.handles.host as usize, 1, 1, 0., 0.);
    // Only UnitFactory's infantry catalog survives construction. The
    // owning collision, fleet and AI services already installed these
    // world assets; later addPlayer prepares actors, clips and weapons.
    // Retaining both copies charges every connection for map geometry
    // that its class stock can never read.
    content.weapon_packs = Vec::new();
    content.vehicle_models = None;
    content.vehicle_extras = None;
    content.props_models = None;
    content.vehicle_templates = Vec::new();
    content.vehicle_blockers = None;
    content.prop_bodies = Vec::new();
    content.prop_clips = Vec::new();
    content.death_regions = Vec::new();
    content.route_words = None;
    content.placed_items = Vec::new();
    // Keep the scalar kill plane, but release the collision loader's
    // authored triangle arrays after the kernel owns its native banks.
    let collision = &mut content.collision;
    collision.positions = std::rc::Rc::from([]);
    collision.indices = std::rc::Rc::from([]);
    collision.polygons = std::rc::Rc::from([]);
    collision.terrain_positions = std::rc::Rc::from([]);
    collision.terrain_indices = std::rc::Rc::from([]);
    collision.tri_bounds = Vec::new();
    collision.grid = None;
    w.network = Some(Box::new(Network {
        content,
        defs,
        options: options.clone(),
        ids: state.0,
        definitions: state.1,
        holders: state.2,
        bindings: state.3,
        handles: admitted.handles,
        recon_keys: Vec::new(),
    }));
    Ok(admitted)
}

impl Context {
    /// Set the dedicated world's publication epoch before any peers attach.
    /// Admission's tick-zero probe uses epoch one; later matches must publish
    /// the same epoch their welcome and input receivers advertise.
    pub fn world_network_epoch(&self, host: u32, epoch: u32) -> Result<(), Error> {
        self.owned(|w| {
            let host = w
                .wire
                .as_deref_mut()
                .and_then(|wire| wire.hosts.get_mut(host as usize))
                .ok_or_else(|| Error::host("unknown publication host"))?;
            if epoch == 0 || !host.clients.is_empty() {
                return Err(Error::host("publication epoch requires an empty host"));
            }
            host.epoch = f64::from(epoch);
            Ok(())
        })?
    }

    /// Developer-only dedicated authority admission with its own mission and seed.
    pub fn world_network_admit_mission(&self, files: &dyn Files, options: &Options, selection: &mission::MissionSelection,
        preferences: mission::MissionPreferences) -> Result<Admitted, Error> {
        self.world_network_mission_content(files,options,selection,preferences).map(|(admitted,_)|admitted)
    }

    pub fn world_network_mission_content(&self,files:&dyn Files,options:&Options,selection:&mission::MissionSelection,
        preferences:mission::MissionPreferences)->Result<(Admitted,mission::MissionResources),Error> {
        self.owned(|w| {
            // Without bots no unit count says how many places a side has.
            let army_size=(!options.bots.fielded).then_some(crate::battle::roster::MAX_TEAM_SIZE);
            let (admitted,_,resources)=mission::prepare(w,files,options,selection,preferences,true,&mut |_,_|{},
                |w,content,files,opts|admit_network_content(w,content,files,opts,army_size))?;
            crate::wire::store_source::publish_mission(w,admitted.handles.store_source);
            Ok((admitted,resources))
        })?.map_err(crate::abi::context_step::admit_error)
    }

    /// Same construction as world_admit, retaining the cold factory catalog.
    pub fn world_network_admit(
        &self,
        files: &dyn Files,
        options: &Options,
    ) -> Result<Admitted, Error> {
        // The one family check of a network admission, before any content is read.
        options.family.require_available().map_err(|e| Error::host(e.to_string()))?;
        self.owned(|w| -> Result<Admitted, AdmitError> {
            let loader = bfe_content::battle::Loader::new(files);
            let battle = bfe_content::battle::Battle::load(&loader, &options.map, &options.query())
                .map_err(failure)?;
            let content = Content::build(battle).map_err(failure)?;
            admit_network_content(w, content, files, options, Some(crate::battle::roster::MAX_TEAM_SIZE))
        })?
        .map_err(|e| Error::host(e.to_string()))
    }

    /// Family-explicit variant of [`Context::world_network_admit`].
    ///
    /// Delegates `GameFamily::Swbf1` directly to [`Context::world_network_admit`]
    /// so released 2004 behavior stays untouched, and admits 2005 worlds via
    /// `Battle::load_for_family`.
    pub fn world_network_admit_for_family(
        &self,
        files: &dyn Files,
        family: bfe_content::GameFamily,
        options: &Options,
        mission: Option<&str>,
    ) -> Result<Admitted, Error> {
        if family == bfe_content::GameFamily::Swbf1 {
            if mission.is_some() {
                return Err(Error::host(
                    "2004 network admission does not accept a mission override",
                ));
            }
            return self.world_network_admit(files, options);
        }
        // The battle's game is one value: the options' family is the one loaded.
        let options = &Options { family, ..options.clone() };
        self.owned(|w| -> Result<Admitted, AdmitError> {
            let loader = bfe_content::battle::Loader::new(files);
            let mut query = options.query();
            if let Some(m) = mission {
                query.push_str("&mission=");
                query.push_str(m);
            }
            let battle = bfe_content::battle::Battle::load_for_family(
                &loader,
                family,
                &options.map,
                &query,
            )
            .map_err(failure)?;
            let content = Content::build(battle).map_err(failure)?;
            admit_network_content(w, content, files, options, Some(crate::battle::roster::MAX_TEAM_SIZE))
        })?
        .map_err(|e| Error::host(e.to_string()))
    }

    /// Attach or detach a publication recipient with no player, character or mailbox.
    pub fn world_network_observer(&self, peer: u32, watching: bool) -> Result<(), Error> {
        self.owned(|world| {
            let source = world.network.as_ref().map(|network| network.handles.store_source)
                .ok_or_else(|| Error::host("network admission missing"))?;
            let recipient = watching.then_some(WireStorePeer { id: peer, character: None, mailbox: 0 });
            crate::wire::store_source::network_peer(world, source, peer, recipient);
            Ok(())
        })?
    }

    /// addPlayer reserves a named Character and stages one body per playable class.
    pub fn world_network_join(
        &self,
        files: &dyn Files,
        peer: u32,
        id: &str,
        name: &str,
        spectator: bool,
        auto: bool,
        team_select: bool,
        mailbox: u32,
        at: f64,
    ) -> Result<session::LocalPlayer, Error> {
        self.owned(|w| {
            let mut network = w
                .network
                .take()
                .ok_or_else(|| failure("network admission missing".into()))?;
            let result = network.join(
                w,
                files,
                peer,
                id,
                name,
                spectator,
                auto,
                team_select,
                mailbox,
                at,
            );
            w.network = Some(network);
            result
        })?
        .map_err(|e| Error::host(e.to_string()))
    }

    /// world.player(client).team is authoritative for team chat, including
    /// the bodiless interval between a team choice and the next spawn.
    pub fn world_network_team(&self, player: u32) -> Result<Option<f64>, Error> {
        self.owned(|w| w.input.players.pool.get(player as usize).map(|p| p.team))
    }

    /// Declines any hero offer currently open to `player` on the authoritative world so the
    /// award passes the hero on to the next eligible teammate on the next tick.
    pub fn world_network_decline_hero_offer(&self, player: u32) -> Result<bool, Error> {
        self.world_network_hero_answer(player, false)
    }

    /// Takes the hero offer open to `player` on the authoritative world: their soldier leaves the
    /// field without a death and their next life may be the hero.
    pub fn world_network_accept_hero_offer(&self, player: u32) -> Result<bool, Error> {
        self.world_network_hero_answer(player, true)
    }

    /// `player` changes unit at the command post they stand in, to `class` (the 2005 game's rule, checked
    /// by the world before anything is stored): their soldier is replaced where he stands by that class, which
    /// the world spawns at that post itself. Whether the rule allowed it.
    pub fn world_network_change_unit(&self, player: u32, class: &str) -> Result<bool, Error> {
        Ok(self.world_network_change_unit_result(player, class)?.is_ok())
    }

    /// Same as `world_network_change_unit`, returning the refusal reason when the rule refuses so the server
    /// can inform the player without mutating the world.
    pub fn world_network_change_unit_result(&self, player: u32, class: &str) -> Result<Result<(), &'static str>, Error> {
        self.owned(|w| {
            let Some(p) = w.input.players.pool.get(player as usize) else { return Err("no player") };
            let Some(target) = p.character.clone() else { return Err("no character") };
            let via = crate::battle::rules::post_change::Via { target: target.clone(), ordinal: p.ordinal, auto_respawn: p.auto_respawn };
            let Some(character) = crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, &target) else {
                return Err("no character");
            };
            w.change_unit_at_post(character, class, Some(via)).map(|_| ())
        })
    }

    fn world_network_hero_answer(&self, player: u32, accept: bool) -> Result<bool, Error> {
        self.owned(|w| {
            let Some(handle) = w
                .input
                .players
                .pool
                .get(player as usize)
                .and_then(|p| p.character.clone())
            else {
                return false;
            };
            let Some(character) =
                crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, &handle)
            else {
                return false;
            };
            let Some(place) = w
                .sim
                .store
                .spawning
                .characters
                .iter()
                .position(|&c| c == character)
            else {
                return false;
            };
            if accept { w.accept_hero_offer(place) } else { w.decline_hero_offer(place) }
        })
    }

    /// SnapshotHost links carry transport measurements and native lane counters.
    pub fn world_network_discarded(&self, player: u32) -> Result<f64, Error> {
        self.owned(|w| {
            w.input
                .players
                .pool
                .get(player as usize)
                .map_or(0., |p| p.actions.discarded)
        })
    }

    /// removePlayer releases the roster Character after the host removes its edges.
    pub fn world_network_leave(&self, peer: u32, player: u32) -> Result<(), Error> {
        self.owned(|w| {
            let character = w
                .input
                .players
                .pool
                .get(player as usize)
                .and_then(|p| p.character.clone());
            let recon_key = w
                .input
                .players
                .pool
                .get(player as usize)
                .and_then(|p| p.recon_key);
            retire_recon(w, character.as_ref(), recon_key);
            w.disconnect_space_pilot(player);
            crate::players::module::players_stop_in(w, player);
            crate::players::module::players_drop_in(w, player);
            if let Some(character) = character {
                release(w, character);
            }
            if let Some(n) = &w.network {
                crate::wire::store_source::network_peer(w, n.handles.store_source, peer, None);
            }
        })
    }
}

fn failure(message: String) -> AdmitError {
    AdmitError::Content {
        stage: Stage::Player,
        message,
    }
}
fn record<T>(
    w: &mut World,
    words: usize,
    value: &T,
    put: impl FnOnce(&T, &mut [f64], &mut Vec<f64>),
) {
    w.sim.calls.result(words, |r, h| put(value, r, h));
}
// RemoteDroids.retire leaves detached droids and strikes with their original
// context while ending control for the departing connection.
fn retire_recon(w: &mut World, character: Option<&F4Handle>, key: Option<u32>) {
    let Some((h, key)) = character.zip(key) else {
        return;
    };
    let Some(unit) = crate::battle::f4_connections::wire_view_in(&w.battle, &w.sim.store, h)
        .and_then(|v| v.unit)
    else {
        return;
    };
    let Some(unit_row) = w.sim.store.unit.get(unit) else {
        return;
    };
    let input = F3ReconBinding {
        action: F3ReconAction::Retire,
        key,
        owner: F3UnitKey::of(unit, unit_row),
        ..Default::default()
    };
    record(w, F3ReconBinding::WORDS, &input, F3ReconBinding::put);
    crate::recon::module::f3_recon_command_in(w);
}
fn release(w: &mut World, character: F4Handle) {
    let cmd = F4RosterCommand {
        op: RoOperation::Release,
        target: Some(character),
        ..Default::default()
    };
    record(w, F4RosterCommand::WORDS, &cmd, F4RosterCommand::put);
    crate::battle::f4_roster::f4_roster_command_in(w);
}
fn result<T>(words: &[f64], take: impl FnOnce(&[f64], &[f64]) -> T) -> T {
    let heap = words[BlockHeader::HEAP] as usize;
    take(&words[BlockHeader::WORDS..], &words[heap..])
}
impl Network {
    /// Admits a network player. A 2004 battle runs the released body, kept as it
    /// was; a 2005 battle runs its own, which also gives back what it reserved
    /// when it refuses.
    fn join(
        &mut self,
        w: &mut World,
        files: &dyn Files,
        peer: u32,
        id: &str,
        name: &str,
        spectator: bool,
        auto: bool,
        team_select: bool,
        mailbox: u32,
        at: f64,
    ) -> Result<session::LocalPlayer, AdmitError> {
        match self.options.family {
            bfe_family::GameFamily::Swbf1 => self.released_join(w, files, peer, id, name, spectator, auto, team_select, mailbox, at),
            bfe_family::GameFamily::Swbf2 => self.swbf2_join(w, files, peer, id, name, spectator, auto, team_select, mailbox, at),
        }
    }
    fn released_join(
        &mut self,
        w: &mut World,
        files: &dyn Files,
        peer: u32,
        id: &str,
        name: &str,
        spectator: bool,
        auto: bool,
        team_select: bool,
        mailbox: u32,
        at: f64,
    ) -> Result<session::LocalPlayer, AdmitError> {
        if !(1..=256).contains(&peer) || w.input.mailboxes.get(mailbox as usize).is_none() {
            return Err(failure("invalid network connection".into()));
        }
        // addPlayer uses roster.counts(), whose team lists include the
        // reserved Characters even when the public battle list is sparse.
        let command = F4RosterCommand {
            op: RoOperation::Counts,
            ..Default::default()
        };
        record(w, F4RosterCommand::WORDS, &command, F4RosterCommand::put);
        let words = crate::battle::f4_roster::f4_roster_command_in(w)
            .ok_or_else(|| failure("roster unavailable".into()))?;
        let counts = result(words, F4RosterResult::take).counts;
        let team = counts
            .iter()
            .min_by(|a, b| a.humans.total_cmp(&b.humans))
            .map_or(1., |c| c.team);
        let key = bfe_content::js::number_to_string(team);
        let roster = |team: &str| {
            bfe_content::mission::playable_classes(
                self.content
                    .battle
                    .world
                    .get("mission")
                    .and_then(|m| m.get("teams"))
                    .and_then(|t| t.get(team)),
            )
        };
        let class_name = roster(&key)
            .first()
            .cloned()
            .ok_or_else(|| failure("no playable class".into()))?;
        let classes = [roster("1"), roster("2")].concat();
        let mut cx = Cx::new(
            &self.content,
            &self.defs,
            files,
            &self.options,
            w.sim.strings.clone(),
        );
        cx.player = self.bindings.clone();
        cx.ids = std::mem::take(&mut self.ids);
        cx.definitions = std::mem::take(&mut self.definitions);
        cx.holders = std::mem::take(&mut self.holders);
        // The join spawns one body of its first class: a pooled one, or a
        // new unit id. Class stock staged below takes no id until it is
        // built, and a later class switch returns the old body to its pool.
        let first = w.sim.strings.intern_str(&class_name);
        let new_body = !crate::units::f3::pooled_in(w, first);
        let needed = (w.sim.store.units.next_id as u32).saturating_add(new_body as u32);
        if cx
            .ids
            .battle
            .as_ref()
            .and_then(|b| b.construction_limit)
            .unwrap_or(0)
            < needed
        {
            // The AI reserved its queries and identities for a fixed number
            // of bodies; past that a new body would overflow them.
            let room = w.ai.battle().map_or(u32::MAX, |b| b.state.unit_limit() as u32);
            if room < needed {
                self.ids = cx.ids;
                self.definitions = cx.definitions;
                self.holders = cx.holders;
                return Err(failure("server full".into()));
            }
            let limit = needed.saturating_add(rows::battle::stock::FACTORY_HEADROOM).min(room);
            w.reserve_spawn_bodies(limit);
            if let Some(facts) = &mut cx.ids.battle {
                facts.construction_limit = Some(limit);
            }
        }
        let prepared = (|| {
            for class in classes {
                session::prepare_class(&mut cx, &class)?;
                spawn::prepare(w, &mut cx, &class)?;
            }
            Ok::<_, AdmitError>(())
        })();
        self.ids = cx.ids;
        self.definitions = cx.definitions;
        self.holders = cx.holders;
        prepared?;
        let character = if spectator {
            None
        } else {
            let cmd = F4RosterCommand {
                op: RoOperation::Reserve,
                team,
                player_id: PlayerId::Str(w.sim.strings.intern_str(id)),
                name: w.sim.strings.intern_str(name),
                ..Default::default()
            };
            record(w, F4RosterCommand::WORDS, &cmd, F4RosterCommand::put);
            let words = crate::battle::f4_roster::f4_roster_command_in(w)
                .ok_or_else(|| failure("roster unavailable".into()))?;
            Some(
                result(words, F4RosterResult::take)
                    .handle
                    .ok_or_else(|| failure("team full".into()))?,
            )
        };
        // F3Recon.admitKey is stable by authenticated identity, not by a
        // transport slot that a different client can reuse after leave.
        let recon_key = if spectator {
            None
        } else {
            let index = self
                .recon_keys
                .iter()
                .position(|key| key == id)
                .unwrap_or_else(|| {
                    self.recon_keys.push(id.to_string());
                    self.recon_keys.len() - 1
                });
            Some(index as u32)
        };
        let mut unit_id = 1;
        let mut generation = 0.;
        if let Some(h) = &character {
            let r = crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, h)
                .ok_or_else(|| failure("invalid Character".into()))?;
            let binding = F3PlayerBinding {
                character: r,
                local: false,
                combat_random: self.bindings.combat_random,
                weapon_random: self.bindings.weapon_random,
                recon_key,
                recon_seed: rows::recon::seed(self.options.seed, id),
                body: None,
            };
            w.bind_spawn_player(&binding);
            for op in [F4ConnectionOp::Admit, F4ConnectionOp::Spawn] {
                let cmd = F4ConnectionCommand {
                    op,
                    target: h.clone(),
                    class_name: Some(w.sim.strings.intern_str(&class_name)),
                    ordinal: peer as f64,
                    ..Default::default()
                };
                record(
                    w,
                    F4ConnectionCommand::WORDS,
                    &cmd,
                    F4ConnectionCommand::put,
                );
                let words = crate::battle::f4_connections::f4_connection_command_in(w)
                    .ok_or_else(|| failure("connection unavailable".into()))?;
                let view = result(words, F4ConnectionView::take);
                if !view.accepted {
                    release(w, h.clone());
                    return Err(failure("no eligible spawn".into()));
                }
                if let Some(r) = view.unit {
                    unit_id = r.slot;
                    generation = w.sim.store.unit.get(r).map_or(0., |u| u.generation);
                }
            }
            if !auto {
                let cmd = F4ConnectionCommand {
                    op: F4ConnectionOp::Unspawn,
                    target: h.clone(),
                    ..Default::default()
                };
                record(
                    w,
                    F4ConnectionCommand::WORDS,
                    &cmd,
                    F4ConnectionCommand::put,
                );
                crate::battle::f4_connections::f4_connection_command_in(w);
            }
        }
        let setup = PlayerSetup {
            mailbox,
            character: character.clone(),
            spectator,
            reliable_fire: true,
            separate_actions: true,
            team_select,
            recon_key,
            ordinal: peer as f64,
            team,
            at,
            ..Default::default()
        };
        record(w, PlayerSetup::WORDS, &setup, PlayerSetup::put);
        let player = crate::players::module::players_create_in(w);
        if player == 0 {
            if let Some(h) = character {
                release(w, h);
            }
            return Err(failure("no player capacity".into()));
        }
        crate::players::module::players_outcomes_enable_in(w, player);
        crate::wire::store_source::network_peer(
            w,
            self.handles.store_source,
            peer,
            Some(WireStorePeer {
                id: peer,
                character: character.clone(),
                mailbox,
            }),
        );
        Ok(session::LocalPlayer {
            mailbox,
            player,
            character,
            unit_id,
            generation,
            team,
            class_name,
            team_select,
            tick: 0.,
        })
    }
    fn swbf2_join(
        &mut self,
        w: &mut World,
        files: &dyn Files,
        peer: u32,
        id: &str,
        name: &str,
        spectator: bool,
        auto: bool,
        team_select: bool,
        mailbox: u32,
        at: f64,
    ) -> Result<session::LocalPlayer, AdmitError> {
        if !(1..=256).contains(&peer) || w.input.mailboxes.get(mailbox as usize).is_none() {
            return Err(failure("invalid network connection".into()));
        }
        // addPlayer uses roster.counts(), whose team lists include the
        // reserved Characters even when the public battle list is sparse.
        let command = F4RosterCommand {
            op: RoOperation::Counts,
            ..Default::default()
        };
        record(w, F4RosterCommand::WORDS, &command, F4RosterCommand::put);
        let words = crate::battle::f4_roster::f4_roster_command_in(w)
            .ok_or_else(|| failure("roster unavailable".into()))?;
        let counts = result(words, F4RosterResult::take).counts;
        let team = counts
            .iter()
            .min_by(|a, b| a.humans.total_cmp(&b.humans))
            .map_or(1., |c| c.team);
        let key = bfe_content::js::number_to_string(team);
        let roster = |team: &str| {
            bfe_content::mission::playable_classes(
                self.content
                    .battle
                    .world
                    .get("mission")
                    .and_then(|m| m.get("teams"))
                    .and_then(|t| t.get(team)),
            )
        };
        let class_name = roster(&key)
            .first()
            .cloned()
            .ok_or_else(|| failure("no playable class".into()))?;
        let classes = [roster("1"), roster("2")].concat();
        let mut cx = Cx::new(
            &self.content,
            &self.defs,
            files,
            &self.options,
            w.sim.strings.clone(),
        );
        cx.player = self.bindings.clone();
        cx.ids = std::mem::take(&mut self.ids);
        cx.definitions = std::mem::take(&mut self.definitions);
        cx.holders = std::mem::take(&mut self.holders);
        // The join spawns one body of its first class: a pooled one, or a
        // new unit id. Class stock staged below takes no id until it is
        // built, and a later class switch returns the old body to its pool.
        let first = w.sim.strings.intern_str(&class_name);
        let new_body = !crate::units::f3::pooled_in(w, first);
        let needed = (w.sim.store.units.next_id as u32).saturating_add(new_body as u32);
        if cx
            .ids
            .battle
            .as_ref()
            .and_then(|b| b.construction_limit)
            .unwrap_or(0)
            < needed
        {
            // The AI reserved its queries and identities for a fixed number
            // of bodies, and a 2005 battle's network keeps its own; past that
            // a new body would overflow them.
            let room = rows::battle::stock::id_limit(w, self.options.family);
            if room < needed {
                self.ids = cx.ids;
                self.definitions = cx.definitions;
                self.holders = cx.holders;
                return Err(failure("server full".into()));
            }
            let limit = needed.saturating_add(rows::battle::stock::FACTORY_HEADROOM).min(room);
            w.reserve_spawn_bodies(limit);
            if let Some(facts) = &mut cx.ids.battle {
                facts.construction_limit = Some(limit);
            }
        }
        let prepared = (|| {
            for class in classes {
                session::prepare_class(&mut cx, &class)?;
                spawn::prepare(w, &mut cx, &class)?;
            }
            Ok::<_, AdmitError>(())
        })();
        self.ids = cx.ids;
        self.definitions = cx.definitions;
        self.holders = cx.holders;
        prepared?;
        let character = if spectator {
            None
        } else {
            let cmd = F4RosterCommand {
                op: RoOperation::Reserve,
                team,
                player_id: PlayerId::Str(w.sim.strings.intern_str(id)),
                name: w.sim.strings.intern_str(name),
                ..Default::default()
            };
            record(w, F4RosterCommand::WORDS, &cmd, F4RosterCommand::put);
            let words = crate::battle::f4_roster::f4_roster_command_in(w)
                .ok_or_else(|| failure("roster unavailable".into()))?;
            Some(
                result(words, F4RosterResult::take)
                    .handle
                    .ok_or_else(|| failure("team full".into()))?,
            )
        };
        // F3Recon.admitKey is stable by authenticated identity, not by a
        // transport slot that a different client can reuse after leave.
        let recon_key = if spectator {
            None
        } else {
            let index = self
                .recon_keys
                .iter()
                .position(|key| key == id)
                .unwrap_or_else(|| {
                    self.recon_keys.push(id.to_string());
                    self.recon_keys.len() - 1
                });
            Some(index as u32)
        };
        let mut unit_id = 1;
        let mut generation = 0.;
        if let Some(h) = &character {
            let Some(r) = crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, h) else {
                release(w, h.clone());
                return Err(failure("invalid Character".into()));
            };
            let binding = F3PlayerBinding {
                character: r,
                local: false,
                combat_random: self.bindings.combat_random,
                weapon_random: self.bindings.weapon_random,
                recon_key,
                recon_seed: rows::recon::seed(self.options.seed, id),
                body: None,
            };
            w.bind_spawn_player(&binding);
            for op in [F4ConnectionOp::Admit, F4ConnectionOp::Spawn] {
                let cmd = F4ConnectionCommand {
                    op,
                    target: h.clone(),
                    class_name: Some(w.sim.strings.intern_str(&class_name)),
                    ordinal: peer as f64,
                    ..Default::default()
                };
                record(
                    w,
                    F4ConnectionCommand::WORDS,
                    &cmd,
                    F4ConnectionCommand::put,
                );
                let Some(words) = crate::battle::f4_connections::f4_connection_command_in(w) else {
                    release(w, h.clone());
                    return Err(failure("connection unavailable".into()));
                };
                let view = result(words, F4ConnectionView::take);
                if !view.accepted {
                    release(w, h.clone());
                    return Err(failure("no eligible spawn".into()));
                }
                if let Some(r) = view.unit {
                    unit_id = r.slot;
                    generation = w.sim.store.unit.get(r).map_or(0., |u| u.generation);
                }
            }
            // A mission deploys its players itself, once they are its.
            if !auto || w.has_mission() {
                let cmd = F4ConnectionCommand {
                    op: F4ConnectionOp::Unspawn,
                    target: h.clone(),
                    ..Default::default()
                };
                record(
                    w,
                    F4ConnectionCommand::WORDS,
                    &cmd,
                    F4ConnectionCommand::put,
                );
                crate::battle::f4_connections::f4_connection_command_in(w);
            }
        }
        let setup = PlayerSetup {
            mailbox,
            character: character.clone(),
            spectator,
            reliable_fire: true,
            separate_actions: true,
            team_select,
            recon_key,
            ordinal: peer as f64,
            team,
            at,
            ..Default::default()
        };
        record(w, PlayerSetup::WORDS, &setup, PlayerSetup::put);
        let player = crate::players::module::players_create_in(w);
        if player == 0 {
            if let Some(h) = character {
                release(w, h);
            }
            return Err(failure("no player capacity".into()));
        }
        crate::players::module::players_outcomes_enable_in(w, player);
        if let Some(h) = character.as_ref().filter(|_| w.has_mission()) {
            if let Err(e) = crate::battle::f4_connections::mission::bind(w, player) {
                retire_recon(w, character.as_ref(), recon_key);
                crate::players::module::players_drop_in(w, player);
                release(w, h.clone());
                return Err(failure(e.into()));
            }
            if auto {
                let cmd = F4ConnectionCommand {
                    op: F4ConnectionOp::Spawn,
                    target: h.clone(),
                    ordinal: peer as f64,
                    ..Default::default()
                };
                record(w, F4ConnectionCommand::WORDS, &cmd, F4ConnectionCommand::put);
                crate::battle::f4_connections::f4_connection_command_in(w);
            }
        }
        if !spectator && w.space.is_some() {
            w.connect_space_pilot(player, mailbox);
        }
        crate::wire::store_source::network_peer(
            w,
            self.handles.store_source,
            peer,
            Some(WireStorePeer {
                id: peer,
                character: character.clone(),
                mailbox,
            }),
        );
        Ok(session::LocalPlayer {
            mailbox,
            player,
            character,
            unit_id,
            generation,
            team,
            class_name,
            team_select,
            tick: 0.,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::files::DirFiles;

    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn retained_family_requires_fresh_world_at_both_admission_entries() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        let files = DirFiles::new(root, bfe_family::GameFamily::Swbf1);
        let options = Options {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(), side: "rep".into(), enhanced: false, seed: 1,
            heroes: false, unit: None, name: None, bots: Default::default(),
            ..Default::default()
        };
        for admit in [Context::world_admit, Context::world_network_admit] {
            let context = Context::new();
            context.owned(|w| {
                w.movement.select_family(bfe_family::GameFamily::Swbf2).unwrap();
                w.movement.new_mover(0, |_| {});
            }).unwrap();
            let error = admit(&context, &files, &options).err().expect("retained mover");
            assert!(error.to_string().contains("requires a fresh world"), "{error}");
        }
    }

    // A hosted battle is admitted with the host's spawn protection (the network admission builds
    // its world without the local sequence's own steps); without it, with none.
    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn network_admission_carries_the_hosts_spawn_protection() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        for seconds in [0u8, 5] {
            let files = DirFiles::new(root.clone(), bfe_family::GameFamily::Swbf1);
            let context = Context::new();
            let options = Options {
                family: bfe_family::GameFamily::Swbf1,
                map: "nab2".into(),
                side: "rep".into(),
                bots: crate::world::admit::Bots { spawn_protection: seconds, ..Default::default() },
                ..Default::default()
            };
            context.world_network_admit(&files, &options).unwrap();
            assert_eq!(context.owned(|w| crate::units::f3::spawn_protection_seconds_in(&w.units)).unwrap(), seconds);
        }
    }

    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn conquest_reinforcements_scale_starting_counts_in_local_and_hosted_2004_battles() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        for (map, side) in [("end1", "all"), ("nab2", "rep"), ("bes1", "all"), ("hot1", "all")] {
            let mut baseline = None;
            for pct in [100u32, 50, 200] {
                let norm = crate::world::admit::normalize_reinforcement_percent(Some(pct));
                for hosted in [false, true] {
                    let files = DirFiles::new(root.clone(), bfe_family::GameFamily::Swbf1);
                    let context = Context::new();
                    let options = Options {
                        family: bfe_family::GameFamily::Swbf1,
                        map: map.into(),
                        side: side.into(),
                        enhanced: true,
                        seed: 1,
                        bots: crate::world::admit::Bots {
                            tier: 3,
                            reinforcement_percent: norm,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    if hosted {
                        context.world_network_admit(&files, &options).unwrap();
                    } else {
                        context.world_admit(&files, &options).unwrap();
                    }
                    let (t1, t2, s1, s2, sp1, sp2, local, b1_rules, b2_rules) = context
                        .owned(|w| {
                            let b = &w.sim.store.battle;
                            (
                                b.reinforcements.at(1.0).unwrap_or(-1.0),
                                b.reinforcements.at(2.0).unwrap_or(-1.0),
                                b.start.at(1.0).unwrap_or(-1.0),
                                b.start.at(2.0).unwrap_or(-1.0),
                                w.sim.store.spawning.teams.get(1).map(|t| t.tickets),
                                w.sim.store.spawning.teams.get(2).map(|t| t.tickets),
                                b.reinforcements.at(3.0),
                                b.bleed_rules.get(1.0).cloned().unwrap_or_default(),
                                b.bleed_rules.get(2.0).cloned().unwrap_or_default(),
                            )
                        })
                        .unwrap();
                    assert_eq!((t1, t2), (s1, s2), "{map} pct={pct} hosted={hosted}");
                    if pct == 100 && !hosted {
                        baseline = Some((t1, t2));
                    }
                    let (b1, b2) = baseline.unwrap();
                    let e1 = crate::world::admit::rows::battle::scale_reinforcements(b1, norm);
                    let e2 = crate::world::admit::rows::battle::scale_reinforcements(b2, norm);
                    assert_eq!((t1, t2), (e1, e2), "{map} pct={pct} hosted={hosted}");
                    if norm.is_some() {
                        assert_eq!((sp1, sp2), (Some(e1), Some(e2)), "spawning tickets {map} pct={pct} hosted={hosted}");
                    }
                    if let Some(local_count) = local {
                        assert_eq!(local_count, 2147483647.0, "locals unchanged on {map} pct={pct}");
                    }
                    eprintln!(
                        "reinf_measure map={map} side={side} hosted={hosted} pct={pct} team1={t1} team2={t2} local={local:?} bleed1={b1_rules:?} bleed2={b2_rules:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn network_admission_binds_names_and_distinct_source_characters() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        let files = DirFiles::new(root, bfe_family::GameFamily::Swbf1);
        let context = Context::new();
        let options = Options {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(),
            side: "rep".into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            name: None, bots: Default::default(),
            ..Default::default()
        };
        context.world_network_admit(&files, &options).unwrap();
        // What a 2005 map adds to its world a 2004 battle never has.
        context.owned(|w| assert!(w.space.is_none() && w.units.map_world_bounds.is_none())).unwrap();
        for (peer, name) in [(1, "First"), (2, "Second")] {
            let mailbox = context
                .owned(|w| {
                    let codes = session::input_codes()
                        .iter()
                        .map(|code| w.sim.strings.intern_str(code))
                        .collect();
                    let setup = InputMailboxSetup {
                        epoch: 1.,
                        capacity: 256.,
                        codes,
                    };
                    record(w, InputMailboxSetup::WORDS, &setup, InputMailboxSetup::put);
                    crate::input::module::input_mailbox_create_in(w)
                })
                .unwrap();
            let player = context
                .world_network_join(&files, peer, name, name, false, true, false, mailbox, 1000.)
                .unwrap();
            context
                .owned(|w| {
                    let h = player.character.as_ref().unwrap();
                    let r =
                        crate::battle::f4_core::resolve_character_ref(&w.battle, &w.sim.store, h)
                            .unwrap();
                    let c = w.sim.store.character.get(r).unwrap();
                    assert_eq!(
                        String::from_utf16_lossy(w.sim.strings.units(c.name.unwrap())),
                        name
                    );
                    assert_eq!(c.team, peer as f64);
                    assert!(c.human);
                    let body = w.sim.store.unit.get(c.unit.unwrap()).unwrap();
                    assert_eq!(body.team, c.team);
                    assert!(body.human);
                    assert_eq!(body.network_human, Some(true));
                })
                .unwrap();
        }
        context.dispose().unwrap();
    }
    /// Every connection that changes class takes a body of the new class, so
    /// a full server whose players all switch together grows the unit
    /// registry past what the AI reserved for the opening roster.
    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn class_switches_after_many_joins_stay_within_ai_query_capacity() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        let files = DirFiles::new(root, bfe_family::GameFamily::Swbf1);
        let context = Context::new();
        let options = Options {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(),
            side: "rep".into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            name: None, bots: Default::default(),
            ..Default::default()
        };
        context.world_network_admit(&files, &options).unwrap();
        let mut players = Vec::new();
        for peer in 1..=64u32 {
            let mailbox = context
                .owned(|w| {
                    let codes = session::input_codes()
                        .iter()
                        .map(|code| w.sim.strings.intern_str(code))
                        .collect();
                    let setup = InputMailboxSetup { epoch: 1., capacity: 256., codes };
                    record(w, InputMailboxSetup::WORDS, &setup, InputMailboxSetup::put);
                    crate::input::module::input_mailbox_create_in(w)
                })
                .unwrap();
            let name = format!("P{peer}");
            match context.world_network_join(&files, peer, &name, &name, false, true, false, mailbox, 1000.) {
                Ok(p) => players.push(p),
                Err(_) => break,
            }
        }
        assert!(players.len() >= 16, "joined {}", players.len());
        let classes = [
            ["rep_inf_clone_trooper", "cis_inf_battledroid"],
            ["rep_inf_arc_trooper", "cis_inf_assault"],
            ["rep_inf_clone_pilot", "cis_inf_pilotdroid"],
            ["rep_inf_clone_sharpshooter", "cis_inf_battledroid_sniper"],
            ["rep_inf_jet_trooper", "cis_inf_droideka"],
        ];
        for _ in 0..3 {
            for round in classes {
                context
                    .owned(|w| {
                        for p in &players {
                            let h = p.character.clone().unwrap();
                            for op in [F4ConnectionOp::Unspawn, F4ConnectionOp::Spawn] {
                                for class in round {
                                    let cmd = F4ConnectionCommand {
                                        op,
                                        target: h.clone(),
                                        class_name: Some(w.sim.strings.intern_str(class)),
                                        ordinal: 1.,
                                        ..Default::default()
                                    };
                                    record(w, F4ConnectionCommand::WORDS, &cmd, F4ConnectionCommand::put);
                                    let words = crate::battle::f4_connections::f4_connection_command_in(w).unwrap();
                                    if result(words, F4ConnectionView::take).accepted || op == F4ConnectionOp::Unspawn {
                                        break;
                                    }
                                }
                            }
                        }
                        let battle = w.ai.take_battle().unwrap();
                        let capacity = battle.state.queries.objects().capacity();
                        let members = w.sim.store.units.list.len();
                        drop(battle.state.queries.living_live(w, &battle.state.entities));
                        w.ai.return_battle(battle);
                        assert!(members <= capacity, "{members} registry members, AI queries reserve {capacity}");
                    })
                    .unwrap();
            }
        }
        // A late join is admitted only within the AI's reservation.
        let mailbox = context
            .owned(|w| {
                let codes = session::input_codes().iter().map(|code| w.sim.strings.intern_str(code)).collect();
                let setup = InputMailboxSetup { epoch: 1., capacity: 256., codes };
                record(w, InputMailboxSetup::WORDS, &setup, InputMailboxSetup::put);
                crate::input::module::input_mailbox_create_in(w)
            })
            .unwrap();
        let _ = context.world_network_join(&files, 200, "Late", "Late", false, true, false, mailbox, 1000.);
        context
            .owned(|w| {
                let battle = w.ai.battle().unwrap();
                assert!(w.sim.store.units.list.len() <= battle.state.queries.objects().capacity());
            })
            .unwrap();
        context.dispose().unwrap();
    }

    fn mailbox(context: &Context) -> u32 {
        context
            .owned(|w| {
                let codes = session::input_codes().iter().map(|code| w.sim.strings.intern_str(code)).collect();
                let setup = InputMailboxSetup { epoch: 1., capacity: 256., codes };
                record(w, InputMailboxSetup::WORDS, &setup, InputMailboxSetup::put);
                crate::input::module::input_mailbox_create_in(w)
            })
            .unwrap()
    }

    /// Unspawns a connection and spawns it as the `pick`th class of its team.
    fn switch_class(w: &mut World, p: &session::LocalPlayer, pick: usize) -> bool {
        const CLASSES: [[&str; 2]; 5] = [
            ["rep_inf_clone_trooper", "cis_inf_battledroid"],
            ["rep_inf_arc_trooper", "cis_inf_assault"],
            ["rep_inf_clone_pilot", "cis_inf_pilotdroid"],
            ["rep_inf_clone_sharpshooter", "cis_inf_assassindroid"],
            ["rep_inf_jet_trooper", "cis_inf_droideka"],
        ];
        let h = p.character.clone().unwrap();
        let mut accepted = false;
        for (op, class) in [(F4ConnectionOp::Unspawn, None), (F4ConnectionOp::Spawn, Some(pick % 5))] {
            for side in 0..2 {
                let cmd = F4ConnectionCommand {
                    op,
                    target: h.clone(),
                    class_name: class.map(|c| w.sim.strings.intern_str(CLASSES[c][side])),
                    ordinal: 1.,
                    ..Default::default()
                };
                record(w, F4ConnectionCommand::WORDS, &cmd, F4ConnectionCommand::put);
                let words = crate::battle::f4_connections::f4_connection_command_in(w).unwrap();
                accepted = result(words, F4ConnectionView::take).accepted;
                if accepted || op == F4ConnectionOp::Unspawn {
                    break;
                }
            }
        }
        accepted
    }

    /// A class switch returns the old body to its class pool and a leaving
    /// player's body goes back too, so a full server whose players switch
    /// class all battle long and come and go keeps admitting players.
    fn switching_and_rejoining_keeps_the_server_open(fielded: bool) {
        let Ok(root) = std::env::var("BFE_CONTENT_DIR") else {
            return;
        };
        let files = DirFiles::new(root, bfe_family::GameFamily::Swbf1);
        let context = Context::new();
        let options = Options {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(),
            side: "rep".into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            name: None,
            bots: crate::world::admit::Bots { fielded, ..Default::default() },
            ..Default::default()
        };
        context.world_network_admit(&files, &options).unwrap();
        let join = |peer: u32| {
            let name = format!("P{peer}");
            context
                .world_network_join(&files, peer, &name, &name, false, true, false, mailbox(&context), 1000.)
                .unwrap_or_else(|e| panic!("join of peer {peer}: {e}"))
        };
        let mut players: Vec<_> = (1..=32).map(|peer| (peer, join(peer))).collect();
        let mut next_peer = 33;
        let mut settled = None;
        for round in 0..20usize {
            context
                .owned(|w| {
                    for (i, (_, p)) in players.iter().enumerate() {
                        assert!(switch_class(w, p, round + i), "round {round}: player {i} refused a class");
                    }
                })
                .unwrap();
            // Four players leave and four new ones take their places.
            if round % 4 == 3 {
                for slot in 0..4 {
                    let (peer, p) = players.remove(slot * 7);
                    context.world_network_leave(peer, p.player).unwrap();
                    players.insert(slot * 7, (next_peer, join(next_peer)));
                    next_peer += 1;
                }
            }
            let ids = context.owned(|w| w.sim.store.units.next_id).unwrap();
            // Every class has been taken by every player once after five
            // rounds; from there the pools hold enough bodies.
            if round == 5 {
                settled = Some(ids);
            }
            if let Some(settled) = settled {
                assert!(ids <= settled + 8., "round {round}: {ids} unit ids, {settled} after every class was used");
            }
        }
        // With every unit id taken, a join still spawns a pooled body.
        let (peer, p) = players.remove(0);
        context.world_network_leave(peer, p.player).unwrap();
        context
            .owned(|w| {
                let limit = w.network.as_ref().unwrap().ids.battle.as_ref().unwrap().construction_limit.unwrap();
                w.sim.store.units.next_id = limit as f64;
            })
            .unwrap();
        join(next_peer);
        context.dispose().unwrap();
    }

    #[test]
    fn class_switches_and_rejoins_with_bots_keep_the_server_open() {
        switching_and_rejoining_keeps_the_server_open(true);
    }

    #[test]
    fn class_switches_and_rejoins_without_bots_keep_the_server_open() {
        switching_and_rejoining_keeps_the_server_open(false);
    }

    /// The Instant Action player keeps one body through every class change.
    #[test]
    #[ignore = "requires prepared 2004 content in BFE_CONTENT_DIR"]
    fn local_player_changes_class_two_hundred_times_in_one_body() {
        let root = std::env::var("BFE_CONTENT_DIR").expect("set BFE_CONTENT_DIR to run this test");
        let files = DirFiles::new(root, bfe_family::GameFamily::Swbf1);
        let context = Context::new();
        let options = Options {
            family: bfe_family::GameFamily::Swbf1,
            map: "nab2".into(),
            side: "rep".into(),
            enhanced: false,
            seed: 1,
            heroes: false,
            unit: None,
            name: None,
            bots: Default::default(),
            ..Default::default()
        };
        context.world_admit(&files, &options).unwrap();
        context
            .owned(|w| {
                let store = &w.sim.store;
                let character = store
                    .battle
                    .characters
                    .iter()
                    .copied()
                    .find(|r| store.character.get(*r).unwrap().human)
                    .unwrap();
                let body = store
                    .units
                    .list
                    .iter()
                    .find_map(|m| match m {
                        Member::Unit(r) if store.unit.get(*r).is_some_and(|u| u.human) => Some(*r),
                        _ => None,
                    })
                    .expect("the local player's body");
                let ids = store.units.next_id;
                let members = store.units.list.len();
                let classes = [
                    "rep_inf_arc_trooper",
                    "rep_inf_clone_pilot",
                    "rep_inf_clone_sharpshooter",
                    "rep_inf_jet_trooper",
                    "rep_inf_clone_trooper",
                ];
                for n in 0..200 {
                    let class_name = w.sim.strings.intern_str(classes[n % 5]);
                    let spawned = w.spawn_player_body(&F3PlayerSpawn {
                        character,
                        previous: Some(body),
                        class_name,
                        position: [0., 0., 0.],
                        yaw: 0.,
                        local: true,
                    });
                    assert_eq!(spawned, Some(body), "class change {n}");
                    assert_eq!(w.sim.store.unit.get(body).unwrap().class_name, class_name);
                }
                assert_eq!(w.sim.store.units.next_id, ids);
                assert_eq!(w.sim.store.units.list.len(), members);
            })
            .unwrap();
        context.dispose().unwrap();
    }
}
