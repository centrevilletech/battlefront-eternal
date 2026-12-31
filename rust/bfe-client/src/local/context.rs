//! The production local engine owns one thread-affine Context. All gameplay
//! remains in that owner; the client supplies generated input and clock facts
//! and borrows its canonical publication for the shared presentation session.
use super::{
    arguments::{self, Arguments},
    commands::{Commands, Names},
    publication::Publication,
    runtime::{Engine, HostCounters, Input},
    setup::{Admitted, Handles},
};
use bfe_sim::{
    abi::{
        context::{Context, ErrorKind},
        context_step::Publication as OwnedPublication,
    },
    gen::{
        self, HsCommand, HsCommandKind, IaHuman, PlayerActions, PlayerAdmission, PlayerFire,
        WeCall, WorldTickInput, WorldTickOutput, WorldTickSetup,
    },
    host::Capture,
    wire::publisher::Publisher,
};

// Keep disposal independent of later scene/window admission. A failing loader
// can drop this guard before Runtime exists; aliases still observe disposal.
struct OwnedContext {
    value: Context,
    closed: bool,
}
impl OwnedContext {
    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.value.dispose();
        }
    }
}
impl Drop for OwnedContext {
    fn drop(&mut self) {
        self.close();
    }
}

const SNAPSHOT_ACK: f64 = 4.;
const OUTCOME_ACK: f64 = 7.;

/// Production local simulation engine backed by a thread-affine [`Context`].
///
/// Initialization binds the authority host's presentation [`Capture`] (`world_host_start`)
/// and registers the local player's entity-edges runtime (`world_host_client`).
/// Each 60 Hz step executes [`Context::world_tick`] so edge advancement, pre-step input
/// banks (including AI hearing), `world_step`, notice draining, and shot/view mirrors
/// all run natively in lockstep.
pub struct Native {
    context: OwnedContext,
    pub(super) infantry: bool,
    pub(super) space_counts: super::space::Counts,
    /// See [`super::thread::AdmittedWorldInfo::craft_rigs`].
    pub(super) craft_rigs: Option<String>,
    space_audio: super::space::AudioClasses,
    space_names: Option<std::sync::Arc<super::space::instruments::Names>>,
    prepare_space_crew: bool,
    space_trace: Option<super::space::Trace>,
    pub(super) space_door_count: usize,
    /// Recordings and headless launches may confirm their admitted class automatically.
    automatic_deployment: bool,
    mission_view: Option<super::mission_view::History>,
    mission_score: Option<bfe_sim::battle::script::MissionScore>,
    handles: Handles,
    commands: Commands,
    args: Arguments,
    published: OwnedPublication,
    ack: WeCall,
    actions: PlayerActions,
    accepted: usize,
    refused: u64,
    host_op: u32,
    edges_op: u32,
    journal_seen: usize,
    last_input_sequence: f64,
    counters: HostCounters,
    host_content: bfe_sim::host::Content,
    explosions: Vec<u32>,
    /// BFE_AI_TRACE: a census of the bots every ten seconds on stderr.
    census: Option<bfe_sim::host::census::Census>,
    /// BFE_BOT_MOTION: how the bots move (jitter, paths, sliding feet), a line a minute on stderr.
    motion: Option<Box<bfe_sim::host::bot_motion::BotMotion>>,
    graphics_trace: bool,
    check_mission_start: bool,
}

impl Native {
    /// The battle's world, for tests and tools that read it beside the runtime that steps it.
    pub fn world_context(&self) -> Context { self.context.value.clone() }

    pub fn use_mission_spawn_screen(&mut self) {
        self.automatic_deployment = false;
    }

    pub fn new(context: Context, admission: &Admitted) -> Result<Self, String> {
        Self::with_definitions(context, admission, None)
    }

    pub(super) fn with_definitions(context: Context, admission: &Admitted, definitions: Option<&bfe_content::defs::Defs>) -> Result<Self, String> {
        let context = OwnedContext {
            value: context,
            closed: false,
        };
        let commands = Commands::new(Names::new(&context.value, bfe_client::input_family::WireInputs::new(admission.family))?);
        let host_op = arguments::required("wireHostOp")?;
        let edges_op = arguments::required("wireEdgesRun")?;
        // Mirror the shared publisher's admitted arenas, using its reservation
        // policy instead of a second client-side byte/record capacity. The
        // temporary owner is cold and drops before the first publication.
        let policy = Publisher::default();
        let published = OwnedPublication {
            block: bfe_sim::store::block::Block {
                words: Vec::with_capacity(policy.block.words.capacity()),
                heap: Vec::new(),
            },
            bytes: Vec::with_capacity(policy.bytes.capacity()),
        };
        let (space_counts, space_audio, space_names) = if admission.family == bfe_family::GameFamily::Swbf2 {
            context.value.owned(|w| w.space().map(|space| (super::space::Counts::of(space),
                super::space::AudioClasses::from_space(space),
                Some(std::sync::Arc::new(super::space::instruments::Names::new(space, definitions))))))
                .map_err(|e| e.to_string())?.unwrap_or_default()
        } else { Default::default() };
        let craft_rigs = context.value.owned(|w| w.craft_rigs_digest()).map_err(|e| e.to_string())?;
        let space_trace = if space_counts.fighters > 0 { super::space::Trace::open(&context.value, admission.handles.player)? } else { None };
        let space_door_count = context.value.space_door_count().map_err(|e| e.to_string())?;
        let mission_score = if admission.family == bfe_family::GameFamily::Swbf2 {
            context.value.owned(|world| world.mission_view().map(|view| view.score())).map_err(|e| e.to_string())?
        } else { None };
        let mission_deployment = mission_score.is_some() && {
            let query = bfe_content::mission::Query::parse(&admission.query);
            query.get("spawnscreen") == "1"
        };
        if mission_deployment {
            context.value.owned(|w| w.bind_mission_deployment(admission.handles.player))
                .map_err(|e| e.to_string())??;
        }
        let mission_view = if mission_score.is_some() {
            context.value.owned(|w| super::mission_view::History::admit(w)).map_err(|e| e.to_string())?
        } else { None };
        Ok(Self {
            space_door_count,
            prepare_space_crew: space_counts.fighters > 0,
            space_counts,
            craft_rigs,
            space_audio,
            space_names,
            space_trace,
            context,
            mission_view,
            mission_score,
            handles: admission.handles,
            commands,
            infantry: admission.family == bfe_family::GameFamily::Swbf2,
            automatic_deployment: mission_deployment,
            args: Arguments::new(),
            published,
            ack: WeCall {
                op: OUTCOME_ACK,
                capacity: bfe_sim::wire::edges::Host::default().capacity,
                ids: Vec::with_capacity(32),
                ..Default::default()
            },
            host_op,
            edges_op,
            actions: PlayerActions {
                payload_valid: true,
                human_valid: true,
                ..Default::default()
            },
            accepted: arguments::mailbox_accepted()?,
            refused: 0,
            journal_seen: 0,
            last_input_sequence: 0.,
            counters: HostCounters::default(),
            host_content: admission.host_content.clone(),
            explosions: admission.explosions.clone(),
            census: std::env::var_os("BFE_AI_TRACE").map(|_| Default::default()),
            motion: std::env::var_os("BFE_BOT_MOTION").map(|_| Box::default()),
            graphics_trace: std::env::var_os("BFE_GRAPHICS_TRACE").is_some(),
            check_mission_start: false,
        })
    }

    /// The engine of a mission-script battle: until the script has started, each step also asks
    /// the authority for a setup failure.
    pub(super) fn scripted(context: Context, admission: &Admitted, definitions: Option<&bfe_content::defs::Defs>) -> Result<Self, String> {
        let mut engine = Self::with_definitions(context, admission, definitions)?;
        engine.check_mission_start = true;
        Ok(engine)
    }

    pub fn handles(&self) -> Handles {
        self.handles
    }

    /// Reads newly emitted records from `Context::world_host_journal` since `self.journal_seen`
    /// without allocating on the heap, accumulating AI hearing counts and per-kind counts.
    /// The ring holds `CAPACITY` (4096) entries indexed by `seq % CAPACITY`; advancing
    /// `journal_seen` after each tick guarantees every record emitted by `Drain` is counted
    /// once even over multi-minute battles where `seq` far exceeds the ring size.
    fn sample_host_journal(&mut self) {
        let seen = self.journal_seen;
        let mut next_seen = seen;
        let mut counters = self.counters;
        match self.context.value.world_host_journal(|journal| {
            let head = journal.seq;
            for record in journal.since(seen) {
                let kind = record.event.kind();
                // The typed journal uses these same kinds for AI hearing.
                if kind == "shot" {
                    counters.hearing_shot += 1;
                }
                if kind == "damage" {
                    counters.hearing_damage += 1;
                }
                match kind {
                    "spawn" => counters.kind_spawn += 1,
                    "vo" => counters.kind_vo += 1,
                    "shot" => counters.kind_shot += 1,
                    "damage" => counters.kind_damage += 1,
                    "board" => counters.kind_board += 1,
                    "unboard" => counters.kind_unboard += 1,
                    _ => counters.kind_other += 1,
                }
            }
            next_seen = head;
            counters.journal_seq = head as u64;
        }) {
            Ok(()) => {
                self.journal_seen = next_seen;
                self.counters = counters;
            }
            Err(error) => {
                if error.kind() == ErrorKind::Poisoned {
                    self.counters.context_poisoned = true;
                }
            }
        }
    }
}

impl Engine for Native {
    fn replay_image(&mut self, tick: u32, writer: &mut bfe_storage::replay::Recorder) -> Result<(), String> {
        let recorded = self.context.value.owned(|world| {
            world.record_shared_snapshot(self.handles.publication, tick, None, |parts| {
                super::tape::write_image(writer, tick, parts)
            })
        }).map_err(|e| e.to_string())?.map_err(str::to_string)?;
        if let Some(result) = recorded { result?; }
        Ok(())
    }
    fn mission_view(&mut self, tick: u32, dest: &mut Option<Box<super::mission_view::Observation>>) {
        if let Some(history) = self.mission_view.as_mut() {
            let _ = self.context.value.owned(|world| { history.sample(world,tick); history.current.copy_into(dest); });
        }
    }
    fn mission_score(&self) -> Option<bfe_sim::battle::script::MissionScore> { self.mission_score }
    fn infantry_input(&mut self, sequence: f64, input: bfe_sim::units::infantry::Controls) -> Result<(), String> {
        self.context.value.owned(|w| w.local_infantry_input(sequence, input)).map_err(|e| e.to_string())
    }
    fn pilot_input(&mut self, sequence: f64, input: bfe_sim::space::local::PilotControls) -> Result<(), String> {
        let player = self.handles.player;
        self.context.value.owned(|w| { w.queue_space_pilot_input(player, sequence, input); }).map_err(|e| e.to_string())
    }
    fn space_counts(&self) -> super::space::Counts {
        self.space_counts
    }
    fn space_sample(&mut self, frame: &mut super::space::Frame) -> Result<(), String> {
        if !self.space_counts.any() { return Ok(()); }
        let player = self.handles.player;
        self.context.value.owned(|w| {
            if let Some(space) = w.space() {
                frame.write(w, space, &self.space_audio, &self.space_names, player);
                if let Some(trace) = &mut self.space_trace { trace.sample(w, space, frame).map_err(|e| e.to_string())?; }
            }
            Ok(())
        }).map_err(|e| e.to_string())?
    }
    fn infantry_contacts(&self, dest: &mut Option<Box<bfe_sim::units::infantry::contact::Contacts>>) {
        if self.infantry {
            let _ = self.context.value.owned(|w| {
                if let Some(source) = w.infantry_contacts() { **dest.get_or_insert_with(Default::default) = *source; }
            });
        }
    }
    fn infantry_powers(&self, dest: &mut Option<Box<bfe_sim::combat::powers::PowerFrame>>) {
        if self.infantry {
            let _ = self.context.value.owned(|w| {
                w.infantry_power_frame(dest);
            });
        }
    }
    fn hero_audio(&self, dest: &mut Option<Box<bfe_sim::units::infantry::hero_audio::HeroAudioSnapshot>>) {
        if self.infantry {
            let _ = self.context.value.owned(|w| {
                let target = dest.get_or_insert_with(Default::default);
                if !w.hero_audio(target) {
                    target.clear();
                }
            });
        }
    }
    fn infantry_sample(&self) -> Option<bfe_sim::units::infantry::Sample> {
        if !self.infantry { return None; }
        self.context.value.owned(|w| w.local_infantry_sample()).ok().flatten()
    }

    fn fake_console(&mut self, request: bfe_sim::units::infantry::fake_console::Request) -> Result<bool, String> {
        self.context.value.owned(|w| w.apply_fake_console(request)).map_err(|e| e.to_string())
    }

    fn spectate_exit(&mut self) -> Result<(), String> {
        self.context.value.owned(|w| w.spectate_on_next_respawn()).map_err(|e| e.to_string())
    }
    fn decline_hero_offer(&mut self, place: usize) -> Result<bool, String> {
        self.context.value.owned(|w| w.decline_hero_offer(place)).map_err(|e| e.to_string())
    }
    fn accept_hero_offer(&mut self, place: usize) -> Result<bool, String> {
        self.context.value.owned(|w| w.accept_hero_offer(place)).map_err(|e| e.to_string())
    }
    fn change_unit_at_post(&mut self, class: &str) -> Result<super::runtime::ChangeOutcome, String> {
        let player = self.handles.player;
        self.context
            .value
            .owned(|w| match w.change_local_unit_at_post(class) {
                Ok(_) => super::runtime::ChangeOutcome::Changed,
                // A 2004 player: check the rule before queueing the players-step command so refusals carry their reason.
                Err(bfe_sim::battle::rules::post_change::NOT_A_MISSION_PLAYER) => {
                    match w.check_player_change_unit(player, class) {
                        Ok(()) => super::runtime::ChangeOutcome::UseCommand,
                        Err(why) => {
                            eprintln!("post change refused: {why}");
                            super::runtime::ChangeOutcome::Refused(why.to_owned())
                        }
                    }
                }
                Err(why) => {
                    eprintln!("post change refused: {why}");
                    super::runtime::ChangeOutcome::Refused(why.to_owned())
                }
            })
            .map_err(|e| e.to_string())
    }
    // The admission's own impact rule export, run again on the live world.
    fn friendly_fire(&mut self, on: bool) -> Result<(), String> {
        let rules = bfe_sim::gen::F3ImpactRules { friendly_fire: on };
        let mut call = bfe_sim::world::admit::Call { row: vec![0.; bfe_sim::gen::F3ImpactRules::WORDS], ..Default::default() };
        rules.put(&mut call.row, &mut call.heap);
        self.context.value.invoke_export("f3_impact_rules", &call).map(|_| ()).map_err(|e| e.to_string())
    }
    fn initialize(&mut self, setup: WorldTickSetup) -> Result<(), String> {
        self.context
            .value
            .world_step_init(setup)
            .map_err(|e| e.to_string())?;
        // Bind the authority host's initial movement flags, dispenser lives, and
        // wire presentation capture (`combat`, `presentation`, `store_source`),
        // then register the local client's player and entity-edges handles.
        // Without `Capture`, `Drain` cannot emit schema-8 presentation records
        // or combat round launch/impact records into the wire publisher.
        let capture = Capture {
            combat: self.handles.combat,
            presentation: self.handles.presentation,
            store_source: self.handles.store_source,
            explosions: std::mem::take(&mut self.explosions),
        };
        self.context
            .value
            .world_host_start(Some(capture), std::mem::take(&mut self.host_content))
            .map_err(|e| e.to_string())?;
        self.context
            .value
            .world_host_client(self.handles.player, self.handles.edges)
            .map_err(|e| e.to_string())
    }

    fn input(&mut self, input: Input<'_>) -> Result<(), String> {
        // The mailbox retains held state between commands. Submitting a new
        // synthetic identity here would acknowledge input the renderer never sent.
        let sequence = input.command.sequence;
        if sequence <= self.last_input_sequence {
            return Ok(());
        }
        if self.automatic_deployment && self.actions.human.is_empty() {
            let choice = self.context.value.owned(|world| world.mission_deployment_choice())
                .map_err(|e| e.to_string())?;
            if let Some(command) = choice {
                self.actions.human.push(IaHuman { command, valid: true });
            }
        }
        self.submit(input, |context, arguments, op| arguments.run(context, op))?;
        self.last_input_sequence = sequence;
        Ok(())
    }

    fn human_command(
        &mut self,
        kind: HsCommandKind,
        team: u8,
        class_name: &str,
        post: &str,
    ) -> Result<(), String> {
        // Intern class and post names in the world's string table before
        // queuing the human spawn/team command for the next `players_actions` call.
        let class_id = if class_name.is_empty() {
            None
        } else {
            Some(
                self.context
                    .value
                    .intern(&class_name.encode_utf16().collect::<Vec<_>>())
                    .map_err(super::setup::describe)?,
            )
        };
        let post_id = if post.is_empty() {
            None
        } else {
            Some(
                self.context
                    .value
                    .intern(&post.encode_utf16().collect::<Vec<_>>())
                    .map_err(super::setup::describe)?,
            )
        };
        self.actions.human.push(IaHuman {
            command: HsCommand {
                kind,
                team: team as f64,
                class_name: class_id,
                post: post_id,
            },
            valid: true,
        });
        Ok(())
    }

    fn step(&mut self, mut input: WorldTickInput) -> Result<WorldTickOutput, String> {
        if self.prepare_space_crew {
            self.context.value.owned(|w| w.prepare_local_space_crew()).map_err(|e| e.to_string())?;
        }
        input.units = self
            .context
            .value
            .world_prepare_units()
            .map_err(|error| error.to_string())?;
        // Step via `Context::world_tick` so the authority host runs `advance_edges`,
        // pre-step input bank writes (including AI hearing), `world_step`, notice
        // draining into `SimEvents` and `Capture`, shot/view mirrors, and `consumed_edges`.
        let tick = input.tick;
        match self.context.value.world_tick(input) {
            Ok(output) => {
                if self.check_mission_start {
                    self.check_mission_start = !self.context.value.world_mission_started().map_err(|e| e.to_string())?;
                }
                if self.mission_score.is_some() {
                    self.mission_score = Some(self.context.value.owned(|world| world.mission_view().map(|view| view.score()))
                        .map_err(|e| e.to_string())?.ok_or("mission rules disappeared")?);
                }
                self.sample_host_journal();
                if self.graphics_trace&&tick as u64%60==0{eprintln!("graphics living: tick={} teams={:?}",tick,self.context.value.world_living_units().unwrap_or_default());}
                if let Some(census) = &mut self.census {
                    if let Ok(Some(line)) = census.sample(&self.context.value, tick as u64, 600) {
                        for line in line.lines() { eprintln!("ai census local {line}"); }
                    }
                }
                if let Some(motion) = &mut self.motion {
                    // A float tick cast saturates: negative and NaN read as 0.
                    let tick = tick as u32;
                    if motion.sample(&self.context.value, tick).is_ok() && tick.is_multiple_of(3_600) {
                        eprintln!("BOTMOTION {{\"tick\":{tick},\"account\":{}}}", motion.json());
                    }
                }
                Ok(output)
            }
            Err(error) => {
                if error.kind() == ErrorKind::Poisoned {
                    self.counters.context_poisoned = true;
                }
                Err(error.to_string())
            }
        }
    }

    // Context retains its encoder while this caller retains only the borrowed
    // result arenas. No generated take() rebuilds nested lists for delivery.
    fn door_frame(&self, out: &mut Vec<bfe_sim::space::SpaceDoorSnapshot>) -> Result<(), String> {
        if self.space_door_count > 0 { self.context.value.space_doors_into(out).map_err(|e|e.to_string())?; }
        Ok(())
    }
    fn mission_call(&mut self, name: &str) -> bool {
        self.context.value.owned(|w| w.mission_call(name)).unwrap_or(false)
    }
    fn bench_place(&mut self, is_hover: bool, at: [f64; 3]) -> bool {
        self.context.value.owned(|w| {
            if is_hover {
                let mut picked = None;
                for want in ["combatspeeder", "tank", ""] {
                    w.vehicle_places(|i, name, pos, hovers, walks| {
                        if pos == [0.0; 3] || !hovers || walks || picked.is_some() { return; }
                        if want.is_empty() || name.to_ascii_lowercase().contains(want) {
                            picked = Some(i);
                        }
                    });
                    if picked.is_some() { break; }
                }
                picked.is_some_and(|i| w.place_vehicle(i, at))
            } else {
                (0..64).any(|slot| w.probe_place(slot, at, 0.))
            }
        }).unwrap_or(false)
    }
    fn world_animation_call(&mut self, name: &str, call: bfe_sim::battle::ground_anims::AnimationCall) -> bool {
        self.context.value.owned(|w| w.world_animation_call(name, call)).unwrap_or(false)
    }
    fn world_anim_frame(&self, out: &mut Option<Vec<(u16, u8, u32)>>) -> Result<(), String> {
        self.context.value.world_anim_clocks_into(out).map_err(|e| e.to_string())
    }
    fn publish(&mut self, facts: &[f64]) -> Result<Publication<'_>, String> {
        if let Err(error) = self.context.value.world_publish_into(
            self.handles.publication,
            facts,
            &mut self.published,
        ) {
            if error.kind() == ErrorKind::Poisoned {
                self.counters.context_poisoned = true;
            }
            return Err(error.to_string());
        }
        let pub_view = Publication::new(&self.published.block, &self.published.bytes)
            .map_err(str::to_string)?;
        // Count reliable combat records (`schema == 8` presentation vs all schemas)
        // delivered to this local client on the borrowed publication block.
        let (pres, total) = pub_view.count_client_records(self.handles.client);
        self.counters.presentation_records_published = self
            .counters
            .presentation_records_published
            .saturating_add(pres);
        self.counters.combat_records_published =
            self.counters.combat_records_published.saturating_add(total);
        Ok(pub_view)
    }

    fn published_own(&self) -> Result<Option<bfe_sim::wire::publisher::OwnFacts>, String> {
        self.context
            .value
            .world_published_own(self.handles.publication, self.handles.client)
            .map_err(|e| e.to_string())
    }

    fn acknowledge(
        &mut self,
        snapshot: [f64; 2],
        generation: f64,
        outcomes: &[u32],
    ) -> Result<(), String> {
        // SnapshotHost.acceptAck is independent of reliable outcome receipts.
        // Neither path serializes bytes or calls an application transport.
        // The receipt is [epoch, tick]; the host takes tick before epoch.
        self.args.words.clear();
        self.args.words.extend_from_slice(&[
            self.handles.host as f64,
            SNAPSHOT_ACK,
            self.handles.client as f64,
            snapshot[1],
            snapshot[0],
        ]);
        self.args.run(&self.context.value, self.host_op)?;
        if outcomes.is_empty() {
            return Ok(());
        }
        self.ack.epoch = snapshot[0];
        self.ack.generation = generation;
        self.ack.ids.clear();
        self.ack
            .ids
            .extend(outcomes.iter().take(32).map(|&id| id as f64));
        let ack = &self.ack;
        self.args.record(
            &[self.handles.edges as f64],
            gen::WeCall::WORDS,
            |row, heap| ack.put(row, heap),
        );
        self.args.run(&self.context.value, self.edges_op)
    }

    fn close(&mut self) {
        self.context.close();
    }
    fn refused(&self) -> u64 {
        self.refused.saturating_add(self.commands.refused)
    }
    fn battle_faults(&self) -> Result<u32, String> {
        self.context.value.world_battle_faults().map_err(|error| error.to_string())
    }
    fn host_counters(&self) -> HostCounters {
        self.counters
    }
}
impl Native {
    // Context is the production sender, inlined through this boundary. A
    // synthetic admission test can inspect its generated operations without
    // replacing the mailbox, controller, clock or gameplay algorithms.
    pub fn submit(
        &mut self,
        input: Input<'_>,
        mut run: impl FnMut(&Context, &mut Arguments, u32) -> Result<(), String>,
    ) -> Result<(), String> {
        self.commands.capture(
            input.command,
            input.look,
            input.flight,
            input.epoch,
            input.generation,
            input.tick,
            input.command.first_person.unwrap_or(true),
            input.command.aspect,
            input.view_tick,
            input.flight_mode,
        )?;
        // The converged aim the client sampled for this command's fire presses
        // travels with them; the world uses the actor's own aim for edges without one.
        if let Some([yaw, pitch]) = input.fire_aim {
            for edge in &mut self.commands.fires {
                edge.aim_yaw = Some(yaw);
                edge.aim_pitch = Some(pitch);
            }
        }
        let now = input.now;
        self.commands.mailbox.tick = now;
        let call = &self.commands.mailbox;
        self.args.record(
            &[self.handles.mailbox as f64],
            gen::InputMailboxCall::WORDS,
            |row, heap| call.put(row, heap),
        );
        run(
            &self.context.value,
            &mut self.args,
            gen::OPERATION_INPUT_MAILBOX_OWNED_RUN,
        )?;
        let accepted = self.args.row(gen::ImResult::WORDS)?[self.accepted] != 0.;
        self.refused = self.refused.saturating_add(u64::from(!accepted));
        // world.input's receipt updates its stale-input clock and maximum
        // input lead independently of the mailbox's replaceable queue.
        self.args.words.clear();
        self.args.words.extend_from_slice(&[
            self.handles.player as f64,
            input.at_ms,
            input.tick - now,
            u8::from(accepted) as f64,
        ]);
        run(
            &self.context.value,
            &mut self.args,
            gen::OPERATION_PLAYERS_INPUT,
        )?;

        if !self.commands.actions.actions.is_empty() || !self.actions.human.is_empty() {
            // The reliable lane owns actions independently of movement. Lend
            // its generated entry by swapping retained vectors, then return
            // them even on refusal; no action list is cloned for submission.
            self.actions.same_epoch = input.epoch == 1.;
            self.actions.tick = now;
            self.actions.at = input.at_ms;
            std::mem::swap(&mut self.actions.entry, &mut self.commands.actions);
            let actions = &self.actions;
            self.args.record(
                &[self.handles.player as f64],
                PlayerActions::WORDS,
                |row, heap| actions.put(row, heap),
            );
            let result = run(
                &self.context.value,
                &mut self.args,
                gen::OPERATION_PLAYERS_ACTIONS,
            );
            std::mem::swap(&mut self.actions.entry, &mut self.commands.actions);
            self.actions.human.clear();
            result?;
            let reply = PlayerAdmission::take(self.args.row(PlayerAdmission::WORDS)?, &[]);
            if let Some(error) = reply.error {
                let text = self
                    .context
                    .value
                    .string(error)
                    .map_err(super::setup::describe)?;
                return Err(String::from_utf16_lossy(&text));
            }
            self.refused = self.refused.saturating_add(u64::from(!reply.accepted));
        }
        for edge in &self.commands.fires {
            // FireCommands supplies the actor's aim when an edge names none,
            // after this tick's look has been applied by the players' phase.
            let fire = PlayerFire {
                edge: edge.clone(),
                epoch_one: input.epoch == 1.,
                pressed_valid: true,
                tick: now,
                at: input.at_ms,
            };
            self.args.record(
                &[self.handles.player as f64],
                PlayerFire::WORDS,
                |row, heap| fire.put(row, heap),
            );
            run(
                &self.context.value,
                &mut self.args,
                gen::OPERATION_PLAYERS_FIRE,
            )?;
            self.refused = self
                .refused
                .saturating_add(u64::from(self.args.row(1)?[0] == 0.));
        }
        Ok(())
    }
}
