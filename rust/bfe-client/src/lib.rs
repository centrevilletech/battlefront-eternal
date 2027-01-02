//! Native device hosts. Simulation and presentation own their state behind
//! World; this crate supplies clocks and generated command records. Everything but the menus
//! (`app`) is in bfe-client-core, re-exported here under its old paths.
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
pub use bfe_client_core::client_log;

pub mod app;

pub use bfe_client_core::{
    audio, canvas, generated_input, headless, host, hud_sync, input, input_family, local, online, render_bridge,
    resources, scene, session, sound, MISSION_RECORDER_ARG,
};
// What only the menus use.
use bfe_client_core::{
    appearance, bench_trace, captions, characters, desktop_paths, fallback_font, frame_log, glyph_page, graphics,
    loading_work, menu_models, page_surfaces, particle_worker, rgba_texture, rumble, spawn_answer, spectator, sun_host,
    water_host,
};
