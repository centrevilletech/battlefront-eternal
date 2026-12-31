//! Projects the shell's screen moves (`bfe_shell::transition`) into the `Motion`
//! global every frame a move plays, and keeps the screen being left drawn with
//! what it showed when the move began (`overlay.slint`). The screens themselves
//! take no part: the shared components read `Motion` (`motion.slint`).

use super::{
    shell::ShellHost,
    slint_ui::{BattleModel, GameUi, Motion, MpModel, OptionsModel},
};
use bfe_shell::{
    screens::ScreenId,
    transition::{self, MotionScreen, ScreenMotion, ITEMS_IN, ITEMS_OUT, ROWS_IN},
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{rc::Rc, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PopupKind {
    /// The shell's notice or question (GameUi's ShellPopupModal).
    Shell,
    /// The options screen's question or key capture.
    Options,
    /// A dialog (profile name, hosting, direct connection, offers): no motion of its own.
    Dialog,
}

/// Frames longer than this (two frames at 60 Hz) are listed by the move trace.
const SLOW_MS: f32 = 2000. / 60.;

/// With `BFE_MENU_MOTION_TRACE` set, one stderr line per move: its frames, their median and
/// longest length, and each frame over two 60 Hz frames with how far into the move it ended.
struct MoveTrace {
    from: &'static str,
    to: &'static str,
    last: Instant,
    started: Instant,
    frames: [f32; 300],
    count: usize,
    /// Each slow frame: its length, when it ended, and its shell step and presentation (ms).
    slow: [(f32, f32, [f32; 2]); 12],
    slow_count: usize,
    /// The frames at rest before the move, summed up when it began.
    rest_note: String,
}

impl MoveTrace {
    fn new(from: &'static str, to: &'static str, now: Instant) -> Self {
        Self { from, to, last: now, started: now, frames: [0.; 300], count: 0, slow: [(0., 0., [0.; 2]); 12], slow_count: 0, rest_note: String::new() }
    }
    fn frame(&mut self, now: Instant, parts: [f32; 2]) {
        let ms = now.duration_since(self.last).as_secs_f32() * 1000.;
        self.last = now;
        if let Some(slot) = self.frames.get_mut(self.count) {
            *slot = ms;
            self.count += 1;
        }
        if ms > SLOW_MS {
            if let Some(slot) = self.slow.get_mut(self.slow_count) {
                *slot = (ms, now.duration_since(self.started).as_secs_f32(), parts);
            }
            self.slow_count += 1;
        }
    }
    /// The count, median and longest of the frames so far.
    fn summary(&self) -> (usize, f32, f32) {
        let mut frames = self.frames;
        let frames = &mut frames[..self.count];
        frames.sort_by(f32::total_cmp);
        (self.count, frames.get(frames.len() / 2).copied().unwrap_or(0.), frames.last().copied().unwrap_or(0.))
    }
    fn finish(self) {
        let rest = &self.rest_note;
        let (_, median, longest) = self.summary();
        let mut line = format!(
            "[menu move] {} -> {}: {} frames, median {median:.1} ms, longest {longest:.1} ms, {} over {SLOW_MS:.1} ms{rest}",
            self.from, self.to, self.count, self.slow_count
        );
        for (ms, at, [step, present]) in self.slow.iter().take(self.slow_count) {
            line.push_str(&format!(" [{ms:.1} ms ending {at:.3} s in: step {step:.1}, last present {present:.1}]"));
        }
        eprintln!("{line}");
    }
}

// A screen is published before its dialog is observed. A cold frame can
// run past the entire dialog animation between those two publications.
// Compare the actual dialog curves independently of the screen's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PopupFrame {
    number: transition::MoveNumber,
    closing: bool,
    entrance: f32,
    fade: f32,
    exit: f32,
}

impl PopupFrame {
    fn changed(last: &mut Option<Self>, motion: &ScreenMotion) -> Option<Self> {
        let c = motion.curves();
        let frame = Self {
            number: motion.popups(),
            closing: motion.popup_closing(),
            entrance: c.popup_in,
            fade: c.popup_fade,
            exit: c.popup_out,
        };
        (last.replace(frame) != Some(frame)).then_some(frame)
    }
}

pub(super) struct MotionModels {
    items_in: Rc<VecModel<f32>>,
    rows_in: Rc<VecModel<f32>>,
    items_out: Rc<VecModel<f32>>,
    /// The leaving drawing and panel last published, to touch the strings only when they change.
    leaving: Option<&'static str>,
    leaving_panel: Option<&'static str>,
    /// Published at rest: nothing to send until the next move.
    resting: bool,
    /// Elements remember the move and entering boundary when they are made.
    published: (transition::MoveNumber, transition::MoveNumber),
    popup: Option<PopupFrame>,
    /// The time of this frame's observation.
    now: f64,
    /// How deep the options screens' own stack was (its pages are moves of their own).
    options_depth: Option<usize>,
    /// Instant Action's settings page shown at the last sync (0 = its picker), when it was shown.
    ia_depth: Option<usize>,
    /// The host page's settings page shown at the last sync (0 = its session page), when it was shown.
    host_depth: Option<usize>,
    tracing: bool,
    instant: bool,
    /// Which kind of popup was open last, for the one that is going.
    popup_kind: PopupKind,
    /// Which shell dialog was open last (`"profile"`, `"direct"`, `"password"`, `"notice"`, `"discord"`, `"steam"`).
    last_dialog: &'static str,
    /// The menus over a battle (the pause menu and its pages) move on a timeline of their own,
    /// published while a battle is shown.
    battle: ScreenMotion,
    battle_epoch: Instant,
    battle_depth: i32,
    battle_modal_blur: f32,
    in_battle: bool,
    trace: Option<MoveTrace>,
    /// Frames at rest before the move being traced: their count and the sums the median needs.
    rest: MoveTrace,
}

/// The option pages are screens of the options controller's own stack: the page under any
/// popup there is the one shown, deeper is forward.
fn options_page(shell: &ShellHost) -> Option<(&'static str, usize)> {
    let screens = &shell.options_ctrl.stack.screens;
    let base = screens.iter().rposition(|s| !super::slint_options::shows_as_modal(s))?;
    let key = match screens[base].id.as_str() {
        "options" => "options",
        "options-game" | "options-online" | bfe_interface::option_pages::PAD_SETTINGS_PAGE => "options:game",
        "options-video" => "options:video",
        "options-audio" | "options-audio-panel" => "options:audio",
        "options-controls" | bfe_interface::option_pages::PAD_BUTTONS_PAGE => "options:controls",
        "options-integrations" | super::page_updates::PAGE => "options:integrations",
        _ => "options:page",
    };
    Some((key, base))
}

/// The move key of Instant Action's shown page and its place: the picker, then each settings page.
fn ia_page(app: &bfe_shell::screens::ShellApp) -> (&'static str, usize) {
    use bfe_shell::screens::match_pages::Page;
    let Some(page) = app.ia_setup.page else { return ("ia", 0) };
    let depth = bfe_shell::screens::ShellApp::ia_pages().iter().position(|p| *p == page).map_or(1, |at| at + 1);
    let key = match page {
        Page::Global => "ia:global",
        Page::Host => "ia:host",
        Page::Hero => "ia:hero",
        Page::Conquest => "ia:conquest",
        Page::Ctf => "ia:ctf",
        Page::Assault => "ia:assault",
        Page::Hunt => "ia:hunt",
    };
    (key, depth)
}

/// The move key of the host page's shown page and its place: SESSION (the picker), then each
/// settings page in the column's order, as Instant Action's.
fn host_page(app: &bfe_shell::screens::ShellApp) -> (&'static str, usize) {
    use bfe_shell::screens::match_pages::Page;
    let Some(page) = app.host_form.page else { return ("host", 0) };
    let depth = bfe_shell::screens::ShellApp::host_pages().iter().position(|p| *p == page).map_or(1, |at| at + 1);
    let key = match page {
        Page::Global => "host:global",
        Page::Host => "host:host",
        Page::Hero => "host:hero",
        Page::Conquest => "host:conquest",
        Page::Ctf => "host:ctf",
        Page::Assault => "host:assault",
        Page::Hunt => "host:hunt",
    };
    (key, depth)
}

fn steps(n: usize) -> Rc<VecModel<f32>> {
    Rc::new(VecModel::from(vec![1.0_f32; n]))
}

fn set_steps(model: &VecModel<f32>, values: &[f32]) {
    for (row, value) in values.iter().enumerate() {
        if model.row_data(row) != Some(*value) {
            model.set_row_data(row, *value);
        }
    }
}

impl MotionModels {
    /// `BFE_MENU_MOTION=off` (diagnostic, read once): screens change at once, as before moves had motion.
    pub(super) fn install(root: &GameUi) -> Self {
        let models = Self {
            items_in: steps(ITEMS_IN),
            rows_in: steps(ROWS_IN),
            items_out: steps(ITEMS_OUT),
            leaving: None,
            leaving_panel: None,
            resting: false,
            published: (-1, -1),
            popup: None,
            now: 0.,
            options_depth: None,
            ia_depth: None,
            host_depth: None,
            tracing: std::env::var_os("BFE_MENU_MOTION_TRACE").is_some(),
            instant: std::env::var_os("BFE_MENU_MOTION").is_some_and(|v| v == "off"),
            popup_kind: PopupKind::Dialog,
            last_dialog: "",
            battle: ScreenMotion::new(),
            battle_epoch: Instant::now(),
            battle_depth: -1,
            battle_modal_blur: 0.,
            in_battle: false,
            trace: None,
            rest: MoveTrace::new("rest", "rest", Instant::now()),
        };
        let motion = root.global::<Motion>();
        motion.set_items_in(ModelRc::from(models.items_in.clone()));
        motion.set_rows_in(ModelRc::from(models.rows_in.clone()));
        motion.set_items_out(ModelRc::from(models.items_out.clone()));
        models
    }

    /// The menus are not shown: the next screen shown comes up as it is.
    pub(super) fn hide(&mut self, root: &GameUi, shell: &mut ShellHost) {
        shell.motion.reset();
        shell.motion_shown = None;
        shell.modal_blur = 0.;
        if !root.get_dialog_closing().is_empty() {
            root.set_dialog_closing("".into());
        }
        if !self.in_battle {
            let motion = shell.motion.clone();
            self.publish(root, &motion, 0.);
        }
    }

    pub(super) fn start_battle(&mut self) {
        self.battle.reset();
        self.battle_depth = -1;
        self.battle_modal_blur = 0.;
    }

    /// The menus over a battle this frame: the pause menu closed (the battle alone, nothing that
    /// moves), its main page, its option list, its player list or an option page over it.
    pub(super) fn sync_battle(&mut self, root: &GameUi) {
        let battle = root.global::<BattleModel>();
        let options = root.global::<OptionsModel>();
        let (key, depth) = if !battle.get_pause_open() {
            ("play", -1)
        } else if options.get_battle_open() {
            let page = match options.get_subscreen().as_str() {
                "options-game" => "pause:game",
                "options-video" => "pause:video",
                "options-audio" => "pause:audio",
                "options-controls" => "pause:controls",
                _ => "pause:page",
            };
            (page, 2)
        } else {
            match battle.get_pause_subscreen().as_str() {
                "options" => ("pause:options", 1),
                "console" => ("pause:console", 1),
                "playerlist" => ("pause:playerlist", 1),
                "bugreport" => ("pause:bugreport", 1),
                // The page under a question stays.
                "manage" | "confirm" => match root.global::<super::slint_ui::ManageModel>().get_page().as_str() {
                    "overview" => ("pause:manage", 1),
                    "maps" => ("pause:manage-maps", 2),
                    "players" => ("pause:manage-players", 2),
                    _ => ("pause:main", 0),
                },
                _ => ("pause:main", 0),
            }
        };
        // Closing the pause menu is a move back to the battle, which draws nothing that moves: the
        // menus leave and fade out, and nothing of the battle's own screens enters.
        let forward = depth >= self.battle_depth;
        self.battle_depth = depth;
        let now = self.battle_epoch.elapsed().as_secs_f64();
        let screen = MotionScreen { key, instance: if key == "play" { "" } else { "pause" }, home: false };
        self.battle.set_instant(self.instant);
        self.battle.observe(now, screen, forward);
        // The quit question or option modal over the pause menu pops up and fades its blur smoothly.
        let modal_open = battle.get_pause_open()
            && (battle.get_pause_subscreen() == "confirm"
                || (options.get_battle_open() && options.get_modal_open()));
        self.battle.observe_popup(now, modal_open);
        let bc = self.battle.curves();
        self.battle_modal_blur = if modal_open {
            bc.popup_fade
        } else if self.battle.popup_closing() {
            1. - bc.popup_out
        } else {
            0.
        };
        self.in_battle = true;
        let motion = self.battle.clone();
        self.publish(root, &motion, now);
    }

    pub(super) fn battle_modal_blur(&self) -> f32 {
        self.battle_modal_blur
    }

    /// Observe the screen up this frame and publish screen-move numbers & curves BEFORE screens instantiate.
    pub(super) fn sync(&mut self, root: &GameUi, shell: &mut ShellHost, rendered_frame: bool) {
        self.in_battle = false;
        shell.motion.set_instant(self.instant);
        let now = shell.motion_epoch.elapsed().as_secs_f64();
        let (id, mut screen) = transition::shown(&shell.app);
        let mut forward = shell.motion_shown.is_none_or(|left| transition::forward(&shell.app, left));
        let page = matches!(id, ScreenId::Options | ScreenId::OptionsPage(_)).then(|| options_page(shell)).flatten();
        if let Some((key, depth)) = page {
            screen.key = key;
            if matches!(shell.motion_shown, Some(ScreenId::Options | ScreenId::OptionsPage(_))) {
                forward = self.options_depth.is_none_or(|before| depth > before);
            }
        }
        self.options_depth = page.map(|(_, depth)| depth);
        // Instant Action's settings pages move as screens of their own, as the option pages do:
        // its picker is the first, the pages follow in the column's order.
        let ia = (id == ScreenId::InstantAction).then(|| ia_page(&shell.app));
        if let Some((key, depth)) = ia {
            screen.key = key;
            if shell.motion_shown == Some(ScreenId::InstantAction) {
                forward = self.ia_depth.is_none_or(|before| depth > before);
            }
        }
        self.ia_depth = ia.map(|(_, depth)| depth);
        // The host page's settings pages likewise.
        let host = (id == ScreenId::HostDialog).then(|| host_page(&shell.app));
        if let Some((key, depth)) = host {
            screen.key = key;
            if shell.motion_shown == Some(ScreenId::HostDialog) {
                forward = self.host_depth.is_none_or(|before| depth > before);
            }
        }
        self.host_depth = host.map(|(_, depth)| depth);
        let wall = Instant::now();
        if self.tracing && rendered_frame {
            match &mut self.trace {
                Some(trace) => trace.frame(wall, shell.frame_parts),
                None => self.rest.frame(wall, shell.frame_parts),
            }
        }
        let step = shell.motion.observe(now, screen, forward);
        if self.tracing && (step.is_some() || (rendered_frame && !shell.motion.playing(now))) {
            if let Some(trace) = self.trace.take() {
                trace.finish();
                self.rest = MoveTrace::new("rest", "rest", wall);
            }
            if let Some(step) = step {
                let (count, median, longest) = self.rest.summary();
                self.rest = MoveTrace::new("rest", "rest", wall);
                let mut trace = MoveTrace::new(step.from, step.to, wall);
                trace.rest_note =
                    format!(" (at rest before it: {count} frames, median {median:.1} ms, longest {longest:.1} ms)");
                self.trace = Some(trace);
            }
        }
        if let Some(step) = step {
            shell.motion_whoosh |= step.forward;
        }
        shell.motion_shown = Some(id);
        self.now = now;
        // Publish move numbers and screen curves BEFORE active-screen changes so newly created
        // components capture the new Motion.move in their MotionClock.init.
        let motion = shell.motion.clone();
        self.publish(root, &motion, now);
    }

    /// After the screens' own state is projected: a popup or dialog that opened this frame comes up
    /// with its motion from its first frame. Then popup curves are published.
    pub(super) fn sync_popup(&mut self, root: &GameUi, shell: &mut ShellHost) {
        let shell_popup = root.get_popup_open();
        let options_popup = root.get_active_screen() == "options" && root.global::<OptionsModel>().get_modal_open();
        let mp = root.global::<MpModel>();
        let active_dialog = if root.get_profile_editing() {
            "profile"
        } else if mp.get_direct_active() {
            "direct"
        } else if mp.get_password_active() {
            "password"
        } else if mp.get_notice_active() {
            "notice"
        } else if root.get_discord_offer_open() {
            "discord"
        } else if root.get_steam_offer_open() {
            "steam"
        } else {
            ""
        };
        let open = shell_popup || options_popup || !active_dialog.is_empty();
        shell.motion.observe_popup(self.now, open);
        if open {
            self.popup_kind = if shell_popup {
                PopupKind::Shell
            } else if options_popup {
                PopupKind::Options
            } else {
                self.last_dialog = active_dialog;
                PopupKind::Dialog
            };
        }
        let closing = shell.motion.popup_closing();
        let shell_closing = closing && self.popup_kind == PopupKind::Shell;
        let options_closing = closing && self.popup_kind == PopupKind::Options;
        let dialog_closing = if closing && self.popup_kind == PopupKind::Dialog {
            self.last_dialog
        } else {
            ""
        };
        if root.get_popup_closing() != shell_closing {
            root.set_popup_closing(shell_closing);
        }
        if root.get_options_popup_closing() != options_closing {
            root.set_options_popup_closing(options_closing);
        }
        if root.get_dialog_closing().as_str() != dialog_closing {
            root.set_dialog_closing(dialog_closing.into());
        }
        // The blur behind every popup and dialog fades smoothly in (0.20 s) and out (0.22 s).
        let c = shell.motion.curves();
        shell.modal_blur = if open {
            c.popup_fade
        } else if closing {
            1. - c.popup_out
        } else {
            0.
        };
        self.publish_popup(root, &shell.motion);
    }

    fn publish_popup(&mut self, root: &GameUi, motion: &ScreenMotion) {
        let Some(frame) = PopupFrame::changed(&mut self.popup, motion) else {
            return;
        };
        let g = root.global::<Motion>();
        g.set_popup_closing(frame.closing);
        g.set_popup_out(frame.exit);
        g.set_popups(frame.number);
        g.set_popup_in(frame.entrance);
        g.set_popup_fade(frame.fade);
    }

    fn publish(&mut self, root: &GameUi, motion: &ScreenMotion, now: f64) {
        self.publish_popup(root, motion);
        let leaving = motion.leaving_instance();
        if leaving != self.leaving {
            self.leaving = leaving;
            root.set_leaving_screen(leaving.unwrap_or("").into());
            root.global::<Motion>().set_leaving_drawing(leaving.unwrap_or("").into());
        }
        let panel = motion.leaving_panel();
        if panel != self.leaving_panel {
            self.leaving_panel = panel;
            root.global::<Motion>().set_leaving_panel(panel.unwrap_or("").into());
        }
        let playing = motion.playing(now);
        let numbers = (motion.moves(), motion.entering_from());
        if self.resting && !playing && numbers == self.published {
            return;
        }
        // One last frame at rest, then nothing until the next move.
        self.published = numbers;
        self.resting = !playing;
        let g = root.global::<Motion>();
        let (from, until) = motion.leaving_moves();
        g.set_move(motion.moves());
        g.set_entering_from(motion.entering_from());
        g.set_leaving_from(from);
        g.set_leaving_until(until);
        g.set_back(motion.back());
        g.set_leave_back(motion.leave_back());
        g.set_from_home(motion.from_home());
        g.set_to_home(motion.to_home());
        let c = motion.curves();
        g.set_head_in(c.head_in);
        g.set_title_in(c.title_in);
        g.set_body_in(c.body_in);
        g.set_foot_in(c.foot_in);
        g.set_flight_in(c.flight_in);
        g.set_head_out(c.head_out);
        g.set_body_out(c.body_out);
        g.set_foot_out(c.foot_out);
        g.set_flight_out(c.flight_out);
        g.set_chosen_scale(c.chosen_scale);
        g.set_chosen_glow(c.chosen_glow);
        g.set_chosen_opacity(c.chosen_opacity);
        g.set_page_in(c.page_in);
        g.set_page_out(c.page_out);
        set_steps(&self.items_in, &c.items_in);
        set_steps(&self.rows_in, &c.rows_in);
        set_steps(&self.items_out, &c.items_out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_battle_does_not_inherit_a_quit_question() {
        let mut motion = ScreenMotion::new();
        let play = || MotionScreen { key: "play", instance: "", home: false };
        let pause = || MotionScreen { key: "pause:main", instance: "pause", home: false };
        motion.observe(1., play(), true);
        motion.observe(2., pause(), true);
        motion.observe_popup(3., true);
        motion.observe_popup(4., true);
        motion.reset();
        motion.observe(5., play(), true);
        motion.observe_popup(5., false);
        assert!(!motion.popup_closing(), "the previous battle has already closed");
    }

    #[test]
    fn slow_first_draw_still_publishes_the_open_dialog_over_its_blur() {
        let mut motion = ScreenMotion::new();
        let mut last = None;
        motion.observe_popup(1., true);
        let first = PopupFrame::changed(&mut last, &motion).unwrap();
        assert_eq!((first.entrance, first.fade), (0., 0.));

        // The screen is already at rest when the next frame begins.
        motion.advance(2.);
        assert!(!motion.playing(2.));
        assert_eq!(PopupFrame::changed(&mut last, &motion), None);
        motion.observe_popup(2., true);
        let visible = PopupFrame::changed(&mut last, &motion).unwrap();
        assert_eq!(first.number, visible.number);
        assert_eq!((visible.entrance, visible.fade), (1., 1.));
        assert_eq!(PopupFrame::changed(&mut last, &motion), None);

        motion.observe_popup(3., false);
        assert!(PopupFrame::changed(&mut last, &motion).unwrap().closing);
        motion.observe_popup(3.1, true);
        let reopened = PopupFrame::changed(&mut last, &motion).unwrap();
        assert!(!reopened.closing);
        assert_ne!(reopened.number, first.number);
    }
}
