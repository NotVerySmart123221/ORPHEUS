//! ORPHEUS protocol and server components for retail build 104319.

#![forbid(unsafe_code)]

pub use orpheus_bnet::{bnet_protocol, bnet_rpc, bnet_service, bnet_session_key};
pub use orpheus_content::{catalog, game_heroes, skin_resolver};
pub use orpheus_core::service_tcp;
pub use orpheus_lobby::{
    accounts, battle_tag_query, collection, lobby_arcade, lobby_celebrations, lobby_chat,
    lobby_clock, lobby_custom_room, lobby_gallery, lobby_login, lobby_lootbox, lobby_menu,
    lobby_mode_rules, lobby_party, lobby_passes, lobby_player_messages, lobby_presence,
    lobby_ranked, lobby_session, lobby_transport, match_handoff, queue_catalog, retail_templates,
};
pub use orpheus_physics::{
    collision_cache, collision_index, collision_scene, contact_body, contact_cache, contact_gjk,
    contact_hull, contact_manifolds, contact_math, contact_mesh, contact_round, contact_solver,
    contact_triangle, contact_world, mover, mover_correction, mover_ground, mover_kinematics,
    mover_modifiers, mover_posture, mover_settings, nav_chunks, navigation, static_ray,
};
pub use orpheus_runtime as runtime;
pub use orpheus_sim::{
    ecs as sim_ecs, entity_script_host, facing, hero_ability_rules, linked_aim,
    pipeline as sim_pipeline, weapon_spread,
};
pub use orpheus_statescript::{
    script_codecs, script_destination, script_entity_state, script_expr, script_graph, script_init,
    script_modifiers, script_runtime, script_voice, script_wire,
};
pub use orpheus_wire::{
    bits, commands, game_link, jam_cipher, jam_codec, jam_framing, jam_handshake,
};

mod actor_voice;
#[cfg(feature = "lua-debug")]
mod ai_script;
mod anim_timing;
mod body_ruleset;
pub mod combat_voice;
#[cfg(any(test, feature = "inspector"))]
mod debug_geometry;
#[cfg(feature = "inspector")]
pub(crate) use orpheus_inspector as debug_http;
#[cfg(all(test, feature = "inspector"))]
mod debug_http_tests;
pub mod game_body;
pub mod game_bots;
pub mod game_clock;
mod game_combat;
pub mod game_combat_messages;
pub mod game_connection;
pub mod game_content;
pub mod game_controller;
mod game_debug;
pub mod game_egress;
pub mod game_hitscan;
pub mod game_ingress;
pub mod game_instance;
pub mod game_messages;
pub mod game_parameters;
pub mod game_params;
pub mod game_pools;
pub mod game_progression;
pub mod game_projectiles;
pub mod game_replay;
mod game_replication;
pub mod game_service;
pub mod game_stats;
mod game_timing;
pub mod lobby_practice;
#[cfg(test)]
mod lobby_session_sim_tests;
#[cfg(test)]
pub(crate) mod lockstep;
mod map_environment;
pub mod match_scene;
#[cfg(feature = "lua-mods")]
pub mod mod_script;
#[cfg(test)]
mod mover_correction_tests;
pub mod npc_catalog;
#[cfg(feature = "inspector")]
mod owner_trace;
mod patrol_script;
pub mod projectile_flight;
pub mod projectile_wire;
mod pve_encounter;
pub mod pvp_mode;
pub mod room_primitives;
mod room_script_world;
pub mod scene_assets;
mod script_control;
mod script_enemy;
#[cfg(test)]
mod script_init_host_tests;
mod script_player;
pub mod script_snapshot_wire;
pub mod script_stream;
pub mod server;
pub mod vitals;
pub mod world;
