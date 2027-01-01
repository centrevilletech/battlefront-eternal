//! Slint uses the active renderer's device. Only the game host presents.
//! Keep the version-pinned cursor and composition hooks in this adapter so
//! screen components never duplicate window-system or input-method plumbing.
use glow::HasContext;
use super::text_language::caption;
use crate::graphics::Context;
use i_slint_core::{
    cursor::MouseCursorInner,
    input::{InternalKeyEvent, KeyEventType},
    items::BuiltInMouseCursor,
    window::{InputMethodRequest, WindowAdapterInternal},
};
pub(super) use slint::ComponentHandle;
use slint::platform::{
    femtovg_renderer::{FemtoVGRenderer, FemtoVGWGPURenderer, OpenGLInterface},
    WindowAdapter, WindowEvent as UiEvent,
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::{c_void, CStr},
    num::NonZeroU32,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use winit::{
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{Key as WinitKey, NamedKey},
    window::{CursorIcon, Window},
};
pub use bfe_ui::*;

type Failure = Box<dyn std::error::Error + Send + Sync>;
type Pending = Arc<Mutex<VecDeque<Box<dyn FnOnce() + Send>>>>;
struct Gl {
    context: Rc<Context>,
}
// get_proc_address forwards to the same display as the game.
unsafe impl OpenGLInterface for Gl {
    fn ensure_current(&self) -> Result<(), Failure> {
        if self.context.is_current() {
            Ok(())
        } else {
            Err("UI context is not current".into())
        }
    }
    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        self.context.get_proc_address(name)
    }
    // Slint must never swap or resize independently of the game frame clock.
    fn swap_buffers(&self) -> Result<(), Failure> {
        Ok(())
    }
    fn resize(&self, _: NonZeroU32, _: NonZeroU32) -> Result<(), Failure> {
        Ok(())
    }
}
enum Painter {
    Gl(Box<FemtoVGRenderer>),
    Native(Box<FemtoVGWGPURenderer>),
}

struct Adapter {
    ui_window: slint::Window,
    renderer: Painter,
    window: Arc<Window>,
    cursor: Cell<CursorIcon>,
    cursor_requests: Cell<u64>,
    ime_requests: Cell<u64>,
    ime: Cell<ImeGate>,
    // The window's size as its last resize gave it (asking the window is a round trip to
    // the X server every time on X11), shared with the underlay copy.
    size: Rc<Cell<winit::dpi::PhysicalSize<u32>>>,
    /// Active UI scale factor (display scale or interfaceScale setting).
    effective_scale: Cell<f64>,
    /// Suppresses forwarding Slint's internal dirty mark back to `winit::Window::request_redraw`
    /// during our own `render_pass`, so the host loop's `FramePacer` / `WaitUntil` controls pacing.
    suppress_redraw: Cell<bool>,
}
impl WindowAdapter for Adapter {
    fn window(&self) -> &slint::Window {
        &self.ui_window
    }
    fn renderer(&self) -> &dyn slint::platform::Renderer {
        match &self.renderer {
            Painter::Gl(renderer) => renderer.as_ref(),
            Painter::Native(renderer) => renderer.as_ref(),
        }
    }
    fn size(&self) -> slint::PhysicalSize {
        let s = self.size.get();
        slint::PhysicalSize::new(s.width, s.height)
    }
    fn request_redraw(&self) {
        if !self.suppress_redraw.get() {
            self.window.request_redraw();
        }
    }
    fn set_visible(&self, _: bool) -> Result<(), slint::PlatformError> {
        Ok(())
    }
    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}
/// Whether the window may hand keys to an input method, and when that changes.
/// An input method left on can keep keys to itself (a hold-for-accents popup
/// eats the raw key), so it serves only where text can actually be typed: in
/// the shell, whatever a focused field last asked; in a battle, only while the
/// chat line is open or the report's text field has focus, never a leftover ask
/// from the menus; and never during live play (the battle wanting the pointer,
/// whether or not the grab was granted).
#[derive(Clone, Copy, PartialEq)]
struct ImeGate {
    wanted: bool,
    rest: bool,
    in_battle: bool,
    battle_text: bool,
}

impl ImeGate {
    const SHELL: Self = Self { wanted: true, rest: false, in_battle: false, battle_text: false };

    fn allowed(&self) -> bool {
        !self.rest && if self.in_battle { self.battle_text } else { self.wanted }
    }

    fn screens_want(&mut self, wanted: bool) {
        self.wanted = wanted;
    }

    fn sync(&mut self, rest: bool, in_battle: bool, battle_text: bool) {
        self.rest = rest;
        self.in_battle = in_battle;
        self.battle_text = battle_text;
    }
}

impl Adapter {
    fn apply_ime(&self) {
        self.window.set_ime_allowed(self.ime.get().allowed());
    }

    fn screens_want_ime(&self, wanted: bool) {
        let mut gate = self.ime.get();
        gate.screens_want(wanted);
        self.ime.set(gate);
        self.apply_ime();
    }
}

impl WindowAdapterInternal for Adapter {
    fn set_mouse_cursor(&self, cursor: MouseCursorInner) {
        self.cursor_requests.set(self.cursor_requests.get() + 1);
        let icon = match cursor {
            MouseCursorInner::BuiltIn(c) => match c {
                BuiltInMouseCursor::Pointer => CursorIcon::Pointer,
                BuiltInMouseCursor::Text => CursorIcon::Text,
                BuiltInMouseCursor::Grab => CursorIcon::Grab,
                BuiltInMouseCursor::Grabbing => CursorIcon::Grabbing,
                BuiltInMouseCursor::Crosshair => CursorIcon::Crosshair,
                BuiltInMouseCursor::NotAllowed => CursorIcon::NotAllowed,
                _ => CursorIcon::Default,
            },
            _ => CursorIcon::Default,
        };
        // The host arbitrates this UI request with the battle's turntable/map
        // cursor. Writing the OS cursor here would bypass its cached owner.
        if self.cursor.get() != icon && std::env::var_os("BFE_MENU_INPUT_TRACE").is_some() {
            eprintln!("[menu cursor] {icon:?}");
        }
        self.cursor.set(icon);
    }
    // winit converts logical caret geometry for the active compositor scale.
    // Preedit and committed text return through the ordinary window event path.
    fn input_method_request(&self, request: InputMethodRequest) {
        self.ime_requests.set(self.ime_requests.get() + 1);
        match request {
            InputMethodRequest::Disable => {
                self.screens_want_ime(false);
            }
            InputMethodRequest::Enable(p) | InputMethodRequest::Update(p) => {
                self.screens_want_ime(true);
                let s = self.effective_scale.get();
                self.window.set_ime_cursor_area(
                    winit::dpi::PhysicalPosition::new(
                        p.cursor_rect_origin.x as f64 * s,
                        p.cursor_rect_origin.y as f64 * s,
                    ),
                    winit::dpi::PhysicalSize::new(
                        p.cursor_rect_size.width as f64 * s,
                        p.cursor_rect_size.height as f64 * s,
                    ),
                );
            }
            _ => (),
        }
    }
}
// Use the host's redraw pump instead of starting a second window event loop.
// Cross-thread callbacks wake that pump, then execute on its UI thread.
struct Platform {
    adapter: Rc<Adapter>,
    pending: Pending,
    quit: Arc<AtomicBool>,
    clipboard: RefCell<Option<arboard::Clipboard>>,
}
#[derive(Clone)]
struct Proxy {
    pending: Pending,
    quit: Arc<AtomicBool>,
    window: Arc<Window>,
}
impl slint::platform::EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        self.quit.store(true, Ordering::Release);
        self.window.request_redraw();
        Ok(())
    }
    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), slint::EventLoopError> {
        self.pending.lock().unwrap().push_back(event);
        self.window.request_redraw();
        Ok(())
    }
}
impl slint::platform::Platform for Platform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.adapter.clone())
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn slint::platform::EventLoopProxy>> {
        Some(Box::new(Proxy {
            pending: self.pending.clone(),
            quit: self.quit.clone(),
            window: self.adapter.window.clone(),
        }))
    }
    fn set_clipboard_text(&self, text: &str, destination: slint::platform::Clipboard) {
        let mut c = self.clipboard.borrow_mut();
        if c.is_none() {
            *c = arboard::Clipboard::new().ok();
        }
        if let Some(c) = c.as_mut() {
            #[cfg(target_os = "linux")]
            {
                use arboard::{LinuxClipboardKind, SetExtLinux};
                let kind = if destination == slint::platform::Clipboard::SelectionClipboard {
                    LinuxClipboardKind::Primary
                } else {
                    LinuxClipboardKind::Clipboard
                };
                let _ = c.set().clipboard(kind).text(text);
            }
            #[cfg(not(target_os = "linux"))]
            if destination == slint::platform::Clipboard::DefaultClipboard {
                let _ = c.set_text(text);
            }
        }
    }
    fn clipboard_text(&self, source: slint::platform::Clipboard) -> Option<String> {
        let mut c = self.clipboard.borrow_mut();
        if c.is_none() {
            *c = arboard::Clipboard::new().ok();
        }
        let c = c.as_mut()?;
        #[cfg(target_os = "linux")]
        {
            use arboard::{GetExtLinux, LinuxClipboardKind};
            let kind = if source == slint::platform::Clipboard::SelectionClipboard {
                LinuxClipboardKind::Primary
            } else {
                LinuxClipboardKind::Clipboard
            };
            c.get().clipboard(kind).text().ok()
        }
        #[cfg(not(target_os = "linux"))]
        {
            if source == slint::platform::Clipboard::DefaultClipboard {
                c.get_text().ok()
            } else {
                None
            }
        }
    }
}

use super::{
    settings::AppSettingsStore,
    shell::{ShellHost, ShellTransition},
    slint_mp::MpAction,
    slint_models::sync_rows,
    slint_options::{OptionsModels, OptionsUiAction},
};
use crate::audio::SharedAudioRouter;
use bfe_shell::screens::{menu_places, MenuPart, PopupState, ScreenId};

pub(super) enum UiAction {
    GateUnlocked,
    RowSelected(usize),
    RowActivated(usize),
    BackActivated,
    ModsSkipped,
    ThemeChanged(usize),
    ProfileEdited(String),
    ProfileSaved(String),
    ProfileCancelled,
    DiscordChosen(String),
    SteamDeclined,
    SteamAccepted,
    PopupButtonActivated(usize),
    SoundRequested(&'static str),
    Mp(MpAction),
}

/// A shell label that only needs translating when its source or language changes.
#[derive(Default)]
struct LabelSource {
    language: Option<usize>,
    text: String,
}

impl LabelSource {
    fn changed(&mut self, text: &str) -> bool {
        let language = Some(bfe_render::hud_model2::language::active().index());
        if self.language == language && self.text == text { return false; }
        self.language = language;
        text.clone_into(&mut self.text);
        true
    }
}

fn menu_row_label(profile: &bfe_shell::profile::ProfileState, id: &str, label: &str) -> slint::SharedString {
    if id == "player" && !profile.typed_default_name && label == bfe_shell::profile::DEFAULT_PLAYER_NAME {
        super::text_language::shown(label)
    } else {
        label.into()
    }
}

#[test]
fn still_labels_only_refresh_on_a_change_of_text_or_language() {
    super::text_language::in_german(|| {
        use bfe_render::hud_model2::language;
        let mut label = LabelSource::default();
        assert!(label.changed("Preview 1"));
        assert!(!label.changed("Preview 1"));
        assert!(label.changed("Preview 2"));
        language::preview(language::ALL[0]);
        assert!(label.changed("Preview 2"));
        assert!(!label.changed("Preview 2"));
    });
}

pub(super) struct SlintHost {
    pub(super) root: GameUi,
    pub(super) setup: super::slint_setup::SetupHostState,
    adapter: Rc<Adapter>,
    underlay: Rc<Cell<Option<(glow::Framebuffer, [i32; 2])>>>,
    pending: Pending,
    quit: Arc<AtomicBool>,
    pub(super) actions: Rc<RefCell<Vec<UiAction>>>,
    options_actions: Rc<RefCell<Vec<OptionsUiAction>>>,
    options_models: OptionsModels,
    battle_actions: Rc<RefCell<Vec<super::slint_battle::BattleUiAction>>>,
    battle_lists: super::slint_battle::BattleLists,
    pub(super) vote: super::slint_vote::VoteUi,
    ia_actions: super::slint_ia::IaActionQueue,
    mods_ui: super::slint_mods::ModsUi,
    was_profile_editing: bool,
    /// `BFE_UI_TRACE`: the shell's state as last logged (a scripted walk of the menus reads it).
    ui_trace: Option<(std::time::Instant, String)>,
    version_source: LabelSource,
    update_source: LabelSource,
    profile_source: LabelSource,
    replay_source: LabelSource,
    last_shell_dropdown: bool,
    pub(super) mp_models: super::slint_mp::MpModels,
    pub(super) pictures: super::slint_pictures::AsyncPictureCache,
    motion: super::slint_motion::MotionModels,
    // The lists the screens repeat over live as long as the host does (slint_models.rs).
    rows: Rc<slint::VecModel<MenuRowItem>>,
    profile_rows: Rc<slint::VecModel<MenuRowItem>>,
    replay_entries: Rc<slint::VecModel<ReplayEntryItem>>,
    steam_paragraphs: Rc<slint::VecModel<slint::SharedString>>,
    popup_notes_new: Rc<slint::VecModel<slint::SharedString>>,
    popup_notes_fixes: Rc<slint::VecModel<slint::SharedString>>,
    was_popup_notes_key: Option<String>,
    cursor_position: slint::LogicalPosition,
    /// Whether the menus' highlight follows the pointer or the keys (pointer_gate.rs).
    gate: super::pointer_gate::PointerGate,
    /// A pad is the input in use and hid the cursor (set by the app before each event).
    pad_hides_cursor: bool,
    pressed: u8,
    pub frames: Cell<u64>,
    gl: Rc<glow::Context>,
    context: Rc<Context>,
    composited_frames: Rc<Cell<u64>>,
}
impl SlintHost {
    pub fn new(
        window: Arc<Window>,
        context: Rc<Context>,
    ) -> Result<Self, String> {
        let renderer = match context.page_renderer()? {
            Some(renderer) => Painter::Native(Box::new(renderer)),
            None => Painter::Gl(Box::new(FemtoVGRenderer::new(Gl {
                context: context.clone(),
            }).map_err(|e| e.to_string())?)),
        };
        let window_size = Rc::new(Cell::new(window.inner_size()));
        let adapter: Rc<Adapter> = Rc::new_cyclic(|weak: &std::rc::Weak<Adapter>| Adapter {
            ui_window: slint::Window::new(weak.clone()),
            renderer,
            window: window.clone(),
            cursor: Cell::new(CursorIcon::Default),
            cursor_requests: Cell::new(0),
            ime_requests: Cell::new(0),
            ime: Cell::new(ImeGate::SHELL),
            size: window_size.clone(),
            effective_scale: Cell::new(window.scale_factor().max(0.5)),
            suppress_redraw: Cell::new(false),
        });
        let pending: Pending = Default::default();
        let quit = Arc::new(AtomicBool::new(false));
        slint::platform::set_platform(Box::new(Platform {
            adapter: adapter.clone(),
            pending: pending.clone(),
            quit: quit.clone(),
            clipboard: RefCell::new(None),
        }))
        .map_err(|e| e.to_string())?;
        let root = GameUi::new().map_err(|e| e.to_string())?;
        bfe_ui::follow_language(&root);
        // Handed to the screens once; `sync_shell` only edits their rows afterwards.
        let replay_entries = Rc::new(slint::VecModel::<ReplayEntryItem>::default());
        root.set_replay_entries(slint::ModelRc::from(replay_entries.clone()));
        let rows = Rc::new(slint::VecModel::<MenuRowItem>::default());
        root.set_rows(slint::ModelRc::from(rows.clone()));
        let profile_rows = Rc::new(slint::VecModel::<MenuRowItem>::default());
        root.set_profile_rows(slint::ModelRc::from(profile_rows.clone()));
        let steam_paragraphs = Rc::new(slint::VecModel::<slint::SharedString>::default());
        root.set_steam_paragraphs(slint::ModelRc::from(steam_paragraphs.clone()));
        let popup_notes_new = Rc::new(slint::VecModel::<slint::SharedString>::default());
        root.set_popup_notes_new(slint::ModelRc::from(popup_notes_new.clone()));
        let popup_notes_fixes = Rc::new(slint::VecModel::<slint::SharedString>::default());
        root.set_popup_notes_fixes(slint::ModelRc::from(popup_notes_fixes.clone()));
        let actions: Rc<RefCell<Vec<UiAction>>> = Rc::new(RefCell::new(Vec::new()));
        let options_actions: Rc<RefCell<Vec<OptionsUiAction>>> = Rc::new(RefCell::new(Vec::new()));
        super::slint_options::register_callbacks(&root, options_actions.clone());
        let options_models = OptionsModels::install(&root);
        let battle_actions = Rc::new(RefCell::new(Vec::new()));
        super::slint_battle::register_battle_callbacks(&root, &battle_actions);
        let battle_lists = super::slint_battle::BattleLists::new(&root);
        let ia_actions = super::slint_ia::register_ia(&root);
        let mods_ui = super::slint_mods::register(&root);
        {
            let theme = root.global::<Theme>();
            theme.on_localized_label(|text| super::text_language::caption(text.as_str()).into());
            theme.on_format_label(|text, uppercase| super::text_language::label(&text, uppercase).into());
            let q = actions.clone();
            theme.on_sound_requested(move |sound| {
                let cue = match sound {
                    MenuSound::Select => "shell_select_change",
                    MenuSound::Accept => "shell_menu_accept",
                    MenuSound::Back => "shell_menu_cancel",
                    MenuSound::Exit => "shell_menu_exit",
                    MenuSound::Error => "shell_menu_error",
                };
                q.borrow_mut().push(UiAction::SoundRequested(cue));
            });
        }
        {
            let q = actions.clone();
            root.on_gate_unlocked(move || q.borrow_mut().push(UiAction::GateUnlocked));
        }
        {
            let q = actions.clone();
            root.on_row_selected(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(UiAction::RowSelected(idx as usize));
                }
            });
        }
        {
            let q = actions.clone();
            root.on_row_activated(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(UiAction::RowActivated(idx as usize));
                }
            });
        }
        {
            let q = actions.clone();
            root.on_back_activated(move || q.borrow_mut().push(UiAction::BackActivated));
        }
        {
            let q = actions.clone();
            root.on_mods_skipped(move || q.borrow_mut().push(UiAction::ModsSkipped));
        }
        {
            let q = actions.clone();
            root.on_theme_changed(move |idx| {
                if idx >= 0 {
                    q.borrow_mut().push(UiAction::ThemeChanged(idx as usize));
                }
            });
        }
        {
            let q = actions.clone();
            root.on_profile_edited(move |text| {
                q.borrow_mut().push(UiAction::ProfileEdited(text.into()));
            });
        }
        {
            let q = actions.clone();
            root.on_profile_saved(move |text| {
                q.borrow_mut().push(UiAction::ProfileSaved(text.into()));
            });
        }
        {
            let q = actions.clone();
            root.on_profile_cancelled(move || q.borrow_mut().push(UiAction::ProfileCancelled));
        }
        {
            let q = actions.clone();
            root.on_discord_chosen(move |detail| {
                q.borrow_mut().push(UiAction::DiscordChosen(detail.into()));
            });
        }
        {
            let q = actions.clone();
            root.on_steam_declined(move || q.borrow_mut().push(UiAction::SteamDeclined));
        }
        {
            let q = actions.clone();
            root.on_steam_accepted(move || q.borrow_mut().push(UiAction::SteamAccepted));
        }
        {
            let q = actions.clone();
            root.on_popup_button_activated(move |idx| {
                if idx >= 0 {
                    q.borrow_mut()
                        .push(UiAction::PopupButtonActivated(idx as usize));
                }
            });
        }
        let underlay: Rc<Cell<Option<(glow::Framebuffer, [i32; 2])>>> = Rc::new(Cell::new(None));
        let source = underlay.clone();
        let os = window_size.clone();
        let gl = Rc::new(context.gl());
        let readback = gl.clone();
        let composited_frames = Rc::new(Cell::new(0u64));
        let composited = composited_frames.clone();
        if matches!(adapter.renderer, Painter::Gl(_)) {
            root.window().set_rendering_notifier(move |state, _| {
                if matches!(state, slint::RenderingState::BeforeRendering) {
                    if let Some((fb, size)) = source.get() {
                        unsafe {
                            let read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
                            let draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
                            let scissor = gl.is_enabled(glow::SCISSOR_TEST);
                            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fb));
                            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
                            gl.disable(glow::SCISSOR_TEST);
                            composited.set(composited.get() + 1);
                            let target = os.get();
                            gl.blit_framebuffer(
                                0,
                                0,
                                size[0],
                                size[1],
                                0,
                                0,
                                target.width as i32,
                                target.height as i32,
                                glow::COLOR_BUFFER_BIT,
                                glow::LINEAR,
                            );
                            gl.bind_framebuffer(
                                glow::READ_FRAMEBUFFER,
                                NonZeroU32::new(read as u32).map(glow::NativeFramebuffer),
                            );
                            gl.bind_framebuffer(
                                glow::DRAW_FRAMEBUFFER,
                                NonZeroU32::new(draw as u32).map(glow::NativeFramebuffer),
                            );
                            if scissor {
                                gl.enable(glow::SCISSOR_TEST);
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("UI rendering notifier: {e:?}"))?;
        }
        root.show().map_err(|e| e.to_string())?;
        let mp_models = super::slint_mp::MpModels::install(&root);
        let vote = super::slint_vote::VoteUi::install(&root);
        let pictures = super::slint_pictures::AsyncPictureCache::new(Some(window.clone()));
        let motion = super::slint_motion::MotionModels::install(&root);
        let mut host = Self {
            root,
            setup: Default::default(),
            adapter,
            underlay,
            pending,
            quit,
            actions,
            options_actions,
            options_models,
            battle_actions,
            battle_lists,
            vote,
            ia_actions,
            mods_ui,
            was_profile_editing: false,
            ui_trace: std::env::var_os("BFE_UI_TRACE").map(|_| (std::time::Instant::now(), String::new())),
            version_source: LabelSource::default(),
            update_source: LabelSource::default(),
            profile_source: LabelSource::default(),
            replay_source: LabelSource::default(),
            last_shell_dropdown: false,
            mp_models,
            pictures,
            motion,
            rows,
            profile_rows,
            replay_entries,
            steam_paragraphs,
            popup_notes_new,
            popup_notes_fixes,
            was_popup_notes_key: None,
            cursor_position: slint::LogicalPosition::default(),
            gate: Default::default(),
            pad_hides_cursor: false,
            pressed: 0,
            frames: Cell::new(0),
            gl: readback,
            context,
            composited_frames,
        };
        host.register_setup_callbacks();
        host.register_mp_callbacks();
        host.resize();
        Ok(host)
    }
    pub fn update(&self, gameplay: bool) {
        if gameplay && !self.root.get_gameplay() {
            self.root.invoke_release_editor();
        }
        self.root.set_gameplay(gameplay);
        loop {
            let event = self.pending.lock().unwrap().pop_front();
            if let Some(event) = event {
                event();
            } else {
                break;
            }
        }
        slint::platform::update_timers_and_animations();
    }
    pub fn wants_quit(&self) -> bool {
        self.quit.load(Ordering::Acquire)
    }
    // The native framebuffer stays physical. Slint alone receives logical UI
    // dimensions, including compositor and interfaceScale changes while the window is open.
    pub fn set_scale_factor(&mut self, scale: f64) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let old = self.adapter.effective_scale.get();
        if (old - scale).abs() > 1e-4 {
            // A stationary mouse or stick pointer can click before the next
            // motion event. Keep the cached hit position at the same pixel.
            let factor = (old / scale) as f32;
            self.cursor_position.x *= factor;
            self.cursor_position.y *= factor;
            self.gate.rescale(factor);
            self.adapter.effective_scale.set(scale);
            self.resize();
        }
    }
    pub fn resize(&mut self) {
        let scale = self.adapter.effective_scale.get() as f32;
        let s = self.adapter.window.inner_size();
        self.adapter.size.set(s);
        self.root
            .window()
            .dispatch_event(UiEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        self.root.window().dispatch_event(UiEvent::Resized {
            size: slint::LogicalSize::new(s.width as f32 / scale, s.height as f32 / scale),
        });
    }
    pub fn set_shell_visible(&mut self, visible: bool) {
        if !visible && self.was_profile_editing {
            self.root.invoke_release_editor();
            self.was_profile_editing = false;
        }
        self.root.set_shell_visible(visible);
    }

    pub(super) fn start_battle(&mut self) {
        self.motion.start_battle();
    }

    pub fn sync_battle(&mut self, battle: &mut super::battle::BattleController) {
        super::slint_battle::sync_battle(&self.root, &self.battle_lists, battle);
        self.motion.sync_battle(&self.root);
    }

    pub fn drain_battle_actions(
        &mut self,
        battle: &mut super::battle::BattleController,
        settings: &mut AppSettingsStore,
    ) {
        super::slint_battle::drain_battle_actions(&self.battle_actions, battle, settings);
    }

    pub fn sync_spectator_scores(&self, board: Option<&crate::online::lobby::Board>, can_play: bool) {
        let language = bfe_render::hud_model2::language::active().index();
        let changed = self.battle_lists.spectator_language.replace(language) != language;
        let first = changed || !self.root.get_score_spectator();
        if first {
            self.root.set_score_spectator(true);
            let hint = if can_play { "[F6] Play     [Esc] Leave" } else { "[Esc] Leave" };
            self.root.set_spectator_hint(caption(hint).into());
        }
        let Some(board) = board else {
            if first {
                self.root.set_spectator_left_heading(caption("Waiting for scores").into());
                self.root.set_spectator_right_heading("".into());
                self.root.set_spectator_left_rows("".into());
                self.root.set_spectator_right_rows("".into());
            }
            return;
        };
        if !first && self.root.get_spectator_board_tick() == board.tick as i32 { return; }
        self.root.set_spectator_board_tick(board.tick as i32);
        let column = |index| {
            let Some(team): Option<&crate::online::lobby::Team> = board.teams.get(index) else { return (String::new(), String::new()); };
            use std::fmt::Write;
            let heading = format!("{}    {}", caption(&team.label), team.score);
            let mut rows = String::new();
            for row in board.rows.iter().filter(|row| row.team == team.team) {
                let line = bfe_render::say!("{name}    {points} pts    {kills} K / {deaths} D",
                    name = row.name, points = row.points, kills = row.kills, deaths = row.deaths);
                let _ = writeln!(rows, "{line}");
            }
            (heading, rows)
        };
        let (heading, rows) = column(0);
        self.root.set_spectator_left_heading(heading.into());
        self.root.set_spectator_left_rows(rows.into());
        let (heading, rows) = column(1);
        self.root.set_spectator_right_heading(heading.into());
        self.root.set_spectator_right_rows(rows.into());
    }

    pub fn sync_shell(&mut self, shell: &mut ShellHost, visible: bool) {
        self.sync_shell_inner(shell, visible, false);
    }

    pub fn sync_shell_frame(&mut self, shell: &mut ShellHost, visible: bool) {
        self.sync_shell_inner(shell, visible, true);
    }

    fn sync_shell_inner(&mut self, shell: &mut ShellHost, visible: bool, rendered_frame: bool) {
        self.set_shell_visible(visible);
        self.root.set_replays_open(visible && shell.replay_browser.is_some());
        if let Some(browser) = shell.replay_browser.as_ref().filter(|_| visible) {
            let rows = browser.shown().iter().map(|entry| ReplayEntryItem {
                title: entry.title.as_str().into(), detail: entry.detail.as_str().into(),
                duration: entry.duration.as_str().into(), available: entry.available,
            }).collect::<Vec<_>>();
            sync_rows(&self.replay_entries, &rows);
            let (page,pages)=browser.pages();
            self.root.set_replay_selected(browser.selected as i32);
            self.root.set_replay_page(page as i32);
            self.root.set_replay_pages(pages as i32);
            self.root.set_replay_recording(browser.recording);
            if self.replay_source.changed(&browser.note) {
                self.root.set_replay_note(super::text_language::shown(&browser.note));
            }
        }
        if let Some((started, last)) = &mut self.ui_trace {
            let now = ui_state(shell);
            if now != *last {
                eprintln!("[ui] {:.2} {now}", started.elapsed().as_secs_f32());
                *last = now;
            }
        }
        if !visible {
            super::slint_ia::sync_ia(&self.root, &self.ia_actions, shell, &mut self.pictures, false);
            // The shell's multiplayer screens are not on screen while a battle loads, runs or is hosted.
            self.hide_mp();
            super::slint_mods::hide(&self.root);
            self.motion.hide(&self.root, shell);
            return;
        }
        if shell.pictures_changed {
            self.pictures.invalidate();
            self.mp_models.preview_still = None;
            self.mp_models.host_picture.take();
            let mp = self.root.global::<MpModel>();
            mp.set_host_has_picture(false);
            mp.set_host_picture(Default::default());
            mp.set_has_preview_image(false);
        }
        self.pictures.poll();
        // Observe and publish Motion state BEFORE screens or models update so newly created
        // components capture the exact new Motion.move in their MotionClock.init.
        self.motion.sync(&self.root, shell, rendered_frame);
        super::slint_ia::sync_ia(&self.root, &self.ia_actions, shell, &mut self.pictures, true);
        shell.pictures_changed = false;
        let (menu_theme, theme_idx) = match shell.app.settings.menu_theme.as_str() {
            "bf1" => ("bf1", 0),
            "bf2" => ("bf2", 1),
            _ => ("eternal", 2),
        };
        if self.root.global::<Theme>().get_menu_theme().as_str() != menu_theme {
            self.root.global::<Theme>().set_menu_theme(menu_theme.into());
        }
        if shell.page.dropdown != self.last_shell_dropdown {
            self.root.set_theme_picker_open(shell.page.dropdown);
        } else if self.root.get_theme_picker_open() && !shell.page.dropdown {
            shell.page.open_theme_picker(menu_theme);
        } else {
            shell.page.dropdown = self.root.get_theme_picker_open();
        }
        self.last_shell_dropdown = shell.page.dropdown;
        // Show the cursor while browsing without applying a different look
        // until the player confirms it.
        bfe_ui::follow_language(&self.root);
        let shown = if shell.page.dropdown { shell.page.dropdown_cursor as i32 } else { theme_idx };
        if self.root.get_theme_index() != shown {
            self.root.set_theme_index(shown);
        }

        let id = if shell.app.current_screen() == ScreenId::Popup {
            shell.app.stack.last().copied().unwrap_or(ScreenId::Main)
        } else {
            shell.app.current_screen()
        };
        let screen_str = match id {
            ScreenId::Gate => "gate",
            ScreenId::Main => "main",
            ScreenId::Profile => "profile",
            ScreenId::Options | ScreenId::OptionsPage(_) => "options",
            ScreenId::Singleplayer => "sp",
            ScreenId::InstantAction => "ia",
            ScreenId::HostDialog => "host",
            ScreenId::Mods => "mods",
            _ => "other",
        };
        if self.root.get_active_screen().as_str() != screen_str {
            self.root.set_active_screen(screen_str.into());
        }

        if id == ScreenId::Gate {
            let pulse = 0.3
                + 0.7 * ((shell.app.gate_elapsed / 1.4 * std::f64::consts::TAU).cos() + 1.0) / 2.0;
            self.root.set_prompt_opacity(pulse as f32);
        }
        // Its parts stand apart with three spaces, each a text of its own.
        if self.version_source.changed(&shell.app.version_text) {
            let version = shell.app.version_text.split("   ").map(super::text_language::told).collect::<Vec<_>>().join("   ");
            self.root.set_version_text(version.into());
        }
        // The update line, else why there is no sound when the output device did not open.
        let problem;
        let mods = shell.map_status();
        let update_text = if let Some(status) = &mods {
            status.as_str()
        } else if shell.update_line.is_empty() {
            problem = crate::audio::problem();
            problem.as_str()
        } else {
            shell.update_line.as_str()
        };
        if self.update_source.changed(update_text) {
            self.root.set_update_text(super::text_language::shown(update_text));
        }

        if matches!(id, ScreenId::Main | ScreenId::Profile) {
            let rows = shell.app.active_rows();
            let model: Vec<MenuRowItem> = rows
                .iter()
                .zip(menu_places(rows))
                .map(|(r, (line, part))| MenuRowItem {
                    id: r.id.as_str().into(),
                    label: menu_row_label(&shell.app.profile, &r.id, &r.label),
                    disabled: r.disabled,
                    line: line as i32,
                    place: match part {
                        MenuPart::Whole => 0,
                        MenuPart::Left => 1,
                        MenuPart::Right => 2,
                    },
                })
                .collect();
            // Each screen its own rows: the one being left keeps showing its own while it leaves.
            let selected = shell.app.selected_cached_row_index(id) as i32;
            if id == ScreenId::Main {
                sync_rows(&self.rows, &model);
                self.root.set_selected_row(selected);
            } else {
                sync_rows(&self.profile_rows, &model);
                self.root.set_profile_selected_row(selected);
            }
        } else if matches!(id, ScreenId::Options | ScreenId::OptionsPage(_)) {
            super::slint_options::sync(&self.root, shell, &self.options_models);
        }
        if let Some(mods) = shell.mods.as_mut().filter(|m| id == ScreenId::Mods || m.join.is_some()) {
            mods.poll();
            for page in std::mem::take(&mut mods.open_pages) {
                super::open_page(&page);
            }
            super::slint_mods::sync(&self.root, &mut self.mods_ui, mods);
        } else {
            super::slint_mods::hide(&self.root);
        }

        self.root.set_mod_wait(shell.mod_wait(id).unwrap_or_default().into());
        self.root.set_mod_wait_skip(shell.can_skip_mods(id));
        let editing = shell.app.profile.editing;
        self.root.set_profile_editing(editing);
        if self.profile_source.changed(&shell.app.profile.message) {
            self.root.set_profile_note(super::text_language::shown(&shell.app.profile.message));
        }
        if editing && !self.was_profile_editing {
            self.root
                .set_profile_draft(shell.app.profile.draft.as_str().into());
            self.root.invoke_focus_profile_input();
        } else if !editing && self.was_profile_editing {
            self.root.invoke_release_editor();
        } else if editing && self.root.get_profile_draft().as_str() != shell.app.profile.draft {
            self.root
                .set_profile_draft(shell.app.profile.draft.as_str().into());
        }
        self.was_profile_editing = editing;

        self.root.set_discord_offer_open(shell.page.discord_offer);
        self.root
            .set_discord_selected_button(shell.page.discord_cursor as i32);

        self.root.set_steam_offer_open(shell.steam_offer.open);
        if shell.steam_offer.open {
            let paras: Vec<slint::SharedString> = shell
                .steam_offer
                .paragraphs
                .iter()
                .map(|s| super::text_language::shown(s))
                .collect();
            sync_rows(&self.steam_paragraphs, &paras);
            self.root
                .set_steam_status_text(super::text_language::shown(&shell.steam_offer.status_text));
            self.root
                .set_steam_status_error(shell.steam_offer.status_error);
            self.root
                .set_steam_accept_label(super::text_language::caption(&shell.steam_offer.accept_label).into());
            self.root.set_steam_busy(shell.steam_offer.busy);
            self.root
                .set_steam_selected_button(shell.steam_offer.cursor as i32);
        }

        let clear_popup_notes = |root: &GameUi,
                                 new_m: &slint::VecModel<slint::SharedString>,
                                 fix_m: &slint::VecModel<slint::SharedString>| {
            root.set_popup_notes_title("".into());
            sync_rows(new_m, &[]);
            sync_rows(fix_m, &[]);
            root.set_popup_notes_footer("".into());
        };
        match &shell.app.popup {
            Some(popup @ (PopupState::Notice { .. } | PopupState::NamedNotice { .. })) => {
                self.root.set_popup_open(true);
                self.root.set_popup_message(notice_text(popup).into());
                clear_popup_notes(&self.root, &self.popup_notes_new, &self.popup_notes_fixes);
                self.was_popup_notes_key = None;
                self.root.set_popup_accept_label("OK".into());
                self.root.set_popup_middle_label("".into());
                self.root.set_popup_cancel_label("".into());
                self.root.set_popup_selected_button(0);
            }
            Some(PopupState::ConfirmExit {
                message,
                selected_yes,
            }) => {
                self.root.set_popup_open(true);
                self.root.set_popup_message(super::text_language::shown(message));
                clear_popup_notes(&self.root, &self.popup_notes_new, &self.popup_notes_fixes);
                self.was_popup_notes_key = None;
                self.root.set_popup_accept_label(super::text_language::caption("YES").into());
                self.root.set_popup_middle_label("".into());
                self.root.set_popup_cancel_label(super::text_language::caption("NO").into());
                self.root
                    .set_popup_selected_button(i32::from(!*selected_yes));
            }
            Some(PopupState::HostClosePrompt {
                message,
                buttons,
                selected,
                ..
            }) => {
                self.root.set_popup_open(true);
                self.root.set_popup_message(super::text_language::shown(message));
                clear_popup_notes(&self.root, &self.popup_notes_new, &self.popup_notes_fixes);
                self.was_popup_notes_key = None;
                self.root.set_popup_accept_label(super::text_language::caption(&buttons[0]).into());
                self.root.set_popup_middle_label(super::text_language::caption(&buttons[1]).into());
                self.root
                    .set_popup_cancel_label(super::text_language::caption(&buttons[2]).into());
                self.root.set_popup_selected_button(*selected as i32);
            }
            // One to three answers in the box's own order: the first, then a middle one when
            // there are three, then the last in the cancel place.
            Some(PopupState::Choice {
                message,
                notes,
                buttons,
                selected,
                ..
            }) => {
                let label = |i: usize| super::text_language::caption(buttons.get(i).map_or("", String::as_str));
                self.root.set_popup_open(true);
                self.root.set_popup_message(super::text_language::shown(message));
                if let Some(notes) = notes {
                    let new_rows: Vec<slint::SharedString> = notes.new_items.iter().map(|s| s.as_str().into()).collect();
                    let fix_rows: Vec<slint::SharedString> = notes.fix_items.iter().map(|s| s.as_str().into()).collect();
                    self.root.set_popup_notes_title(super::text_language::shown(&notes.title));
                    sync_rows(&self.popup_notes_new, &new_rows);
                    sync_rows(&self.popup_notes_fixes, &fix_rows);
                    self.root.set_popup_notes_footer(super::text_language::shown(&notes.footer));
                    if self.was_popup_notes_key.as_deref() != Some(notes.title.as_str()) {
                        self.was_popup_notes_key = Some(notes.title.clone());
                        self.root.set_popup_scroll_delta(0.0);
                        self.root.set_popup_scroll_tick(self.root.get_popup_scroll_tick().wrapping_add(1));
                    }
                } else {
                    clear_popup_notes(&self.root, &self.popup_notes_new, &self.popup_notes_fixes);
                    self.was_popup_notes_key = None;
                }
                self.root.set_popup_accept_label(label(0).into());
                self.root.set_popup_middle_label(if buttons.len() == 3 { label(1) } else { "" }.into());
                self.root.set_popup_cancel_label(if buttons.len() >= 2 { label(buttons.len() - 1) } else { "" }.into());
                self.root.set_popup_selected_button(*selected as i32);
            }
            _ => {
                self.root.set_popup_open(false);
                self.was_popup_notes_key = None;
            }
        }
        if let Some(delta) = shell.popup_scroll_delta.take() {
            self.root.set_popup_scroll_delta(delta);
            self.root.set_popup_scroll_tick(self.root.get_popup_scroll_tick().wrapping_add(1));
        }
        self.sync_mp(shell);
        self.motion.sync_popup(&self.root, shell);
    }

    pub fn drain_actions(
        &mut self,
        shell: &mut ShellHost,
        settings: &mut AppSettingsStore,
        audio_router: &SharedAudioRouter,
    ) -> Option<ShellTransition> {
        let mut transition = super::slint_options::drain_actions(
            &self.options_actions,
            shell,
            settings,
            audio_router,
        );
        transition = transition.or(
            super::slint_ia::drain_ia(&self.ia_actions, shell, settings, audio_router));
        if let Some(mods) = shell.mods.as_mut() {
            let keys_pressed = self.gate.take_keys_pressed();
            if super::slint_mods::drain(&self.mods_ui, mods, keys_pressed) == super::mods_manager::Outcome::Leave {
                shell.leave_mods();
                transition = transition.or(shell.flush_events(settings, audio_router));
            }
        }
        if let Some(mods) = shell.mods.as_mut() {
            for page in std::mem::take(&mut mods.open_pages) {
                super::open_page(&page);
            }
        }
        // A Get and join finished: on to the server; answered without getting: the sheet goes.
        if let Some(launch) = shell.mods.as_mut().and_then(|m| m.join_ready.take()) {
            shell.close_mods();
            shell.note_mods_off(&launch, settings);
            return Some(ShellTransition::StartOnline(launch));
        }
        if shell.mods.as_ref().is_some_and(|m| m.join.is_none() && m.sheet.is_none()) && shell.app.current_screen() != ScreenId::Mods {
            shell.close_mods();
        }
        let pending: Vec<UiAction> = self.actions.borrow_mut().drain(..).collect();
        if pending.is_empty() {
            return transition;
        }
        for action in pending {
            let next = match action {
                UiAction::GateUnlocked => {
                    if shell.app.current_screen() == ScreenId::Gate {
                        shell.app.unlock_gate();
                    }
                    shell.flush_events(settings, audio_router)
                }
                UiAction::RowSelected(index) => {
                    if let Some(browser)=&mut shell.replay_browser {
                        browser.focus(index);
                    } else {
                        let screen = shell.app.current_screen();
                        shell.app.set_selected_row_index(screen, index);
                    }
                    shell.flush_events(settings, audio_router)
                }
                UiAction::RowActivated(index) => {
                    if let Some(browser)=&mut shell.replay_browser {
                        browser.focus(index);
                    } else {
                        let screen = shell.app.current_screen();
                        shell.app.set_selected_row_index(screen, index);
                    }
                    shell.handle_key("Enter", settings, audio_router)
                }
                UiAction::BackActivated => shell.handle_key("Escape", settings, audio_router),
                UiAction::ModsSkipped => {
                    shell.skip_mods(settings);
                    shell.flush_events(settings, audio_router)
                }
                UiAction::ThemeChanged(index) => {
                    let theme = ["bf1", "bf2", "eternal"][index.min(2)];
                    shell.app.settings.menu_theme = theme.into();
                    shell
                        .options_ctrl
                        .settings
                        .set("menuTheme", shell.app.settings.menu_theme.clone());
                    shell.page.dropdown = false;
                    self.last_shell_dropdown = false;
                    self.root.set_theme_picker_open(false);
                    shell.flush_events(settings, audio_router)
                }
                UiAction::ProfileEdited(text) => {
                    let clean: String =
                        text.chars().filter(|c| !c.is_control()).take(32).collect();
                    shell.app.profile.draft = clean.clone();
                    shell.app.profile.caret = clean.chars().count();
                    shell.app.profile.selected_all = false;
                    if clean != text {
                        self.root.set_profile_draft(clean.into());
                    }
                    None
                }
                UiAction::ProfileSaved(text) => {
                    let clean: String =
                        text.chars().filter(|c| !c.is_control()).take(32).collect();
                    shell.app.profile.draft = clean;
                    shell.handle_key("Enter", settings, audio_router)
                }
                UiAction::ProfileCancelled => shell.handle_key("Escape", settings, audio_router),
                UiAction::DiscordChosen(detail) => {
                    if shell.page.discord_ready() {
                        shell.save_discord_offer(settings, &detail);
                    }
                    shell.flush_events(settings, audio_router)
                }
                UiAction::SteamDeclined => {
                    shell.decline_steam_offer(settings);
                    shell.flush_events(settings, audio_router)
                }
                UiAction::SteamAccepted => {
                    shell.accept_steam_offer(settings);
                    shell.flush_events(settings, audio_router)
                }
                UiAction::PopupButtonActivated(index) => {
                    match shell.app.popup.as_mut() {
                        Some(
                            PopupState::ConfirmExit { selected_yes, .. }
                            | PopupState::OnlineNotice {
                                selected_accept: selected_yes,
                                ..
                            },
                        ) => *selected_yes = index == 0,
                        Some(PopupState::HostClosePrompt { selected, .. }) => *selected = index,
                        Some(PopupState::Choice { selected, buttons, .. }) => {
                            *selected = index.min(buttons.len().saturating_sub(1))
                        }
                        _ => {}
                    }
                    shell.handle_key("Enter", settings, audio_router)
                }
                UiAction::SoundRequested(cue) => {
                    if shell.app.sound_queue.last().copied() != Some(cue) {
                        shell.app.sound_queue.push(cue);
                    }
                    shell.flush_events(settings, audio_router)
                }
                UiAction::Mp(mp_action) => {
                    self.drain_mp_action(mp_action, shell, settings, audio_router)
                }
            };
            if next.is_some() {
                transition = next;
            }
        }
        transition
    }

    pub fn modal_open(&self) -> bool {
        self.root.get_shell_visible()
            && !self.root.get_gameplay()
            && !self.root.get_proof_controls()
            && self.root.get_modal_open()
    }
    /// Publish the new locale immediately, including before the first setup page.
    pub(super) fn refresh_language(&self, shell: &mut ShellHost) {
        super::slint_options::sync(&self.root, shell, &self.options_models);
    }

    /// Projects the option page opened over a paused battle into the Options screens' model.
    pub fn sync_battle_options(&mut self, shell: &mut ShellHost, open: bool) {
        let model = self.root.global::<OptionsModel>();
        if model.get_battle_open() != open {
            model.set_battle_open(open);
        }
        if open {
            super::slint_options::sync(&self.root, shell, &self.options_models);
        }
    }
    /// A message or nickname field on the report sheet holds the keys.
    pub(super) fn bug_text_focused(&self) -> bool {
        let battle = self.root.global::<BattleModel>();
        self.root.get_gameplay() && battle.get_pause_open() && battle.get_pause_subscreen() == "bugreport" && battle.get_bug_text_focused()
    }
    /// Whether the interface draws anything over the battle this frame.
    pub fn battle_overlay_visible(&self) -> bool {
        !self.root.get_gameplay() || self.root.get_proof_controls() || super::slint_battle::battle_overlay_visible(&self.root)
    }
    pub fn battle_modal_open(&self) -> bool {
        self.root.get_gameplay()
            && !self.root.get_proof_controls()
            && super::slint_battle::battle_modal_open(&self.root)
    }
    pub fn battle_modal_blur(&self) -> f32 {
        self.motion.battle_modal_blur()
    }
    /// Whether a property animation is running (a picture of the interface would be stale).
    pub fn animating(&self) -> bool {
        self.root.window().has_active_animations()
    }
    pub fn render(&self, fb: glow::Framebuffer, size: [i32; 2]) -> Result<(), String> {
        self.render_pass(fb, size, 0)
    }
    pub fn render_pass(&self, fb: glow::Framebuffer, size: [i32; 2], pass: i32) -> Result<(), String> {
        if !self.context.is_current() {
            return Err("shared GL context is not current".into());
        }
        if self.root.get_render_pass() != pass {
            self.root.set_render_pass(pass);
        }
        self.adapter.suppress_redraw.set(true);
        self.root.window().request_redraw();
        self.adapter.suppress_redraw.set(false);
        let result = match &self.adapter.renderer {
            Painter::Gl(renderer) => {
                self.underlay.set(Some((fb, size)));
                renderer.render().map_err(|e| e.to_string())
            }
            Painter::Native(renderer) => {
                let result = self.context.render_ui(renderer, &self.gl, fb, size, pass);
                if result.is_ok() {
                    self.composited_frames.set(self.composited_frames.get() + 1);
                }
                result
            }
        };
        if pass != 0 {
            self.root.set_render_pass(0);
        }
        result?;
        let copy_back = ((self.root.get_shell_visible()
            || self.setup_visible()
            || self.root.global::<IaModel>().get_loading_visible())
            && !self.root.get_gameplay()
            && !self.root.get_proof_controls())
            || (self.root.get_gameplay()
                && super::slint_battle::battle_overlay_visible(&self.root));
        if copy_back && matches!(self.adapter.renderer, Painter::Gl(_)) {
            unsafe {
                let read = self.gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
                let draw = self.gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
                let scissor = self.gl.is_enabled(glow::SCISSOR_TEST);
                self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
                self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fb));
                self.gl.disable(glow::SCISSOR_TEST);
                let target = self.adapter.size.get();
                self.gl.blit_framebuffer(
                    0,
                    0,
                    target.width as i32,
                    target.height as i32,
                    0,
                    0,
                    size[0],
                    size[1],
                    glow::COLOR_BUFFER_BIT,
                    glow::LINEAR,
                );
                self.gl.bind_framebuffer(
                    glow::READ_FRAMEBUFFER,
                    NonZeroU32::new(read as u32).map(glow::NativeFramebuffer),
                );
                self.gl.bind_framebuffer(
                    glow::DRAW_FRAMEBUFFER,
                    NonZeroU32::new(draw as u32).map(glow::NativeFramebuffer),
                );
                if scissor {
                    self.gl.enable(glow::SCISSOR_TEST);
                }
            }
        }
        if pass != 1 {
            self.frames.set(self.frames.get() + 1);
        }
        Ok(())
    }
    pub fn cursor(&self) -> Option<CursorIcon> {
        self.in_panel().then(|| self.adapter.cursor.get())
    }
    fn in_panel(&self) -> bool {
        self.root
            .invoke_controls_at(self.cursor_position.x, self.cursor_position.y)
            || self.mp_controls_active()
    }
    fn text_event(&mut self, event: InternalKeyEvent) {
        self.root.window().dispatch_event(UiEvent::internal(event));
    }
    /// UI input is logical; combat continues to receive the original winit event.
    /// In particular physical bindings, XI2/raw motion and extra buttons never
    /// travel through Slint's text-oriented key event representation.
    /// Tells the screen again where the pointer is, so a screen that comes up under a parked pointer lights the row
    /// there.
    /// A key or a pad button was pressed (`true`): the highlight is the keys' until the pointer
    /// really moves (pointer_gate.rs). `false` hands it to the pointer at once.
    pub fn set_keyboard_nav(&mut self, on: bool) {
        if on {
            self.gate.keys([self.cursor_position.x, self.cursor_position.y]);
        } else {
            self.gate = Default::default();
        }
        self.root.global::<Theme>().set_keyboard_nav(on);
    }

    /// The pointer has the menus' highlight (no key or pad press since it last really moved).
    pub(super) fn pointer_has_highlight(&self) -> bool {
        self.gate.pointer_has_it()
    }

    /// A pad is the input in use and hid the cursor: pointer motion only shows it again.
    pub(super) fn set_pad_hides_cursor(&mut self, hidden: bool) {
        self.pad_hides_cursor = hidden;
    }

    /// Where the player is, for the input method: live play rests it, and in a
    /// battle only the chat line or a real text field wakes it.
    pub(super) fn sync_ime(&self, rest: bool, in_battle: bool, battle_text: bool) {
        let mut gate = self.adapter.ime.get();
        let before = gate;
        gate.sync(rest, in_battle, battle_text);
        if gate == before {
            return;
        }
        self.adapter.ime.set(gate);
        self.adapter.apply_ime();
    }

    pub(super) fn controller_confirm(&self, glyph: &str) {
        self.root.global::<Theme>().set_controller_confirm(glyph.into());
    }

    pub(super) fn controller_back(&self, glyph: &str) {
        self.root.global::<Theme>().set_controller_back(glyph.into());
    }

    pub fn repeat_pointer(&mut self) {
        self.root.window().dispatch_event(UiEvent::PointerMoved {
            position: self.cursor_position,
        });
    }

    /// Lets go of a held press where it is: no click, and no move a dragged slider would follow.
    pub(super) fn cancel_pointer(&mut self) {
        focus_lost(self.root.window(), &mut self.pressed);
    }

    pub fn event(&mut self, event: &WindowEvent, locked: bool) -> bool {
        // Direct Connection: a key goes to the control the last one moved to, and a click's
        // new focus reaches the shell with the click, even with no frame drawn between them.
        let settles = matches!(
            event,
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) | WindowEvent::MouseInput { .. }
        );
        if settles {
            super::slint_mp::settle_direct(&self.root);
        }
        let consumed = self.standard_event(event, locked);
        if settles {
            super::slint_mp::settle_direct(&self.root);
        }
        consumed
    }

    fn standard_event(&mut self, event: &WindowEvent, locked: bool) -> bool {
        let covered = super::slint_mp::direct_covered(&self.root);
        match event {
            // A held key opened the message. Its repeats must not close it unread.
            WindowEvent::KeyboardInput { event, .. }
                if covered && event.repeat && event.state == ElementState::Pressed =>
            {
                return true;
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.resize(),
            WindowEvent::Focused(f) => {
                if !f {
                    focus_lost(self.root.window(), &mut self.pressed);
                }
                self.root
                    .window()
                    .dispatch_event(UiEvent::WindowActiveChanged(*f));
            }
            WindowEvent::CursorMoved { position, .. } if !locked => {
                let s = self.adapter.effective_scale.get();
                self.cursor_position =
                    slint::LogicalPosition::new((position.x / s) as f32, (position.y / s) as f32);
                // Before the screen hears of the move, so a control entered by a real move takes
                // the highlight in this same event, and a nudge takes nothing.
                let at = [self.cursor_position.x, self.cursor_position.y];
                if self.gate.moved(at, self.pad_hides_cursor) {
                    self.root.global::<Theme>().set_keyboard_nav(false);
                }
                self.root.window().dispatch_event(UiEvent::PointerMoved {
                    position: self.cursor_position,
                });
            }
            WindowEvent::CursorLeft { .. } => pointer_left(self.root.window(), self.pressed),
            WindowEvent::MouseInput { state, button, .. } if !locked => {
                let (b, mask) = match button {
                    MouseButton::Left => (slint::platform::PointerEventButton::Left, 1),
                    MouseButton::Middle => (slint::platform::PointerEventButton::Middle, 2),
                    MouseButton::Right => (slint::platform::PointerEventButton::Right, 4),
                    _ => return false,
                };
                let down = *state == ElementState::Pressed;
                let inside = if down {
                    self.in_panel()
                } else {
                    self.pressed & mask != 0
                };
                if !inside {
                    if down {
                        self.root.invoke_release_editor();
                        // Existing native fields own IME until their views move
                        // to Slint. A click returns text ownership to that host.
                        self.adapter.screens_want_ime(true);
                    }
                    return false;
                }
                self.pressed = if down {
                    self.pressed | mask
                } else {
                    self.pressed & !mask
                };
                self.root.window().dispatch_event(if down {
                    UiEvent::PointerPressed {
                        position: self.cursor_position,
                        button: b,
                    }
                } else {
                    UiEvent::PointerReleased {
                        position: self.cursor_position,
                        button: b,
                    }
                });
                if !down && self.root.get_proof_controls() {
                    eprintln!(
                        "[slint] activations={} text={:?} cursor={:?}",
                        self.root.get_activations(),
                        self.root.get_draft(),
                        self.adapter.cursor.get()
                    );
                }
                return true;
            }
            WindowEvent::MouseWheel { delta, .. } if !locked && self.in_panel() => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (*x * 40., *y * 40.),
                    MouseScrollDelta::PixelDelta(p) => {
                        let s = self.adapter.effective_scale.get();
                        ((p.x / s) as f32, (p.y / s) as f32)
                    }
                };
                self.root.window().dispatch_event(UiEvent::PointerScrolled {
                    position: self.cursor_position,
                    delta_x: x,
                    delta_y: y,
                });
                return true;
            }
            WindowEvent::Ime(ime)
                if (self.root.get_text_focused() || self.mp_text_focused() || self.bug_text_focused()) && !locked
                    // An empty preedit only clears a composition the message interrupted.
                    && (!covered || matches!(ime, Ime::Preedit(text, _) if text.is_empty())) =>
            {
                match ime {
                    Ime::Preedit(text, range) => {
                        self.text_event(InternalKeyEvent {
                            event_type: KeyEventType::UpdateComposition,
                            preedit_text: text.into(),
                            preedit_selection: range.map(|(a, b)| a as i32..b as i32),
                            ..Default::default()
                        });
                    }
                    Ime::Commit(text) => {
                        let mut ev = InternalKeyEvent {
                            event_type: KeyEventType::CommitComposition,
                            ..Default::default()
                        };
                        ev.key_event.text = text.into();
                        self.text_event(ev);
                    }
                    _ => (),
                }
                return true;
            }
            // Escape with the shared picker's game or ready-made list open closes that list; the
            // screen stays (host page and Instant Action).
            WindowEvent::KeyboardInput { event, .. }
                if !locked
                    && matches!(event.logical_key, WinitKey::Named(NamedKey::Escape))
                    && self.picker_list_open() =>
            {
                if event.state == ElementState::Pressed {
                    self.close_picker_lists();
                }
                return true;
            }
            // Escape with one of the server browser's lists open closes that list; the browser stays.
            WindowEvent::KeyboardInput { event, .. }
                if !locked
                    && matches!(event.logical_key, WinitKey::Named(NamedKey::Escape))
                    && self.browser_list_open() =>
            {
                if event.state == ElementState::Pressed {
                    self.close_browser_lists();
                }
                return true;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } if !locked
                && !((self.root.get_profile_editing() || self.mp_text_focused())
                    && matches!(event.logical_key, WinitKey::Named(NamedKey::Escape)))
                // The host form's and Direct Connection's text boxes: Tab is the form's own step.
                && !(self.form_text_focused() && matches!(event.logical_key, WinitKey::Named(NamedKey::Tab)))
                // Escape leaves the report and Tab advances through its controls.
                // All other typing belongs to the active field.
                && !(self.bug_text_focused()
                    && matches!(event.logical_key, WinitKey::Named(NamedKey::Escape | NamedKey::Tab)))
                && (!covered
                    && (self.root.get_text_focused()
                        || self.root.get_profile_editing()
                        || self.mp_text_focused()
                        || self.bug_text_focused())
                    || is_modifier(&event.logical_key)) =>
            {
                let focused = !covered
                    && (self.root.get_text_focused()
                        || self.root.get_profile_editing()
                        || self.mp_text_focused()
                        || self.bug_text_focused());
                // Focus acquisition replays held keys. Only modifiers belong in
                // the UI state; replayed character keys must not insert text.
                if *is_synthetic && !is_modifier(&event.logical_key) {
                    return focused;
                }
                #[allow(unused_mut)]
                let mut text = key_text(&event.logical_key);
                #[cfg(target_os = "windows")]
                let text_without_modifiers = {
                    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
                    key_text(&event.key_without_modifiers()).unwrap_or_default()
                };
                #[cfg(target_os = "windows")]
                if text.is_none()
                    && !text_without_modifiers.is_empty()
                    && !matches!(event.logical_key, WinitKey::Dead(_))
                {
                    text = Some(text_without_modifiers.clone());
                }
                if let Some(text) = text {
                    let down = event.state == ElementState::Pressed;
                    let mut e = InternalKeyEvent {
                        event_type: if down {
                            KeyEventType::KeyPressed
                        } else {
                            KeyEventType::KeyReleased
                        },
                        ..Default::default()
                    };
                    e.key_event.text = text;
                    e.key_event.repeat = event.repeat;
                    #[cfg(target_os = "windows")]
                    {
                        e.text_without_modifiers = text_without_modifiers;
                    }
                    self.text_event(e);
                    return focused;
                }
                return false;
            }
            _ => (),
        }
        false
    }
    /// Read the composited backbuffer before the host's sole swap, for platform
    /// smoke evidence. The scene's offscreen readback cannot see the UI layer.
    pub fn pixels(&self, scene: &crate::scene::Scene) -> Result<Vec<u8>, String> {
        let size = self.adapter.window.inner_size();
        // The PNG writer accepts bottom-up rows from both renderers.
        let overlay = || {
            if let Some(pixels) = self.context.menu_pixels([size.width as i32, size.height as i32]) {
                return pixels;
            }
            let mut pixels = Vec::new();
            crate::graphics::diagnostics::read_overlay(&self.gl, [size.width, size.height], &mut pixels)?;
            Ok(pixels)
        };
        match &scene.modern {
            Some(world) => world.pixels([size.width as i32, size.height as i32], overlay),
            None => overlay(),
        }
    }
    // Platform CI cannot depend on an installed desktop IME. Exercise its
    // preedit/commit protocol through the real adapter and a compiled TextInput.
    // Real keyboard, cursor and pointer-lock runs complement this smoke.
    pub fn prove_input(&mut self) -> Result<serde_json::Value, String> {
        self.root.set_shell_visible(false);
        self.root.set_gameplay(false);
        self.root.set_proof_controls(true);
        self.root.invoke_focus_editor();
        self.event(
            &WindowEvent::Ime(Ime::Preedit("\u{5019}\u{88dc}".into(), Some((0, 6)))),
            false,
        );
        if !self.root.get_draft().is_empty() {
            return Err("IME preedit committed too early".into());
        }
        self.event(&WindowEvent::Ime(Ime::Commit("\u{5165}\u{529b}\u{00e9}".into())), false);
        if self.root.get_draft().as_str() != "\u{5165}\u{529b}\u{00e9}" {
            return Err("IME composition commit lost Unicode".into());
        }
        let mut shapes = Vec::new();
        for (x, y, expected) in [
            (40., 70., CursorIcon::Text),
            (40., 125., CursorIcon::Pointer),
            (200., 125., CursorIcon::Grab),
        ] {
            self.cursor_position = slint::LogicalPosition::new(x, y);
            self.root.window().dispatch_event(UiEvent::PointerMoved {
                position: self.cursor_position,
            });
            let cursor = self.cursor().ok_or("proof pointer outside UI controls")?;
            if cursor != expected {
                return Err(format!("UI requested {cursor:?}, expected {expected:?}"));
            }
            self.adapter.window.set_cursor(cursor);
            shapes.push(format!("{cursor:?}"));
        }
        self.root.window().dispatch_event(UiEvent::PointerPressed {
            position: self.cursor_position,
            button: slint::platform::PointerEventButton::Left,
        });
        // Cursor bindings are sampled during pointer traversal. Exercise an
        // actual drag motion after the press changes TouchArea.pressed.
        self.root.window().dispatch_event(UiEvent::PointerMoved {
            position: self.cursor_position,
        });
        if self.adapter.cursor.get() != CursorIcon::Grabbing {
            return Err("pressed UI drag cursor missing".into());
        }
        shapes.push("Grabbing".to_string());
        self.adapter.window.set_cursor(CursorIcon::Grabbing);
        self.root.window().dispatch_event(UiEvent::PointerReleased {
            position: self.cursor_position,
            button: slint::platform::PointerEventButton::Left,
        });
        self.cursor_position = slint::LogicalPosition::new(40., 125.);
        self.root.window().dispatch_event(UiEvent::PointerMoved {
            position: self.cursor_position,
        });
        self.adapter.window.set_cursor(self.adapter.cursor.get());
        let report = serde_json::json!({"imeText":self.root.get_draft().as_str(),"imeRequests":self.adapter.ime_requests.get(),"cursorRequests":self.adapter.cursor_requests.get(),"cursorShapes":shapes,"cursor":format!("{:?}",self.adapter.cursor.get()),"sharedContext":self.context.is_current(),"uiFrames":self.frames.get(),"compositedFrames":self.composited_frames.get()});
        if self.adapter.ime_requests.get() == 0 || self.adapter.cursor.get() != CursorIcon::Pointer
        {
            return Err(format!("UI platform hooks not exercised: {report}"));
        }
        self.root.invoke_release_editor();
        self.adapter.screens_want_ime(true);
        Ok(report)
    }
}
/// The pointer left the window. A held button keeps it (the system still reports its moves and its
/// release), so a scroll bar or slider dragged past the window's edge stays in hand.
pub(super) fn pointer_left(ui: &slint::Window, held: u8) {
    if held == 0 {
        ui.dispatch_event(UiEvent::PointerExited);
    }
}
/// The window lost the focus: the release of a held button may go to another window, so a drag
/// ends here.
pub(super) fn focus_lost(ui: &slint::Window, held: &mut u8) {
    if std::mem::take(held) != 0 {
        ui.dispatch_event(UiEvent::PointerExited);
    }
}
fn key_text(key: &WinitKey) -> Option<slint::SharedString> {
    use slint::platform::Key as K;
    Some(match key {
        WinitKey::Character(s) => s.as_str().into(),
        WinitKey::Named(k) => match k {
            NamedKey::Backspace => K::Backspace.into(),
            NamedKey::Delete => K::Delete.into(),
            NamedKey::Enter => K::Return.into(),
            NamedKey::Tab => K::Tab.into(),
            NamedKey::Escape => K::Escape.into(),
            NamedKey::ArrowLeft => K::LeftArrow.into(),
            NamedKey::ArrowRight => K::RightArrow.into(),
            NamedKey::ArrowUp => K::UpArrow.into(),
            NamedKey::ArrowDown => K::DownArrow.into(),
            NamedKey::Home => K::Home.into(),
            NamedKey::End => K::End.into(),
            NamedKey::Shift => K::Shift.into(),
            NamedKey::Control => K::Control.into(),
            NamedKey::Alt => K::Alt.into(),
            NamedKey::Super => K::Meta.into(),
            NamedKey::AltGraph => K::AltGr.into(),
            NamedKey::PageUp => K::PageUp.into(),
            NamedKey::PageDown => K::PageDown.into(),
            NamedKey::Insert => K::Insert.into(),
            NamedKey::Space => " ".into(),
            _ => return None,
        },
        _ => return None,
    })
}
fn is_modifier(key: &WinitKey) -> bool {
    matches!(
        key,
        WinitKey::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::Super
                | NamedKey::AltGraph
        )
    )
}

/// What a notice says in the player's language; a mod's names stay as their author wrote them.
fn notice_text(popup: &PopupState) -> String {
    match popup {
        PopupState::NamedNotice { message, names } if message.is_empty() => names.clone(),
        PopupState::NamedNotice { message, names } => format!("{}\n{names}", super::text_language::told(message)),
        PopupState::Notice { message } => super::text_language::told(message),
        _ => String::new(),
    }
}

/// The shell's state in one line for `BFE_UI_TRACE`: the screen stack, the popup, the
/// Instant Action page, the open dialogs and the action waiting for the client.
fn ui_state(shell: &ShellHost) -> String {
    use bfe_online::browser::ServerBrowserService;
    let app = &shell.app;
    let popup = match &app.popup {
        None => "-",
        Some(bfe_shell::screens::PopupState::Notice { .. } | bfe_shell::screens::PopupState::NamedNotice { .. }) => "notice",
        Some(bfe_shell::screens::PopupState::ConfirmExit { .. }) => "confirm-exit",
        Some(bfe_shell::screens::PopupState::OnlineNotice { .. }) => "online-notice",
        Some(bfe_shell::screens::PopupState::HostClosePrompt { .. }) => "host-close",
        Some(bfe_shell::screens::PopupState::Choice { kind, .. }) => kind.as_str(),
    };
    let message = match &app.popup {
        Some(bfe_shell::screens::PopupState::Notice { message }) => message.lines().next().unwrap_or(""),
        Some(bfe_shell::screens::PopupState::NamedNotice { message, names }) => message.lines().chain(names.lines()).next().unwrap_or(""),
        _ => "",
    };
    let settings: Vec<String> = app.ia_setup.settings.iter().map(|(id, v)| format!("{id}:{v}")).collect();
    let browser = &shell.browser;
    let filters = browser.filters();
    let sort = browser.sort_spec();
    format!(
        "stack={:?} popup={popup} message={message:?} ia-page={:?} ia-game={} ia-map={} ia-entries={} ia-random={} \
         ia-error={:?} ia-settings=[{}] mp-selected={:?} mp-source={:?} mp-rows={} mp-sort={:?}:{} \
         mp-filters=[name:{:?},map:{},era:{},ping:{:?},full:{},empty:{}] password={} profile={} discord={} options={} \
         theme={}",
        app.stack,
        app.ia_setup.page,
        app.ia_setup.picker.family.as_str(),
        app.ia_setup.picker.map,
        app.ia_entries.len(),
        app.ia_random,
        app.ia_setup.error.as_deref().unwrap_or(""),
        settings.join(","),
        browser.selected().map_or("", |s| s.id.as_str()),
        browser.source(),
        browser.rows().len(),
        sort.column,
        sort.dir,
        filters.name,
        filters.map,
        filters.era,
        filters.ping,
        filters.hide_full,
        filters.hide_empty,
        app.password_prompt.is_some(),
        app.profile.editing,
        shell.page.discord_offer,
        shell.options_ctrl.stack.screens.last().map_or("-", |s| s.id.as_str()),
        app.settings.menu_theme,
    )
}

#[cfg(test)]
mod ime_tests {
    use super::ImeGate;

    #[test]
    fn a_battles_input_method_follows_its_screens_from_the_first_frame() {
        // One journey through the gate the adapter itself applies: shell asks,
        // battle syncs of (live play, in a battle, chat open or a text field),
        // and whether keys may reach the input method at each step. The pointer
        // grab's success plays no part: live play is the battle wanting the
        // pointer, so a lock the compositor refuses still rests it.
        let mut gate = ImeGate::SHELL;
        gate.screens_want(true);
        assert!(gate.allowed(), "profile field in the shell");
        gate.sync(true, true, false);
        assert!(!gate.allowed(), "first frame of the battle, grab not yet granted");
        assert!(!gate.allowed(), "grab refused, keys are still the game's");
        gate.screens_want(true);
        assert!(!gate.allowed(), "a leftover ask from the menus does not wake it in play");
        gate.sync(false, true, true);
        assert!(gate.allowed(), "chat open for a message");
        gate.sync(true, true, false);
        assert!(!gate.allowed(), "chat closed, play resumes");
        gate.sync(false, true, false);
        assert!(!gate.allowed(), "paused with no field focused: the menu keys are the game's");
        gate.sync(false, true, true);
        assert!(gate.allowed(), "report text field focused in the pause");
        gate.sync(false, true, false);
        gate.screens_want(false);
        assert!(!gate.allowed(), "field unfocused again");
        assert!(!gate.allowed(), "spawn screen and the wait for a wave take no text");
        gate.sync(false, true, false);
        assert!(!gate.allowed(), "scoreboard: T for chat is a raw key, not text");
        gate.sync(true, true, false);
        assert!(!gate.allowed(), "spawned again");
        gate.sync(false, true, false);
        assert!(!gate.allowed(), "focus lost mid-battle");
        gate.sync(true, true, false);
        assert!(!gate.allowed(), "focus regained, before the replayed presses land");
        gate.sync(false, false, false);
        gate.screens_want(true);
        assert!(gate.allowed(), "back in the shell, its fields ask again");
        gate.screens_want(false);
        assert!(!gate.allowed(), "shell field unfocused");
    }
}

#[cfg(test)]
mod profile_tests {
    #[test]
    fn wording_only_translates_an_automatic_player_name() {
        crate::app::text_language::in_german(|| {
            use bfe_shell::profile::ProfileState;
            let mut profile = ProfileState::default();
            let display = |p: &ProfileState| super::menu_row_label(p, "player", &p.name);
            assert_eq!(display(&profile).as_str(), "SPIELER 1");
            for name in ["SPACE", "Player 1", "A. {victim} died", "PLAYER 1"] {
                profile.begin_edit("");
                profile.draft = name.into();
                assert_eq!(profile.submit(), name);
                assert_eq!(display(&profile).as_str(), name);
            }
            profile.delete_profile();
            assert_eq!(display(&profile).as_str(), "SPIELER 1");
        });
    }
}
