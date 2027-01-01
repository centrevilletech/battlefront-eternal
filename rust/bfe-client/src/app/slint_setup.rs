//! Slint adapter for the first-run setup and content preparation screens.
//!
//! All setup state lives in [`super::first_run::Setup`], [`super::first_run::TransferWork`],
//! and [`super::startup::StartupContentState`]; this module synchronizes that state into
//! [`SetupModel`] and forwards user callbacks back to the host.
use std::{cell::RefCell, rc::Rc};

use super::{
    slint_models::sync_rows,
    first_run::{self, SetupView, NO_ACTION},
    shell::ShellHost,
    slint_ui::{
        GameUi, SetupActionItem, SetupActionRow, SetupCopyItem, SetupFactItem, SetupModel,
        SetupPhaseItem, SlintHost, Theme,
    },
    startup::StartupContentState,
    AppState, StandaloneWindowApp,
};
use super::text_language;
use bfe_render::hud_model2::message::uppercase;
use slint::{Color, ComponentHandle, SharedString, VecModel};
use winit::{
    event::{ElementState, WindowEvent},
    keyboard::{Key, NamedKey},
};

#[derive(Clone, Copy, Debug)]
pub(super) enum SetupUiAction {
    Language(super::language_picker::Action),
    Hovered(usize),
    Activated(usize),
    PointerLeft,
    SoundToggled,
    CopyPicked(usize),
    DetailsToggled,
}

#[derive(Default)]
pub(super) struct SetupHostState {
    actions: Rc<RefCell<Vec<SetupUiAction>>>,
    // One model per list for the life of the window, set into SetupModel once and kept current
    // with `sync_rows`: a replaced model rebuilds its repeater and drops hover and held presses.
    facts: Rc<VecModel<SetupFactItem>>,
    problems: Rc<VecModel<SharedString>>,
    other_copies: Rc<VecModel<SetupCopyItem>>,
    phases: Rc<VecModel<SetupPhaseItem>>,
    left_out_items: Rc<VecModel<SharedString>>,
    release_notes_new: Rc<VecModel<SharedString>>,
    release_notes_fixes: Rc<VecModel<SharedString>>,
    action_rows: Rc<VecModel<SetupActionRow>>,
    // One item model per row the packing has ever needed, kept for the window's
    // life like the lists above; rows past the current count keep theirs unused.
    action_row_items: Vec<Rc<VecModel<SetupActionItem>>>,
    disk_leds: Rc<VecModel<Color>>,
    /// The viewport size and look the backdrop pattern image was built for.
    pattern_key: Option<(usize, usize, usize)>,
    /// When the search for the games began: a quick search shows no panel at all.
    searching_since: Option<std::time::Instant>,
}

/// A search that ends within this time shows the page and logo only, never a panel that
/// would flash for a few frames.
const QUIET_SEARCH: std::time::Duration = std::time::Duration::from_millis(700);

impl SlintHost {
    pub(super) fn register_setup_callbacks(&self) {
        let theme = self.root.global::<Theme>();
        theme.on_format_label(|text, uppercase| {
            let formatted = bfe_ui::format_label(super::text_language::caption(text.as_str()), uppercase, super::text_language::code());
            if uppercase {
                formatted.into()
            } else {
                replace_whole_word_gog(&formatted).into()
            }
        });

        use super::language_picker::Action;
        let picker = self.root.global::<bfe_ui::LanguageModel>();
        let queue = self.setup.actions.clone();
        picker.on_hover(move |i| queue.borrow_mut().push(SetupUiAction::Language(Action::Hover(i as usize))));
        let queue = self.setup.actions.clone();
        picker.on_accept(move |i| queue.borrow_mut().push(SetupUiAction::Language(Action::Accept(i as usize))));
        let queue = self.setup.actions.clone();
        picker.on_cancel(move || queue.borrow_mut().push(SetupUiAction::Language(Action::Cancel)));
        let model = self.root.global::<SetupModel>();
        model.set_facts(self.setup.facts.clone().into());
        model.set_problems(self.setup.problems.clone().into());
        model.set_other_copies(self.setup.other_copies.clone().into());
        model.set_phases(self.setup.phases.clone().into());
        model.set_left_out_items(self.setup.left_out_items.clone().into());
        model.set_release_notes_new(self.setup.release_notes_new.clone().into());
        model.set_release_notes_fixes(self.setup.release_notes_fixes.clone().into());
        model.set_action_rows(self.setup.action_rows.clone().into());
        model.set_disk_led_colors(self.setup.disk_leds.clone().into());
        {
            let q = self.setup.actions.clone();
            model.on_action_hovered(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(SetupUiAction::Hovered(idx as usize));
                }
            });
        }
        {
            let q = self.setup.actions.clone();
            model.on_action_activated(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(SetupUiAction::Activated(idx as usize));
                }
            });
        }
        {
            let q = self.setup.actions.clone();
            model.on_actions_pointer_left(move || {
                q.borrow_mut().push(SetupUiAction::PointerLeft);
            });
        }
        {
            let q = self.setup.actions.clone();
            model.on_sound_toggled(move || {
                q.borrow_mut().push(SetupUiAction::SoundToggled);
            });
        }
        {
            let q = self.setup.actions.clone();
            model.on_copy_picked(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(SetupUiAction::CopyPicked(idx as usize));
                }
            });
        }
        {
            let q = self.setup.actions.clone();
            model.on_details_toggled(move || {
                q.borrow_mut().push(SetupUiAction::DetailsToggled);
            });
        }
    }

    pub(super) fn setup_visible(&self) -> bool {
        self.root.global::<SetupModel>().get_visible()
    }

    pub(super) fn set_setup_visible(&self, visible: bool) {
        self.root.global::<SetupModel>().set_visible(visible);
    }

    pub(super) fn drain_setup_actions(&self) -> Vec<SetupUiAction> {
        self.setup.actions.borrow_mut().drain(..).collect()
    }

    pub(super) fn sync_setup(&mut self, shell: &ShellHost, state: &StartupContentState) {
        if shell.language_picker.is_some() {
            self.set_setup_visible(true);
            return;
        }
        if !matches!(state, StartupContentState::Searching(_)) {
            self.setup.searching_since = None;
        }
        let boot = SetupView { boot: true, busy: true, ..Default::default() };
        let (view, cursor, focus) = match state {
            // The menu loads behind the page and its logo: no other screen comes between. The
            // load holds the frame, so the loading disk (which would stop turning) is left out.
            StartupContentState::Ready(_) => (SetupView { boot: true, ..Default::default() }, NO_ACTION, None),
            StartupContentState::Searching(_)
                if self.setup.searching_since.get_or_insert_with(std::time::Instant::now).elapsed() < QUIET_SEARCH =>
            {
                (boot, NO_ACTION, None)
            }
            StartupContentState::Searching(_) => (
                if bfe_family::GameFamily::Swbf2.is_available() {
                    SetupView {
                        title: "LOOKING FOR YOUR GAMES".into(),
                        detail: "Looking for Star Wars: Battlefront (2004) and Star Wars: Battlefront II (2005) in your Steam and GOG libraries.".into(),
                        busy: true,
                        ..Default::default()
                    }
                } else {
                    SetupView {
                        title: "SEARCHING FOR STAR WARS BATTLEFRONT".into(),
                        detail: "Looking through your Steam and GOG libraries.".into(),
                        busy: true,
                        ..Default::default()
                    }
                },
                0,
                None,
            ),
            StartupContentState::Preparing { latest, queue, .. } => {
                // Keep CANCEL unlit until hovered or focused, matching Transfer; PLAY NOW, once the
                // core is done, is lit: it is the way on.
                let lit = if (first_run::core_ready(latest) || first_run::earlier_game_ready(queue)) && !queue.starting(latest) { 0 } else { NO_ACTION };
                (first_run::preparing_view(latest, queue), lit, None)
            }
            StartupContentState::UpdatingSound { latest, started_at, .. } => {
                (first_run::sound_update_view(latest, started_at.elapsed().as_secs_f64()), NO_ACTION, None)
            }
            // lights no button while a transfer runs: CANCEL carries no `primary` flag.
            StartupContentState::Transfer(work) => (work.view(), NO_ACTION, None),
            StartupContentState::FirstRun(model) => (model.view(), model.cursor, model.focus),
        };
        self.show_setup_view(shell, &view, cursor, focus);
    }

    /// Shows `view` on the start-up page (the loader's own screens, and the update screen of
    /// app/updates.rs), in the menu look the player chose.
    pub(super) fn show_setup_view(&mut self, shell: &ShellHost, view: &SetupView, cursor: usize, focus: Option<usize>) {
        let menu_theme = match shell.app.settings.menu_theme.as_str() {
            "bf1" => "bf1",
            "bf2" => "bf2",
            _ => "eternal",
        };
        let look = match menu_theme {
            "bf1" => 0,
            "bf2" => 1,
            _ => 2,
        };
        self.root.global::<Theme>().set_menu_theme(menu_theme.into());

        let w = shell.layout_size[0].max(1) as f64;
        let h = shell.layout_size[1].max(1) as f64;
        let panel_w = 860f64.min(w - (w * 0.03).clamp(20., 56.) * 2.);
        let pad_side = (w * 0.026).clamp(20., 40.);
        let inner = (panel_w - 2. * pad_side).max(120.);
        let body_size = (h * 0.0185).clamp(14., 17.);

        let balanced_detail = balance_prose(&shell.page.prose, &super::text_language::told(&view.detail), inner, body_size);
        sync_view_to_model(
            &self.root,
            &mut self.setup,
            &shell.page.body,
            &shell.page.bold,
            view,
            &balanced_detail,
            cursor,
            focus,
            w,
            h,
            inner,
            shell.loading_time,
            look,
        );
    }
}

impl StandaloneWindowApp {
    pub(super) fn sync_slint_setup(&mut self) {
        let Some(ui) = &mut self.slint_ui else {
            return;
        };
        if let Some(shell) = &self.shell {
            super::language_picker::sync(&ui.root, shell);
        }
        match (&self.state, &self.shell) {
            (AppState::StartupLoader(loader_state), Some(shell)) => {
                ui.sync_setup(shell, loader_state);
            }
            _ => {
                ui.set_setup_visible(false);
            }
        }
    }

    pub(super) fn drain_slint_setup_actions(&mut self) {
        let actions = self
            .slint_ui
            .as_ref()
            .map(SlintHost::drain_setup_actions)
            .unwrap_or_default();
        for action in actions {
            match action {
                // Discard a queued hover if a key or controller took focus since.
                SetupUiAction::Language(super::language_picker::Action::Hover(_))
                    if !self.cursor_seen || !self.pointer_takes_focus() => {}
                SetupUiAction::Language(action) => self.language_action(action),
                SetupUiAction::Hovered(index) => {
                    if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                        &mut self.state
                    {
                        if !model
                            .actions()
                            .get(index)
                            .is_some_and(|(_, a)| matches!(a, first_run::Action::Sound))
                        {
                            model.cursor = index;
                        }
                    }
                }
                SetupUiAction::PointerLeft => {
                    if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                        &mut self.state
                    {
                        // leaving the buttons lights the state's own
                        // choice again, unless the keyboard's focus is on one.
                        if !model.focus.is_some_and(|f| model.is_group_button(f)) {
                            model.cursor = model.primary_action();
                        }
                    }
                }
                // The start-up update screen's one button: PLAY <THIS VERSION> NOW.
                SetupUiAction::Activated(_) if self.updates.screen_up() => self.updates.play_now(),
                SetupUiAction::Activated(index) => match &mut self.state {
                    AppState::StartupLoader(StartupContentState::Transfer(work)) => {
                        work.cancel();
                    }
                    AppState::StartupLoader(StartupContentState::Preparing { .. }) => {
                        self.preparing_action(index);
                    }
                    AppState::StartupLoader(StartupContentState::FirstRun(_)) => {
                        self.first_run_action(index);
                    }
                    _ => {}
                },
                SetupUiAction::SoundToggled => {
                    if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                        &view_first_run(&mut self.state)
                    {
                        if let Some(idx) = model
                            .actions()
                            .iter()
                            .position(|(_, a)| matches!(a, first_run::Action::Sound))
                        {
                            self.first_run_action(idx);
                        }
                    }
                }
                SetupUiAction::CopyPicked(copy_idx) => {
                    if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                        &view_first_run(&mut self.state)
                    {
                        if let Some(idx) = model.actions().iter().position(
                            |(_, a)| matches!(a, first_run::Action::Pick(i) if *i == copy_idx),
                        ) {
                            self.first_run_action(idx);
                        }
                    }
                }
                SetupUiAction::DetailsToggled => {
                    if let AppState::StartupLoader(StartupContentState::FirstRun(model)) =
                        &view_first_run(&mut self.state)
                    {
                        if let Some(idx) = model
                            .actions()
                            .iter()
                            .position(|(_, a)| matches!(a, first_run::Action::Details))
                        {
                            self.first_run_action(idx);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn handle_setup_window_event(&mut self, event: &WindowEvent) -> bool {
        if let WindowEvent::KeyboardInput { event, .. } = event {
            if event.state == ElementState::Pressed && !event.repeat {
                return self.setup_key(&event.logical_key, self.modifiers.shift_key());
            }
        }
        false
    }

    pub(super) fn setup_key(&mut self, key: &Key, shift: bool) -> bool {
        if self.updates.screen_up() {
            if matches!(key, Key::Named(NamedKey::Enter | NamedKey::Space | NamedKey::Escape)) {
                self.updates.play_now();
            }
            return true;
        }
        match &mut self.state {
            AppState::StartupLoader(StartupContentState::Transfer(work)) => {
                if matches!(
                    key,
                    Key::Named(NamedKey::Escape | NamedKey::Enter | NamedKey::Space)
                ) {
                    work.cancel();
                    return true;
                }
            }
            AppState::StartupLoader(StartupContentState::Preparing { .. }) => {
                if matches!(
                    key,
                    Key::Named(NamedKey::Escape | NamedKey::Enter | NamedKey::Space)
                ) {
                    self.cancel_preparing();
                    return true;
                }
            }
            AppState::StartupLoader(StartupContentState::FirstRun(model)) => {
                match key {
                    Key::Named(NamedKey::Enter | NamedKey::Space) => {
                        let index = model.focus.unwrap_or(model.cursor);
                        self.first_run_action(index);
                        return true;
                    }
                    Key::Named(NamedKey::Tab) => {
                        model.move_focus(shift);
                        return true;
                    }
                    Key::Named(NamedKey::ArrowRight | NamedKey::ArrowDown) => {
                        model.move_focus(false);
                        return true;
                    }
                    Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowUp) => {
                        model.move_focus(true);
                        return true;
                    }
                    Key::Named(NamedKey::Escape) => {
                        // Escape goes back one step: to the menu, on a card that offers it.
                        if let Some(index) = model.escape_action() {
                            self.first_run_action(index);
                            return true;
                        }
                        model.message = None;
                        model.cursor = 0;
                        model.focus = None;
                        return true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        false
    }
}

fn view_first_run(state: &mut AppState) -> &mut AppState {
    state
}

#[allow(clippy::too_many_arguments)]
fn sync_view_to_model(
    root: &GameUi,
    cache: &mut SetupHostState,
    body_font: &bfe_render::interface::Font,
    button_font: &bfe_render::interface::Font,
    view: &SetupView,
    balanced_detail: &str,
    cursor: usize,
    focus: Option<usize>,
    w: f64,
    h: f64,
    inner: f64,
    time: f64,
    look: usize,
) {
    let model = root.global::<SetupModel>();
    model.set_visible(true);
    model.set_panel_visible(!view.boot);
    model.set_listing(view.listing);
    model.set_busy(view.busy);
    model.set_warning(view.warning);
    model.set_error(view.error);
    model.set_planet_text(view.planet.as_str().into());
    model.set_title(super::text_language::told(&view.title).into());
    model.set_detail(balanced_detail.into());
    model.set_code_text(view.code.as_deref().unwrap_or("").into());

    let confirm_visible = !view.facts.is_empty()
        || !view.problems.is_empty()
        || !view.help.is_empty()
        || !view.repair.is_empty()
        || view.sound.is_some()
        || !view.other_copies.is_empty();
    model.set_confirm_visible(confirm_visible);

    let fact_label_w = view
        .facts
        .iter()
        .map(|f| {
            body_font.width(
                &super::text_language::caption(&f.name).encode_utf16().collect::<Vec<_>>(),
                11. / 64.,
                2.42,
            )
        })
        .fold(0.0_f64, f64::max)
        .ceil()
        .max(52.0);
    model.set_fact_label_width(fact_label_w as f32);

    let facts: Vec<SetupFactItem> = view
        .facts
        .iter()
        .map(|f| SetupFactItem {
            name: super::text_language::caption(&f.name).into(),
            value: if f.monospace { f.value.as_str().into() } else { super::text_language::told(&f.value).into() },
            monospace: f.monospace,
            status: f.status.into(),
        })
        .collect();
    sync_rows(&cache.facts, &facts);

    let problems: Vec<SharedString> = view
        .problems
        .iter()
        .map(|p| SharedString::from(super::text_language::told(p)))
        .collect();
    sync_rows(&cache.problems, &problems);
    model.set_help_text(super::text_language::told(&view.help).into());
    model.set_repair_text(super::text_language::caption(view.repair.as_str()).into());

    if let Some(sound) = &view.sound {
        model.set_sound_visible(true);
        model.set_sound_checked(sound.checked);
        model.set_sound_focused(focus == Some(sound.action));
        model.set_sound_description(sound.description.as_str().into());
    } else {
        model.set_sound_visible(false);
        model.set_sound_focused(false);
    }

    let copies: Vec<SetupCopyItem> = view
        .other_copies
        .iter()
        .map(|c| SetupCopyItem {
            index: c.index as i32,
            dir: c.dir.as_str().into(),
            how: super::text_language::told(&c.how).into(),
            focused: focus == Some(c.action),
        })
        .collect();
    sync_rows(&cache.other_copies, &copies);

    if let Some(progress) = &view.progress {
        model.set_progress_visible(true);
        model.set_progress_estimating(progress.estimating);
        let display_fraction = if progress.estimating {
            0.18
        } else {
            progress.fraction.clamp(0.0, 1.0)
        };
        model.set_progress_fraction(display_fraction as f32);
        model.set_progress_step(super::text_language::told(&progress.label).into());
        model.set_progress_numbers(super::text_language::told(&progress.numbers).into());
        model.set_phases_visible(progress.show_phases);
        let labels = [
            "GALAXY",
            "ARMIES",
            "INTERFACE",
            "BATTLEFIELDS",
            "SOUND",
            "TEXTURES",
            "MOVIES",
        ];
        let phases: Vec<SetupPhaseItem> = labels
            .iter()
            .enumerate()
            .filter(|(i, _)| progress.phases[*i] != first_run::PHASE_LATER)
            .map(|(i, label)| SetupPhaseItem {
                label: match progress.phases[i] {
                    3 => say!("{label} OFF", label = super::text_language::caption(label)).into(),
                    _ => super::text_language::caption(label).into(),
                },
                state: progress.phases[i] as i32,
            })
            .collect();
        sync_rows(&cache.phases, &phases);
    } else {
        model.set_progress_visible(false);
        model.set_phases_visible(false);
    }

    let left_out_visible = !view.left_out_items.is_empty();
    model.set_left_out_visible(left_out_visible);
    model.set_left_out_title(super::text_language::told(view.left_out_title.as_str()).into());
    let left_out_items: Vec<SharedString> = view
        .left_out_items
        .iter()
        .map(|s| SharedString::from(super::text_language::told(s)))
        .collect();
    sync_rows(&cache.left_out_items, &left_out_items);
    model.set_left_out_help(super::text_language::caption(view.left_out_help.as_str()).into());
    model.set_release_notes_title(super::text_language::caption(view.release_notes_title.as_str()).into());
    let release_notes_new: Vec<SharedString> = view
        .release_notes_new
        .iter()
        .map(|s| SharedString::from(s.as_str()))
        .collect();
    sync_rows(&cache.release_notes_new, &release_notes_new);
    let release_notes_fixes: Vec<SharedString> = view
        .release_notes_fixes
        .iter()
        .map(|s| SharedString::from(s.as_str()))
        .collect();
    sync_rows(&cache.release_notes_fixes, &release_notes_fixes);

    // The width of each action button as PageButton sizes it: the label in the look's
    // casing, its tracking, 1.4em of padding each side, and the small button's minimum.
    let pattern_key = (w as usize, h as usize, look);
    if cache.pattern_key != Some(pattern_key) {
        let pixels = super::page_surfaces::pattern_masked(
            pattern_key.0,
            pattern_key.1,
            look,
            super::page_surfaces::SETUP_MASK,
        );
        let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(
            pattern_key.0 as u32,
            pattern_key.1 as u32,
        );
        buffer.make_mut_bytes().copy_from_slice(&pixels);
        model.set_pattern(slint::Image::from_rgba8(buffer));
        cache.pattern_key = Some(pattern_key);
    }
    let (fs, tracking) = match look {
        0 => ((h * 0.017).clamp(13., 18.), 0.16),
        1 => ((h * 0.019).clamp(14., 19.), 0.02),
        _ => ((h * 0.017).clamp(13., 18.), 0.2),
    };
    let gap = (w * 0.008).clamp(8., 14.);
    let min_bw = (w * 0.11).clamp(120., 200.);
    let mut items: Vec<SetupActionItem> = Vec::new();
    let mut widths: Vec<f64> = Vec::new();
    for (i, label) in view.actions.iter().enumerate() {
        if view.sound.as_ref().is_some_and(|s| s.action == i)
            || view.link_action == Some(i)
            || view.other_copies.iter().any(|c| c.action == i)
        {
            continue;
        }
        let label = super::text_language::caption(label);
        let shown = if look == 1 {
            replace_whole_word_gog(&bfe_ui::format_label(label, false, text_language::code()))
        } else {
            uppercase(label)
        };
        let chars: Vec<_> = shown.encode_utf16().collect();
        widths.push((button_font.width(&chars, fs / 64., fs * tracking) + fs * 2.8).max(min_bw));
        items.push(SetupActionItem {
            label: label.into(),
            action_index: i as i32,
        });
    }
    let rows: Vec<Vec<SetupActionItem>> = action_row_breaks(&widths, inner, gap)
        .iter()
        .map(|row| row.iter().map(|&i| items[i].clone()).collect())
        .collect();
    while cache.action_row_items.len() < rows.len() {
        cache.action_row_items.push(Rc::new(VecModel::default()));
    }
    let mut model_rows: Vec<SetupActionRow> = Vec::with_capacity(rows.len());
    for (pool, row) in cache.action_row_items.iter().zip(&rows) {
        sync_rows(pool, row);
        model_rows.push(SetupActionRow { items: pool.clone().into() });
    }
    sync_rows(&cache.action_rows, &model_rows);
    model.set_selected_action(if cursor == NO_ACTION {
        -1
    } else {
        cursor as i32
    });
    model.set_focused_action(if focus == Some(cursor) { cursor as i32 } else { -1 });

    if let Some(link_idx) = view.link_action {
        model.set_details_visible(true);
        let label = view.actions.get(link_idx).map(String::as_str).unwrap_or("");
        model.set_details_label(if label.ends_with("FOLDERS") { super::text_language::told(label).into() } else { "".into() });
        model.set_show_details(!view.logs.is_empty());
        model.set_details_focused(focus == Some(link_idx));
        let start = view.logs.len().saturating_sub(80);
        model.set_log_text(view.logs[start..].join("\n").into());
    } else {
        model.set_details_visible(false);
        model.set_details_label("".into());
        model.set_show_details(false);
        model.set_details_focused(false);
        model.set_log_text("".into());
    }

    model.set_disk_time(time as f32);
    let glint = ((time / 2.2) % 1.0) as f32;
    model.set_glint_progress(glint);
    let pulse = (0.725 + 0.275 * (time * std::f64::consts::TAU / 1.4).cos()) as f32;
    model.set_phase_pulse(pulse);

    let stops = match look {
        0 => ["#0b0d0f", "#34373b", "#5c6166", "#8b8f92", "#b9bcbe"],
        1 => ["#101826", "#3d0c08", "#a5180e", "#e0362a", "#ff6450"],
        _ => ["#15100c", "#4a2407", "#b5560b", "#ff9a1f", "#ffd27a"],
    };
    let leds: Vec<Color> = (0..28)
        .map(|i| {
            let level = bfe_shell::loading::light_level(time / 1.667 - i as f64 / 28.);
            let rgb = bfe_shell::loading::mix_color_rgb(&stops, level);
            Color::from_rgb_u8(rgb[0], rgb[1], rgb[2])
        })
        .collect();
    sync_rows(&cache.disk_leds, &leds);
}

/// Groups action buttons (by index into `widths`) into rows no wider than
/// `inner`, in order, with `gap` between neighbours. There is no row limit:
/// the panel scrolls, so a page with many or long buttons (YOUR GAME CONTENT
/// at a tall window, where the panel stops at 860 px while the buttons still
/// grow with the height) wraps again instead of running past the panel's
/// edge. A single button wider than `inner` sits alone in its row; the
/// screen caps its drawn width at the panel's inner width.
fn action_row_breaks(widths: &[f64], inner: f64, gap: f64) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut used = 0.0;
    for (i, &bw) in widths.iter().enumerate() {
        if rows.last().is_some_and(|row: &Vec<usize>| !row.is_empty()) && used + bw > inner {
            rows.push(Vec::new());
            used = 0.0;
        }
        if rows.is_empty() {
            rows.push(Vec::new());
        }
        rows.last_mut().unwrap().push(i);
        used += bw + gap;
    }
    rows
}

/// Balances prose lines like CSS `text-wrap: balance` so `#detail` keeps the
/// minimal line count while narrowing the widest line.
fn balance_prose(
    font: &bfe_render::interface::Font,
    text: &str,
    width: f64,
    size: f64,
) -> String {
    if text.is_empty() || text.contains('\n') {
        return text.to_string();
    }
    let spacing = size * 0.015;
    let wrap = |limit: f64| -> Vec<String> {
        let mut lines = Vec::new();
        let mut current = String::new();
        for (word, spaced) in bfe_text::words(text) {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current}{}{word}", if spaced { " " } else { "" })
            };
            let chars: Vec<u16> = candidate.encode_utf16().collect();
            if !current.is_empty() && font.width(&chars, size / 64., spacing) > limit {
                lines.push(current);
                current = word.to_string();
            } else {
                current = candidate;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
        lines
    };
    let initial = wrap(width);
    if initial.len() <= 1 {
        return text.to_string();
    }
    let count = initial.len();
    let (mut lo, mut hi) = (width / 2., width);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.;
        if wrap(mid).len() > count {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    wrap(hi).join("\n")
}

/// Preserves uppercase `GOG` when title-casing button labels in the `bf2` look,
/// matching `prepare.js` (`label.toLowerCase().replace(/\bgog\b/g, "GOG")`).
fn replace_whole_word_gog(s: &str) -> String {
    s.split(' ')
        .map(|w| if w == "Gog" { "GOG" } else { w })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::{action_row_breaks, replace_whole_word_gog, text_language, uppercase};

    #[test]
    fn preserves_uppercase_gog_in_title_case() {
        let formatted = bfe_ui::format_label("GET IT ON GOG", false, text_language::code());
        assert_eq!(replace_whole_word_gog(&formatted), "Get It On GOG");
    }

    #[test]
    fn action_rows_wrap_without_a_row_limit() {
        // Seven buttons of 350 px in a 780 px panel: two to a row, four rows.
        // The old three-row packing put the last three on one row, past the edge.
        let rows = action_row_breaks(&[350.; 7], 780., 14.);
        assert_eq!(rows, [vec![0, 1], vec![2, 3], vec![4, 5], vec![6]]);
        assert!(action_row_breaks(&[], 780., 14.).is_empty());
        // A button wider than the panel sits alone; its neighbours still wrap.
        let rows = action_row_breaks(&[200., 900., 200.], 780., 14.);
        assert_eq!(rows, [vec![0], vec![1], vec![2]]);
    }

    // YOUR GAME CONTENT's buttons (and the longest first-run page's), measured
    // with the button font as the screen packs them, fit the panel in every
    // look at every layout size: the sizes below are layout sizes, so the
    // small ones are also the large windows at the high interface scales
    // (640x360 is 1280x720 at 200%). A row of one button wider than the panel
    // is allowed: the screen caps that button's drawn width.
    #[test]
    fn packed_setup_buttons_fit_the_panel_at_every_size_and_look() {
        let (_, font) =
            super::super::page_font::atlas(include_bytes!("../../assets/fonts/saira-800-normal.ttf"))
                .unwrap();
        let pages: [(&str, &[&str]); 5] = [
            ("content", &["ADD ENHANCED SOUND", "CHECK MY CONTENT", "PREPARE 2004 AGAIN", "PREPARE 2005 AGAIN", "PREPARE BOTH AGAIN", "CHOOSE GAME FOLDER", "BACK TO MENU"]),
            ("content-fr", &["ADD ENHANCED SOUND", "CHECK MY CONTENT", "PREPARE 2004 AGAIN", "PREPARE 2005 AGAIN", "PREPARE BOTH AGAIN", "CHOISIR LE DOSSIER DU JEU", "RETOUR AU MENU"]),
            ("content-de", &["ADD ENHANCED SOUND", "CHECK MY CONTENT", "PREPARE 2004 AGAIN", "PREPARE 2005 AGAIN", "PREPARE BOTH AGAIN", "SPIELORDNER WÄHLEN", "ZURÜCK ZUM MENÜ"]),
            ("first-run", &["PREPARE", "CHECK AGAIN", "CHOOSE ANOTHER FOLDER", "COPY FROM ANOTHER COMPUTER", "BACK TO MENU"]),
            ("first-run-fr", &["PREPARE", "CHECK AGAIN", "CHOISIR UN AUTRE DOSSIER", "COPIER DEPUIS UN AUTRE ORDINATEUR", "RETOUR AU MENU"]),
        ];
        let sizes: [(f64, f64); 9] = [
            (480., 270.), (640., 360.), (800., 600.), (1024., 576.), (1280., 720.),
            (1366., 768.), (1920., 1080.), (2560., 1440.), (3840., 2160.),
        ];
        let mut content_rows_at_1080 = 0;
        for (w, h) in sizes {
            // show_setup_view's panel measures.
            let panel_w = 860f64.min(w - (w * 0.03).clamp(20., 56.) * 2.);
            let inner = (panel_w - 2. * (w * 0.026).clamp(20., 40.)).max(120.);
            let gap = (w * 0.008).clamp(8., 14.);
            let min_bw = (w * 0.11).clamp(120., 200.);
            for look in 0..3usize {
                let (fs, tracking) = match look {
                    0 => ((h * 0.017).clamp(13., 18.), 0.16),
                    1 => ((h * 0.019).clamp(14., 19.), 0.02),
                    _ => ((h * 0.017).clamp(13., 18.), 0.2),
                };
                for (page, labels) in pages {
                    let widths: Vec<f64> = labels
                        .iter()
                        .map(|label| {
                            let shown = if look == 1 {
                                replace_whole_word_gog(&bfe_ui::format_label(label, false, text_language::code()))
                            } else {
                                uppercase(label)
                            };
                            let chars: Vec<_> = shown.encode_utf16().collect();
                            (font.width(&chars, fs / 64., fs * tracking) + fs * 2.8).max(min_bw)
                        })
                        .collect();
                    let rows = action_row_breaks(&widths, inner, gap);
                    let flat: Vec<usize> = rows.iter().flatten().copied().collect();
                    assert_eq!(flat, (0..labels.len()).collect::<Vec<_>>(), "{page} look {look} at {w}x{h}");
                    for row in &rows {
                        if row.len() > 1 {
                            let total: f64 = row.iter().map(|&i| widths[i]).sum::<f64>()
                                + gap * (row.len() - 1) as f64;
                            assert!(
                                total <= inner + 0.01,
                                "{page} look {look} at {w}x{h}: row {row:?} is {total:.1} px in a {inner:.1} px panel"
                            );
                        }
                    }
                    if page == "content" && look == 2 && (w, h) == (1920., 1080.) {
                        content_rows_at_1080 = rows.len();
                    }
                }
            }
        }
        // The reported page at the reported kind of window needs the fourth row
        // the old packing did not have.
        assert!(content_rows_at_1080 > 3, "rows at 1920x1080: {content_rows_at_1080}");
    }
}
