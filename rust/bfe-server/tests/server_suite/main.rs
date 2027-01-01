//! Integration tests of the dedicated server that can share one program, so
//! the server library is linked once for all of them instead of once each.
//! Each file is a module: run one with
//! `cargo test -p bfe-server --test server_suite -- <file>::`.
//!
//! Files that install their own global allocator (`pilot_alloc`,
//! `placed_plants`), install the process-wide player writer singleton
//! (`local_moderation`, `player_reports`), assert process-wide digest
//! counts (`swbf2_start`), start the compiled `bfeserver` binary
//! (`next_battle`, `server_tests`) or measure real-clock flood limits under
//! load (`inbound_limit`) stay separate programs beside this folder.

#[path = "../common/mod.rs"]
mod common;

#[path = "../support/snapshot.rs"]
mod snapshot;

mod blast_table;
mod edge_ack_lanes;
mod family_golden;
mod hero_offer;
mod host_roster;
mod input_corpus;
mod post_change;
mod received_input;
mod relay_rehearsal;
mod self_kills;
mod space_online;
mod swbf2_battles;
mod swbf2_deployables;
mod swbf2_score_target;
mod version_probe;
