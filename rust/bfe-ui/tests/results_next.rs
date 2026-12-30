//! What an online battle's results say of the next battle: in both boards, every look and
//! language, the whole line fits beside its button, clear of the buttons after it.
//! `BFE_SAVE_PICTURES=<folder>` keeps the pictures.
#![cfg(feature = "game")]

use bfe_ui::{BattleModel, BoardPlan, GameUi, Stats2Model, Stats2Rect, Stats2Team, Theme};
use i_slint_renderer_software::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};
use std::rc::Rc;

struct Offscreen(Rc<MinimalSoftwareWindow>);

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

/// Language, NEXT, and the longest lines beside it.
const WORDS: [(&str, &str, [&str; 3]); 3] = [
    ("en", "NEXT", ["PLAYERS READY 31/64 (10 s)", "WAITING FOR OTHERS 31/64 (10 s)", "LOADING MYGEETO: WAR-TORN CITY"]),
    ("de", "WEITER", ["SPIELER BEREIT 31/64 (10 s)", "WARTEN AUF ANDERE 31/64 (10 s)", "LADEN MYGEETO: WAR-TORN CITY"]),
    ("fr", "SUIVANT", ["JOUEURS PRÊTS 31/64 (10 s)", "EN ATTENTE DES AUTRES 31/64 (10 s)", "CHARGEMENT MYGEETO: WAR-TORN CITY"]),
];

fn feet(w: f32, h: f32) -> BoardPlan {
    let (edge, foot_h, side) = (0.03 * w, (0.05 * h).clamp(34., 48.), (0.16 * w).clamp(96., 220.));
    let foot = |x: f32| Stats2Rect { x, y: 0.97 * h - foot_h, w: side, h: foot_h };
    BoardPlan { left_foot: foot(edge), mid_foot: foot((w - side) / 2.), right_foot: foot(w - edge - side), ..Default::default() }
}

#[test]
fn the_line_on_the_next_battle_fits_beside_its_button() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Offscreen(window.clone()))).unwrap();
    let ui = GameUi::new().unwrap();
    bfe_ui::configure(&ui, |_| {});
    ui.set_gameplay(true);
    let (board, stats) = (ui.global::<BattleModel>(), ui.global::<Stats2Model>());
    board.set_page_score_look(true);
    board.set_scoreboard_visible(true);
    board.set_score_is_end(true);
    board.set_score_page("table".into());
    board.set_score_team1_name("REPUBLIC".into());
    board.set_score_team2_name("CIS".into());
    board.set_score_show_mid_foot(true);
    board.set_score_show_right_foot(true);
    stats.set_title("STATS".into());
    stats.set_right_foot_label("PERSONAL STATS".into());
    for (name, team) in [("REPUBLIC", 1), ("CIS", 2)] {
        let row = Stats2Team { name: name.into(), score: "120".into(), tone: team, ..Default::default() };
        if team == 1 { stats.set_team1(row) } else { stats.set_team2(row) }
    }
    let mut wrong = Vec::new();
    for (w, h) in [(640_u32, 360_u32), (1280, 720)] {
        for look in ["eternal", "bf1", "bf2"] {
            for second in [false, true] {
                // The small window is the tight one; the large one is seen in each game's own look.
                if w > 640 && look != if second { "bf2" } else { "bf1" } { continue; }
                window.set_size(PhysicalSize::new(w, h));
                let theme = ui.global::<Theme>();
                theme.set_menu_theme(look.into());
                theme.set_viewport_width(w as f32);
                theme.set_viewport_height(h as f32);
                stats.set_active(second);
                stats.set_plan(feet(w as f32, h as f32));
                let draw = |text: &str| {
                    board.set_score_next_status(text.into());
                    let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
                    window.request_redraw();
                    assert!(window.draw_if_needed(|renderer| { renderer.render(&mut pixels, w as usize); }));
                    pixels
                };
                for (language, label, lines) in WORDS {
                    for (at, line) in lines.into_iter().enumerate() {
                        let case = format!("{}_{look}_{language}_{at}_{w}x{h}", if second { "2005" } else { "2004" });
                        // The button is there only while NEXT can still be pressed.
                        board.set_score_show_left_foot(at == 0);
                        board.set_score_left_foot_label(label.into());
                        let bare = draw(" ");
                        let full = draw(line);
                        let clipped = draw(&format!("{}#", &line[..line.len() - 1]));
                        if full == clipped { wrong.push(format!("{case}: its end is cut off")); }
                        let changed = |a: &[Rgb8Pixel], b: &[Rgb8Pixel]| {
                            a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i as u32 % w).max().unwrap_or(0)
                        };
                        // The 2004 board has CLASSIC VIEW in the middle, the 2005 one its right button.
                        let end = if second { feet(w as f32, h as f32).right_foot.x } else { w as f32 * 0.5 - (0.08 * w as f32).max(62.) };
                        let right = changed(&bare, &full);
                        if right as f32 > end { wrong.push(format!("{case}: runs to {right}, past {end}")); }
                        // Beside the button, not somewhere over the scores.
                        let top = bare.iter().zip(&full).position(|(a, b)| a != b).map_or(0, |i| i as u32 / w);
                        if (top as f32) < 0.85 * h as f32 { wrong.push(format!("{case}: drawn at height {top}")); }
                        if let Some(folder) = std::env::var_os("BFE_SAVE_PICTURES") {
                            let mut bytes = format!("P6\n{w} {h}\n255\n").into_bytes();
                            bytes.extend(full.iter().flat_map(|p| [p.r, p.g, p.b]));
                            std::fs::write(std::path::Path::new(&folder).join(format!("{case}.ppm")), bytes).unwrap();
                        }
                    }
                    // Its button stands in the same row.
                    let labelled = |label: &str| {
                        board.set_score_show_left_foot(true);
                        board.set_score_left_foot_label(label.into());
                        draw(" ")
                    };
                    let (plain, named) = (labelled(" "), labelled(label));
                    let top = plain.iter().zip(&named).position(|(a, b)| a != b).map_or(0, |i| i as u32 / w);
                    if (top as f32) < 0.85 * h as f32 { wrong.push(format!("{language} {look} {w}x{h}: {label} at height {top}")); }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
