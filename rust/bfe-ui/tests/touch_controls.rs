#![cfg(feature = "game")]

use bfe_ui::{BattleModel, GameUi, Theme, TouchButtonItem, TouchModel};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, VecModel};
use std::cell::Cell;
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

const SIZE: [u32; 2] = [1280, 720];
/// Middle and radius of the stick, its knob and the one button.
const STICK: [f32; 3] = [200., 520., 90.];
const KNOB: [f32; 2] = [230., 480.];
const FIRE: [f32; 3] = [1000., 400., 60.];

#[test]
fn touch_controls_draw_only_while_touch_is_used_and_take_no_click() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let [w, h] = SIZE;
    window.set_size(PhysicalSize::new(w, h));
    let theme = ui.global::<Theme>();
    theme.set_viewport_width(w as f32);
    theme.set_viewport_height(h as f32);
    let render = || {
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        }));
        pixels
    };
    let touch = ui.global::<TouchModel>();
    let fire = |held| {
        ModelRc::new(VecModel::from(vec![TouchButtonItem {
            x: FIRE[0],
            y: FIRE[1],
            radius: FIRE[2],
            label: "FIRE".into(),
            held,
        }]))
    };
    let untouched = render();
    touch.set_buttons(fire(false));
    touch.set_steers(true);
    touch.set_stick_x(STICK[0]);
    touch.set_stick_y(STICK[1]);
    touch.set_stick_radius(STICK[2]);
    touch.set_knob_x(KNOB[0]);
    touch.set_knob_y(KNOB[1]);
    assert!(render() == untouched, "nothing is drawn before a touch");

    touch.set_visible(true);
    let shown = render();
    let mut drawn = [0; 2];
    for (i, _) in shown
        .iter()
        .zip(&untouched)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
    {
        let (x, y) = ((i as u32 % w) as f32 + 0.5, (i as u32 / w) as f32 + 0.5);
        let inside = |[cx, cy, r]: [f32; 3]| (x - cx).hypot(y - cy) <= r + 1.;
        assert!(inside(STICK) || inside(FIRE), "a stray pixel at {x}, {y}");
        drawn[usize::from(inside(FIRE))] += 1;
    }
    assert!(drawn.iter().all(|&n| n > 500), "{drawn:?}");
    touch.set_buttons(fire(true));
    assert!(render() != shown, "a held button looks held");

    // Watching: no stick, and the buttons there are.
    touch.set_steers(false);
    let at = |pixels: &[Rgb8Pixel], x: f32, y: f32| pixels[y as usize * w as usize + x as usize];
    assert_eq!(
        at(&render(), KNOB[0], KNOB[1]),
        at(&untouched, KNOB[0], KNOB[1])
    );

    // The controls take no pointer: what they lie over still gets its click.
    let battle = ui.global::<BattleModel>();
    let spawned = Rc::new(Cell::new(0));
    let deploy = spawned.clone();
    battle.on_spawn_clicked(move || deploy.set(deploy.get() + 1));
    battle.set_page_spawn_look(true);
    battle.set_spawn_visible(true);
    battle.set_can_spawn(true);
    battle.set_title_w(400.);
    battle.set_spawn_x(FIRE[0] - 60.);
    battle.set_spawn_w(120.);
    battle.set_spawn_h(60.);
    battle.set_spawn_y(FIRE[1] - 30.);
    for visible in [false, true] {
        touch.set_visible(visible);
        render();
        let position = LogicalPosition::new(FIRE[0], FIRE[1]);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(spawned.get(), 1 + i32::from(visible));
    }

    battle.set_spawn_visible(false);
    touch.set_visible(false);
    assert!(
        render() == untouched,
        "and nothing stays when touch is over"
    );
}
