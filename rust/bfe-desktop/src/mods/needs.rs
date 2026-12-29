//! What preparing a mod needs of the computer: the disk space it writes and roughly how long
//! it takes, from the size of the mod's own files. Told to the player before it starts, and
//! refused when the disk cannot hold it, before anything is written.

use std::fs;
use std::path::Path;

use bfe_content::mods::{ModRecord, ModReplacement};

use super::{detect, is_preparable, size_text, ModContext, ModInspection};

const GB: f64 = 1024.0 * 1024.0 * 1024.0;
/// Below this an estimate is no reason to refuse a mod: the tools say so themselves if the disk
/// fills, and keep what is done.
const CHECKED: f64 = GB;
/// Kept free beside what is written.
const MARGIN: f64 = 32.0 * 1024.0 * 1024.0;
/// Prepared files against the mod's own: maps, models and sound came to 0.9 of the source at
/// most, armies alone to 0.18.
const WHOLE: f64 = 1.0;
const ARMIES_ONLY: f64 = 0.25;
/// The most a run holds against what it leaves: its temporary files, 1.25 measured.
const WORKING: f64 = 1.3;
/// Minutes for each GB of the mod's own files, on a fast and on a slow computer.
const MINUTES: [f64; 2] = [3.0, 10.0];

/// The disk space one install or preparation still takes, and the minutes it may last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Needs {
    pub bytes: f64,
    pub minutes: [f64; 2],
    // Keep the small-mod exemption tied to the whole job, even near the end of a large one.
    credited: f64,
}

impl Needs {
    fn of(source: f64, armies_only: bool) -> Self {
        Self { bytes: source * WORKING * if armies_only { ARMIES_ONLY } else { WHOLE }, minutes: MINUTES.map(|m| m * source / GB), credited: 0.0 }
    }

    /// Less what an earlier run already did.
    fn less(mut self, done: f64) -> Self {
        let left = if self.bytes > 0.0 { (1.0 - done / self.bytes).clamp(0.0, 1.0) } else { 1.0 };
        self.credited = self.bytes * (1.0 - left);
        self.bytes *= left;
        self.minutes = self.minutes.map(|m| m * left);
        self
    }

    /// "About 37 GB of free disk space and 1 to 3 hours. You can stop and continue later."
    pub fn text(&self) -> String {
        format!("About {} of free disk space and {}. You can stop and continue later.", size_text(self.bytes), self.time())
    }

    fn time(&self) -> String {
        let [least, most] = self.minutes;
        if most <= 5.0 {
            "a few minutes".into()
        } else if most < 90.0 {
            let five = |m: f64| ((m / 5.0).round() * 5.0).max(5.0);
            format!("{:.0} to {:.0} minutes", five(least), five(most).max(10.0))
        } else {
            let hours = [(least / 60.0).round().max(1.0), (most / 60.0).round().max(2.0)];
            format!("{:.0} to {:.0} hours", hours[0], hours[1])
        }
    }
}

fn armies_only(addon_dirs: &[String], replaces: &[ModReplacement]) -> bool {
    addon_dirs.is_empty() && !replaces.is_empty() && replaces.iter().all(|r| r.target.starts_with("side/"))
}

/// The temporary game tree can contain hard links to whole archives. The tools
/// discard it at restart, so none of those files count as finished work.
fn bytes_in(dir: &Path, work_root: bool) -> f64 {
    fs::read_dir(dir).into_iter().flatten().flatten().fold(0.0, |sum, entry| {
        sum + match entry.file_type() {
            Ok(kind) if kind.is_dir() && work_root && entry.file_name().to_string_lossy().starts_with("replace-") => 0.0,
            Ok(kind) if kind.is_dir() => bytes_in(&entry.path(), false),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0.0, |m| m.len() as f64),
            _ => 0.0,
        }
    })
}

impl ModContext {
    fn can_prepare(&self, inspection: &ModInspection) -> bool {
        self.toolchain.is_some()
            && (!inspection.addon_dirs.is_empty() || detect::has_preparable_replacements(&inspection.replaces, inspection.game))
    }

    /// What preparing an inspected mod takes once its files are in; none when it needs no preparing here.
    pub(super) fn needs_after_install(&self, inspection: &ModInspection) -> Option<Needs> {
        self.can_prepare(inspection)
            .then(|| Needs::of(inspection.total_bytes, armies_only(&inspection.addon_dirs, &inspection.replaces)))
    }

    /// What installing an inspected mod and preparing it takes in all.
    pub fn install_needs(&self, inspection: &ModInspection) -> Option<Needs> {
        let mut needs = self.needs_after_install(inspection)?;
        needs.bytes += inspection.total_bytes;
        Some(needs)
    }

    /// What is still to do of an installed mod's preparation, or all of it again once it is
    /// prepared; none when it has nothing to prepare.
    pub fn prepare_needs(&self, record: &ModRecord) -> Option<Needs> {
        if self.toolchain.is_none() || !is_preparable(record) {
            return None;
        }
        let dir = self.mods_dir.join(&record.id);
        let mut needs = Needs::of(bytes_in(&dir.join("source"), false), armies_only(&record.addon_dirs, &record.replaces));
        // The same files prepared before say more than an estimate.
        if record.prepared_bytes > 0.0 && !record.prepared_stale {
            needs.bytes = record.prepared_bytes * WORKING;
        }
        let work = dir.join("prepared").join(format!("{}.work", self.current_generation(record.game)));
        Some(needs.less(bytes_in(&work, true)))
    }

    /// The bytes free where the mods are kept.
    fn free_bytes(&self) -> Option<f64> {
        #[cfg(test)]
        if let Some(free) = self.free_for_tests {
            return Some(free);
        }
        let dir = self.mods_dir.ancestors().find(|dir| dir.exists())?;
        crate::archive::free_space(dir).map(|bytes| bytes as f64)
    }

    /// Refuses a preparation that the disk cannot hold beside `kept` bytes still to be written,
    /// before it starts. `next` is what to do once there is room.
    pub(super) fn check_room(&self, needs: Option<Needs>, kept: f64, next: &str) -> Result<(), String> {
        let (Some(needs), Some(free)) = (needs.filter(|n| n.bytes + n.credited >= CHECKED), self.free_bytes()) else { return Ok(()) };
        let needed = kept + needs.bytes;
        if free >= needed + MARGIN {
            return Ok(());
        }
        Err(format!(
            "Not enough free disk space. About {} is needed to prepare this mod, and {} is free. Free some space, then {next}.",
            size_text(needed),
            size_text(free)
        ))
    }
}
