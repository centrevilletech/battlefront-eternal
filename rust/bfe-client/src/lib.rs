//! Native device hosts. Simulation and presentation own their state behind
//! World; this crate supplies clocks and generated command records.
extern crate self as bfe_client;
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

pub mod app;
mod graphics;

// UI-free parts of the game window that the battle code uses too.
mod appearance;
mod bench_trace;
mod captions;
mod desktop_paths;
mod fallback_font;
mod frame_log;
mod page_surfaces;
mod rgba_texture;
mod rumble;
mod spawn_answer;

/// The first argument that makes the client the 2005 mission recorder the preparation tools run
/// (`bfe-script-tool`'s commands follow it).
pub const MISSION_RECORDER_ARG: &str = "--mission-recorder";
pub mod audio;
pub mod canvas;
mod canopies;
mod floor_shadow;
mod glyph_page;
mod lamps;
pub mod generated_input;
pub mod host;
pub mod hud_sync;
pub mod input;
pub mod input_family;
pub mod local;
pub mod headless;
mod loading_work;
mod particle_worker;
mod menu_models;
pub mod online;
mod portals;
pub mod render_bridge;
pub mod resources;
pub mod scene;
mod spectator;
pub mod session;
pub mod sound;
mod static_scene;
mod look;
mod characters;
mod water_host;
mod ocean_host;
mod storm_host;
mod sun_host;
mod sky_host;
mod world_anim;

mod shadows;
