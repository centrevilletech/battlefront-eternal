//! Lay out the game menus without a display and hit-test the same controls a stick pointer uses.
use super::super::slint_ui::{configure, IaModel, MpModel, ReplayEntryItem, Theme};
use super::*;
use i_slint_core::{renderer::RendererSealed, window::WindowInner};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use std::{cell::Cell, rc::Weak};

/// Measures text with the bundled fonts and draws nothing.
#[derive(Default)]
struct Measure(RefCell<Option<Weak<dyn WindowAdapter>>>);

impl RendererSealed for Measure {
    fn set_window_adapter(&self, adapter: &Rc<dyn WindowAdapter>) {
        *self.0.borrow_mut() = Some(Rc::downgrade(adapter));
    }
    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.0.borrow().as_ref()?.upgrade()
    }
    fn supports_transformations(&self) -> bool {
        true
    }
}

struct Screen {
    window: slint::Window,
    renderer: Measure,
    size: Cell<slint::PhysicalSize>,
}

impl WindowAdapter for Screen {
    fn window(&self) -> &slint::Window {
        &self.window
    }
    fn renderer(&self) -> &dyn platform::Renderer {
        &self.renderer
    }
    fn size(&self) -> slint::PhysicalSize {
        self.size.get()
    }
}

struct Host;

// Slint installs one platform per thread. Hand it a fresh window for
// each menu, including when a single thread runs multiple cases.
thread_local! {
    static NEXT_SCREEN: Cell<Option<Rc<Screen>>> = {
        platform::set_platform(Box::new(Host)).unwrap();
        Cell::new(None)
    };
}

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT_SCREEN.take().expect("test menu has a screen"))
    }
}

struct Menu {
    root: GameUi,
    screen: Rc<Screen>,
    models: OptionsModels,
}

impl Menu {
    fn new() -> Self {
        let screen = Rc::new_cyclic(|weak: &Weak<Screen>| Screen {
            window: slint::Window::new(weak.clone()),
            renderer: Measure::default(),
            size: Cell::new(slint::PhysicalSize::new(1280, 720)),
        });
        NEXT_SCREEN.with(|next| next.set(Some(screen.clone())));
        let root = GameUi::new().unwrap();
        configure(&root, |_| {});
        let models = OptionsModels::install(&root);
        root.set_shell_visible(true);
        root.set_active_screen("options".into());
        let model = root.global::<OptionsModel>();
        model.set_subscreen("options".into());
        model.set_middle_label("RESET TO DEFAULTS".into());
        Self {
            root,
            screen,
            models,
        }
    }

    /// Resolve changes to repeaters, layout and scroll position without drawing.
    fn settle(&self) {
        for _ in 0..6 {
            WindowInner::from_pub(self.root.window()).ensure_tree_instantiated();
            platform::update_timers_and_animations();
        }
    }

    fn resize(&self, size: [u32; 2], scale: f32) {
        self.screen
            .size
            .set(slint::PhysicalSize::new(size[0], size[1]));
        self.root.global::<Theme>().set_scale_factor(scale);
        self.root
            .window()
            .dispatch_event(WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        self.root.window().dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(size[0] as f32 / scale, size[1] as f32 / scale),
        });
        self.settle();
    }

    fn page(&self, id: &str, rows: usize, bindings: usize) {
        let options: Vec<_> = (0..rows)
            .map(|i| OptionsRowItem {
                label: format!("OPTION {i}").into(),
                kind: SlintOptionKind::Choice,
                ..Default::default()
            })
            .collect();
        let entries: Vec<_> = (0..bindings)
            .map(|i| BindingRow {
                cells: vec![format!("COMMAND {i}").into(), "A".into()],
                disabled: false,
            })
            .collect();
        let tabs: Vec<_> = ["infantry", "vehicle", "starfighter", "jedi", "turret", "utility"]
            .map(|id| OptionsTabItem {
                id: id.into(),
                label: if id == "utility" { "UTILITIES".into() } else { id.to_uppercase().into() },
            })
            .into();
        let model = self.root.global::<OptionsModel>();
        model.set_subscreen(id.into());
        model.set_has_bindings(bindings > 0);
        sync_rows(&self.models.option_rows, &options);
        sync_rows(&self.models.tabs, &tabs);
        sync_binding_entries(&self.models.binding_entries, &entries);
    }

    /// The panel's top and bottom, and where the bottom buttons start.
    fn panel(&self) -> [f32; 3] {
        let (model, theme) = (
            self.root.global::<OptionsModel>(),
            self.root.global::<Theme>(),
        );
        let top = model.get_body_top() + model.get_panel_y();
        let foot = theme.get_viewport_height()
            - theme.get_footer_bottom()
            - theme.get_button_small_height();
        [top, top + model.get_panel_height(), foot]
    }

    fn click(&self, x: f32, y: f32) {
        let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Left);
        self.root
            .window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        self.root
            .window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        self.root
            .window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        self.settle();
    }
}

#[test]
fn option_pages_keep_clear_of_the_bottom_buttons_from_their_first_frame() {
    let menu = Menu::new();
    let model = menu.root.global::<OptionsModel>();
    for (size, scale) in [
        ([1280, 800], 1.),
        ([1280, 800], 1.25),
        ([1280, 720], 1.),
        ([1280, 720], 1.125),
        ([960, 720], 1.),
        ([1920, 1080], 1.),
        ([2560, 1440], 4. / 3.),
        // Below the smallest menu size, as a small desktop window can still be.
        ([1280, 800], 2.),
    ] {
        for look in ["bf1", "bf2", "eternal"] {
            menu.root.global::<Theme>().set_menu_theme(look.into());
            menu.page("options", 0, 0);
            menu.resize(size, scale);
            for (id, rows, bindings) in [
                ("options-video", 40, 0),
                ("options-game", 4, 0),
                ("options-controls", 3, 34),
                ("options-controls", 1, 18),
                ("options-controls", 1, 3),
            ] {
                let place = format!("{id} with {rows} rows at {size:?} / {scale} in {look}");
                menu.page(id, rows, bindings);
                // Known before the page itself is made: the blur under it is right in its first frame.
                let first = menu.panel();
                menu.settle();
                let [top, bottom, foot] = menu.panel();
                assert!(
                    first
                        .iter()
                        .zip([top, bottom, foot])
                        .all(|(a, b)| (a - b).abs() < 0.5),
                    "{place}: moved"
                );
                assert!(
                    top > 0. && bottom > top && bottom < foot,
                    "{place}: {top}..{bottom}, buttons at {foot}"
                );
                if bindings > 0 {
                    assert!(
                        model.get_visible_bindings() >= 5,
                        "{place}: {} bindings",
                        model.get_visible_bindings()
                    );
                }
            }
        }
    }
}

#[test]
fn docking_returns_the_top_row_to_view_when_the_whole_page_fits() {
    let menu = Menu::new();
    let model = menu.root.global::<OptionsModel>();
    let clicked = Rc::new(Cell::new(-1));
    let hit = clicked.clone();
    model.on_option_activated(move |i| hit.set(i));
    menu.resize([1280, 800], 1.25);
    menu.page("options-game", 13, 0);
    model.set_selected_option(12);
    menu.settle();
    assert!(model.get_visible_options() < 13);
    menu.resize([1920, 1080], 1.);
    assert!(model.get_visible_options() >= 13);
    let y = menu.panel()[0]
        + model.get_panel_pad_y()
        + menu.root.global::<Theme>().get_option_height() / 2.;
    menu.click(540., y);
    assert_eq!(clicked.get(), 0);
}

#[test]
fn the_last_controls_tab_is_reachable_with_long_labels_and_large_text() {
    let menu = Menu::new();
    let model = menu.root.global::<OptionsModel>();
    let clicked = Rc::new(Cell::new(-1));
    let hit = clicked.clone();
    model.on_tab_selected(move |i| hit.set(i));
    let french = ["INFANTERIE", "VÉHICULE", "CHASSEUR STELLAIRE", "JEDI", "TOURELLE", "OUTILS"];
    let german = ["INFANTERIE", "FAHRZEUG", "RAUMJÄGER", "JEDI", "GESCHÜTZTURM", "EXTRAS"];
    for (size, scale, labels, look) in [([1280, 800], 1.), ([1280, 800], 2.), ([1280, 720], 1.125), ([960, 720], 1.)]
        .into_iter()
        .flat_map(|(size, scale)| [french, german].map(|labels| (size, scale, labels)))
        .flat_map(|(size, scale, labels)| ["bf1", "bf2", "eternal"].map(|look| (size, scale, labels, look)))
    {
        menu.root.global::<Theme>().set_menu_theme(look.into());
        menu.resize(size, scale);
        menu.page("options-controls", 1, 3);
        sync_rows(&menu.models.tabs, &labels.map(|label| OptionsTabItem {
            id: label.into(),
            label: label.into(),
        }));
        menu.settle();
        let y = menu.panel()[0] + model.get_panel_pad_y() + 24.;
        clicked.set(-1);
        for x in (0..(size[0] as f32 / scale) as usize).step_by(10) {
            menu.click(x as f32, y);
            if clicked.get() == 5 {
                break;
            }
        }
        assert_eq!(clicked.get(), 5, "last reachable tab at {size:?} / {scale} in {look}");
    }
}

#[test]
fn every_binding_can_be_reached_where_the_page_scrolls_as_one() {
    let menu = Menu::new();
    let model = menu.root.global::<OptionsModel>();
    let clicked = Rc::new(Cell::new((-1, -1)));
    let (option, binding) = (clicked.clone(), clicked.clone());
    model.on_option_activated(move |i| option.set((i, option.get().1)));
    model.on_binding_selected(move |i| binding.set((binding.get().0, i)));
    menu.resize([1280, 800], 2.);
    menu.page("options-controls", 3, 34);
    menu.settle();
    let theme = menu.root.global::<Theme>();
    let row = theme.get_list_row_height();

    // The pad moves down to the last binding: it stands at the panel's bottom.
    theme.set_keyboard_nav(true);
    model.set_options_focused(false);
    model.set_bindings_focused(true);
    model.set_selected_binding(33);
    menu.settle();
    menu.click(
        320.,
        menu.panel()[1] - model.get_panel_pad_y() - 4. - row / 2.,
    );
    assert_eq!(clicked.get().1, 33);

    // And back up to the first option, under the tabs.
    theme.set_keyboard_nav(true);
    model.set_bindings_focused(false);
    model.set_options_focused(true);
    menu.settle();
    let under_tabs =
        menu.panel()[0] + model.get_panel_pad_y() + 49. + theme.get_viewport_height() / 100.;
    menu.click(120., under_tabs + theme.get_option_height() / 2.);
    assert_eq!(clicked.get().0, 0);
}

#[test]
fn page_down_moves_by_the_rows_in_view() {
    let mut page = bfe_interface::option_pages::controls_page(
        &Default::default(),
        &Default::default(),
        "infantry",
    );
    set_visible_rows(&mut page, 3, 7);
    let Some(Widget::List(list)) = page.widgets.iter().find(|w| matches!(w, Widget::List(_)))
    else {
        panic!()
    };
    assert_eq!(list.shown, 7);
    // The rows above the bindings never scroll by pages.
    let Some(Widget::Options(opts)) = page
        .widgets
        .iter()
        .find(|w| matches!(w, Widget::Options(_)))
    else {
        panic!()
    };
    assert_ne!(opts.shown, 3);
}

#[test]
fn only_the_automatic_resolution_is_split_for_translation() {
    fn translate(text: &str) -> &str {
        match text {
            "AUTOMATIC" => "AUTOMATIQUE",
            "WGPU VULKAN (EXPERIMENTAL)" => "WHOLE LABEL",
            _ => panic!("unexpected translation key {text}"),
        }
    }
    assert_eq!(
        value_caption("AUTOMATIC (1280x800)", translate),
        "AUTOMATIQUE (1280x800)"
    );
    assert_eq!(value_caption("AUTOMATIC", translate), "AUTOMATIQUE");
    assert_eq!(
        value_caption("WGPU VULKAN (EXPERIMENTAL)", translate),
        "WHOLE LABEL"
    );
}

#[test]
fn the_deck_pointer_reaches_the_selected_map_and_the_end_of_the_filter_list() {
    let menu = Menu::new();
    menu.resize([1280, 800], 1.25);
    let theme = menu.root.global::<Theme>();
    theme.set_keyboard_nav(true);
    let selected = Rc::new(Cell::new(-1));

    // Start Instant Action with a selection below the fold. The last map
    // should be visible at the bottom of the left list without a first key.
    menu.root.set_active_screen("ia".into());
    let ia = menu.root.global::<IaModel>();
    let maps = (0..24).map(|_| ListEntry::default()).collect::<Vec<_>>();
    ia.set_setup_maps(Rc::new(slint::VecModel::from(maps)).into());
    ia.set_setup_map_index(23);
    ia.set_setup_page_index(-1);
    let hit = selected.clone();
    ia.on_setup_map_selected(move |index| hit.set(index));
    menu.settle();
    menu.click(225., 400.);
    assert_eq!(selected.get(), 23);

    // Open two neighbouring filters by pointer, then step down the second
    // one with the pad. Only that popup should receive the click.
    menu.root.set_active_screen("mp".into());
    let mp = menu.root.global::<MpModel>();
    mp.set_browser_active(true);
    mp.set_mods_filter_shown(true);
    let maps = (0..26)
        .map(|i| slint::format!("Map {i}"))
        .collect::<Vec<_>>();
    mp.set_map_options(Rc::new(slint::VecModel::from(maps)).into());
    let hit = selected.clone();
    mp.on_map_selected(move |index| hit.set(index));
    menu.settle();
    menu.click(415., 190.);
    assert!(mp.get_era_open());
    menu.click(100., 190.);
    assert!(!mp.get_era_open() && mp.get_map_open());
    mp.set_map_index(25);
    menu.settle();
    menu.click(100., 500.);
    assert_eq!(selected.get(), 25);
    assert!(!mp.get_map_open());
}

#[test]
fn the_server_table_keeps_whole_rows_and_follows_the_pad_after_resizing() {
    use super::super::slint_ui::BrowserRowItem;

    let menu = Menu::new();
    menu.resize([1280, 800], 1.25);
    menu.root.set_active_screen("mp".into());
    let theme = menu.root.global::<Theme>();
    theme.set_keyboard_nav(true);
    let mp = menu.root.global::<MpModel>();
    mp.set_browser_active(true);
    mp.set_mods_filter_shown(true);
    let rows = vec![BrowserRowItem::default(); 22];
    mp.set_server_rows(Rc::new(slint::VecModel::from(rows)).into());
    mp.set_selected_row_index(20);
    let picked = Rc::new(Cell::new(-1));
    let hit = picked.clone();
    mp.on_row_selected(move |index| hit.set(index));
    menu.settle();
    menu.click(180., 355.);
    assert_eq!(picked.get(), 20);

    // Sorting can move the selection while the pointer is browsing the
    // bottom of the list. Resizing alone should not jump to the first row.
    theme.set_keyboard_nav(false);
    mp.set_selected_row_index(0);
    menu.resize([1600, 900], 1.25);
    menu.click(180., 280.);
    assert!(picked.get() > 0);
    theme.set_keyboard_nav(true);
    menu.settle();
    menu.click(180., 280.);
    assert_eq!(picked.get(), 0);
    // Five full rows fit. The bottom edge must not hit a sliver of a sixth.
    menu.click(180., 418.);
    assert_eq!(picked.get(), 4);
}

#[test]
fn host_shoulders_release_both_editors_and_the_game_popup_covers_the_next_column() {
    let menu = Menu::new();
    // Present an active window as the game does before entering Host.
    menu.root.show().unwrap();
    menu.root
        .window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    menu.resize([1280, 800], 1.25);
    menu.root.set_active_screen("host".into());
    let mp = menu.root.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_focus(0);
    menu.settle();
    assert!(mp.get_host_name_focused());
    mp.set_host_focus(2);
    menu.settle();
    assert!(mp.get_host_password_focused() && !mp.get_host_name_focused());
    menu.root.set_theme_picker_open(true);
    menu.settle();
    assert!(!mp.get_host_password_focused());
    menu.root.set_theme_picker_open(false);
    menu.settle();
    assert!(mp.get_host_password_focused());
    mp.set_host_focus(9);
    menu.settle();
    assert!(!mp.get_host_password_focused() && !mp.get_host_name_focused());

    let selected = Rc::new(Cell::new(-1));
    let hit = selected.clone();
    mp.on_host_game_selected(move |index| hit.set(index));
    menu.click(235., 205.);
    assert!(mp.get_host_games_open());
    // The right edge of the second choice lies over the Mode column.
    menu.click(375., 270.);
    assert_eq!(selected.get(), 1);
    assert!(!mp.get_host_games_open());
}

#[test]
fn scenario_editor_releases_the_session_fields_and_returns_to_the_playlist() {
    let menu = Menu::new();
    menu.root.show().unwrap();
    menu.root.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    menu.resize([1280, 800], 1.25);
    menu.root.set_active_screen("host".into());
    let mp = menu.root.global::<MpModel>();
    mp.set_host_active(true);
    mp.set_host_focus(0);
    menu.settle();
    assert!(mp.get_host_name_focused());
    let edit = Rc::new(Cell::new(false));
    let hit = edit.clone();
    mp.on_scenario_edit(move || hit.set(true));
    let saved = Rc::new(Cell::new(None));
    let hit = saved.clone();
    mp.on_scenario_save(move |copy| hit.set(Some(copy)));
    let theme = menu.root.global::<Theme>();
    let foot = theme.get_viewport_height() - theme.get_footer_bottom() - theme.get_button_small_height() / 2.;
    mp.set_host_playlist(Rc::new(slint::VecModel::from(vec![super::super::slint_ui::ListEntry::default()])).into());
    menu.settle();
    menu.click(512., foot);
    assert!(edit.get());
    mp.set_scenario_default("A synthetic map".into());
    mp.set_scenario_name("Field".repeat(8).into());
    mp.set_scenario_battle("BFII · CW · Conquest".into());
    mp.set_scenario_rule("Heroes off".into());
    mp.set_scenario_label("A long label for the preview".into());
    mp.set_host_has_picture(false);
    mp.set_scenario_open(true);
    mp.set_host_focus(14);
    menu.settle();
    assert!(mp.get_scenario_focused() && mp.get_any_input_focused());
    assert!(!mp.get_host_name_focused() && !mp.get_host_password_focused());
    mp.set_host_focus(15);
    menu.settle();
    assert!(mp.get_scenario_focused());
    mp.set_host_focus(16);
    menu.settle();
    assert!(!mp.get_any_input_focused());
    menu.click(512., foot);
    assert_eq!(saved.get(), Some(true));
    menu.click(900., foot);
    assert_eq!(saved.get(), Some(false));
    mp.set_host_focus(6);
    mp.set_scenario_open(false);
    menu.settle();
    assert!(!mp.get_any_input_focused());
}

/// Direct Connection over the server browser, with the shell that owns it. Its edits and
/// clicks reach the shell as the client's own actions do.
struct Direct {
    menu: Menu,
    app: Rc<RefCell<bfe_shell::screens::ShellApp>>,
}

impl Direct {
    fn new() -> Self {
        use bfe_shell::screens::{ScreenId, ShellApp};
        let menu = Menu::new();
        menu.root.show().unwrap();
        menu.root
            .window()
            .dispatch_event(WindowEvent::WindowActiveChanged(true));
        menu.resize([1280, 720], 1.);
        menu.root.set_active_screen("mp".into());
        let mut app = ShellApp::new(bfe_shell::data::ShellData::default(), None);
        app.profile.name = "PLAYER TWO".into();
        app.unlock_gate();
        app.push_screen(ScreenId::Multiplayer);
        app.push_screen(ScreenId::DirectConnect);
        app.direct_connect_draft = "127.0.0.1".into();
        let app = Rc::new(RefCell::new(app));
        let mp = menu.root.global::<MpModel>();
        mp.set_browser_active(true);
        menu.settle();
        let shell = app.clone();
        mp.on_direct_port_edited(move |text| shell.borrow_mut().direct_port_edited(&text));
        let shell = app.clone();
        mp.on_direct_field_focused(move |field| shell.borrow_mut().direct_field = field as usize);
        let shell = app.clone();
        mp.on_direct_submit(move || shell.borrow_mut().submit_direct(false));
        let direct = Self { menu, app };
        direct.next_press();
        direct
    }

    /// What a pad does before each press, with no frame drawn since the last one.
    fn next_press(&self) {
        super::super::slint_mp::project_direct(&self.menu.root, &self.app.borrow());
    }

    fn pad_types(&self) -> bool {
        super::super::slint_mp::pad_types(&self.menu.root, &self.app.borrow())
    }

    fn key(&self, key: &str, shift: bool) {
        assert!(self.app.borrow_mut().direct_key(key, shift));
    }

    fn types(&self, text: impl Into<slint::SharedString>) {
        let text = text.into();
        let window = self.menu.root.window();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn joined(&self) -> Option<Option<u16>> {
        match self.app.borrow_mut().take_action() {
            Some(bfe_shell::screens::ShellAction::LaunchMultiplayer(launch)) => Some(launch.port),
            _ => None,
        }
    }
}

#[test]
fn direct_connection_tries_the_port_it_shows_or_refuses_it() {
    let direct = Direct::new();
    let mp = direct.menu.root.global::<MpModel>();
    assert!(mp.get_direct_addr_focused() && direct.pad_types());

    // A shoulder and a letter in the same poll: the letter goes to the port.
    direct.key("Tab", false);
    direct.next_press();
    assert!(mp.get_direct_port_focused() && !mp.get_direct_addr_focused());
    direct.types("7");
    assert_eq!((mp.get_direct_address().as_str(), mp.get_direct_port().as_str()), ("127.0.0.1", "184517"));

    // Start on a port that is too long: refused, and the box still shows what was typed.
    direct.next_press();
    direct.types(slint::platform::Key::Return);
    assert_eq!(direct.joined(), None);
    assert!(direct.app.borrow().popup.is_some());
    direct.app.borrow_mut().popup = None;
    direct.next_press();
    direct.menu.settle();
    assert_eq!(mp.get_direct_port(), "184517");
    assert!(mp.get_direct_port_focused());

    // Two deletions and a new digit: the port on show is the one that is tried.
    direct.types(slint::platform::Key::Backspace);
    direct.types(slint::platform::Key::Backspace);
    direct.types("9");
    assert_eq!(mp.get_direct_port(), "18459");
    direct.types(slint::platform::Key::Return);
    assert_eq!(direct.joined(), Some(Some(18459)));
}

#[test]
fn quick_presses_in_direct_connection_never_act_on_the_last_control() {
    let direct = Direct::new();
    let mp = direct.menu.root.global::<MpModel>();

    // The left shoulder from the address goes to CANCEL. Start in the same poll is CANCEL's,
    // not the address box's Return.
    direct.key("Tab", true);
    direct.next_press();
    assert!(!mp.get_direct_addr_focused() && !direct.pad_types());
    direct.key("Enter", false);
    direct.next_press();
    assert!(!mp.get_direct_active() && !direct.pad_types());
    assert_eq!(direct.joined(), None);
    assert_eq!(direct.app.borrow().current_screen(), bfe_shell::screens::ScreenId::Multiplayer);

    // A letter right after opening it again goes to the address.
    direct.app.borrow_mut().push_screen(bfe_shell::screens::ScreenId::DirectConnect);
    direct.next_press();
    assert!(mp.get_direct_addr_focused() && direct.pad_types());

    // On every button neither box holds the keys, whichever box was left.
    for (steps, button) in [(2, 2), (1, 3), (1, 4)] {
        for _ in 0..steps {
            direct.key("Tab", false);
            direct.next_press();
        }
        assert_eq!(mp.get_direct_focus(), button);
        assert!(!mp.get_direct_addr_focused() && !mp.get_direct_port_focused() && !direct.pad_types());
    }
}

#[test]
fn a_pad_press_can_change_the_next_desktop_event_before_another_frame() {
    use super::super::slint_mp::{direct_changed, direct_covered};
    let direct = Direct::new();
    let root = &direct.menu.root;
    let mp = root.global::<MpModel>();
    let changed = || direct_changed(root, &direct.app.borrow());
    assert!(!changed());

    // Left shoulder to Cancel, then a keyboard Return without a redraw.
    direct.key("Tab", true);
    assert!(changed());
    direct.next_press();
    assert!(!changed() && !mp.get_direct_addr_focused());
    assert_eq!(mp.get_direct_focus(), 4);
    direct.types(slint::platform::Key::Return);
    assert!(direct.joined().is_none(), "the old address box submitted a connection");

    // A refused Start can also leave an unseen notice in front of a box.
    direct.key("Tab", false);
    direct.next_press();
    direct.app.borrow_mut().direct_port_draft.clear();
    direct.types(slint::platform::Key::Return);
    assert!(changed() && direct.app.borrow().popup.is_some());
    root.set_popup_open(true);
    assert!(direct_covered(root) && !changed());
    direct.app.borrow_mut().popup = None;
    assert!(changed());
}

#[test]
fn a_message_over_direct_connection_has_the_keys_and_gives_the_box_back() {
    use super::super::slint_mp::direct_covered;

    let direct = Direct::new();
    let (root, mp) = (&direct.menu.root, direct.menu.root.global::<MpModel>());
    direct.key("Tab", false);
    direct.next_press();
    assert!(!direct_covered(root));

    // Start on an empty port, then a press before the page has shown the message.
    direct.app.borrow_mut().direct_port_draft.clear();
    direct.types(slint::platform::Key::Return);
    assert!(direct.app.borrow().popup.is_some());
    direct.next_press();
    assert!(!direct.pad_types(), "a button would type behind the message");

    // Once it is up, the keyboard and the input method are the message's as well.
    root.set_popup_open(true);
    direct.menu.settle();
    assert!(direct_covered(root));
    assert!(mp.get_direct_port_focused(), "the box waits under the message");
    direct.app.borrow_mut().popup = None;
    root.set_popup_open(false);
    direct.next_press();
    direct.menu.settle();
    assert!(!direct_covered(root) && mp.get_direct_port_focused() && direct.pad_types());

    // Only Direct Connection gives way here: a message elsewhere is as it was.
    mp.set_direct_active(false);
    root.set_popup_open(true);
    assert!(!direct_covered(root));
}

#[test]
fn a_click_in_direct_connection_moves_the_shells_place_with_it() {
    use super::super::slint_mp::settle_direct;

    let direct = Direct::new();
    let mp = direct.menu.root.global::<MpModel>();
    let theme = direct.menu.root.global::<Theme>();
    let [w, h] = [theme.get_viewport_width(), theme.get_viewport_height()];
    let (left, top) = ((w - 688.) / 2., (h - 257.) / 2.);
    direct.menu.click(left + 600., top + 138.);
    settle_direct(&direct.menu.root);
    assert!(mp.get_direct_port_focused());
    assert_eq!(direct.app.borrow().direct_field, 1);

    // The next shoulder steps on from the box that was clicked.
    direct.key("Tab", false);
    direct.next_press();
    assert_eq!(mp.get_direct_focus(), 2);
    direct.menu.click(left + 200., top + 138.);
    settle_direct(&direct.menu.root);
    assert!(mp.get_direct_addr_focused() && !mp.get_direct_port_focused());
    assert_eq!(direct.app.borrow().direct_field, 0);
}

#[test]
fn bug_report_credit_can_be_enabled_edited_and_withdrawn_with_the_pointer() {
    use super::super::{
        slint_battle::{register_battle_callbacks, BattleUiAction},
        slint_ui::BattleModel,
    };
    use bfe_battle_ui::pause::menu::{BUG_CREDIT, BUG_MESSAGE, BUG_NICKNAME};

    let menu = Menu::new();
    menu.root.show().unwrap();
    menu.root.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    menu.root.set_shell_visible(false);
    menu.root.set_gameplay(true);
    let battle = menu.root.global::<BattleModel>();
    battle.set_pause_open(true);
    battle.set_pause_subscreen("bugreport".into());
    battle.set_bug_text("The turret is silent.".into());
    battle.set_bug_nickname("Pilot".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    register_battle_callbacks(&menu.root, &actions);

    // The open sheet gives the message box the keys from a timer. Let it, then move on to the
    // switch as the menu does, so that a slow run cannot mix that focus in with the clicks.
    let began = std::time::Instant::now();
    while !battle.get_bug_text_focused() {
        assert!(began.elapsed() < std::time::Duration::from_secs(10), "the message box never took the keys");
        std::thread::sleep(std::time::Duration::from_millis(5));
        menu.settle();
    }
    menu.settle();
    assert!(matches!(actions.take().as_slice(), [BattleUiAction::BugFocused(BUG_MESSAGE)]));
    battle.set_bug_focus(BUG_CREDIT as i32);
    menu.settle();
    assert!(!battle.get_bug_text_focused());

    // The checkbox and field share a row below the message at both UI scales.
    for (size, scale, x, y) in [([1280, 720], 1., 274., 349.), ([1280, 800], 1.25, 146., 309.)] {
        menu.resize(size, scale);
        assert!(!battle.get_bug_credit());
        menu.click(x, y);
        assert!(battle.get_bug_credit());
        assert!(matches!(actions.take().as_slice(), [BattleUiAction::BugCredit(true)]));
        battle.set_bug_focus(BUG_CREDIT as i32);
        menu.settle();
        // The switch rests while a report is being sent.
        battle.set_bug_busy(true);
        menu.settle();
        menu.click(x, y);
        assert!(battle.get_bug_credit() && actions.borrow().is_empty());
        battle.set_bug_busy(false);
        menu.settle();
        menu.click(x + 454., y);
        assert!(matches!(actions.take().as_slice(), [BattleUiAction::BugFocused(BUG_NICKNAME)]));
        battle.set_bug_focus(BUG_NICKNAME as i32);
        menu.settle();
        assert!(battle.get_bug_text_focused());
        menu.root.window().dispatch_event(WindowEvent::KeyPressed { text: "Z".into() });
        menu.root.window().dispatch_event(WindowEvent::KeyReleased { text: "Z".into() });
        menu.settle();
        assert!(matches!(actions.take().as_slice(), [BattleUiAction::BugNickname(name)] if name.contains('Z')));
        assert_eq!(battle.get_bug_text(), "The turret is silent.");
        menu.click(x, y);
        battle.set_bug_focus(BUG_CREDIT as i32);
        menu.settle();
        assert!(!battle.get_bug_credit() && !battle.get_bug_text_focused());
        assert!(matches!(actions.take().as_slice(), [BattleUiAction::BugCredit(false)]));
    }
}

#[test]
fn a_pause_theme_preview_only_changes_the_look_on_confirm() {
    use super::super::{gamepad::pause_theme_key, slint_ui::BattleModel};
    use crate::input::controller::PadKey;

    let menu = Menu::new();
    let battle = menu.root.global::<BattleModel>();
    let applied = Rc::new(Cell::new(-1));
    let hit = applied.clone();
    battle.on_pause_theme_changed(move |index| hit.set(index));
    for key in [PadKey::East, PadKey::South] {
        battle.set_theme_index(2);
        battle.set_theme_picker_open(true);
        pause_theme_key(&battle, PadKey::Down);
        assert_eq!(battle.get_theme_index(), 0);
        assert_eq!(applied.get(), -1);
        pause_theme_key(&battle, key);
        assert!(!battle.get_theme_picker_open());
        assert_eq!(applied.get(), if key == PadKey::East { -1 } else { 0 });
    }
}

#[test]
fn browsing_ready_made_lists_only_replaces_the_playlist_on_confirm() {
    use super::super::gamepad::ready_list_key;
    use crate::input::controller::PadKey;

    let menu = Menu::new();
    let ia = menu.root.global::<IaModel>();
    ia.set_setup_ready_options(
        Rc::new(slint::VecModel::from(vec![
            "Choose".into(),
            "First".into(),
            "Second".into(),
        ]))
        .into(),
    );
    let applied = Rc::new(Cell::new(-1));
    let hit = applied.clone();
    ia.on_setup_ready_selected(move |index| hit.set(index));
    for key in [PadKey::East, PadKey::South] {
        ia.set_setup_ready_open(true);
        ready_list_key(&ia, PadKey::Down);
        ready_list_key(&ia, PadKey::Down);
        assert_eq!(ia.get_setup_ready_index(), 2);
        assert_eq!(applied.get(), -1);
        ready_list_key(&ia, key);
        assert!(!ia.get_setup_ready_open());
        assert_eq!(ia.get_setup_ready_index(), 0);
        assert_eq!(applied.get(), if key == PadKey::East { -1 } else { 2 });
    }
}

/// Instant Action's open ready-made lists, more than fit, as the pointer finds them.
struct ReadyLists {
    menu: Menu,
    chosen: Rc<Cell<i32>>,
    x: f32,
    top: f32,
    bottom: f32,
    bar: f32,
}

impl ReadyLists {
    const LAST: i32 = 39;

    fn new() -> Self {
        let menu = Menu::new();
        menu.resize([1280, 800], 1.25);
        menu.root.set_active_screen("ia".into());
        let ia = menu.root.global::<IaModel>();
        ia.set_setup_page_index(-1);
        let names = (0..=Self::LAST)
            .map(|i| slint::format!("List {i}"))
            .collect::<Vec<_>>();
        ia.set_setup_ready_options(Rc::new(slint::VecModel::from(names)).into());
        let chosen = Rc::new(Cell::new(-1));
        let hit = chosen.clone();
        ia.on_setup_ready_selected(move |index| hit.set(index));
        let (x, y) = (820., 250.);
        let mut lists = Self {
            menu,
            chosen,
            x,
            top: y,
            bottom: y,
            bar: x,
        };
        // Each choice closes the list, so every probe opens it afresh at its first row.
        let row = |x, y| {
            lists.open();
            lists.row_at(x, y)
        };
        assert!(row(x, y).is_some(), "no ready-made list at {x}, {y}");
        let reach = |dx: f32, dy: f32| {
            (1..)
                .map(|i| 2. * i as f32)
                .find(|d| row(x + dx * d, y + dy * d).is_none())
                .unwrap()
        };
        let (up, down, right) = (reach(0., -1.), reach(0., 1.), reach(1., 0.));
        lists.top = y - up + 4.;
        lists.bottom = y + down - 4.;
        lists.bar = x + right + 2.;
        lists
    }

    fn open(&self) {
        let ia = self.menu.root.global::<IaModel>();
        ia.set_setup_ready_open(false);
        self.menu.settle();
        ia.set_setup_ready_index(0);
        ia.set_setup_ready_open(true);
        self.menu.settle();
    }

    fn row_at(&self, x: f32, y: f32) -> Option<i32> {
        self.chosen.set(-1);
        self.menu.click(x, y);
        Some(self.chosen.get()).filter(|row| *row >= 0)
    }

    fn send(&self, event: WindowEvent) {
        self.menu.root.window().dispatch_event(event);
        self.menu.settle();
    }

    fn to(&self, x: f32, y: f32) {
        let position = slint::LogicalPosition::new(x, y);
        self.send(WindowEvent::PointerMoved { position });
    }

    /// Takes the thumb to the middle of its track. The list is then halfway.
    fn hold_halfway(&self) {
        let (x, y) = (self.bar, (self.top + self.bottom) / 2.);
        self.to(x, y);
        self.send(WindowEvent::PointerPressed {
            position: slint::LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn release(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerReleased {
            position: slint::LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }
}

#[test]
fn a_scroll_bar_stays_in_hand_outside_the_window_until_its_release_or_a_lost_focus() {
    use super::super::slint_ui::{focus_lost, pointer_left};

    let lists = ReadyLists::new();
    let window = lists.menu.root.window();
    let middle = (lists.top + lists.bottom) / 2.;

    // Out at the side halfway down the track, on down outside, released there and back in.
    lists.open();
    lists.hold_halfway();
    lists.to(1100., middle);
    pointer_left(window, 1);
    lists.to(1100., 900.);
    lists.release(1100., 900.);
    pointer_left(window, 0);
    lists.to(lists.bar, middle);
    assert_eq!(lists.chosen.get(), -1, "the drag chose a list");
    assert_eq!(
        lists.row_at(lists.x, lists.bottom),
        Some(ReadyLists::LAST),
        "the drag ended at the window's edge"
    );

    // The same drag, but another window takes the focus.
    lists.open();
    lists.hold_halfway();
    lists.to(1100., middle);
    let mut held = 1;
    focus_lost(window, &mut held);
    assert_eq!(held, 0);
    lists.to(1100., 900.);
    lists.to(lists.bar, lists.bottom);
    let row = lists.row_at(lists.x, lists.bottom).unwrap();
    assert!(
        row > 9 && row < ReadyLists::LAST - 5,
        "row {row}: the drag outlived the focus"
    );
}

// A finger's drag ends without its release: a cancelled touch, a lost focus, another device or a
// second finger. The setting keeps the last place the finger was.
#[test]
fn a_cancelled_slider_drag_keeps_its_last_value_and_the_next_tap_works() {
    use super::super::{
        slint_ui::focus_lost,
        touch::{claim, Claim},
    };

    let menu = Menu::new();
    menu.resize([1280, 720], 1.);
    menu.page("options-game", 1, 0);
    let slider = OptionsRowItem {
        label: "VOLUME".into(),
        kind: SlintOptionKind::Slider,
        fraction: 0.5,
        ..Default::default()
    };
    sync_rows(&menu.models.option_rows, &[slider]);
    menu.settle();
    let value = Rc::new(Cell::new(-1.));
    let set = value.clone();
    menu.root
        .global::<OptionsModel>()
        .on_option_slider_changed(move |_, v| set.set(v));
    let send = |event| {
        menu.root.window().dispatch_event(event);
        menu.settle();
    };
    let at = slint::LogicalPosition::new;
    let button = PointerEventButton::Left;
    let press = |x, y| {
        send(WindowEvent::PointerMoved { position: at(x, y) });
        send(WindowEvent::PointerPressed {
            position: at(x, y),
            button,
        });
    };
    // The track, found as the pointer finds it: the places a click gives a value strictly inside.
    let mut track = Vec::new();
    for y in (100..600).step_by(12) {
        for x in (400..1270).step_by(20) {
            value.set(-1.);
            menu.click(x as f32, y as f32);
            if value.get() > 0. && value.get() < 1. {
                track.push([x as f32, value.get()]);
            }
        }
        if !track.is_empty() {
            track.insert(0, [y as f32, 0.]);
            break;
        }
    }
    let y = track.remove(0)[0];
    assert!(track.len() > 8, "no slider: {track:?}");
    let (low, high) = (track[1], track[track.len() - 2]);

    // Another pointer's motion, as the window routes it while the finger is down.
    let other = |x: f32, from_pad: bool, held: &mut u8| {
        let motion = winit::event::WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: [f64::from(x), f64::from(y)].into(),
        };
        match claim(&motion, from_pad, *held != 0) {
            Claim::Drop => return,
            Claim::TakeOver => focus_lost(menu.root.window(), held),
            Claim::Nothing => {}
        }
        send(WindowEvent::PointerMoved { position: at(x, y) });
    };
    // Cancelled as it is, after the mouse moved (once to the far end), and by the pad's stick.
    for (moves, from_pad) in [
        (Vec::new(), false),
        (vec![low[0], 0.], false),
        (vec![low[0]], true),
    ] {
        press(low[0], y);
        send(WindowEvent::PointerMoved {
            position: at(high[0], y),
        });
        assert_eq!(value.get(), high[1]);
        let mut held = 1;
        for x in moves {
            other(x, from_pad, &mut held);
            assert_eq!(
                value.get(),
                high[1],
                "another pointer's place, pad {from_pad}"
            );
            assert_eq!(held, u8::from(!from_pad), "only the pad's stick takes over");
        }
        if held != 0 {
            // The finger still has its slider.
            send(WindowEvent::PointerMoved {
                position: at(low[0], y),
            });
            assert_eq!(value.get(), low[1]);
            send(WindowEvent::PointerMoved {
                position: at(high[0], y),
            });
        }
        focus_lost(menu.root.window(), &mut held);
        menu.settle();
        assert_eq!((held, value.get()), (0, high[1]), "the drag's last place");
        // Nothing follows a pointer now. A second finger or the next tap has a press of its own.
        other(low[0], from_pad, &mut held);
        assert_eq!(value.get(), high[1]);
        press(low[0], y);
        assert_eq!(value.get(), low[1]);
        send(WindowEvent::PointerReleased {
            position: at(low[0], y),
            button,
        });
        assert_eq!(value.get(), low[1]);
    }
}

#[test]
fn the_d_pad_brings_its_row_back_after_a_drag() {
    use super::super::gamepad::ready_list_key;
    use crate::input::controller::PadKey;

    let lists = ReadyLists::new();
    let ia = lists.menu.root.global::<IaModel>();
    lists.open();
    lists.hold_halfway();
    lists.to(lists.bar, 900.);
    lists.release(lists.bar, 900.);
    ready_list_key(&ia, PadKey::Down);
    lists.menu.settle();
    assert_eq!(ia.get_setup_ready_index(), 1);
    assert_eq!(lists.row_at(lists.x, lists.top), Some(1));
}

#[test]
fn replay_actions_stay_above_the_pad_hint_with_a_full_page() {
    let menu = Menu::new();
    menu.resize([1280, 800], 1.25);
    menu.root.set_active_screen("replays".into());
    menu.root.set_replays_open(true);
    menu.root
        .set_pad_hint("A Select   B Back   R stick Pointer".into());
    menu.root.set_replay_page(2);
    menu.root.set_replay_pages(3);
    menu.root.set_replay_entries(
        Rc::new(slint::VecModel::from(vec![ReplayEntryItem::default(); 6])).into(),
    );
    let selected = Rc::new(Cell::new(-1));
    let hit = selected.clone();
    menu.root.on_row_activated(move |index| hit.set(index));
    menu.settle();
    menu.click(140., 596.);
    assert_eq!(selected.get(), 6);
    menu.click(512., 635.);
    assert_eq!(
        selected.get(),
        6,
        "the controller hint must not activate a button"
    );
}

#[test]
fn spectator_help_tracks_the_free_camera_in_french_and_german() {
    use super::super::{slint_battle::sync_spectator_mode, slint_ui::BattleModel, text_language::caption};
    use bfe_render::hud_model2::language;
    // Preview affects the whole process. Keep the other screen tests in English.
    if std::env::var_os("BFE_TEST_SPECTATOR_LANGUAGE").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("spectator_help_tracks_the_free_camera_in_french_and_german")
            .env("BFE_TEST_SPECTATOR_LANGUAGE", "1").output().unwrap();
        let said = String::from_utf8_lossy(&status.stdout);
        // The child's output is captured (it would land inside this program's own lines) and must
        // show exactly its one test passing: a filter that matched nothing would pass as well.
        assert!(status.status.success() && said.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
                "{said}{}", String::from_utf8_lossy(&status.stderr));
        return;
    }
    let menu = Menu::new();
    let theme = menu.root.global::<Theme>();
    theme.on_localized_label(|text| caption(text.as_str()).into());
    let bm = menu.root.global::<BattleModel>();
    let mut camera = crate::spectator::Spectator::new([0.; 3]);
    camera.key("KeyF", true, false);
    for code in ["fr", "de"] {
        let lang = language::available().find(|lang| lang.code() == code).unwrap();
        language::preview(lang);
        theme.set_text_language(code.into());
        sync_spectator_mode(&bm, Some(&camera));
        let help = "WASD: move    Mouse: look    Space / C: rise / descend    Shift: fast";
        assert_eq!(bm.get_spectator_movement().as_str(), lang.lookup(help).unwrap());
        assert_ne!(bm.get_spectator_movement().as_str(), help);
    }
    camera.key("KeyF", true, false);
    sync_spectator_mode(&bm, Some(&camera));
    assert!(bm.get_spectator_movement().is_empty());
}
