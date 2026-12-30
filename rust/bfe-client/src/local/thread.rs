//! Dedicated 60 Hz local world thread and bounded non-blocking command/publication
//! boundary for Instant Action battles (`step` loop,
//! snapshot delivery).
//!
//! Why a separate thread with pre-allocated mailboxes:
//! - Deliverable 3 requires the local world to step at 60 Hz on its own thread
//!   behind the same publication and command boundary the online path uses.
//! - The renderer must never block on the world thread (`try_lock` only on the
//!   render side, recording `0` blocked frames).
//! - Steady-state battle frames must perform zero heap allocations, so both the
//!   command ring and publication slots are pre-allocated before the first frame
//!   and swapped in place.
//! - Pause, focus suspension, spawn, respawn, and shutdown travel as explicit
//!   `WorldMessage` variants rather than shared mutable flags.

mod infantry;
mod recording;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_sim::store::block::Block;
use bfe_sim::wire::publisher::Publisher;

use bfe_client::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_client::online::receiver::Receiver;

use super::publication::Publication;
use super::runtime::{Engine, HostCounters, Runtime};

/// Capacity of the bounded command ring from the render thread to the 60 Hz world thread.
///
/// 64 entries cover more than a full second of 60 Hz input steps without allocation.
pub const COMMAND_CAPACITY: usize = 64;

/// Number of pre-allocated publication slots recycled between the world and render threads
/// (over a second of 60 Hz ticks; a longer render stall grows the queue, see [`PublicationQueue`]).
pub const PUBLICATION_SLOTS: usize = 64;
/// Ten seconds of publications: past this the world waits for the renderer instead of queueing more (a window
/// held in a modal loop, a long stall), so the queue stays bounded and still drops none.
pub const MAX_QUEUED_PUBLICATIONS: usize = 600;

/// Capacity of the lock-free ring buffer recording recent 60 Hz tick durations in nanoseconds.
const RECENT_TICK_SAMPLES: usize = 4096;


/// Cold admission metadata returned to the main thread after `Context::world_admit`
/// succeeds on the dedicated 60 Hz world thread.
#[derive(Clone, Debug)]
pub struct AdmittedWorldInfo {
    pub space_counts: super::space::Counts,
    /// What the simulation takes from the craft rigs in a Space battle, which the content
    /// fingerprint leaves out (`World::craft_rigs_digest`).
    pub craft_rigs: Option<String>,
    pub wire_bounds: bfe_sim::wire::PositionBounds,
    /// Canonical battle query string (`?map=...&side=...&era=...&ai=...&seed=...`).
    pub query: String,
    /// Ordered rules and rosters for a scene backed by a mission script.
    pub mission_json: Option<String>,
    /// Entity registry descriptor emitted by `wire_registry_run`.
    pub registry: serde_json::Value,
    /// Admitted local human player's unit slot ID.
    pub player_id: f64,
}

/// Summary of the 60 Hz world thread's tick-time distribution in milliseconds and
/// the host proof counts gathered from `Context::world_tick` and `world_publish_into`.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct WorldTickStats {
    /// Total number of 60 Hz ticks executed on the world thread.
    pub count: u64,
    /// Minimum observed 60 Hz world tick duration in milliseconds.
    pub min_ms: f64,
    /// Arithmetic mean of all 60 Hz world tick durations in milliseconds.
    pub mean_ms: f64,
    /// Median (50th percentile) 60 Hz world tick duration in milliseconds.
    pub p50_ms: f64,
    /// 95th percentile 60 Hz world tick duration in milliseconds.
    pub p95_ms: f64,
    /// 99th percentile 60 Hz world tick duration in milliseconds.
    pub p99_ms: f64,
    /// Maximum observed 60 Hz world tick duration in milliseconds.
    pub max_ms: f64,
    /// Number of 60 Hz ticks exceeding the 16.67 ms interval budget.
    pub over_budget_16_67ms: u64,
    /// Latest sequence cursor in `Context::world_host_journal`.
    pub journal_seq: u64,
    /// Total AI hearing records (`Hearing::Shot` + `Hearing::Damage`) fed by the host.
    pub ai_hearing_records_total: u64,
    /// AI hearing records broken down by hearing kind (`shot`, `damage`).
    pub ai_hearing_records_by_kind: BTreeMap<String, u64>,
    /// `Context::world_host_journal` records broken down by event kind (`spawn`, `vo`, `shot`, `damage`, `board`, `unboard`).
    pub journal_records_by_kind: BTreeMap<String, u64>,
    /// Total schema-8 presentation records published to the local client.
    pub presentation_records_published: u64,
    /// Total reliable combat records (all schemas) published to the local client.
    pub combat_records_published: u64,
    /// Whether `Context` ever reported `ErrorKind::Poisoned` during the battle.
    pub context_poisoned: bool,
}

/// Explicit message sent from the render/window thread to the 60 Hz world thread.
///
/// Pause and suspension are explicit messages so the world thread can park cleanly
/// and reset its step timer without accumulating frame debt while paused.
#[derive(Clone, Debug)]
pub enum WorldMessage {
    /// One 60 Hz client command, stamped (`command.tick`) for the world tick it is the input of.
    Step {
        infantry: Option<bfe_sim::units::infantry::Controls>,
        // A 2005 battle's pilot controls (the Space seat driver takes them).
        pilot: Option<bfe_sim::space::local::PilotControls>,
        command: ClientCommand,
        look: ClientLook,
        flight: ClientFlightCommand,
        // The target sample actually displayed when this command was captured.
        view_tick: f64,
        // The converged aim sampled for this command's fire presses.
        fire_aim: Option<[f64; 2]>,
        // Whether the command was packed with flight controls.
        flight_mode: bool,
    },
    /// Pauses (`true`) or resumes (`false`) the 60 Hz world simulation loop.
    Pause(bool),
    /// Suspends (`true`) or unsuspends (`false`) the world loop on window focus changes.
    Suspend(bool),
    /// Commits a spawn selection from the classic spawn screen.
    Spawn {
        team: u8,
        class_name: String,
        post_name: String,
    },
    /// Kills the current player life so the spawn screen reopens (`game.pause.suicide`).
    Respawn,
    /// Instant Action: the player leaves a living body to spectate. The life ends like Respawn but
    /// counts no death, costs no reinforcement and takes no match point.
    Spectate,
    /// The Friendly Fire option changed during the battle (a world setting, applied at once).
    FriendlyFire(bool),
    /// A one-shot grant to the local soldier. No counterpart on the wire.
    FakeConsole(bfe_sim::units::infantry::fake_console::Request),
    /// The player declines the hero offered to them (the Decline key): the battle's character list place the
    /// offer names. The battle passes the hero on at once.
    DeclineHero(usize),
    /// The player takes the hero offered to them (the Accept key): their soldier leaves the field without a
    /// death and their deployment screen opens with the hero.
    AcceptHero(usize),
    /// The deployment screen's choice after the Enter/Use key at a command post: the player's soldier changes to the
    /// class where they stand.
    ChangeUnit { team: u8, class_name: String },
    /// Terminates the 60 Hz world thread cleanly.
    Shutdown,
}

impl WorldMessage {
    /// Only the four supply choices concern the world. Toggling the HUD is
    /// purely a view change and must not create a tape record.
    pub fn console_supplies(page: bfe_battle_ui::pause::FakeConsole) -> Option<Self> {
        let [health, ammo, energy, cool, _] = page.selected;
        (health || ammo || energy || cool).then_some(Self::FakeConsole(
            bfe_sim::units::infantry::fake_console::Request { life: page.life, health, ammo, energy, cool }
        ))
    }
}

impl Default for WorldMessage {
    fn default() -> Self {
        Self::Pause(false)
    }
}

/// Fixed-capacity ring buffer of [`WorldMessage`] items.
///
/// Pre-allocated once when the battle starts so neither sending nor receiving
/// ever allocates on the heap.
struct CommandRing {
    entries: Box<[WorldMessage; COMMAND_CAPACITY]>,
    head: usize,
    len: usize,
    refused: u64,
}

impl CommandRing {
    fn new() -> Self {
        Self {
            entries: Box::new(std::array::from_fn(|_| WorldMessage::default())),
            head: 0,
            len: 0,
            refused: 0,
        }
    }

    /// Pushes `msg` into the bounded ring. When full, evicts the oldest `Step`
    /// entry so explicit control messages (`Pause`, `Spawn`, `Shutdown`) are never lost.
    fn push(&mut self, msg: WorldMessage) {
        if self.len == COMMAND_CAPACITY {
            let mut drop_offset = 0usize;
            for i in 0..self.len {
                let idx = (self.head + i) % COMMAND_CAPACITY;
                if matches!(self.entries[idx], WorldMessage::Step { .. }) {
                    drop_offset = i;
                    break;
                }
            }
            for i in drop_offset..(self.len - 1) {
                let cur = (self.head + i) % COMMAND_CAPACITY;
                let next = (self.head + i + 1) % COMMAND_CAPACITY;
                self.entries[cur] = self.entries[next].clone();
            }
            self.len -= 1;
            self.refused = self.refused.saturating_add(1);
        }
        let tail = (self.head + self.len) % COMMAND_CAPACITY;
        self.entries[tail] = msg;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<WorldMessage> {
        if self.len == 0 {
            return None;
        }
        let msg = std::mem::take(&mut self.entries[self.head]);
        self.head = (self.head + 1) % COMMAND_CAPACITY;
        self.len -= 1;
        Some(msg)
    }
}

/// Pre-allocated publication slot recycled between the 60 Hz world thread and the render thread.
///
/// Holds the native `Block` and wire byte buffer produced by `Context::world_publish_into`.
pub struct PublicationSlot {
    pub space: super::space::Frame,
    pub mission_view: Option<Box<super::mission_view::Observation>>,
    pub infantry: Option<bfe_sim::units::infantry::Sample>,
    pub doors: Vec<bfe_sim::space::SpaceDoorSnapshot>,
    pub world_anim_clocks: Option<Vec<(u16, u8, u32)>>,
    pub mission_score: Option<bfe_sim::battle::script::MissionScore>,
    pub contacts: Option<Box<bfe_sim::units::infantry::contact::Contacts>>,
    pub powers: Option<Box<bfe_sim::combat::powers::PowerFrame>>,
    pub hero_audio: Option<Box<bfe_sim::units::infantry::hero_audio::HeroAudioSnapshot>>,
    pub tick: f64,
    pub client: u32,
    pub block: Block,
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for PublicationSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicationSlot")
            .field("tick", &self.tick)
            .field("client", &self.client)
            .field("bytes_len", &self.bytes.len())
            .finish()
    }
}

impl PublicationSlot {
    pub fn new_preallocated() -> Self {
        let policy = Publisher::default();
        Self {
            mission_view: None,
            space: Default::default(),
            infantry: None,
            doors: Vec::new(),
            world_anim_clocks: None,
            mission_score: None, contacts: None, powers: None, hero_audio: None,
            tick: 0.0,
            client: 1,
            block: Block {
                words: Vec::with_capacity(policy.block.words.capacity().max(4096)),
                heap: Vec::new(),
            },
            bytes: Vec::with_capacity(policy.bytes.capacity().max(65536)),
        }
    }
}

/// Publications waiting for the render thread, and the slots it has handed back.
///
/// The world acknowledges each publication to itself when it publishes it (there is
/// no transport to lose one), so every publication must reach the receiver: a later
/// delta is built on it and its reliable records are sent once. A render thread that
/// stalls (a first frame compiling shaders on a slow GPU, a machine swapping) lets
/// the queue grow past its preallocated slots instead of dropping the oldest, up to
/// MAX_QUEUED_PUBLICATIONS, where the world waits for it; the extra slots are freed
/// again once the queue drains. (A renderer slower than 60 Hz does not grow it: each
/// poll takes everything queued.)
struct PublicationQueue {
    ready: std::collections::VecDeque<PublicationSlot>,
    free: Vec<PublicationSlot>,
}

impl PublicationQueue {
    fn new() -> Self {
        Self {
            ready: std::collections::VecDeque::with_capacity(PUBLICATION_SLOTS),
            free: (0..PUBLICATION_SLOTS).map(|_| PublicationSlot::new_preallocated()).collect(),
        }
    }

    fn acquire_slot(&mut self) -> PublicationSlot {
        // Slots beyond the preallocated ones take only the memory their publication uses.
        self.free.pop().unwrap_or_else(|| PublicationSlot { doors: Vec::new(), world_anim_clocks: None, space: Default::default(), tick: 0.0, client: 1, mission_score: None, mission_view: None, infantry: None, contacts: None, powers: None, hero_audio: None, block: Block { words: Vec::new(), heap: Vec::new() }, bytes: Vec::new() })
    }

    fn full(&self) -> bool {
        self.ready.len() >= MAX_QUEUED_PUBLICATIONS
    }

    fn publish_slot(&mut self, slot: PublicationSlot) {
        self.ready.push_back(slot);
    }

    fn release_slot(&mut self, slot: PublicationSlot) {
        if self.free.len() < PUBLICATION_SLOTS {
            self.free.push(slot);
        }
    }
}

/// Shared synchronization state between the render thread and the 60 Hz world thread.
///
/// All diagnostic counters (`journal_seq`, `hearing_*`, `kind_*`, `presentation_records_published`)
/// use lock-free atomics so the render thread can snapshot
/// [`WorldTickStats`] at battle end without contending with the world thread.
struct SharedState {
    commands: Mutex<CommandRing>,
    tape: Mutex<Option<super::tape::Track>>,
    tape_pending: AtomicBool,
    playback: AtomicBool,
    speed: std::sync::atomic::AtomicU32,
    fast_until: std::sync::atomic::AtomicU32,
    wake: Condvar,
    publications: Mutex<PublicationQueue>,
    paused: AtomicBool,
    suspended: AtomicBool,
    shutdown: AtomicBool,
    friendly_fire: AtomicBool,
    latest_tick_bits: AtomicU64,
    /// Player commands the world has taken, those it refused, and those
    /// stamped for a tick it had already run (applied on the next one).
    commands_taken: AtomicU64,
    commands_refused: AtomicU64,
    commands_late: AtomicU64,
    renderer_blocks: AtomicU64,
    tick_count: AtomicU64,
    tick_sum_ns: AtomicU64,
    tick_min_ns: AtomicU64,
    tick_max_ns: AtomicU64,
    tick_over_budget: AtomicU64,
    recent_tick_ns: Box<[AtomicU64; RECENT_TICK_SAMPLES]>,
    journal_seq: AtomicU64,
    hearing_shot: AtomicU64,
    hearing_damage: AtomicU64,
    kind_spawn: AtomicU64,
    kind_vo: AtomicU64,
    kind_shot: AtomicU64,
    kind_damage: AtomicU64,
    kind_board: AtomicU64,
    kind_unboard: AtomicU64,
    kind_other: AtomicU64,
    presentation_records_published: AtomicU64,
    combat_records_published: AtomicU64,
    context_poisoned: AtomicBool,
    fault: Mutex<Option<String>>,
    change_refused: Mutex<Option<String>>,
}

impl SharedState {
    fn new() -> Self {
        let recent_tick_ns: Box<[AtomicU64; RECENT_TICK_SAMPLES]> = (0..RECENT_TICK_SAMPLES)
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice()
            .try_into()
            .unwrap();
        Self {
            commands: Mutex::new(CommandRing::new()),
            tape: Mutex::new(None),
            tape_pending: AtomicBool::new(false),
            playback: AtomicBool::new(false),
            speed: std::sync::atomic::AtomicU32::new(4),
            fast_until: std::sync::atomic::AtomicU32::new(0),
            wake: Condvar::new(),
            publications: Mutex::new(PublicationQueue::new()),
            paused: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            friendly_fire: AtomicBool::new(true),
            latest_tick_bits: AtomicU64::new(0.0_f64.to_bits()),
            commands_taken: AtomicU64::new(0),
            commands_refused: AtomicU64::new(0),
            commands_late: AtomicU64::new(0),
            renderer_blocks: AtomicU64::new(0),
            tick_count: AtomicU64::new(0),
            tick_sum_ns: AtomicU64::new(0),
            tick_min_ns: AtomicU64::new(u64::MAX),
            tick_max_ns: AtomicU64::new(0),
            tick_over_budget: AtomicU64::new(0),
            recent_tick_ns,
            journal_seq: AtomicU64::new(0),
            hearing_shot: AtomicU64::new(0),
            hearing_damage: AtomicU64::new(0),
            kind_spawn: AtomicU64::new(0),
            kind_vo: AtomicU64::new(0),
            kind_shot: AtomicU64::new(0),
            kind_damage: AtomicU64::new(0),
            kind_board: AtomicU64::new(0),
            kind_unboard: AtomicU64::new(0),
            kind_other: AtomicU64::new(0),
            presentation_records_published: AtomicU64::new(0),
            combat_records_published: AtomicU64::new(0),
            context_poisoned: AtomicBool::new(false),
            fault: Mutex::new(None),
            change_refused: Mutex::new(None),
        }
    }

    #[inline]
    fn record_tick_ns(
        &self,
        elapsed_ns: u64,
        counters: HostCounters,
    ) {
        let idx = self.tick_count.fetch_add(1, Ordering::Relaxed) as usize;
        self.tick_sum_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
        self.tick_min_ns.fetch_min(elapsed_ns, Ordering::Relaxed);
        self.tick_max_ns.fetch_max(elapsed_ns, Ordering::Relaxed);
        if elapsed_ns > 16_666_667 {
            self.tick_over_budget.fetch_add(1, Ordering::Relaxed);
        }
        self.recent_tick_ns[idx & (RECENT_TICK_SAMPLES - 1)].store(elapsed_ns, Ordering::Relaxed);
        self.journal_seq
            .store(counters.journal_seq, Ordering::Relaxed);
        self.hearing_shot
            .store(counters.hearing_shot, Ordering::Relaxed);
        self.hearing_damage
            .store(counters.hearing_damage, Ordering::Relaxed);
        self.kind_spawn
            .store(counters.kind_spawn, Ordering::Relaxed);
        self.kind_vo.store(counters.kind_vo, Ordering::Relaxed);
        self.kind_shot.store(counters.kind_shot, Ordering::Relaxed);
        self.kind_damage
            .store(counters.kind_damage, Ordering::Relaxed);
        self.kind_board
            .store(counters.kind_board, Ordering::Relaxed);
        self.kind_unboard
            .store(counters.kind_unboard, Ordering::Relaxed);
        self.kind_other
            .store(counters.kind_other, Ordering::Relaxed);
        self.presentation_records_published
            .store(counters.presentation_records_published, Ordering::Relaxed);
        self.combat_records_published
            .store(counters.combat_records_published, Ordering::Relaxed);
        if counters.context_poisoned {
            self.context_poisoned.store(true, Ordering::Relaxed);
        }
    }

    fn tick_stats(&self) -> WorldTickStats {
        let count = self.tick_count.load(Ordering::Relaxed);
        if count == 0 {
            return WorldTickStats::default();
        }
        let sum_ns = self.tick_sum_ns.load(Ordering::Relaxed);
        let min_ns = self.tick_min_ns.load(Ordering::Relaxed);
        let max_ns = self.tick_max_ns.load(Ordering::Relaxed);
        let over_budget = self.tick_over_budget.load(Ordering::Relaxed);
        let sample_len = (count as usize).min(RECENT_TICK_SAMPLES);
        let mut samples = Vec::with_capacity(sample_len);
        for i in 0..sample_len {
            samples.push(self.recent_tick_ns[i].load(Ordering::Relaxed));
        }
        samples.sort_unstable();
        let percentile = |q: f64| -> f64 {
            if samples.is_empty() {
                return 0.0;
            }
            let idx = ((samples.len() - 1) as f64 * q).round() as usize;
            samples[idx.min(samples.len() - 1)] as f64 / 1_000_000.0
        };
        let hearing_shot = self.hearing_shot.load(Ordering::Relaxed);
        let hearing_damage = self.hearing_damage.load(Ordering::Relaxed);
        let mut ai_hearing_records_by_kind = BTreeMap::new();
        ai_hearing_records_by_kind.insert("shot".to_string(), hearing_shot);
        ai_hearing_records_by_kind.insert("damage".to_string(), hearing_damage);

        let mut journal_records_by_kind = BTreeMap::new();
        journal_records_by_kind.insert(
            "spawn".to_string(),
            self.kind_spawn.load(Ordering::Relaxed),
        );
        journal_records_by_kind.insert("vo".to_string(), self.kind_vo.load(Ordering::Relaxed));
        journal_records_by_kind.insert("shot".to_string(), self.kind_shot.load(Ordering::Relaxed));
        journal_records_by_kind.insert(
            "damage".to_string(),
            self.kind_damage.load(Ordering::Relaxed),
        );
        journal_records_by_kind.insert(
            "board".to_string(),
            self.kind_board.load(Ordering::Relaxed),
        );
        journal_records_by_kind.insert(
            "unboard".to_string(),
            self.kind_unboard.load(Ordering::Relaxed),
        );
        let other = self.kind_other.load(Ordering::Relaxed);
        if other > 0 {
            journal_records_by_kind.insert("other".to_string(), other);
        }

        WorldTickStats {
            count,
            min_ms: (if min_ns == u64::MAX { 0 } else { min_ns }) as f64 / 1_000_000.0,
            mean_ms: (sum_ns as f64 / count as f64) / 1_000_000.0,
            p50_ms: percentile(0.50),
            p95_ms: percentile(0.95),
            p99_ms: percentile(0.99),
            max_ms: max_ns as f64 / 1_000_000.0,
            over_budget_16_67ms: over_budget,
            journal_seq: self.journal_seq.load(Ordering::Relaxed),
            ai_hearing_records_total: hearing_shot.saturating_add(hearing_damage),
            ai_hearing_records_by_kind,
            journal_records_by_kind,
            presentation_records_published: self
                .presentation_records_published
                .load(Ordering::Relaxed),
            combat_records_published: self.combat_records_published.load(Ordering::Relaxed),
            context_poisoned: self.context_poisoned.load(Ordering::Relaxed),
        }
    }
}

/// Handle held by the render/window thread to communicate with the 60 Hz world thread.
///
/// Sending commands and draining publications use `try_lock` exclusively during frames
/// so the renderer never blocks on the world thread and performs zero heap allocations.
pub struct WorldThread {
    pub(crate) stream: Option<crate::online::stream_player::Player>,
    shared: Arc<SharedState>,
    join: Option<JoinHandle<()>>,
    pub delivered: u64,
    // Publications taken from the queue in one poll, delivered with the queue unlocked.
    draining: std::collections::VecDeque<PublicationSlot>,
}

impl WorldThread {
    pub(crate) fn from_stream(player:crate::online::stream_player::Player) -> Self {
        let shared=Arc::new(SharedState::new());
        shared.playback.store(true,Ordering::Release);
        Self {shared,stream:Some(player),join:None,delivered:0,draining:Default::default()}
    }

    /// Spawns a dedicated 60 Hz world thread driving a native `Runtime<E>` constructed
    /// inside the world thread (`Context` is thread-affine).
    pub fn spawn_native<E, F>(build: F) -> Self
    where
        E: Engine + 'static,
        F: FnOnce() -> Result<Runtime<E>, String> + Send + 'static,
    {
        let shared = Arc::new(SharedState::new());
        let thread_shared = Arc::clone(&shared);
        let join = thread::Builder::new()
            .name("bfe-world-60hz".to_string())
            .stack_size(8 << 20)
            .spawn(move || match build() {
                Ok(runtime) => {
                    eprintln!("native world admission succeeded; starting world ticks");
                    thread_shared
                        .latest_tick_bits
                        .store(runtime.tick().to_bits(), Ordering::Release);
                    run_world_loop(Box::new(runtime), thread_shared);
                }
                Err(err) => {
                    eprintln!("native world admission failed: {err}");
                    if let Ok(mut fg) = thread_shared.fault.lock() {
                        *fg = Some(err);
                    }
                }
            })
            .expect("spawn 60 Hz world thread");
        Self {
            shared,
            stream:None,
            join: Some(join),
            delivered: 0,
            draining: std::collections::VecDeque::with_capacity(PUBLICATION_SLOTS),
        }
    }

    /// Single admission entry point for Instant Action local authority (`task-integration.md`).
    ///
    /// Admits the world exclusively through `Context::world_admit` (via [`super::launch::Prepared::new`])
    /// on the dedicated 60 Hz world thread. If admission fails, returns `Err` immediately so
    /// the caller displays the error to the player.
    pub fn admit_instant_action(
        options: &super::options::Options,
        world_options: bfe_sim::world::admit::Options,
        spawn_screen: bool,
    ) -> Result<(Self, AdmittedWorldInfo), String> {
        Self::admit_selected(&options.root, world_options, spawn_screen, options.bots.friendly_fire)
    }

    pub(crate) fn admit_selected(
        root: &std::path::Path, world_options: bfe_sim::world::admit::Options, spawn_screen: bool, friendly_fire: bool,
    ) -> Result<(Self, AdmittedWorldInfo), String> {
        let root = root.to_path_buf();
        Self::admit_with(friendly_fire, move || {
            super::launch::Prepared::selected(&root, world_options, spawn_screen).map(|prepared| (prepared, None))
        })
    }

    /// Admits a scripted (2005) mission on the world thread, telling `announce`
    /// the mission's query and description from that thread as soon as its
    /// script has composed them, before the world is built.
    pub(crate) fn admit_scripted(
        root: &std::path::Path, options: bfe_sim::world::admit::Options,
        selection: bfe_sim::world::admit::mission::MissionSelection,
        preferences: bfe_sim::world::admit::mission::MissionPreferences,
        mut announce: impl FnMut(&str, &str) + Send + 'static,
    ) -> Result<(Self, AdmittedWorldInfo), String> {
        let root = root.to_path_buf();
        Self::admit_with(options.bots.friendly_fire, move || {
            let (prepared, journal) =
                super::launch::Prepared::developer_mission_announcing(&root, &options, &selection, preferences, &mut announce)?;
            Ok((prepared, Some(journal.resources.mission_json)))
        })
    }

    fn admit_with(
        friendly_fire: bool,
        prepare: impl FnOnce() -> Result<(super::launch::Prepared, Option<String>), String> + Send + 'static,
    ) -> Result<(Self, AdmittedWorldInfo), String> {
        let shared = Arc::new(SharedState::new());
        shared.paused.store(true, Ordering::Release);
        shared.friendly_fire.store(friendly_fire, Ordering::Release);
        let thread_shared = Arc::clone(&shared);
        let (admit_tx, admit_rx) =
            std::sync::mpsc::sync_channel::<Result<AdmittedWorldInfo, String>>(1);

        let join = thread::Builder::new()
            .name("bfe-world-60hz".to_string())
            .stack_size(8 << 20)
            .spawn(move || {
                let build_res = (|| -> Result<
                    (Runtime<super::context::Native>, AdmittedWorldInfo, Option<super::mission_input::Recording>),
                    String,
                > {
                    let (mut prepared, mission_json) = prepare()?;
                    let recording = if mission_json.is_some() { super::mission_input::Recording::for_mission()? } else { None };
                    if mission_json.is_some() && recording.is_none() { prepared.engine.use_mission_spawn_screen(); }
                    let info = AdmittedWorldInfo {
                        space_counts: prepared.engine.space_counts,
                        craft_rigs: prepared.engine.craft_rigs.clone(),
                        mission_json,
                        wire_bounds: prepared.admission.wire_bounds,
                        query: prepared.admission.query.clone(),
                        registry: prepared.admission.registry.clone(),
                        player_id: prepared.admission.player_id,
                    };
                    let mut slot0 = {
                        let mut queue = thread_shared.publications.lock()
                            .map_err(|_| "publication queue poisoned".to_string())?;
                        if info.space_counts.any() {
                            for slot in &mut queue.free { slot.space = super::space::Frame::reserved(info.space_counts); }
                        }
                        if prepared.engine.infantry {
                            for slot in &mut queue.free {
                                slot.contacts = Some(Box::default());
                                slot.powers = Some(Box::new(bfe_sim::combat::powers::PowerFrame::with_capacity(
                                    bfe_presentation::layout::unit_limits::ACTORS,
                                )));
                                slot.hero_audio = Some(Box::default());
                            }
                        }
                        for slot in &mut queue.free { slot.doors.reserve_exact(prepared.engine.space_door_count); }
                        queue.acquire_slot()
                    };
                    let mut runtime = Runtime::new_into_slot(
                        *prepared.engine,
                        *prepared.admission,
                        CLOCK_START_MS,
                        CLOCK_UNIX_MS,
                        &mut slot0,
                    )?;
                    thread_shared
                        .latest_tick_bits
                        .store(runtime.tick().to_bits(), Ordering::Release);
                    thread_shared
                        .publications
                        .lock()
                        .map_err(|_| "publication queue poisoned".to_string())?
                        .publish_slot(slot0);
                    if info.mission_json.is_some() && recording.is_none() {
                        // Post-load owns the opening rules tick. Queue its publication once, or
                        // return the setup draw before handing over the scene.
                        let mut queue = thread_shared.publications.lock()
                            .map_err(|_| "publication queue poisoned".to_string())?;
                        let mut opening = queue.acquire_slot();
                        runtime.step_into_slot(&mut opening)?;
                        queue.publish_slot(opening);
                        thread_shared.latest_tick_bits.store(runtime.tick().to_bits(), Ordering::Release);
                    }
                    Ok((runtime, info, recording))
                })();
                match build_res {
                    Ok((runtime, info, recording)) => {
                        eprintln!("native world admission succeeded: player={} welcome queued", info.player_id);
                        // A developer input recording also owns its commands, even
                        // though it has no library replay controller in the app.
                        thread_shared.playback.store(recording.is_some(), Ordering::Release);
                        let _ = admit_tx.send(Ok(info));
                        if let Some(recording) = recording {
                            recording::run(Box::new(runtime), thread_shared, recording);
                        } else {
                            run_world_loop(Box::new(runtime), thread_shared);
                        }
                    }
                    Err(err) => {
                        eprintln!("native world admission failed: {err}");
                        let _ = admit_tx.send(Err(err));
                    }
                }
            })
            .map_err(|e| format!("failed to spawn 60 Hz world thread: {e}"))?;

        match admit_rx.recv() {
            Ok(Ok(info)) => Ok((
                Self {
                    shared,
                    stream:None,
            join: Some(join),
                    delivered: 0,
                    draining: std::collections::VecDeque::with_capacity(PUBLICATION_SLOTS),
                },
                info,
            )),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err("60 Hz world thread terminated during admission".to_string())
            }
        }
    }

    /// Attach a recording or a reader while admission still holds the world paused.
    pub fn install_tape(&self, track: super::tape::Track) {
        self.shared.playback.store(matches!(track, super::tape::Track::Play(_)), Ordering::Release);
        *self.shared.tape.lock().unwrap() = Some(track);
        self.shared.tape_pending.store(true, Ordering::Release);
        self.shared.wake.notify_one();
    }

    pub fn is_playback(&self) -> bool { self.shared.playback.load(Ordering::Acquire) }
    pub fn playback_speed(&self, quarters: u32) { self.shared.speed.store(quarters.min(32), Ordering::Release); self.shared.wake.notify_one(); }
    pub fn fast_forward_to(&self, tick: u32) { self.shared.fast_until.store(tick, Ordering::Release); self.shared.wake.notify_one(); }

    /// Queue control for the world. During playback only its clock and lifetime are live.
    pub fn send(&self, msg: WorldMessage) {
        if self.stream.is_some() {return;}
        if self.is_playback() && !matches!(msg, WorldMessage::Pause(_) | WorldMessage::Suspend(_) | WorldMessage::Shutdown) { return; }
        let is_wake = matches!(
            msg,
            WorldMessage::Pause(false)
                | WorldMessage::Suspend(false)
                | WorldMessage::Spawn { .. }
                | WorldMessage::Respawn
                | WorldMessage::Spectate
                | WorldMessage::AcceptHero(_)
                | WorldMessage::ChangeUnit { .. }
                | WorldMessage::Shutdown
        );
        match self.shared.commands.lock() {
            Ok(mut guard) => guard.push(msg),
            Err(_) => self.shared.shutdown.store(true, Ordering::Release),
        }
        if is_wake {
            self.shared.wake.notify_all();
        }
    }

    /// Pauses or resumes the 60 Hz world thread. Says so once, when it changes.
    #[inline]
    pub fn set_paused(&self, paused: bool) {
        if self.shared.paused.swap(paused, Ordering::AcqRel) != paused {
            self.send(WorldMessage::Pause(paused));
        }
    }

    /// The Friendly Fire option, live as in the client build: says so once, when it changes.
    #[inline]
    pub fn set_friendly_fire(&self, on: bool) {
        if self.shared.friendly_fire.swap(on, Ordering::AcqRel) != on {
            self.send(WorldMessage::FriendlyFire(on));
        }
    }

    /// Suspends or resumes the world with the window's focus. Says so once, when it changes.
    #[inline]
    pub fn set_suspended(&self, suspended: bool) {
        if self.shared.suspended.swap(suspended, Ordering::AcqRel) != suspended {
            self.send(WorldMessage::Suspend(suspended));
        }
    }

    /// Drains all completed 60 Hz publications into `receiver` without blocking the renderer.
    ///
    /// Performs zero heap allocations: each consumed [`PublicationSlot`] is returned to
    /// the pre-allocated pool before `try_lock` releases.
    pub fn poll_publications(
        &mut self,
        receiver: &mut Receiver,
        now_ms: f64,
    ) -> Result<usize, String> {
        if let Some(player)=&mut self.stream {
            let delivered=player.poll(receiver,now_ms)?;
            self.shared.latest_tick_bits.store(player.tick().to_bits(),Ordering::Release);
            return Ok(delivered);
        }
        // Take everything queued at once and deliver it with the queue unlocked, so a
        // long backlog never holds up the world thread's next publication.
        match self.shared.publications.try_lock() {
            Ok(mut queue) => std::mem::swap(&mut queue.ready, &mut self.draining),
            Err(_) => return Ok(0),
        }
        let mut count = 0usize;
        let mut failed = None;
        for slot in self.draining.iter_mut() {
            if let Err(err) = Publication::new(&slot.block, &slot.bytes)
                .map_err(str::to_string)
                .and_then(|pub_view| pub_view.deliver(slot.client, receiver, now_ms))
            {
                failed = Some(err);
                break;
            }
            if let Some(history) = &mut receiver.space { history.publish(&mut slot.space); }
            receiver.mission_score = slot.mission_score;
            if let Some(view)=&slot.mission_view { view.copy_into(&mut receiver.mission_view); }
            receiver.infantry = slot.infantry;
            if let Some(contacts) = slot.contacts.as_deref() {
                **receiver.contacts.get_or_insert_with(Default::default) = *contacts;
            } else { receiver.contacts = None; }
            if let Some(powers) = slot.powers.as_deref() {
                powers.copy_into(&mut receiver.powers);
            } else { receiver.powers = None; }
            if let Some(hero_audio) = slot.hero_audio.as_deref() {
                **receiver.hero_audio.get_or_insert_with(Default::default) = *hero_audio;
            } else { receiver.hero_audio = None; }
            if let Some(view) = &mut receiver.infantry_view { view.publish(&receiver.own); }
            receiver.doors.publish(slot.tick, &slot.doors);
            deliver_world_anim_clocks(slot, receiver);
            self.delivered += 1;
            count += 1;
        }
        if let Ok(mut queue) = self.shared.publications.lock() {
            for slot in self.draining.drain(..) {
                queue.release_slot(slot);
            }
        }
        self.draining.clear();
        if let Some(err) = failed {
            return Err(err);
        }
        if let Ok(mut fault_guard) = self.shared.fault.try_lock() {
            if let Some(err) = fault_guard.take() {
                return Err(err);
            }
        }
        Ok(count)
    }

    /// Player commands the world thread has taken, refused, and taken late.
    pub fn command_counts(&self) -> [u64; 3] {
        [&self.shared.commands_taken, &self.shared.commands_refused, &self.shared.commands_late].map(|n| n.load(Ordering::Relaxed))
    }
    /// Whether the world is suspended (its window cannot be seen).
    pub fn is_suspended(&self) -> bool {
        self.shared.suspended.load(Ordering::Acquire)
    }

    /// Latest authoritative tick completed by the 60 Hz world thread.
    #[inline]
    pub fn latest_tick(&self) -> f64 {
        f64::from_bits(self.shared.latest_tick_bits.load(Ordering::Acquire))
    }

    /// Number of times the renderer blocked on the world thread (invariant: always `0`).
    #[inline]
    pub fn renderer_blocks(&self) -> u64 {
        self.shared.renderer_blocks.load(Ordering::Acquire)
    }

    /// Returns the 60 Hz world thread's tick-time distribution summary and host proof counts.
    pub fn tick_stats(&self) -> WorldTickStats {
        self.shared.tick_stats()
    }

    /// Whether the 60 Hz world thread is currently paused.
    #[inline]
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Takes and clears the latest post-change refusal reason from the world thread (non-blocking).
    pub fn take_change_refused(&self) -> Option<String> {
        self.shared.change_refused.try_lock().ok().and_then(|mut guard| guard.take())
    }

    /// Cleanly stops the 60 Hz world thread and joins it.
    pub fn shutdown(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.send(WorldMessage::Shutdown);
        self.shared.wake.notify_all();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WorldThread {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Main loop executed on the dedicated 60 Hz world thread.
fn run_world_loop<E: Engine>(mut runtime: Box<Runtime<E>>, shared: Arc<SharedState>) {
    let tick_duration = Duration::from_nanos(16_666_667);
    let mut next_deadline = Instant::now() + tick_duration;
    let mut paused = shared.paused.load(Ordering::Acquire);
    let mut suspended = shared.suspended.load(Ordering::Acquire);
    let mut spawn_reply_pending = false;
    let mut tape: Option<super::tape::Track> = None;

    'battle: loop {
        if shared.tape_pending.swap(false, Ordering::AcqRel) { tape = shared.tape.lock().ok().and_then(|mut t| t.take()); }
        let playing = matches!(tape, Some(super::tape::Track::Play(_)));
        let speed = shared.speed.load(Ordering::Acquire);
        let fast = playing && runtime.tick() < f64::from(shared.fast_until.load(Ordering::Acquire));
        let tick_duration = if playing && speed > 0 { Duration::from_secs_f64(4. / (60. * f64::from(speed))) } else { tick_duration };
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }

        // Take the lock for one message at a time: the render thread's send
        // waits on it. Every command goes into the world's mailbox under its
        // own tick stamp, as a remote player's does on a server; the tick
        // below takes the ones that are due. Prediction replays the same
        // stamps, so the two agree tick for tick.
        loop {
            let msg = match shared.commands.lock() {
                Ok(mut ring) => ring.pop(),
                Err(_) => None,
            };
            let msg = if let Some(msg) = msg {
                if let Some(track) = &mut tape {
                    if let Err(error) = track.record(runtime.tick() as u32 + 1, &msg) {
                        eprintln!("replay recording stopped: {error}"); tape = None;
                    }
                }
                Some(msg)
            } else if playing && !paused && !suspended && (speed != 0 || fast) {
                match tape.as_mut().unwrap().next(runtime.tick() as u32 + 1) {
                    Ok(msg) => msg,
                    Err(error) => { *shared.fault.lock().unwrap() = Some(error); break 'battle; }
                }
            } else { None };
            let Some(msg) = msg else { break };
            let done = match msg {
                WorldMessage::Step { command, look, flight, view_tick, fire_aim, flight_mode, infantry, pilot } => {
                    shared.commands_taken.fetch_add(1, Ordering::Relaxed);
                    if command.tick <= runtime.tick() {
                        shared.commands_late.fetch_add(1, Ordering::Relaxed);
                    }
                    let done = runtime.submit(&command, &look, &flight, view_tick, fire_aim, flight_mode).and_then(|()| {
                        if let Some(input) = infantry { runtime.infantry_input(command.sequence, input) } else { Ok(()) }
                    }).and_then(|()| {
                        if let Some(input) = pilot { runtime.pilot_input(command.sequence, input) } else { Ok(()) }
                    });
                    shared.commands_refused.store(runtime.refusals(), Ordering::Relaxed);
                    done
                }
                WorldMessage::Pause(p) => {
                    paused = p;
                    Ok(())
                }
                WorldMessage::Suspend(s) => {
                    suspended = s;
                    Ok(())
                }
                WorldMessage::Spawn {
                    team,
                    class_name,
                    post_name,
                } => {
                    spawn_reply_pending = true;
                    eprintln!("world spawn request: team={team} class={class_name} post={post_name}");
                    runtime.spawn_human(team, &class_name, &post_name)
                }
                WorldMessage::Respawn => runtime.respawn_human(),
                WorldMessage::Spectate => runtime.spectate_human(),
                WorldMessage::FriendlyFire(on) => runtime.set_friendly_fire(on),
                WorldMessage::FakeConsole(request) => runtime.fake_console(request).map(|_| ()),
                WorldMessage::DeclineHero(place) => runtime.decline_hero_offer(place),
                WorldMessage::AcceptHero(place) => runtime.accept_hero_offer(place),
                WorldMessage::ChangeUnit { team, class_name } => {
                    spawn_reply_pending = true;
                    match runtime.change_unit(team, &class_name) {
                        Ok(None) => Ok(()),
                        Ok(Some(reason)) => {
                            if let Ok(mut guard) = shared.change_refused.lock() {
                                *guard = Some(reason);
                            }
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                WorldMessage::Shutdown => {
                    shared.shutdown.store(true, Ordering::Release);
                    break 'battle;
                }
            };
            if let Err(err) = done {
                eprintln!("world message refused: {err}");
                if let Ok(mut fg) = shared.fault.lock() {
                    *fg = Some(err);
                }
                runtime.close();
                return;
            }
        }

        if paused || suspended || playing && (speed == 0 && !fast || tape.as_ref().is_some_and(|t| t.finished(runtime.tick() as u32))) {
            if let Ok(guard) = shared.commands.lock() {
                if !shared.shutdown.load(Ordering::Acquire) && guard.len == 0 {
                    let _ = shared.wake.wait_timeout(guard, Duration::from_millis(16));
                }
            }
            // The world resumes a whole tick after it is woken, with no debt.
            next_deadline = Instant::now() + tick_duration;
            continue;
        }

        let mut slot = match shared.publications.lock() {
            // The renderer is ten seconds behind (it stopped polling): wait for it,
            // with no tick debt, rather than queue without end.
            Ok(q) if q.full() => {
                drop(q);
                thread::sleep(Duration::from_millis(16));
                next_deadline = Instant::now() + tick_duration;
                continue;
            }
            Ok(mut q) => q.acquire_slot(),
            Err(_) => break,
        };
        let tick_start = Instant::now();
        let step_res = runtime.step_into_slot(&mut slot);
        let tick_elapsed_ns = tick_start.elapsed().as_nanos() as u64;
        shared.record_tick_ns(
            tick_elapsed_ns,
            runtime.host_counters(),
        );
        match step_res {
            Ok(tick) => {
                if let Some(track) = &mut tape {
                    if let Err(error) = track.checkpoint(tick as u32, &slot).and_then(|()|runtime.replay_image(tick as u32,track)) {
                        if playing { *shared.fault.lock().unwrap() = Some(error); break 'battle; }
                        eprintln!("replay recording stopped: {error}"); tape = None;
                    }
                }
                if runtime.ticks == 1 || spawn_reply_pending {
                    eprintln!("world publication: tick={} acknowledged={} generation={} team={}",
                        tick, runtime.own.ack_tick, runtime.own.generation, runtime.own.team);
                    spawn_reply_pending = false;
                }
                shared
                    .latest_tick_bits
                    .store(tick.to_bits(), Ordering::Release);
                if let Ok(mut q) = shared.publications.lock() {
                    q.publish_slot(slot);
                }
            }
            Err(err) => {
                if let Ok(mut q) = shared.publications.lock() {
                    q.release_slot(slot);
                }
                if let Ok(mut fg) = shared.fault.lock() {
                    *fg = Some(err);
                }
                break;
            }
        }

        // Ticks keep to a fixed 60 Hz timetable: one that ran late is followed
        // at once by the next, so the world does not drift behind the player's
        // own clock. Over eight ticks behind, the lost time is given up.
        let now = Instant::now();
        if next_deadline > now {
            thread::sleep(next_deadline - now);
        } else if now - next_deadline > tick_duration * 8 {
            next_deadline = now;
        }
        next_deadline += tick_duration;
        if fast { next_deadline = Instant::now(); }
    }
    if let Some(super::tape::Track::Record(writer)) = tape {
        if let Err(error) = writer.finish(runtime.tick() as u32) { eprintln!("replay save failed: {error}"); }
    }
    runtime.close();
}

/// A local battle's world animation clocks, from the world thread's slot to
/// the receiver the scene and the client's own collision read them from.
pub(crate) fn deliver_world_anim_clocks(slot: &PublicationSlot, receiver: &mut Receiver) {
    match (slot.world_anim_clocks.as_deref(), receiver.world_anim_clocks.as_mut()) {
        (Some(clocks), Some(held)) => {
            held.clear();
            held.extend_from_slice(clocks);
        }
        (Some(clocks), None) => receiver.world_anim_clocks = Some(clocks.to_vec()),
        (None, _) => receiver.world_anim_clocks = None,
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn fake_console_is_local_and_playback_refuses_live_commands() {
        let shared = Arc::new(SharedState::new());
        let world = WorldThread {
            shared: shared.clone(), stream: None, join: None, delivered: 0, draining: Default::default(),
        };
        let request = bfe_sim::units::infantry::fake_console::Request {
            life: [12, 34], health: true, ..Default::default()
        };
        world.set_paused(true);
        world.send(WorldMessage::FakeConsole(request));
        world.set_paused(false);
        {
            let mut ring = shared.commands.lock().unwrap();
            assert!(matches!(ring.pop(), Some(WorldMessage::Pause(true))));
            assert!(matches!(ring.pop(), Some(WorldMessage::FakeConsole(value)) if value == request));
            assert!(matches!(ring.pop(), Some(WorldMessage::Pause(false))));
        }
        shared.playback.store(true, Ordering::Release);
        world.send(WorldMessage::FakeConsole(request));
        assert!(shared.commands.lock().unwrap().pop().is_none());
    }

    // A render thread that misses four seconds of ticks still receives every one, in order.
    #[test]
    fn a_long_render_stall_drops_no_publication() {
        let mut queue = PublicationQueue::new();
        for tick in 1..=240 {
            let mut slot = queue.acquire_slot();
            slot.tick = tick as f64;
            queue.publish_slot(slot);
        }
        let mut seen = 0.;
        while let Some(slot) = queue.ready.pop_front() {
            seen += 1.;
            assert_eq!(slot.tick, seen);
            queue.release_slot(slot);
        }
        assert_eq!(seen, 240.);
        assert_eq!(queue.free.len(), PUBLICATION_SLOTS);
    }

    // A renderer that stops polling for good holds the queue at ten seconds; the world waits there.
    #[test]
    fn a_renderer_that_never_polls_bounds_the_queue() {
        let mut queue = PublicationQueue::new();
        let mut published = 0;
        for _ in 0..10_000 {
            if queue.full() { break; }
            let slot = queue.acquire_slot();
            queue.publish_slot(slot);
            published += 1;
        }
        assert_eq!(published, MAX_QUEUED_PUBLICATIONS);
        assert_eq!(queue.ready.len(), MAX_QUEUED_PUBLICATIONS);
        let slot = queue.ready.pop_front().unwrap();
        queue.release_slot(slot);
        assert!(!queue.full());
    }
}
