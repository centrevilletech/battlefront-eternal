# Slint Screen Port Pattern (`rust/bfe-ui`)

Every menu, setup, server browser and battle screen follows the single pattern established by `main.slint`.

## 1. Where a Screen Lives
- Screen `.slint` files live under `rust/bfe-ui/ui/screens/<group>.slint` (for example `rust/bfe-ui/ui/screens/main.slint`) and are re-exported from `rust/bfe-ui/ui/gallery.slint` and `rust/bfe-client/ui/overlay.slint`.
- With the `game` feature, `rust/bfe-ui/build.rs` compiles the client overlay and the shared screens together. This keeps one `Theme` and one set of font registrations. Standalone builds of `bfe-ui` compile the gallery.
- **Component & Token Rule**: Screens may only compose `bfe-ui` components (`ScreenFrame`, `PageBrand`, `Wordmark`, `PageTitle`, `PageText`, `PageButton`, `PageTab`, `TabStrip`, `PageList`, `PageListRow`, `PageScroll`, `ScrollThumb`, `OptionRow`, `OptionArrow`, `PageToggle`, `InputField`, `SelectField`, `PageSlider`, `PopupBox`, `PageDialog`, `OfferDialog`, `MovieLayer`, `BackdropMovies`, `PreviewFrame`) and `Theme` tokens (`Theme.menu-theme`, `Theme.bfe-*`). Never hardcode colors, gradients, or font names inside a screen file.

## 2. How the Rust Model Feeds It
- Existing Rust state machines (`ShellApp` in `bfe-shell`, `OptionsController` in `bfe-interface`, `FirstRun` / `ImportWork` in `bfe-client`, and `BattleController` in `bfe-client`) remain the single source of truth.
- `SlintHost::sync_shell` in `rust/bfe-client/src/app/slint_ui.rs` (or a per-screen helper module `rust/bfe-client/src/app/slint_<group>.rs` reading/writing an exported `<Group>Model` global) projects the active Rust model into Slint properties on each frame and after each input event:
  - `Theme.menu-theme` and `theme-index` sync from `shell.app.settings.menu_theme` (`"bf1"`, `"bf2"`, `"eternal"`).
  - Screen visibility (`active-screen`) and modal flags (`profile-editing`, `discord-offer-open`, `steam-offer-open`, `popup-open`) gate which Slint subtree is instantiated.
  - Row lists (`ModelRc<MenuRowItem>`) and selection indices (`selected-row`, `*-selected-button`) bind directly from `ShellApp`. **Important**: Cache the previous `Vec<...>` in Rust and only call `set_rows(ModelRc::new(VecModel::from(...)))` when the slice contents change; replacing a `ModelRc` on every `PointerPressed` event tears down Slint `for` repeaters mid-click and drops `clicked` callbacks.
- Callbacks emitted by Slint push typed `UiAction` variants into `SlintHost::actions`, which `SlintHost::drain_actions` applies back onto `ShellHost` / `ShellApp` / `AppSettingsStore`.

### List models stay alive
A `for` repeater destroys and rebuilds every delegate when its model is replaced or reset, and each delegate's hover, press in progress, double click timer and text cursor go with it. The screens are projected every frame, so a list model rebuilt on each projection gives rows and dropdown options that cannot be clicked at human speed.
- Keep one `Rc<VecModel<T>>` per list for the life of the screen and hand it to the screen once.
- Bring it up to date with `sync_rows` (`rust/bfe-client/src/app/slint_models.rs`): it rewrites only the rows that differ and appends or trims at the tail, without a reset.
- Check a ported list with real input at human timing (press, hold 150 ms, release; two clicks 250 ms apart): a press and release inside one frame hides this fault.

## 3. Input, Focus, Escape, and Sounds
- **Pointer Hit-Testing**: `GameUi.controls-at(x, y)` returns `true` whenever a visible Slint screen, modal, or dropdown contains the cursor. `SlintHost::event` consumes pointer presses, releases, and wheel scrolling over active Slint controls while leaving 3D combat mouselook (`pointer_locked == true`) untouched.
- **Keyboard & Focus**:
  - When a Slint `InputField` is active (`GameUi.text-focused == true`, e.g., `ProfileModal`), `SlintHost::event` routes key presses, modifiers, clipboard shortcuts, and `WindowEvent::Ime` (`Preedit` / `Commit`) to Slint's `TextInput`.
  - `Escape` during modal editing is allowed to fall through (or invoke `cancelled`) so `ShellHost::handle_key_with_shift` cancels the active dialog cleanly.
  - Non-text menu navigation (`ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Tab`, `Enter`, `Escape`) routes through `ShellHost::handle_key_with_shift` onto `ShellApp`, whose updated cursor/selection is immediately synced back to Slint via `sync_shell`.
- **Sounds**: `SlintHost::new` wires `Theme.on_sound_requested` to `ShellApp.sound_queue` (`MenuSound::Select -> "shell_select_change"`, `Accept -> "shell_menu_accept"`, `Back -> "shell_menu_cancel"`, `Error -> "shell_menu_error"`), deduplicating against cues already queued by `ShellApp` in the same step and flushing through `SharedAudioRouter`.

## 4. Backdrop Movies, Blur, and 3D Underlays
- `ShellHost::step_and_draw` decodes and uploads the left/right backdrop movies (`MovieTexture`), vertical look wash, elliptical center scrim, and scanline pattern into `shell.canvas.framebuffer`.
- `GameUi` in `rust/bfe-client/ui/overlay.slint` separates the base screen + `THEME` picker (`base-layer`, `render-pass == 1`) from modal/popup dialogs and their dimmed backdrop (`modal-layer`, `render-pass == 2`).
- When no modal is open (`render-pass == 0`), `SlintHost::render` blits `shell.canvas.framebuffer` into window framebuffer `0` inside `RenderingState::BeforeRendering`, renders the Slint tree over it, and blits the composited result back into `shell.canvas.framebuffer`.
- When a modal or popup is open (`ui.modal_open()`), `StandaloneWindowApp` renders in two passes on the shared GL context: Pass 1 (`ui.render_pass(fb, sz, 1)`) composites `base-layer` (including the wordmark, menu rows, `THEME` picker, and version text) over the movie backdrop and blits back into `shell.canvas.framebuffer`; `shell.apply_modal_blur()` runs `PageBlur::apply(..., 4.0)` over `shell.canvas.framebuffer`; Pass 2 (`ui.render_pass(fb, sz, 2)`) composites `modal-layer` (`Theme.dialog-backdrop` / `Theme.popup-backdrop` dim + sharp dialog box) over the blurred framebuffer and swaps.
- For sub-rect movies or 3D previews inside a screen (such as the Instant Action / Server Browser map flyover or spawn turntable), either leave a transparent viewport cutout over the native quad or bind the GL texture via `slint::BorrowedOpenGLTextureBuilder`.

## 5. Checking a Screen
- Run the release binary at `1280x720` on X11 and on native Wayland at scale 2, in all three looks (`eternal`, `bf1`, `bf2`), and drive real input across the screen's states (idle, hover, pressed, focus); compare the frames with the screen's design and with the Classic numbers in `rust/bfe-interface` (`theme`).

## 6. Moving Between Screens
- Every change of menu screen is a move, animated as the earlier Electron menus animated it: the screen being left stays drawn while its title rises and fades, its rows slide out (the chosen row swells and brightens first) and its bottom buttons sink; the new screen's title drops in as its letters close up and come into focus, its rows slide in one after another, a body that is not a column of rows scales up from 0.97, option rows follow it, and its bottom buttons rise. Forward moves come from the right, moves back from the left. The big logo flies between the main menu's middle and the corner. Popups pop up from 0.94 of their size. Timings: `rust/bfe-shell/src/transition.rs`.
- The screen manager owns the timeline: `bfe_shell::transition::ScreenMotion` is told the screen shown on every frame (`transition::shown` maps the shell's stack; popups and dialogs are not moves) and times the move by wall clock, so it looks the same at any frame rate and after a long frame. `rust/bfe-client/src/app/slint_motion.rs` publishes it into the `Motion` global (`rust/bfe-ui/ui/motion.slint`) on the frames of a move only.
- The shared components move themselves (`PageTitle`, menu `PageButton` rows, `ScreenFrame` body and bottom buttons, `OptionRow`, `Wordmark`/`PageBrand`, corner `PageText`, `PopupBox`): each remembers the move it was made in, so what a new screen makes enters, what the screen being left made leaves, and older elements stay still. **A screen built from them needs nothing of its own.** An element made after a move's entrance has ended (a list row that arrives later) appears as it is.
- Adding a screen: map its `ScreenId` in `transition::shown` (a key for moves, and the name of the drawing that shows it), and show it in `GameUi` with `if root.shows("<name>")` so it stays drawn while it leaves. A screen fed through `GameUi`'s own properties gets a frozen copy for its exit (as `leaving-rows`); a screen fed through its own global keeps the values it had, since only the screen shown is projected.
- A panel inside a screen (the option hub and its pages) moves as a screen does when its key is part of the move's key (`slint_motion.rs` `options_page()`): its new parts enter by themselves. For the old panel's exit, the screen keeps it while `Motion.leaving-panel` names it, shows what it showed, and marks its parts `motion-leaving` (`OptionsHubBody`, `ScreenFrame.title-leaving`); its own models are not emptied meanwhile.
- Popups (`PopupBox`) pop up and go: `GameUi` keeps a closing popup drawn while `popup-closing` (answering nothing), and the blur behind it comes and goes with it. The pause menu over a battle comes up and leaves the same way, on a timeline of its own.
- A screen that is slow to make is made ahead, hidden, while the menu it is reached from is idle (`prepared-screen`, `made()` in `GameUi`; the choice is in `slint_motion.rs`), and drawn once invisibly so its first shown frame is cheap. It carries the next move's number, so it still enters.
- Fading: an `opacity` on an element with children draws it through a layer of its own every frame, which a software renderer pays dearly for; moving components fade their own shapes instead (`Surface.fade`).
- Diagnostics: `BFE_MENU_MOTION_TRACE=1` prints one line per move with its frame lengths; `BFE_MENU_MOTION=off` changes screens at once, for comparing frame times.
