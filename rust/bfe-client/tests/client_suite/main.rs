//! Integration tests of the client that can share one program, so the client is linked
//! once for all of them instead of once each. Each file is a module: run one with
//! `cargo test -p bfe-client --test client_suite -- <file>::`.
//!
//! Programs that install their own allocator, write the process environment, time
//! themselves against other load or need a process of their own stay separate files
//! beside this folder.

mod ambience_schedule;
mod audio_loudness;
mod audio_regression;
mod character_clock;
mod controls_compat;
mod controls_sweep;
mod developer_deployment;
mod developer_missions;
mod fake_console;
mod family_golden;
mod gameplay_rules;
mod mods_singleplayer;
mod released_discovery;
mod settings_saves;
mod swbf2_audio_proof;
mod swbf2_guided_rocket;
mod swbf2_missions;
mod swbf2_parity_behaviour;
mod swbf2_parked_hulls;
mod swbf2_player;
mod swbf2_walk;
mod tick_cost;
mod weapon_sweep;
