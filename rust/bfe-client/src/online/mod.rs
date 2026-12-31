//! Direct online battle host. The server supplies snapshots and accepts input;
//! this owner runs no authoritative simulation and never creates a world.
pub mod blades;
pub(crate) mod body_reach;
pub mod client;
pub mod chat;
pub(crate) mod capes;
pub mod clock;
pub mod feedback;
pub mod flags;
pub mod index;
pub mod info;
pub mod input;
pub mod lobby;
pub mod lobby_client;
pub mod match2005;
pub mod mission;
pub mod receiver;
pub mod recording;
pub mod stream_player;
pub mod selection;
pub mod sitout;
pub mod replay;
pub mod replicas;
pub(crate) mod ship_gun;
pub mod space_receiver;
pub mod space_hulls;
pub mod unit_light;

pub mod checkpoint;

pub mod hulls;

pub mod props;
pub mod publications;

pub mod hud;
mod hud_feed;
pub mod post_names;
mod hud_target;
mod reticle_vectors;

pub mod models;

pub mod items;

pub mod sound;
pub mod sound_data;
pub mod sound_data_swbf2;
pub mod sound_output;
pub mod enhanced_audio;

pub mod combat;
mod debris;
pub mod destruction;
mod effects;
pub mod jetpacks;
pub mod fountains;
pub mod hull_effects;
pub mod lightning;
pub(crate) mod mounted_feedback;
pub mod map_effects;
pub(crate) mod shields;
pub(crate) mod holograms;
mod lights;
pub mod particles;
pub(crate) mod effect_slots;

pub mod atmosphere;
pub mod steam;
pub mod trails;
pub mod turrets;
pub mod weather;

pub mod cameras;
pub(crate) mod seat_cockpit;

pub mod hull_replay;

mod events;

pub mod first_person;
pub mod first_person2;

pub(crate) mod water;

mod collision;

mod stream_assets;

mod seat_view;

pub mod roster;

pub mod rotation;
pub mod vote;

mod sound_events;

mod own_view;
mod radar;

pub mod shot_aim;

pub mod buildings;

pub mod animated_props;

mod space_doors;

#[cfg(test)]
mod mounted_gun_tests;
#[cfg(test)]
mod recon_latency_tests;
#[cfg(test)]
mod recon_return_tests;
pub(crate) mod ground_doors;
#[cfg(test)]
mod bounds_census;
#[cfg(test)]
mod swbf2_guns_census;
#[cfg(test)]
mod swbf2_ordnance_census;
#[cfg(test)]
mod target_bar_tests;

/// One Enhanced look left to an enabled mod's own (bfe_content::mods_changes), said once as the
/// battle is made so a player's log shows what the mod drew in its place.
pub(crate) fn mod_look(what: &str, name: &str) {
    eprintln!("Enhanced leaves the mod's own {what}: {name}");
}
