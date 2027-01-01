//! Native desktop platform crate for Battlefront Eternal (`bfe-desktop`).
//! Desktop modules for paths, settings, discovery, preparation,
//! archives, updates, launch handoff, rich presence, local server hosting,
//! Steam, and Linux integration.
//! Used by `bfe-client` on Windows and Linux.

use basis_transcode as _;

pub mod archive;
pub mod bug_report;
pub mod busy;
pub mod discover;
pub mod host;
pub mod icon;
pub mod launch;
pub mod linux_integration;
pub mod menu_music;
pub mod mods;
pub mod moved;
pub mod pack;
pub mod paths;
pub mod prepare;
pub mod presence;
pub mod reprepare;
pub mod settings;
mod sound_health;
pub mod steam;
pub mod swbf2_tree;
pub mod update;
#[cfg(test)]
mod test_programs;
