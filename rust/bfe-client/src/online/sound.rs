//! GameAudio facts feed the shared control runtime. One bounded producer and
//! the device callback exchange native command batches; the callback alone
//! owns Output, voice cursors, mixer timelines and partially consumed quanta.
use crate::local::space::instruments::ContactName;
use super::{receiver::Receiver, replay::Collision, sound_data::Prepared};
use audio::{output::Output, FRAMES};
use audio_control::{layout::*, runtime::Runtime, Collision as SoundCollision, Hit, Point};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use std::{
    cell::UnsafeCell,
    sync::{
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
};
const QUEUE: usize = 16;
const OWN: usize = bfe_presentation::network_layout::net_limits::SLOTS + 1;
const COMMANDS: usize = 65536;
const PLACEMENTS: usize = 16384;
// One slot carries commands and placements for a complete control boundary.
// PCM completions precede the commands which start those samples. Device
// callbacks alone own voice cursors, so neither the window nor the decoder
// can replace a sample while the callback is borrowing its previous bytes.
struct Batch {
    commands: Vec<f64>,
    placements: Vec<f64>,
    room: [f64; audio::reverb::PARAM_COUNT],
    mask: u32,
    // The master volume (masterVolume), applied at the output's master.
    volume: f32,
    samples: Vec<(usize, Option<super::stream_assets::Pcm>)>,
    // A new mix configuration for the device to install before this batch's
    // commands, and the one it replaced, handed back to be dropped here.
    config: Option<Box<Output>>,
    retired: Option<Box<Output>>,
    // The samples this batch's arrivals replaced (released or swapped for
    // their upscaled versions), handed back to be freed here, not on the
    // device thread.
    freed: Vec<audio::voices::Sample>,
}
// A stream completion writes at most a bind and a start command.
const READY_WORDS: usize = 5 + 8;
impl Batch {
    fn room_for_ready(&self) -> bool {
        self.commands.len() + READY_WORDS <= COMMANDS
    }
    fn new() -> Self {
        Self {
            commands: Vec::with_capacity(COMMANDS),
            placements: Vec::with_capacity(PLACEMENTS),
            room: [0.; audio::reverb::PARAM_COUNT],
            mask: 0,
            volume: 1.,
            samples: Vec::with_capacity(512),
            config: None,
            retired: None,
            freed: Vec::with_capacity(512),
        }
    }
}
struct Mailbox {
    slots: Box<[UnsafeCell<Batch>]>,
    read: AtomicUsize,
    write: AtomicUsize,
    clock: AtomicU64,
    peak: AtomicU32,
    // The longest device quantum (control batches and the render) since the
    // window last read it, in nanoseconds (bench telemetry).
    worst: AtomicU64,
}
// There is exactly one window producer and one device consumer. A release
// store publishes the complete slot; the matching acquire grants exclusive
// access until the consumer publishes its read cursor. Neither wraps into a
// slot whose previous contents are still borrowed by the other thread.
unsafe impl Sync for Mailbox {}
unsafe impl Send for Mailbox {}
impl Mailbox {
    fn new() -> Self {
        Self {
            slots: (0..QUEUE).map(|_| UnsafeCell::new(Batch::new())).collect::<Vec<_>>().into_boxed_slice(),
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            clock: AtomicU64::new(0),
            peak: AtomicU32::new(0),
            worst: AtomicU64::new(0),
        }
    }
    fn available(&self) -> bool {
        self.write.load(Ordering::Relaxed).wrapping_sub(self.read.load(Ordering::Acquire)) < QUEUE
    }
}
pub struct LiveOutput {
    output: Box<Output>,
    mail: Arc<Mailbox>,
    next: usize,
    volume: f32,
    /// Driven with no sound device behind it: nothing is heard, so nothing
    /// is mixed (Output::muted).
    pub headless: bool,
}
impl LiveOutput {
    // Output.process renders one fixed DSP quantum. Consume every published
    // control batch first, in order, then retain partially consumed samples
    // across callbacks of arbitrary device buffer length. A callback does not
    // advance the gameplay control runtime or ask a window thread for work.
    fn quantum(&mut self) {
        let began = std::time::Instant::now();
        let mut read = self.mail.read.load(Ordering::Relaxed);
        let write = self.mail.write.load(Ordering::Acquire);
        while read != write {
            let batch = unsafe { &mut *self.mail.slots[read % QUEUE].get() };
            if let Some(mut next) = batch.config.take() {
                // Settings changed: the new layout takes the live sources over;
                // the old one goes back to the window thread to be dropped.
                next.take_sources(&mut self.output);
                std::mem::swap(&mut self.output, &mut next);
                batch.retired = Some(next);
                // Coming back from silence the new chain starts at 0 too, so the
                // volume glides up as it does from any other level.
                if self.volume == 0. {
                    let now = self.output.frame as f64 / self.output.rate;
                    self.output.volume(0., 0., now, true);
                } else {
                    self.volume = f32::NAN;
                }
            }
            for (id, pcm) in batch.samples.drain(..) {
                if let Some(old) = self.output.voices.set_sample(id, pcm.map(|pcm| pcm.sample)) {
                    // The window reserved room for every arrival of the batch.
                    batch.freed.push(old);
                }
            }
            if let Some(master) = &mut self.output.master {
                if batch.mask != 0 {
                    master.room(&batch.room, batch.mask, false);
                }
            }
            // The master volume reaches the light mix (Classic stereo) and the
            // master chain alike, gliding over 50 ms as the sliders move.
            if batch.volume != self.volume {
                let first = self.volume.is_nan();
                let now = self.output.frame as f64 / self.output.rate;
                self.output.volume(batch.volume, if first { 0. } else { 0.05 }, now, first);
                self.volume = batch.volume;
            }
            self.output.commands[..batch.commands.len()].copy_from_slice(&batch.commands);
            self.output.apply(batch.commands.len());
            for row in batch.placements.chunks_exact(6) {
                let row: [f32; 6] = std::array::from_fn(|i| row[i] as f32);
                self.output.mixer.take(&row, false);
            }
            read = read.wrapping_add(1);
            self.mail.read.store(read, Ordering::Release);
        }
        self.output.muted = self.headless;
        self.output.process();
        self.mail.clock.store(self.output.frame, Ordering::Release);
        self.mail.worst.fetch_max(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.next = 0;
    }
    /// Fills interleaved device frames of `channels` channels. The output's
    /// own channels go to the device's in its order (crate::audio::order);
    /// device channels the layout lacks stay silent.
    pub fn fill<T: cpal::SizedSample + cpal::FromSample<f32>>(&mut self, data: &mut [T], channels: usize, status: &crate::audio::Status) {
        let mut peak = 0f32;
        let channels = channels.max(1);
        for frame in data.chunks_mut(channels) {
            if self.next == FRAMES {
                self.quantum();
                status.blocks.fetch_add(1, Ordering::Relaxed);
            }
            let have = self.output.channels;
            for (device, sample) in frame.iter_mut().enumerate() {
                let source = crate::audio::order(have, device);
                let value = if source < have { self.output.output[source * FRAMES + self.next] } else { 0. };
                peak = peak.max(value.abs());
                *sample = T::from_sample(value);
            }
            self.next += 1;
        }
        status.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        self.mail.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
}
struct Queries {
    collision: Collision,
    world: u32,
}
impl SoundCollision for Queries {
    fn cast(&mut self, from: Point, d: Point, far: f64) -> Option<Hit> {
        let ray = bfe_sim::collision::Ray { ox: from[0], oy: from[1], oz: from[2], dx: d[0], dy: d[1], dz: d[2] };
        self.collision.borrow_mut().ray_hit(self.world, ray, far, -1).map(|(code, h)| Hit {
            distance: h.distance,
            point: [h.px, h.py, h.pz],
            terrain: code == bfe_sim::collision::TERRAIN,
        })
    }
}
// GameAudio.update supplies observations to Runtime; it does not implement
// another mixer or sound policy. Class ids resolve while loading. Emitter
// slots retain explicit qualified lives, and the runtime detects changes in
// the resulting facts, including scope, charge, reload and engine transitions.
// One borrowed view covers every audible presentation kind; fields a kind
// doesn't carry keep their defaults, and unknown fields are skipped.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventInput<'a> {
    kind: &'a str,
    #[serde(default)]
    action: &'a str,
    #[serde(default)]
    owner_id: u32,
    #[serde(default)]
    owner_generation: u32,
    #[serde(default)]
    target_id: u32,
    #[serde(default)]
    target_generation: u32,
    #[serde(default)]
    weapon_id: usize,
    #[serde(default)]
    mount_id: u32,
    #[serde(default)]
    mount_generation: u32,
    #[serde(default)]
    seat: usize,
    #[serde(default)]
    channel: usize,
    #[serde(default)]
    position: Option<[f64; 3]>,
    #[serde(default)]
    repair: bool,
    #[serde(default)]
    definition_id: usize,
    #[serde(default, borrow)]
    property: std::borrow::Cow<'a, str>,
    #[serde(default = "positional")]
    positional: bool,
    #[serde(default = "no_building")]
    building: usize,
}
// attachPresentationCapture writes `positional: record.positional !== false`.
fn positional() -> bool {
    true
}
// Only a "serve" record names a building; no other kind may select one.
fn no_building() -> usize {
    usize::MAX
}
// The record kinds that make a sound.
const AUDIBLE: [&str; 9] = ["shot", "vo", "bounce", "pickup", "serve", "towAttach", "towRelease", "power", "contact"];
#[derive(Clone, Copy)]
struct Shot {
    owner_id: u32,
    owner_generation: u32,
    weapon_id: usize,
    channel: usize,
    position: Option<[f64; 3]>,
    repair: bool,
}
// A weapon whose barrels spin or loop while it fires (a 2005 chaingun: WarmUpSound and
// BarrelSound, no FireSound): its sound slot, owner, class hash, the audio time of its last
// round, and for the player's own gun the trigger's warm-up timer and whether it is rising.
#[derive(Clone, Copy)]
struct Spin {
    weapon: usize,
    owner: usize,
    class_hash: u32,
    shot: f64,
    timer: f64,
    winding: bool,
}
// How long after its last round a spinning weapon still counts as firing: rounds of a
// 0.05 s chaingun arrive in bunches of a frame or a network datagram.
const SPIN_FIRING: f64 = 0.2;
// A record whose unit this client did not know yet, kept as it arrived:
// the tick it stops being worth playing, and its payload.
#[derive(Clone, Copy)]
struct Held {
    expiry: f64,
    length: usize,
    bytes: [u8; PAYLOAD],
}
// presentationRecord refuses a payload over 900 bytes.
const PAYLOAD: usize = 900;
const HELD: usize = 64;
const MAX_SPACE_HULLS: usize = 256;
const MAX_SPACE_TURRETS: usize = 256;
const MAX_HERO_SABERS: usize = bfe_sim::units::infantry::hero_audio::MAX_HERO_SABERS;

#[derive(Clone, Copy, PartialEq, Eq)]
struct HeroSaberTrack {
    emitter: usize,
    slot: u32,
    generation: u32,
    weapon_hash: u32,
    state_hash: u32,
    lit_mask: u8,
    thrown: bool,
}
pub struct Sound {
    /// The weapons whose shot the player's own client plays at the trigger
    /// press, by registry id, and each weapon's registry id by its place in
    /// the battle's weapon list (lightning.rs Guns).
    pub ahead: (Vec<bool>, Vec<usize>),
    /// The player's volumes, 0 to 1: master, effects, ambience, music, voice,
    /// interface (applyVolumes and categoryVolume).
    pub volumes: [f64; 6],
    /// The window's fade between screens, 0 to 1, over the master volume (`set_fade`).
    fade: f64,
    /// The own body's feet above its origin as drawn (Replicas::own_feet).
    pub own_feet: [f64; 3],
    other_feet: Vec<[f64; 2]>,
    step_range: f64,
    /// Before a 2005 player's first deploy, the team the spawn screen has picked for them: the
    /// battle's music and voice-over are that team's, as the battle's own record of the player's
    /// team only follows at the deploy (BattleController::sync_music_team).
    pub choosing_team: Option<u8>,
    /// The music track last written to the log (`battle music:` lines).
    music_logged: Option<usize>,
    /// Every turret seat as drawn this frame (Hulls::sound_turrets).
    pub turret_seats: Vec<((u32, u32), usize, bool, f64, f64, f64, [f64; 3])>,
    // The client's replay ran for the player's own body this frame.
    replaying: bool,
    mounted_feedback: super::mounted_feedback::MountedFeedback,
    assets: super::stream_assets::Assets,
    pub decoded: u64,
    pub voice_decoded: u64,
    voice_segments: Vec<bool>,
    posts: Vec<(usize,[f64;post::STRIDE])>,
    post_counts: Vec<[f64; 16]>,
    post_building: Vec<bool>,
    runtime: Runtime,
    pending: Vec<Shot>,
    pending_effects: Vec<[f64; event::STRIDE]>,
    held: Vec<Held>,
    cosmetic: bfe_sim::wire::cosmetics::Compact,
    combat_classes: Vec<usize>,
    // A timed mine's fuse by wire definition id, and the item lives fed
    // to the audio scene last frame (their generations, by wire item id).
    item_timers: Vec<Option<f64>>,
    item_lives: Vec<Option<f64>>,
    item_fed: Vec<usize>,
    // A 2005 auto turret or recon droid gun's sound class, by round id.
    turret_fire: Vec<usize>,
    // Ids past the combat registry (deployed ones) sound only while the
    // server names this client's deployed paths (`deployed_ok`, each frame).
    combat_count: usize,
    deployed: Vec<String>,
    deployed_ok: bool,
    stations: Vec<(usize, [f64; 3], bool)>,
    // Whether each live building stands ("built"), as the server last said.
    built: Vec<bool>,
    // The mission voice-overs this battle has played.
    voices_heard: crate::local::mission_view::VoicesHeard,
    // Whether the 2005 mission view last showed the player outside the battlefield.
    outside: bool,
    pub event_counts: [u64; 28],
    pub foot_counts: [u64; 2],
    saber_state: Option<(u32, u32, u32, u8)>,
    saber_contact: u32,
    /// How many supply stations play their ambient loop now.
    pub station_loops: u64,
    pub bleed: [f64; 2],
    epoch: f64,
    mail: Arc<Mailbox>,
    pub output: Option<LiveOutput>,
    queries: Queries,
    actors: Vec<usize>,
    actor_limits: Vec<[f64; 3]>,
    weapons: Vec<usize>,
    prediction_weapons: Vec<([f64; weapon::STRIDE], usize)>,
    lives: Vec<Option<(f64, f64)>>,
    hero_lives: Vec<Option<(f64, f64, bool)>>,
    announced_hero_spawns: Vec<(f64, f64)>,
    announced_hero_defeats: Vec<(f64, f64)>,
    pilots: super::index::Index,
    own_weapons: [u32; 2],
    /// The 2005 target his own weapons had on the last frame (its source, id and life).
    own_target: Option<(TargetKind, u32, u32)>,
    spins: Vec<Spin>,
    reloads: Vec<(u32, u32)>,
    pub batches: u64,
    pub events: u64,
    // With the bench's fx key, a line for each explosion heard.
    trace_explosions: bool,
    pub refused: u64,
    last_clock: u64,
    // Game time of the frames that ran no control step (the device had not
    // moved), handed to the next step so delays and fades keep real time.
    carried: f64,
    music: Vec<[f64; music_slot::STRIDE]>,
    starts: [f64; 2],
    ui_paused: bool,
    ui_board: bool,
    // The audio settings in force and what they selected; the control
    // runtime's configuration count, which re-sends every placement.
    audio: super::sound_output::AudioSettings,
    rendering: super::sound_output::Rendering,
    configuration: f64,
    // A configuration built before the device took the output, or waiting
    // for the next batch.
    pending_config: Option<Box<Output>>,
    // The master volume last sent was 0: the device mixes nothing meanwhile.
    silent_sent: bool,
    // The reverb last sent, so a new configuration starts in the same room.
    room: [f64; audio::reverb::PARAM_COUNT],
    room_mask: u32,
    // The upscaled samples: waiting for Enhanced to be chosen, then loading.
    enhanced_items: Vec<super::enhanced_audio::Item>,
    enhanced_base: usize,
    enhanced_loading: Option<std::sync::mpsc::Receiver<super::enhanced_audio::Loaded>>,
    /// How many upscaled samples have arrived.
    pub enhanced_loaded: u64,
    headphones: Option<(std::sync::Arc<Vec<f32>>, usize)>,
    sound_names: Vec<String>,
    // The device generation the output was last resolved against.
    device_seen: u64,
    // The sub-level's spaces, the boxes that pick them, the dry default, and
    // the listener's space now (Classic's reverb).
    spaces: Vec<(f64, [f64; room::STRIDE])>,
    space_boxes: Vec<super::sound_data::SpaceBox>,
    // The water's surface for the footsteps' wading sound (minus infinity: no water).
    water_level: f64,
    // The water the battle's simulation does not know: shots ending under it are heard as splashes.
    shown_water: Option<bfe_sim::units::water::WaterState>,
    dry: (f64, [f64; room::STRIDE]),
    space: Option<usize>,
    space_set: bool,
    // Chatter records received, by property (bench telemetry).
    vo_asked: Vec<(String, u64)>,
    // 2005 space battle audio tracking (pre-allocated, zero steady-state heap allocations).
    space_tick: Option<u32>,
    /// The last shot heard of the player's own ship gun.
    own_ship_shot: super::ship_gun::Reports,
    reset_space: bool,
    space_hull_lives: Box<[Option<u32>; MAX_SPACE_HULLS]>,
    space_hull_tricks: Box<[bfe_sim::space::flight::SpaceTrick; MAX_SPACE_HULLS]>,
    space_ordnance_scratch: Vec<audio_control::swbf2::weapons::SpaceOrdnanceInput>,
    // 2005 hero power and saber audio tracking (player and bots, zero steady-state allocations).
    hero_power_seq: u32,
    hero_saber_tracks: [Option<HeroSaberTrack>; MAX_HERO_SABERS],
    hero_hold_scratch: Vec<audio_control::swbf2::powers::PowerHoldInput>,
    hero_throw_scratch: Vec<audio_control::swbf2::powers::SaberThrowInput>,
    // Wire-driven 2005 hero audio metadata and replicated display/throw state (used online when
    // `receiver.hero_audio` is `None`).
    swbf2_hero_classes: Vec<Option<super::sound_data::Swbf2HeroAudioClass>>,
    wire_displays: std::collections::HashMap<(u32, u32), bfe_sim::wire::melee::Display>,
    wire_throws: std::collections::HashMap<(u32, u32), (bfe_sim::wire::thrown::Throw, Option<bfe_sim::wire::thrown::Replay>)>,
    wire_active_throws: Vec<(u32, u32)>,
}
/// Whether a craft carries this soldier, a pilot who shows in it included.
fn crews_craft(receiver: &Receiver, id: (u32, u32)) -> bool {
    receiver.aboard_craft(id)
        || receiver.space.as_ref().and_then(|h| h.latest()).is_some_and(|f| f.hulls.iter().any(|hull| hull.pilot_unit == Some(id.0)))
}
impl Sound {
    pub fn new(prepared: Prepared, collision: Collision, world: u32) -> Self {
        let phase = &prepared.runtime.phase;
        let item_slots = phase.items.len();
        // Only pose remote bodies inside the range of the mission's footstep sounds.
        let step_range = phase.foley.iter()
            .flat_map(|row| [row[foley::LEFT], row[foley::RIGHT]])
            .filter_map(|id| phase.engine.sounds.get(audio_control::phase::index(id)))
            .map(|sound| sound.curve.mute.max(sound.curve.min))
            .fold(0., f64::max);
        let mail = Arc::new(Mailbox::new());
        let output = Some(LiveOutput { output: Box::new(prepared.output), mail: mail.clone(), next: FRAMES, volume: f32::NAN, headless: false });
        Self {
            ahead: Default::default(),
            volumes: [1.; 6],
            fade: 1.,
            own_feet: [f64::NAN; 3],
            other_feet: if phase.swbf2().is_some() { vec![[f64::NAN; 2]; OWN] } else { Vec::new() },
            step_range,
            choosing_team: None,
            music_logged: None,
            turret_seats: Vec::new(),
            replaying: false,
            mounted_feedback: Default::default(),
            assets: prepared.streams,
            decoded: 0,
            voice_decoded: 0,
            voice_segments: prepared.voice_segments,
            post_counts: vec![[0.; 16]; prepared.posts.len()],
            posts: prepared.posts,
            post_building: prepared.post_building,
            runtime: prepared.runtime,
            sound_names: prepared.sound_names,
            vo_asked: Vec::new(),
            pending: Vec::with_capacity(2048),
            pending_effects: Vec::with_capacity(2048),
            held: Vec::with_capacity(HELD),
            cosmetic: Default::default(),
            combat_classes: prepared.combat_classes,
            item_timers: prepared.item_timers,
            item_lives: vec![None; item_slots],
            item_fed: Vec::with_capacity(64),
            turret_fire: prepared.turret_fire,
            combat_count: prepared.combat_count,
            deployed: prepared.deployed,
            deployed_ok: false,
            built: vec![true; prepared.stations.len()],
            stations: prepared.stations,
            voices_heard: Default::default(),
            outside: false,
            event_counts: [0;28],
            foot_counts: [0;2],
            saber_state: None, saber_contact: 0,
            station_loops: 0,
            bleed: [0.;2],
            epoch: f64::NAN,
            mail,
            output,
            queries: Queries { collision, world },
            actors: prepared.actor_classes,
            actor_limits: prepared.actor_limits,
            weapons: prepared.weapon_classes,
            prediction_weapons: prepared.prediction_weapons,
            lives: vec![None; OWN + 1],
            hero_lives: vec![None; OWN + 1],
            announced_hero_spawns: Vec::with_capacity(64),
            announced_hero_defeats: Vec::with_capacity(64),
            pilots: super::index::Index::new(512),
            own_weapons: [0; 2],
            own_target: None,
            spins: Vec::with_capacity(audio_control::swbf2::vehicles::MAX_CHAINGUNS),
            reloads: Vec::with_capacity(32),
            batches: 0,
            events: 0,
            trace_explosions: crate::app::bench::fx().is_some(),
            refused: 0,
            last_clock: 0,
            carried: 0.,
            music: prepared.music,
            starts: [f64::NAN; 2],
            ui_paused: false,
            ui_board: false,
            // No settings yet: the first set_audio always builds and publishes the output in force.
            audio: super::sound_output::AudioSettings { output: String::new(), ..Default::default() },
            rendering: super::sound_output::Rendering {
                layout: "stereo", asked: "stereo", channels: 2, enhanced: false, light: false, hrtf: false, binaural: false, lfe: false,
            },
            device_seen: crate::audio::device_generation(),
            spaces: prepared.spaces,
            space_boxes: prepared.space_boxes,
            water_level: prepared.water_level,
            shown_water: prepared.shown_water,
            dry: (0., { let mut r = [0.; room::STRIDE]; r[room::ROOM_HF] = 1.; r[room::DECAY] = 1.; r[room::HF_RATIO] = 0.5; r[room::REFL_DELAY] = 0.02; r[room::REVERB_DELAY] = 0.04; r[room::DIFFUSION] = 1.; r[room::DENSITY] = 1.; r[room::HF_REFERENCE] = 5000.; r[room::MASK] = 1.; r }),
            space: None,
            space_set: false,
            configuration: 0.,
            pending_config: None,
            silent_sent: false,
            room: [0.; audio::reverb::PARAM_COUNT],
            room_mask: 0,
            enhanced_items: prepared.enhanced,
            enhanced_base: prepared.enhanced_base,
            enhanced_loading: None,
            enhanced_loaded: 0,
            headphones: prepared.headphones,
            space_tick: None,
            own_ship_shot: Default::default(),
            reset_space: false,
            space_hull_lives: Box::new([None; MAX_SPACE_HULLS]),
            space_hull_tricks: Box::new([bfe_sim::space::flight::SpaceTrick::None; MAX_SPACE_HULLS]),
            space_ordnance_scratch: Vec::with_capacity(
                audio_control::swbf2::weapons::MAX_SPACE_ORDNANCE_INPUTS,
            ),
            hero_power_seq: 0,
            hero_saber_tracks: [None; MAX_HERO_SABERS],
            hero_hold_scratch: Vec::with_capacity(
                audio_control::swbf2::powers::MAX_POWER_HOLDS,
            ),
            hero_throw_scratch: Vec::with_capacity(
                audio_control::swbf2::powers::MAX_SABER_THROWS,
            ),
            swbf2_hero_classes: prepared.swbf2_hero_classes,
            wire_displays: std::collections::HashMap::with_capacity(64),
            wire_throws: std::collections::HashMap::with_capacity(32),
            wire_active_throws: Vec::with_capacity(audio_control::swbf2::powers::MAX_SABER_THROWS),
        }
    }
    /// The player's audio settings (Settings > Audio). A change builds the new
    /// mix configuration here, off the device thread; the device installs it
    /// before the next batch, keeping every sound that plays.
    pub fn set_audio(&mut self, settings: &super::sound_output::AudioSettings) {
        let (default, widths) = crate::audio::device_channels();
        self.device_seen = crate::audio::device_generation();
        let wanted = super::sound_output::resolve(&settings.output, default, widths).name;
        if *settings == self.audio && wanted == self.rendering.layout {
            return;
        }
        self.configure(settings, default, widths);
    }
    // Builds the mix configuration for `settings` and hands it to the device.
    fn configure(&mut self, settings: &super::sound_output::AudioSettings, default: usize, widths: u32) {
        let room = (self.room_mask != 0).then_some((&self.room, self.room_mask));
        let (mut next, rendering) =
            super::sound_output::build_for_family(self.runtime.phase.family(), settings, default, widths, room, self.volumes[0].clamp(0., 1.) as f32,
                self.headphones.as_ref().map(|(filters, frames)| (filters.as_slice(), *frames)));
        crate::audio::want_channels(rendering.channels);
        if rendering.enhanced && self.enhanced_loading.is_none() && !self.enhanced_items.is_empty() {
            self.enhanced_loading =
                Some(super::enhanced_audio::load(std::mem::take(&mut self.enhanced_items), self.enhanced_base));
        }
        self.audio = settings.clone();
        self.rendering = rendering;
        self.configuration += 1.;
        if let Some(live) = &mut self.output {
            // Not yet playing: install it in place.
            next.take_sources(&mut live.output);
            *live.output = next;
        } else {
            self.pending_config = Some(Box::new(next));
        }
    }
    /// The output's layout and rendering in force.
    /// The bench telemetry's sound state: voices per category (playing, and heard of those),
    /// the engine's counters (heard, silent, started, stolen, dropped, culled), stream voices
    /// by sound name and category, the music stage and the track playing.
    pub fn bench(&self) -> serde_json::Value {
        let p = &self.runtime.phase;
        let e = &p.engine;
        let (mut live, mut heard) = ([0u32; 8], [0u32; 8]);
        for v in e.voices.iter().filter(|v| !v.done) {
            live[v.category.min(7)] += 1;
            heard[v.category.min(7)] += v.real as u32;
        }
        let name = |id: usize| self.sound_names.get(id).map_or("", String::as_str);
        let streams: Vec<_> = p.streams.census().map(|(sound, category)| serde_json::json!([name(sound), category])).collect();
        let track = p.director.tracks.iter().find(|t| t.playing()).map(|t| name(t.sound));
        // Heard placed voices past 4 m: how many, their mean occlusion, how many
        // more than half occluded, their mean distance; and the fastest radial
        // speed among heard ones (Doppler), with how many move over 5 m/s.
        let (mut n, mut occluded, mut over, mut far, mut fastest, mut moving, mut fastest_kind) = (0u32, 0., 0u32, 0., 0f64, 0u32, -1.);
        for v in e.voices.iter().filter(|v| !v.done && v.real && v.mode3d) {
            if v.distance > 4. {
                let o = v.occluded.unwrap_or(0.);
                n += 1;
                occluded += o;
                over += (o > 0.5) as u32;
                far += v.distance;
            }
            if v.radial.abs() < 172. {
                if v.radial.abs() > fastest {
                    fastest = v.radial.abs();
                    fastest_kind = v.category as f64;
                }
                moving += (v.radial.abs() > 5.) as u32;
            }
        }
        let occlusion = [n as f64, if n > 0 { occluded / n as f64 } else { 0. }, over as f64, if n > 0 { far / n as f64 } else { 0. }];
        let worst = self.mail.worst.swap(0, Ordering::Relaxed) as f64 / 1000.;
        // Weapon and effect voices as the mix sends them: sound name, emitter (OWN and OWN + 1 are
        // the player's own weapons), category, 3D, distance from the ear, level before the category
        // slider and the level sent, low-pass cutoff, occlusion, heard.
        let weapons: Vec<_> = e.voices.iter()
            .filter(|v| !v.done && v.category <= audio_control::engine::EXPLOSIONS)
            .map(|v| serde_json::json!([name(v.sound), if v.emitter == usize::MAX { -1. } else { v.emitter as f64 },
                v.category, v.mode3d as u8, (v.distance * 10.).round() / 10., v.audible, v.level_target.value(),
                v.cutoff.round(), (v.occluded.unwrap_or(0.) * 100.).round() / 100., v.real as u8]))
            .collect();
        let placed_foley: Vec<_> = e.voices.iter()
            .filter(|v| !v.done && v.category == audio_control::engine::FOLEY && v.emitter == usize::MAX)
            .map(|v| serde_json::json!([name(v.sound), v.mode3d as u8, (v.distance * 10.).round() / 10.,
                v.audible, v.level_target.value(), (v.pitch * 1000.).round() / 1000., v.real as u8]))
            .collect();
        serde_json::json!({ "live": live, "heard": heard, "stats": e.stats, "streams": streams,
            "stage": p.director.stage, "track": track, "worstUs": worst, "voAsked": self.vo_asked,
            "occlusion": occlusion, "doppler": [fastest, moving as f64, fastest_kind], "wv": weapons,
            "pv": placed_foley,
            "fires": self.event_counts[audio_control::layout::event_kind::FIRE],
            "space": p.swbf2().and_then(|s| s.ambience.current_space) })
    }
    pub fn rendering(&self) -> super::sound_output::Rendering {
        self.rendering
    }
    pub fn device_frames(&self) -> u64 {
        self.mail.clock.load(Ordering::Acquire)
    }
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.mail.peak.load(Ordering::Relaxed))
    }
    #[cfg(test)]
    pub(crate) fn advance_test_clock(&self, frames: u32) {
        self.mail.clock.fetch_add(u64::from(frames), Ordering::Release);
    }
    #[cfg(test)]
    pub(crate) fn test_voices(&self, sound: usize) -> impl Iterator<Item = &audio_control::engine::Voice> {
        self.runtime.phase.engine.voices.iter().filter(move |v| !v.done && v.sound == sound)
    }
    #[cfg(test)]
    pub(crate) fn drain_test_mailbox(&self) {
        let write = self.mail.write.load(Ordering::Acquire);
        self.mail.read.store(write, Ordering::Release);
    }
    #[cfg(test)]
    pub(crate) fn active_swbf2_sabers(&self) -> usize {
        self.hero_saber_tracks
            .iter()
            .flatten()
            .filter(|tr| {
                self.runtime
                    .phase
                    .swbf2()
                    .is_some_and(|sw| sw.sabers.blade_active(tr.emitter))
            })
            .count()
    }
    // Battle UI uses the same bounded event path as replicated effects.
    // Core-bank names and bus names resolve in the shared control runtime.
    pub fn interface(&mut self, name: &str) {
        self.ui_event(event_kind::INTERFACE, name, 0., 0.);
    }

    /// The map's thunder: heard everywhere alike, at the player's ambience volume.
    pub fn thunder(&mut self, name: &str) {
        self.ui_event(event_kind::INTERFACE, name, 1., 0.);
    }

    // The 2005 game answers every new target, picked or switched to, on foot and
    // in a craft, with one interface sound. Losing one is silent.
    fn target_sound(&mut self, receiver: &Receiver) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        let craft = receiver.space.as_ref().and_then(|history| history.latest()?.cockpit);
        let target = match craft {
            Some(cockpit) => cockpit.target.map(|t| (TargetKind::of(t.name), t.id, t.life)),
            None => receiver.own.power_lock.map(|(id, life)| (TargetKind::Marked, u32::from(id), life)),
        }
        .filter(|_| receiver.own.alive);
        if target.is_some() && target != self.own_target {
            self.interface("0x6a942216");
        }
        self.own_target = target;
    }

    fn fade_bus(&mut self, name: &str, value: f64, seconds: f64) {
        self.ui_event(event_kind::BUS_FADE, name, value, seconds);
    }

    pub fn set_board_open(&mut self, open: bool) {
        if open != self.ui_board {
            self.ui_board = open;
            if self.runtime.phase.family() == bfe_family::GameFamily::Swbf2 {
                self.fade_bus("0xb38617c5", if open { 0.5 } else { 1. }, 0.25);
            } else {
                self.fade_bus("ingame", if open { 0. } else { 1. }, 1.);
            }
        }
    }

    /// Narrow 2005 gameplay and script-host audio entry points. All methods are
    /// gated inside `Phase` on `GameFamily::Swbf2` and are no-ops in 2004 battles.
    pub fn swbf2_push_saber_event(&mut self, event: audio_control::swbf2::saber::SaberEvent) {
        self.runtime.phase.push_saber_event(event);
    }
    pub fn swbf2_push_vehicle_event(&mut self, event: audio_control::swbf2::vehicles::VehicleEvent) {
        self.runtime.phase.push_vehicle_event(event);
    }
    pub fn swbf2_push_door_event(&mut self, event: audio_control::swbf2::vehicles::DoorEvent) {
        self.runtime.phase.push_door_event(event);
    }
    pub fn swbf2_update_chaingun(&mut self, input: audio_control::swbf2::vehicles::ChaingunInput) {
        self.runtime.phase.update_chaingun(input);
    }
    pub fn swbf2_set_own_mount(&mut self, vehicle_class_hash: Option<u32>, first_person: bool) {
        self.runtime.phase.set_own_mount_swbf2(vehicle_class_hash, first_person);
    }
    pub fn swbf2_set_own_hero(&mut self, hero_class_hash: Option<u32>) {
        self.runtime.phase.set_own_hero_swbf2(hero_class_hash);
    }
    pub fn swbf2_set_building_alive(&mut self, instance_name_hash: u32, alive: bool) {
        self.runtime.phase.set_building_alive_swbf2(instance_name_hash, alive);
    }
    pub fn swbf2_set_doppler_factor(&mut self, factor: f64) {
        self.runtime.phase.set_doppler_factor(factor);
    }
    pub fn swbf2_scale_sound_parameter(
        &mut self,
        group_hash: u32,
        param: audio_control::swbf2::SoundParam,
        scale: f64,
    ) {
        self.runtime.phase.scale_sound_parameter(group_hash, param, scale);
    }
    pub fn swbf2_trigger_sound_region_enable(&mut self, region_hash: u32, enabled: bool) {
        self.runtime.phase.trigger_sound_region_enable(region_hash, enabled);
    }
    pub fn swbf2_enable_hero_music(&mut self, enabled: bool) {
        self.runtime.phase.enable_hero_music(enabled);
    }
    pub fn swbf2_enable_hero_vo(&mut self, enabled: bool) {
        self.runtime.phase.enable_hero_vo(enabled);
    }
    pub fn swbf2_set_mode_score_progress(&mut self, team1_remaining: f64, team2_remaining: f64) {
        self.runtime.phase.set_mode_score_progress(team1_remaining, team2_remaining);
    }
    pub fn swbf2_broadcast_voice_over(&mut self, sound_hash: u32, team_filter: u8) {
        self.runtime.phase.broadcast_voice_over(sound_hash, team_filter);
    }
    /// Plays the mission voice-overs of the view the battle's screens read that
    /// have not played yet, for a local world's mission and a server's alike.
    pub fn swbf2_mission_voices(&mut self, view: &crate::local::mission_view::Observation) {
        if let Some(target) = view.score.target.filter(|n| *n > 0) {
            let left = view.score.teams.map(|points| f64::from(target.saturating_sub(points)) / f64::from(target));
            self.swbf2_set_mode_score_progress(left[0], left[1]);
        } else if let Some(swbf2) = self.runtime.phase.swbf2_mut() {
            swbf2.director.mode_score_progress = None;
        }
        let mut heard = std::mem::take(&mut self.voices_heard);
        heard.take(view, |sound, team| {
            let filter = team.and_then(|team| u8::try_from(team).ok()).unwrap_or(0);
            self.swbf2_broadcast_voice_over(audio_control::swbf2::zero_hash(sound), filter);
        });
        self.voices_heard = heard;
        if view.leaving && !self.outside {
            self.leaving_battlefield();
        }
        self.outside = view.leaving;
    }
    pub fn swbf2_play_in_game_music(&mut self, sound_hash: u32) {
        self.runtime.phase.play_in_game_music(sound_hash);
    }
    pub fn swbf2_stop_in_game_music(&mut self, fade_s: f64) {
        self.runtime.phase.stop_in_game_music(fade_s);
    }
    pub fn swbf2_set_low_reinforcements_vo(
        &mut self,
        watched_team: usize,
        threshold: f64,
        sound_hash: u32,
        is_fraction: bool,
        listener_team: usize,
    ) {
        self.runtime
            .phase
            .set_low_reinforcements_vo(watched_team, threshold, sound_hash, is_fraction, listener_team);
    }
    pub fn swbf2_notify_hero_event(
        &mut self,
        hero_class_hash: u32,
        kind: audio_control::swbf2::director::HeroVoKind,
        position: Option<Point>,
    ) {
        self.runtime.phase.notify_hero_event(hero_class_hash, kind, position);
    }
    pub fn swbf2_play_vo_tag(
        &mut self,
        class_hash: u32,
        event_hash: u32,
        conditions: &[u32],
        position: Option<Point>,
        positional: bool,
    ) -> bool {
        self.runtime
            .phase
            .play_vo_tag(class_hash, event_hash, conditions, position, positional)
    }

    /// The window's fade between screens: the battle's sound goes down and comes up with the
    /// picture (1 full, 0 silent).
    pub fn set_fade(&mut self, level: f64) {
        self.fade = if level.is_finite() { level.clamp(0., 1.) } else { 1. };
    }

    /// The player has just gone outside the battlefield: his team's order to return
    /// (the mission's `SetOutOfBoundsVoiceOver`), once each time he goes out.
    pub fn leaving_battlefield(&mut self) {
        self.ui_event(event_kind::LEAVING, "", 0., 0.);
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused != self.ui_paused {
            self.ui_paused = paused;
            self.ui_event(event_kind::PAUSE, "", paused as u8 as f64, 0.);
        }
    }

    /// GameAudio.explosion: an explosion's SoundProperty at its point, by
    /// its combat definition (one-based).
    pub fn explosion(&mut self, definition: usize, position: [f64; 3]) {
        if !self.definition_known(definition) {
            return;
        }
        let class = self.combat_classes.get(definition).copied().filter(|&c| c != usize::MAX && definition != 0);
        if self.trace_explosions && class.is_none() {
            eprintln!("fx-sound explosion definition={definition} has no sound class");
        }
        let Some(class) = class else { return };
        if self.pending_effects.len() == self.pending_effects.capacity() {
            self.pending_effects.remove(0);
            self.refused += 1;
        }
        self.pending_effects.push(super::sound_events::placed(event_kind::EXPLOSION, class, position));
        self.events += 1;
        if self.trace_explosions {
            eprintln!("fx-sound explosion definition={definition} class={class} at={position:.1?}");
        }
    }

    /// Whether a wire definition id may be sounded: a combat one always, a
    /// deployed one only while the server names this client's deployed paths.
    fn definition_known(&self, definition: usize) -> bool {
        definition <= self.combat_count || self.deployed_ok
    }

    fn ui_event(&mut self, kind: usize, name: &str, value: f64, seconds: f64) {
        if self.pending_effects.len() == self.pending_effects.capacity() {
            self.refused += 1;
            return;
        }
        if std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
            let key = super::sound_data::hash(name);
            let resolved = match kind {
                event_kind::INTERFACE => self.runtime.phase.effects.iter()
                    .find(|(k, _)| *k == key).map_or_else(
                        || self.runtime.phase.named(key), |(_, id)| *id) != usize::MAX,
                event_kind::BUS_FADE => self.runtime.phase.bus_names.iter().any(|(k, _)| *k == key),
                _ => true,
            };
            eprintln!("battle audio UI: kind={kind} name={name} resolved={resolved} value={value} seconds={seconds}");
        }
        let mut row = [0.; event::STRIDE];
        row[event::KIND] = kind as f64;
        row[event::SOUND] = if self.runtime.phase.family() == bfe_family::GameFamily::Swbf2 {
            super::sound_data::key_hash(name) as f64
        } else {
            super::sound_data::hash(name) as f64
        };
        row[event::VALUE] = value;
        row[event::SECONDS] = seconds;
        self.pending_effects.push(row);
    }

    // presentEntityEvent "vo" hands Chatter.say the
    // speaker and the property. The line is the speaker's class sound for
    // that property; a hull speaks with its occupant's class. A speaker this
    // client doesn't know, or one whose class has no sounds, says nothing.
    // Only the local player's own line may be 2D; everyone else's is always
    // placed where it was said.
    fn chatter(&mut self, receiver: &Receiver, source: &EventInput) -> Option<[f64; event::STRIDE]> {
        if source.owner_id == 0 || source.property.is_empty() {
            return None;
        }
        let own = source.owner_id as f64 == receiver.own.id
            && source.owner_generation as f64 == receiver.own.generation;
        let class = if own {
            receiver.own.class
        } else {
            let row = unit(receiver, source.owner_id, source.owner_generation)?;
            let row = if row[r::KIND] == k::VEHICLE as f64 {
                receiver
                    .active()
                    .find(|p| {
                        p[r::SEAT_PRESENT] != 0.
                            && p[r::SEAT_INDEX] == 0.
                            && p[r::SEAT_VEHICLE_ID] == row[r::ID]
                            && p[r::SEAT_VEHICLE_GENERATION] == row[r::GENERATION]
                    })
                    .unwrap_or(row)
            } else {
                row
            };
            row[r::CLASS_ID] as usize
        };
        let class = registered(&self.actors, class).filter(|c| *c != usize::MAX)?;
        if self.runtime.phase.family() == bfe_family::GameFamily::Swbf2 {
            // The AI journal carries the event in the property field. It
            // supplies no target attributes, so only unconditional rules match.
            let event = audio_control::swbf2::zero_hash(&source.property);
            if self.runtime.phase.swbf2().and_then(|sw| sw.classes.get(class))
                .is_some_and(|cls| cls.vo_rules.iter().any(|rule| rule.event_hash == event))
            {
                self.runtime.phase.play_class_vo_tag(class, event, &[], source.position, !own || source.positional);
                return None;
            }
        }
        let key = super::sound_data::key_hash(&source.property);
        Some(super::sound_events::chatter(class, key, source.position, !own || source.positional))
    }

    // presentEntityEvent "bounce"/"pickup": GameAudio's bounce and pickup
    // handlers play the combat definition's class sound,
    // CollisionOtherSound or PowerupSound, where it happened. An unknown
    // definition or a missing point plays nothing.
    fn ordnance(&self, source: &EventInput) -> Option<[f64; event::STRIDE]> {
        let class = *self.combat_classes.get(source.definition_id).filter(|_| source.definition_id != 0)?;
        let kind = if source.kind == "bounce" {
            event_kind::BOUNCE
        } else {
            event_kind::POWERUP
        };
        Some(super::sound_events::placed(kind, class, source.position?))
    }

    // presentEntityEvent "serve": SceneSounds.served
    // plays the station's class PowerupSound at the station. The record
    // names it by its place among the live buildings.
    fn serve(&self, source: &EventInput) -> Option<[f64; event::STRIDE]> {
        let (class, position, _) = *self.stations.get(source.building)?;
        Some(super::sound_events::placed(event_kind::POWERUP, class, position))
    }

    // presentEntityEvent "towAttach"/"towRelease": GameAudio.towSound
    // plays the cable weapon's attach or release sound
    // at the hull, the snowspeeder's when the weapon's bank has none. The
    // browser finds the weapon among the hull's seats; the record's registry
    // id names the same weapon here.
    fn tow(&self, receiver: &Receiver, source: &EventInput) -> Option<[f64; event::STRIDE]> {
        let hull = unit(receiver, source.owner_id, source.owner_generation)
            .filter(|row| row[r::KIND] == k::VEHICLE as f64)?;
        let class = registered(&self.weapons, source.weapon_id)?;
        let kind = if source.kind == "towAttach" {
            event_kind::TOW_ATTACH
        } else {
            event_kind::TOW_RELEASE
        };
        let mut position = [0.; 3];
        position.copy_from_slice(&hull[r::POSITION..r::POSITION + 3]);
        Some(super::sound_events::placed(kind, class, position))
    }

    fn hero_class_for(
        &self,
        receiver: &Receiver,
        slot: u32,
        generation: u32,
    ) -> Option<&super::sound_data::Swbf2HeroAudioClass> {
        let class_id = if receiver.own.id == f64::from(slot)
            && receiver.own.generation == f64::from(generation)
        {
            receiver.own.class
        } else {
            unit(receiver, slot, generation)?[r::CLASS_ID] as usize
        };
        self.swbf2_hero_classes.get(class_id)?.as_ref()
    }

    fn hero_saber_weapon_for(&self, receiver: &Receiver, slot: u32, generation: u32) -> Option<u32> {
        self.hero_class_for(receiver, slot, generation)
            .map(|c| c.saber_weapon_hash)
            .filter(|&h| h != 0)
            .or_else(|| {
                self.hero_saber_tracks
                    .iter()
                    .flatten()
                    .find(|tr| tr.slot == slot && tr.generation == generation)
                    .map(|tr| tr.weapon_hash)
                    .filter(|&h| h != 0)
            })
    }

    fn swbf2_power_event(&mut self, receiver: &Receiver, source: &EventInput) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2
            || receiver.hero_audio.is_some()
        {
            return;
        }
        use audio_control::engine::NONE;
        use audio_control::swbf2::powers::{PowerAudioEvent, PowerAudioKind};
        let kind = match source.action {
            "cast" => PowerAudioKind::Cast,
            "hit" => PowerAudioKind::Hit,
            "thrown" => PowerAudioKind::Thrown,
            "blocked" => PowerAudioKind::Blocked,
            _ => return,
        };
        let emitter = resolve_hero_emitter(receiver, source.owner_id, source.owner_generation)
            .unwrap_or(NONE);
        let caster_pos = source
            .position
            .or_else(|| unit_position(receiver, source.owner_id, source.owner_generation))
            .unwrap_or([0.0; 3]);
        let target_pos = (source.target_id != 0)
            .then(|| unit_position(receiver, source.target_id, source.target_generation))
            .flatten();
        let target_weapon_hash = (source.target_id != 0)
            .then(|| self.hero_saber_weapon_for(receiver, source.target_id, source.target_generation))
            .flatten()
            .unwrap_or(0);
        let caster_key = (u64::from(source.owner_id) << 32) | u64::from(source.owner_generation);
        self.runtime.phase.push_power_event(PowerAudioEvent {
            caster_key,
            emitter,
            weapon_hash: source.weapon_id as u32,
            target_weapon_hash,
            kind,
            caster_pos,
            target_pos,
        });
    }

    fn swbf2_contact_event(&mut self, receiver: &Receiver, source: &EventInput) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2
            || receiver.contacts.is_some()
        {
            return;
        }
        use audio_control::engine::NONE;
        use audio_control::swbf2::saber::SaberEvent;
        let Some(position) = source.position else {
            return;
        };
        let weapon = source.weapon_id as u32;
        let cue = match source.action {
            "hit" | "throwHit" => {
                let attacker = (source.owner_id != 0)
                    .then(|| resolve_hero_emitter(receiver, source.owner_id, source.owner_generation))
                    .flatten()
                    .unwrap_or(NONE);
                let weapon_class_hash = if weapon != 0 {
                    weapon
                } else {
                    self.hero_saber_weapon_for(receiver, source.owner_id, source.owner_generation)
                        .unwrap_or(0)
                };
                SaberEvent::Hit { owner: attacker, weapon_class_hash, position }
            }
            "blocked" => {
                let defender = (source.target_id != 0)
                    .then(|| resolve_hero_emitter(receiver, source.target_id, source.target_generation))
                    .flatten()
                    .unwrap_or(NONE);
                let blade = (weapon != 0).then_some(weapon).or_else(|| {
                    self.hero_saber_weapon_for(receiver, source.target_id, source.target_generation)
                });
                if let Some(weapon_class_hash) = blade {
                    SaberEvent::Deflect { owner: defender, weapon_class_hash, position }
                } else {
                    SaberEvent::Block { owner: defender, sound_hash: 0, position }
                }
            }
            "deflected" => {
                let Some(weapon_class_hash) = (weapon != 0).then_some(weapon).or_else(|| {
                    self.hero_saber_weapon_for(receiver, source.target_id, source.target_generation)
                }) else {
                    return;
                };
                let defender = (source.target_id != 0)
                    .then(|| resolve_hero_emitter(receiver, source.target_id, source.target_generation))
                    .flatten()
                    .unwrap_or(NONE);
                SaberEvent::Deflect { owner: defender, weapon_class_hash, position }
            }
            _ => return,
        };
        self.swbf2_push_saber_event(cue);
    }

    // presentEntityEvent: `event.ownerId && (!u || u.generation !==
    // event.ownerGeneration)`. A record naming nobody is never waited for.
    // A 2005 power or contact event that already carries its world position
    // plays immediately even if its caster or thrower died on the same tick.
    fn known(&self, receiver: &Receiver, source: &EventInput) -> bool {
        if matches!(source.kind, "power" | "contact") && source.position.is_some() {
            return true;
        }
        source.owner_id == 0
            || (source.owner_id as f64 == receiver.own.id && source.owner_generation as f64 == receiver.own.generation)
            || unit(receiver, source.owner_id, source.owner_generation).is_some()
    }
    // presentEntityEvent's audible branches. "shot" waits for the emitter
    // rows of the next audio step; the others carry every fact they need and
    // join the scalar event queue in arrival order.
    fn audible(&mut self, receiver: &Receiver, source: &EventInput) {
        let event = match source.kind {
            "shot" => {
                // Heard already, at the trigger press (PredictedShots.fire).
                let own = source.owner_id as f64 == receiver.own.id && source.owner_generation as f64 == receiver.own.generation;
                if own && source.mount_id == 0 && self.replaying && !source.repair && self.ahead.0.get(source.weapon_id) == Some(&true) {
                    return;
                }
                if self.pending.len() == self.pending.capacity() {
                    self.pending.remove(0);
                    self.refused += 1;
                }
                self.pending.push(Shot {
                    owner_id: source.owner_id,
                    owner_generation: source.owner_generation,
                    weapon_id: source.weapon_id,
                    channel: source.channel,
                    position: source.position,
                    repair: source.repair,
                });
                self.events += 1;
                return;
            }
            "vo" => {
                match self.vo_asked.iter_mut().find(|(p, _)| *p == source.property) {
                    Some((_, n)) => *n += 1,
                    None => self.vo_asked.push((source.property.to_string(), 1)),
                }
                self.chatter(receiver, source)
            }
            "bounce" | "pickup" => self.ordnance(source),
            "serve" => self.serve(source),
            "towAttach" | "towRelease" => self.tow(receiver, source),
            "power" => {
                self.swbf2_power_event(receiver, source);
                return;
            }
            "contact" => {
                self.swbf2_contact_event(receiver, source);
                return;
            }
            // Another soldier starts a reload: the 2005 game plays his weapon's ReloadSound at him (its
            // reload routine has no own-player test). His gun is the one his snapshot row names.
            "weaponAction" => {
                let own = source.owner_id as f64 == receiver.own.id && source.owner_generation as f64 == receiver.own.generation;
                if source.action == "reload" && !own && self.reloads.len() < self.reloads.capacity()
                    && self.runtime.phase.family() == bfe_family::GameFamily::Swbf2
                {
                    self.reloads.push((source.owner_id, source.owner_generation));
                }
                return;
            }
            _ => None,
        };
        if let Some(event) = event {
            if self.pending_effects.len() == self.pending_effects.capacity() {
                self.pending_effects.remove(0);
                self.refused += 1;
            }
            self.pending_effects.push(event);
        }
    }

    /// The 2005 poses live in Characters, outside the 2004 replica slots.
    pub(crate) fn swbf2_feet(&mut self, receiver: &Receiver, listener: Point, mut characters: Option<&mut crate::characters::Characters>) {
        self.own_feet = [f64::NAN; 3];
        self.other_feet.fill([f64::NAN; 2]);
        let Some(chars) = characters.as_mut() else { return };
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        if receiver.own.alive && receiver.own.mount.is_none() {
            if let Some(heights) = chars.foot_heights(own) {
                self.own_feet[..2].copy_from_slice(&heights);
            }
        }
        for (slot, row) in receiver.active_slots() {
            if row[r::KIND] != k::SOLDIER as f64 || row[r::DEAD] != 0. || row[r::SEAT_PRESENT] != 0. || row[r::STATE] != 0. {
                continue;
            }
            let id = (row[r::ID] as u32, row[r::GENERATION] as u32);
            if id != own && !crews_craft(receiver, id) && (0..3).all(|i| (row[r::POSITION + i] - listener[i]).abs() <= self.step_range) {
                if let Some(feet) = self.other_feet.get_mut(slot) {
                    *feet = chars.foot_heights(id).unwrap_or([f64::NAN; 2]);
                }
            }
        }
    }

    pub fn frame(
        &mut self,
        receiver: &Receiver,
        listener: &[f64; 16],
        dt: f64,
        prediction: &super::replay::Replay,
        battle: ([f64; 4], bool, u8),
        hulls: &super::hulls::Hulls,
    ) {
        self.frame_inner(receiver, listener, dt, Some(prediction), battle, Some(hulls));
    }

    #[cfg(test)]
    pub(crate) fn frame_for_test(
        &mut self,
        receiver: &Receiver,
        listener: &[f64; 16],
        dt: f64,
        prediction: Option<&super::replay::Replay>,
        battle: ([f64; 4], bool, u8),
    ) {
        self.frame_inner(receiver, listener, dt, prediction, battle, None);
    }

    fn frame_inner(
        &mut self,
        receiver: &Receiver,
        listener: &[f64; 16],
        dt: f64,
        prediction: Option<&super::replay::Replay>,
        battle: ([f64; 4], bool, u8),
        hulls: Option<&super::hulls::Hulls>,
    ) {
        if self.output.is_some() {
            return;
        }
        self.deployed_ok = receiver.deployed_agrees(&self.deployed);
        // The device was opened again (another width, or a fallback after a
        // width it would not play): resolve the layout against it again.
        if crate::audio::device_generation() != self.device_seen && !self.audio.output.is_empty() {
            let settings = self.audio.clone();
            self.set_audio(&settings);
        }
        // Device time can stand still between two window frames. Retain
        // authoritative fire facts before that early return; the scene may
        // consume its packet journal while no audio quantum has elapsed.
        // A paused window keeps the newest bounded tail without reserving.
        if self.epoch != receiver.epoch {
            self.epoch = receiver.epoch;
            for id in self.item_fed.drain(..) {
                self.runtime.phase.items[id] = [0.; item::STRIDE];
                self.runtime.phase.item_state[id] = Default::default();
            }
            self.item_lives.fill(None);
            self.own_target = None;
            self.saber_contact = 0;
            self.hero_power_seq = 0;
            for slot in &mut self.hero_saber_tracks {
                if let Some(prev) = slot.take() {
                    self.runtime.phase.push_saber_event(
                        audio_control::swbf2::saber::SaberEvent::Extinguish {
                            owner: prev.emitter,
                            weapon_class_hash: prev.weapon_hash,
                        },
                    );
                }
            }
            if self.saber_state.take().is_some() {
                self.runtime.phase.push_saber_event(
                    audio_control::swbf2::saber::SaberEvent::Extinguish {
                        owner: OWN,
                        weapon_class_hash: 0,
                    },
                );
            }
            self.wire_displays.clear();
            self.wire_throws.clear();
            self.wire_active_throws.clear();
            if self.runtime.phase.family() == bfe_family::GameFamily::Swbf2 {
                let space_extra = if receiver.space.is_some() {
                    MAX_SPACE_HULLS + audio_control::swbf2::weapons::MAX_SPACE_ORDNANCE_LOOPS
                } else {
                    0
                };
                let hold_base = OWN + 1 + self.stations.len() + space_extra;
                let throw_base = hold_base + audio_control::swbf2::powers::MAX_POWER_HOLDS;
                self.runtime.phase.queue_power_holds(hold_base, &[]);
                self.runtime.phase.queue_saber_throws(throw_base, &[]);
                if let Some(swbf2) = self.runtime.phase.swbf2_mut() {
                    swbf2.director.own_hero_class = None;
                }
            }
            self.hero_lives.fill(None);
            self.announced_hero_spawns.clear();
            self.announced_hero_defeats.clear();
            self.reset_space |= self.space_tick.is_some();
            self.pending.clear();
            self.mounted_feedback = Default::default();
            self.pending_effects.clear();
            self.held.clear();
            for row in &mut self.post_counts {
                row.fill(0.);
            }
        }
        self.target_sound(receiver);
        if let Some(events) = receiver.contacts.as_deref() {
            use audio_control::engine::NONE;
            use audio_control::swbf2::saber::SaberEvent;
            use bfe_sim::units::infantry::contact::{Cause, Outcome};
            let hero_snap = receiver.hero_audio.as_deref();
            let lookup_blade = |tracks: &[Option<HeroSaberTrack>], slot: u32, generation: u32| -> Option<u32> {
                hero_snap
                    .and_then(|snap| {
                        snap.throws()
                            .find(|t| t.owner_slot == slot && t.owner_generation == generation)
                            .map(|t| t.saber_weapon)
                            .or_else(|| {
                                snap.sabers()
                                    .find(|s| s.owner_slot == slot && s.owner_generation == generation)
                                    .map(|s| s.weapon_hash)
                            })
                    })
                    .or_else(|| {
                        tracks
                            .iter()
                            .flatten()
                            .find(|tr| tr.slot == slot && tr.generation == generation)
                            .map(|tr| tr.weapon_hash)
                    })
                    .or_else(|| {
                        let is_own = receiver.own.alive
                            && slot == receiver.own.id as u32
                            && generation == receiver.own.generation as u32;
                        is_own
                            .then(|| receiver.infantry.and_then(|s| s.saber).map(|s| s.weapon_hash))
                            .flatten()
                    })
            };
            for e in events.since(self.saber_contact) {
                self.saber_contact = e.sequence;
                let position = e.point;
                let cue = match (e.cause, e.outcome) {
                    (Cause::Saber { weapon, .. }, Outcome::Hit) => {
                        let attacker = e
                            .source
                            .and_then(|src| resolve_hero_emitter(receiver, src.slot, src.generation))
                            .unwrap_or(NONE);
                        SaberEvent::Hit { owner: attacker, weapon_class_hash: weapon, position }
                    }
                    (Cause::Throw { .. }, Outcome::Hit) => {
                        let attacker = e
                            .source
                            .and_then(|src| resolve_hero_emitter(receiver, src.slot, src.generation))
                            .unwrap_or(NONE);
                        let weapon = e
                            .source
                            .and_then(|src| lookup_blade(&self.hero_saber_tracks, src.slot, src.generation))
                            .unwrap_or(0);
                        SaberEvent::Hit { owner: attacker, weapon_class_hash: weapon, position }
                    }
                    (_, Outcome::Blocked) => {
                        let defender = resolve_hero_emitter(receiver, e.target.slot, e.target.generation)
                            .unwrap_or(NONE);
                        if let Some(weapon_class_hash) =
                            lookup_blade(&self.hero_saber_tracks, e.target.slot, e.target.generation)
                        {
                            SaberEvent::Deflect { owner: defender, weapon_class_hash, position }
                        } else {
                            SaberEvent::Block { owner: defender, sound_hash: 0, position }
                        }
                    }
                    (_, Outcome::Deflected) => {
                        let Some(weapon_class_hash) =
                            lookup_blade(&self.hero_saber_tracks, e.target.slot, e.target.generation)
                        else {
                            continue;
                        };
                        let defender = resolve_hero_emitter(receiver, e.target.slot, e.target.generation)
                            .unwrap_or(NONE);
                        SaberEvent::Deflect { owner: defender, weapon_class_hash, position }
                    }
                    _ => continue,
                };
                self.swbf2_push_saber_event(cue);
            }
        }
        if receiver.hero_audio.is_none() {
            if let Some(sample) = receiver.infantry.filter(|s| receiver.own.alive && s.generation == receiver.own.generation) {
                if let Some(saber) = sample.saber {
                    use audio_control::swbf2::saber::SaberEvent;
                    let posture = prediction
                        .and_then(|p| p.body.as_ref())
                        .map_or(receiver.own.posture, |b| usize::from(b.posture as u8));
                    let air = prediction
                        .and_then(|p| p.body.as_ref())
                        .map_or(receiver.own.air, |b| b.air.map_or(0, |a| a as u8 + 1));
                    let idle = saber.state_hash == audio_control::swbf2::zero_hash("IDLE");
                    let global_on = saber.thrown.is_some()
                        || (receiver.own.mount.is_none()
                            && sample.tumble.is_none()
                            && air != 3
                            && (!idle || (posture != 1 && sample.roll.is_none())));
                    let lit_mask = if global_on { !sample.blades_off & 0x0f } else { 0 };
                    let next = (sample.id, sample.generation as u32, saber.state_hash, lit_mask);
                    if self.saber_state != Some(next) {
                        let prev = self.saber_state;
                        if prev.is_none_or(|p| p.0 != next.0 || p.1 != next.1 || p.3 != next.3) {
                            self.swbf2_push_saber_event(SaberEvent::SetBladeMask {
                                owner: OWN,
                                weapon_class_hash: saber.weapon_hash,
                                lit_mask,
                            });
                        }
                        if prev.is_none_or(|p| p.0 != next.0 || p.1 != next.1 || p.2 != next.2) {
                            self.swbf2_push_saber_event(SaberEvent::ComboState {
                                owner: OWN,
                                combo_hash: saber.combo_hash,
                                state_hash: saber.state_hash,
                            });
                        }
                        self.saber_state = Some(next);
                    }
                }
            } else if self.saber_state.take().is_some() {
                self.swbf2_push_saber_event(audio_control::swbf2::saber::SaberEvent::Extinguish {
                    owner: OWN, weapon_class_hash: 0,
                });
            }
        }
        // The player's own rounds fired in this frame's replay are heard now.
        self.replaying = prediction.is_some_and(|p| p.shots_ahead());
        let swbf2 = self.runtime.phase.family() == bfe_family::GameFamily::Swbf2;
        if let Some(prediction) = prediction {
            for shot in &prediction.shots {
                if shot.suppressed.get() { continue; }
                if let Some(recon) = shot.recon {
                    let class = self
                        .turret_fire
                        .get(recon.round)
                        .copied()
                        .filter(|&c| c != usize::MAX && self.definition_known(recon.round));
                    if let Some(class) = class {
                        if self.pending_effects.len() == self.pending_effects.capacity() {
                            self.pending_effects.remove(0);
                            self.refused += 1;
                        }
                        self.pending_effects.push(super::sound_events::placed(
                            event_kind::TURRET_FIRE,
                            class,
                            recon.origin,
                        ));
                    }
                    continue;
                }
                let weapon = self.ahead.1.get(shot.weapon).copied().unwrap_or(0);
                if self.ahead.0.get(weapon) == Some(&true) && self.pending.len() < self.pending.capacity() {
                    // A 2005 fire sound plays where the round leaves the gun, as the world fires it
                    // (the gun origin beside his head, the bolt's own origin), not at his feet.
                    let position = if let Some(seat) = shot.mount_key() {
                        self.mounted_feedback.remember(receiver.own.generation as u32, seat, weapon, shot.button as usize, shot.tick);
                        Some(shot.origin.get().unwrap_or(shot.position))
                    } else if swbf2 && !shot.walker {
                        let basis = bfe_presentation::aim::Basis::new::<bfe_presentation::cameras::math::V8>(
                            three::Vector3::new(shot.position[0], shot.position[1], shot.position[2]),
                            shot.aim[0],
                            shot.aim[1],
                            shot.posture,
                            shot.air,
                        );
                        Some([basis.origin.x, basis.origin.y, basis.origin.z])
                    } else {
                        None
                    };
                    self.pending.push(Shot {
                        owner_id: receiver.own.id as u32,
                        owner_generation: receiver.own.generation as u32,
                        weapon_id: weapon,
                        channel: shot.button as usize,
                        position,
                        repair: false,
                    });
                    self.events += 1;
                }
            }
        }
        // A stealth field switched on plays its weapon's fire sound at the soldier.
        if let Some(prediction) = prediction.filter(|_| swbf2) {
            let own = (receiver.own.id as u32, receiver.own.generation as u32);
            let others = receiver.active().filter(|row| row[r::KIND] == k::SOLDIER as f64)
                .map(|row| ((row[r::ID] as u32, row[r::GENERATION] as u32), row[r::CLASS_ID] as usize))
                .filter(|&(id, _)| id != own);
            for (id, class) in std::iter::once((own, receiver.own.class)).chain(others) {
                let Some(device) = prediction.stealth_cue(receiver, id, class) else { continue };
                if self.pending.len() == self.pending.capacity() { break; }
                self.pending.push(Shot {
                    owner_id: id.0,
                    owner_generation: id.1,
                    weapon_id: device.weapon,
                    channel: device.channel,
                    position: None,
                    repair: false,
                });
                self.events += 1;
            }
        }
        for field in receiver.publications.iter() {
            if swbf2 && field.row[r::KIND] == k::COMBAT as f64 && matches!(field.row[r::SCHEMA], 3. | 4.)
            {
                if let Some((hit, _)) = super::hud_feed::decode_for(
                    &field.bytes[..field.length], field.row[r::TICK], bfe_family::GameFamily::Swbf2,
                ) {
                    self.swbf2_combat_voice(receiver, hit, field.row[r::SCHEMA] == 4.);
                }
                continue;
            }
            // applyWorldSummary publishes post ownership before the audio
            // phase. A newly received first sample is initialization, not a
            // capture; subsequent changes feed the ordinary post sound/VO.
            if field.row[r::KIND] == k::SUMMARY as f64
                && field.row[r::SCHEMA] == 2.
                && field.length >= 23
            {
                apply_post_summary(
                    &mut self.posts,
                    &mut self.post_counts,
                    &self.post_building,
                    &mut self.pending_effects,
                    &field.bytes[..field.length],
                );
            }
            // applyWorldPresentation, schema 7: a building's state leads its
            // record, after its place among the live buildings. Only "built"
            // is alive (Building.alive).
            if field.row[r::KIND] == k::SUMMARY as f64 && field.row[r::SCHEMA] == 7. {
                use serde::de::IgnoredAny as Rest;
                type State<'a> = (usize, &'a str, Rest, Rest, Rest, Rest, Rest, Rest, Rest, Rest, Rest);
                if let Ok(state) = serde_json::from_slice::<State>(&field.bytes[..field.length]) {
                    if field.row[r::ID] == 200000. + state.0 as f64 {
                        if let Some(built) = self.built.get_mut(state.0) {
                            *built = state.1 == "built";
                        }
                    }
                }
            }
            // Online 2005 hero combat display (schema 517) and thrown saber (schema 518)
            // world fields feed saber hum/ignite/blade-mask/combo/choke/throw audio when no
            // local `HeroAudioSnapshot` side channel exists.
            if self.runtime.phase.family() == bfe_family::GameFamily::Swbf2
                && receiver.hero_audio.is_none()
                && field.row[r::KIND] == k::SUMMARY as f64
            {
                if field.row[r::SCHEMA] == bfe_sim::wire::melee::SCHEMA {
                    let slot = field.row[r::ID] - bfe_sim::wire::melee::ID_BASE;
                    if (0. ..f64::from(u16::MAX)).contains(&slot) && slot.fract() == 0. {
                        if let Some(display) =
                            bfe_sim::wire::melee::Display::decode(&field.bytes[..field.length])
                        {
                            let key = (slot as u32, field.row[r::GENERATION] as u32);
                            if display.is_empty() {
                                self.wire_displays.remove(&key);
                            } else {
                                self.wire_displays.insert(key, display);
                            }
                        }
                    }
                } else if field.row[r::SCHEMA] == bfe_sim::wire::thrown::SCHEMA {
                    let slot = field.row[r::ID] - bfe_sim::wire::thrown::ID_BASE;
                    if (0. ..f64::from(u16::MAX)).contains(&slot) && slot.fract() == 0. {
                        if let Some(throw) =
                            bfe_sim::wire::thrown::Throw::decode(&field.bytes[..field.length])
                        {
                            let key = (slot as u32, field.row[r::GENERATION] as u32);
                            match throw.launch {
                                Some(launch) => {
                                    let entry =
                                        self.wire_throws.entry(key).or_insert((throw, None));
                                    entry.0 = throw;
                                    let same = entry
                                        .1
                                        .as_ref()
                                        .is_some_and(|r| r.launch().tick == launch.tick);
                                    if !same {
                                        entry.1 =
                                            Some(bfe_sim::wire::thrown::Replay::new(launch));
                                    }
                                }
                                None => {
                                    self.wire_throws.remove(&key);
                                }
                            }
                        }
                    }
                }
            }
            // Both listeners hear a deployed gun at the bolt's origin. The
            // class-at-a-point event needs no soldier weapon or prediction.
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 1. && !self.turret_fire.is_empty()
                && bfe_sim::wire::cosmetics::decode_bolt_into(1., field.row[r::TICK], &field.bytes[..field.length], &mut self.cosmetic).is_ok()
            {
                let definition = self.cosmetic.definition as usize;
                // His own droid's round was heard at his trigger press.
                let key = (field.row[r::ID] as u32, field.row[r::GENERATION] as u32);
                let claimed = prediction.is_some_and(|p| p.recon_shots.answers(key));
                if !claimed {
                    let class = self.turret_fire.get(definition).copied().filter(|&c| c != usize::MAX && self.definition_known(definition));
                    if let (Some(class), Some(at)) = (class, self.cosmetic.view.position) {
                        if self.pending_effects.len() == self.pending_effects.capacity() {
                            self.pending_effects.remove(0);
                            self.refused += 1;
                        }
                        self.pending_effects.push(super::sound_events::placed(event_kind::TURRET_FIRE, class, at));
                    }
                }
            }
            // NetworkCombatViews dispatches the terminal's sound as well as
            // its visual effect. Retain it if the audio clock has not moved.
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 2. {
                if bfe_sim::wire::cosmetics::decode_bolt_into(
                    2.,
                    field.row[r::TICK],
                    &field.bytes[..field.length],
                    &mut self.cosmetic,
                )
                .is_ok()
                {
                    super::water::shot_end(self.shown_water.as_ref(), &mut self.cosmetic);
                    let definition = self.cosmetic.definition as usize;
                    if let Some(&class) = self
                        .combat_classes
                        .get(definition)
                        .filter(|&&c| c != usize::MAX && self.definition_known(definition))
                    {
                        if self.pending_effects.len() == self.pending_effects.capacity() {
                            self.pending_effects.remove(0);
                            self.refused += 1;
                        }
                        self.pending_effects
                            .push(super::sound_events::impact(&self.cosmetic, class));
                    }
                }
            }
            // Ordnance.explosion's emitSound("explosion"): a blast heard where
            // it went off (schema 5: definition, then its point).
            if field.row[r::KIND] == k::COMBAT as f64 && field.row[r::SCHEMA] == 5. && field.length == 33 {
                let b = &field.bytes[..33];
                let definition = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
                let position: [f64; 3] = std::array::from_fn(|i| f64::from_le_bytes(b[8 + i * 8..16 + i * 8].try_into().unwrap()));
                self.explosion(definition, position);
            }
            if field.row[r::KIND] != k::COMBAT as f64 || field.row[r::SCHEMA] != 8. {
                continue;
            }
            let bytes = &field.bytes[..field.length];
            let Ok(source) = serde_json::from_slice::<EventInput>(bytes) else {
                continue;
            };
            if source.kind == "shot" && source.owner_id as f64 == receiver.own.id
                && source.owner_generation as f64 == receiver.own.generation && !source.repair
                && source.mount_id != 0 && self.mounted_feedback.claim(
                    source.owner_generation, (source.mount_id, source.mount_generation, source.seat),
                    source.weapon_id, source.channel, field.row[r::TICK],
                )
            {
                continue;
            }
            // presentEntityEvent returns false for a record whose unit is
            // not known here yet, and CombatPresentation asks again until
            // the record's tick + 120. Keep the payload for those asks.
            if !self.known(receiver, &source) {
                if AUDIBLE.contains(&source.kind) && bytes.len() <= PAYLOAD {
                    if self.held.len() == HELD {
                        self.held.remove(0);
                        self.refused += 1;
                    }
                    let mut held = Held { expiry: field.row[r::TICK] + 120., length: bytes.len(), bytes: [0; PAYLOAD] };
                    held.bytes[..bytes.len()].copy_from_slice(bytes);
                    self.held.push(held);
                }
                continue;
            }
            self.audible(receiver, &source);
        }
        // The kept ones after the new ones, oldest first; each leaves once
        // its unit is known or its time is up. Taking the list out lends its
        // payloads while the events they name are queued; it keeps its
        // storage.
        let mut held = std::mem::take(&mut self.held);
        held.retain(|held| {
            let Ok(source) = serde_json::from_slice::<EventInput>(&held.bytes[..held.length]) else {
                return false;
            };
            if self.known(receiver, &source) {
                self.audible(receiver, &source);
                return false;
            }
            held.expiry >= receiver.latest
        });
        self.held = held;
        // Keep every displayed crossing even when the device has not consumed
        // another quantum yet. Do not run a second detector at audio cadence.
        if let Some(hulls) = hulls {
            hulls.foot_sounds(|identity, foot, count, point| {
                let Some((slot, _)) = receiver.active_slots().find(|(_, row)|
                    row[r::KIND] == k::VEHICLE as f64 &&
                    (row[r::ID] as u32, row[r::GENERATION] as u32) == identity) else { return; };
                let mut event = super::sound_events::placed(event_kind::HULL_FOOT, usize::MAX, point);
                event[event::OWNER] = (slot + 1) as f64;
                event[event::VALUE] = foot as f64;
                for _ in 0..count {
                    if self.pending_effects.len() < self.pending_effects.capacity() {
                        self.pending_effects.push(event);
                    } else { self.refused += 1; }
                }
            });
        }
        // Preserve control state while the device is stopped or its bounded
        // queue is full. Advancing it after dropping START would orphan a loop.
        let clock = self.mail.clock.load(Ordering::Acquire);
        // At most a quarter second carried, so a stall does not jump a fade.
        let dt = (self.carried + dt).min(0.25);
        if clock == self.last_clock {
            self.carried = dt;
            return;
        }
        self.last_clock = clock;
        if !self.mail.available() {
            self.carried = dt;
            self.refused += 1;
            return;
        }
        self.carried = 0.;
        // Device time governs scheduled sample starts and stream parts.
        // Game dt still governs the control phase's frame transitions. Using
        // window wall time for both clocks makes pause/resume schedule audio
        // in a quantum the callback has already consumed.
        let wall = self.mail.clock.load(Ordering::Acquire) as f64 / 48000.;
        // Back from silence (the master volume was 0, so the device mixed
        // nothing): a fresh mix configuration, so no reverb tail or limiter
        // state from before the silence plays; every sound carries on.
        let volume = self.volumes[0].clamp(0., 1.) as f32;
        if self.silent_sent && volume > 0. {
            let (default, widths) = crate::audio::device_channels();
            let settings = self.audio.clone();
            self.configure(&settings, default, widths);
        }
        self.silent_sent = volume == 0.;
        let runtime = &mut self.runtime;
        let starts = [battle.0[2], battle.0[3]];
        if starts != self.starts {
            self.starts = starts;
            runtime.phase.set_starting_tickets(starts[0], starts[1]);
            for row in &mut self.music {
                row[music_slot::START] =
                    starts[(row[music_slot::TEAM] as usize).saturating_sub(1).min(1)];
                runtime.input[..row.len()].copy_from_slice(row);
                runtime.import(import::MUSIC_SLOT, row.len());
            }
        }
        // Upscaled samples that have decoded: the control runtime may pick them
        // from this frame on; their PCM goes to the device in this batch.
        let mut arrived = Vec::new();
        if let Some(loading) = &self.enhanced_loading {
            for loaded in loading.try_iter().take(32) {
                let input = &mut runtime.input[..enhanced_sample::STRIDE];
                input[enhanced_sample::ID] = loaded.index as f64;
                input[enhanced_sample::RENDER_ID] = loaded.render_id as f64;
                input[enhanced_sample::DURATION] = loaded.pcm.frames as f64 / loaded.pcm.rate;
                input[enhanced_sample::RATE] = loaded.pcm.rate;
                input[enhanced_sample::SCALE] = 1.;
                input[enhanced_sample::AVAILABLE] = 1.;
                runtime.import(import::ENHANCED_SAMPLE, enhanced_sample::STRIDE);
                arrived.push((loaded.render_id, Some(loaded.pcm)));
                self.enhanced_loaded += 1;
            }
        }
        self.runtime.clear_output();
        // A device stall can span the epoch change. Send stops in the first
        // batch the device can actually accept, before observing new hulls.
        if self.reset_space {
            self.reset_space_audio();
        }
        let runtime = &mut self.runtime;
        // GameAudio.frame contributes settings and listener facts verbatim.
        // Native control retains voice ranking, attenuation, occlusion and
        // music selection; it receives no preselected voice or panning result.
        // The stock direct-join host currently uses its default audio settings.
        let mut frame = [0.; frame::STRIDE];
        frame[frame::DT] = dt;
        frame[frame::WALL_NOW] = wall;
        frame[frame::NOW] = wall;
        frame[frame::RATE] = 48000.;
        let rendering = self.rendering;
        frame[frame::ENHANCED] = rendering.enhanced as u8 as f64;
        frame[frame::LIGHT] = rendering.light as u8 as f64;
        frame[frame::HRTF] = rendering.hrtf as u8 as f64;
        frame[frame::BINAURAL] = rendering.binaural as u8 as f64;
        frame[frame::LFE] = rendering.lfe as u8 as f64;
        frame[frame::CONFIGURATION] = self.configuration;
        // The enhanced mode's rooms and occlusion cast rays through the
        // battle's own collision (Queries).
        frame[frame::COLLISION] = 1.;
        frame[frame::RUNNING] = 1.;
        frame[frame::MAX_VOICES] = 32.;
        frame[frame::VIRTUAL_VOICES] = 64.;
        frame[frame::PX..frame::PX + 3].copy_from_slice(&listener[12..15]);
        // The camera phase has already selected the final seat/eye frame.
        // Camera forward is its negative local Z, with its published up;
        // hull bank and vertical aim therefore reach the same listener frame.
        for axis in 0..3 {
            frame[frame::FX + axis] = -listener[8 + axis];
            frame[frame::UX + axis] = listener[4 + axis];
        }
        frame[frame::TEAM] = f64::from(self.choosing_team.unwrap_or(receiver.own.team));
        frame[frame::HUMAN] = 1.;
        for (at, volume) in [
            frame::EFFECTS_VOLUME,
            frame::AMBIENCE_VOLUME,
            frame::MUSIC_VOLUME,
            frame::VOICE_VOLUME,
            frame::INTERFACE_VOLUME,
        ]
        .into_iter()
        .zip(&self.volumes[1..])
        {
            frame[at] = volume.clamp(0., 1.);
        }
        frame[frame::CHANNELS] = rendering.channels as f64;
        frame[frame::WATER_LEVEL] = self.water_level;
        frame[frame::TICKETS1] = battle.0[0];
        frame[frame::TICKETS2] = battle.0[1];
        // Over: 1 the own team won, 2 it lost, 3 a draw (the 2005 director picks the end music by it).
        frame[frame::OVER] = match (battle.1, battle.2) {
            (false, _) => 0.,
            (true, 0) => 3.,
            (true, loser) if loser == receiver.own.team => 2.,
            _ => 1.,
        };
        frame[frame::BLEED1] = self.bleed[0];
        frame[frame::BLEED2] = self.bleed[1];
        // Stable receiver storage slots are native emitter ids. Wire ids and
        // generations remain facts, so sparse births cannot shift a listener.
        frame[frame::OWN] = OWN as f64;
        runtime.phase.frame.copy_from_slice(&frame);
        runtime.events.clear();
        for event in self.pending_effects.drain(..) {
            if runtime.events.len() + 1 < runtime.events.capacity() {
                runtime.events.push(event);
            } else {
                self.refused += 1;
            }
        }
        for (slot, (_, row)) in self.posts.iter().enumerate() {
            if slot < runtime.phase.posts.len() {
                runtime.phase.posts[slot] = *row;
                runtime.phase.post_counts[slot] = self.post_counts[slot];
            }
        }
        runtime.phase.post_count = self.posts.len().min(runtime.phase.posts.len());
        // Timed mines tick in the audio scene: feed it the live items.
        feed_item_timers(
            &mut runtime.phase.items,
            &mut runtime.phase.item_state,
            &mut runtime.phase.item_count,
            receiver.active().filter(|row| row[r::KIND] == k::ITEM as f64),
            &ItemFuses {
                classes: &self.combat_classes,
                timers: &self.item_timers,
                combat_count: self.combat_count,
                deployed_ok: self.deployed_ok,
            },
            &mut self.item_lives,
            &mut self.item_fed,
        );
        let mut seen = [false; OWN + 1];
        // Build the current pilot relation once. Looking through every unit
        // for every hull turns this frame into O(vehicles * actors), despite
        // the shared lease already naming both qualified endpoints.
        // Rebuilding this fixed index retains all allocated storage.
        self.pilots.clear();
        for p in receiver.active() {
            if p[r::SEAT_PRESENT] != 0. && p[r::SEAT_INDEX] == 0. {
                self.pilots.insert(
                    (
                        p[r::SEAT_VEHICLE_ID] as u32,
                        p[r::SEAT_VEHICLE_GENERATION] as u32,
                    ),
                    1,
                );
            }
        }
        if let Some((id, generation, 0)) = receiver.own.mount {
            self.pilots.insert((id, generation), 1);
        }

        // Turrets not seen this frame (their hull gone or not drawn) are silent.
        let count = runtime.phase.turret_count;
        for t in &mut runtime.phase.turrets[..count] {
            t[turret::PRESENT] = 0.;
        }
        for (slot, row) in receiver.active_slots() {
            if row[r::ID] == receiver.own.id && row[r::GENERATION] == receiver.own.generation {
                continue;
            }
            let id = slot + 1;
            if id >= self.lives.len() {
                continue;
            }
            let kind = row[r::KIND] as u32;
            if kind != k::SOLDIER && kind != k::DROIDEKA && kind != k::VEHICLE {
                continue;
            }
            // Receiver slots are reusable storage, not audio identities.
            // Retire a previous generation before overwriting its position so
            // followed one-shots freeze at their old source. Runtime then
            // resets edge histories when this slot becomes present again.
            let life = (row[r::ID], row[r::GENERATION]);
            if self.lives[id] != Some(life) {
                retire(&mut runtime.phase, id);
                self.lives[id] = Some(life);
            }
            seen[id] = true;
            let mut emitter_row = [0.; emitter::STRIDE];
            let e = &mut emitter_row;
            e[emitter::ID] = id as f64;
            e[emitter::KIND] = if kind == k::VEHICLE {
                3.
            } else if kind == k::DROIDEKA {
                2.
            } else {
                1.
            };
            e[emitter::CLASS] = self
                .actors
                .get((row[r::CLASS_ID] as usize).wrapping_sub(1))
                .copied()
                .filter(|i| *i != usize::MAX)
                .map_or(-1., |i| i as f64);
            e[emitter::X..emitter::X + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
            e[emitter::VX..emitter::VX + 3].copy_from_slice(&row[r::VELOCITY..r::VELOCITY + 3]);
            e[emitter::HEALTH] = row[r::HEALTH];
            let limits = self
                .actor_limits
                .get(row[r::CLASS_ID] as usize)
                .copied()
                .unwrap_or([300., 9., 0.]);
            e[emitter::MAX_HEALTH] = limits[0];
            e[emitter::SPEED_LIMIT] = limits[1];
            e[emitter::FLYING] = limits[2];
            e[emitter::FLIGHT] = row[r::STATE];
            e[emitter::PILOTED] = self
                .pilots
                .get(&(row[r::ID] as u32, row[r::GENERATION] as u32))
                .is_some() as u8 as f64;
            e[emitter::ALIVE] = (row[r::DEAD] == 0.) as u8 as f64;
            e[emitter::GENERATION] = row[r::GENERATION];
            e[emitter::AIR] = row[r::STATE];
            e[emitter::POSTURE] = row[r::POSTURE];
            let unit = (row[r::ID] as u32, row[r::GENERATION] as u32);
            if let Some(heights) = self.other_feet.get(slot) {
                // A craft's crew names no seat in its records, and moves at the craft's speed.
                e[emitter::MOUNTED] = (row[r::SEAT_PRESENT] != 0. || crews_craft(receiver, unit)) as u8 as f64;
                e[emitter::GROUNDED] = (row[r::STATE] == 0.) as u8 as f64;
                e[emitter::FOOT0] = e[emitter::Y] + heights[0];
                e[emitter::FOOT1] = e[emitter::Y] + heights[1];
            }
            // Its turret seats (VehicleSounds.updateTurrets), the hull's class
            // sounding them; PitchRate is taken as the default 1 rad/s.
            for &(_, turret_id, held, yaw, pitch, top, point) in self.turret_seats.iter().filter(|t| t.0 == unit) {
                if turret_id >= runtime.phase.turrets.len() {
                    continue;
                }
                let t = &mut runtime.phase.turrets[turret_id];
                let fresh = t[turret::PRESENT] == 0. && t[turret::OWNER] != id as f64;
                t[turret::ID] = turret_id as f64;
                t[turret::CLASS] = e[emitter::CLASS];
                t[turret::OWNER] = id as f64;
                t[turret::X..turret::X + 3].copy_from_slice(&point);
                t[turret::HELD] = held as u8 as f64;
                t[turret::ALIVE] = e[emitter::ALIVE];
                t[turret::YAW] = yaw;
                t[turret::PITCH] = pitch;
                t[turret::YAW_TOP] = top;
                t[turret::PITCH_TOP] = 1.;
                t[turret::PRESENT] = 1.;
                if fresh {
                    runtime.phase.turret_state[turret_id] = Default::default();
                }
                runtime.phase.turret_count = runtime.phase.turret_count.max(turret_id + 1);
            }
            if let Some(event) =
                super::sound_events::damage(&runtime.phase.emitters[id], &emitter_row, false)
            {
                if runtime.events.len() + 1 < runtime.events.capacity() {
                    runtime.events.push(event);
                } else {
                    self.refused += 1;
                }
            }
            runtime.phase.observe_emitter(&emitter_row);
            let class = self
                .weapons
                .get((row[r::WEAPON] as usize).wrapping_sub(1))
                .copied()
                .filter(|i| *i != usize::MAX)
                .map_or(-1., |i| i as f64);
            let mut weapon_row = [0.; weapon::STRIDE];
            let w = &mut weapon_row;
            w[weapon::ID] = id as f64;
            w[weapon::OWNER] = id as f64;
            w[weapon::CLASS] = class;
            w[weapon::SELECTED] = 1.;
            runtime.phase.observe_weapon(&weapon_row);
        }
        // Own bodies need not be replicated back to their player. The own
        // checkpoint supplies that emitter; reliable shot records supply fire.
        let life = (receiver.own.id, receiver.own.generation);
        if self.lives[OWN] != Some(life) {
            retire(&mut runtime.phase, OWN);
            self.lives[OWN] = Some(life);
        }
        seen[OWN] = true;
        let mut own_row = [0.; emitter::STRIDE];
        let own = &mut own_row;
        own[emitter::ID] = OWN as f64;
        // A droideka's own sounds (legs, roll, shield) are PlayerSounds.updateDroideka's.
        own[emitter::KIND] = if receiver.own.walker { 2. } else { 1. };
        own[emitter::CLASS] = self
            .actors
            .get(receiver.own.class.wrapping_sub(1))
            .copied()
            .filter(|i| *i != usize::MAX)
            .map_or(-1., |i| i as f64);
        own[emitter::X..emitter::X + 3].copy_from_slice(&own_emitter_position(receiver, prediction));
        own[emitter::ALIVE] = receiver.own.alive as u8 as f64;
        own[emitter::GENERATION] = receiver.own.generation;
        own[emitter::HEALTH] = receiver.own.health;
        own[emitter::MAX_HEALTH] = self
            .actor_limits
            .get(receiver.own.class)
            .map_or(300., |v| v[0]);
        own[emitter::MOUNTED] = receiver.own.mount.is_some() as u8 as f64;
        // PlayerSounds.updateMoves and updateFeet: the body's state, as
        // predicted when it is. Air as the player sounds know it: 1 jumping,
        // 2 thrown down, 3 on a jetpack, 4 falling.
        let air = |code: u8| [0., 1., 4., 2., 3.].get(code as usize).copied().unwrap_or(0.);
        if let Some(body) = prediction.and_then(|p| p.body.as_ref()) {
            own[emitter::VX..emitter::VX + 3].copy_from_slice(&body.velocity);
            own[emitter::AIR] = air(body.air.map_or(0, |a| a as u8 + 1));
            own[emitter::POSTURE] = body.posture as u8 as f64;
            own[emitter::DIVE] = (body.dive != 0.) as u8 as f64;
            own[emitter::GROUNDED] = body.grounded as u8 as f64;
        } else {
            own[emitter::VX..emitter::VX + 3].copy_from_slice(&receiver.own.velocity);
            own[emitter::AIR] = air(receiver.own.air);
            own[emitter::POSTURE] = receiver.own.posture as f64;
            own[emitter::DIVE] = (receiver.own.dive != 0.) as u8 as f64;
            own[emitter::GROUNDED] = (receiver.own.air == 0) as u8 as f64;
        }
        // As world heights over the emitter's own origin (the drawn body's
        // bones measured from the drawn body, so smoothing cannot shift them).
        for (k, foot) in self.own_feet.iter().enumerate() {
            own[emitter::FOOT0 + k] = own[emitter::Y] + foot;
        }
        own[emitter::MODE] = receiver.own.walker_mode as f64;
        // The shield going up plays its weapon's FireSound: the class of the
        // droideka's second-trigger weapon, while the shield is on.
        own[emitter::SHIELD] = if receiver.own.walker && receiver.own.shield_on {
            self.prediction_weapons.get(self.own_weapons[1].saturating_sub(1) as usize).map_or(0., |(row, _)| row[weapon::CLASS])
        } else {
            0.
        };
        own[emitter::ZOOM_STEP] = receiver.own.zoom_step as f64;
        own[emitter::ZOOM] = receiver.own.zoom.max(1.);
        own[emitter::FIRST_PERSON] = 1.;
        if let Some(event) =
            super::sound_events::damage(&runtime.phase.emitters[OWN], &own_row, true)
        {
            if runtime.events.len() + 1 < runtime.events.capacity() {
                runtime.events.push(event);
            } else {
                self.refused += 1;
            }
        }
        runtime.phase.observe_emitter(&own_row);
        if let Some(history) = &receiver.space {
            let space = prediction.and_then(|p| p.space.as_deref());
            let own = history.sample(receiver.clock.shown)
                .and_then(|(frame, alpha)| space?.gun.placed(space?.override_pose.as_ref(), frame, alpha));
            self.sync_space(history, receiver.clock.shown, own);
        }
        if receiver.hero_audio.is_some() {
            self.sync_hero_audio(receiver);
        } else if receiver.infantry.is_none()
            && self.runtime.phase.family() == bfe_family::GameFamily::Swbf2
        {
            self.sync_hero_audio_wire(receiver, prediction);
        }
        let own_pos = [own_row[emitter::X], own_row[emitter::Y], own_row[emitter::Z]];
        self.sync_swbf2_hero_presence(receiver, own_pos);
        let runtime = &mut self.runtime;
        // SceneSounds.updateStations: every supply station is an emitter the
        // shared scene keeps humming with its class AmbientSound while it
        // stands, and silences when it is destroyed. They sit past the
        // bodies' slots and never change place.
        for (index, (class, position, station)) in self.stations.iter().enumerate() {
            if !station || *class == usize::MAX {
                continue;
            }
            let mut row = [0.; emitter::STRIDE];
            row[emitter::ID] = (OWN + 1 + index) as f64;
            row[emitter::KIND] = audio_control::layout::emitter_kind::STATION as f64;
            row[emitter::CLASS] = *class as f64;
            row[emitter::X..emitter::X + 3].copy_from_slice(position);
            row[emitter::ALIVE] = self.built[index] as u8 as f64;
            runtime.phase.observe_emitter(&row);
        }
        for (id, present) in seen.into_iter().enumerate().skip(1) {
            if !present && self.lives[id].take().is_some() {
                retire(&mut runtime.phase, id);
            }
        }
        // captureWeapon observes the completed prediction result. It must not
        // run weapon ticking again to obtain reload or heat facts. Definition
        // metadata was admitted in the same id order as ClientPrediction;
        // only selected channel state is needed by PlayerSounds here.
        let mut counts = [0usize; 2];
        let mut selected_present = [false; 2];
        let selected = prediction.map_or([0.; 2], |p| p.selected());
        runtime.phase.emitters[OWN][emitter::SELECTED0] = -1.;
        runtime.phase.emitters[OWN][emitter::SELECTED1] = -1.;
        for spin in self.spins.iter_mut().filter(|s| s.owner == OWN) {
            spin.winding = false;
        }
        if let Some(prediction) = prediction {
            for state in prediction.weapons() {
                let Some((metadata, channel)) = self
                    .prediction_weapons
                    .get(state.def.0.saturating_sub(1) as usize)
                else {
                    continue;
                };
                let channel = (*channel).min(1);
                let ordinal = counts[channel];
                counts[channel] += 1;
                if ordinal as f64 != selected[channel] {
                    continue;
                }
                let id = OWN + channel;
                selected_present[channel] = true;
                // These are selected-weapon slots, not permanent weapon objects.
                // Retire the previous binding before a new gun takes its edge
                // history, including when a seat weapon replaces an infantry gun.
                if self.own_weapons[channel] != state.def.0 {
                    retire_weapon(&mut runtime.phase, id);
                    self.own_weapons[channel] = state.def.0;
                }
                let mut row = *metadata;
                row[weapon::ID] = id as f64;
                row[weapon::OWNER] = OWN as f64;
                row[weapon::SELECTED] = (1 << channel) as f64;
                row[weapon::ORDINAL] = ordinal as f64;
                row[weapon::RELOADING] = (state.reload_left > 0.) as u8 as f64;
                row[weapon::OVERHEATED] = state.overheated as u8 as f64;
                row[weapon::CHARGING] = state.charging as u8 as f64;
                row[weapon::FIRING] = state.firing as u8 as f64;
                row[weapon::HEAT] = if state.overheated { state.heat } else { 0. };
                row[weapon::HELD] = if state.charging { state.held } else { 0. };
                if let Some(held) = lock_tone(row[weapon::LOCK_TIME], &state) {
                    row[weapon::CHARGING] = 1.;
                    row[weapon::HELD] = held;
                    row[weapon::MAX_PRESSED] = row[weapon::LOCK_TIME];
                }
                row[weapon::WAIT] = state.wait;
                row[weapon::EMPTY] = (!state.bottomless && state.clip <= 0.) as u8 as f64;
                runtime.phase.observe_weapon(&row);
                // Which weapon the channel holds (the arsenal's selection, as
                // PlayerSounds compares it), so a switch plays WeaponChangeSound.
                runtime.phase.emitters[OWN][[emitter::SELECTED0, emitter::SELECTED1][channel]] =
                    ordinal as f64;
                // A held chaingun trigger spins the barrels up before any round leaves: its
                // warm-up timer rises (or holds at the top) while the trigger is held.
                if let Some(class_hash) = (row[weapon::CLASS] >= 0.).then(|| runtime.phase.swbf2_spinning_class(row[weapon::CLASS] as usize)).flatten() {
                    if state.timer > 0. || self.spins.iter().any(|s| s.weapon == id) {
                        if let Some(spin) = spin_entry(&mut self.spins, id, OWN, class_hash) {
                            spin.winding = state.timer > 0. && state.timer >= spin.timer;
                            spin.timer = state.timer;
                        }
                    }
                }
            }
        }
        for (channel, present) in selected_present.into_iter().enumerate() {
            if !present && self.own_weapons[channel] != 0 {
                retire_weapon(&mut runtime.phase, OWN + channel);
                self.own_weapons[channel] = 0;
            }
        }
        // Actor fire is an authoritative presentation event, independent of
        // the body's update rate or whether the server replicates its owner
        // back to itself. The journal already suppresses reliable/datagram
        // repeats, so each fire event reaches native sound selection once.
        for source in self.pending.drain(..) {
            let owner = if source.owner_id as f64 == receiver.own.id
                && source.owner_generation as f64 == receiver.own.generation
            {
                Some(OWN)
            } else {
                receiver
                    .active_slots()
                    .find(|(_, row)| {
                        row[r::ID] == source.owner_id as f64
                            && row[r::GENERATION] == source.owner_generation as f64
                    })
                    .map(|(slot, _)| slot + 1)
            };
            let Some(owner) = owner else {
                continue;
            };
            let class = self
                .weapons
                .get(source.weapon_id.wrapping_sub(1))
                .copied()
                .filter(|i| *i != usize::MAX)
                .map_or(-1., |i| i as f64);
            let weapon_id = if owner == OWN {
                owner + source.channel.min(1)
            } else {
                owner
            };
            let weapon = &mut runtime.phase.weapons[weapon_id];
            if owner != OWN {
                weapon.fill(0.);
            }
            weapon[weapon::ID] = weapon_id as f64;
            weapon[weapon::OWNER] = owner as f64;
            weapon[weapon::CLASS] = class;
            weapon[weapon::SELECTED] = 1.;
            runtime.phase.weapon_count = runtime.phase.weapon_count.max(weapon_id + 1);
            if let Some(position) = source.position {
                runtime.phase.emitters[owner][emitter::X..emitter::X + 3]
                    .copy_from_slice(&position);
            }
            let mut event = [0.; event::STRIDE];
            event[event::KIND] = if owner == OWN {
                event_kind::FIRE
            } else {
                event_kind::ACTOR_FIRE
            } as f64;
            event[event::OWNER] = owner as f64;
            event[event::WEAPON] = weapon_id as f64;
            event[event::CLASS] = class;
            // A 2005 round's fire sound plays at the point it left the gun.
            if let (Some(position), bfe_family::GameFamily::Swbf2) = (source.position, runtime.phase.family()) {
                event[event::PLACED] = 1.;
                event[event::X..event::X + 3].copy_from_slice(&position);
            }
            event[event::VALUE] = source.repair as u8 as f64;
            if runtime.events.len() + 1 < runtime.events.capacity() {
                runtime.events.push(event);
            }
            if let Some(class_hash) = (class >= 0.).then(|| runtime.phase.swbf2_spinning_class(class as usize)).flatten() {
                let now = runtime.phase.engine.time;
                if let Some(spin) = spin_entry(&mut self.spins, weapon_id, owner, class_hash) {
                    spin.shot = now;
                }
            }
        }
        // Other soldiers' reloads, at them, with the gun their row names this frame.
        for (id, generation) in self.reloads.drain(..) {
            let Some(owner) = receiver
                .active_slots()
                .find(|(_, row)| row[r::ID] == f64::from(id) && row[r::GENERATION] == f64::from(generation))
                .map(|(slot, _)| slot + 1)
            else {
                continue;
            };
            let class = runtime.phase.weapons[owner][weapon::CLASS];
            if class >= 0. && runtime.phase.weapons[owner][weapon::OWNER] == owner as f64 {
                runtime.phase.play_class(
                    class as usize,
                    audio_control::layout::class::RELOAD,
                    audio_control::engine::EFFECTS,
                    owner,
                    None,
                    None,
                );
            }
        }
        // Spinning weapons: barrels turn while the trigger winds them up or rounds keep
        // coming, and the barrel loop plays while rounds come. A weapon left out stops both.
        sync_spins(&mut self.spins, runtime.phase.engine.time, |input| runtime.phase.update_chaingun(input));
        if !runtime.phase.started {
            let mut start = [0.; event::STRIDE];
            start[event::KIND] = event_kind::START as f64;
            runtime.events.insert(0, start);
        }
        // Diagnostics count the actual events delivered to the shared runtime,
        // including suppressed/inaudible effects; playback gates stay there.
        for event in &runtime.events {
            if let Some(count) = self.event_counts.get_mut(event[event::KIND] as usize) {
                *count += 1;
            }
            if event[event::KIND] == event_kind::HULL_FOOT as f64 {
                self.foot_counts[(event[event::VALUE] == 6.) as usize] += 1;
            }
        }
        // Classic's reverb: the listener's space (Sound::listener_space).
        // For 2005 battles, `step_swbf2` resolves box/cylinder/sphere spaces directly.
        if runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            let p = &runtime.phase.frame;
            let ear = [p[frame::PX] + 2. * p[frame::FX], p[frame::PY] + 2. * p[frame::FY], p[frame::PZ] + 2. * p[frame::FZ]];
            let space = listener_space(&self.space_boxes, self.space, ear);
            if space != self.space || !self.space_set {
                self.space = space;
                self.space_set = true;
                let (send, row) = space.map_or(self.dry, |id| self.spaces[id]);
                let phase = &mut runtime.phase;
                phase.space_send = send;
                phase.original_room = audio_control::acoustics::Room {
                    room: row[room::ROOM], room_hf: row[room::ROOM_HF], decay: row[room::DECAY], hf_ratio: row[room::HF_RATIO],
                    reflections: row[room::REFLECTIONS], refl_delay: row[room::REFL_DELAY], reverb: row[room::REVERB],
                    reverb_delay: row[room::REVERB_DELAY], diffusion: row[room::DIFFUSION], density: row[room::DENSITY],
                    hf_reference: row[room::HF_REFERENCE],
                };
                phase.original_room_mask = row[room::MASK] as u32;
                if !phase.engine.enhanced {
                    phase.room_pending |= phase.original_room_mask;
                }
            }
        }
        self.assets.update_durations(&mut runtime.phase.streams);
        runtime.step(&mut self.queries);
        // The music the director plays, in the log once per change, with the team it chose for.
        let music = runtime.phase.director.tracks.iter().find(|t| t.playing()).map(|t| t.sound);
        if music != self.music_logged {
            self.music_logged = music;
            if let Some(sound) = music {
                let name = self.sound_names.get(sound).map_or("?", String::as_str);
                eprintln!("battle music: {name} for team {}", runtime.phase.frame[frame::TEAM]);
            }
        }
        // For a battle's summary: the supply stations humming after this step.
        self.station_loops = self
            .stations
            .iter()
            .enumerate()
            .filter(|(index, (_, _, station))| *station && runtime.phase.playing(runtime.phase.entity_state[OWN + 1 + index].primary))
            .count() as u64;
        // Publish one complete command boundary after control selection.
        // Reservations cover all 512 voices plus bounded stream readiness;
        // placement records keep the shared six-word mixer format.
        // The SPSC release store below is the sole transfer to the device.
        let commands = &runtime.phase.engine.commands;
        let placements = &runtime.phase.engine.placements;
        if commands.len() > COMMANDS || placements.len() > PLACEMENTS {
            self.refused += 1;
            return;
        }
        let write = self.mail.write.load(Ordering::Relaxed);
        let batch = unsafe { &mut *self.mail.slots[write % QUEUE].get() };
        drop(batch.retired.take());
        batch.freed.clear();
        let batch = unsafe { &mut *self.mail.slots[write % QUEUE].get() };
        batch.config = self.pending_config.take();
        batch.samples.clear();
        batch.samples.append(&mut arrived);
        batch.commands.clear();
        batch.commands.extend_from_slice(commands);
        batch.placements.clear();
        batch.placements.extend_from_slice(placements);
        batch.mask = runtime.info[info::ROOM_CHANGED] as u32;
        batch.volume = (self.volumes[0].clamp(0., 1.) * self.fade) as f32;
        for (i, v) in batch.room.iter_mut().enumerate() {
            *v = runtime.info[info::ROOM + i];
            if batch.mask & (1 << i) != 0 {
                self.room[i] = *v;
            }
        }
        self.room_mask |= batch.mask;
        // Asset requests carry the runtime's generation. PCM is moved through
        // this same mailbox before its START commands; stale decode results
        // cannot replace a sample belonging to a newer use of the stream slot.
        submit_requests(runtime, &self.assets, batch, &mut self.refused);
        for _ in 0..128 {
            // Completions that no longer fit wait for the next frame.
            if !batch.room_for_ready() {
                break;
            }
            let Some(response) = self.assets.receive() else {
                break;
            };
            let request = response.request;
            let pcm = response.pcm;
            // Stream banks identify their own VO sources. Count successful
            // decode completions, rather than assuming a queued cue played.
            if pcm.is_some()
                && self
                    .voice_segments
                    .get(request.segment)
                    .copied()
                    .unwrap_or(false)
            {
                self.voice_decoded += 1;
            }
            let input = &mut runtime.input[..ready::STRIDE];
            input.fill(0.);
            input[ready::VOICE] = request.voice as f64;
            input[ready::GENERATION] = request.generation as f64;
            input[ready::PART] = request.part as f64;
            input[ready::SAMPLE] = request.sample as f64;
            input[ready::TIME] = wall;
            input[ready::WALL_NOW] = wall;
            if let Some(pcm) = &pcm {
                input[ready::DURATION] = pcm.frames as f64 / pcm.rate;
                input[ready::CHANNELS] = pcm.channels as f64;
            } else {
                input[ready::FAILED] = 1.;
            }
            runtime.ready();
            debug_assert!(runtime.phase.engine.commands.len() <= READY_WORDS && runtime.phase.engine.placements.is_empty());
            if runtime.info[info::ACCEPTED] != 0. {
                if pcm.is_some() {
                    batch.samples.push((request.sample, pcm));
                    self.decoded += 1;
                }
                batch
                    .commands
                    .extend_from_slice(&runtime.phase.engine.commands);
                batch
                    .placements
                    .extend_from_slice(&runtime.phase.engine.placements);
            }
            submit_requests(runtime, &self.assets, batch, &mut self.refused);
        }
        batch.freed.reserve(batch.samples.len());
        self.mail
            .write
            .store(write.wrapping_add(1), Ordering::Release);
        self.batches += 1;
    }

    // Both local and remote battles publish the same generation-qualified
    // feedback. Predicted hits never establish who killed a hero.
    fn swbf2_combat_voice(&mut self, receiver: &Receiver, hit: super::hud_feed::Feedback, death: bool) {
        use audio_control::swbf2::{director::HeroVoKind, zero_hash};
        if hit.attacker.0 == 0 || hit.target.0 == 0 || hit.attacker == hit.target || hit.team <= 0 || hit.attacker_team <= 0 {
            return;
        }
        let own = (receiver.own.id as u32, receiver.own.generation as u32);
        let speaker = if hit.target == own {
            receiver.own.class
        } else {
            let Some(row) = unit(receiver, hit.target.0, hit.target.1) else { return };
            row[r::CLASS_ID] as usize
        };
        let Some(class) = registered(&self.actors, speaker) else { return };
        if !death {
            if hit.team == hit.attacker_team {
                self.runtime.phase.play_class_vo_tag(class, zero_hash("FriendlyFire"), &[], Some(hit.position), true);
            }
            return;
        }
        if hit.attacker != own || hit.team == hit.attacker_team {
            return;
        }
        let life = (f64::from(hit.target.0), f64::from(hit.target.1));
        let Some(swbf2) = self.runtime.phase.swbf2_mut() else { return };
        if swbf2.classes.get(class).is_none_or(|c| c.hero_killer == audio_control::engine::NONE)
            || self.announced_hero_defeats.contains(&life)
        {
            return;
        }
        // The defeated hero owns both cues. The killer hears one of them,
        // even if feedback and the dead-body snapshot arrive separately.
        if self.announced_hero_defeats.len() == self.announced_hero_defeats.capacity() {
            self.announced_hero_defeats.remove(0);
        }
        self.announced_hero_defeats.push(life);
        swbf2.director.push_hero_vo(class, HeroVoKind::Killer, Some(hit.position));
    }

    /// Tracks 2005 hero spawns, defeats, and local-player hero music across
    /// both local Instant Action and online replicated receivers.
    fn sync_swbf2_hero_presence(&mut self, receiver: &Receiver, own_position: Point) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        use audio_control::engine::NONE;
        use audio_control::swbf2::director::HeroVoKind;

        let Some(swbf2) = self.runtime.phase.swbf2_mut() else {
            return;
        };
        // Space uses the sampled flight frame and its first-person cockpit.
        // Ground seats instead name the occupied hull by id and generation.
        if receiver.space.is_none() {
            swbf2.director.own_vehicle_class = receiver.own.mount
                .filter(|_| receiver.own.alive && receiver.own.mount_kind == k::VEHICLE)
                .and_then(|(id, generation, _)| unit(receiver, id, generation))
                .filter(|row| row[r::KIND] == k::VEHICLE as f64 && row[r::DEAD] == 0.)
                .and_then(|row| registered(&self.actors, row[r::CLASS_ID] as usize))
                .filter(|&class| class < swbf2.classes.len());
        }
        let cap = self.hero_lives.len();
        let mut observe = |slot: usize, life: (f64, f64), raw_class: usize, alive: bool, pos: Point| {
            let class_id = self
                .actors
                .get(raw_class.wrapping_sub(1))
                .copied()
                .filter(|&c| c != usize::MAX);
            let is_hero = class_id
                .and_then(|c| swbf2.classes.get(c))
                .is_some_and(|c| c.hero_spawned != NONE || c.hero_defeated != NONE || c.soldier_music != NONE);
            if !is_hero {
                self.hero_lives[slot] = None;
                return;
            }
            let class_id = class_id.unwrap();
            let prev = self.hero_lives[slot];
            if alive {
                if !self.announced_hero_spawns.contains(&life) {
                    if self.announced_hero_spawns.len() == self.announced_hero_spawns.capacity() {
                        self.announced_hero_spawns.remove(0);
                    }
                    self.announced_hero_spawns.push(life);
                    swbf2.director.push_hero_vo(class_id, HeroVoKind::Spawned, Some(pos));
                }
                self.hero_lives[slot] = Some((life.0, life.1, true));
            } else {
                if matches!(prev, Some((id, generation, true)) if (id, generation) == life)
                    && !self.announced_hero_defeats.contains(&life)
                {
                    if self.announced_hero_defeats.len() == self.announced_hero_defeats.capacity() {
                        self.announced_hero_defeats.remove(0);
                    }
                    self.announced_hero_defeats.push(life);
                    swbf2.director.push_hero_vo(class_id, HeroVoKind::Defeated, Some(pos));
                }
                self.hero_lives[slot] = Some((life.0, life.1, false));
            }
        };

        for (slot, row) in receiver.active_slots() {
            if row[r::ID] == receiver.own.id && row[r::GENERATION] == receiver.own.generation {
                continue;
            }
            let id = slot + 1;
            if id >= cap {
                continue;
            }
            if row[r::KIND] as u32 != k::SOLDIER {
                observe(id, (0., 0.), 0, false, [0.; 3]);
                continue;
            }
            let pos = [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]];
            observe(id, (row[r::ID], row[r::GENERATION]), row[r::CLASS_ID] as usize, row[r::DEAD] == 0., pos);
        }

        if receiver.own.id > 0. {
            observe(OWN, (receiver.own.id, receiver.own.generation), receiver.own.class, receiver.own.alive, own_position);
        } else {
            observe(OWN, (0., 0.), 0, false, [0.; 3]);
        }

        swbf2.director.own_hero_class = if receiver.own.alive {
            self.actors
                .get(receiver.own.class.wrapping_sub(1))
                .copied()
                .filter(|&c| c != usize::MAX && swbf2.classes.get(c).is_some_and(|cl| cl.soldier_music != NONE))
        } else {
            None
        };
    }

    fn reset_space_audio(&mut self) {
        let phase = &mut self.runtime.phase;
        phase.reset_space_audio();
        for (id, life) in self.space_hull_lives.iter_mut().enumerate() {
            if life.take().is_some() {
                retire_space_hull(phase, OWN + 1 + self.stations.len() + id);
            }
        }
        self.space_hull_tricks.fill(bfe_sim::space::flight::SpaceTrick::None);
        self.space_tick = None;
        self.reset_space = false;
    }

    /// Feeds 2005 space battle facts (all fighters, turrets, weapons, hits,
    /// expiries, destructions, doors, and flying ordnance) into the audio
    /// control runtime with zero heap allocations.
    pub(crate) fn sync_space(&mut self, history: &crate::local::space::History, shown: f64, own: Option<super::ship_gun::Placed<'_>>) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        use audio_control::swbf2::vehicles::VehicleEvent;
        use audio_control::swbf2::weapons::{
            SpaceAudioEvent, SpaceOrdnanceInput, SpaceWeaponInput,
        };
        use bfe_sim::space::flight::SpaceTrick;

        let hull_base = OWN + 1 + self.stations.len();
        let ord_base = hull_base + MAX_SPACE_HULLS;
        let space_turret_base = self
            .turret_seats
            .iter()
            .map(|t| t.1 + 1)
            .max()
            .unwrap_or(0);
        let runtime = &mut self.runtime;

        let Some((frame, alpha, states)) = history.sample_with_guns(shown) else {
            return;
        };

        let mut hull_fired = [0u8; MAX_SPACE_HULLS];
        let mut hull_changed = [0u8; MAX_SPACE_HULLS];
        let mut turret_fired = [false; MAX_SPACE_TURRETS];

        // The player's own ship gun is heard as he fires it: once a tick, as one launch is.
        let (mut heard, last) = (None, self.own_ship_shot.last);
        for (shot, position, _) in own.iter().flat_map(|gun| gun.since(last)) {
            self.own_ship_shot.last = shot.serial;
            if heard.replace(shot.tick) != Some(shot.tick) {
                self.own_ship_shot.remember(shot, position);
                runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundFired { weapon_hash: shot.weapon, position });
            }
        }

        // Drain every fixed tick elapsed since the previous audio step so no
        // single-tick shot, hit, expiry, trick, weapon switch, death, or door
        // transition is missed or replayed across render cadences.
        for new in history.after(self.space_tick, frame.tick) {
            for hull in &new.hulls {
                if hull.id >= MAX_SPACE_HULLS {
                    continue;
                }
                let count = usize::from(hull.weapon_count).min(hull.weapons.len());
                for wi in 0..count {
                    if hull.weapons[wi].fired {
                        hull_fired[hull.id] |= 1u8 << wi;
                    }
                }
                let prev_trick = self.space_hull_tricks[hull.id];
                if prev_trick == SpaceTrick::None && hull.trick != SpaceTrick::None {
                    let owner = hull_base + hull.id;
                    let ev = match hull.trick {
                        SpaceTrick::BarrelLeft | SpaceTrick::BarrelRight => {
                            VehicleEvent::Trick { owner, class_hash: hull.class }
                        }
                        SpaceTrick::Loop | SpaceTrick::Immelmann => {
                            VehicleEvent::Flip { owner, class_hash: hull.class }
                        }
                        SpaceTrick::None => unreachable!(),
                    };
                    runtime.phase.push_vehicle_event(ev);
                }
                self.space_hull_tricks[hull.id] = hull.trick;
            }
            for ch in 0..2 {
                if new.weapon_changed[ch] == Some(new.tick) {
                    if let Some(cockpit) = new.cockpit {
                        if let Some(w) = cockpit.weapons[ch] {
                            if new.chair.is_none() && cockpit.slot < MAX_SPACE_HULLS && w.index < 5 {
                                hull_changed[cockpit.slot] |= 1u8 << w.index;
                            }
                        }
                    }
                }
            }
            for (ti, aim) in new.turrets.iter().enumerate().take(MAX_SPACE_TURRETS) {
                if aim.fired {
                    turret_fired[ti] = true;
                }
            }
            let window = [new.prev_tick.unwrap_or(new.tick), new.tick];
            for &(weapon_hash, position) in &new.launches {
                if self.own_ship_shot.take(weapon_hash, window, position).is_some() {
                    continue;
                }
                runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundFired {
                    weapon_hash,
                    position,
                });
            }
            for (_, r) in &new.rounds {
                if r.contact.is_some() {
                    runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundHit {
                        weapon_hash: r.weapon,
                        position: r.position,
                    });
                } else if !r.active {
                    runtime.phase.push_space_audio_event(SpaceAudioEvent::RoundExpired {
                        weapon_hash: r.weapon,
                        position: r.position,
                    });
                }
            }
            for death in &new.deaths {
                runtime.phase.push_space_audio_event(SpaceAudioEvent::Destruction {
                    class_hash: death.class,
                    position: death.position,
                });
                if death.name != 0 {
                    runtime.phase.set_building_alive_swbf2(death.name, false);
                }
            }
            for &name_hash in &new.respawns {
                runtime.phase.set_building_alive_swbf2(name_hash, true);
            }
            for &door_ev in &new.door_events {
                runtime.phase.push_door_event(door_ev);
            }
            self.space_tick = Some(new.tick);
        }

        // 1. All live space hulls (player and bots): engines, boost cues, tricks, weapons.
        let mut hull_seen = [false; MAX_SPACE_HULLS];
        for hull in &frame.hulls {
            if hull.id >= MAX_SPACE_HULLS {
                continue;
            }
            let eid = hull_base + hull.id;
            if eid >= audio_control::phase::RECORDS {
                continue;
            }
            hull_seen[hull.id] = true;
            if self.space_hull_lives[hull.id] != Some(hull.generation) {
                if self.space_hull_lives[hull.id].is_some() {
                    retire_space_hull(&mut runtime.phase, eid);
                }
                self.space_hull_lives[hull.id] = Some(hull.generation);
                self.space_hull_tricks[hull.id] = hull.trick;
            }
            let mut row = [0.; emitter::STRIDE];
            row[emitter::ID] = eid as f64;
            row[emitter::KIND] = 3.;
            row[emitter::CLASS] = runtime
                .phase
                .swbf2_class_by_hash(hull.class)
                .map_or(-1., |c| c as f64);
            row[emitter::ALIVE] = 1.;
            row[emitter::GENERATION] = f64::from(hull.generation);
            row[emitter::FLYING] = 1.;
            row[emitter::PILOTED] = hull.piloted as u8 as f64;
            row[emitter::HEALTH] = hull.health;
            row[emitter::MAX_HEALTH] = hull.max_health;
            row[emitter::FLIGHT] = f64::from(hull.state as u8 + 1);
            row[emitter::SPEED_LIMIT] = hull.max_speed;
            for i in 0..3 {
                row[emitter::X + i] = hull.previous.position[i]
                    + alpha * (hull.current.position[i] - hull.previous.position[i]);
                row[emitter::VX + i] = hull.velocity[i];
            }
            runtime.phase.observe_emitter(&row);
        }
        for hid in 0..MAX_SPACE_HULLS {
            if !hull_seen[hid] && self.space_hull_lives[hid].take().is_some() {
                retire_space_hull(&mut runtime.phase, hull_base + hid);
                self.space_hull_tricks[hid] = SpaceTrick::None;
            }
        }

        // 2. All space turrets (remote chair guns, cruiser/frigate/hangar auto-turrets).
        for (ti, aim) in frame.turrets.iter().enumerate().take(MAX_SPACE_TURRETS) {
            let turret_id = space_turret_base + ti;
            if turret_id >= runtime.phase.turrets.len() {
                break;
            }
            let turret_class = runtime
                .phase
                .swbf2_class_by_hash(aim.class)
                .map_or(-1., |c| c as f64);
            let t = &mut runtime.phase.turrets[turret_id];
            t[turret::ID] = turret_id as f64;
            t[turret::CLASS] = turret_class;
            t[turret::OWNER] = -1.;
            t[turret::X..turret::X + 3].copy_from_slice(&aim.position);
            let state = states.get(ti).filter(|s| s.building == aim.building).unwrap_or(aim);
            t[turret::HELD] = state.held as u8 as f64;
            t[turret::ALIVE] = state.alive as u8 as f64;
            let yaw_step = aim.current[0] - aim.previous[0];
            let pitch_step = aim.current[1] - aim.previous[1];
            t[turret::YAW] = aim.previous[0] + yaw_step.sin().atan2(yaw_step.cos()) * alpha;
            t[turret::PITCH] = aim.previous[1] + pitch_step.sin().atan2(pitch_step.cos()) * alpha;
            t[turret::YAW_TOP] = f64::from(aim.yaw_rate).max(0.1);
            t[turret::PITCH_TOP] = f64::from(aim.pitch_rate).max(0.1);
            t[turret::PRESENT] = 1.;
            runtime.phase.turret_count = runtime.phase.turret_count.max(turret_id + 1);
        }

        // 3. Push space weapons (active first so busy weapons never overflow the bank).
        for active_pass in [true, false] {
            for hull in &frame.hulls {
                if hull.id >= MAX_SPACE_HULLS {
                    continue;
                }
                let eid = hull_base + hull.id;
                if eid >= audio_control::phase::RECORDS {
                    continue;
                }
                let count = usize::from(hull.weapon_count).min(hull.weapons.len());
                for wi in 0..count {
                    let w = &hull.weapons[wi];
                    if w.class == 0 {
                        continue;
                    }
                    let fired = (hull_fired[hull.id] & (1u8 << wi)) != 0;
                    let changed = (hull_changed[hull.id] & (1u8 << wi)) != 0;
                    let active =
                        fired || changed || w.firing || w.spinning || w.overheated || w.reloading;
                    if active != active_pass || (!active && !hull.piloted) {
                        continue;
                    }
                    runtime.phase.push_space_weapon(SpaceWeaponInput {
                        key: (hull.id << 3) | wi,
                        owner: eid,
                        class_hash: w.class,
                        fired,
                        firing: w.firing,
                        spinning: w.spinning,
                        overheated: w.overheated,
                        heat: f64::from(w.heat),
                        heat_threshold: f64::from(w.heat_threshold),
                        reloading: w.reloading,
                        changed,
                        own: frame.mount == Some(hull.id),
                    });
                }
            }
            for (ti, aim) in frame.turrets.iter().enumerate().take(MAX_SPACE_TURRETS) {
                let turret_id = space_turret_base + ti;
                if turret_id >= runtime.phase.turrets.len()
                    || runtime.phase.turrets[turret_id][turret::ALIVE] == 0.
                    || aim.weapon == 0
                {
                    continue;
                }
                let fired = turret_fired[ti];
                let active = fired || aim.firing || aim.spinning || aim.overheated;
                if active != active_pass {
                    continue;
                }
                runtime.phase.push_space_weapon(SpaceWeaponInput {
                    key: (1 << 16) | ti,
                    owner: runtime.phase.turret_emitter_base + turret_id,
                    class_hash: aim.weapon,
                    fired,
                    firing: aim.firing,
                    spinning: aim.spinning,
                    overheated: aim.overheated,
                    heat: f64::from(aim.heat),
                    heat_threshold: f64::from(aim.heat_threshold),
                    reloading: false,
                    changed: false,
                    own: frame.chair.is_some_and(|c| c.building == aim.building),
                });
            }
        }

        // 4. Bounded nearest-in-range flying ordnance/rocket loops.
        self.space_ordnance_scratch.clear();
        for (_, r) in &frame.rounds {
            if !r.active || r.serial == 0 {
                continue;
            }
            if self.space_ordnance_scratch.len() == self.space_ordnance_scratch.capacity() {
                break;
            }
            let position =
                std::array::from_fn(|i| r.previous[i] + alpha * (r.position[i] - r.previous[i]));
            self.space_ordnance_scratch.push(SpaceOrdnanceInput {
                serial: r.serial,
                weapon_hash: r.weapon,
                position,
                velocity: r.velocity,
            });
        }
        runtime
            .phase
            .queue_space_ordnance(ord_base, &self.space_ordnance_scratch);
    }

    /// Feeds 2005 hero powers, continuous choke holds, thrown lightsabers, and
    /// player + bot lightsaber states into the audio runtime with zero heap
    /// allocations.
    pub(crate) fn sync_hero_audio(&mut self, receiver: &Receiver) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        let Some(snap) = receiver.hero_audio.as_deref() else {
            return;
        };
        use audio_control::engine::NONE;
        use audio_control::swbf2::powers::{
            PowerAudioEvent, PowerAudioKind, PowerHoldInput, SaberThrowInput, MAX_POWER_HOLDS,
        };
        use audio_control::swbf2::saber::SaberEvent;
        use bfe_sim::combat::powers::PowerEventKind;

        let space_extra = if receiver.space.is_some() {
            MAX_SPACE_HULLS + audio_control::swbf2::weapons::MAX_SPACE_ORDNANCE_LOOPS
        } else {
            0
        };
        let hold_base = OWN + 1 + self.stations.len() + space_extra;
        let throw_base = hold_base + MAX_POWER_HOLDS;

        // 1. Discrete hero power events (Push, Pull, Lightning, Auras, Combo Blasts, Blocks).
        for ev in snap.power_events_since(self.hero_power_seq) {
            self.hero_power_seq = ev.sequence;
            let emitter = resolve_hero_emitter(receiver, ev.caster_slot, ev.caster_generation)
                .unwrap_or(NONE);
            let kind = match ev.kind {
                PowerEventKind::Cast => PowerAudioKind::Cast,
                PowerEventKind::Hit => PowerAudioKind::Hit,
                PowerEventKind::Thrown => PowerAudioKind::Thrown,
                PowerEventKind::Blocked => PowerAudioKind::Blocked,
                PowerEventKind::Held => PowerAudioKind::Held,
                PowerEventKind::Buffed => PowerAudioKind::Buffed,
            };
            let caster_key = (u64::from(ev.caster_slot) << 32) | u64::from(ev.caster_generation);
            self.runtime.phase.push_power_event(PowerAudioEvent {
                caster_key,
                emitter,
                weapon_hash: ev.weapon,
                target_weapon_hash: ev.target_weapon,
                kind,
                caster_pos: ev.caster_pos,
                target_pos: ev.target_pos,
            });
        }

        // 2. Continuous area-power holds (Force Choke).
        self.hero_hold_scratch.clear();
        for hold in snap.holds() {
            if self.hero_hold_scratch.len() == self.hero_hold_scratch.capacity() {
                break;
            }
            let emitter = resolve_hero_emitter(receiver, hold.caster_slot, hold.caster_generation)
                .unwrap_or(NONE);
            self.hero_hold_scratch.push(PowerHoldInput {
                key: (u64::from(hold.caster_slot) << 32) | u64::from(hold.caster_generation),
                emitter,
                weapon_hash: hold.weapon,
                caster_pos: hold.caster_pos,
                target_pos: hold.target_pos,
            });
        }
        self.runtime
            .phase
            .queue_power_holds(hold_base, &self.hero_hold_scratch);

        // 3. In-flight thrown lightsabers (launch + moving twirl loop).
        self.hero_throw_scratch.clear();
        for tr in snap.throws() {
            if self.hero_throw_scratch.len() == self.hero_throw_scratch.capacity() {
                break;
            }
            let owner = resolve_hero_emitter(receiver, tr.owner_slot, tr.owner_generation)
                .unwrap_or(NONE);
            self.hero_throw_scratch.push(SaberThrowInput {
                key: (u64::from(tr.owner_slot) << 32) | u64::from(tr.launched),
                owner,
                weapon_hash: tr.weapon,
                position: tr.position,
                velocity: tr.velocity,
            });
        }
        self.runtime
            .phase
            .queue_saber_throws(throw_base, &self.hero_throw_scratch);

        // 4. Player and bot lightsabers (ignite, hum, combo swings, throw pause, extinguish).
        let mut seen = [false; MAX_HERO_SABERS];
        let idle_hash = audio_control::swbf2::zero_hash("IDLE");
        for s in snap.sabers() {
            let Some(emitter) = resolve_hero_emitter(receiver, s.owner_slot, s.owner_generation)
            else {
                continue;
            };
            let existing = self.hero_saber_tracks.iter().position(|t| {
                t.is_some_and(|tr| tr.slot == s.owner_slot && tr.generation == s.owner_generation)
            });
            let idx = existing.or_else(|| self.hero_saber_tracks.iter().position(Option::is_none));
            let Some(idx) = idx else { continue };
            seen[idx] = true;
            let global_on = saber_owner_global_on(
                receiver,
                &self.runtime.phase,
                emitter,
                s.owner_slot,
                s.owner_generation,
                s.thrown,
                s.state_hash != idle_hash && s.state_hash != 0,
            );
            let lit_mask = if global_on { !s.blades_off & 0x0f } else { 0 };
            let next = HeroSaberTrack {
                emitter,
                slot: s.owner_slot,
                generation: s.owner_generation,
                weapon_hash: s.weapon_hash,
                state_hash: s.state_hash,
                lit_mask,
                thrown: s.thrown,
            };
            match self.hero_saber_tracks[idx] {
                None => {
                    if lit_mask != 0 {
                        self.runtime.phase.push_saber_event(SaberEvent::SetBladeMask {
                            owner: emitter,
                            weapon_class_hash: s.weapon_hash,
                            lit_mask,
                        });
                    }
                    if s.thrown {
                        self.runtime.phase.push_saber_event(SaberEvent::SetThrown {
                            owner: emitter,
                            thrown: true,
                        });
                    }
                    self.runtime.phase.push_saber_event(SaberEvent::ComboState {
                        owner: emitter,
                        combo_hash: s.combo_hash,
                        state_hash: s.state_hash,
                    });
                    self.hero_saber_tracks[idx] = Some(next);
                }
                Some(prev) => {
                    if prev.lit_mask != lit_mask || prev.weapon_hash != s.weapon_hash {
                        self.runtime.phase.push_saber_event(SaberEvent::SetBladeMask {
                            owner: emitter,
                            weapon_class_hash: s.weapon_hash,
                            lit_mask,
                        });
                    }
                    if prev.thrown != s.thrown {
                        self.runtime.phase.push_saber_event(SaberEvent::SetThrown {
                            owner: emitter,
                            thrown: s.thrown,
                        });
                    }
                    if prev.state_hash != s.state_hash {
                        self.runtime.phase.push_saber_event(SaberEvent::ComboState {
                            owner: emitter,
                            combo_hash: s.combo_hash,
                            state_hash: s.state_hash,
                        });
                    }
                    self.hero_saber_tracks[idx] = Some(next);
                }
            }
        }
        for (idx, present) in seen.into_iter().enumerate() {
            if !present {
                if let Some(prev) = self.hero_saber_tracks[idx].take() {
                    self.runtime.phase.push_saber_event(SaberEvent::Extinguish {
                        owner: prev.emitter,
                        weapon_class_hash: prev.weapon_hash,
                    });
                }
            }
        }
    }

    /// Drives 2005 hero holds, in-flight thrown sabers, and player + remote + bot
    /// lightsabers purely from replicated `COMBAT_DISPLAY` and `THROWN` wire fields
    /// when no local `HeroAudioSnapshot` side channel exists (online multiplayer).
    pub(crate) fn sync_hero_audio_wire(
        &mut self,
        receiver: &Receiver,
        prediction: Option<&super::replay::Replay>,
    ) {
        if self.runtime.phase.family() != bfe_family::GameFamily::Swbf2 {
            return;
        }
        use audio_control::swbf2::powers::{
            PowerHoldInput, SaberThrowInput, MAX_POWER_HOLDS,
        };
        use audio_control::swbf2::saber::SaberEvent;

        // Drop wire displays and throws for units that died or left the snapshot so no
        // continuous hum, choke hold, or thrown-saber loop leaks across death/despawn.
        self.wire_displays
            .retain(|&(slot, gen), _| live_hero_emitter(receiver, slot, gen).is_some());
        self.wire_throws
            .retain(|&(slot, gen), _| live_hero_emitter(receiver, slot, gen).is_some());

        let space_extra = if receiver.space.is_some() {
            MAX_SPACE_HULLS + audio_control::swbf2::weapons::MAX_SPACE_ORDNANCE_LOOPS
        } else {
            0
        };
        let hold_base = OWN + 1 + self.stations.len() + space_extra;
        let throw_base = hold_base + MAX_POWER_HOLDS;

        // 1. Continuous area-power holds (Force Choke) from `CastPose.holding`.
        self.hero_hold_scratch.clear();
        for (&(slot, gen), display) in &self.wire_displays {
            let Some(cast) = display.cast.filter(|c| c.holding) else {
                continue;
            };
            if self.hero_hold_scratch.len() == self.hero_hold_scratch.capacity() {
                break;
            }
            let Some(emitter) = live_hero_emitter(receiver, slot, gen) else {
                continue;
            };
            let caster_pos = emitter_position(&self.runtime.phase, emitter);
            let mut target_pos = caster_pos;
            let mut best_d2 = f64::INFINITY;
            for (&(vs, vg), vd) in &self.wire_displays {
                if vd.choked.is_none() || (vs, vg) == (slot, gen) {
                    continue;
                }
                let Some(ve) = live_hero_emitter(receiver, vs, vg) else {
                    continue;
                };
                let vp = emitter_position(&self.runtime.phase, ve);
                let dx = vp[0] - caster_pos[0];
                let dy = vp[1] - caster_pos[1];
                let dz = vp[2] - caster_pos[2];
                let d2 = dx * dx + dy * dy + dz * dz;
                if d2 < best_d2 {
                    best_d2 = d2;
                    target_pos = vp;
                }
            }
            self.hero_hold_scratch.push(PowerHoldInput {
                key: (u64::from(slot) << 32) | u64::from(gen),
                emitter,
                weapon_hash: cast.weapon,
                caster_pos,
                target_pos,
            });
        }
        self.runtime
            .phase
            .queue_power_holds(hold_base, &self.hero_hold_scratch);

        // 2. In-flight thrown lightsabers replayed from `THROWN` launch parameters.
        self.hero_throw_scratch.clear();
        self.wire_active_throws.clear();
        for (&(slot, gen), (_, replay_opt)) in &mut self.wire_throws {
            let Some(replay) = replay_opt.as_mut() else {
                continue;
            };
            let Some(emitter) = live_hero_emitter(receiver, slot, gen) else {
                *replay_opt = None;
                continue;
            };
            let (pos, yaw, tick, class_id) = if emitter == OWN {
                let (pos, yaw) = prediction.and_then(|p| p.body.as_ref()).map_or(
                    (receiver.own.position, receiver.own.yaw),
                    |b| (b.position, b.aim_yaw),
                );
                let tick = prediction
                    .filter(|p| p.ahead())
                    .map_or(receiver.own.tick, |p| p.displayed_tick());
                (pos, yaw, tick, receiver.own.class)
            } else {
                let Some((_, row)) = receiver
                    .active_slots()
                    .find(|(rslot, _)| rslot + 1 == emitter)
                else {
                    continue;
                };
                (
                    [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]],
                    row[r::YAW],
                    receiver.clock.shown,
                    row[r::CLASS_ID] as usize,
                )
            };
            if let Some(sample) = replay.at(tick, pos, yaw) {
                if self.wire_active_throws.len() < self.wire_active_throws.capacity() {
                    self.wire_active_throws.push((slot, gen));
                }
                let throw_weapon = self
                    .swbf2_hero_classes
                    .get(class_id)
                    .and_then(Option::as_ref)
                    .map_or(0, |c| c.throw_weapon_hash);
                if throw_weapon != 0
                    && self.hero_throw_scratch.len() < self.hero_throw_scratch.capacity()
                {
                    let vel = [
                        (sample.position[0] - sample.prev_position[0]) * 60.0,
                        (sample.position[1] - sample.prev_position[1]) * 60.0,
                        (sample.position[2] - sample.prev_position[2]) * 60.0,
                    ];
                    self.hero_throw_scratch.push(SaberThrowInput {
                        key: (u64::from(slot) << 32) | u64::from(sample.launched_tick),
                        owner: emitter,
                        weapon_hash: throw_weapon,
                        position: sample.position,
                        velocity: vel,
                    });
                }
            } else if replay.is_finished() {
                *replay_opt = None;
            }
        }
        self.wire_throws.retain(|_, (_, replay)| replay.is_some());
        self.runtime
            .phase
            .queue_saber_throws(throw_base, &self.hero_throw_scratch);

        // 3. Player, remote human, and bot lightsabers (ignite, hum, per-blade masks,
        // combo swings, throw pause, extinguish) from `COMBAT_DISPLAY` + static class metadata.
        let mut seen = [false; MAX_HERO_SABERS];
        let idle_hash = audio_control::swbf2::zero_hash("IDLE");
        let mut candidates = [(0usize, 0u32, 0u32, 0usize); MAX_HERO_SABERS];
        let mut candidate_count = 0usize;
        if receiver.own.alive && !receiver.own.walker && receiver.own.id > 0.0 {
            candidates[candidate_count] = (
                OWN,
                receiver.own.id as u32,
                receiver.own.generation as u32,
                receiver.own.class,
            );
            candidate_count += 1;
        }
        for (rslot, row) in receiver.active_slots() {
            if candidate_count >= MAX_HERO_SABERS {
                break;
            }
            if row[r::KIND] as u32 != k::SOLDIER || row[r::DEAD] != 0.0 {
                continue;
            }
            if row[r::ID] == receiver.own.id && row[r::GENERATION] == receiver.own.generation {
                continue;
            }
            let slot = row[r::ID] as u32;
            let gen = row[r::GENERATION] as u32;
            let class_id = row[r::CLASS_ID] as usize;
            if self
                .swbf2_hero_classes
                .get(class_id)
                .and_then(Option::as_ref)
                .is_none()
            {
                continue;
            }
            candidates[candidate_count] = (rslot + 1, slot, gen, class_id);
            candidate_count += 1;
        }
        for &(emitter, slot, gen, class_id) in &candidates[..candidate_count] {
            let Some(hero_class) = self.swbf2_hero_classes.get(class_id).and_then(Option::as_ref)
            else {
                continue;
            };
            let predicted_melee = (emitter == OWN)
                .then(|| prediction.filter(|p| p.ahead()).and_then(|p| p.swbf2_melee()))
                .flatten();
            let (melee_state, blades_off, tumbling) = if let Some(pm) = predicted_melee {
                let tumbling = prediction
                    .and_then(|p| p.swbf2_state())
                    .is_some_and(|s| s.tumble.is_some());
                (pm.state, pm.blades_off, tumbling)
            } else {
                let Some(display) = self.wire_displays.get(&(slot, gen)).copied() else {
                    continue;
                };
                let Some(melee) = display.melee else {
                    continue;
                };
                (melee.state, melee.blades_off, display.tumble.is_some())
            };
            let existing = self.hero_saber_tracks.iter().position(|t| {
                t.is_some_and(|tr| tr.slot == slot && tr.generation == gen)
            });
            let idx = existing.or_else(|| self.hero_saber_tracks.iter().position(Option::is_none));
            let Some(idx) = idx else { continue };
            seen[idx] = true;
            let state_hash = hero_class
                .state_hashes
                .get(usize::from(melee_state))
                .copied()
                .unwrap_or(0);
            let thrown = self.wire_active_throws.contains(&(slot, gen));
            let active_combo = state_hash != idle_hash && state_hash != 0;
            let global_on = saber_owner_global_on_wire(
                receiver,
                prediction,
                &self.runtime.phase,
                emitter,
                slot,
                gen,
                tumbling,
                thrown,
                active_combo,
            );
            let lit_mask = if global_on { !blades_off & 0x0f } else { 0 };
            let next = HeroSaberTrack {
                emitter,
                slot,
                generation: gen,
                weapon_hash: hero_class.saber_weapon_hash,
                state_hash,
                lit_mask,
                thrown,
            };
            match self.hero_saber_tracks[idx] {
                None => {
                    if lit_mask != 0 {
                        self.runtime.phase.push_saber_event(SaberEvent::SetBladeMask {
                            owner: emitter,
                            weapon_class_hash: hero_class.saber_weapon_hash,
                            lit_mask,
                        });
                    }
                    if thrown {
                        self.runtime.phase.push_saber_event(SaberEvent::SetThrown {
                            owner: emitter,
                            thrown: true,
                        });
                    }
                    self.runtime.phase.push_saber_event(SaberEvent::ComboState {
                        owner: emitter,
                        combo_hash: hero_class.combo_hash,
                        state_hash,
                    });
                    self.hero_saber_tracks[idx] = Some(next);
                }
                Some(prev) => {
                    if prev.lit_mask != lit_mask || prev.weapon_hash != hero_class.saber_weapon_hash {
                        self.runtime.phase.push_saber_event(SaberEvent::SetBladeMask {
                            owner: emitter,
                            weapon_class_hash: hero_class.saber_weapon_hash,
                            lit_mask,
                        });
                    }
                    if prev.thrown != thrown {
                        self.runtime.phase.push_saber_event(SaberEvent::SetThrown {
                            owner: emitter,
                            thrown,
                        });
                    }
                    if prev.state_hash != state_hash {
                        self.runtime.phase.push_saber_event(SaberEvent::ComboState {
                            owner: emitter,
                            combo_hash: hero_class.combo_hash,
                            state_hash,
                        });
                    }
                    self.hero_saber_tracks[idx] = Some(next);
                }
            }
        }
        for (idx, present) in seen.into_iter().enumerate() {
            if !present {
                if let Some(prev) = self.hero_saber_tracks[idx].take() {
                    self.runtime.phase.push_saber_event(SaberEvent::Extinguish {
                        owner: prev.emitter,
                        weapon_class_hash: prev.weapon_hash,
                    });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn saber_owner_global_on_wire(
    receiver: &Receiver,
    prediction: Option<&super::replay::Replay>,
    phase: &audio_control::phase::Phase,
    emitter: usize,
    slot: u32,
    generation: u32,
    wire_tumbling: bool,
    thrown: bool,
    active_combo: bool,
) -> bool {
    if thrown {
        return true;
    }
    let Some(row) = phase.emitters.get(emitter) else {
        return false;
    };
    if row[emitter::ALIVE] == 0.0 || row[emitter::MOUNTED] != 0.0 {
        return false;
    }
    if emitter == OWN {
        let own_swbf2 = prediction
            .filter(|p| p.ahead())
            .and_then(|p| p.swbf2_state());
        let tumbling = own_swbf2.map_or(wire_tumbling, |s| s.tumble.is_some());
        if tumbling || row[emitter::AIR] == 2.0 {
            return false;
        }
        if active_combo {
            return true;
        }
        let rolling = own_swbf2.map_or_else(
            || receiver.swbf2_display(slot, generation).is_some_and(|d| d.roll.is_some()),
            |s| s.roll.is_some(),
        );
        row[emitter::POSTURE] != 1.0 && !rolling
    } else {
        let seated = receiver
            .active_slots()
            .find(|(rslot, _)| rslot + 1 == emitter)
            .is_some_and(|(_, u)| u[r::SEAT_PRESENT] != 0.0);
        if seated || wire_tumbling || row[emitter::AIR] == 3.0 {
            return false;
        }
        if active_combo {
            return true;
        }
        let rolling = receiver.swbf2_display(slot, generation).is_some_and(|d| d.roll.is_some());
        row[emitter::POSTURE] != 1.0 && !rolling
    }
}

fn emitter_position(phase: &audio_control::phase::Phase, emitter: usize) -> [f64; 3] {
    phase.emitters.get(emitter).map_or([0.0; 3], |row| {
        [row[emitter::X], row[emitter::Y], row[emitter::Z]]
    })
}

/// World position of the local player's own emitter (used for 2005 `soundspace` lookup).
/// Tracks a mounted starfighter or exterior chair turret before falling back to infantry body,
/// so local and online space flights never leave acoustics stuck inside the capital ship hangar.
fn own_emitter_position(
    receiver: &Receiver,
    prediction: Option<&super::replay::Replay>,
) -> [f64; 3] {
    if let Some(crate::local::flight_view::OwnSpaceOverride::Pilot { matrix, .. }) =
        prediction.and_then(|p| p.space.as_ref()).and_then(|s| s.override_pose.as_ref())
    {
        return [matrix.elements[12], matrix.elements[13], matrix.elements[14]];
    }
    if let Some((frame, alpha)) = receiver.space.as_ref().and_then(|h| h.sample(receiver.clock.shown)) {
        if let Some(mount) = frame.mount {
            if let Some(hull) = frame.hulls.iter().find(|h| h.id == mount) {
                return std::array::from_fn(|i| {
                    hull.previous.position[i]
                        + alpha * (hull.current.position[i] - hull.previous.position[i])
                });
            }
        }
        if let Some(chair) = frame.chair {
            if let Some(turret) = frame.turrets.iter().find(|t| t.building == chair.building) {
                return turret.position;
            }
            return [chair.matrix[12], chair.matrix[13], chair.matrix[14]];
        }
    }
    prediction
        .and_then(|p| p.body.as_ref())
        .map_or_else(
            || {
                prediction
                    .and_then(|p| p.fleet.state.as_ref())
                    .map_or(receiver.own.position, |h| h.position)
            },
            |b| b.position,
        )
}

fn unit_position(receiver: &Receiver, slot: u32, generation: u32) -> Option<[f64; 3]> {
    if receiver.own.id == f64::from(slot) && receiver.own.generation == f64::from(generation) {
        return Some(receiver.own.position);
    }
    unit(receiver, slot, generation).map(|row| [row[r::POSITION], row[r::POSITION + 1], row[r::POSITION + 2]])
}

fn live_hero_emitter(receiver: &Receiver, slot: u32, generation: u32) -> Option<usize> {
    if receiver.own.alive
        && receiver.own.id == f64::from(slot)
        && receiver.own.generation == f64::from(generation)
    {
        return Some(OWN);
    }
    receiver
        .active_slots()
        .find(|(_, row)| {
            row[r::KIND] as u32 == k::SOLDIER
                && row[r::DEAD] == 0.0
                && row[r::ID] == f64::from(slot)
                && row[r::GENERATION] == f64::from(generation)
        })
        .map(|(rslot, _)| rslot + 1)
}

fn saber_owner_global_on(
    receiver: &Receiver,
    phase: &audio_control::phase::Phase,
    emitter: usize,
    slot: u32,
    generation: u32,
    thrown: bool,
    active_combo: bool,
) -> bool {
    if thrown {
        return true;
    }
    let Some(row) = phase.emitters.get(emitter) else {
        return false;
    };
    if row[emitter::ALIVE] == 0.0 || row[emitter::MOUNTED] != 0.0 {
        return false;
    }
    let tumbling = receiver
        .powers
        .as_deref()
        .and_then(|p| p.unit(slot, f64::from(generation)))
        .is_some_and(|p| p.tumble_phase != 0);
    if emitter == OWN {
        let local = receiver
            .infantry
            .filter(|s| s.id == slot && s.generation == f64::from(generation));
        if tumbling || row[emitter::AIR] == 2.0 || local.is_some_and(|s| s.tumble.is_some()) {
            return false;
        }
        if active_combo {
            return true;
        }
        let rolling = local.is_some_and(|s| s.roll.is_some())
            || receiver.swbf2_display(slot, generation).is_some_and(|d| d.roll.is_some());
        row[emitter::POSTURE] != 1.0 && !rolling
    } else {
        let seated = receiver
            .active_slots()
            .find(|(rslot, _)| rslot + 1 == emitter)
            .is_some_and(|(_, u)| u[r::SEAT_PRESENT] != 0.0);
        if seated || tumbling || row[emitter::AIR] == 3.0 {
            return false;
        }
        if active_combo {
            return true;
        }
        let rolling = receiver.swbf2_display(slot, generation).is_some_and(|d| d.roll.is_some());
        row[emitter::POSTURE] != 1.0 && !rolling
    }
}

fn resolve_hero_emitter(receiver: &Receiver, slot: u32, generation: u32) -> Option<usize> {
    if receiver.own.alive
        && receiver.own.id == f64::from(slot)
        && receiver.own.generation == f64::from(generation)
    {
        return Some(OWN);
    }
    receiver
        .active_slots()
        .find(|(_, row)| row[r::ID] == f64::from(slot) && row[r::GENERATION] == f64::from(generation))
        .map(|(rslot, _)| rslot + 1)
}

/// The spinning weapon in sound slot `weapon`, made fresh when the slot is new or now holds
/// another owner's or another class's gun. None when the table is full (no allocation).
fn spin_entry(spins: &mut Vec<Spin>, weapon: usize, owner: usize, class_hash: u32) -> Option<&mut Spin> {
    let fresh = Spin { weapon, owner, class_hash, shot: f64::NEG_INFINITY, timer: 0., winding: false };
    let at = match spins.iter().position(|s| s.weapon == weapon) {
        Some(at) => {
            if spins[at].owner != owner || spins[at].class_hash != class_hash {
                spins[at] = fresh;
            }
            at
        }
        None if spins.len() < spins.capacity() => {
            spins.push(fresh);
            spins.len() - 1
        }
        None => return None,
    };
    spins.get_mut(at)
}

/// This frame's state of every spinning weapon at audio time `now`: its barrels turn while
/// the trigger winds them up or rounds keep coming, and its barrel loop plays while rounds
/// come. A weapon whose barrels stopped leaves the table (the bank then fades both loops).
fn sync_spins(spins: &mut Vec<Spin>, now: f64, mut push: impl FnMut(audio_control::swbf2::vehicles::ChaingunInput)) {
    spins.retain(|spin| {
        let firing = now - spin.shot <= SPIN_FIRING;
        let spinning = firing || spin.winding;
        if spinning {
            push(audio_control::swbf2::vehicles::ChaingunInput {
                weapon: spin.weapon,
                owner: spin.owner,
                class_hash: spin.class_hash,
                spinning,
                firing,
            });
        }
        spinning
    });
}

/// The space a listener at `ear` takes (docs/formats.md, "Sound"): the one
/// he has while still inside one of its boxes, else the earliest box (in load
/// order) holding him, else none (the dry default).
fn listener_space(boxes: &[super::sound_data::SpaceBox], current: Option<usize>, ear: [f64; 3]) -> Option<usize> {
    if let Some(space) = current {
        if boxes.iter().any(|b| b.space == space && b.holds(ear)) {
            return current;
        }
    }
    boxes.iter().find(|b| b.holds(ear)).map(|b| b.space)
}

// Disappearance freezes followed one-shots at their last published point,
// detaches layers and rearms the shared owner's generation edge handling.
fn retire(phase: &mut audio_control::phase::Phase, id: usize) {
    let mut emitter = phase.emitters[id];
    emitter[emitter::ID] = id as f64;
    emitter[emitter::KIND] = 0.;
    phase.observe_emitter(&emitter);
    retire_weapon(phase, id);
    if id == OWN {
        retire_weapon(phase, OWN + 1);
    }
}

// Retiring a space hull stops its engine loop cleanly without re-firing `vehicles.rs`
// `DeathSound`, because `Frame::deaths` plays `play_space_destruction` at the death point.
fn retire_space_hull(phase: &mut audio_control::phase::Phase, id: usize) {
    if id >= audio_control::phase::RECORDS {
        return;
    }
    let primary = phase.entity_state[id].primary;
    if primary != audio_control::engine::SILENT {
        phase.stop(primary, 0.08);
        phase.entity_state[id].primary = audio_control::engine::SILENT;
        phase.entity_state[id].on = false;
        phase.entity_state[id].turning_off = false;
    }
    let mut emitter = phase.emitters[id];
    emitter[emitter::ID] = id as f64;
    emitter[emitter::KIND] = 0.;
    phase.observe_emitter(&emitter);
}

// A ready segment can request its successor before another game frame. Drain
// requests at both boundaries, preserving the runtime's prefetch generation.
// Dropping those requests when the next step clears output would stall music
// after its first decoded part even though the device continues to render.
fn submit_requests(runtime: &mut Runtime, assets: &super::stream_assets::Assets, batch: &mut Batch, refused: &mut u64) {
    let mut requests = [None; 128];
    for (slot, request) in requests.iter_mut().zip(&runtime.phase.streams.requests) {
        *slot = Some(*request);
    }
    for request in requests.into_iter().flatten() {
        if request.operation == request_kind::LOAD {
            if !assets.request(request) {
                runtime.refuse_stream(request);
                *refused += 1;
            }
        } else if request.operation == request_kind::RELEASE {
            for id in request.sample..request.sample + 3 {
                if batch.samples.len() < batch.samples.capacity() {
                    batch.samples.push((id, None));
                } else {
                    *refused += 1;
                }
            }
        }
    }
}

/// Which numbering a target's id is from. A Space battle numbers its craft and
/// its ships' systems apart, so the id alone does not tell one from the other.
#[derive(Clone, Copy, Debug, PartialEq)]
enum TargetKind {
    Marked,
    Craft,
    System,
}

impl TargetKind {
    fn of(name: ContactName) -> Self {
        match name {
            ContactName::Craft(_) => Self::Craft,
            ContactName::Building(_) => Self::System,
        }
    }
}

// Both games play a launcher's charge sound to its own player from the moment
// it has a target, through the lock and for as long as the lock holds, and
// stop it on the shot, the reload or the loss of the target. The seconds so
// far (up to `lock_time`) set its pitch. The tick its last round leaves, a
// launcher without a ShotDelay is neither firing nor reloading yet and still
// has its target: it is about to reload, not locking again.
fn lock_tone(lock_time: f64, state: &bfe_sim::gen::Weapon) -> Option<f64> {
    let about_to_reload = !state.can_shoot() && !state.empty();
    let locking = lock_time > 0. && state.lock_target_id >= 0. && state.reload_left <= 0. && state.wait <= 0. && !state.busy() && !about_to_reload;
    locking.then_some(state.lock_elapsed)
}

#[cfg(test)]
mod lock_tests {
    use super::lock_tone;
    use bfe_sim::gen::Weapon;

    // Craft 0 and ship system 0, both in their first life, are two targets.
    #[test]
    fn a_craft_and_a_ship_system_of_one_number_are_different_targets() {
        use super::{ContactName, TargetKind};
        assert_ne!((TargetKind::of(ContactName::Craft(0)), 0, 1), (TargetKind::of(ContactName::Building(0)), 0, 1));
        assert_eq!(TargetKind::of(ContactName::Craft(0)), TargetKind::of(ContactName::Craft(3)));
    }

    #[test]
    fn a_launcher_sounds_from_its_target_through_its_lock_until_it_fires() {
        let mut gun = Weapon { lock_target_id: -1., throw_time: -1., ..Default::default() };
        assert_eq!(lock_tone(1.5, &gun), None);
        gun.lock_target_id = 4.;
        assert_eq!(lock_tone(0., &gun), None);
        assert_eq!(lock_tone(1.5, &gun), Some(0.));
        (gun.lock_elapsed, gun.lock_complete) = (1.5, true);
        assert_eq!(lock_tone(1.5, &gun), Some(1.5));
        for stop in [|g: &mut Weapon| g.firing = true, |g: &mut Weapon| g.wait = 0.2, |g: &mut Weapon| g.reload_left = 2.,
            |g: &mut Weapon| g.lock_target_id = -1.,
            // The round has just left; the reload starts with the next tick.
            |g: &mut Weapon| (g.per_shot, g.clip, g.reserve) = (1., 0., 5.)]
        {
            let mut other = gun.clone();
            stop(&mut other);
            assert_eq!(lock_tone(1.5, &other), None);
        }
    }
}

/// One live item for the audio scene's mine timer (`scene_items`): a mine
/// with a fuse and a sound class, at its place on the field. No remaining
/// life travels on the wire, so the scene ages the fuse from first sight.
/// An inactive item still yields its row, clearing the timer.
fn audio_item_row(
    row: &[f64; r::STRIDE],
    classes: &[usize],
    timers: &[Option<f64>],
    combat_count: usize,
    deployed_ok: bool,
) -> Option<[f64; item::STRIDE]> {
    let id = row[r::ID];
    if !id.is_finite() || id < 0. || id.fract() != 0. {
        return None;
    }
    let definition = row[r::DEFINITION_ID];
    if !definition.is_finite() || definition < 0. || definition.fract() != 0. {
        return None;
    }
    // The same guard every other definition sounding here keeps: past the
    // combat registry only while the server names our deployed paths.
    if !(definition as usize <= combat_count || deployed_ok) {
        return None;
    }
    let span = timers.get(definition as usize).copied().flatten()?;
    let class = classes.get(definition as usize).copied().filter(|class| *class != usize::MAX)?;
    let mut out = [0.; item::STRIDE];
    out[item::ID] = id;
    out[item::CLASS] = class as f64;
    out[item::X..item::X + 3].copy_from_slice(&row[r::POSITION..r::POSITION + 3]);
    out[item::GONE] = (row[r::ACTIVE] == 0.) as u8 as f64;
    out[item::LIFE] = f64::INFINITY;
    out[item::SPAN] = span;
    out[item::PRESENT] = (row[r::ACTIVE] != 0.) as u8 as f64;
    out[item::MINE_BASE] = 1.;
    Some(out)
}

/// What tells a live item's sound class and fuse: both by definition id.
struct ItemFuses<'a> {
    classes: &'a [usize],
    timers: &'a [Option<f64>],
    combat_count: usize,
    deployed_ok: bool,
}

/// Feed one frame of live timed items to the audio scene, by their wire
/// id. Last frame's are cleared first, so a bomb that left the table
/// stops ticking on the frame it goes; a re-used id under a new
/// generation restarts its fuse state. `lives` and `fed` are the caller's
/// kept buffers, re-used every frame. With no fuses (`timers` empty, the
/// 2005 battles this release) nothing is fed.
fn feed_item_timers<'a>(
    items: &mut [[f64; item::STRIDE]],
    states: &mut [audio_control::scene::ItemState],
    count: &mut usize,
    rows: impl Iterator<Item = &'a [f64; r::STRIDE]>,
    fuses: &ItemFuses,
    lives: &mut [Option<f64>],
    fed: &mut Vec<usize>,
) {
    for id in fed.drain(..) {
        items[id][item::PRESENT] = 0.;
    }
    for row in rows {
        let Some(out) = audio_item_row(row, fuses.classes, fuses.timers, fuses.combat_count, fuses.deployed_ok) else {
            continue;
        };
        let id = out[item::ID] as usize;
        if id >= items.len() || id >= states.len() || id >= lives.len() {
            continue;
        }
        if lives[id] != Some(row[r::GENERATION]) {
            lives[id] = Some(row[r::GENERATION]);
            states[id] = Default::default();
        }
        items[id] = out;
        *count = (*count).max(id + 1);
        fed.push(id);
    }
}

#[cfg(test)]
mod item_timer_tests {
    use super::{audio_item_row, feed_item_timers, item, r, ItemFuses};

    #[test]
    fn a_timed_mine_reaches_the_audio_scene_with_its_fuse() {
        let classes = [usize::MAX, usize::MAX, usize::MAX, 9];
        let timers = [None, None, None, Some(5.0)];
        let mut row = [0.; r::STRIDE];
        row[r::ID] = 5.;
        row[r::GENERATION] = 2.;
        row[r::ACTIVE] = 1.;
        row[r::DEFINITION_ID] = 3.;
        row[r::POSITION..r::POSITION + 3].copy_from_slice(&[1., 2., 3.]);
        let out = audio_item_row(&row, &classes, &timers, 3, false).expect("a timed mine is fed");
        assert_eq!(out[item::ID], 5.);
        assert_eq!(out[item::CLASS], 9.);
        assert_eq!([out[item::X], out[item::Y], out[item::Z]], [1., 2., 3.]);
        assert_eq!(out[item::PRESENT], 1.);
        assert_eq!(out[item::MINE_BASE], 1.);
        assert_eq!(out[item::SPAN], 5.);
        assert_eq!(out[item::GONE], 0.);
        // No remaining life travels on the wire: the scene ages it itself.
        assert!(!out[item::LIFE].is_finite());
        // Gone from the field: the row clears the timer instead of ticking.
        row[r::ACTIVE] = 0.;
        let out = audio_item_row(&row, &classes, &timers, 3, false).expect("an inactive mine still clears");
        assert_eq!(out[item::PRESENT], 0.);
        // A mine with no fuse (a land mine) and an unknown class are not fed.
        row[r::ACTIVE] = 1.;
        row[r::DEFINITION_ID] = 2.;
        assert_eq!(audio_item_row(&row, &classes, &timers, 3, false), None);
        row[r::DEFINITION_ID] = 3.;
        assert_eq!(audio_item_row(&row, &[usize::MAX; 4], &timers, 3, false), None);
        // An id past the combat registry sounds only while the server
        // names this client's deployed paths, like every other definition.
        assert_eq!(audio_item_row(&row, &classes, &timers, 2, false), None);
        assert!(audio_item_row(&row, &classes, &timers, 2, true).is_some());
    }

    fn bomb(id: f64, generation: f64) -> [f64; r::STRIDE] {
        let mut row = [0.; r::STRIDE];
        row[r::ID] = id;
        row[r::GENERATION] = generation;
        row[r::ACTIVE] = 1.;
        row[r::DEFINITION_ID] = 3.;
        row
    }

    #[test]
    fn a_frame_feeds_its_bombs_and_the_next_clears_the_gone() {
        let classes = [usize::MAX, usize::MAX, usize::MAX, 9];
        let timers = [None, None, None, Some(5.0)];
        let fuses = ItemFuses { classes: &classes, timers: &timers, combat_count: 3, deployed_ok: false };
        let mut items = vec![[0.; item::STRIDE]; 8];
        let mut states = vec![audio_control::scene::ItemState::default(); 8];
        let mut lives = vec![None; 8];
        let mut fed = Vec::new();
        let mut count = 0;
        // Two bombs on the field at once, each under its own wire id.
        let rows = [bomb(3., 1.), bomb(5., 1.)];
        feed_item_timers(&mut items, &mut states, &mut count, rows.iter(), &fuses, &mut lives, &mut fed);
        assert_eq!(items[3][item::PRESENT], 1.);
        assert_eq!(items[5][item::PRESENT], 1.);
        assert_eq!(items[5][item::SPAN], 5.);
        assert_eq!(count, 6);
        assert_eq!(lives[3], Some(1.));
        assert_eq!(lives[5], Some(1.));
        // The next frame without the first bomb clears it on that frame;
        // the second keeps ticking.
        let rows = [bomb(5., 1.)];
        feed_item_timers(&mut items, &mut states, &mut count, rows.iter(), &fuses, &mut lives, &mut fed);
        assert_eq!(items[3][item::PRESENT], 0.);
        assert_eq!(items[5][item::PRESENT], 1.);
        // The same id back under a new generation starts a new life.
        let rows = [bomb(5., 2.)];
        feed_item_timers(&mut items, &mut states, &mut count, rows.iter(), &fuses, &mut lives, &mut fed);
        assert_eq!(items[5][item::PRESENT], 1.);
        assert_eq!(lives[5], Some(2.));
        // A 2005 battle carries no fuses this release: nothing is fed,
        // and last frame's rows are still cleared.
        feed_item_timers(&mut items, &mut states, &mut count, rows.iter(), &ItemFuses { timers: &[], ..fuses }, &mut lives, &mut fed);
        assert_eq!(items[5][item::PRESENT], 0.);
        assert!(fed.is_empty());
    }
}

fn retire_weapon(phase: &mut audio_control::phase::Phase, id: usize) {
    let mut row = [0.; weapon::STRIDE];
    row[weapon::ID] = id as f64;
    row[weapon::OWNER] = -1.;
    phase.observe_weapon(&row);
}

// presentEntityEvent's `game.units.byId(id)` with its generation check.
fn unit(receiver: &Receiver, id: u32, generation: u32) -> Option<&[f64; r::STRIDE]> {
    receiver
        .active()
        .find(|row| row[r::ID] == id as f64 && row[r::GENERATION] == generation as f64)
}

// Wire registries are one-based; zero and ids past the table name nothing.
// A present entry may still be the sound manifest's missing-class sentinel.
fn registered(table: &[usize], id: usize) -> Option<usize> {
    table.get(id.checked_sub(1)?).copied()
}

/// applyWorldSummary's post sounds: a post that changed hands is captured by
/// its new team or lost by its old one; a destructible post whose building
/// died goes inactive with its owner kept and is lost by that owner, as the
/// local battle's CommandPost.destroy event is. The
/// first sample of a post only initializes it.
fn apply_post_summary(
    posts: &mut [(usize, [f64; post::STRIDE])],
    post_counts: &mut [[f64; 16]],
    building: &[bool],
    effects: &mut Vec<[f64; event::STRIDE]>,
    b: &[u8],
) {
    let id = u16::from_le_bytes([b[0], b[1]]) as usize;
    let Some((slot, (_, p))) = posts.iter_mut().enumerate().find(|(_, p)| p.0 == id) else { return };
    let old = p[post::TEAM];
    let team = b[2] as f64;
    let active = b[21] != 0;
    let lost = p[post::ACTIVE] != 0. && !active && building.get(slot).copied().unwrap_or(false);
    if p[post::PRESENT] != 0. && (team != old || lost) && effects.len() < effects.capacity() {
        let mut e = [0.; event::STRIDE];
        e[event::KIND] = event_kind::POST as f64;
        e[event::OWNER] = slot as f64;
        e[event::VALUE] = if team != old && team != 0. { team } else { old };
        e[event::SECONDS] = if team != old && team != 0. { 0. } else { 2. };
        effects.push(e);
    }
    p[post::PRESENT] = 1.;
    p[post::TEAM] = team;
    p[post::ACTIVE] = b[21] as f64;
    p[post::CONTESTED] = b[20] as f64;
    p[post::PROGRESS] = f64::from_le_bytes(b[4..12].try_into().unwrap());
    p[post::NEUTRALIZE] = f64::from_le_bytes(b[12..20].try_into().unwrap());
    if let Some(counts) = post_counts.get_mut(slot) {
        counts.fill(0.);
        if b.len() >= 23 {
            let n = b[22] as usize;
            for i in 0..n {
                let at = 23 + i * 3;
                if at + 3 > b.len() {
                    break;
                }
                let t = b[at] as usize;
                let count = u16::from_le_bytes([b[at + 1], b[at + 2]]) as f64;
                if t < counts.len() {
                    counts[t] = count;
                }
            }
        }
    }
}

#[cfg(test)]
mod post_tests {
    use super::*;

    fn summary(id: u16, team: u8, active: u8) -> [u8; 23] {
        let mut b = [0u8; 23];
        b[0..2].copy_from_slice(&id.to_le_bytes());
        b[2] = team;
        b[21] = active;
        b
    }

    fn summary_with_counts(
        id: u16,
        team: u8,
        progress: f64,
        neutralize: f64,
        contested: u8,
        active: u8,
        counts: &[(u8, u16)],
    ) -> Vec<u8> {
        let mut b = Vec::with_capacity(23 + counts.len() * 3);
        b.extend_from_slice(&id.to_le_bytes());
        b.push(team);
        b.push(0); // toward
        b.extend_from_slice(&progress.to_le_bytes());
        b.extend_from_slice(&neutralize.to_le_bytes());
        b.push(contested);
        b.push(active);
        b.push(counts.len() as u8);
        for &(t, n) in counts {
            b.push(t);
            b.extend_from_slice(&n.to_le_bytes());
        }
        b
    }

    #[test]
    fn a_destroyed_building_post_is_announced_lost_by_its_owner() {
        let mut posts = vec![(1, [0.; post::STRIDE]), (2, [0.; post::STRIDE])];
        let mut counts = vec![[0.; 16]; 2];
        let building = [true, false];
        let mut events = Vec::with_capacity(8);
        for id in [1, 2] {
            apply_post_summary(&mut posts, &mut counts, &building, &mut events, &summary(id, 2, 1));
        }
        assert!(events.is_empty(), "the first sample only initializes");
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &summary(2, 2, 0));
        assert!(events.is_empty(), "a post without a building going inactive is not a loss");
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &summary(1, 2, 0));
        assert_eq!(events.len(), 1);
        assert_eq!((events[0][event::OWNER], events[0][event::VALUE], events[0][event::SECONDS]), (0., 2., 2.));
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &summary(1, 2, 0));
        assert_eq!(events.len(), 1, "announced once");
    }

    #[test]
    fn post_summary_decodes_team_counts_and_clears_stale_entries() {
        let mut posts = vec![(1, [0.; post::STRIDE])];
        let mut counts = vec![[0.; 16]; 1];
        let building = [false];
        let mut events = Vec::with_capacity(8);
        let pkt = summary_with_counts(1, 2, 0.0, 0.35, 0, 1, &[(1, 2), (2, 1)]);
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &pkt);
        assert_eq!(counts[0][1], 2.0);
        assert_eq!(counts[0][2], 1.0);
        assert_eq!(posts[0].1[post::NEUTRALIZE], 0.35);

        let empty = summary_with_counts(1, 0, 0.4, 0.0, 0, 1, &[(1, 1)]);
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &empty);
        assert_eq!(counts[0][1], 1.0);
        assert_eq!(counts[0][2], 0.0, "absent teams must clear to zero");
        assert_eq!(events.len(), 1, "team 2 -> 0 transition emits lost event");
        assert_eq!((events[0][event::VALUE], events[0][event::SECONDS]), (2.0, 2.0));

        let captured = summary_with_counts(1, 1, 0.0, 0.0, 0, 1, &[]);
        apply_post_summary(&mut posts, &mut counts, &building, &mut events, &captured);
        assert_eq!(counts[0][1], 0.0);
        assert_eq!(events.len(), 2, "team 0 -> 1 transition emits capture event");
        assert_eq!((events[1][event::VALUE], events[1][event::SECONDS]), (1.0, 0.0));
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    // A frame may publish up to COMMANDS words of its own; stream completions
    // received after that must not take the batch past the device's reserve.
    #[test]
    fn a_chaingun_spins_while_wound_up_or_firing_and_its_barrel_loops_only_while_rounds_come() {
        let mut spins = Vec::with_capacity(4);
        let mut sent = Vec::new();
        // The player's trigger winds the barrels up before any round leaves: spinning, not firing.
        spin_entry(&mut spins, OWN, OWN, 7).unwrap().winding = true;
        sync_spins(&mut spins, 0.0, |i| sent.push((i.weapon, i.class_hash, i.spinning, i.firing)));
        assert_eq!(sent, [(OWN, 7, true, false)]);
        // Rounds come (the player's and a bot's): both spin and fire.
        spin_entry(&mut spins, OWN, OWN, 7).unwrap().shot = 0.5;
        spin_entry(&mut spins, 3, 3, 7).unwrap().shot = 0.5;
        sent.clear();
        sync_spins(&mut spins, 0.6, |i| sent.push((i.weapon, i.class_hash, i.spinning, i.firing)));
        assert_eq!(sent, [(OWN, 7, true, true), (3, 7, true, true)]);
        // The bot's rounds stop: it leaves the table; the player still holds the trigger.
        sent.clear();
        sync_spins(&mut spins, 0.5 + SPIN_FIRING + 0.01, |i| sent.push((i.weapon, i.class_hash, i.spinning, i.firing)));
        assert_eq!(sent, [(OWN, 7, true, false)]);
        assert_eq!(spins.len(), 1);
        // Released: nothing is sent and the table is empty.
        spins[0].winding = false;
        sent.clear();
        sync_spins(&mut spins, 2.0, |i| sent.push((i.weapon, i.class_hash, i.spinning, i.firing)));
        assert!(sent.is_empty() && spins.is_empty());
        // Another class in the same slot starts fresh; a full table refuses without growing.
        spin_entry(&mut spins, 3, 3, 7).unwrap().shot = 5.0;
        assert_eq!(spin_entry(&mut spins, 3, 3, 9).unwrap().shot, f64::NEG_INFINITY);
        for w in 10..13 {
            spin_entry(&mut spins, w, w, 7).unwrap();
        }
        assert!(spin_entry(&mut spins, 20, 20, 7).is_none());
        assert_eq!(spins.capacity(), 4);
    }

    #[test]
    fn the_listener_keeps_his_space_while_inside_it_else_takes_the_earliest_box() {
        use super::super::sound_data::SpaceBox;
        let at = |x: f64, space: usize| SpaceBox { matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, 0., 0., 1.], size: [5., 5., 5.], space };
        let boxes = [at(0., 1), at(4., 2)];
        assert_eq!(listener_space(&boxes, None, [100., 0., 0.]), None);
        assert_eq!(listener_space(&boxes, None, [3., 0., 0.]), Some(1));
        // Inside both: the space he has stays; entering fresh, the earliest box wins.
        assert_eq!(listener_space(&boxes, Some(2), [3., 0., 0.]), Some(2));
        assert_eq!(listener_space(&boxes, None, [8., 0., 0.]), Some(2));
        assert_eq!(listener_space(&boxes, Some(1), [8., 0., 0.]), Some(2));
        assert_eq!(listener_space(&boxes, Some(1), [20., 0., 0.]), None);
    }
    #[test]
    fn a_full_frame_batch_reaches_the_device_without_overrunning_it() {
        let mut output = Output::new(48000., 2, false, false, false, false, Default::default());
        output.reserve_controls(COMMANDS);
        let mail = Arc::new(Mailbox::new());
        let batch = unsafe { &mut *mail.slots[0].get() };
        batch.commands.resize(COMMANDS - READY_WORDS - 1, 0.);
        // Accepted completions, each a stream bind and its start, while there is room.
        while batch.room_for_ready() {
            batch.commands.extend_from_slice(&[0.; READY_WORDS]);
        }
        assert!(batch.commands.len() <= COMMANDS);
        mail.write.store(1, Ordering::Release);
        let mut live = LiveOutput { output: Box::new(output), mail, next: 0, volume: 1., headless: false };
        live.quantum();
    }

    #[test]
    fn space_frame_wires_fighters_turrets_hits_doors_without_144hz_double_fire() {
        use audio_control::swbf2::{vehicles::DoorEvent, zero_hash, Swbf2Class};
        use bfe_sim::space::{
            flight::{SpaceFlightState, SpaceTrick},
            observations::{Contact, Round},
        };
        use crate::local::space::{Aim, Counts, Destruction, Frame, History, Hull, HullWeapon, Pose};

        let mut runtime = Runtime::new_for_family(7, bfe_family::GameFamily::Swbf2);
        let mut output = Output::new(48000., 2, false, false, false, false, false);
        output.reserve_controls(COMMANDS);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.voices.reserve_samples(16);
        let imp = |rt: &mut Runtime, kind: usize, row: &[f64]| {
            rt.input[..row.len()].copy_from_slice(row);
            rt.import(kind, row.len());
        };
        let mut bus = [f64::NAN; bus::STRIDE];
        bus[bus::GAIN] = 1.0;
        imp(&mut runtime, import::BUS, &bus);
        for s in 0..10 {
            let target = output.voices.sample_storage(s, 4800, 48000.);
            target.fill(0.25);
            imp(&mut runtime, import::SAMPLE, &[s as f64, 0.1, 48000., 1.0, 1.0]);
            imp(&mut runtime, import::ENTRY, &[s as f64, 1.0, 0.0, 0.0]);
            let mut snd = [f64::NAN; sound::STRIDE];
            snd[sound::KIND] = 1.0;
            snd[sound::BUS] = 0.0;
            snd[sound::GAIN] = 0.9;
            snd[sound::PITCH] = 1.0;
            snd[sound::MODE3D] = 1.0;
            snd[sound::MIN_DISTANCE] = 10.0;
            snd[sound::MAX_DISTANCE] = 200.0;
            snd[sound::MUTE_DISTANCE] = 400.0;
            snd[sound::ROLL_OFF] = 1.0;
            snd[sound::PRIORITY] = 0.8;
            snd[sound::LOOP] = if matches!(s, 2 | 3 | 6) { 1.0 } else { 0.0 };
            snd[sound::FIRST] = s as f64;
            snd[sound::COUNT] = 1.0;
            imp(&mut runtime, import::SOUND, &snd);
            runtime.phase.swbf2_mut().unwrap().sound_groups.push(0);
        }

        // Classes: 0=craft, 1=cannon, 2=turret, 3=chaingun, 4=bolt_ord, 5=boom_exp, 6=door
        let register = |rt: &mut Runtime, name: &str, row: [f64; class::STRIDE], ext: Swbf2Class| -> usize {
            let cid = rt.phase.classes.len();
            rt.input[..row.len()].copy_from_slice(&row);
            rt.import(import::CLASS, row.len());
            let sw = rt.phase.swbf2_mut().unwrap();
            sw.classes.push(ext);
            sw.register_class_hash(zero_hash(name), cid);
            cid
        };
        let mut r0 = [-1.; class::STRIDE];
        r0[class::DEATH] = 8.;
        r0[class::ENGINE] = 9.;
        let mut e0 = Swbf2Class::default();
        e0.trick_sound = 1;
        register(&mut runtime, "craft_alpha", r0, e0);

        let mut r1 = [-1.; class::STRIDE];
        r1[class::FIRE] = 0.;
        let mut e1 = Swbf2Class::default();
        e1.ordnance_class = 4;
        register(&mut runtime, "wpn_alpha", r1, e1);

        let r2 = [-1.; class::STRIDE];
        register(&mut runtime, "tur_alpha", r2, Swbf2Class::default());

        let r3 = [-1.; class::STRIDE];
        let mut e3 = Swbf2Class::default();
        e3.warm_up = 2;
        e3.barrel = 3;
        register(&mut runtime, "wpn_spin", r3, e3);

        let mut r4 = [-1.; class::STRIDE];
        r4[class::IMPACT] = 4.;
        r4[class::ORDNANCE] = 6.;
        let mut e4 = Swbf2Class::default();
        e4.explosion_class = 5;
        register(&mut runtime, "ord_alpha", r4, e4);

        let mut r5 = [-1.; class::STRIDE];
        r5[class::EXPLOSION] = 5.;
        register(&mut runtime, "exp_alpha", r5, Swbf2Class::default());

        let r6 = [-1.; class::STRIDE];
        let mut e6 = Swbf2Class::default();
        e6.door_open = 7;
        register(&mut runtime, "door_alpha", r6, e6);

        runtime.phase.swbf2_mut().unwrap().finalize_lookups();

        let prepared = Prepared {
            runtime,
            output,
            actor_classes: Vec::new(),
            weapon_classes: Vec::new(),
            combat_classes: Vec::new(),
            item_timers: Vec::new(),
            turret_fire: Vec::new(),
            combat_count: usize::MAX,
            deployed: Vec::new(),
            stations: Vec::new(),
            posts: Vec::new(),
            post_building: Vec::new(),
            voice_segments: Vec::new(),
            prediction_weapons: Vec::new(),
            actor_limits: Vec::new(),
            swbf2_hero_classes: Vec::new(),
            music: Vec::new(),
            streams: super::super::stream_assets::Assets::new(Vec::new(), Vec::new()),
            enhanced: Vec::new(),
            enhanced_base: 16,
            headphones: None,
            sound_names: (0..10).map(|i| format!("s{i}")).collect(),
            spaces: Vec::new(),
            space_boxes: Vec::new(),
            water_level: f64::NEG_INFINITY,
            shown_water: None,
        };
        let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(bfe_sim::collision::CollisionOwner::new())));
        let mut sound = Sound::new(prepared, collision, 0);
        let mut history = History::new(Counts { fighters: 4, turrets: 2, rounds: 4, ..Default::default() });

        let mut frame = Frame::reserved(Counts { fighters: 4, turrets: 2, rounds: 4, ..Default::default() });
        frame.tick = 1;
        let mut weapons = [HullWeapon::default(); bfe_sim::space::flight::MAX_FIGHTER_WEAPONS];
        weapons[0] = HullWeapon {
            class: zero_hash("wpn_alpha"),
            fired: true,
            firing: false,
            ..Default::default()
        };
        frame.hulls.push(Hull {
            id: 0,
            generation: 1,
            class: zero_hash("craft_alpha"),
            team: 1,
            previous: Pose { position: [10., 0., 0.], ..Default::default() },
            current: Pose { position: [12., 0., 0.], ..Default::default() },
            health: 100.,
            max_health: 100.,
            max_speed: 80.,
            piloted: true,
            trick: SpaceTrick::BarrelLeft,
            state: SpaceFlightState::Flying,
            weapon_count: 1,
            weapons,
            ..Default::default()
        });
        frame.turrets.push(Aim {
            building: 0,
            class: zero_hash("tur_alpha"),
            weapon: zero_hash("wpn_spin"),
            position: [15., 0., 0.],
            previous: [0., 0.],
            current: [0.2, 0.],
            yaw_rate: 1.5,
            pitch_rate: 1.5,
            alive: true,
            health: None,
            held: true,
            fired: true,
            firing: true,
            spinning: true,
            overheated: false,
            heat: 0.1,
            heat_threshold: 0.5,
        });
        frame.rounds.push((
            0,
            Round {
                serial: 10,
                weapon: zero_hash("wpn_alpha"),
                tick: 1,
                position: [20., 0., 0.],
                previous: [18., 0., 0.],
                active: false,
                contact: Some(Contact::default()),
                ..Default::default()
            },
        ));
        frame.rounds.push((
            1,
            Round {
                serial: 11,
                weapon: zero_hash("wpn_alpha"),
                tick: 1,
                position: [25., 0., 0.],
                previous: [22., 0., 0.],
                velocity: [40., 0., 0.],
                active: true,
                ..Default::default()
            },
        ));
        frame.deaths.push(Destruction {
            class: zero_hash("craft_alpha"),
            name: 0,
            position: [30., 0., 0.],
        });
        frame.door_events.push(DoorEvent::Open {
            class_hash: zero_hash("door_alpha"),
            position: [8., 0., 0.],
        });
        history.publish(&mut frame);

        let step_once = |sound: &mut Sound, history: &History, wall: f64, dt: f64, shown: f64| {
            sound.runtime.clear_output();
            let f = &mut sound.runtime.phase.frame;
            f.fill(0.0);
            f[frame::DT] = dt;
            f[frame::WALL_NOW] = wall;
            f[frame::NOW] = wall;
            f[frame::RATE] = 48000.0;
            f[frame::RUNNING] = 1.0;
            f[frame::MAX_VOICES] = 32.0;
            f[frame::VIRTUAL_VOICES] = 64.0;
            f[frame::FZ] = 1.0;
            f[frame::UY] = 1.0;
            f[frame::TEAM] = 1.0;
            f[frame::HUMAN] = 1.0;
            f[frame::EFFECTS_VOLUME] = 1.0;
            f[frame::AMBIENCE_VOLUME] = 1.0;
            f[frame::MUSIC_VOLUME] = 1.0;
            f[frame::VOICE_VOLUME] = 1.0;
            f[frame::INTERFACE_VOLUME] = 1.0;
            f[frame::CHANNELS] = 2.0;
            f[frame::OWN] = OWN as f64;
            sound.runtime.events.clear();
            if !sound.runtime.phase.started {
                let mut start = [0.; event::STRIDE];
                start[event::KIND] = event_kind::START as f64;
                sound.runtime.events.push(start);
            }
            use crate::{local::space::Chair, online::ship_gun::{Shot, Placed}};
            let predicted = std::collections::VecDeque::from([Shot {
                serial: 1, tick: 2, weapon: zero_hash("wpn_alpha"), barrel: 0, tracer: false,
                origin: [12., 0., 0.], velocity: [0., 0., 1200.],
            }]);
            let base = three::Matrix4::default();
            let chair = Chair { instance: 7, building: 7, class: 1, matrix: base.elements, center: [0.; 3], radius: 3. };
            let own = (shown == 1.).then_some(Placed { shots: &predicted, chair, base });
            sound.sync_space(history, shown, own);
            sound.runtime.step(&mut sound.queries);
        };

        step_once(&mut sound, &history, 0.02, 1.0 / 60.0, 1.0);
        let active_sounds: Vec<usize> = sound
            .runtime
            .phase
            .engine
            .voices
            .iter()
            .filter(|v| !v.done)
            .map(|v| v.sound)
            .collect();
        for expected in [0usize, 1, 2, 3, 4, 5, 6, 7, 8] {
            assert!(
                active_sounds.contains(&expected),
                "expected sound {expected} active in {active_sounds:?}"
            );
        }
        assert!(active_sounds.contains(&9));
        let started_after_tick1 = sound.runtime.phase.engine.stats[2];

        // A second render frame on the exact same sim tick (144 Hz vs 60 Hz) must not re-fire one-shots.
        step_once(&mut sound, &history, 0.03, 1.0 / 144.0, 1.0);
        assert_eq!(
            sound.runtime.phase.engine.stats[2],
            started_after_tick1,
            "same sim tick must not double-fire space one-shots"
        );

        // Online space snapshots carry weapon launches in `frame.launches` (hull.weapons[i].fired is false).
        // Each launch must trigger FireSound once per sim tick and never double-fire on repeat render frames.
        let mut online_frame = Frame::reserved(Counts { fighters: 4, turrets: 2, rounds: 4, ..Default::default() });
        online_frame.tick = 2;
        online_frame.prev_tick = Some(1);
        // Our predicted shot arrives after dismount, alongside another gun on the same ship.
        online_frame.launches.push((zero_hash("wpn_alpha"), [12., 0., 0.]));
        online_frame.launches.push((zero_hash("wpn_alpha"), [32., 0., 0.]));
        history.publish(&mut online_frame);

        let before_launch = sound.runtime.phase.engine.stats[2];
        step_once(&mut sound, &history, 0.05, 1.0 / 60.0, 2.0);
        let after_launch = sound.runtime.phase.engine.stats[2];
        assert_eq!(after_launch, before_launch + 1, "only the other gun should sound after leaving");
        assert!(!sound.runtime.phase.engine.voices.iter().any(|v| !v.done && v.sound == 9),
            "a missing hull must retire its engine");
        step_once(&mut sound, &history, 0.06, 1.0 / 144.0, 2.0);
        assert_eq!(
            sound.runtime.phase.engine.stats[2],
            after_launch,
            "online frame.launches must not double-fire on same sim tick"
        );

        let mut next = Frame::reserved(Counts { fighters: 1, ..Default::default() });
        next.tick = 3;
        next.hulls.push(Hull {
            id: 0, generation: 2, class: zero_hash("craft_alpha"), piloted: true,
            ..Default::default()
        });
        history.publish(&mut next);
        step_once(&mut sound, &history, 0.08, 1. / 60., 3.);
        assert!(sound.runtime.phase.engine.voices.iter().any(|v| !v.done && v.sound == 9));
        sound.reset_space_audio();
        assert!(sound.space_tick.is_none());
        assert!(!sound.runtime.phase.engine.voices.iter().any(|v| !v.done && v.sound == 9));
        assert_eq!(sound.runtime.phase.emitters[OWN + 1][emitter::KIND], 0.);
    }

    #[test]
    fn own_emitter_position_tracks_mounted_space_craft_and_chair_turret() {
        use crate::local::space::{Aim, Chair, Counts, Frame, History, Hull, Pose};

        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.own.position = [10., 2., 5.]; // stale hangar coordinates
        receiver.clock.shown = 10.5;

        let mut history = History::new(Counts { fighters: 2, turrets: 1, rounds: 1, ..Default::default() });
        let mut f1 = Frame::reserved(Counts { fighters: 2, turrets: 1, rounds: 1, ..Default::default() });
        f1.tick = 10;
        f1.mount = Some(1);
        f1.hulls.push(Hull {
            id: 1,
            generation: 1,
            previous: Pose { position: [1000., 20., 300.], ..Default::default() },
            current: Pose { position: [1020., 20., 300.], ..Default::default() },
            ..Default::default()
        });
        history.publish(&mut f1);
        let mut f2 = Frame::reserved(Counts { fighters: 2, turrets: 1, rounds: 1, ..Default::default() });
        f2.tick = 11;
        f2.prev_tick = Some(10);
        f2.mount = Some(1);
        f2.hulls.push(Hull {
            id: 1,
            generation: 1,
            previous: Pose { position: [1020., 20., 300.], ..Default::default() },
            current: Pose { position: [1040., 20., 300.], ..Default::default() },
            ..Default::default()
        });
        history.publish(&mut f2);
        receiver.space = Some(history);

        let craft_pos = own_emitter_position(&receiver, None);
        assert!(
            (craft_pos[0] - 1030.0).abs() < 1e-6 && (craft_pos[1] - 20.0).abs() < 1e-6,
            "mounted space craft must interpolate hull position instead of stale hangar position: {craft_pos:?}"
        );

        // Switch to a remote chair turret: OWN emitter follows the turret position.
        let mut f3 = Frame::reserved(Counts { fighters: 2, turrets: 1, rounds: 1, ..Default::default() });
        f3.tick = 12;
        f3.prev_tick = Some(11);
        f3.chair = Some(Chair {
            instance: 7,
            building: 7,
            class: 0,
            matrix: [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.],
            center: [0.; 3],
            radius: 3.0,
        });
        f3.turrets.push(Aim {
            building: 7,
            position: [450., 80., -200.],
            alive: true,
            held: true,
            ..Default::default()
        });
        receiver.space.as_mut().unwrap().publish(&mut f3);
        receiver.clock.shown = 12.0;

        let turret_pos = own_emitter_position(&receiver, None);
        assert_eq!(
            turret_pos,
            [450., 80., -200.],
            "chair turret operator must track turret position instead of stale infantry position"
        );
    }

    #[test]
    fn hero_audio_wires_player_and_bot_powers_and_sabers_without_double_play() {
        use audio_control::swbf2::{zero_hash, Swbf2Class};
        use bfe_sim::combat::powers::PowerEventKind;
        use bfe_sim::units::infantry::hero_audio::{
            HeroAudioSnapshot, HeroPowerEvent, HeroPowerHold, HeroSaberState, HeroSaberThrow,
        };

        let mut runtime = Runtime::new_for_family(13, bfe_family::GameFamily::Swbf2);
        let mut output = Output::new(48000., 2, false, false, false, false, false);
        output.reserve_controls(COMMANDS);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.voices.reserve_samples(1);
        runtime.phase.engine.samples.push(audio_control::engine::Sample {
            render_id: 0,
            duration: 1.0,
            rate: 48000.,
            scale: 1.,
            available: true,
        });
        let make_snd = |looping: bool| audio_control::engine::Sound {
            kind: 1,
            bus: usize::MAX,
            pitch: 1.,
            pitch_dev: 0.,
            gain: 0.85,
            gain_dev: 0.,
            reverb: 0.,
            looping,
            pan: 0.,
            mode3d: true,
            doppler: true,
            bias: 0.0001,
            priority: 0.5,
            curve: audio_control::engine::Curve { roll_in: 0., min: 15., mute: 80., max: 80., roll: 1. },
            probability: 1.,
            interval: 0.,
            interval_dev: 0.,
            random_position: false,
            cycle: -2,
            next: f64::NEG_INFINITY,
            stream: usize::MAX,
            entries: vec![audio_control::engine::Entry {
                id: 0,
                weight: 1.,
                interval: 0.,
                dev: 0.,
                next: f64::NEG_INFINITY,
            }],
        };
        // 0=push, 1=choke, 2=throw_launch, 3=throw_twirl, 4=saber_on, 5=saber_hum, 6=blast
        for (i, lp) in [(0, false), (1, false), (2, false), (3, true), (4, false), (5, true), (6, false)] {
            runtime.phase.engine.sounds.push(make_snd(lp));
            runtime.phase.swbf2_mut().unwrap().sound_groups.push(i as u32);
        }
        runtime.phase.classes = vec![[-1.; class::STRIDE]; 6];
        runtime.phase.swbf2_mut().unwrap().classes = vec![Swbf2Class::default(); 6];
        // 0=push, 1=choke, 2=throw, 3=throw_ord, 4=blade, 5=blast_exp
        runtime.phase.classes[0][class::FIRE] = 0.0;
        runtime.phase.classes[1][class::FIRE] = 1.0;
        runtime.phase.classes[2][class::FIRE] = 2.0;
        runtime.phase.classes[3][class::ORDNANCE] = 3.0;
        runtime.phase.classes[5][class::EXPLOSION] = 6.0;
        {
            let sw = runtime.phase.swbf2_mut().unwrap();
            sw.classes[2].ordnance_class = 3;
            sw.classes[4].explosion_class = 5;
            sw.classes[4].saber_turn_on = 4;
            sw.classes[4].saber_on_hum = 5;
            for (name, id) in [
                ("inv_push", 0),
                ("inv_choke", 1),
                ("inv_throw", 2),
                ("inv_throw_ord", 3),
                ("inv_blade", 4),
                ("inv_blast_exp", 5),
            ] {
                sw.register_class_hash(zero_hash(name), id);
            }
            sw.finalize_lookups();
        }

        let prepared = Prepared {
            runtime,
            output,
            streams: super::super::stream_assets::Assets::new(Vec::new(), Vec::new()),
            voice_segments: Vec::new(),
            actor_classes: Vec::new(),
            actor_limits: Vec::new(),
            swbf2_hero_classes: Vec::new(),
            weapon_classes: Vec::new(),
            prediction_weapons: Vec::new(),
            combat_classes: Vec::new(),
            item_timers: Vec::new(),
            turret_fire: Vec::new(),
            combat_count: usize::MAX,
            deployed: Vec::new(),
            stations: Vec::new(),
            posts: Vec::new(),
            post_building: Vec::new(),
            music: Vec::new(),
            spaces: Vec::new(),
            space_boxes: Vec::new(),
            water_level: f64::NEG_INFINITY,
            shown_water: None,
            enhanced: Vec::new(),
            enhanced_base: 0,
            headphones: None,
            sound_names: Vec::new(),
        };
        let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(bfe_sim::collision::CollisionOwner::new())));
        let mut sound = Sound::new(prepared, collision, 0);
        sound.output = None;

        // Build a Receiver with own player (slot 10, gen 1) and a bot hero (slot 20, gen 1).
        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.own.id = 10.0;
        receiver.own.generation = 1.0;
        receiver.own.alive = true;
        // Observe emitters OWN (player) and 1 (bot) directly on phase for unit test.
        sound.runtime.phase.emitters[OWN][emitter::ID] = OWN as f64;
        sound.runtime.phase.emitters[OWN][emitter::KIND] = 1.0;
        sound.runtime.phase.emitters[OWN][emitter::ALIVE] = 1.0;
        sound.runtime.phase.emitters[OWN][emitter::GENERATION] = 1.0;
        sound.runtime.phase.entity_count = OWN + 1;

        let mut snap = HeroAudioSnapshot::default();
        snap.power_latest = 2;
        snap.power_count = 2;
        snap.power_events[0] = Some(HeroPowerEvent {
            sequence: 1,
            tick: 1,
            caster_slot: 10,
            caster_generation: 1,
            caster_pos: [0.0, 0.0, 0.0],
            target_pos: None,
            weapon: zero_hash("inv_push"),
            target_weapon: 0,
            kind: PowerEventKind::Cast,
            bot: false,
        });
        snap.power_events[1] = Some(HeroPowerEvent {
            sequence: 2,
            tick: 1,
            caster_slot: 20,
            caster_generation: 1,
            caster_pos: [0.0, 0.0, -8.0],
            target_pos: None,
            weapon: zero_hash("inv_blade"),
            target_weapon: 0,
            kind: PowerEventKind::Cast,
            bot: true,
        });
        snap.hold_count = 1;
        snap.holds[0] = Some(HeroPowerHold {
            caster_slot: 20,
            caster_generation: 1,
            weapon: zero_hash("inv_choke"),
            caster_pos: [0.0, 0.0, -8.0],
            target_pos: [0.0, 0.0, -2.0],
            bot: true,
        });
        snap.throw_count = 1;
        snap.throws[0] = Some(HeroSaberThrow {
            owner_slot: 10,
            owner_generation: 1,
            launched: 1,
            weapon: zero_hash("inv_throw"),
            saber_weapon: zero_hash("inv_blade"),
            position: [0.0, 1.0, -5.0],
            velocity: [0.0, 0.0, -20.0],
            bot: false,
        });
        snap.saber_count = 1;
        snap.sabers[0] = Some(HeroSaberState {
            owner_slot: 10,
            owner_generation: 1,
            weapon_hash: zero_hash("inv_blade"),
            combo_hash: 0,
            state_hash: 1,
            blades_off: 0,
            thrown: false,
            position: [0.0, 0.0, 0.0],
            human: true,
        });
        receiver.hero_audio = Some(Box::new(snap));

        let step = |sound: &mut Sound, receiver: &Receiver, wall: f64, dt: f64| {
            sound.runtime.clear_output();
            let f = &mut sound.runtime.phase.frame;
            f.fill(0.0);
            f[frame::DT] = dt;
            f[frame::WALL_NOW] = wall;
            f[frame::NOW] = wall;
            f[frame::RATE] = 48000.0;
            f[frame::RUNNING] = 1.0;
            f[frame::MAX_VOICES] = 32.0;
            f[frame::VIRTUAL_VOICES] = 64.0;
            f[frame::FZ] = -1.0;
            f[frame::UY] = 1.0;
            f[frame::EFFECTS_VOLUME] = 1.0;
            f[frame::AMBIENCE_VOLUME] = 1.0;
            f[frame::MUSIC_VOLUME] = 1.0;
            f[frame::VOICE_VOLUME] = 1.0;
            f[frame::INTERFACE_VOLUME] = 1.0;
            f[frame::CHANNELS] = 2.0;
            f[frame::OWN] = OWN as f64;
            sound.runtime.events.clear();
            if !sound.runtime.phase.started {
                let mut start = [0.; event::STRIDE];
                start[event::KIND] = event_kind::START as f64;
                sound.runtime.events.push(start);
            }
            sound.sync_hero_audio(receiver);
            sound.runtime.step(&mut sound.queries);
        };

        step(&mut sound, &receiver, 0.02, 1.0 / 60.0);
        let live: Vec<usize> = sound
            .runtime
            .phase
            .engine
            .voices
            .iter()
            .filter(|v| !v.done)
            .map(|v| v.sound)
            .collect();
        for expected in [0usize, 1, 2, 3, 4, 5, 6] {
            assert!(live.contains(&expected), "expected hero sound {expected} active in {live:?}");
        }
        let started_tick1 = sound.runtime.phase.engine.stats[2];

        // Second render frame on the same snapshot must not replay one-shots.
        step(&mut sound, &receiver, 0.03, 1.0 / 144.0);
        assert_eq!(
            sound.runtime.phase.engine.stats[2],
            started_tick1,
            "same snapshot must not double-play hero power one-shots"
        );
    }

    #[test]
    fn saber_audio_follows_crouch_and_per_blade_mask_transitions() {
        use audio_control::swbf2::{zero_hash, Swbf2Class};
        use bfe_sim::units::infantry::hero_audio::{HeroAudioSnapshot, HeroSaberState};

        let mut runtime = Runtime::new_for_family(13, bfe_family::GameFamily::Swbf2);
        let mut output = Output::new(48000., 2, false, false, false, false, false);
        output.reserve_controls(COMMANDS);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.voices.reserve_samples(1);
        runtime.phase.engine.samples.push(audio_control::engine::Sample {
            render_id: 0,
            duration: 1.0,
            rate: 48000.,
            scale: 1.,
            available: true,
        });
        let make_snd = |looping: bool| audio_control::engine::Sound {
            kind: 1,
            bus: usize::MAX,
            pitch: 1.,
            pitch_dev: 0.,
            gain: 0.85,
            gain_dev: 0.,
            reverb: 0.,
            looping,
            pan: 0.,
            mode3d: true,
            doppler: true,
            bias: 0.0001,
            priority: 0.5,
            curve: audio_control::engine::Curve { roll_in: 0., min: 15., mute: 80., max: 80., roll: 1. },
            probability: 1.,
            interval: 0.,
            interval_dev: 0.,
            random_position: false,
            cycle: -2,
            next: f64::NEG_INFINITY,
            stream: usize::MAX,
            entries: vec![audio_control::engine::Entry {
                id: 0,
                weight: 1.,
                interval: 0.,
                dev: 0.,
                next: f64::NEG_INFINITY,
            }],
        };
        // 0=turn_on, 1=turn_off, 2=on_hum
        for (i, lp) in [(0, false), (1, false), (2, true)] {
            runtime.phase.engine.sounds.push(make_snd(lp));
            runtime.phase.swbf2_mut().unwrap().sound_groups.push(i as u32);
        }
        runtime.phase.classes = vec![[-1.; class::STRIDE]; 1];
        runtime.phase.swbf2_mut().unwrap().classes = vec![Swbf2Class::default(); 1];
        {
            let sw = runtime.phase.swbf2_mut().unwrap();
            sw.classes[0].saber_turn_on = 0;
            sw.classes[0].saber_turn_off = 1;
            sw.classes[0].saber_on_hum = 2;
            sw.register_class_hash(zero_hash("inv_quad_blade"), 0);
            sw.finalize_lookups();
        }
        let prepared = Prepared {
            runtime,
            output,
            streams: super::super::stream_assets::Assets::new(Vec::new(), Vec::new()),
            voice_segments: Vec::new(),
            actor_classes: Vec::new(),
            actor_limits: Vec::new(),
            swbf2_hero_classes: Vec::new(),
            weapon_classes: Vec::new(),
            prediction_weapons: Vec::new(),
            combat_classes: Vec::new(),
            item_timers: Vec::new(),
            turret_fire: Vec::new(),
            combat_count: usize::MAX,
            deployed: Vec::new(),
            stations: Vec::new(),
            posts: Vec::new(),
            post_building: Vec::new(),
            music: Vec::new(),
            spaces: Vec::new(),
            space_boxes: Vec::new(),
            water_level: f64::NEG_INFINITY,
            shown_water: None,
            enhanced: Vec::new(),
            enhanced_base: 0,
            headphones: None,
            sound_names: Vec::new(),
        };
        let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(
            bfe_sim::collision::CollisionOwner::new(),
        )));
        let mut sound = Sound::new(prepared, collision, 0);
        sound.output = None;

        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.own.id = 10.0;
        receiver.own.generation = 1.0;
        receiver.own.alive = true;
        sound.runtime.phase.emitters[OWN][emitter::ID] = OWN as f64;
        sound.runtime.phase.emitters[OWN][emitter::KIND] = 1.0;
        sound.runtime.phase.emitters[OWN][emitter::ALIVE] = 1.0;
        sound.runtime.phase.emitters[OWN][emitter::GENERATION] = 1.0;
        sound.runtime.phase.entity_count = OWN + 1;

        let idle_hash = zero_hash("IDLE");
        let set_saber = |receiver: &mut Receiver, state_hash: u32, blades_off: u8| {
            let mut snap = HeroAudioSnapshot::default();
            snap.saber_count = 1;
            snap.sabers[0] = Some(HeroSaberState {
                owner_slot: 10,
                owner_generation: 1,
                weapon_hash: zero_hash("inv_quad_blade"),
                combo_hash: 0,
                state_hash,
                blades_off,
                thrown: false,
                position: [0.0, 0.0, 0.0],
                human: true,
            });
            receiver.hero_audio = Some(Box::new(snap));
        };
        let step = |sound: &mut Sound, receiver: &Receiver, wall: f64| {
            sound.runtime.clear_output();
            let f = &mut sound.runtime.phase.frame;
            f.fill(0.0);
            f[frame::DT] = 1.0 / 60.0;
            f[frame::WALL_NOW] = wall;
            f[frame::NOW] = wall;
            f[frame::RATE] = 48000.0;
            f[frame::RUNNING] = 1.0;
            f[frame::MAX_VOICES] = 32.0;
            f[frame::VIRTUAL_VOICES] = 64.0;
            f[frame::FZ] = -1.0;
            f[frame::UY] = 1.0;
            f[frame::EFFECTS_VOLUME] = 1.0;
            f[frame::CHANNELS] = 2.0;
            f[frame::OWN] = OWN as f64;
            sound.runtime.events.clear();
            if !sound.runtime.phase.started {
                let mut start = [0.; event::STRIDE];
                start[event::KIND] = event_kind::START as f64;
                sound.runtime.events.push(start);
            }
            sound.sync_hero_audio(receiver);
            sound.runtime.step(&mut sound.queries);
        };
        let live_sounds = |sound: &Sound| -> Vec<usize> {
            sound
                .runtime
                .phase
                .engine
                .voices
                .iter()
                .filter(|v| !v.done)
                .map(|v| v.sound)
                .collect()
        };

        // 1. Spawn standing with 2 front blades lit (bits 2,3 off): TurnOn + hum play.
        set_saber(&mut receiver, idle_hash, 0b1100);
        step(&mut sound, &receiver, 0.02);
        let live = live_sounds(&sound);
        assert!(live.contains(&0) && live.contains(&2), "spawn 2-blade ignite: {live:?}");
        let hum_id = sound.runtime.phase.swbf2().unwrap().sabers.hum_voice(OWN);
        assert_ne!(hum_id, audio_control::engine::SILENT);

        // 2. Attack lights rear 2 blades (0b0011 -> 0b1111): plays TurnOn while keeping the SAME hum voice.
        let before_starts = sound.runtime.phase.engine.stats[2];
        set_saber(&mut receiver, zero_hash("SWING_ALL"), 0b0000);
        step(&mut sound, &receiver, 0.04);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().sabers.hum_voice(OWN), hum_id);
        assert_eq!(sound.runtime.phase.engine.stats[2], before_starts + 1, "rear blades ignite sound");

        // 3. Returning to idle extinguishes rear 2 blades (0b1111 -> 0b0011): plays TurnOff while keeping hum.
        let before_starts = sound.runtime.phase.engine.stats[2];
        set_saber(&mut receiver, idle_hash, 0b1100);
        step(&mut sound, &receiver, 0.06);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().sabers.hum_voice(OWN), hum_id);
        assert!(live_sounds(&sound).contains(&1), "rear blades extinguish sound");
        assert_eq!(sound.runtime.phase.engine.stats[2], before_starts + 1);

        // 4. Crouching in IDLE extinguishes all blades: plays TurnOff and stops hum.
        sound.runtime.phase.emitters[OWN][emitter::POSTURE] = 1.0;
        let before_starts = sound.runtime.phase.engine.stats[2];
        step(&mut sound, &receiver, 0.08);
        assert!(!sound.runtime.phase.swbf2().unwrap().sabers.blade_active(OWN));
        assert_eq!(sound.runtime.phase.engine.stats[2], before_starts + 1, "crouch TurnOffSound");

        // 5. Standing back up re-ignites front 2 blades: plays TurnOn and starts hum again.
        sound.runtime.phase.emitters[OWN][emitter::POSTURE] = 0.0;
        step(&mut sound, &receiver, 0.20);
        assert!(sound.runtime.phase.swbf2().unwrap().sabers.blade_active(OWN));
        assert_ne!(sound.runtime.phase.swbf2().unwrap().sabers.hum_voice(OWN), audio_control::engine::SILENT);
    }

    #[test]
    fn wire_online_hero_audio_drives_sabers_masks_combos_choke_throws_powers_contacts_and_cleanup() {
        use audio_control::swbf2::{
            zero_hash, ComboSoundSet, ComboSoundTrigger, ComboStateSounds, Swbf2Class,
        };
        use bfe_sim::combat::combo::LoopMode;
        use bfe_sim::wire::{
            melee::{CastPose, Display, MeleePose, TumblePose, ID_BASE, SCHEMA as MELEE_SCHEMA},
            thrown::{Launch, Throw, ID_BASE as THROW_ID_BASE, SCHEMA as THROW_SCHEMA},
        };

        let mut runtime = Runtime::new_for_family(19, bfe_family::GameFamily::Swbf2);
        let mut output = Output::new(48000., 2, false, false, false, false, false);
        output.reserve_controls(COMMANDS);
        for slot in 0..audio::output::VOICES {
            output.voice(slot, true);
        }
        output.voices.reserve_samples(1);
        runtime.phase.engine.samples.push(audio_control::engine::Sample {
            render_id: 0,
            duration: 1.0,
            rate: 48000.,
            scale: 1.,
            available: true,
        });
        let make_snd = |looping: bool| audio_control::engine::Sound {
            kind: 1,
            bus: usize::MAX,
            pitch: 1.,
            pitch_dev: 0.,
            gain: 0.85,
            gain_dev: 0.,
            reverb: 0.,
            looping,
            pan: 0.,
            mode3d: true,
            doppler: true,
            bias: 0.0001,
            priority: 0.5,
            curve: audio_control::engine::Curve { roll_in: 0., min: 15., mute: 80., max: 80., roll: 1. },
            probability: 1.,
            interval: 0.,
            interval_dev: 0.,
            random_position: false,
            cycle: -2,
            next: f64::NEG_INFINITY,
            stream: usize::MAX,
            entries: vec![audio_control::engine::Entry {
                id: 0,
                weight: 1.,
                interval: 0.,
                dev: 0.,
                next: f64::NEG_INFINITY,
            }],
        };
        // Sounds:
        // 0=turn_on, 1=turn_off, 2=on_hum, 3=swing_sfx, 4=saber_hit, 5=saber_deflect,
        // 6=push_cast, 7=choke_hold_loop, 8=throw_launch, 9=throw_twirl_loop.
        for (i, lp) in [
            (0, false),
            (1, false),
            (2, true),
            (3, false),
            (4, false),
            (5, false),
            (6, false),
            (7, true),
            (8, false),
            (9, true),
        ] {
            runtime.phase.engine.sounds.push(make_snd(lp));
            runtime.phase.swbf2_mut().unwrap().sound_groups.push(i as u32);
        }
        runtime.phase.classes = vec![[-1.; class::STRIDE]; 5];
        runtime.phase.swbf2_mut().unwrap().classes = vec![Swbf2Class::default(); 5];
        // 1: push power weapon, 2: choke power weapon, 3: throw weapon, 4: throw ordnance twirl
        runtime.phase.classes[1][class::FIRE] = 6.0;
        runtime.phase.classes[2][class::FIRE_LOOP] = 7.0;
        runtime.phase.classes[3][class::FIRE] = 8.0;
        runtime.phase.classes[4][class::ORDNANCE] = 9.0;
        let quad_blade = zero_hash("inv_quad_blade");
        let caster_blade = zero_hash("inv_caster_blade");
        let push_wpn = zero_hash("inv_push_wpn");
        let choke_wpn = zero_hash("inv_choke_wpn");
        let throw_wpn = zero_hash("inv_throw_wpn");
        let throw_ord = zero_hash("inv_throw_ord");
        let combo_hash = zero_hash("inv_combo");
        let idle_hash = zero_hash("IDLE");
        let swing_hash = zero_hash("SWING_ALL");
        {
            let sw = runtime.phase.swbf2_mut().unwrap();
            // 0: quad_blade & caster_blade (shared test blade class)
            sw.classes[0].saber_turn_on = 0;
            sw.classes[0].saber_turn_off = 1;
            sw.classes[0].saber_on_hum = 2;
            sw.classes[0].saber_hit = 4;
            sw.classes[0].saber_deflect = 5;
            // 3: throw weapon -> throw ordnance (4)
            sw.classes[3].ordnance_class = 4;

            sw.register_class_hash(quad_blade, 0);
            sw.register_class_hash(caster_blade, 0);
            sw.register_class_hash(push_wpn, 1);
            sw.register_class_hash(choke_wpn, 2);
            sw.register_class_hash(throw_wpn, 3);
            sw.register_class_hash(throw_ord, 4);
            let cidx = sw.combos.len();
            sw.combos.push(ComboSoundSet {
                combo_hash,
                states: vec![ComboStateSounds {
                    state_hash: swing_hash,
                    triggers: vec![ComboSoundTrigger { sound: 3, delay_s: 0.0 }],
                }],
            });
            sw.register_combo_hash(combo_hash, cidx);
            sw.finalize_lookups();
        }

        let hero_classes = vec![
            None,
            Some(super::super::sound_data::Swbf2HeroAudioClass {
                saber_weapon_hash: quad_blade,
                combo_hash,
                state_hashes: vec![idle_hash, swing_hash],
                throw_weapon_hash: throw_wpn,
            }),
            Some(super::super::sound_data::Swbf2HeroAudioClass {
                saber_weapon_hash: caster_blade,
                combo_hash,
                state_hashes: vec![idle_hash, swing_hash],
                throw_weapon_hash: 0,
            }),
        ];
        let prepared = Prepared {
            runtime,
            output,
            streams: super::super::stream_assets::Assets::new(Vec::new(), Vec::new()),
            voice_segments: Vec::new(),
            actor_classes: Vec::new(),
            actor_limits: vec![[300., 9., 0.]; 3],
            swbf2_hero_classes: hero_classes,
            weapon_classes: Vec::new(),
            prediction_weapons: Vec::new(),
            combat_classes: Vec::new(),
            item_timers: Vec::new(),
            turret_fire: Vec::new(),
            combat_count: usize::MAX,
            deployed: Vec::new(),
            stations: Vec::new(),
            posts: Vec::new(),
            post_building: Vec::new(),
            music: Vec::new(),
            spaces: Vec::new(),
            space_boxes: Vec::new(),
            water_level: f64::NEG_INFINITY,
            shown_water: None,
            enhanced: Vec::new(),
            enhanced_base: 0,
            headphones: None,
            sound_names: Vec::new(),
        };
        let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(
            bfe_sim::collision::CollisionOwner::new(),
        )));
        let mut sound = Sound::new(prepared, collision, 0);
        sound.output = None;

        // Pure online Receiver: zero IA side channels (`hero_audio`, `contacts`, `infantry`, `powers` all None).
        let mut receiver = Receiver::new(serde_json::json!({}));
        assert!(receiver.hero_audio.is_none());
        assert!(receiver.contacts.is_none());
        assert!(receiver.infantry.is_none());
        assert!(receiver.powers.is_none());
        receiver.epoch = 1.0;
        receiver.clock.shown = 105.0;
        receiver.own.id = 10.0;
        receiver.own.generation = 1.0;
        receiver.own.alive = true;
        receiver.own.class = 1;
        receiver.own.tick = 105.0;
        // Remote caster hero at slot 20, gen 2, class 2 (receiver slot 0 => emitter 1).
        let mut remote_row = [0.; r::STRIDE];
        remote_row[r::KIND] = k::SOLDIER as f64;
        remote_row[r::ID] = 20.0;
        remote_row[r::GENERATION] = 2.0;
        remote_row[r::CLASS_ID] = 2.0;
        remote_row[r::POSITION] = 4.0;
        remote_row[r::HEALTH] = 100.0;
        remote_row[r::DEAD] = 0.0;
        receiver.set_test_row(0, remote_row);

        let push_display = |receiver: &mut Receiver, slot: u32, gen: u32, display: Display| {
            let mut bytes = Vec::new();
            display.encode_into(&mut bytes);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SUMMARY as f64;
            row[r::SCHEMA] = MELEE_SCHEMA;
            row[r::ID] = ID_BASE + f64::from(slot);
            row[r::GENERATION] = f64::from(gen);
            receiver.publications.push(&row, &bytes);
        };
        let push_throw = |receiver: &mut Receiver, slot: u32, gen: u32, throw: Throw| {
            let mut bytes = Vec::new();
            throw.encode_into(&mut bytes);
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::SUMMARY as f64;
            row[r::SCHEMA] = THROW_SCHEMA;
            row[r::ID] = THROW_ID_BASE + f64::from(slot);
            row[r::GENERATION] = f64::from(gen);
            receiver.publications.push(&row, &bytes);
        };
        let mut next_event_id = 1.0;
        let mut push_schema8 = |receiver: &mut Receiver, tick: f64, json: &str| {
            let mut row = [0.; r::STRIDE];
            row[r::KIND] = k::COMBAT as f64;
            row[r::SCHEMA] = 8.0;
            row[r::ID] = next_event_id;
            next_event_id += 1.0;
            row[r::TICK] = tick;
            receiver.publications.push(&row, json.as_bytes());
        };

        let listener = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        let step = |sound: &mut Sound, receiver: &mut Receiver| {
            sound.advance_test_clock(800);
            sound.frame_for_test(receiver, &listener, 1.0 / 60.0, None, ([100., 100., 100., 100.], false, 0));
            receiver.publications.clear();
            sound.drain_test_mailbox();
        };
        let live_sounds = |sound: &Sound| -> Vec<usize> {
            sound.runtime.phase.engine.voices.iter().filter(|v| !v.done).map(|v| v.sound).collect()
        };

        // 1. Own quad-blade hero spawns with 2 blades lit (0b1100 off), remote caster starts
        // with 0 blades lit (0b1111 off) and holding Force Choke; also send power cast, burn (ignored),
        // and melee hit/deflect contact events.
        push_display(&mut receiver, 10, 1, Display {
            melee: Some(MeleePose { state: 0, origin: 100., loop_mode: LoopMode::Wrap, clip_len: 1., blades_off: 0b1100, reaction: None, swing_turn: 0. }),
            ..Display::default()
        });
        push_display(&mut receiver, 20, 2, Display {
            melee: Some(MeleePose { state: 0, origin: 100., loop_mode: LoopMode::Wrap, clip_len: 1., blades_off: 0b1111, reaction: None, swing_turn: 0. }),
            cast: Some(CastPose { weapon: choke_wpn, fire_anim: 0, origin: 100., holding: true }),
            ..Display::default()
        });
        push_schema8(&mut receiver, 104., &format!(
            r#"{{"kind":"power","action":"cast","weaponId":{push_wpn},"ownerId":20,"ownerGeneration":2,"position":[4,0,0]}}"#
        ));
        push_schema8(&mut receiver, 104., &format!(
            r#"{{"kind":"power","action":"burn","weaponId":{push_wpn},"ownerId":20,"ownerGeneration":2,"position":[4,0,0],"name":"fx","duration":1}}"#
        ));
        push_schema8(&mut receiver, 104., &format!(
            r#"{{"kind":"contact","action":"hit","weaponId":{quad_blade},"ownerId":10,"ownerGeneration":1,"targetId":20,"targetGeneration":2,"position":[2,1,0],"name":"left"}}"#
        ));
        push_schema8(&mut receiver, 104., &format!(
            r#"{{"kind":"contact","action":"deflected","weaponId":{caster_blade},"ownerId":10,"ownerGeneration":1,"targetId":20,"targetGeneration":2,"position":[3,1,0]}}"#
        ));

        step(&mut sound, &mut receiver);
        let live = live_sounds(&sound);
        assert!(live.contains(&0), "own saber ignite missing: {live:?}");
        assert!(live.contains(&2), "own saber hum missing: {live:?}");
        assert!(live.contains(&4), "melee contact hit missing: {live:?}");
        assert!(live.contains(&5), "melee contact deflect missing: {live:?}");
        assert!(live.contains(&6), "power cast missing: {live:?}");
        assert!(live.contains(&7), "choke hold loop missing: {live:?}");
        assert!(sound.runtime.phase.swbf2().unwrap().sabers.blade_active(OWN));
        assert!(!sound.runtime.phase.swbf2().unwrap().sabers.blade_active(1), "remote caster 0-blade mask stays silent");

        // 2. Switch own hero to 4-blade SWING_ALL (combo sound 3) + throw saber launch & twirl;
        // light 1 blade on remote caster and release choke hold.
        receiver.clock.shown = 106.0;
        receiver.own.tick = 106.0;
        push_throw(&mut receiver, 10, 1, Throw {
            press: Some(105.),
            launch: Some(Launch {
                tick: 105.,
                origin: [0., 1.2, 1.],
                direction: [0., 0., 1.],
                speed: 18.,
                out_time: 0.5,
                return_time: 0.3,
                rotation_rate: 4.,
                release: [0., 1.2, 0.5],
            }),
        });
        push_display(&mut receiver, 10, 1, Display {
            melee: Some(MeleePose { state: 1, origin: 106., loop_mode: LoopMode::None, clip_len: 0.5, blades_off: 0b0000, reaction: None, swing_turn: 0. }),
            ..Display::default()
        });
        push_display(&mut receiver, 20, 2, Display {
            melee: Some(MeleePose { state: 0, origin: 106., loop_mode: LoopMode::Wrap, clip_len: 1., blades_off: 0b1110, reaction: None, swing_turn: 0. }),
            ..Display::default()
        });
        step(&mut sound, &mut receiver);
        let live = live_sounds(&sound);
        assert!(live.contains(&3), "combo swing trigger missing: {live:?}");
        assert!(live.contains(&8) && live.contains(&9), "thrown saber launch+twirl missing: {live:?}");
        assert!(!live.contains(&7), "released choke loop must stop: {live:?}");
        assert!(sound.runtime.phase.swbf2().unwrap().sabers.blade_active(1), "remote caster 1-blade mask ignited");

        // 3. Catch own throw (twirl stops, own hum returns) and tumble remote caster (extinguishes blade).
        receiver.clock.shown = 108.0;
        receiver.own.tick = 108.0;
        push_throw(&mut receiver, 10, 1, Throw::IDLE);
        push_display(&mut receiver, 20, 2, Display {
            melee: Some(MeleePose { state: 0, origin: 106., loop_mode: LoopMode::Wrap, clip_len: 1., blades_off: 0b1110, reaction: None, swing_turn: 0. }),
            tumble: Some(TumblePose { phase: 1, flags: 1, origin: 107., angle_origin: 0., spin_rate: 5., heading: 0. }),
            ..Display::default()
        });
        step(&mut sound, &mut receiver);
        let live = live_sounds(&sound);
        assert!(!live.contains(&9), "caught throw twirl must stop: {live:?}");

        // 4. Vehicle/turret/prop melee contact (no targetId/name) and thrown saber hit
        //    both trigger the blade's hit sound (4) online.
        let hit_voices = |sound: &Sound| -> usize {
            sound.runtime.phase.engine.voices.iter().filter(|v| !v.done && v.sound == 4).count()
        };
        let before_body_hit = hit_voices(&sound);
        receiver.clock.shown = 110.0;
        receiver.own.tick = 110.0;
        push_schema8(&mut receiver, 110., &format!(
            r#"{{"kind":"contact","action":"hit","weaponId":{quad_blade},"ownerId":10,"ownerGeneration":1,"position":[2,1,0]}}"#
        ));
        step(&mut sound, &mut receiver);
        assert_eq!(hit_voices(&sound), before_body_hit + 1, "vehicle/body melee contact hit sound missing");

        let before_throw_hit = hit_voices(&sound);
        receiver.clock.shown = 112.0;
        receiver.own.tick = 112.0;
        push_schema8(&mut receiver, 112., &format!(
            r#"{{"kind":"contact","action":"throwHit","weaponId":{quad_blade},"ownerId":10,"ownerGeneration":1,"targetId":20,"targetGeneration":2,"position":[2,1,0],"name":"forward"}}"#
        ));
        step(&mut sound, &mut receiver);
        assert_eq!(hit_voices(&sound), before_throw_hit + 1, "thrown saber contact hit sound missing");
        assert!(sound.runtime.phase.swbf2().unwrap().sabers.blade_active(OWN));
        assert!(!sound.runtime.phase.swbf2().unwrap().sabers.blade_active(1), "tumbling hero must extinguish saber");

        // 4. Epoch transition clears all wire state and extinguishes own hero cleanly (zero leaked loops).
        receiver.epoch = 2.0;
        step(&mut sound, &mut receiver);
        assert!(!sound.runtime.phase.swbf2().unwrap().sabers.blade_active(OWN), "epoch reset must extinguish own saber");
        assert!(sound.wire_displays.is_empty() && sound.wire_throws.is_empty());
        let live_after_epoch = live_sounds(&sound);
        assert!(!live_after_epoch.contains(&2) && !live_after_epoch.contains(&7) && !live_after_epoch.contains(&9),
            "no hum/choke/throw loops may survive epoch reset: {live_after_epoch:?}");
    }

    #[test]
    fn swbf2_hero_presence_drives_spawn_defeat_vo_and_own_hero_music() {
        for (local, mission) in [(false, true), (true, false), (true, true)] {
            check_hero_announcements(local, mission);
        }
    }

    fn hero_fixture(local: bool, mission: bool, name: &str) -> (Sound, Receiver, std::path::PathBuf) {
        use audio::output::Output;
        use audio_control::engine::Sound as EngineSound;
        use audio_control::runtime::Runtime;
        use audio_control::streams::{Segment, Stream};
        use audio_control::swbf2::Swbf2Class;
        use bfe_family::GameFamily;
        use super::super::sound_data::Prepared;

        let mut runtime = Runtime::new_for_family(1, GameFamily::Swbf2);
        let output = Output::new(48000., 2, false, false, false, false, false);
        runtime.phase.streams.definitions.push(Stream { slots: 1, channels: 1 });
        runtime.phase.streams.segments.push(Segment { stream: 0, duration: 1.0, channels: 1, variants: [usize::MAX; 4] });
        runtime.phase.streams.segments.push(Segment { stream: 0, duration: 1.0, channels: 1, variants: [usize::MAX; 4] });
        runtime.phase.streams.configure();
        runtime.phase.swbf2_mut().unwrap().director.bind_stream_group(0, 0);
        let mk_stream = |seg: usize| EngineSound {
            kind: 4,
            bus: usize::MAX,
            pitch: 1.,
            pitch_dev: 0.,
            gain: 0.8,
            gain_dev: 0.,
            reverb: 0.,
            looping: false,
            pan: 0.,
            mode3d: false,
            doppler: false,
            bias: 1.0,
            priority: 1.0,
            curve: audio_control::engine::Curve { roll_in: 0., min: 15., mute: 80., max: 80., roll: 1. },
            probability: 1.,
            interval: 0.,
            interval_dev: 0.,
            random_position: false,
            cycle: -2,
            next: f64::NEG_INFINITY,
            stream: 0,
            entries: vec![audio_control::engine::Entry {
                id: seg,
                weight: 1.0,
                interval: 0.0,
                dev: 0.0,
                next: f64::NEG_INFINITY,
            }],
        };
        // Distinct sound IDs make the killer and ordinary defeat paths observable.
        let options = serde_json::json!({"mods":{"mod":{"choices":{"hero-voice-over": if local { "on" } else { "off" }}}}});
        let settings = bfe_content::mod_rules::battle::Presentation::from_json(Some(options.to_string().as_bytes()), None);
        super::super::sound_data_swbf2::configure_hero_vo(&mut runtime, settings.hero_vo, Some(&bfe_content::Value::Bool(mission)));
        runtime.phase.engine.sounds.push(mk_stream(0));
        runtime.phase.engine.sounds.push(mk_stream(1));
        runtime.phase.engine.sounds.push(mk_stream(0));
        runtime.phase.classes = vec![[-1.; class::STRIDE]; 2];
        let hero_cls = Swbf2Class {
            hero_spawned: 0,
            hero_defeated: 1,
            hero_killer: 2,
            soldier_music: 0,
            ..Swbf2Class::default()
        };
        runtime.phase.swbf2_mut().unwrap().classes = vec![Swbf2Class::default(), hero_cls];
        runtime.phase.swbf2_mut().unwrap().finalize_lookups();

        let adpcm_path = std::env::temp_dir().join(format!("bfe_hero_vo_test_{name}_{}.adpcm", std::process::id()));
        std::fs::write(&adpcm_path, vec![0u8; 36 * 400]).unwrap();
        let mk_asset = || super::super::stream_assets::Segment {
            file: adpcm_path.clone(),
            offset: 0,
            length: 36 * 400,
            rate: 22050.,
            channels: 1,
            substreams: 1,
            interleave: 36,
        };
        let prepared = Prepared {
            runtime,
            output,
            streams: super::super::stream_assets::Assets::new(vec![mk_asset(), mk_asset()], Vec::new()),
            voice_segments: vec![true, true],
            actor_classes: vec![0, 1],
            actor_limits: vec![[300., 9., 0.]; 3],
            swbf2_hero_classes: vec![None; 3],
            weapon_classes: Vec::new(),
            prediction_weapons: Vec::new(),
            combat_classes: Vec::new(),
            item_timers: Vec::new(),
            turret_fire: Vec::new(),
            combat_count: usize::MAX,
            deployed: Vec::new(),
            stations: Vec::new(),
            posts: Vec::new(),
            post_building: Vec::new(),
            music: Vec::new(),
            spaces: Vec::new(),
            space_boxes: Vec::new(),
            water_level: f64::NEG_INFINITY,
            shown_water: None,
            enhanced: Vec::new(),
            enhanced_base: 0,
            headphones: None,
            sound_names: vec!["hero_spawn".into(), "hero_defeat".into(), "hero_killer".into()],
        };
        let collision = std::rc::Rc::new(std::cell::RefCell::new(Box::new(
            bfe_sim::collision::CollisionOwner::new(),
        )));
        let mut sound = Sound::new(prepared, collision, 0);
        sound.output = None;

        let mut receiver = Receiver::new(serde_json::json!({}));
        receiver.epoch = 1.0;
        receiver.own.team = 1;
        receiver.own.id = 10.0;
        receiver.own.generation = 1.0;
        receiver.own.alive = true;
        receiver.own.class = 2; // 1-based -> actor_classes[1] = sound class 1 (hero)

        (sound, receiver, adpcm_path)
    }

    fn step(sound: &mut Sound, receiver: &mut Receiver) {
        step_with(sound, receiver, None);
    }

    fn step_with(sound: &mut Sound, receiver: &mut Receiver, prediction: Option<&super::super::replay::Replay>) {
        let listener = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
        sound.advance_test_clock(800);
        sound.frame_for_test(receiver, &listener, 1.0 / 60.0, prediction, ([100.; 4], false, 0));
        receiver.publications.clear();
        sound.drain_test_mailbox();
    }

    #[test]
    fn a_craft_s_crew_makes_no_footsteps() {
        use crate::local::space::{Counts, Frame, History, Hull};
        let (mut sound, mut receiver, path) = hero_fixture(false, false, "crew_steps");
        let phase = &mut sound.runtime.phase;
        phase.engine.samples.push(audio_control::engine::Sample { render_id: 0, duration: 0.4, rate: 48000., scale: 1., available: true });
        phase.engine.enhanced_samples.push(None);
        let step_sound = phase.engine.sounds.len();
        let mut plain = [f64::NAN; audio_control::layout::sound::STRIDE];
        plain[audio_control::layout::sound::KIND] = 1.;
        plain[audio_control::layout::sound::BUS] = -1.;
        plain[audio_control::layout::sound::MODE3D] = 1.;
        plain[audio_control::layout::sound::MUTE_DISTANCE] = 50.;
        plain[audio_control::layout::sound::MAX_DISTANCE] = 50.;
        let entry = audio_control::engine::Entry { id: 0, weight: 1., interval: 0., dev: 0., next: f64::NEG_INFINITY };
        phase.engine.sounds.push(audio_control::engine::Sound::load(&plain, vec![entry]));
        let mut fx = [-1.; foley::STRIDE];
        (fx[foley::CLASS], fx[foley::MATERIAL]) = (0., 0.);
        (fx[foley::LEFT], fx[foley::RIGHT]) = (step_sound as f64, step_sound as f64);
        phase.foley.push(fx);
        // The soldier's record carries the craft's speed and no seat.
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::SOLDIER as f64;
        (row[r::ID], row[r::GENERATION], row[r::CLASS_ID]) = (20., 2., 1.);
        (row[r::POSITION], row[r::VELOCITY], row[r::HEALTH]) = (4., 90., 100.);
        receiver.set_test_row(0, row);
        let mut history = History::new(Counts::default());
        // Hidden in it, showing in it, and on foot again.
        let shown = Hull { pilot_unit: Some(20), ..Hull::default() };
        for (tick, hidden_crew, hulls) in [(1, vec![(20, 2)], Vec::new()), (2, Vec::new(), vec![shown]), (3, Vec::new(), Vec::new())] {
            let aboard = tick != 3;
            history.publish(&mut Frame { tick, hidden_crew, hulls, ..Frame::default() });
            receiver.space = Some(std::mem::replace(&mut history, History::new(Counts::default())));
            for _ in 0..12 {
                step(&mut sound, &mut receiver);
            }
            let steps = sound.runtime.phase.engine.voices.iter().filter(|v| !v.done && v.sound == step_sound).count();
            assert_eq!(steps == 0, aboard, "aboard {aboard}: {steps} steps");
        }
        let _ = std::fs::remove_file(path);
    }

    fn vo_active_or_queued(sound: &Sound, id: usize) -> bool {
        sound.runtime.phase.streams.has_active_sound(id)
            || sound.runtime.phase.swbf2().unwrap().director.logical_queues[0]
                .iter()
                .flatten()
                .any(|req| req.options.ask.sound == id)
    }

    #[test]
    fn recon_shots_play_once_per_bolt_without_an_infantry_weapon() {
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "recon-bolt");
        sound.turret_fire = vec![usize::MAX, usize::MAX, 1];
        sound.combat_count = 2;
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::COMBAT as f64;
        row[r::SCHEMA] = 1.;
        row[r::TICK] = 5.;
        let mut bolt = [0u8; 130];
        bolt[..4].copy_from_slice(&60u32.to_le_bytes());
        bolt[28..36].copy_from_slice(&4f64.to_le_bytes());
        bolt[117..125].copy_from_slice(&1f64.to_le_bytes());
        for (index, definition) in [2u32, 1, 2, 2].into_iter().enumerate() {
            row[r::ID] = (index + 1) as f64;
            bolt[4..8].copy_from_slice(&definition.to_le_bytes());
            receiver.publications.push(&row, &bolt);
        }
        step(&mut sound, &mut receiver);
        step(&mut sound, &mut receiver);
        assert_eq!(sound.event_counts[event_kind::TURRET_FIRE], 3);
        assert_eq!(sound.event_counts[event_kind::FIRE], 0);
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_stealth_field_plays_its_devices_fire_sound_at_the_soldier_who_switched_it_on() {
        use super::super::replay::{Replay, StealthDevice};
        let dir = std::env::temp_dir().join(format!("bfe-client-stealth-sound-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        super::super::replay::invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "stealth");
        let engine = &mut sound.runtime.phase.engine;
        engine.samples.push(audio_control::engine::Sample { render_id: 0, duration: 1., rate: 48000., scale: 1., available: true });
        let cue = engine.sounds.len();
        engine.sounds.push(audio_control::engine::Sound {
            kind: 1, bus: usize::MAX, pitch: 1., pitch_dev: 0., gain: 0.8, gain_dev: 0., reverb: 0., looping: false, pan: 0.,
            mode3d: true, doppler: false, bias: 1., priority: 1.,
            curve: audio_control::engine::Curve { roll_in: 0., min: 15., mute: 80., max: 80., roll: 1. },
            probability: 1., interval: 0., interval_dev: 0., random_position: false, cycle: -2, next: f64::NEG_INFINITY, stream: usize::MAX,
            entries: vec![audio_control::engine::Entry { id: engine.samples.len() - 1, weight: 1., interval: 0., dev: 0., next: f64::NEG_INFINITY }],
        });
        // The first weapon's class has a fire sound, the second has no sounds.
        sound.runtime.phase.classes[1][class::FIRE] = cue as f64;
        sound.weapons = vec![1, usize::MAX];
        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::SOLDIER as f64;
        (row[r::ID], row[r::GENERATION], row[r::CLASS_ID], row[r::HEALTH]) = (20., 2., 1., 100.);
        row[r::POSITION] = 4.;
        receiver.set_test_row(0, row);
        receiver.own.position = [-3., 0., 0.];
        let mut heard = |weapon, own: bool, other: bool| {
            for class in [1, 2] { replay.set_test_stealth(class, StealthDevice { def: 0, weapon, channel: 0 }, own); }
            receiver.set_test_cloaks(0, if other { &[(20, 2, 0, 2)] } else { &[] });
            let before = sound.runtime.phase.engine.voices.iter().map(|v| v.serial).max().unwrap_or(0);
            step_with(&mut sound, &mut receiver, Some(&replay));
            let mut at: Vec<_> = sound.runtime.phase.engine.voices.iter()
                .filter(|v| !v.done && v.sound == cue && v.serial > before)
                .map(|v| (v.emitter, sound.runtime.phase.emitters[v.emitter][emitter::X])).collect();
            at.sort_by_key(|&(emitter, _)| emitter);
            at
        };
        assert_eq!(heard(1, false, false), []);
        assert_eq!(heard(1, false, true), [(1, 4.)], "another soldier's, where he stands");
        assert_eq!(heard(1, false, false), [], "nothing as it goes off");
        assert_eq!(heard(1, true, false), [(OWN, -3.)], "his own, once");
        assert_eq!(heard(1, false, false), []);
        assert_eq!(heard(2, true, true), [], "a device without a fire sound is silent");
        drop(sound);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_droid_round_shown_at_the_trigger_is_heard_once_however_late_it_returns() {
        use super::super::replay::{recon_shots::tests::launch, Replay, ReconShot, Shot};
        let dir = std::env::temp_dir().join(format!("bfe-client-recon-sound-{}", std::process::id()));
        let folder = bfe_family::GameFamily::Swbf2.content_dir(&dir);
        super::super::replay::invented_content::invented_battle(&folder);
        let textures = crate::scene::TextureOptions { compressed: false, max_size: 4096, capabilities: 0 };
        let content = crate::scene::Scene::online_content_swbf2(&folder, "yard", "?map=yard&mode=duel&era=cw", textures, None).unwrap();
        let mut replay = Replay::new(&content).unwrap();
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "recon-claim");
        sound.turret_fire = vec![usize::MAX, usize::MAX, 1];
        sound.combat_count = 2;
        (receiver.own.id, receiver.own.generation, receiver.own.alive) = (7., 2., true);
        let mut heard = |receiver: &mut Receiver, replay: &mut Replay| {
            replay.recon_shots.frame(receiver);
            step_with(&mut sound, receiver, Some(replay));
            replay.shots.clear();
            sound.event_counts[event_kind::TURRET_FIRE]
        };
        receiver.latest = 100.;
        assert_eq!(heard(&mut receiver, &mut replay), 0);
        let serial = replay.recon_shots.fired(&receiver, 2, 0, 105., 40.);
        replay.shots.push(Shot {
            tick: 105., weapon: 0, level: 0, button: 0, spread: [0.; 2], position: [0.; 3], aim: [0.; 2], fire: [0.; 2],
            posture: 0, air: false, walker: false, gun: 0., vehicle: None,
            recon: Some(ReconShot { serial, round: 2, channel: 0, origin: [0.; 3], direction: [0., 0., 1.] }),
            suppressed: Default::default(), origin: Default::default(), direction: Default::default(),
        });
        assert_eq!(heard(&mut receiver, &mut replay), 1, "at the trigger");
        // The world fires it 40 ticks later, and sends it twice.
        for _ in 0..2 {
            let (row, bolt) = launch(1, 2, [7, 2], 145);
            receiver.publications.push(&row, &bolt);
            assert_eq!(heard(&mut receiver, &mut replay), 1, "his own round again");
        }
        // One he was not shown, and another player's, are heard as they come.
        for (id, owner, total) in [(2, 7, 2), (3, 9, 3)] {
            let (row, bolt) = launch(id, 2, [owner, 2], 146);
            receiver.publications.push(&row, &bolt);
            assert_eq!(heard(&mut receiver, &mut replay), total);
        }
        drop(sound);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn zero_mount_on_a_returned_infantry_shot_does_not_play_the_sound_twice() {
        let (mut sound, receiver, path) = hero_fixture(true, true, "infantry-echo");
        sound.ahead.0 = vec![false, true];
        sound.replaying = true;
        let mut event: EventInput = serde_json::from_str(
            r#"{"kind":"shot","ownerId":10,"ownerGeneration":1,"weaponId":1,"mountId":0,"mountGeneration":0,"seat":0}"#
        ).unwrap();
        sound.audible(&receiver, &event);
        assert!(sound.pending.is_empty());
        event.owner_id = 11;
        sound.audible(&receiver, &event);
        assert_eq!(sound.pending.len(), 1, "another player's shot is audible");
        event.owner_id = 10;
        event.mount_id = 2;
        sound.audible(&receiver, &event);
        assert_eq!(sound.pending.len(), 2, "an unmatched mounted round is audible");
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn swbf2_music_follows_remaining_mission_score_and_clears_for_ticket_modes() {
        use crate::local::mission_view::{Admission, Observation};
        let (mut sound, _, path) = hero_fixture(true, true, "score");
        let score = bfe_sim::battle::script::MissionScore {
            script_tick: 1, teams: [25, 101], target: Some(100),
            outcome: None, over: false, game_over: false, finished: false, faulted: false,
        };
        let admission = std::sync::Arc::new(Admission { teams: Default::default() });
        let mut view = Observation::new(admission, score, 4);
        sound.swbf2_mission_voices(&view);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.mode_score_progress, Some([0.75, 0.]));
        view.score.target = None;
        sound.swbf2_mission_voices(&view);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.mode_score_progress, None);
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_order_to_return_is_spoken_once_each_time_the_player_goes_out() {
        use crate::local::mission_view::{Admission, Observation};
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "leaving");
        receiver.own.team = 1;
        sound.runtime.phase.director.bounds[1] = 0;
        let score = bfe_sim::battle::script::MissionScore {
            script_tick: 1, teams: [100; 2], target: None,
            outcome: None, over: false, game_over: false, finished: false, faulted: false,
        };
        let mut view = Observation::new(std::sync::Arc::new(Admission { teams: Default::default() }), score, 4);
        let orders: Vec<usize> = [false, true, true, true, false, false, true, true].into_iter().map(|outside| {
            view.leaving = outside;
            let before = sound.pending_effects.len();
            sound.swbf2_mission_voices(&view);
            assert!(sound.pending_effects[before..].iter().all(|e| e[event::KIND] == event_kind::LEAVING as f64));
            sound.pending_effects.len() - before
        }).collect();
        assert_eq!(orders, [0, 1, 0, 0, 0, 0, 1, 0]);
        // The first frame only opens the battle's sound.
        step(&mut sound, &mut receiver);
        sound.leaving_battlefield();
        step(&mut sound, &mut receiver);
        assert!(vo_active_or_queued(&sound, 0), "the team's line is on its way");
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_new_2005_target_sounds_once_and_losing_it_is_silent() {
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "target");
        let mut heard = |target: Option<(u16, u32)>| {
            receiver.own.power_lock = target;
            let before = sound.pending_effects.len();
            sound.target_sound(&receiver);
            sound.pending_effects.len() - before
        };
        // Taken, kept, switched, the next life in the same slot, lost, taken again.
        let steps = [Some((4, 1)), Some((4, 1)), Some((5, 1)), Some((5, 2)), None, Some((5, 2))];
        assert_eq!(steps.map(&mut heard), [1, 0, 1, 1, 0, 1]);
        receiver.own.alive = false;
        sound.target_sound(&receiver);
        assert_eq!(sound.own_target, None);
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn swbf2_ground_mount_matches_the_live_vehicle_generation() {
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "mount");
        receiver.own.class = 1;
        receiver.own.mount_kind = k::VEHICLE;
        receiver.own.mount = Some((20, 2, 0));
        let mut hull = [0.; r::STRIDE];
        hull[r::KIND] = k::VEHICLE as f64;
        hull[r::ID] = 20.;
        hull[r::GENERATION] = 2.;
        hull[r::CLASS_ID] = 1.;
        receiver.set_test_row(0, hull);
        sound.sync_swbf2_hero_presence(&receiver, [0.; 3]);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.own_vehicle_class, Some(0));
        hull[r::GENERATION] = 3.;
        receiver.set_test_row(0, hull);
        sound.sync_swbf2_hero_presence(&receiver, [0.; 3]);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.own_vehicle_class, None);
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn swbf2_friendly_fire_requires_another_attacker_on_the_same_team() {
        use audio_control::swbf2::{zero_hash, VoRule};
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "friendly");
        receiver.own.class = 1;
        sound.runtime.phase.swbf2_mut().unwrap().classes[0].vo_rules =
            vec![VoRule::new(0, zero_hash("FriendlyFire"), &[])];
        step(&mut sound, &mut receiver);
        let mut hit = super::super::hud_feed::Feedback {
            target: (10, 1), attacker: (10, 1), team: 1, attacker_team: 1, position: [0.; 3], source: None,
        };
        sound.swbf2_combat_voice(&receiver, hit, false);
        hit.attacker = (20, 1);
        hit.attacker_team = 2;
        sound.swbf2_combat_voice(&receiver, hit, false);
        assert!(!vo_active_or_queued(&sound, 0));
        hit.attacker_team = 1;
        sound.swbf2_combat_voice(&receiver, hit, false);
        assert!(vo_active_or_queued(&sound, 0));
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn swbf2_published_chatter_and_credited_hero_kill_use_the_speakers_rules() {
        use audio_control::swbf2::{zero_hash, VoRule};
        let (mut sound, mut receiver, path) = hero_fixture(true, true, "combat");
        receiver.own.class = 1;
        let classes = &mut sound.runtime.phase.swbf2_mut().unwrap().classes;
        classes[0].vo_rules = vec![VoRule::new(0, zero_hash("AcquiredTarget"), &[])];
        classes[1].hero_spawned = audio_control::engine::NONE;
        let mut victim = [0.; r::STRIDE];
        victim[r::KIND] = k::SOLDIER as f64;
        victim[r::ID] = 20.;
        victim[r::GENERATION] = 2.;
        victim[r::CLASS_ID] = 2.;
        victim[r::POSITION] = 4.;
        victim[r::HEALTH] = 100.;
        receiver.set_test_row(0, victim);
        step(&mut sound, &mut receiver);
        assert!(!vo_active_or_queued(&sound, 0));

        let mut row = [0.; r::STRIDE];
        row[r::KIND] = k::COMBAT as f64;
        row[r::ID] = 1.;
        row[r::SCHEMA] = 8.;
        row[r::TICK] = 2.;
        receiver.publications.push(&row, br#"{"kind":"vo","ownerId":10,"ownerGeneration":1,"position":[1,0,0],"property":"AcquiredTarget"}"#);
        step(&mut sound, &mut receiver);
        assert!(vo_active_or_queued(&sound, 0), "class chatter from the AI journal");

        row[r::SCHEMA] = 4.;
        row[r::ID] = 2.;
        let mut death = [0u8; 78];
        for (offset, value) in [(0, 20u32), (4, 20), (8, 2), (12, 10), (16, 1), (44, 2), (48, 1)] {
            death[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        receiver.publications.push(&row, &death);
        victim[r::DEAD] = 1.;
        receiver.set_test_row(0, victim);
        step(&mut sound, &mut receiver);
        assert!(!vo_active_or_queued(&sound, 1), "the ordinary defeat cue must not also fire");
        assert!(vo_active_or_queued(&sound, 2), "credited kill selects the defeated hero's killer cue");
        receiver.publications.push(&row, &death);
        step(&mut sound, &mut receiver);
        let queued = sound.runtime.phase.swbf2().unwrap().director.logical_queues[0]
            .iter().flatten().filter(|req| req.options.ask.sound == 2).count();
        assert_eq!(queued + usize::from(sound.runtime.phase.streams.has_active_sound(2)), 1);
        drop(sound);
        let _ = std::fs::remove_file(path);
    }

    fn check_hero_announcements(local: bool, mission: bool) {
        let (mut sound, mut receiver, adpcm_path) = hero_fixture(local, mission, "settings");
        let audible = local && mission;
        step(&mut sound, &mut receiver);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.own_hero_class, Some(1));
        assert_eq!(vo_active_or_queued(&sound, 0), audible, "spawn announcement");
        assert!(!vo_active_or_queued(&sound, 1), "hero defeat VO must not fire while alive");

        // Dying clears own_hero_class and queues hero_defeated without cutting off active spawn VO.
        receiver.own.alive = false;
        step(&mut sound, &mut receiver);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.own_hero_class, None);
        assert_eq!(vo_active_or_queued(&sound, 0), audible, "active spawn VO must not be cut off");
        assert_eq!(vo_active_or_queued(&sound, 1), audible, "defeat announcement");

        // Epoch reset clears dedup tables and own hero state.
        receiver.epoch = 2.0;
        receiver.own.alive = true;
        step(&mut sound, &mut receiver);
        assert_eq!(sound.runtime.phase.swbf2().unwrap().director.own_hero_class, Some(1));
        drop(sound);
        let _ = std::fs::remove_file(&adpcm_path);
    }

    #[test]
    fn swbf2_hero_spawn_and_defeat_spatialize_at_hero_position_and_cull_distant_heroes() {
        let (mut sound, mut receiver, adpcm_path) = hero_fixture(true, true, "hero_3d");
        // Match the authored 3D hero voice curve (MinDistance 16, Max/Mute 150, RollOff 3, Gain 0.7).
        for s in &mut sound.runtime.phase.engine.sounds {
            s.mode3d = true;
            s.gain = 0.7;
            s.bias = 0.7;
            s.priority = 0.8;
            s.curve = audio_control::engine::Curve { roll_in: 0., min: 16., mute: 150., max: 150., roll: 3. };
        }
        // Listener is an ordinary soldier at the origin looking down -Z.
        receiver.own.class = 1;
        step(&mut sound, &mut receiver);

        // 1. Hero spawns and dies 200 m away (beyond MuteDistance 150 m): must not play or queue.
        let mut hero_row = [0.; r::STRIDE];
        hero_row[r::KIND] = k::SOLDIER as f64;
        hero_row[r::ID] = 20.;
        hero_row[r::GENERATION] = 1.;
        hero_row[r::CLASS_ID] = 2.;
        hero_row[r::POSITION] = 200.;
        hero_row[r::HEALTH] = 100.;
        receiver.set_test_row(0, hero_row);
        step(&mut sound, &mut receiver);
        assert!(!vo_active_or_queued(&sound, 0), "distant hero spawn beyond mute distance must not play");
        hero_row[r::DEAD] = 1.;
        receiver.set_test_row(0, hero_row);
        step(&mut sound, &mut receiver);
        assert!(!vo_active_or_queued(&sound, 1), "distant hero defeat beyond mute distance must not play");

        // 2. Hero spawns 50 m to the right: plays spatially, attenuated, and panned right (no unattenuated spike).
        hero_row[r::GENERATION] = 2.;
        hero_row[r::DEAD] = 0.;
        hero_row[r::POSITION] = 50.;
        receiver.set_test_row(0, hero_row);
        step(&mut sound, &mut receiver);
        let (spatial, pos, target) = sound
            .runtime
            .phase
            .streams
            .active_sound_spatial(0)
            .expect("hero spawn at 50 m must play");
        assert!(spatial, "3D hero spawn stream must bind spatially");
        assert_eq!(pos, Some([50., 0., 0.]), "hero spawn must carry the hero world position");
        let gain = target.expect("3D hero spawn must compute attenuated target gain immediately");
        assert!(
            gain > 0.01 && gain < 0.15,
            "hero spawn at 50 m must be attenuated with no full-volume spike, got {gain}"
        );
        let mut right_pan = sound.runtime.phase.engine.placements.as_chunks::<6>().0.iter().any(|p| p[1] > 0.9);
        for _ in 0..3 {
            if right_pan {
                break;
            }
            sound.runtime.phase.streams.invalidate_placement();
            step(&mut sound, &mut receiver);
            right_pan = sound.runtime.phase.engine.placements.as_chunks::<6>().0.iter().any(|p| p[1] > 0.9);
        }
        assert!(right_pan, "hero spawn at +50 X must pan right");

        // 3. Hero dies 40 m to the left: defeat cue plays spatially at the death position and pans left.
        sound.runtime.phase.streams.stop_all(&mut sound.runtime.phase.engine, 0.0);
        step(&mut sound, &mut receiver);
        hero_row[r::DEAD] = 1.;
        hero_row[r::POSITION] = -40.;
        receiver.set_test_row(0, hero_row);
        step(&mut sound, &mut receiver);
        let (spatial, pos, target) = sound
            .runtime
            .phase
            .streams
            .active_sound_spatial(1)
            .expect("hero defeat at 40 m must play");
        assert!(spatial, "3D hero defeat stream must bind spatially");
        assert_eq!(pos, Some([-40., 0., 0.]), "hero defeat must carry the hero death position");
        let defeat_gain = target.expect("3D hero defeat must compute attenuated target gain immediately");
        assert!(
            defeat_gain > 0.02 && defeat_gain < 0.25,
            "hero defeat at 40 m must be attenuated with no full-volume spike, got {defeat_gain}"
        );
        let mut left_pan = sound.runtime.phase.engine.placements.as_chunks::<6>().0.iter().any(|p| p[1] < -0.9);
        for _ in 0..3 {
            if left_pan {
                break;
            }
            sound.runtime.phase.streams.invalidate_placement();
            step(&mut sound, &mut receiver);
            left_pan = sound.runtime.phase.engine.placements.as_chunks::<6>().0.iter().any(|p| p[1] < -0.9);
        }
        assert!(left_pan, "hero defeat at -40 X must pan left");

        drop(sound);
        let _ = std::fs::remove_file(&adpcm_path);
    }
}

#[cfg(test)]
mod pressure;
