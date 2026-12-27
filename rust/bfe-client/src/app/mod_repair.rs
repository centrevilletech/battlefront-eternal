//! Mods whose prepared files are damaged, put right without the player: a finished preparation listed a
//! file that is gone or cut short (`ModContext::repairable`), so battles leave the mod out. Each is
//! prepared again from its kept files, once a start, at a low priority while the player is in the menus.
//! A mod whose own files are bad is not one of these: its record says what is wrong with it.

use super::settings::AppSettingsStore;
use super::shell::ShellHost;
use bfe_desktop::mods::{CancelToken, ModContext};
use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(super) enum Step {
    /// Nothing to do, or nothing left.
    Idle,
    /// A repair is running: the other background work waits.
    Working,
    /// Mods were repaired just now: the menus read the lists again.
    Repaired,
}

/// A mod tried (its id), then the end of the run (None).
type Report = Option<(String, bool)>;

#[derive(Default)]
pub(super) struct ModRepair {
    run: Option<(CancelToken, Receiver<Report>)>,
    /// Every mod was looked at this start.
    looked: bool,
    /// The mods whose preparation ended this start, whatever came of it.
    tried: BTreeSet<String>,
    repaired: bool,
}

impl ModRepair {
    /// A frame in the menus with the mod manager closed.
    pub(super) fn step(&mut self, shell: &ShellHost, settings: &AppSettingsStore) -> Step {
        if let Some((_, reports)) = &self.run {
            loop {
                match reports.try_recv() {
                    Ok(Some((id, ready))) => {
                        self.tried.insert(id);
                        self.repaired |= ready;
                    }
                    Err(TryRecvError::Empty) => return Step::Working,
                    Ok(None) | Err(TryRecvError::Disconnected) => break,
                }
            }
            self.run = None;
            self.looked = true;
            return if std::mem::take(&mut self.repaired) { Step::Repaired } else { Step::Idle };
        }
        if self.looked {
            return Step::Idle;
        }
        let (mut ctx, _) = shell.mod_context(settings);
        ctx.tool_env.insert("BFE_LOW_PRIORITY".into(), "1".into());
        let (send, reports) = mpsc::channel();
        let cancel = CancelToken::new();
        let (token, tried) = (cancel.clone(), self.tried.clone());
        let started = std::thread::Builder::new().name("bfe-mods-repair".into()).spawn(move || {
            repair(&ctx, &token, &tried, |report| {
                let _ = send.send(Some(report));
            });
            let _ = send.send(None);
        });
        if started.is_err() {
            self.looked = true;
            return Step::Idle;
        }
        self.run = Some((cancel, reports));
        Step::Working
    }

    /// The menus were left, or the mod manager opened: a repair still going is stopped. Its finished
    /// steps are kept, and it goes on in the menus.
    pub(super) fn stop(&mut self) {
        if let Some((cancel, reports)) = self.run.take() {
            cancel.cancel();
            for (id, ready) in reports.try_iter().flatten() {
                self.tried.insert(id);
                self.repaired |= ready;
            }
        }
    }
}

fn repair(ctx: &ModContext, cancel: &CancelToken, tried: &BTreeSet<String>, mut report: impl FnMut((String, bool))) {
    for id in ctx.repairable() {
        if cancel.is_cancelled() {
            return;
        }
        if tried.contains(&id) {
            continue;
        }
        eprintln!("mod repair: preparing {id} again (its prepared files are damaged)");
        let result = ctx.prepare_mod(&id, cancel, |_| {});
        if cancel.is_cancelled() && result.is_err() {
            return;
        }
        match &result {
            Ok(_) => eprintln!("mod repair: {id} is ready"),
            Err(error) => eprintln!("mod repair: {id} could not be prepared: {error}"),
        }
        report((id, result.is_ok()));
    }
}
