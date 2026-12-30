//! Background world/connection admission, followed by cooperative GL setup.
//! The window owns every display resource and continues the authored timeline.
use super::{
    battle::{BattleAuthority, BattleController, InstantAdmission, OnlineAdmission},
    settings::AppSettingsStore,
    BattleLoadTarget,
};
use crate::audio::SharedAudioRouter;
use crate::loading_work::MAX_DISPLAY_SLICE;
use bfe_online::gameplay_rules::{in_query, Rules};
use std::{
    cell::RefCell,
    future::Future,
    rc::Rc,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{mpsc, Arc},
    task::Poll,
};

/// What the admission worker sends, in this order for Instant Action: the
/// scene's content as soon as it is read, then the admitted world.
enum Message {
    Scene(Result<crate::scene::Prepared, String>),
    Instant(Result<InstantAdmission, String>),
    /// The online battle's map, as soon as the server has said which battle it runs.
    Map(OnlineMap),
    Online(Result<OnlineAdmission, String>),
}
/// The server announces a map before admission chooses its content. When
/// it chooses an overlay, send its family folder while admission holds it.
pub(super) struct OnlineMap {
    pub family: bfe_family::GameFamily,
    pub id: String,
    /// The optional gameplay rules the server's battle query turns on.
    pub rules: Rules,
    pub root: Option<PathBuf>,
    pub planet: Option<Box<bfe_shell::data::ShellMap>>,
}

impl OnlineMap {
    fn new(family: bfe_family::GameFamily, id: &str, query: &str, selected: Option<&Path>) -> Self {
        let root = selected.map(|dir| bfe_content::layout::family_dir(dir, family));
        // A server can enable a 2004 map absent from the local menu. Read
        // the stage paths from its own shell on this worker.
        let planet = root.as_ref().filter(|_| family == bfe_family::GameFamily::Swbf1).and_then(|dir| {
            let bytes = bfe_content::files::read_file(&dir.join("common/shell/shell.json"), 64 << 20).ok()?;
            let shell: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            bfe_shell::data::read_maps(shell.get("maps"), &Default::default())
                .into_iter().find(|map| map.family == family && map.id == id && map.load.is_some()).map(Box::new)
        });
        Self { family, id: id.to_owned(), rules: in_query(query), root, planet }
    }
}

type Opening = Pin<Box<dyn Future<Output = Result<BattleController, String>>>>;
/// The least a frame gives display steps: the earlier build's whole budget, so
/// no client loads slower than it did.
const STEP_BUDGET: f64 = 0.010;
/// Two 60 Hz frames: the longest a visible loading picture may stand still.
const LONGEST_STILL: f64 = 2. / 60.;
/// A frame the window waited this long for was stepped unseen (the window
/// loop's hidden-window timer): no one waits for its picture.
const UNSEEN: f64 = 0.090;
/// What the step under way when the frame's time runs out may still take.
const OVERRUN: f64 = 0.003;
/// While display steps are under way, drawing the loading screen takes at most
/// one part in this many of two 60 Hz frames: on a machine where a frame costs
/// more than an eighth of that (a software renderer, a starved CPU) a frame's
/// steps run longer between its pictures, so the time goes to the load. Every
/// frame drawn there is load work not done: such a machine must not enter a
/// battle later. The window never waits for that: between steps (waiting on
/// another thread or the GPU) frames come at the display's pace.
const DRAW_SHARE: f64 = 8.;
/// The longest one frame's steps run for the load's sake.
const SLOWEST: f64 = 0.5;
/// Refreshes kept for the hand-over (it waits for two drawn frames) when the
/// loading-step frames spend the time to spare (`loading_work::ledger`).
const HAND_OVER: f64 = 3.;
type WorldSlot = Rc<RefCell<Option<Result<InstantAdmission, String>>>>;

/// What loading hands the app: a battle once the loading screen's timeline
/// ends, or, at once, a 2005 battle this client sits out, with the launch
/// that carries on to the next battle.
pub enum Handover {
    Battle(Box<BattleController>),
    SitOut(Box<crate::online::sitout::SitOut>, bfe_shell::screens::MultiplayerLaunch),
}

/// What the window knows about this loading frame.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// The display's refresh interval in seconds.
    pub interval: f64,
    /// The loading screen's fixed length is over: every frame drawn now
    /// delays the battle.
    pub due: bool,
    /// What drawing and presenting the previous loading frame took (s).
    pub drawn: f64,
    /// Seconds of the loading screen's fixed length still to run.
    pub left: f64,
}

/// How long this frame's display steps may run. `drawn`: what drawing and
/// presenting a frame is kept free for;
/// `typical`: what it typically takes, which sets how far apart frames come
/// (the window passes the median of the last eight for both: one slow frame,
/// say the GPU busy with the particle warm-up, must not slow the load);
/// `waited`: the window's time since the last display steps (drawing, and
/// waiting for a display that may not be showing it); `overrun`: how far steps ran past
/// recent deadlines. A visible frame fills its refresh, less the drawing, and
/// never gets less than the earlier fixed budget: the work goes as fast as it
/// did or faster, and a step that runs past the deadline costs one more
/// refresh, so the picture stands still for at most two.
pub fn frame_budget(pace: Pace, drawn: f64, typical: f64, waited: f64, overrun: f64) -> f64 {
    if waited >= UNSEEN {
        return UNSEEN;
    }
    if pace.due {
        return MAX_DISPLAY_SLICE;
    }
    (frame_period(pace.interval, typical) - drawn.max(0.) - overrun.max(OVERRUN)).clamp(STEP_BUDGET, MAX_DISPLAY_SLICE)
}

fn refresh(interval: f64) -> f64 {
    if interval.is_finite() && interval > 0. { interval } else { 1. / 60. }
}

/// How long a loading frame with display steps lasts: one refresh, or, where
/// drawing would take more than its share of two 60 Hz frames (`DRAW_SHARE`),
/// the whole refreshes that keep it to that share, but the picture still moves
/// at least twice a second (`SLOWEST`).
pub fn frame_period(interval: f64, drawn: f64) -> f64 {
    let interval = refresh(interval);
    if DRAW_SHARE * drawn.max(0.) <= LONGEST_STILL {
        return interval;
    }
    let share = (DRAW_SHARE * drawn.max(0.) / interval - 1e-9).ceil() * interval;
    interval.max(share.min((SLOWEST / interval).floor().max(1.) * interval))
}

#[derive(Default)]
pub struct Work {
    started: bool,
    rx: Option<mpsc::Receiver<Message>>,
    opening: Option<Opening>,
    /// The admitted world, once it arrives, for an opening already under way.
    world: WorldSlot,
    pub ready: Option<Box<BattleController>>,
    /// A 2005 battle this client sits out: no display to prepare.
    sitting: Option<(Box<crate::online::sitout::SitOut>, bfe_shell::screens::MultiplayerLaunch)>,
    handover: u8,
    /// When loading began, to say how long before the screen's end it was ready.
    began: Option<std::time::Instant>,
    /// The online battle's map once known, for the loading screen to show.
    pub(super) map: Option<OnlineMap>,
    pacing: Pacing,
    /// Set when the player leaves an online join's loading screen: the admission worker ends its
    /// waits on the server at once.
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

/// How the window spreads display steps over loading frames.
#[derive(Default)]
struct Pacing {
    /// When the previous frame's display steps ended, to tell an unseen frame.
    steps_ended: Option<std::time::Instant>,
    /// Drawing and presenting the last loading frames (seconds).
    drawn: [f64; 8],
    /// How far display steps ran past the last deadlines (seconds).
    overrun: [f64; 8],
    /// The window's own time between two frames' display steps: what a frame
    /// costs the load (seconds).
    costs: [f64; 8],
    frames: u32,
    display_ms: f64,
}

type Steps<T> = Option<Pin<Box<dyn Future<Output = Result<T, String>>>>>;

/// The upper middle of eight values.
fn median(mut values: [f64; 8]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

impl Pacing {
    /// A frame of a load under way begins: what the last one's drawing took.
    fn frame(&mut self, pace: Pace) {
        self.frames = self.frames.wrapping_add(1);
        let slot = (self.frames % 8) as usize;
        self.drawn[slot] = pace.drawn;
        self.overrun[slot] = 0.;
    }
    #[cfg(test)]
    fn drawing(&self) -> f64 {
        self.drawn.iter().fold(0., |a: f64, b| a.max(*b))
    }
    /// The median of the last frames' drawing (the upper middle of eight).
    fn typical(&self) -> f64 {
        median(self.drawn)
    }
    /// Polls `opening` for as long as this frame's budget allows. Its result
    /// once it completes; the finished future is dropped first (polled again
    /// after a failure it would panic).
    fn steps<T>(&mut self, opening: &mut Steps<T>, pace: Pace) -> Option<Result<T, String>> {
        let frame_started = crate::loading_work::clock::now();
        // The window's own time since the last display steps: drawing, and
        // waiting for the display (long only when the window is unseen).
        let waited = self.steps_ended.take().map_or(0., |ended| frame_started.saturating_duration_since(ended).as_secs_f64());
        let future = opening.as_mut()?;
        let slot = (self.frames % 8) as usize;
        if waited > 0. && waited < UNSEEN {
            self.costs[slot] = waited;
        }
        // What is left of the fixed length, what a frame costs the load
        // (drawing, presenting, waiting for the display; measured) and the
        // hand-over's own frames: the ledger spends frames beyond the earlier
        // build's only out of what that leaves over the work still to do.
        crate::loading_work::ledger::window(pace.left, median(self.costs), HAND_OVER * refresh(pace.interval));
        // Typical, not worst, drawing and overrun: one slow frame or one long
        // step must not cut the next frames' work (a client must not load slower).
        let overrun = median(self.overrun);
        let budget = frame_budget(pace, self.typical(), self.typical(), waited, overrun);
        let deadline = frame_started + std::time::Duration::from_secs_f64(budget);
        let _frame = crate::loading_work::deadline(Some(deadline));
        loop {
            let started = crate::loading_work::clock::now();
            crate::loading_work::take_idle();
            crate::loading_work::ledger::poll_starts();
            let polled = crate::loading_work::poll(future.as_mut());
            let from = crate::loading_work::resumed_at();
            let to = crate::loading_work::suspended_at();
            let ms = crate::loading_work::clock::now().saturating_duration_since(started).as_secs_f64() * 1000.;
            self.display_ms += ms;
            if ms > 33. {
                eprintln!("battle loading: display step {ms:.0} ms from {from} to {to}");
            }
            let Poll::Ready(result) = polled else {
                let now = crate::loading_work::clock::now();
                let ended = if crate::loading_work::take_idle() {
                    crate::loading_work::ledger::waited();
                    true
                } else if now >= deadline {
                    crate::loading_work::ledger::frame_ended();
                    true
                } else {
                    false
                };
                if ended {
                    self.overrun[slot] = now.saturating_duration_since(deadline).as_secs_f64();
                    self.steps_ended = Some(now);
                    return None;
                }
                continue;
            };
            *opening = None;
            return Some(result);
        }
    }
}
impl Work {
    pub fn advance(
        &mut self,
        root: &Path,
        played: Option<bfe_content::mods::HeldRoot>,
        target: &BattleLoadTarget,
        size: [i32; 2],
        settings: &AppSettingsStore,
        audio: Arc<SharedAudioRouter>,
        server_target: &Option<String>,
        record: bool,
        pace: Pace,
        mut load: impl FnMut() -> glow::Context + 'static,
    ) -> Result<(), String> {
        if !self.started {
            let started = std::time::Instant::now();
            self.began = Some(started);
            crate::loading_work::ledger::begin();
            super::page_battle::PageBattle::prefetch();
            let (tx, rx) = mpsc::sync_channel(4);
            let content_root = root.to_path_buf();
            let target = target.clone();
            let server_target = server_target.clone();
            let snapshot = settings.clone();
            let textures=crate::scene::TextureOptions::discover(&load(),snapshot.interface.get_bool("textureCompression"));
            let cancelled = Arc::clone(&self.cancelled);
            std::thread::Builder::new()
                .name("bfe-battle-admission".into())
                .stack_size(8 << 20)
                .spawn(move || {
                    let started = std::time::Instant::now();
                    let message = match target {
                        BattleLoadTarget::InstantAction {
                            request,
                            playlist_index,
                        } => {
                            let scene = tx.clone();
                            let planned = request.battle_at(playlist_index);
                            let language = snapshot.audio_language(planned.family);
                            let played = played.unwrap_or_else(|| super::instant::battle_root(&content_root, planned));
                            let result = BattleController::prepare_instant_action(
                                played,
                                request,
                                playlist_index,
                                &super::battle::BotSettings::read(&snapshot.interface),
                                super::battle::IaPlayer {
                                    audio_language: &language,
                                    name: &snapshot.player.profile_name,
                                    career: snapshot.player.swbf2_career.map(|career| career.medals),
                                },
                                textures,
                                move |prepared| {
                                    let _ = scene.send(Message::Scene(prepared));
                                },
                            );
                            if let (true, Ok(battle)) = (record, &result) {
                                if let Err(error) = super::replays::record(battle, &content_root, &snapshot.paths.user_data_dir.join("replays")) {
                                    eprintln!("Could not record this battle: {error}");
                                }
                            }
                            Message::Instant(result)
                        }
                        BattleLoadTarget::Replay(target) => {
                            let scene = tx.clone();
                            let language = snapshot.audio_language(target.family);
                            Message::Instant(super::replays::open(&content_root, target, textures, &language, move |prepared| {
                                let _=scene.send(Message::Scene(prepared));
                            }))
                        }
                        BattleLoadTarget::Online { launch } => {
                            let map = tx.clone();
                            Message::Online(BattleController::prepare_online(
                                &content_root,
                                launch,
                                server_target,
                                &snapshot,
                                textures,
                                cancelled,
                                move |battle, selected| {
                                    let _ = map.send(Message::Map(OnlineMap::new(battle.family, &battle.map, &battle.query, selected)));
                                },
                            ))
                        }
                    };
                    eprintln!(
                        "battle loading: admission worker finished in {:.0} ms",
                        started.elapsed().as_secs_f64() * 1000.
                    );
                    let _ = tx.send(message);
                })
                .map_err(|e| format!("cannot start battle admission: {e}"))?;
            self.rx = Some(rx);
            self.started = true;
            eprintln!("battle loading: admission worker started ({:.0} ms)", started.elapsed().as_secs_f64() * 1000.);
        }
        let mut load = Some(load);
        while let Some(rx) = &self.rx {
            let message = match rx.try_recv() {
                Ok(message) => message,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Err("battle admission worker stopped".into()),
            };
            let root = root.to_path_buf();
            let settings = settings.clone();
            let audio = Arc::clone(&audio);
            match message {
                Message::Scene(prepared) => {
                    let prepared = prepared?;
                    let load = load.take().ok_or("battle display opened twice")?;
                    let slot = Rc::clone(&self.world);
                    self.opening = Some(Box::pin(async move {
                        let world = async move {
                            loop {
                                if let Some(world) = slot.borrow_mut().take() {
                                    return world;
                                }
                                crate::loading_work::idle().await;
                            }
                        };
                        BattleController::open_instant_action(&root, prepared, world, size, &settings, load).await
                    }));
                    eprintln!("battle loading: scene content read; preparing display resources");
                }
                Message::Instant(admitted) => {
                    self.rx = None;
                    if self.opening.is_none() {
                        admitted?;
                        return Err("battle admission sent no scene".into());
                    }
                    *self.world.borrow_mut() = Some(admitted);
                    eprintln!("battle loading: world admitted");
                }
                Message::Map(map) => self.map = Some(map),
                Message::Online(admitted) => {
                    self.rx = None;
                    let score_dir=record.then(||settings.paths.user_data_dir.join("replays"));
                    let admitted = match admitted?.sit_out(score_dir.as_deref()) {
                        Ok((sitting, launch)) => {
                            self.sitting = Some((Box::new(sitting), launch));
                            eprintln!("battle loading: sitting this battle out");
                            continue;
                        }
                        Err(admitted) => admitted,
                    };
                    let load = load.take().ok_or("battle display opened twice")?;
                    self.opening = Some(Box::pin(async move {
                        BattleController::open_online(admitted, size, &settings, record, &audio, load).await
                    }));
                    eprintln!("battle loading: server admitted; preparing display resources");
                }
            }
        }
        // As many display steps as fit in this frame's budget, then the frame.
        if self.opening.is_some() {
            self.pacing.frame(pace);
        }
        if let Some(result) = self.pacing.steps(&mut self.opening, pace) {
            // The shell shows the reason in a dialog; the log keeps it too.
            // The finished future is dropped first: polled again after a failure it would panic.
            let result = result.inspect_err(|err| eprintln!("battle loading: display admission failed: {err}"));
            self.ready = Some(Box::new(result?));
            eprintln!(
                "battle loading: display admission complete ({:.0} ms of display steps); ready {:.2} s after loading began",
                self.pacing.display_ms,
                self.began.map_or(0., |began| began.elapsed().as_secs_f64())
            );
            let (mine, earlier, spared) = crate::loading_work::ledger::counts();
            eprintln!("battle loading: frames of display work {mine}, the earlier build's {earlier}, {spared} out of the time to spare");
            // Present the final uploads before the server starts its clock.
            return Ok(());
        }
        // Finish the network exchange on the loading screen. A slow first
        // terrain draw between the server's answer and our confirmation can
        // otherwise outlive the pending connection. Join near the end so
        // the player spends little of the loading sequence in a live match.
        if pace.due || pace.left <= 1. {
            if let Some(BattleAuthority::Online { client, .. }) = self.ready.as_mut().map(|b| &mut b.authority) {
                if client.awaiting_welcome() {
                    client.receive(0.)?;
                    if !client.awaiting_welcome() {
                        eprintln!("battle loading: server answered before first draw, welcomed={}", client.receiver.welcomed);
                    }
                }
            }
        }
        Ok(())
    }
    fn handover_frame(&mut self, timeline_done: bool, ready: bool) -> bool {
        if timeline_done && ready {
            self.handover += 1;
        }
        self.handover >= 2
    }

    /// The battle is admitted and set up: only the loading screen's clock still runs.
    pub fn ready(&self) -> bool {
        self.ready.is_some() && !self.awaiting_admission()
    }

    /// Escape or controller back can cancel either wait for the server.
    pub fn awaiting_admission(&self) -> bool {
        self.started && self.rx.is_some()
            || matches!(self.ready.as_ref().map(|b| &b.authority),
                Some(BattleAuthority::Online { client, .. }) if client.awaiting_welcome())
    }

    /// The player left the loading screen: the admission worker ends its waits on the server at
    /// once and its answer is not taken.
    pub fn cancel(&mut self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Release);
        self.rx = None;
    }

    pub fn handover(
        &mut self,
        timeline_done: bool,
        audio: &SharedAudioRouter,
    ) -> Option<Handover> {
        if let Some((sitting, launch)) = self.sitting.take() {
            return Some(Handover::SitOut(sitting, launch));
        }
        if self.handover_frame(timeline_done, self.ready()) {
            let mut battle = self.ready.take()?;
            battle.activate(audio);
            Some(Handover::Battle(battle))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_shell::loading::{LoadingTimeline, LEAD};

    #[test]
    fn online_addon_pictures_follow_the_server_selected_folder_in_both_games() {
        use bfe_family::GameFamily::{Swbf1, Swbf2};
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("common/shell");
        std::fs::create_dir_all(&shell).unwrap();
        std::fs::write(shell.join("shell.json"), r#"{"maps":{"new":{"load":{"stages":["planet.png"]}}}}"#).unwrap();
        let early = OnlineMap::new(Swbf1, "new", "?map=new&padAimAssist=1", None);
        assert!(early.root.is_none() && early.planet.is_none());
        assert_eq!(early.rules.len(), 1, "told as soon as the server names its battle");
        let planet = OnlineMap::new(Swbf1, "new", "?map=new", Some(dir.path()));
        assert_eq!(planet.root.as_deref(), Some(dir.path()));
        assert!(planet.rules.is_empty());
        let load = planet.planet.unwrap().load.unwrap();
        assert_eq!(load.stages[0].url, "/common/shell/planet.png");
        let later = OnlineMap::new(Swbf2, "new", "?map=swbf2/new", Some(dir.path()));
        assert_eq!(later.root.unwrap(), dir.path().join("swbf2/.content"));
        assert!(later.planet.is_none());
    }

    const MS: f64 = 0.001;
    fn close_to(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }
    fn visible(hz: f64) -> Pace {
        Pace { interval: 1. / hz, due: false, drawn: MS, left: 100. }
    }

    #[test]
    fn a_visible_frame_fills_its_refresh_and_never_less_than_the_earlier_budget() {
        let close = close_to;
        // 60 Hz: one refresh, less 1 ms of drawing and the 3 ms the last step may run over.
        assert!(close(frame_budget(visible(60.), MS, MS, 0., 0.), 1. / 60. - 4. * MS));
        // 144 Hz: the earlier 10 ms (two refreshes a frame); 30 and 20 Hz: one refresh.
        assert!(close(frame_budget(visible(144.), MS, MS, 0., 0.), STEP_BUDGET));
        assert!(close(frame_budget(visible(30.), MS, MS, 0., 0.), 1. / 30. - 4. * MS));
        assert!(close(frame_budget(visible(20.), MS, MS, 0., 0.), 1. / 20. - 4. * MS));
        // A step that ran 8 ms past its deadline lately takes its place.
        assert!(close(frame_budget(visible(30.), MS, MS, 0., 8. * MS), 1. / 30. - 9. * MS));
        assert!(close(frame_budget(visible(60.), MS, MS, 0., 8. * MS), STEP_BUDGET));
        // Slow drawing (a software renderer): frames come eight drawings apart,
        // rounded up to whole refreshes (240 ms is 15 refreshes at 60 Hz).
        assert!(close(frame_budget(visible(60.), 30. * MS, 30. * MS, 0., 0.), 15. / 60. - 33. * MS));
        assert!((frame_period(1. / 60., 30. * MS) - 15. / 60.).abs() < 1e-9);
        assert!((frame_period(1. / 60., 4. * MS) - 1. / 60.).abs() < 1e-9);
        assert!((frame_period(1. / 60., 7. * MS) - 4. / 60.).abs() < 1e-9);
        // However slow, the picture moves twice a second.
        assert!((frame_period(1. / 60., 400. * MS) - 0.5).abs() < 1e-9);
        // An unseen frame (the hidden-window timer) and a display with no rate known.
        assert!(close(frame_budget(visible(60.), MS, MS, 0.1, 0.), UNSEEN));
        assert!(close(frame_budget(Pace { interval: 0., due: false, drawn: MS, left: 100. }, MS, MS, 0., 0.), 1. / 60. - 4. * MS));
        assert_eq!(frame_budget(Pace { due: true, left: -0.1, ..visible(60.) }, MS, MS, 0., 0.), MAX_DISPLAY_SLICE);
    }

    #[test]
    fn display_steps_never_get_less_of_a_frame_than_the_earlier_fixed_budget() {
        // The earlier build ran 10 ms of steps, then drew; the display showed the
        // picture at the next refresh. Its share of the window's time is the floor.
        for hz in [20., 24., 30., 48., 50., 60., 75., 90., 100., 120., 144., 165., 240.] {
            let interval = 1. / hz;
            for drawn in [0.2, 1., 2., 4., 6., 8., 12., 16., 25.] {
                let drawn = drawn * MS;
                let period = |work: f64| ((work + drawn + OVERRUN) / interval - 1e-9).ceil().max(1.) * interval;
                let earlier = STEP_BUDGET / period(STEP_BUDGET);
                let budget = frame_budget(visible(hz), drawn, drawn, 0., 0.);
                let share = budget / period(budget);
                assert!(share >= earlier - 1e-9, "{hz} Hz, drawing {drawn}: {share} < {earlier}");
                // A frame whose steps run one refresh past the deadline still
                // shows within two refreshes (or the earlier budget's period).
                if DRAW_SHARE * drawn <= LONGEST_STILL {
                    assert!(period(budget) <= period(STEP_BUDGET).max(interval) + 1e-9, "{hz} Hz, drawing {drawn}");
                    assert!(period(budget) + interval <= (2. * interval).max(period(STEP_BUDGET) + interval) + 1e-9);
                }
                // Drawing beyond its share of two 60 Hz frames spaces the frames out to that share.
                assert!(DRAW_SHARE * drawn <= LONGEST_STILL || drawn <= period(budget) / DRAW_SHARE + 1e-9, "{hz} Hz, drawing {drawn}");
            }
        }
    }

    /// Display steps of `items` pieces of 1 ms each, a checkpoint after each,
    /// in a loop that knows its items.
    fn stepped(items: u32) -> Steps<u32> {
        one_earlier_step(items, 1, true)
    }

    #[test]
    fn the_window_stops_its_steps_at_the_frame_budget_and_finishes_short_overdue_work() {
        // The pacing clock moves only by the steps' own 1 ms each: the same frames on any machine.
        let _clock = crate::loading_work::clock::hold();
        let mut pacing = Pacing::default();
        let mut opening = stepped(120);
        let mut frames = 0;
        let mut spent = 0.;
        let result = loop {
            frames += 1;
            let began = crate::loading_work::clock::now();
            pacing.frame(visible(60.));
            // This frame's budget as the window works it out: the median of the last eight frames'
            // drawing (no time passes between frames on the held clock, so nothing was waited).
            let budget = frame_budget(visible(60.), pacing.typical(), pacing.typical(), 0., median(pacing.overrun));
            let result = pacing.steps(&mut opening, visible(60.));
            let took = crate::loading_work::clock::now().saturating_duration_since(began).as_secs_f64();
            spent += took;
            if let Some(result) = result {
                break result;
            }
            // One frame's steps end at its budget plus the step under way, and
            // never before the earlier build's whole budget.
            assert!(took < 1. / 60. + 25. * MS, "frame {frames}: {took} s");
            assert!(took >= STEP_BUDGET, "frame {frames}: {took} s");
            // Exactly: the first checkpoint at or past the budget (steps of 1 ms).
            assert!(took >= budget - 1e-9 && took < budget + MS + 1e-9, "frame {frames}: {took} s against {budget} s");
        };
        assert_eq!(result, Ok(120));
        assert!(opening.is_none());
        // 120 ms of steps, at about 13 ms a frame and never less than 10 ms:
        // several steps a frame, so the count follows the time the steps
        // took, not a fixed number.
        assert!(spent >= 120. * MS, "{spent} s");
        assert!(frames > 1 && f64::from(frames) <= spent / STEP_BUDGET + 1., "{frames} frames in {spent} s");
        // Short overdue work still finishes in one frame.
        let mut opening = stepped(60);
        assert_eq!(Pacing::default().steps(&mut opening, Pace { interval: 1. / 60., due: true, drawn: MS, left: -0.1 }), Some(Ok(60)));
    }

    #[test]
    fn overdue_scene_uploads_keep_pumping_the_window_even_without_a_work_estimate() {
        let _clock = crate::loading_work::clock::hold();
        for known in [false, true] {
            crate::loading_work::ledger::begin();
            let mut opening = one_earlier_step(160, 10, known);
            let mut pacing = Pacing::default();
            let late = Pace { due: true, left: -4., ..visible(60.) };
            let mut frames = 0;
            loop {
                let start = crate::loading_work::clock::now();
                pacing.frame(late);
                frames += 1;
                let result = pacing.steps(&mut opening, late);
                let elapsed = crate::loading_work::clock::now().duration_since(start).as_secs_f64();
                assert!(elapsed <= MAX_DISPLAY_SLICE + 0.010, "held the window for {elapsed}s");
                if let Some(result) = result {
                    assert_eq!(result, Ok(160));
                    break;
                }
                assert!(frames < 10);
            }
            assert!(frames >= 7);
            assert_eq!(crate::loading_work::ledger::counts().2, 0);
        }
    }

    #[test]
    fn slow_drawing_gives_a_frames_steps_longer_and_one_slow_frame_changes_nothing() {
        let mut pacing = Pacing::default();
        let slow = Pace { interval: 1. / 60., due: false, drawn: 40. * MS, left: 100. };
        for _ in 0..5 {
            pacing.frame(slow);
        }
        // A software renderer's 40 ms pictures would normally leave 290 ms
        // for steps. Give the event loop a turn at the responsiveness limit.
        assert_eq!(frame_budget(slow, pacing.typical(), pacing.typical(), 0., 0.), MAX_DISPLAY_SLICE);
        // Quick drawing: one refresh, as before.
        let mut pacing = Pacing::default();
        pacing.frame(visible(60.));
        // One slow frame among quick ones (the GPU busy for a moment) does not
        // cut or stretch the next frames' work.
        pacing.frame(slow);
        for _ in 0..3 {
            pacing.frame(visible(60.));
        }
        assert!(pacing.drawing() > 0.039);
        assert!(close_to(frame_budget(visible(60.), pacing.typical(), pacing.typical(), 0., 0.), 1. / 60. - 4. * MS));
    }

    /// One step of the earlier build (no yield point of its own inside) of
    /// `items` pieces of `ms` each, a loading-step checkpoint between them;
    /// `known`: the loop counts its items, the shape of the lamp rebuild at a
    /// battle's end.
    fn one_earlier_step(items: u32, ms: u32, known: bool) -> Steps<u32> {
        Some(Box::pin(async move {
            let mut count = known.then(|| crate::loading_work::ledger::Known::new(items, 0));
            for _ in 0..items {
                if let Some(count) = &mut count {
                    count.item((0, 0.));
                }
                crate::loading_work::checkpoint().await;
                // The item's work: exactly `ms` on a held pacing clock.
                crate::loading_work::clock::pass(std::time::Duration::from_millis(ms.into()));
            }
            Ok(items)
        }))
    }

    fn frames_to_finish(opening: &mut Steps<u32>, pace: Pace) -> u32 {
        let mut pacing = Pacing::default();
        let mut frames = 0;
        loop {
            frames += 1;
            pacing.frame(pace);
            if pacing.steps(opening, pace).is_some() {
                return frames;
            }
            assert!(frames < 1000);
        }
    }

    #[test]
    fn with_time_to_spare_a_long_step_is_split_and_without_it_runs_as_the_earlier_build_ran_it() {
        // Plenty of the fixed length left over the items left: the 60 ms step
        // is drawn through.
        let _clock = crate::loading_work::clock::hold();
        crate::loading_work::ledger::begin();
        let mut opening = one_earlier_step(12, 5, true);
        assert!(frames_to_finish(&mut opening, visible(60.)) >= 3);
        let (mine, earlier, spared) = crate::loading_work::ledger::counts();
        assert!(mine >= 2 && earlier == 0 && spared == mine, "{mine} {earlier} {spared}");
        // The fixed length nearly over: the earlier build drew no frame inside
        // this step, so neither does the window: one frame, as before.
        crate::loading_work::ledger::begin();
        let mut opening = one_earlier_step(12, 5, true);
        let tight = Pace { left: 0.04, ..visible(60.) };
        assert_eq!(frames_to_finish(&mut opening, tight), 1);
        assert_eq!(crate::loading_work::ledger::counts(), (0, 0, 0));
    }

    #[test]
    fn where_the_work_still_to_come_is_unknown_the_window_draws_no_more_than_the_earlier_build() {
        // However much of the fixed length is left, a step whose work left is
        // not known runs as the earlier build ran it.
        let _clock = crate::loading_work::clock::hold();
        crate::loading_work::ledger::begin();
        let mut opening = one_earlier_step(12, 5, false);
        assert_eq!(frames_to_finish(&mut opening, visible(60.)), 1);
        assert_eq!(crate::loading_work::ledger::counts(), (0, 0, 0));
    }

    #[test]
    fn at_the_earlier_builds_own_yield_points_the_window_draws_no_more_often_than_it_did() {
        // Work in a loop of the earlier build (`Budget::tick` after each 4 ms
        // item): it ended a frame after every three items (12 ms, past its
        // 10 ms). The window ends frames there at most as often, whatever the
        // time left.
        // Each item takes exactly 4 ms on a held pacing clock: a hosted
        // runner's 4 ms sleep can take 11 ms, which put every yield point at
        // the earlier build's 10 ms edge, where the machine's speed decided a frame.
        let _clock = crate::loading_work::clock::hold();
        crate::loading_work::ledger::begin();
        fn item() {
            crate::loading_work::clock::pass(std::time::Duration::from_millis(4));
        }
        let mut opening: Steps<u32> = Some(Box::pin(async {
            let mut budget = crate::loading_work::Budget::new();
            for _ in 0..30 {
                item();
                budget.tick().await;
            }
            Ok(30)
        }));
        let tight = Pace { left: 0.04, ..visible(60.) };
        frames_to_finish(&mut opening, tight);
        let (mine, earlier, spared) = crate::loading_work::ledger::counts();
        assert!(earlier >= 8 && mine <= earlier && spared == 0, "{mine} frames against {earlier}");
        // Exactly: a frame of the earlier build every three items (12 ms).
        assert_eq!(earlier, 10);
    }

    #[test]
    fn waiting_on_another_thread_ends_the_frame_at_once() {
        // On a held pacing clock: the frame ends without waiting out any of its budget.
        let _clock = crate::loading_work::clock::hold();
        let mut pacing = Pacing::default();
        let mut opening: Steps<u32> = Some(Box::pin(async {
            crate::loading_work::idle().await;
            Ok(1)
        }));
        let began = crate::loading_work::clock::now();
        assert_eq!(pacing.steps(&mut opening, visible(60.)), None);
        assert!(crate::loading_work::clock::now().saturating_duration_since(began).as_secs_f64() < 5. * MS);
        assert_eq!(pacing.steps(&mut opening, visible(60.)), Some(Ok(1)));
        // Nothing to step: no frame is counted.
        assert_eq!(pacing.steps(&mut opening, visible(60.)), None);
    }

    #[test]
    fn the_loading_screen_can_finish_before_a_server_welcomes_the_player() {
        let mut work = Work::default();
        for _ in 0..180 {
            assert!(!work.handover_frame(true, false));
        }
        assert!(!work.handover_frame(true, true));
        assert!(work.handover_frame(true, true));
    }

    #[test]
    fn ready_planet_load_hands_over_on_the_released_tick_even_after_retarget() {
        // Both Instant Action and an initially unknown server map use this gate.
        for online in [false, true] {
            let mut timeline = LoadingTimeline::default();
            let mut work = Work::default();
            for tick in 0..=817 {
                if online && tick == 240 {
                    timeline.targets = vec![Some([0.1, 0.2, 0.3, 0.4]); 4];
                }
                let elapsed = tick as f64 / 60.0 - LEAD;
                assert_eq!(work.handover_frame(elapsed >= timeline.duration(), true), tick == 817);
            }
        }
    }
}
