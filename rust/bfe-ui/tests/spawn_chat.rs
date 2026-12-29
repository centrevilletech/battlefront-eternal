#![cfg(feature = "game")]

use bfe_ui::{BattleChatLine, BattleClassModel, BattleModel, GameUi, Stats2Model, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    Color, ComponentHandle, Image, LogicalPosition, ModelRc, PhysicalSize, Rgb8Pixel, Rgba8Pixel,
    SharedPixelBuffer, VecModel,
};
use std::cell::Cell;
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn deploy_chat_clears_the_roster_and_leaves_the_class_and_preview_clickable() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let battle = ui.global::<BattleModel>();
    let stats = ui.global::<Stats2Model>();
    stats.set_active(true);
    battle.set_page_spawn_look(true);
    let selected = Rc::new(Cell::new(-1));
    let picked = selected.clone();
    battle.on_select_class(move |index| picked.set(index));
    let turned = Rc::new(Cell::new(false));
    let drag = turned.clone();
    battle.on_figure_pointer_down(move |_, _| drag.set(true));
    let spawned = Rc::new(Cell::new(false));
    let deploy = spawned.clone();
    battle.on_spawn_clicked(move || deploy.set(true));
    let click = |x, y| {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerMoved { position });
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    };

    for (w, h, scale) in [(1280, 720, 1.), (1280, 800, 1.25), (2560, 1440, 2.)] {
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(w, h));
        let (width, height) = (w as f32 / scale, h as f32 / scale);
        let theme = ui.global::<Theme>();
        theme.set_scale_factor(scale);
        theme.set_viewport_width(width);
        theme.set_viewport_height(height);
        theme.set_menu_theme("bf2".into());
        // The first class straddles the ordinary chat origin (3%, 20%).
        let left = width * 0.28;
        let column = width * 0.36;
        battle.set_roster_x(width * 0.03);
        battle.set_roster_y(90.);
        battle.set_roster_w(width * 0.23);
        battle.set_figure_x(left);
        battle.set_figure_y(85.);
        battle.set_figure_w(column);
        battle.set_figure_h(390.);
        battle.set_title_x(left);
        battle.set_title_y(480.);
        battle.set_title_w(column);
        battle.set_selected_class_title("SCOUT".into());
        battle.set_can_spawn(true);
        battle.set_spawn_x(left);
        battle.set_spawn_y(height - 60.);
        let render = || {
            let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
            window.request_redraw();
            assert!(window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, w as usize);
            }));
            pixels
        };
        // First deployment, then the same page reopening with another class picked.
        for index in [0, 1] {
            battle.set_spawn_visible(true);
            battle.set_deploy_due_text(if index == 0 { "" } else { "5" }.into());
            battle.set_classes(ModelRc::new(VecModel::from(vec![BattleClassModel {
                index,
                name: "SCOUT".into(),
                w0: "RIFLE".into(),
                picked: true,
                rect_x: battle.get_roster_x(),
                rect_y: 120.,
                rect_w: battle.get_roster_w(),
                rect_h: 80.,
                ..Default::default()
            }])));
            assert!(battle.get_spawn_chat());
            assert_eq!(battle.get_spawn_chat_width(), column);
            let empty = render();
            let yellow = || {
                let mut bounds = [w, h, 0, 0];
                for (i, (p, old)) in render().iter().zip(&empty).enumerate() {
                    if p != old && p.r > 200 && p.g > 200 && p.b < 100 {
                        let (x, y) = (i as u32 % w, i as u32 / w);
                        bounds = [
                            bounds[0].min(x),
                            bounds[1].min(y),
                            bounds[2].max(x),
                            bounds[3].max(y),
                        ];
                    }
                }
                let [x, y, r, b] = bounds.map(|v| v as f32 / scale);
                assert!(
                    x <= r && x >= left - 1. && r <= left + column + 1.,
                    "{bounds:?}"
                );
                assert!(y >= 85. && b < 480., "{bounds:?}");
                assert!(index == 0 || b <= height * 0.33, "{bounds:?}");
                [x, y, r, b]
            };
            // With no mission atlas, the text must wrap inside the same column.
            battle.set_chat_lines(ModelRc::new(VecModel::from(vec![BattleChatLine {
                prefix: "Copper Ridge Patrol: ".into(),
                text: "HOLD THE WESTERN WALKWAY AND WAIT FOR THE SQUAD TO ARRIVE.".into(),
                color: Color::from_rgb_u8(255, 255, 64),
            }])));
            let [_, top, _, bottom] = yellow();
            assert!(bottom - top > 16., "missing wrapped line");
            click(width * 0.1, 140.);
            assert_eq!(selected.get(), index);
            battle.set_chat_lines(ModelRc::default());

            // The mission painter supplies a cropped image. Check both ends survive, and a
            // press directly on the image still reaches the turntable underneath.
            let mut ink = SharedPixelBuffer::<Rgba8Pixel>::new(1, 1);
            ink.make_mut_bytes().copy_from_slice(&[255, 255, 64, 255]);
            battle.set_chat_ink(Image::from_rgba8(ink));
            battle.set_chat_ink_width(column);
            battle.set_chat_ink_height(18.);
            let [x, y, r, _] = yellow();
            assert!(r - x >= column - 2.);
            turned.set(false);
            click(x + 15., y + 8.);
            assert!(turned.get());

            battle.set_chat_open(true);
            battle.set_chat_prompt("TEAM: ".into());
            battle.set_chat_color(Color::from_rgb_u8(80, 255, 112));
            battle.set_chat_draft("hold the crossing ".repeat(4).into());
            battle.set_chat_caret_visible(true);
            let typing = render();
            battle.set_chat_caret_visible(false);
            assert!(
                typing.iter().zip(render()).enumerate().any(|(i, (a, b))| {
                    let x = (i as u32 % w) as f32 / scale;
                    *a != b && x > left + column / 2. && x < left + column
                }),
                "draft caret clipped"
            );
            yellow();
            battle.set_chat_open(false);
            battle.set_scoreboard_visible(true);
            assert!(!battle.get_spawn_chat());
            battle.set_scoreboard_visible(false);
            assert!(battle.get_spawn_chat());
            spawned.set(false);
            click(left + 100., height - 36.);
            assert!(spawned.get());
            battle.set_spawn_visible(false);
            assert!(!battle.get_spawn_chat());
            battle.set_chat_ink_width(0.);
        }
    }
}
