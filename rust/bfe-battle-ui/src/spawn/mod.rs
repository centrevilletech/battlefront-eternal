//! Classic spawn screen module (`src/spawn-screen/`).
//!
//! Groups the pure state machine (`model`), startup URL/mission policy (`policy`),
//! keyboard/mouse input state (`input`), 2004 `ifs_spawndisplay` 9-slice and
//! tilted-window geometry (`layout`), HUD quad and 3D hologram/preview view
//! (`view`), and top-level controller (`controller`).
//! All submodules re-export their public types and constants at the `spawn`
//! root so callers can import from `bfe_battle_ui::spawn::*` or the crate root.

pub mod controller;
pub mod input;
pub mod layout;
pub mod map_labels;
pub mod map_scale;
pub mod model;
pub mod policy;
pub mod view;

pub use controller::SpawnScreenController;
pub use input::{SpawnHitTarget, SpawnInput, SpawnInputAction, TAB_REPEAT};
pub use layout::{
    classic_layout, spawn_layout_for_family, ClassSlotLayout, ClassicSpawnLayout, COMMIT_WAIT,
    SLOTS,
};
pub use map_labels::{place_map_labels, MapLabel, MapLabels, MapPost, MapView};
pub use map_scale::{
    classic_map_metrics, spawn_map_metrics,
    SpawnMapMetrics, DEFAULT_POST_MAP_SCALE, MAX_HIT_PHYS, MAX_ICON_PHYS, MAX_LABEL_FONT_PHYS,
    MAX_RING_PHYS, MIN_HIT_LOGICAL, MIN_HIT_PHYS, MIN_ICON_PHYS, MIN_LABEL_FONT_PHYS,
    MIN_RING_PHYS,
};
pub use model::{
    choose_frontline_post, human_entry, queue_human_command, CameraShot, HumanCommand,
    HumanSpawnFacts, OpenReason, PostChangeReason, SpawnClassEntry, SpawnEvent, SpawnModel,
    SpawnPort, SpawnPostEntry, SpawnRequest, SpawnState, SpawnTeamFacts, TeamSwitchSource,
    HUMAN_COMMAND_LIMIT, NAME_LIMIT,
};
pub use policy::{
    playable_classes, side_of_class, spawn_policy, spawn_policy_from_query, team_of_class,
    AutoSpawnPick, MissionSpec, MissionTeamSpec, SpawnParams, SpawnPolicy, DEFAULT_UNIT,
};
pub use view::{
    fallback_logo_for_side, spawn_map_place, ClassicSpawnView, MapProjection, Spawn3dPlacement,
    SpawnLogoPlacement, SpawnMapPlacement, SpawnSound,
};

#[cfg(test)]
mod launcher_tests;
