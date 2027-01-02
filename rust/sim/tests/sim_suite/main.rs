//! Integration tests of the simulation that can share one program, so the
//! simulation library is linked once for all of them instead of once each.
//! Each file is a module: run one with
//! `cargo test -p sim --test sim_suite -- <file>::`.
//!
//! Files that install their own global allocator and the standalone
//! cross-architecture PR determinism gate (`arm64_determinism`) stay separate
//! programs beside this folder.

#[path = "../crowded/mod.rs"]
mod crowded;

mod admit_ai;
mod admit_battle;
mod admit_combat;
mod admit_fleet;
mod admit_session;
mod admit_units;
mod ai_combat_control;
mod ai_los_clients;
mod ai_nav_reader;
mod bot_names;
mod capture_regions;
mod cast_isolation;
mod combat_impacts;
mod combat_targeting;
mod conquest_post_corpus;
mod droideka_ledges;
mod f2_delta;
mod f2_publication;
mod f2_seats;
mod f4_battlefield;
mod f4_commands;
mod f4_core;
mod f4_fleet_posts;
mod f4_held_bodies;
mod f4_human;
mod f4_human_posts;
mod f4_human_world;
mod f4_live;
mod f4_mobile;
mod f4_observation;
mod f4_owned_tail;
mod f4_ownership;
mod f4_phase;
mod f4_roster;
mod f4_supply;
mod fuzz_2005_records;
mod input_registry;
mod launch_owners;
mod mount_refusal;
mod native_collision;
mod native_consumers;
mod native_movement;
mod native_spawn;
mod released_command_corpus;
mod space_geometry;
mod startup_class;
mod swbf2_combos_real;
mod swbf2_floor_seam;
mod swbf2_stairs_real;
mod unit_construction;
mod unit_tick_combat;
mod wire_crowded_receiver;
mod wire_legacy_bytes;
mod wire_record_checks;
mod wire_released_receiver;
mod wire_space_chain;
mod wire_wide_budget;
mod world_anim_cost;
