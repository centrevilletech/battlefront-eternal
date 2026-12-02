//! `--bake-icon <folder>`: the short-lived process that makes the launcher's icon from the
//! player's prepared game files (`bfe_desktop::icon`). It opens its own hidden window and
//! graphics context, draws a 2005 battle droid offscreen twice (with and without it, the same
//! camera and the map's own sun, so the difference is the droid alone), builds the icon with
//! plain image steps and writes the icon set into the folder. The menu's process only waits
//! for it on a background thread.

use std::path::{Path, PathBuf};
use std::time::Instant;

use bfe_content_native::animation2::state::State;
use bfe_desktop::icon::{self, art};
use bfe_family::GameFamily;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowId};

use super::cli::StandaloneOptions;
use crate::scene::{Scene, TextureOptions};

/// The offscreen picture's side: the droid's square is 75% of it, a little larger than the
/// design places it (900 of 1024), so the unit is only ever scaled down.
const SIDE: i32 = 1280;
/// 2005 battle droid classes on the B1 model, the Engineer Droid's orange shoulders first.
const CLASSES: [&str; 5] = ["cis_inf_engineer", "cis_inf_sniper", "cis_inf_marine", "cis_inf_pilot", "cis_inf_rocketeer"];
/// Clone Wars maps tried in order; the earliest prepared one that lists a droid class is used.
const MAPS: [&str; 15] = ["tat2", "nab2", "geo1", "kas2", "mus1", "uta1", "fel1", "kam1", "myg1", "cor1", "dag1", "yav1", "pol1", "tan1", "dea1"];

/// Runs the bake; `Ok` when the folder holds the whole icon set. Nothing is ever shown: the
/// droid is drawn in a context with no window (surfaceless EGL: a GPU's, else Mesa's software
/// device), else in a window that is never mapped (Windows, or X11); with neither, no bake.
pub fn run(opts: &StandaloneOptions, dir: &Path) -> Result<(), String> {
    let start = Instant::now();
    let root = opts.content_dir.clone().ok_or("no content folder")?;
    let design = icon::design(&icon::games(&root)).ok_or("no game is prepared")?;
    let mut inputs = icon::read_inputs(&root);
    if design != art::Design::Swbf1Only {
        let render = match crate::headless::headless() {
            Ok(context) => {
                eprintln!("icon bake: drawing in a {} context", context.kind);
                render_unit(&root, || context.gl())?
            }
            Err(reason) => {
                eprintln!("icon bake: no windowless context ({reason}); trying a window that is never shown");
                hidden_window_render(opts, &root)?
            }
        };
        eprintln!("icon bake: droid drawn {:.1} s after start", start.elapsed().as_secs_f32());
        inputs.unit = Some(art::unit_from_render(&render));
    }
    finish(design, inputs, dir, start)
}

/// An event loop whose windows can stay unmapped: Windows, or X11 (also under a Wayland desktop
/// that runs Xwayland). A Wayland window cannot be hidden, so there is none.
#[cfg(target_os = "linux")]
fn hidden_event_loop() -> Result<winit::event_loop::EventLoop<()>, String> {
    use winit::platform::x11::EventLoopBuilderExtX11;
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return Err("no X display: a Wayland window cannot be kept hidden, so the packaged icon stays".into());
    }
    winit::event_loop::EventLoop::builder().with_x11().build().map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
fn hidden_event_loop() -> Result<winit::event_loop::EventLoop<()>, String> {
    winit::event_loop::EventLoop::builder().build().map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn hidden_event_loop() -> Result<winit::event_loop::EventLoop<()>, String> {
    Err("no hidden window on this system".into())
}

fn hidden_window_render(opts: &StandaloneOptions, root: &Path) -> Result<art::Image, String> {
    let event_loop = hidden_event_loop()?;
    let mut app = BakeApp { opts: opts.clone(), root: root.to_path_buf(), result: None };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())?;
    app.result.unwrap_or_else(|| Err("the hidden window never opened".into()))
}

struct BakeApp {
    opts: StandaloneOptions,
    root: PathBuf,
    result: Option<Result<art::Image, String>>,
}

impl ApplicationHandler for BakeApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.result.is_none() {
            // Never mapped: X11 and Windows keep an invisible window off the screen.
            let attrs = Window::default_attributes()
                .with_title("Battlefront Eternal")
                .with_inner_size(PhysicalSize::new(320u32, 240u32))
                .with_visible(false)
                .with_active(false);
            self.result = Some(super::open_gl_window(event_loop, attrs, self.opts.desktop_gl).and_then(|frame| {
                let shown = frame.window.is_visible().unwrap_or(false);
                if shown {
                    return Err("the bake's window would be shown".into());
                }
                render_unit(&self.root, || super::gl_context(&frame.display))
            }));
            event_loop.exit();
        }
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

fn finish(design: art::Design, inputs: art::Inputs, dir: &Path, start: Instant) -> Result<(), String> {
    let full = art::compose(design, &inputs, art::SIZE)?;
    icon::write_set(dir, &full)?;
    eprintln!(
        "icon bake: {design:?} written in {:.1} s (2004 backdrop {}, 2005 title art {}, emblem {})",
        start.elapsed().as_secs_f32(),
        size_of(&inputs.swbf1_backdrop),
        size_of(&inputs.swbf2_title),
        size_of(&inputs.emblem),
    );
    Ok(())
}

fn size_of(img: &Option<art::Image>) -> String {
    img.as_ref().map_or_else(|| "missing (theme plate)".into(), |i| format!("{}x{}", i.width, i.height))
}

/// The camera: 26 degree field, looking down -Z from 400 m above the map's origin, as the
/// design is framed (the droid 1.6 m away, turned 1 radian, 6 cm left).
fn view(scene: &Scene, base: &crate::scene::View) -> crate::scene::View {
    let mut view = *base;
    let (fov, near, far) = (26f64.to_radians(), 0.05, 4000.);
    let f = 1. / (fov / 2.).tan();
    let projection = [f, 0., 0., 0., 0., f, 0., 0., 0., 0., (far + near) / (near - far), -1., 0., 0., 2. * far * near / (near - far), 0.];
    let eye = [0., 400., 0.];
    let world_to_camera = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., -eye[0], -eye[1], -eye[2], 1.];
    view.values[..16].copy_from_slice(&projection);
    view.values[16..32].copy_from_slice(&world_to_camera);
    let at = bfe_render::shader::FRAME_OFFSETS[bfe_render::shader::FRAME_MEMBERS
        .iter()
        .position(|(name, _)| *name == "cameraPosition")
        .unwrap_or(2)];
    view.values[at..at + 3].copy_from_slice(&eye);
    scene.apply_authored_planes(&mut view);
    view
}

/// The droid alone on a transparent background, top row first.
fn render_unit(root: &Path, mut load: impl FnMut() -> glow::Context) -> Result<art::Image, String> {
    let swbf2 = bfe_content::layout::family_dir(root, GameFamily::Swbf2);
    let textures = TextureOptions::discover(&load(), false);
    let mut last = String::from("no Clone Wars map is prepared");
    for map in MAPS {
        if !swbf2.join("maps").join(map).is_dir() {
            continue;
        }
        let query = format!("map=swbf2/{map}&era=cw&mode=con");
        let prepared = match Scene::prepare_characters(&swbf2, &query, textures, false) {
            Ok(p) => p,
            Err(e) => {
                last = format!("{map}: {e}");
                continue;
            }
        };
        let (mut scene, camera) = crate::loading_work::finish(Scene::open_prepared(prepared, [SIDE, SIDE], &mut load))?;
        let Some(model) = scene.characters.as_ref().and_then(|a| CLASSES.iter().find_map(|c| a.named(c))) else {
            last = format!("{map}: no battle droid class");
            continue;
        };
        let view = view(&scene, camera.snapshot());
        let mut draw = |tick: u32, position: [f64; 3]| -> Result<art::Image, String> {
            let actors = scene.characters.as_mut().ok_or("no characters")?;
            actors.clear();
            actors.publish((1, tick), model, State { tick, discontinuity: true, position, yaw: 1.0, ..Default::default() });
            actors.at(f64::from(tick));
            // Read from the scene's own canvas; a windowless context has no screen to show it on.
            scene.draw(&view)?;
            let rows = scene.pixels()?;
            // OpenGL's rows run bottom to top.
            let stride = SIDE as usize * 4;
            let flipped: Vec<u8> = rows.chunks_exact(stride).rev().flatten().copied().collect();
            art::Image::from_rgba8(SIDE as usize, SIDE as usize, &flipped).ok_or_else(|| "bad picture".to_string())
        };
        let with = draw(1, [-0.06, 400. - 1.55, -1.6])?;
        let without = draw(2, [0., 400., 50.])?;
        let mut unit = art::unit_from_pair(&with, &without)?;
        // The difference picture's colour is the drawn droid; its alpha is the outline.
        for p in &mut unit.px {
            if p[3] == 0. {
                *p = [0.; 4];
            }
        }
        return Ok(unit);
    }
    Err(last)
}
