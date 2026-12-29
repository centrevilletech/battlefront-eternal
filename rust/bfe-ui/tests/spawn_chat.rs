#![cfg(feature = "game")]

use bfe_ui::{
    BattleChatLine, BattleClassModel, BattleModel, BattleTeamModel, GameUi, Stats2Model, Theme,
};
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

    // Rounded SpawnLayout boxes for the BF2 theme, switchable teams and a victory countdown.
    // The UI crate does not depend on the shell. All positions after scale are logical pixels.
    for (w, h, scale, left, column, countdown, body, title) in [
        (1280, 720, 1., 335.62, 488.44, 100.28, 119.28, 567.01),
        (1280, 800, 1.25, 297.10, 362.15, 93.80, 113., 497.50),
        (2560, 1440, 2., 335.62, 488.44, 100.28, 119.78, 567.01),
    ] {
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
        battle.set_countdown_visible(true);
        battle.set_countdown_winning(true);
        battle.set_countdown_text("VICTORY IN 8".into());
        battle.set_countdown_y(countdown);
        battle.set_roster_x(width * 0.03);
        battle.set_roster_y(body + height * 0.01);
        battle.set_roster_w(left - width * 0.046);
        battle.set_figure_x(left + (column - 0.46 * height) / 2.);
        battle.set_figure_y(body);
        battle.set_figure_w(0.46 * height);
        battle.set_figure_h(title - body - 0.004 * height);
        battle.set_title_x(left);
        battle.set_title_y(title);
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
            battle.set_deploy_due_caption("Next wave in".into());
            battle.set_deploy_due_text(if index == 0 { "" } else { "5" }.into());
            battle.set_classes(ModelRc::new(VecModel::from(vec![BattleClassModel {
                index,
                name: "SCOUT".into(),
                w0: "RIFLE".into(),
                picked: true,
                rect_x: battle.get_roster_x(),
                rect_y: body + 35.,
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
                let hint_bottom = body + 0.03 * battle.get_figure_h() + 29.;
                assert!(y >= hint_bottom && b < title, "{bounds:?}");
                assert!(index == 0 || b <= title - height * 0.21, "{bounds:?}");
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
            click(width * 0.1, body + 50.);
            assert_eq!(selected.get(), index);
            battle.set_chat_lines(ModelRc::default());

            // Mark the first and last rows of a full eight-row mission image. Losing either
            // the sender or the end of a long announcement shortens the yellow extent.
            let full = height * 0.252;
            let rows = (full * scale).round() as u32;
            let mut ink = SharedPixelBuffer::<Rgba8Pixel>::new(1, rows);
            for (i, row) in ink.make_mut_bytes().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if i < 12 || i >= rows as usize - 12 {
                    row.copy_from_slice(&[255, 255, 64, 255]);
                }
            }
            battle.set_chat_ink(Image::from_rgba8(ink));
            battle.set_chat_ink_width(column);
            battle.set_chat_ink_height(full);
            let [x, y, r, bottom] = yellow();
            assert!(r - x >= column - 2.);
            assert!(bottom - y >= full - 2.);
            turned.set(false);
            click(x + column / 2., y + 8.);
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
            let [_, y, _, bottom] = yellow();
            assert!(bottom - y >= full - 2., "typing clipped received rows");
            // Compare the countdown itself, excluding the animated hint just under it.
            for row in (countdown * scale) as usize..(body * scale) as usize {
                let start = row * w as usize + (left * scale).ceil() as usize;
                let end = row * w as usize + ((left + column) * scale) as usize;
                assert!(
                    typing[start..end] == empty[start..end],
                    "chat crossed header row {row}"
                );
            }
            if index == 1 {
                // Removing the clock alone should expose its white number in the difference,
                // entirely between the end of the draft and the start of the class name.
                let with_clock = render();
                battle.set_deploy_due_text("".into());
                let mut number = 0;
                for (i, (p, other)) in with_clock.iter().zip(render()).enumerate() {
                    let x = (i as u32 % w) as f32 / scale;
                    if *p != other
                        && (x - width / 2.).abs() < height * 0.1
                        && p.r > 235
                        && p.g > 235
                        && p.b > 235
                    {
                        let y = (i as u32 / w) as f32 / scale;
                        assert!(
                            y > bottom + 30. && y < title,
                            "clock crossed chat or class at {y}"
                        );
                        number += 1;
                    }
                }
                assert!(number > 0, "missing wave number");
                battle.set_deploy_due_text("5".into());
            }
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

    // Below the normal page minimum the middle column can almost disappear. At 640x480
    // the gap before the emblem is 94px and the tactical panel starts at x=320.
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1. });
    window.set_size(PhysicalSize::new(640, 480));
    let theme = ui.global::<Theme>();
    theme.set_scale_factor(1.);
    theme.set_viewport_width(640.);
    theme.set_viewport_height(480.);
    battle.set_team_one(BattleTeamModel {
        logo_x: 117.16,
        logo_size: 46.,
        ..Default::default()
    });
    battle.set_title_x(280.24);
    battle.set_title_w(29.52);
    battle.set_title_y(350.88);
    battle.set_roster_y(106.96);
    battle.set_spawn_visible(true);
    let width = battle.get_spawn_chat_width();
    assert!((90.0..91.0).contains(&width));
    battle.set_chat_ink_width(width);
    battle.set_chat_ink_height(121.);
    let mut pixels = vec![Rgb8Pixel::default(); 640 * 480];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, 640);
    }));
    let mut yellow = 0;
    for (i, p) in pixels.iter().enumerate() {
        if p.r > 200 && p.g > 200 && p.b < 100 {
            assert!(i % 640 < 94 && i / 640 < 107, "outside the corner at {i}");
            yellow += 1;
        }
    }
    assert!(yellow > 0);
}
