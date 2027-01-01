//! YOUR GAME CONTENT screen: inspect prepared files against receipts, repair
//! only what is wrong, add Enhanced Sound, or prepare either/both games again
//! from the player's own copy using beside-and-swap staging.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use bfe_desktop::reprepare::{
    existing_family_bytes, inspect_library, peak_bytes_needed, LibraryHealth, RebuildMode,
    SpaceRequest, Swbf1ContentState,
};
use bfe_desktop::swbf2_tree::Swbf2Record;
use bfe_family::GameFamily;
use serde_json::Value;

use super::first_run::{clock, Action, Setup, SetupFact, SetupSound, SetupView};
use super::games::{expected_bytes, found_where, free_bytes, game_name, size_text};
use super::text_language::told;

/// Which game(s) a YOUR GAME CONTENT action targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FamilyChoice {
    Swbf1,
    Swbf2,
    Both,
}

impl FamilyChoice {
    pub fn from_list(list: &[GameFamily]) -> Option<Self> {
        let has1 = list.contains(&GameFamily::Swbf1);
        let has2 = list.contains(&GameFamily::Swbf2);
        match (has1, has2) {
            (true, true) => Some(Self::Both),
            (true, false) => Some(Self::Swbf1),
            (false, true) => Some(Self::Swbf2),
            (false, false) => None,
        }
    }

    pub fn families(self) -> Vec<GameFamily> {
        match self {
            Self::Swbf1 => vec![GameFamily::Swbf1],
            Self::Swbf2 => vec![GameFamily::Swbf2],
            Self::Both => vec![GameFamily::Swbf1, GameFamily::Swbf2],
        }
    }
}

/// What action the player selected on YOUR GAME CONTENT to confirm before
/// starting `prepare.py`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReprepareTarget {
    /// Fresh beside-and-swap rebuild of one game or both from their copies.
    Rebuild(FamilyChoice),
    /// Lightweight in-place repair of only missing, outdated, or upgradable steps.
    Repair(FamilyChoice),
    /// In-place addition of Enhanced Sound for games prepared without it.
    AddSound(FamilyChoice),
}

impl ReprepareTarget {
    /// Whether this operation writes into a sibling staging folder and swaps
    /// atomically on completion (never touching the live library until verified).
    pub fn is_beside_and_swap(self) -> bool {
        matches!(self, Self::Rebuild(_))
    }

    /// The ordered game families this operation prepares.
    pub fn families(self) -> Vec<GameFamily> {
        match self {
            Self::Rebuild(c) | Self::Repair(c) | Self::AddSound(c) => c.families(),
        }
    }
}

struct InspectResult {
    health: LibraryHealth,
    existing: [f64; 2],
    free: Option<f64>,
}

/// Live state for the YOUR GAME CONTENT screen owned inside [`Setup`].
pub struct ContentManager {
    /// Active content root being inspected and managed.
    pub content_root: PathBuf,
    /// Tools directory (`content-version.json`) used for verification.
    pub tools_dir: Option<PathBuf>,
    /// Latest completed verification report across both games.
    pub health: Option<LibraryHealth>,
    /// Deduplicated bytes on disk for `[swbf1, swbf2]`.
    pub existing_bytes: [f64; 2],
    /// Free bytes on the content root's drive, if reported by the OS.
    pub free_bytes: Option<f64>,
    /// Background thread channel running `inspect_library` + disk stats.
    verify_rx: Option<mpsc::Receiver<InspectResult>>,
    /// True once the player explicitly triggered CHECK MY CONTENT in this visit.
    pub verified_by_user: bool,
    /// Optional confirmation step before starting a rebuild/repair/sound add.
    pub confirm: Option<ReprepareTarget>,
    /// One-line notice (for example after cancelling a beside-and-swap rebuild).
    pub notice: Option<String>,
    /// Sound jobs that resume when this screen closes.
    pub pending_sound: Vec<GameFamily>,
}

impl ContentManager {
    /// Starts inspecting `content_root` in the background so opening the screen
    /// never stalls the UI thread.
    pub fn open(content_root: PathBuf, tools_dir: Option<PathBuf>) -> Self {
        let mut mgr = Self {
            content_root,
            tools_dir,
            health: None,
            existing_bytes: [0.0, 0.0],
            free_bytes: None,
            verify_rx: None,
            verified_by_user: false,
            confirm: None,
            notice: None,
            pending_sound: Vec::new(),
        };
        mgr.spawn_inspect();
        mgr
    }

    /// Creates a synchronously populated manager for unit tests.
    #[cfg(test)]
    pub fn from_health(
        content_root: PathBuf,
        health: LibraryHealth,
        existing_bytes: [f64; 2],
        free_bytes: Option<f64>,
    ) -> Self {
        Self {
            content_root,
            tools_dir: None,
            health: Some(health),
            existing_bytes,
            free_bytes,
            verify_rx: None,
            verified_by_user: false,
            confirm: None,
            notice: None,
            pending_sound: Vec::new(),
        }
    }

    /// Runs a fresh read-only verification of receipts against files on disk.
    pub fn start_verify(&mut self) {
        self.verified_by_user = true;
        self.notice = None;
        self.spawn_inspect();
    }

    fn spawn_inspect(&mut self) {
        let root = self.content_root.clone();
        let tools = self.tools_dir.clone();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let health = inspect_library(&root, tools.as_deref());
            let existing = [
                existing_family_bytes(&root, GameFamily::Swbf1),
                existing_family_bytes(&root, GameFamily::Swbf2),
            ];
            let free = free_bytes(&root);
            let _ = tx.send(InspectResult {
                health,
                existing,
                free,
            });
        });
        self.verify_rx = Some(rx);
    }

    /// Polls the background verification thread without blocking. Returns true
    /// when fresh results arrived.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.verify_rx else {
            return false;
        };
        match rx.try_recv() {
            Ok(res) => {
                self.health = Some(res.health);
                self.existing_bytes = res.existing;
                self.free_bytes = res.free;
                self.verify_rx = None;
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.verify_rx = None;
                false
            }
        }
    }

    /// Whether a background content verification is still running.
    pub fn verifying(&self) -> bool {
        self.verify_rx.is_some()
    }

    /// Returns the install copy directory for `family` if one was found and
    /// passed its check (or could not be checked, matching PREPARE ANYWAY).
    pub fn runnable_copy<'a>(&self, setup: &'a Setup, family: GameFamily) -> Option<&'a Path> {
        let (copy, check) = match family {
            GameFamily::Swbf1 => (setup.copies.get(setup.selected), &setup.check),
            GameFamily::Swbf2 => (setup.copies2.first(), &setup.check2),
        };
        let copy = copy?;
        let check = check.as_ref()?;
        if check["ok"] == true || check["unavailable"] == true {
            Some(copy.dir.as_path())
        } else {
            None
        }
    }

    /// Families that currently have missing files, an older generation, or an
    /// incomplete preparation AND have a runnable install copy to repair from
    /// (or can be normalized in place without a game copy).
    pub fn repairable_families(&self, setup: &Setup) -> Vec<GameFamily> {
        let Some(health) = &self.health else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if health.swbf1.needs_attention() && self.runnable_copy(setup, GameFamily::Swbf1).is_some() {
            out.push(GameFamily::Swbf1);
        }
        let swbf2_needs_tools = setup.two_games
            && (matches!(
                health.swbf2.record,
                Swbf2Record::Upgradable | Swbf2Record::Resumable
            ) || (health.swbf2.record == Swbf2Record::Complete
                && !health.swbf2.missing_enhanced_sound.is_empty()));
        if (swbf2_needs_tools && self.runnable_copy(setup, GameFamily::Swbf2).is_some())
            || (setup.two_games && health.swbf2.needs_canonical_normalize)
        {
            out.push(GameFamily::Swbf2);
        }
        out
    }

    /// True when the selected repair can finish directly inside the prepared
    /// library without running Python tools or needing the original game copy.
    pub fn is_in_library_normalize_only(&self, setup: &Setup, target: ReprepareTarget) -> bool {
        let Some(health) = &self.health else {
            return false;
        };
        matches!(target, ReprepareTarget::Repair(FamilyChoice::Swbf2))
            && health.swbf2.needs_canonical_normalize
            && self.runnable_copy(setup, GameFamily::Swbf2).is_none()
    }

    /// Families that are playable right now with Enhanced Sound turned off AND
    /// have a runnable install copy to build Enhanced Sound from.
    pub fn sound_addable_families(&self, setup: &Setup) -> Vec<GameFamily> {
        let Some(health) = &self.health else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if health.swbf1.enhanced_sound_off()
            && self.runnable_copy(setup, GameFamily::Swbf1).is_some()
        {
            out.push(GameFamily::Swbf1);
        }
        if setup.two_games
            && health.swbf2.enhanced_sound_off()
            && self.runnable_copy(setup, GameFamily::Swbf2).is_some()
        {
            out.push(GameFamily::Swbf2);
        }
        out
    }

    /// Computes peak extra bytes needed for `target` given the current Enhanced
    /// Sound setting and check counts.
    pub fn space_needed(&self, setup: &Setup, target: ReprepareTarget) -> f64 {
        if self.is_in_library_normalize_only(setup, target) {
            return 16.0 * 1024.0 * 1024.0;
        }
        let enhanced = match target {
            ReprepareTarget::AddSound(_) => true,
            _ => setup.enhanced_sound,
        };
        let mut requests = Vec::new();
        for family in target.families() {
            let check = match family {
                GameFamily::Swbf1 => setup.check.as_ref(),
                GameFamily::Swbf2 => setup.check2.as_ref(),
            };
            let full = check_expected_bytes(family, check, enhanced);
            let existing = self.existing_bytes[usize::from(family == GameFamily::Swbf2)];
            let mode = match target {
                ReprepareTarget::Rebuild(_) => RebuildMode::BesideAndSwap {
                    existing_bytes: existing,
                },
                ReprepareTarget::AddSound(_) => {
                    let without_sound = check_expected_bytes(family, check, false);
                    let with_sound = check_expected_bytes(family, check, true);
                    RebuildMode::InPlace {
                        extra_bytes: (with_sound - without_sound).max(256.0 * 1024.0 * 1024.0),
                    }
                }
                ReprepareTarget::Repair(_) => {
                    // Conservative repair headroom: at least 512 MB or any gap to full size.
                    let gap = (full - existing).max(512.0 * 1024.0 * 1024.0);
                    RebuildMode::InPlace { extra_bytes: gap }
                }
            };
            requests.push(SpaceRequest {
                family,
                needed_bytes: full,
                mode,
            });
        }
        peak_bytes_needed(&requests)
    }

    /// Estimated wall time in seconds for `target`.
    pub fn estimated_seconds(&self, setup: &Setup, target: ReprepareTarget) -> f64 {
        if self.is_in_library_normalize_only(setup, target) {
            return 5.0;
        }
        let mut total = 0.0;
        for family in target.families() {
            match target {
                ReprepareTarget::AddSound(_) => {
                    let check = match family {
                        GameFamily::Swbf1 => setup.check.as_ref(),
                        GameFamily::Swbf2 => setup.check2.as_ref(),
                    };
                    if let Some(c) = check {
                        let with = super::first_run::plan_seconds(family, c, true, &setup.book);
                        let without = super::first_run::plan_seconds(family, c, false, &setup.book);
                        total += (with - without).max(60.0);
                    }
                }
                _ => {
                    total += setup.expected_seconds(family);
                }
            }
        }
        total
    }

    /// Whether free space is known to be insufficient for `target`.
    pub fn space_shortfall(&self, setup: &Setup, target: ReprepareTarget) -> Option<(f64, f64)> {
        let needed = self.space_needed(setup, target);
        let free = self.free_bytes?;
        (needed > 0.0 && free < needed).then_some((needed, free))
    }

    /// Builds the ordered action buttons for YOUR GAME CONTENT (or its
    /// confirmation step).
    pub fn actions(&self, setup: &Setup) -> Vec<(String, Action)> {
        let button = |label: &str, action| (label.into(), action);
        if let Some(target) = self.confirm {
            let mut out = Vec::new();
            let fits = self.space_shortfall(setup, target).is_none();
            if fits {
                let go_label = match target {
                    ReprepareTarget::Rebuild(_) => "PREPARE NOW",
                    ReprepareTarget::Repair(_) => "REPAIR NOW",
                    ReprepareTarget::AddSound(_) => "ADD ENHANCED SOUND",
                };
                out.push(button(go_label, Action::ConfirmReprepare));
            } else {
                // Re-check free space after the user frees room on disk.
                out.push(button("CHECK SPACE AGAIN", Action::VerifyContent));
            }
            out.push(button("BACK TO CONTENT", Action::BackToContent));
            if setup.back.is_some() {
                out.push(button("BACK TO MENU", Action::MainMenu));
            }
            if matches!(target, ReprepareTarget::Rebuild(_)) {
                out.push(button("ENHANCED SOUND", Action::Sound));
            }
            return out;
        }

        let mut out = Vec::new();
        let repairable = self.repairable_families(setup);
        let sound_addable = self.sound_addable_families(setup);
        let can1 = self.runnable_copy(setup, GameFamily::Swbf1).is_some();
        let can2 = setup.two_games && self.runnable_copy(setup, GameFamily::Swbf2).is_some();

        if let Some(choice) = FamilyChoice::from_list(&repairable) {
            out.push(button(
                "REPAIR CONTENT",
                Action::SelectReprepare(ReprepareTarget::Repair(choice)),
            ));
        }
        if let Some(choice) = FamilyChoice::from_list(&sound_addable) {
            // What the menus are making can be finished here in one go instead.
            let pending = sound_addable.iter().all(|family| self.pending_sound.contains(family));
            out.push(button(
                if pending { "FINISH ENHANCED SOUND" } else { "ADD ENHANCED SOUND" },
                Action::SelectReprepare(ReprepareTarget::AddSound(choice)),
            ));
        }
        out.push(button("CHECK MY CONTENT", Action::VerifyContent));
        if can1 {
            let prepared1 = self.health.as_ref().is_some_and(|h| h.swbf1.plays());
            let label = if prepared1 {
                "PREPARE 2004 AGAIN"
            } else {
                "PREPARE BATTLEFRONT (2004)"
            };
            out.push(button(
                label,
                Action::SelectReprepare(ReprepareTarget::Rebuild(FamilyChoice::Swbf1)),
            ));
        }
        if can2 {
            let prepared2 = self.health.as_ref().is_some_and(|h| h.swbf2.plays());
            let label = if prepared2 {
                "PREPARE 2005 AGAIN"
            } else {
                "PREPARE BATTLEFRONT II (2005)"
            };
            out.push(button(
                label,
                Action::SelectReprepare(ReprepareTarget::Rebuild(FamilyChoice::Swbf2)),
            ));
        }
        if can1 && can2 {
            out.push(button(
                "PREPARE BOTH AGAIN",
                Action::SelectReprepare(ReprepareTarget::Rebuild(FamilyChoice::Both)),
            ));
        }
        if (!can1 && !setup.copies.is_empty())
            || (setup.two_games && !can2 && !setup.copies2.is_empty())
        {
            out.push(button("CHECK COPIES AGAIN", Action::Check));
        }
        out.push(button("CHOOSE GAME FOLDER", Action::Choose));
        if !can1 || (setup.two_games && !can2) {
            out.push(button("IMPORT CONTENT EXPORT", Action::Import));
        }
        if setup.back.is_some() {
            out.push(button("BACK TO MENU", Action::MainMenu));
        }
        if can1 || can2 {
            out.push(button("ENHANCED SOUND", Action::Sound));
        }
        out.push(button(
            if setup.show_details {
                "HIDE FOLDERS"
            } else {
                "SHOW FOLDERS"
            },
            Action::Details,
        ));
        out
    }

    /// Builds the [`SetupView`] for YOUR GAME CONTENT or its confirmation step.
    pub fn view(&self, setup: &Setup, action_pairs: &[(String, Action)]) -> SetupView {
        if let Some(target) = self.confirm {
            return self.confirm_view(setup, target, action_pairs);
        }
        self.hub_view(setup, action_pairs)
    }

    fn hub_view(&self, setup: &Setup, action_pairs: &[(String, Action)]) -> SetupView {
        let needs_attention = self.health.as_ref().is_some_and(LibraryHealth::any_needs_attention);
        let mut v = SetupView {
            actions: action_pairs.iter().map(|(label, _)| label.clone()).collect(),
            listing: true,
            busy: self.verifying()
                || (!setup.copies.is_empty() && setup.check.is_none())
                || (!setup.copies2.is_empty() && setup.check2.is_none()),
            title: "YOUR GAME CONTENT".into(),
            warning: needs_attention,
            ..SetupView::default()
        };

        if let Some(notice) = &self.notice {
            v.detail = notice.clone();
        } else if self.verifying() {
            v.detail = "Checking your prepared game files against their receipts. Nothing is changed while this runs.".into();
        } else if self.verified_by_user {
            if needs_attention {
                v.detail = "Content check found items that need attention below. REPAIR CONTENT rebuilds only what is missing or out of date; PREPARE AGAIN rebuilds a game fresh from your copy beside your current library and swaps it in when done.".into();
            } else {
                v.detail = "The check found nothing wrong. It does not read every file in full, so if a battle still cannot read its files, prepare that game again. You can prepare either game or both again fresh from your copy (rebuilt beside your current library and swapped in when done; nothing is changed in your game folder).".into();
            }
        } else if needs_attention {
            v.detail = "Some prepared game files need attention below. Check or repair them, or prepare again fresh from your copy beside your current library.".into();
        } else {
            v.detail = "Check your prepared files against their receipts, add Enhanced Sound, or prepare either game or both again fresh from your game copy. Rebuilding writes into a fresh folder beside your current library and swaps it in when done, so your games stay playable if you cancel.".into();
        }

        // Fact rows for each game.
        if let Some(health) = &self.health {
            let (val1, st1) = swbf1_status_line(&health.swbf1, setup.copies.get(setup.selected), &setup.check,
                self.pending_sound.contains(&GameFamily::Swbf1));
            v.facts.push(SetupFact {
                name: game_name(GameFamily::Swbf1).to_uppercase(),
                value: val1,
                monospace: false,
                status: st1,
            });
            if let Swbf1ContentState::MissingFiles { missing_steps, .. } = &health.swbf1 {
                v.problems.push(format!(
                    "Battlefront (2004): missing files for {}.",
                    missing_steps.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
                ));
            } else if let Swbf1ContentState::Outdated { reason, .. } = &health.swbf1 {
                v.problems.push(format!("Battlefront (2004): {reason}"));
            }

            if setup.two_games {
                let (val2, st2) =
                    swbf2_status_line(&health.swbf2, setup.copies2.first(), &setup.check2,
                        self.pending_sound.contains(&GameFamily::Swbf2));
                v.facts.push(SetupFact {
                    name: game_name(GameFamily::Swbf2).to_uppercase(),
                    value: val2,
                    monospace: false,
                    status: st2,
                });
                match &health.swbf2.record {
                    Swbf2Record::Upgradable if health.swbf2.needs_canonical_normalize => {
                        v.problems.push(
                            "Battlefront II (2005): prepared with an older format. Choose REPAIR CONTENT to update it in place (no game copy needed)."
                                .into(),
                        );
                    }
                    Swbf2Record::Upgradable => {
                        let gen_note = match (health.swbf2.recorded_generation, health.swbf2.tools_generation) {
                            (Some(have), Some(want)) => format!("generation {have}; this version uses {want}"),
                            _ => "prepared by earlier tools".to_string(),
                        };
                        let action_note = if self.runnable_copy(setup, GameFamily::Swbf2).is_some() {
                            "Choose REPAIR CONTENT or PREPARE 2005 AGAIN to update."
                        } else {
                            "No original game folder was found here. Choose CHOOSE GAME FOLDER to update from your copy, or IMPORT CONTENT EXPORT to load a current pack."
                        };
                        v.problems.push(format!(
                            "Battlefront II (2005): playable as is, but {gen_note}. {action_note}"
                        ));
                    }
                    Swbf2Record::Resumable => {
                        v.problems.push(
                            "Battlefront II (2005): preparation did not finish or some listed files are missing or changed. Choose REPAIR CONTENT to rebuild only what is wrong."
                                .into(),
                        );
                    }
                    Swbf2Record::Stale(why) => {
                        let why = why.trim_end_matches('.');
                        v.problems.push(format!(
                            "Battlefront II (2005): {why}. Choose PREPARE 2005 AGAIN to rebuild fresh from your copy."
                        ));
                    }
                    Swbf2Record::Foreign(why) => {
                        let why = why.trim_end_matches('.');
                        v.problems.push(format!(
                            "Battlefront II (2005): {why}. Choose PREPARE 2005 AGAIN to build a fresh copy beside it and replace it once verified."
                        ));
                    }
                    Swbf2Record::Complete if health.swbf2.needs_canonical_normalize => {
                        v.problems.push(
                            "Battlefront II (2005): some files use older property spellings or weapon channels. Choose REPAIR CONTENT to update them in place (no game copy needed)."
                                .into(),
                        );
                    }
                    Swbf2Record::Complete if !health.swbf2.missing_enhanced_sound.is_empty() => {
                        v.problems.push(counted!(
                            "Battlefront II (2005): Enhanced Sound files missing for {n} battles. Choose REPAIR CONTENT to restore them.",
                            "Battlefront II (2005): Enhanced Sound files missing for {n} battle. Choose REPAIR CONTENT to restore them.",
                            health.swbf2.missing_enhanced_sound.len()
                        ));
                    }
                    _ => {}
                }
            }
        } else {
            v.facts.push(SetupFact {
                name: "LIBRARY".into(),
                value: "Inspecting prepared files...".into(),
                monospace: false,
                status: "busy",
            });
        }

        // Copy check problems if an install failed its preflight check.
        for (family, check) in [
            (GameFamily::Swbf1, &setup.check),
            (GameFamily::Swbf2, &setup.check2),
        ] {
            if let Some(c) = check {
                if c["ok"] != true && c["unavailable"] != true {
                    for p in c["problems"].as_array().into_iter().flatten().take(3) {
                        if let Some(msg) = p["message"].as_str() {
                            v.problems.push(format!("{} copy: {msg}", game_name(family)));
                        }
                    }
                }
            }
        }

        // Disk space fact row.
        let library_used = self.existing_bytes[0] + self.existing_bytes[1];
        let space_line = match self.free_bytes {
            Some(free) if library_used > 0.0 => format!(
                "{} free on this drive (current library uses {})",
                size_text(free),
                size_text(library_used)
            ),
            Some(free) => format!("{} free on this drive", size_text(free)),
            None if library_used > 0.0 => format!("Current library uses {}", size_text(library_used)),
            None => "Available space not reported by this system".into(),
        };
        v.facts.push(SetupFact {
            name: "DISK SPACE".into(),
            value: space_line,
            monospace: false,
            status: "",
        });

        if setup.show_details {
            v.facts.push(SetupFact {
                name: "CONTENT FOLDER".into(),
                value: self.content_root.to_string_lossy().into_owned(),
                monospace: true,
                status: "",
            });
            if let Some(copy) = setup.copies.get(setup.selected) {
                v.facts.push(SetupFact {
                    name: "2004 COPY".into(),
                    value: copy.dir.to_string_lossy().into_owned(),
                    monospace: true,
                    status: "",
                });
            }
            if let Some(copy) = setup.copies2.first() {
                v.facts.push(SetupFact {
                    name: "2005 COPY".into(),
                    value: copy.dir.to_string_lossy().into_owned(),
                    monospace: true,
                    status: "",
                });
            }
        }

        if let Some(index) = action_pairs
            .iter()
            .position(|(_, a)| matches!(a, Action::Sound))
        {
            v.sound = Some(SetupSound {
                action: index,
                checked: setup.enhanced_sound,
                description: "Include resampled Enhanced Sound when preparing again. Turning it off saves about 2 to 4 GB of disk space and speeds up preparation; you can add it later here.".into(),
            });
        }

        v.link_action = action_pairs
            .iter()
            .position(|(_, a)| matches!(a, Action::Details));
        v
    }

    fn confirm_view(
        &self,
        setup: &Setup,
        target: ReprepareTarget,
        action_pairs: &[(String, Action)],
    ) -> SetupView {
        let title = match target {
            ReprepareTarget::Rebuild(FamilyChoice::Swbf1) => {
                format!("PREPARE {} AGAIN", game_name(GameFamily::Swbf1).to_uppercase())
            }
            ReprepareTarget::Rebuild(FamilyChoice::Swbf2) => {
                format!("PREPARE {} AGAIN", game_name(GameFamily::Swbf2).to_uppercase())
            }
            ReprepareTarget::Rebuild(FamilyChoice::Both) => "PREPARE BOTH GAMES AGAIN".into(),
            ReprepareTarget::Repair(_) => "REPAIR GAME CONTENT".into(),
            ReprepareTarget::AddSound(_) => "ADD ENHANCED SOUND".into(),
        };

        let needed = self.space_needed(setup, target);
        let seconds = self.estimated_seconds(setup, target);
        let shortfall = self.space_shortfall(setup, target);
        let mut v = SetupView {
            actions: action_pairs.iter().map(|(label, _)| label.clone()).collect(),
            listing: true,
            title,
            error: shortfall.is_some(),
            ..SetupView::default()
        };

        let in_library_only = self.is_in_library_normalize_only(setup, target);
        let method = if target.is_beside_and_swap() {
            "Builds fresh in a temporary folder beside your current library and swaps it in only after every file verifies. Your current library stays untouched and playable if you cancel."
        } else if matches!(target, ReprepareTarget::AddSound(_)) {
            "Adds Enhanced Sound to your existing prepared library without rebuilding maps or armies. Cancelling leaves your Classic Sound playable."
        } else if in_library_only {
            "Updates older Battlefront II (2005) gameplay files directly inside your prepared library without needing your original game folder. Takes a few seconds and keeps shared links safe."
        } else {
            "Verifies your library and rebuilds only the steps that are missing, damaged, or out of date. Intact files are kept."
        };

        if let Some((need, free)) = shortfall {
            let short = (need - free).max(1.0);
            v.title = "NOT ENOUGH DISK SPACE".into();
            v.detail = format!(
                "This needs about {} free on the drive holding your game content, and {} is free now (short by about {}). Nothing was changed.",
                size_text(need),
                size_text(free),
                size_text(short)
            );
            v.help = "Free space on that drive (or turn Enhanced Sound off below to save disk space), then choose CHECK SPACE AGAIN. Your current library is still playable.".into();
        } else {
            v.detail = format!(
                "{} {}",
                super::text_language::caption(method),
                super::text_language::caption("Nothing is changed in your original game folder.")
            );
        }

        let games_list: Vec<&str> = target.families().into_iter().map(game_name).collect();
        v.facts.push(SetupFact {
            name: "GAMES".into(),
            value: games_list.join(" and "),
            monospace: false,
            status: "",
        });
        v.facts.push(SetupFact {
            name: "HOW IT WORKS".into(),
            value: if target.is_beside_and_swap() {
                "Rebuilds beside your current library, then swaps in (safe to cancel)".into()
            } else if matches!(target, ReprepareTarget::AddSound(_)) {
                "Adds Enhanced Sound in place (maps and armies kept)".into()
            } else if in_library_only {
                "Updates older 2005 files in place (no game copy needed)".into()
            } else {
                "Repairs only missing or outdated steps in place".into()
            },
            monospace: false,
            status: "",
        });
        if seconds > 0.0 {
            let cores = super::pace::computer().cores as u32;
            v.facts.push(SetupFact {
                name: "ESTIMATED TIME".into(),
                value: format!(
                    "About {} on this computer ({cores} cores)",
                    clock(seconds)
                ),
                monospace: false,
                status: "",
            });
        }
        let (space_val, space_status) = match (needed > 0.0, self.free_bytes) {
            (true, Some(free)) if free < needed => (
                format!(
                    "Needs about {} free, only {} free now",
                    size_text(needed),
                    size_text(free)
                ),
                "bad",
            ),
            (true, Some(free)) => (
                format!(
                    "Needs about {} free ({} free now)",
                    size_text(needed),
                    size_text(free)
                ),
                "good",
            ),
            (true, None) => (format!("Needs about {} free", size_text(needed)), ""),
            (false, Some(free)) => (format!("{} free now", size_text(free)), ""),
            (false, None) => ("Unknown".into(), ""),
        };
        v.facts.push(SetupFact {
            name: "DISK SPACE".into(),
            value: space_val,
            monospace: false,
            status: space_status,
        });

        if let Some(index) = action_pairs
            .iter()
            .position(|(_, a)| matches!(a, Action::Sound))
        {
            v.sound = Some(SetupSound {
                action: index,
                checked: setup.enhanced_sound,
                description: "Resampled and sharpened sound for modern speakers. Unchecking reduces disk space and preparation time; you can add it later from YOUR GAME CONTENT.".into(),
            });
        }

        v
    }
}

fn check_expected_bytes(family: GameFamily, check: Option<&Value>, enhanced_sound: bool) -> f64 {
    if let Some(c) = check {
        if c["counts"].is_object() {
            return expected_bytes(family, &c["counts"], enhanced_sound);
        }
    }
    // Fallback full-game averages when a check has no counts (for example unavailable check).
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    match (family, enhanced_sound) {
        (GameFamily::Swbf1, true) => 3.9 * GB,
        (GameFamily::Swbf1, false) => 2.5 * GB,
        (GameFamily::Swbf2, true) => 5.5 * GB,
        (GameFamily::Swbf2, false) => 3.4 * GB,
    }
}

fn sound_status(enhanced: bool, pending: bool) -> &'static str {
    super::text_language::caption(if enhanced {
        "Enhanced Sound on"
    } else if pending {
        "Enhanced Sound pending"
    } else {
        "Classic Sound only"
    })
}

fn swbf1_status_line(
    state: &Swbf1ContentState,
    copy: Option<&bfe_desktop::discover::GameInstall>,
    check: &Option<Value>,
    pending: bool,
) -> (String, &'static str) {
    let copy_part = copy_note(copy, check);
    match state {
        Swbf1ContentState::Complete {
            enhanced_sound,
            add_on_failures,
            ..
        } => {
            let sound = sound_status(*enhanced_sound, pending);
            let addon = if *add_on_failures > 0 {
                format!(", {}", counted!("{n} add-on maps left out", "{n} add-on map left out", *add_on_failures))
            } else {
                String::new()
            };
            (format!("Ready ({sound}{addon}) · {copy_part}"), "good")
        }
        Swbf1ContentState::MissingFiles { missing_steps, .. } => (
            format!(
                "Needs repair ({} missing) · {copy_part}",
                missing_steps.len()
            ),
            "bad",
        ),
        Swbf1ContentState::Outdated { .. } => {
            (format!("Out of date or incomplete · {copy_part}"), "bad")
        }
        Swbf1ContentState::Empty => (format!("Not prepared · {copy_part}"), ""),
    }
}

fn swbf2_status_line(
    health: &bfe_desktop::reprepare::Swbf2ContentHealth,
    copy: Option<&bfe_desktop::discover::GameInstall>,
    check: &Option<Value>,
    pending: bool,
) -> (String, &'static str) {
    let copy_part = copy_note(copy, check);
    match &health.record {
        Swbf2Record::Complete if !health.missing_enhanced_sound.is_empty() => (
            counted!(
                "Missing Enhanced Sound ({n} battles) · {copy}", "Missing Enhanced Sound ({n} battle) · {copy}",
                health.missing_enhanced_sound.len(), copy = told(&copy_part)
            ),
            "bad",
        ),
        Swbf2Record::Complete => {
            let sound = sound_status(health.enhanced_sound, pending);
            let count = if health.verified_files > 0 {
                format!("{}, ", counted!("{n} files verified", "{n} file verified", health.verified_files))
            } else {
                String::new()
            };
            (format!("Ready ({count}{sound}) · {copy_part}"), "good")
        }
        Swbf2Record::Upgradable => (
            format!("Playable (update available) · {copy_part}"),
            "unchecked",
        ),
        Swbf2Record::Resumable => (format!("Needs repair · {copy_part}"), "bad"),
        Swbf2Record::Stale(_) => (format!("Out of date · {copy_part}"), "bad"),
        Swbf2Record::Foreign(_) => (format!("Unidentified files · {copy_part}"), "bad"),
        Swbf2Record::Empty => (format!("Not prepared · {copy_part}"), ""),
    }
}

fn copy_note(
    copy: Option<&bfe_desktop::discover::GameInstall>,
    check: &Option<Value>,
) -> String {
    let Some(copy) = copy else {
        return "game copy not found".into();
    };
    let where_str = found_where(copy);
    match check {
        None => format!("copy found {where_str} (checking...)"),
        Some(c) if c["ok"] == true => format!("copy found {where_str}"),
        Some(c) if c["unavailable"] == true => {
            format!("copy found {where_str} (could not check)")
        }
        Some(_) => format!("copy found {where_str} (needs repair in Steam/GOG)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_desktop::discover::GameInstall;
    use bfe_desktop::reprepare::Swbf2ContentHealth;
    use serde_json::json;

    fn copy(family: GameFamily) -> GameInstall {
        GameInstall {
            dir: PathBuf::from(match family {
                GameFamily::Swbf1 => "/opt/example/swbf1",
                GameFamily::Swbf2 => "/opt/example/swbf2",
            }),
            family,
            source: "steam".into(),
            how: "your Steam library".into(),
            chosen: false,
        }
    }

    fn ok_check() -> Value {
        json!({
            "ok": true,
            "counts": { "maps": 17, "sides": 11, "sublevels": 30 },
            "workers": 4
        })
    }

    fn setup_with(health: LibraryHealth, free_gb: f64, has1: bool, has2: bool) -> Setup {
        let mut setup = Setup::missing(false);
        setup.two_games = true;
        setup.back = Some(PathBuf::from("/opt/example/game-data"));
        if has1 {
            setup.copies = vec![copy(GameFamily::Swbf1)];
            setup.check = Some(ok_check());
        }
        if has2 {
            setup.copies2 = vec![copy(GameFamily::Swbf2)];
            setup.check2 = Some(json!({
                "ok": true,
                "counts": { "maps": 24, "sides": 12, "sublevels": 35 },
                "workers": 4
            }));
        }
        let gb = 1024.0 * 1024.0 * 1024.0;
        setup.manage = Some(ContentManager::from_health(
            PathBuf::from("/opt/example/game-data"),
            health,
            [3.6 * gb, 5.2 * gb],
            Some(free_gb * gb),
        ));
        setup
    }

    fn complete_swbf1(enhanced: bool) -> Swbf1ContentState {
        Swbf1ContentState::Complete {
            enhanced_sound: enhanced,
            sound_steps: u32::from(!enhanced),
            add_on_failures: 0,
            game: Some("/opt/example/swbf1/GameData/Data/_LVL_PC".into()),
        }
    }

    fn swbf2_health(record: Swbf2Record, enhanced: bool) -> Swbf2ContentHealth {
        Swbf2ContentHealth {
            record,
            enhanced_sound: enhanced,
            sound_steps: u32::from(!enhanced),
            missing_enhanced_sound: Vec::new(),
            recorded_generation: Some(15),
            tools_generation: Some(15),
            game: Some("/opt/example/swbf2/GameData/data/_lvl_pc".into()),
            verified_files: 19686,
            needs_canonical_normalize: false,
        }
    }

    #[test]
    fn both_complete_offers_check_and_reprepare_for_either_or_both() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: swbf2_health(Swbf2Record::Complete, true),
        };
        let setup = setup_with(health, 20.0, true, true);
        let view = setup.view();
        assert_eq!(view.title, "YOUR GAME CONTENT");
        assert!(view.actions.contains(&"CHECK MY CONTENT".to_string()));
        assert!(view.actions.contains(&"PREPARE 2004 AGAIN".to_string()));
        assert!(view.actions.contains(&"PREPARE 2005 AGAIN".to_string()));
        assert!(view.actions.contains(&"PREPARE BOTH AGAIN".to_string()));
        assert!(view.actions.contains(&"BACK TO MENU".to_string()));
    }

    #[test]
    fn pending_sound_resumes_in_the_menu_or_is_finished_here_in_one_go() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(false),
            swbf2: swbf2_health(Swbf2Record::Complete, false),
        };
        let mut setup = setup_with(health, 20.0, true, true);
        setup.manage.as_mut().unwrap().pending_sound = vec![GameFamily::Swbf1, GameFamily::Swbf2];
        let view = setup.view();
        assert_eq!(view.facts.iter().filter(|row| row.value.contains("Enhanced Sound pending")).count(), 2);
        assert!(view.actions.iter().any(|action| action == "FINISH ENHANCED SOUND"));
        assert!(!view.actions.iter().any(|action| action == "ADD ENHANCED SOUND"));
        setup.manage.as_mut().unwrap().pending_sound.pop();
        assert!(setup.view().actions.iter().any(|action| action == "ADD ENHANCED SOUND"));
    }

    #[test]
    fn enhanced_sound_off_offers_add_enhanced_sound() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(false),
            swbf2: swbf2_health(Swbf2Record::Complete, true),
        };
        let setup = setup_with(health, 20.0, true, true);
        let view = setup.view();
        assert!(view.actions.contains(&"ADD ENHANCED SOUND".to_string()));
    }

    #[test]
    fn missing_files_and_upgradable_offer_repair_content() {
        let health = LibraryHealth {
            swbf1: Swbf1ContentState::MissingFiles {
                missing_steps: vec!["map:zz1".into()],
                enhanced_sound: true,
                game: None,
            },
            swbf2: swbf2_health(Swbf2Record::Upgradable, true),
        };
        let setup = setup_with(health, 20.0, true, true);
        let view = setup.view();
        assert!(view.warning);
        assert!(view.actions.contains(&"REPAIR CONTENT".to_string()));
    }

    #[test]
    fn foreign_swbf2_offers_reprepare_beside_and_swap() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: swbf2_health(Swbf2Record::Foreign("unidentified files".into()), false),
        };
        let setup = setup_with(health, 20.0, true, true);
        let view = setup.view();
        assert!(view.warning);
        assert!(view.actions.contains(&"PREPARE BATTLEFRONT II (2005)".to_string()));
        assert!(view.problems.iter().any(|p| p.contains("unidentified files")));
    }

    #[test]
    fn confirm_refuses_when_free_space_cannot_fit_beside_and_swap() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: swbf2_health(Swbf2Record::Complete, true),
        };
        let mut setup = setup_with(health, 2.0, true, true);
        setup.manage.as_mut().unwrap().confirm = Some(ReprepareTarget::Rebuild(FamilyChoice::Swbf2));
        let view = setup.view();
        assert_eq!(view.title, "NOT ENOUGH DISK SPACE");
        assert!(view.error);
        assert!(!view.actions.contains(&"PREPARE NOW".to_string()));
        assert!(view.actions.contains(&"CHECK SPACE AGAIN".to_string()));
        assert!(view.actions.contains(&"BACK TO CONTENT".to_string()));
        assert!(view.actions.contains(&"BACK TO MENU".to_string()));
        assert!(view.detail.contains("2.0 GB"));
    }

    #[test]
    fn confirm_allows_when_free_space_fits_and_names_method_and_time() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: swbf2_health(Swbf2Record::Complete, true),
        };
        let mut setup = setup_with(health, 9.7, true, true);
        setup.manage.as_mut().unwrap().confirm = Some(ReprepareTarget::Rebuild(FamilyChoice::Swbf2));
        let view = setup.view();
        assert_eq!(view.title, "PREPARE BATTLEFRONT II (2005) AGAIN");
        assert!(!view.error);
        assert!(view.actions.contains(&"PREPARE NOW".to_string()));
        assert!(view.detail.contains("beside your current library"));
        assert!(view.facts.iter().any(|f| f.name == "ESTIMATED TIME"));
        assert!(view.facts.iter().any(|f| f.name == "DISK SPACE" && f.status == "good"));
    }

    #[test]
    fn moved_game_folder_still_offers_choose_folder_and_back_to_menu() {
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: swbf2_health(Swbf2Record::Upgradable, true),
        };
        let setup = setup_with(health, 20.0, false, false);
        let view = setup.view();
        assert!(view.actions.contains(&"CHECK MY CONTENT".to_string()));
        assert!(view.actions.contains(&"CHOOSE GAME FOLDER".to_string()));
        assert!(view.actions.contains(&"IMPORT CONTENT EXPORT".to_string()));
        assert!(view.actions.contains(&"BACK TO MENU".to_string()));
        assert!(view.problems.iter().any(|p| p.contains("No original game folder")));
    }

    #[test]
    fn pack_only_legacy_gen14_offers_in_library_repair_without_game_copy() {
        let mut bf2 = swbf2_health(Swbf2Record::Upgradable, true);
        bf2.needs_canonical_normalize = true;
        let health = LibraryHealth {
            swbf1: complete_swbf1(true),
            swbf2: bf2,
        };
        let setup = setup_with(health, 20.0, false, false);
        let view = setup.view();
        assert!(view.actions.contains(&"REPAIR CONTENT".to_string()));
        assert!(view.problems.iter().any(|p| p.contains("no game copy needed")));
    }
}
