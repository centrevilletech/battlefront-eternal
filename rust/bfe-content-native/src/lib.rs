#![forbid(unsafe_code)]

//! Prepared assets enter through one native admission boundary. Files, JSON,
//! binary geometry and encoded images are cold work; drawing receives stable
//! numeric resources and borrowed presentation/collision content.
pub mod capes;
pub mod effects;
pub mod geometry;
mod inspection;
pub mod loader;
pub mod map;
pub mod textures;
pub mod units;
pub use bfe_content::GameFamily;
pub use bfe_content_admission::{fingerprint, missions, mod_play, setup};
pub use loader::{BattleContent, Loader};
pub use map::AdmittedMap;

pub mod placed;
pub mod foliage;
pub mod water;
pub mod haze;
mod domes;

pub mod pad;

mod riders;

pub mod animation2;
pub mod looks;
