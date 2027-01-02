//! Integration tests of presentation that can share one program, so the
//! crate is linked once for all of them instead of once each. Each file is
//! a module: run one with
//! `cargo test -p bfe-presentation --test presentation_suite -- <file>::`.
//!
//! Files that install their own global allocator (and `rider_sources`, which
//! defines a counting allocator) stay separate programs beside this folder.

mod arc_lightning;
mod camera_shake;
mod child_axes;
mod circle_spawner;
mod droideka_shield;
mod droideka_trail;
mod fast_trail;
mod hsv_keys;
mod jetpack;
mod lens;
mod model_turn;
mod ordnance_visual;
mod released_input_corpus;
mod vehicle_effects;
mod visual_feet;
