#![deny(warnings, clippy::all)]

//! Front-end shell menus (`MAIN MENU`, `SINGLEPLAYER`, `INSTANT ACTION`,
//! `OPTIONS`, `PROFILE MANAGEMENT`, `MULTIPLAYER`, `EXIT TO <system>`), click gate,
//! screen media transitions, shell audio/music, loading timeline, and launch state.
//! Ports `src/shell/*.js`, and `src/mission.js` to native Rust.

pub mod audio;
pub mod data;
pub mod gate;
pub mod launch;
pub mod loading;
pub mod loading2;
pub mod media;
pub mod movies;
pub mod movie_gpu;
pub mod music;
pub mod profile;
pub mod page;
pub mod render;
pub mod screens;
pub mod transition;
pub mod version;
