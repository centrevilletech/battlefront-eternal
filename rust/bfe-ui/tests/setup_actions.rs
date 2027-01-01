//! The setup panel's action buttons stay inside the panel: the last button of
//! a long page (YOUR GAME CONTENT's BACK TO MENU) is drawn whole and can be
//! clicked, in every look, at the window sizes and interface scales the
//! client offers. The rows below are the ones the client's packing produces
//! for these labels at these sizes (its own measured test covers the packing
//! at every size); this test covers what the screen does with them.
#![cfg(feature = "game")]

use bfe_ui::{GameUi, SetupActionItem, SetupActionRow, SetupFactItem, SetupModel, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{self, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

struct Host;

thread_local! {
    static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static NEXT_WINDOW: Cell<Option<Rc<MinimalSoftwareWindow>>> = {
        platform::set_platform(Box::new(Host)).unwrap();
        const { Cell::new(None) }
    };
}

impl platform::Platform for Host {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT_WINDOW.take().expect("the test page has a window"))
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

struct Page {
    root: GameUi,
    window: Rc<MinimalSoftwareWindow>,
    size: [u32; 2],
    scale: f32,
    activated: Rc<RefCell<Vec<i32>>>,
    hovered: Rc<RefCell<Vec<i32>>>,
}

impl Page {
    fn new(look: &str, size: [u32; 2], scale: f32) -> Self {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        NEXT_WINDOW.with(|next| next.set(Some(window.clone())));
        let root = GameUi::new().unwrap();
        bfe_ui::configure(&root, |_| {});
        root.global::<Theme>().set_menu_theme(look.into());
        let activated: Rc<RefCell<Vec<i32>>> = Rc::default();
        {
            let activated = activated.clone();
            root.global::<SetupModel>().on_action_activated(move |idx| {
                activated.borrow_mut().push(idx);
            });
        }
        let hovered: Rc<RefCell<Vec<i32>>> = Rc::default();
        {
            let hovered = hovered.clone();
            root.global::<SetupModel>().on_action_hovered(move |idx| {
                hovered.borrow_mut().push(idx);
            });
        }
        let page = Self { root, window, size, scale, activated, hovered };
        page.root.global::<Theme>().set_scale_factor(scale);
        page.window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        page.window.set_size(PhysicalSize::new(size[0], size[1]));
        page.settle();
        page
    }

    fn settle(&self) {
        for _ in 0..6 {
            platform::update_timers_and_animations();
        }
    }

    fn wait(&self, ms: u32) {
        for _ in 0..ms.div_ceil(16) {
            NOW.with(|now| now.set(now.get() + Duration::from_millis(16)));
            self.settle();
        }
    }

    fn render(&self) -> Vec<Rgb8Pixel> {
        let [w, h] = self.size;
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        self.window.request_redraw();
        assert!(self.window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        }));
        pixels
    }

    fn click(&self, physical: (u32, u32)) {
        // At human timing (a press and release inside one frame can be lost):
        // move, press, hold, release.
        let at = LogicalPosition::new(physical.0 as f32 / self.scale, physical.1 as f32 / self.scale);
        self.window.dispatch_event(WindowEvent::PointerMoved { position: at });
        self.settle();
        self.window.dispatch_event(WindowEvent::PointerPressed {
            position: at,
            button: PointerEventButton::Left,
        });
        self.wait(160);
        self.window.dispatch_event(WindowEvent::PointerReleased {
            position: at,
            button: PointerEventButton::Left,
        });
        self.settle();
    }
}

fn item(label: &str, index: i32) -> SetupActionItem {
    SetupActionItem { label: label.into(), action_index: index }
}

fn rows(groups: &[&[&str]]) -> Vec<SetupActionRow> {
    let mut index = 0;
    groups
        .iter()
        .map(|group| SetupActionRow {
            items: ModelRc::new(VecModel::from(
                group
                    .iter()
                    .map(|label| {
                        let it = item(label, index);
                        index += 1;
                        it
                    })
                    .collect::<Vec<_>>(),
            )),
        })
        .collect()
}

/// A lit button's fill: the orange gradient of the eternal and 2004 looks,
/// the red gradient of the 2005 look (theme.slint's accent fills).
fn lit_fill(p: &Rgb8Pixel, look: &str) -> bool {
    if look == "bf2" {
        p.r > 140 && p.g < 120 && p.b < 110 && p.r - p.g > 70
    } else {
        p.r > 230 && (90..210).contains(&(p.g as u32)) && p.b < 110
    }
}

/// The bounds of the lowest band of lit-fill pixels in one frame. The logo's
/// tag and the title's line share the accent colours but sit in bands of
/// their own above the buttons; the lit button's band is the lowest.
fn lowest_lit_band(frame: &[Rgb8Pixel], w: u32, look: &str) -> Option<(u32, u32, u32, u32)> {
    let mut bands: Vec<(u32, u32, u32, u32)> = Vec::new();
    for y in 0..(frame.len() as u32 / w) {
        let row = &frame[(y * w) as usize..((y + 1) * w) as usize];
        let (mut left, mut right) = (w, 0);
        for (x, p) in row.iter().enumerate() {
            if lit_fill(p, look) {
                left = left.min(x as u32);
                right = right.max(x as u32);
            }
        }
        if left > right {
            continue;
        }
        match bands.last_mut() {
            Some(band) if y - band.3 <= 5 => {
                band.0 = band.0.min(left);
                band.1 = band.1.max(right);
                band.3 = y;
            }
            _ => bands.push((left, right, y, y)),
        }
    }
    bands.pop()
}

/// The panel's inner edges in physical pixels (setup.slint's panel-width,
/// pad-side and Theme.bfe-gutter at this logical size).
fn inner_edges(size: [u32; 2], scale: f32) -> (f32, f32) {
    let w = size[0] as f32 / scale;
    let gutter = (3. * w / 100.).clamp(20., 56.);
    let panel_w = 860f32.min(w - 2. * gutter);
    let pad = (2.6 * w / 100.).clamp(20., 40.);
    let left = (w - panel_w) / 2. + pad;
    ((left) * scale, (left + panel_w - 2. * pad) * scale)
}

fn fact(name: &str, value: &str) -> SetupFactItem {
    SetupFactItem { name: name.into(), value: value.into(), monospace: false, status: "ok".into() }
}

/// Shows the page, lights its last button (BACK TO MENU, the last index),
/// and checks that button is drawn inside the panel and answers a click.
fn check_last_button(page: &Page, look: &str, groups: &[&[&str]], facts: Vec<SetupFactItem>, case: &str) {
    let model = page.root.global::<SetupModel>();
    model.set_visible(true);
    model.set_panel_visible(true);
    model.set_listing(true);
    model.set_title("YOUR GAME CONTENT".into());
    model.set_detail(
        "Check your prepared files against their receipts, add Enhanced Sound, or prepare either game or both again fresh from your game copy.".into(),
    );
    model.set_confirm_visible(true);
    model.set_facts(ModelRc::new(VecModel::from(facts)));
    model.set_action_rows(ModelRc::new(VecModel::from(rows(groups))));
    let last = (groups.iter().map(|g| g.len()).sum::<usize>() - 1) as i32;
    model.set_selected_action(last);
    // Draw once so the screen is made, then let its panel enter (a 16 ms
    // timer, then a 320 ms animation) before measuring the frame that stays.
    let _ = page.render();
    page.wait(600);
    let frame = page.render();
    let (left, right, top, bottom) = lowest_lit_band(&frame, page.size[0], look)
        .expect("the lit last button is not drawn");
    let (inner_left, inner_right) = inner_edges(page.size, page.scale);
    assert!(
        (left as f32) >= inner_left - 2. && (right as f32) <= inner_right + 2.,
        "{case}: last button drawn x {left}..={right}, panel inner {inner_left:.0}..={inner_right:.0}"
    );
    page.activated.borrow_mut().clear();
    page.hovered.borrow_mut().clear();
    page.click(((left + right) / 2, (top + bottom) / 2));
    assert_eq!(
        page.activated.borrow().last().copied(),
        Some(last),
        "{case}: a click on the last button activated {:?} (hovered {:?})",
        page.activated.borrow(),
        page.hovered.borrow()
    );
}

#[test]
fn the_last_setup_button_stays_inside_the_panel() {
    // YOUR GAME CONTENT with both games ready: seven buttons. At a tall
    // window they sit two to a row and BACK TO MENU takes a fourth row.
    let content: &[&[&str]] = &[
        &["ADD ENHANCED SOUND", "CHECK MY CONTENT"],
        &["PREPARE 2004 AGAIN", "PREPARE 2005 AGAIN"],
        &["PREPARE BOTH AGAIN", "CHOOSE GAME FOLDER"],
        &["BACK TO MENU"],
    ];
    let short = || vec![fact("BATTLEFRONT (2004)", "Ready"), fact("DISK SPACE", "1147.2 GB free")];
    for (look, size, scale) in [
        ("eternal", [1920, 1080], 1.0f32),
        ("eternal", [1280, 720], 1.0),
        ("eternal", [1280, 720], 0.75),
        ("eternal", [2560, 1440], 1.5),
        ("eternal", [3840, 2160], 2.0),
        ("bf1", [1920, 1080], 1.0),
        ("bf2", [1920, 1080], 1.0),
        ("bf2", [1280, 720], 1.25),
    ] {
        let page = Page::new(look, size, scale);
        check_last_button(&page, look, content, short(), &format!("{look} at {}x{} scale {scale}", size[0], size[1]));
    }

    // The longest translated labels of this page (French), same packing.
    let french: &[&[&str]] = &[
        &["ADD ENHANCED SOUND", "CHECK MY CONTENT"],
        &["PREPARE 2004 AGAIN", "PREPARE 2005 AGAIN"],
        &["PREPARE BOTH AGAIN", "CHOISIR LE DOSSIER DU JEU"],
        &["RETOUR AU MENU"],
    ];
    let page = Page::new("eternal", [1920, 1080], 1.0);
    check_last_button(&page, "eternal", french, short(), "eternal French at 1920x1080");

    // A long content list over the same buttons.
    let mut long = short();
    for i in 0..6 {
        long.push(fact(&format!("ITEM {i}"), "Ready (20722 files verified, Classic Sound only)"));
    }
    let page = Page::new("eternal", [1920, 1080], 1.0);
    check_last_button(&page, "eternal", content, long, "eternal long list at 1920x1080");

    // A label far longer than any stock one, alone in its row in a narrow
    // window: the button shrinks to the panel instead of leaving it.
    let wide: &[&[&str]] = &[&["PREPARE"], &["COPIER DEPUIS UN AUTRE ORDINATEUR ET PREPARER LES DEUX JEUX"]];
    let page = Page::new("eternal", [800, 600], 1.0);
    check_last_button(&page, "eternal", wide, vec![], "eternal over-wide label at 800x600");
}
