#![forbid(unsafe_code)]

//! Prepared battle admission that does not draw: content fingerprints, mission
//! selection, mod play checks and cold battle setup for native hosts.

pub mod fingerprint;
pub mod missions;
pub mod mod_play;
pub mod setup;

pub use bfe_content::GameFamily;
