//! The client's battle, network, drawing and device code: everything of `bfe-client` but its
//! menus (`app`), which need the generated interface. This crate builds beside the interface,
//! and bfe-client re-exports its modules under their old paths.
// `say!` and `counted!`, the messages of the text language on screen.
#[macro_use]
extern crate bfe_render;

// Count allocations in the library's measure_thread tests as in the integration tests.
#[cfg(test)]
#[global_allocator]
static ALLOCATOR: bfe_test_alloc::Counting = bfe_test_alloc::Counting::new();

/// What this crate prints is also kept for a bug report (`client_log`): the same line on the
/// console, and the newest lines of the session in memory.
macro_rules! eprintln {
    () => { $crate::client_log::line(format_args!("")) };
    ($($arg:tt)*) => { $crate::client_log::line(format_args!($($arg)*)) };
}
pub mod client_log;

pub mod graphics;

// UI-free parts of the game window that the battle code uses too.
pub mod appearance;
pub mod bench_trace;
pub mod captions;
pub mod desktop_paths;
pub mod fallback_font;
pub mod frame_log;
pub mod page_surfaces;
pub mod rgba_texture;
pub mod rumble;
pub mod spawn_answer;

/// The first argument that makes the client the 2005 mission recorder the preparation tools run
/// (`bfe-script-tool`'s commands follow it).
pub const MISSION_RECORDER_ARG: &str = "--mission-recorder";
pub mod audio;
pub mod canvas;
mod canopies;
mod floor_shadow;
pub mod glyph_page;
mod lamps;
pub mod generated_input;
pub mod host;
pub mod hud_sync;
pub mod input;
pub mod input_family;
pub mod local;
pub mod headless;
pub mod loading_work;
pub mod particle_worker;
pub mod menu_models;
pub mod online;
mod portals;
pub mod render_bridge;
pub mod resources;
pub mod scene;
pub mod spectator;
pub mod session;
pub mod sound;
mod static_scene;
mod look;
pub mod characters;
pub mod water_host;
mod ocean_host;
mod storm_host;
pub mod sun_host;
mod sky_host;
mod world_anim;

mod shadows;
