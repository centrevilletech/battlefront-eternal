//! Every scroll bar the menus draw can be dragged by a mouse without a wheel, driven by the same
//! pointer events the client sends, without a display.
#![cfg(feature = "game")]
use bfe_ui::{
    BattleModel, BattleScorePlayerModel, BrowserRowItem, GameUi, IaModel, ModRowItem, ModsModel,
    MpModel, OptionKind, OptionsModel, OptionsRowItem, PickTick, Theme,
};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

struct Host;

// One platform per test thread; its clock moves only when a test moves it.
thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static NEXT_WINDOW: Cell<Option<Rc<MinimalSoftwareWindow>>> = {
        platform::set_platform(Box::new(Host)).unwrap();
        const { Cell::new(None) }
    };
}

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT_WINDOW.take().expect("the test menu has a window"))
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

/// A list as the pointer finds it: a point on its rows, the end of their width, top and bottom.
#[derive(Clone, Copy, Debug)]
struct Rows {
    x: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

/// A thumb: the middle of its width, the top of its track, its travel and its height.
#[derive(Clone, Copy, Debug)]
struct Bar {
    x: f32,
    top: f32,
    travel: f32,
    thumb: f32,
}

impl Bar {
    /// The bar at `x` beside `rows`, which show `share` of everything in the list.
    fn beside(rows: Rows, x: f32, share: f32) -> Self {
        let height = rows.bottom - rows.top;
        let thumb = height * share;
        Bar { x, top: rows.top, travel: height - thumb, thumb }
    }
    /// The middle of the thumb with the list scrolled by `share` of the way.
    fn at(&self, share: f32) -> f32 {
        self.top + self.travel * share + self.thumb / 2.
    }
}

struct Menu {
    root: GameUi,
    window: Rc<MinimalSoftwareWindow>,
    /// The rows clicked, in order.
    clicked: Rc<RefCell<Vec<i32>>>,
}

impl Menu {
    fn new(look: &str, size: [u32; 2], scale: f32) -> Self {
        // Never drawn: a pointer event lays out what it is tested against.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|next| next.set(Some(window.clone())));
        let root = GameUi::new().unwrap();
        bfe_ui::configure(&root, |_| {});
        root.global::<Theme>().set_menu_theme(look.into());
        root.set_shell_visible(true);
        let menu = Self { root, window, clicked: Rc::default() };
        menu.resize(size, scale);
        menu
    }

    fn hit(&self) -> impl Fn(i32) + 'static {
        let clicked = Rc::clone(&self.clicked);
        move |row| clicked.borrow_mut().push(row)
    }

    fn settle(&self) {
        for _ in 0..6 {
            platform::update_timers_and_animations();
        }
    }

    fn wait(&self, ms: u32) {
        for _ in 0..ms.div_ceil(16) {
            NOW.set(NOW.get() + Duration::from_millis(16));
            self.settle();
        }
    }

    fn send(&self, event: WindowEvent) {
        self.window.dispatch_event(event);
        self.settle();
    }

    fn resize(&self, size: [u32; 2], scale: f32) {
        self.root.global::<Theme>().set_scale_factor(scale);
        self.send(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        self.window.set_size(PhysicalSize::new(size[0], size[1]));
        self.settle();
    }

    fn size(&self) -> [f32; 2] {
        let theme = self.root.global::<Theme>();
        [theme.get_viewport_width(), theme.get_viewport_height()]
    }

    fn to(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    }

    fn press(&self, x: f32, y: f32) {
        self.to(x, y);
        self.send(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    fn release(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x, y),
            button: PointerEventButton::Left,
        });
    }

    /// The row a click at this point lands on.
    fn row_at(&self, x: f32, y: f32) -> Option<i32> {
        self.clicked.borrow_mut().clear();
        self.press(x, y);
        self.release(x, y);
        let row = self.clicked.borrow().last().copied();
        self.clicked.borrow_mut().clear();
        row
    }

    /// The edge of the clickable rows from a point on them, to half a pixel.
    fn edge(&self, x: f32, y: f32, dx: f32, dy: f32) -> f32 {
        let mut reach = 0.;
        for step in [16., 4., 1., 0.5] {
            while self.row_at(x + dx * (reach + step), y + dy * (reach + step)).is_some() {
                reach += step;
            }
        }
        if dx != 0. { x + dx * reach } else { y + dy * reach }
    }

    fn rows(&self, x: f32, y: f32) -> Rows {
        assert!(self.row_at(x, y).is_some(), "no row at {x}, {y} in {:?}", self.size());
        let top = self.edge(x, y, 0., -1.);
        let bottom = self.edge(x, y, 0., 1.);
        // Last and along the top row: past the rows this presses the top of the bar's track,
        // which leaves the list at its start.
        let right = self.edge(x, top + 1., 1., 0.);
        Rows { x, right, top, bottom }
    }

    fn first(&self, rows: Rows) -> i32 {
        self.row_at(rows.x, rows.top + 2.).expect("a row at the top")
    }

    fn last(&self, rows: Rows) -> i32 {
        self.row_at(rows.x, rows.bottom - 2.).expect("a row at the bottom")
    }

    /// Drags the bar from one end to the other and back, past both ends and off the window.
    fn drag_there_and_back(&self, rows: Rows, bar: Bar, count: i32) {
        let place = format!("{:?} {rows:?} {bar:?}", self.size());
        let [w, h] = self.size();
        assert_eq!(self.first(rows), 0, "{place}");
        assert!(self.last(rows) < count - 1, "{place}: nothing to scroll");
        // Holding the thumb still moves nothing.
        self.press(bar.x, bar.at(0.) - bar.thumb / 2. + 2.);
        self.release(bar.x, bar.at(0.) - bar.thumb / 2. + 2.);
        assert!(self.clicked.borrow().is_empty(), "{place}: a press on the thumb reached a row");
        assert_eq!(self.first(rows), 0, "{place}: a press moved the list");

        // Down across the rows, out of the window at its side, on down and released there.
        self.press(bar.x, bar.at(0.));
        self.to(rows.x, bar.at(0.5));
        self.to(w + 50., bar.at(0.5));
        self.to(w + 50., h + 400.);
        self.release(w + 50., h + 400.);
        assert!(self.clicked.borrow().is_empty(), "{place}: the drag clicked a row");
        assert_eq!(self.last(rows), count - 1, "{place}: the last row stays out of reach");

        // Released: the pointer moves over the bar and nothing follows it.
        self.to(bar.x, bar.at(0.));
        self.to(rows.x, bar.at(0.));
        assert_eq!(self.last(rows), count - 1, "{place}: the drag outlived its release");

        // Back up, released over the rows.
        self.press(bar.x, bar.at(1.));
        self.to(bar.x, bar.at(0.5));
        self.to(rows.x, bar.at(0.) - 300.);
        self.to(rows.x, rows.top + 5.);
        self.release(rows.x, rows.top + 5.);
        assert!(self.clicked.borrow().is_empty(), "{place}: the drag back clicked a row");
        assert_eq!(self.first(rows), 0, "{place}: the first row did not come back");

        // The track below the thumb brings the thumb to the pointer.
        self.press(bar.x, rows.bottom - 1.);
        self.release(bar.x, rows.bottom - 1.);
        assert!(self.clicked.borrow().is_empty(), "{place}: the track clicked a row");
        assert_eq!(self.last(rows), count - 1, "{place}: the track did nothing");
        self.press(bar.x, rows.top + 1.);
        self.release(bar.x, rows.top + 1.);
        assert_eq!(self.first(rows), 0, "{place}");
    }

    fn wheel(&self, x: f32, y: f32, delta_y: f32) {
        self.send(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(x, y),
            delta_x: 0.,
            delta_y,
        });
        self.wait(1200);
    }

    /// Instant Action with a map of `count` modes.
    fn modes(&self, count: usize) -> Rows {
        self.root.set_active_screen("ia".into());
        let ia = self.root.global::<IaModel>();
        ia.set_setup_page_index(-1);
        ia.set_setup_modes(list(count, |i| PickTick {
            label: slint::format!("Mode {i}"),
            ticked: false,
            playable: true,
        }));
        ia.on_setup_mode_toggled(self.hit());
        self.settle();
        let [w, h] = self.size();
        self.rows(w * 0.47, h * 0.36)
    }
}

fn list<T: Clone + 'static>(count: usize, item: impl Fn(usize) -> T) -> ModelRc<T> {
    ModelRc::new(slint::VecModel::from((0..count).map(item).collect::<Vec<_>>()))
}

const LOOKS: [&str; 3] = ["bf1", "bf2", "eternal"];
const SIZES: [([u32; 2], f32); 4] =
    [([1920, 1080], 1.), ([1280, 720], 1.), ([1280, 800], 1.25), ([2560, 1369], 1.)];

/// The bar of a `PageScroll` with its thumb in the gutter beside the rows.
fn gutter(menu: &Menu, rows: Rows, count: usize) -> Bar {
    let base = menu.root.global::<Theme>().get_list_row_height();
    let height = rows.bottom - rows.top;
    Bar::beside(rows, rows.right + 4., (height / base).round().min(count as f32) / count as f32)
}

#[test]
fn every_mode_is_reached_by_dragging_its_scroll_bar() {
    for look in LOOKS {
        for (size, scale) in SIZES {
            let menu = Menu::new(look, size, scale);
            let rows = menu.modes(24);
            menu.drag_there_and_back(rows, gutter(&menu, rows, 24), 24);
        }
    }
}

#[test]
fn the_list_follows_the_thumb_and_a_leaving_pointer_ends_the_drag() {
    let menu = Menu::new("bf1", [1920, 1080], 1.);
    let rows = menu.modes(40);
    let bar = gutter(&menu, rows, 40);
    // Held off its middle, the thumb does not jump to the pointer.
    let grip = bar.at(0.) + bar.thumb / 4.;
    let shown = menu.last(rows) + 1;
    menu.press(bar.x, grip);
    menu.to(bar.x, grip + bar.travel / 2.);
    menu.release(bar.x, grip + bar.travel / 2.);
    let half = (40 - shown) / 2;
    assert!((menu.first(rows) - half).abs() <= 1, "{} is not halfway to {half}", menu.first(rows));

    menu.press(bar.x, bar.at(0.5));
    menu.send(WindowEvent::PointerExited);
    menu.to(bar.x, bar.at(1.));
    assert!((menu.first(rows) - half).abs() <= 1, "the drag went on without its button");
}

#[test]
fn the_bar_still_reaches_both_ends_after_the_window_is_resized() {
    let menu = Menu::new("bf2", [1920, 1080], 1.);
    let rows = menu.modes(30);
    let bar = gutter(&menu, rows, 30);
    menu.press(bar.x, bar.at(0.));
    menu.to(bar.x, bar.at(1.));
    menu.release(bar.x, bar.at(1.));
    assert_eq!(menu.last(rows), 29);
    for (size, scale) in [([1280, 720], 1.), ([1280, 800], 1.25), ([1920, 1080], 1.)] {
        menu.resize(size, scale);
        let rows = menu.modes(30);
        let bar = gutter(&menu, rows, 30);
        menu.press(bar.x, rows.top + 1.);
        menu.to(bar.x, rows.top - 50.);
        menu.release(bar.x, rows.top - 50.);
        menu.drag_there_and_back(rows, bar, 30);
    }
}

#[test]
fn the_wheel_scrolls_over_the_rows_and_over_the_bar() {
    for look in LOOKS {
        let menu = Menu::new(look, [1280, 720], 1.);
        let rows = menu.modes(24);
        let bar = gutter(&menu, rows, 24);
        for x in [rows.x, bar.x] {
            menu.wheel(x, rows.top + 20., -4000.);
            assert_eq!(menu.last(rows), 23, "{look}: the wheel at {x}");
            menu.wheel(x, rows.top + 20., 4000.);
            assert_eq!(menu.first(rows), 0, "{look}: the wheel back at {x}");
        }
        // A drag takes over from a wheel turn still moving the list.
        menu.send(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(bar.x, bar.at(0.)),
            delta_x: 0.,
            delta_y: -60.,
        });
        menu.wait(32);
        menu.press(bar.x, rows.bottom - 1.);
        menu.to(bar.x, rows.bottom + 40.);
        menu.release(bar.x, rows.bottom + 40.);
        menu.wait(1200);
        assert_eq!(menu.last(rows), 23, "{look}: the wheel turn went on under the drag");
    }
}

#[test]
fn scenario_rule_buttons_stay_out_of_the_map_preview() {
    for (size, preview) in [([640, 360], 390.), ([1280, 720], 640.)] {
        let menu = Menu::new("eternal", size, 1.);
        menu.root.set_active_screen("host".into());
        let mp = menu.root.global::<MpModel>();
        mp.set_host_active(true);
        mp.set_scenario_open(true);
        mp.set_host_focus(19);
        mp.set_scenario_gameplay_rules(list(1, |_| "AIDE À LA VISÉE MANETTE : DÉSACTIVÉE (HÔTE)".into()));
        let hit = menu.hit();
        mp.on_scenario_gameplay_step(move |row, _| hit(row));
        menu.wait(500);
        let y = (0..size[1]).step_by(5).map(|y| y as f32)
            .find(|&y| menu.row_at(110., y) == Some(0)).expect("the rule can be selected");
        assert!(menu.edge(110., y, 1., 0.) < preview, "{size:?}: rule overlaps preview");
    }
}

#[test]
fn the_server_list_drags_and_the_keys_bring_the_selected_row_back() {
    for look in LOOKS {
        let menu = Menu::new(look, [1280, 800], 1.25);
        menu.root.set_active_screen("mp".into());
        let mp = menu.root.global::<MpModel>();
        mp.set_browser_active(true);
        mp.set_server_rows(list(30, |_| BrowserRowItem::default()));
        mp.on_row_selected(menu.hit());
        menu.settle();
        let [w, h] = menu.size();
        let rows = menu.rows(w * 0.2, h * 0.45);
        // Rows here have gaps, so only the bar's place is taken from them.
        let shown = menu.last(rows) + 1;
        let bar = Bar::beside(rows, rows.right + 4., shown as f32 / 30.);
        menu.press(bar.x, bar.at(0.));
        menu.to(rows.x, bar.at(1.) + 60.);
        menu.release(rows.x, bar.at(1.) + 60.);
        assert!(menu.clicked.borrow().is_empty(), "{look}: the drag picked a server");
        assert!(menu.row_at(rows.x, rows.top + 4.).unwrap() > 1, "{look}: the list did not move");

        // A key or a pad button moves the selection: the list returns to it.
        mp.set_selected_row_index(1);
        menu.root.global::<Theme>().set_keyboard_nav(true);
        menu.settle();
        let shown = (0..(rows.bottom - rows.top) as i32 / 4)
            .filter_map(|i| menu.row_at(rows.x, rows.top + 2. + 4. * i as f32))
            .collect::<Vec<_>>();
        assert!(shown.contains(&1), "{look}: the selected row is not among {shown:?}");
    }
}

#[test]
fn a_page_of_options_drags_by_the_bar_in_its_margin() {
    for look in LOOKS {
        for (size, scale) in SIZES {
            let menu = Menu::new(look, size, scale);
            menu.root.set_active_screen("options".into());
            let model = menu.root.global::<OptionsModel>();
            model.set_subscreen("options-video".into());
            model.set_option_rows(list(40, |i| OptionsRowItem {
                label: slint::format!("OPTION {i}"),
                // A row without arrows answers alike over its whole width.
                kind: OptionKind::Action,
                ..Default::default()
            }));
            model.on_option_activated(menu.hit());
            let lit = Rc::new(Cell::new(0));
            let count = Rc::clone(&lit);
            model.on_option_selected(move |_| count.set(count.get() + 1));
            menu.settle();
            let [w, h] = menu.size();
            let rows = menu.rows(w * 0.5, h * 0.5);
            // The thumb stands in the panel's margin, 5 px from its edge.
            let margin = 2.2 * w / 100.;
            let height = menu.root.global::<Theme>().get_option_height();
            let bar = Bar::beside(rows, rows.right + margin - 5., (rows.bottom - rows.top) / (40. * height));
            menu.drag_there_and_back(rows, bar, 40);
            menu.press(bar.x, bar.at(0.));
            lit.set(0);
            menu.to(rows.x, bar.at(0.6));
            menu.to(rows.x, bar.at(0.3));
            assert_eq!(lit.get(), 0, "{look} {size:?}: a row lit under the drag");
            menu.release(bar.x, bar.at(0.3));
        }
    }
}

#[test]
fn the_installed_mods_drag_by_their_bar() {
    for look in LOOKS {
        let menu = Menu::new(look, [1280, 720], 1.);
        menu.root.set_active_screen("mods".into());
        let mods = menu.root.global::<ModsModel>();
        mods.set_active(true);
        mods.set_tab(1);
        mods.set_rows(list(25, |i| ModRowItem {
            name: slint::format!("Mod {i}"),
            ..Default::default()
        }));
        mods.on_row_selected(menu.hit());
        menu.settle();
        let [w, h] = menu.size();
        let rows = menu.rows(w * 0.25, h * 0.6);
        let row = (9.2 * h / 100.).clamp(58., 92.);
        let bar = Bar::beside(rows, rows.right + 4., (rows.bottom - rows.top) / (25. * row));
        menu.drag_there_and_back(rows, bar, 25);
    }
}

#[test]
fn the_score_table_drags_by_whole_rows() {
    let menu = Menu::new("bf1", [1280, 720], 1.);
    menu.root.set_gameplay(true);
    let battle = menu.root.global::<BattleModel>();
    battle.set_page_score_look(true);
    battle.set_scoreboard_visible(true);
    battle.set_score_team1_rows(list(12, |i| BattleScorePlayerModel {
        slot: i as i32,
        ..Default::default()
    }));
    battle.set_score_team1_total(32);
    battle.set_score_team1_visible(12);
    battle.on_score_row_clicked({
        let hit = menu.hit();
        move |slot, _| hit(slot)
    });
    let asked = Rc::new(Cell::new(0));
    let sum = Rc::clone(&asked);
    battle.on_score_team_scrolled(move |team, step| {
        assert_eq!(team, 1);
        sum.set(sum.get() + step);
    });
    menu.settle();
    let [w, h] = menu.size();
    let rows = menu.rows(w * 0.15, h * 0.4);
    // Several moves can come before the board shows the first: their steps still add up.
    let (x, top) = (rows.right + 6., rows.top + 6.);
    menu.press(x, top);
    for y in [30., 90., 200., 2000.] {
        menu.to(x, top + y);
    }
    assert_eq!(asked.get(), 20);
    battle.set_score_team1_scroll(20);
    menu.settle();
    menu.to(x, top - 500.);
    menu.release(x, top - 500.);
    assert_eq!(asked.get(), 0);
    assert!(menu.clicked.borrow().is_empty());
}
