//! Integration tests of native content admission that can share one program,
//! so the crate is linked once for all of them instead of once each. Each
//! file is a module: run one with
//! `cargo test -p bfe-content-native --test content_suite -- <file>::`.
//!
//! Files that install their own global allocator (`character_rigs`,
//! `placed_plants`, `space_pilots`) stay separate programs beside this folder.

mod character_movement;
mod fixtures;
mod scripted_loader;
mod setup;
mod soldier_admission;
mod swbf1_corpus_fixture;
mod swbf1_regression;
mod swbf2_agreement;
mod swbf2_effects;
mod swbf2_fish;
mod swbf2_loader;
mod swbf2_nav;
mod swbf2_opening;
mod swbf2_throw;
