//! Present a local tape's selected image while the exact authority catches up.
//! The map, its graphics resources and the viewer's camera stay on screen.
use super::replays::LocalSetup;
use crate::{
    local::{
        tape::{self, Track},
        thread::{AdmittedWorldInfo, WorldThread},
    },
    online::receiver::Receiver,
};
use bfe_family::GameFamily;
use bfe_storage::replay::{Records, Tape};
use std::{
    path::Path,
    sync::mpsc::{self, TryRecvError},
};

pub(super) fn admit(
    root: &Path,
    setup: &LocalSetup,
) -> Result<(WorldThread, AdmittedWorldInfo), String> {
    match &setup.mission {
        Some((selection, preferences)) => WorldThread::admit_scripted(
            root,
            setup.options.clone(),
            selection.clone(),
            *preferences,
            |_, _| {},
        ),
        None => WorldThread::admit_selected(
            root,
            setup.options.clone(),
            true,
            setup.options.bots.friendly_fire,
        ),
    }
}
enum Update {
    Image(Vec<Vec<u8>>),
    World(WorldThread, AdmittedWorldInfo),
    Error(String),
}

pub(super) struct Seek {
    pub tick: u32,
    updates: mpsc::Receiver<Update>,
    world: Option<WorldThread>,
}
impl Seek {
    pub fn start(path: &Path, root: &Path, tick: u32) -> Result<Self, String> {
        let (send, updates) = mpsc::channel();
        let path = path.to_owned();
        let root = root.to_owned();
        std::thread::Builder::new()
            .name("replay-seek".into())
            .spawn(move || {
                let result = (|| -> Result<(), String> {
                    let tape = Tape::open(&path).map_err(|e| e.to_string())?;
                    let setup: LocalSetup = serde_json::from_value(tape.header.setup.clone())
                        .map_err(|e| e.to_string())?;
                    let image = tape::read_image(tape, tick)?;
                    if send.send(Update::Image(image)).is_err() {
                        return Ok(());
                    }
                    let tape = Tape::open(&path).map_err(|e| e.to_string())?;
                    let (world, info) = admit(&root, &setup)?;
                    world.playback_speed(0);
                    world.fast_forward_to(tick);
                    world.install_tape(Track::Play(Records::new(tape)));
                    let _ = send.send(Update::World(world, info));
                    Ok(())
                })();
                if let Err(e) = result {
                    let _ = send.send(Update::Error(e));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tick,
            updates,
            world: None,
        })
    }
    /// The receiver under construction has to stay on the render thread. It consumes
    /// every publication up to the key, including the local mission and Space fields.
    pub fn poll(
        &mut self,
        meta: &AdmittedWorldInfo,
        family: GameFamily,
        shown: &mut Box<Receiver>,
        catching: &mut Option<Box<Receiver>>,
        now: &mut f64,
    ) -> Result<Option<WorldThread>, String> {
        if self.world.is_none() {
            match self.updates.try_recv() {
                Ok(Update::Image(parts)) if !parts.is_empty() => {
                    let mut preview = receiver(meta, family);
                    for part in parts {
                        preview.message(false, &part, 0.);
                    }
                    if let Some(error) = preview.error() {
                        return Err(error);
                    }
                    *shown = preview;
                }
                Ok(Update::World(w, info)) => {
                    *catching = Some(receiver(&info, family));
                    w.set_paused(false);
                    self.world = Some(w);
                }
                Ok(Update::Error(e)) => return Err(e),
                Err(TryRecvError::Disconnected) => return Err(super::text_language::caption("Replay seek stopped.").into()),
                Ok(_) | Err(TryRecvError::Empty) => {}
            }
        }
        if let (Some(world), Some(fresh)) = (&mut self.world, catching.as_mut()) {
            let ms = world.latest_tick() * 1000. / 60.;
            world.poll_publications(fresh, ms)?;
            if world.latest_tick() >= f64::from(self.tick) {
                world.poll_publications(fresh, ms)?;
                *shown = catching.take().unwrap();
                *now = ms;
                return Ok(self.world.take());
            }
        }
        Ok(None)
    }
}
fn receiver(info: &AdmittedWorldInfo, family: GameFamily) -> Box<Receiver> {
    let mut receiver = Box::new(Receiver::with_bounds(
        info.registry.clone(),
        info.wire_bounds,
    ));
    receiver.control_family = family;
    receiver.welcomed = true;
    receiver.registry = true;
    receiver.own.id = info.player_id;
    if family == GameFamily::Swbf2 {
        receiver.enable_local_infantry_view();
    }
    if info.space_counts.any() {
        receiver.space = Some(crate::local::space::History::new(info.space_counts));
    }
    receiver
}
