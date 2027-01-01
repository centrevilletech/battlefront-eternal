//! Start the first menu as soon as its own graphics programs are ready.
//! The battle shaders need the device, but no window, map, queue or GL
//! context. They can compile while the player chooses a game and map.
use super::Pipeline;
use crate::graphics::timing::Timing;
use std::thread::{self, JoinHandle};
use wgpu::{Device, ErrorFilter};

type Programs = Result<Box<Pipeline>, String>;

pub(super) struct Battle {
    worker: Option<JoinHandle<Programs>>,
    programs: Option<Programs>,
}

fn compile(device: &Device) -> Programs {
    // Native wgpu error scopes are per thread. Establish and pop the scope
    // here so menu validation remains independent of battle validation.
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let programs = Box::new(Pipeline::new(device));
    match pollster::block_on(validation.pop()) {
        Some(error) => Err(error.to_string()),
        None => Ok(programs),
    }
}

impl Battle {
    pub(super) fn start(device: &Device) -> Self {
        let gpu = device.clone();
        match thread::Builder::new()
            .name("battle-shaders".into())
            .stack_size(8 << 20)
            .spawn(move || compile(&gpu))
        {
            Ok(worker) => Self {
                worker: Some(worker),
                programs: None,
            },
            Err(_) => Self {
                worker: None,
                programs: Some(compile(device)),
            },
        }
    }

    /// Only a world draw needs to wait. Keep a failure for later maps so
    /// they take the same compatibility path without another compile.
    pub(super) fn for_draw(&mut self) -> Result<&mut Pipeline, &str> {
        if let Some(worker) = self.worker.take() {
            self.programs = Some(
                worker
                    .join()
                    .unwrap_or_else(|_| Err("battle shader thread stopped".into())),
            );
        }
        self.programs
            .as_mut()
            .expect("battle compiler result")
            .as_deref_mut()
            .map_err(|error| error.as_str())
    }

    /// A menu, resize, skipped eye or hidden mirror never waits for shaders.
    pub(super) fn timing(&mut self, active: bool) -> Option<&mut Timing> {
        match self.programs.as_mut()? {
            Ok(programs) if active => Some(&mut programs.timing),
            _ => None,
        }
    }

    pub(super) fn reset_timing(&mut self) {
        if let Some(timer) = self.timing(true) {
            timer.reset();
        }
    }
}

impl Drop for Battle {
    fn drop(&mut self) {
        // Finish device work before a shutdown in the menu tears down the
        // headset and native device providers.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn menus_do_not_join_and_an_error_stays_local_to_world_draws() {
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            Err("unsupported pipeline".into())
        });
        let mut battle = Battle {
            worker: Some(worker),
            programs: None,
        };
        battle.reset_timing();
        assert!(battle.timing(true).is_none());
        assert!(battle.worker.is_some());
        tx.send(()).unwrap();
        for _ in 0..2 {
            assert_eq!(battle.for_draw().err(), Some("unsupported pipeline"));
            assert!(battle.timing(true).is_none());
        }
        assert!(battle.worker.is_none());
    }

    #[test]
    fn closing_in_the_menu_finishes_a_pending_compilation() {
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            tx.send(()).unwrap();
            Err("unused".into())
        });
        drop(Battle {
            worker: Some(worker),
            programs: None,
        });
        rx.try_recv().expect("thread joined");
    }
}
