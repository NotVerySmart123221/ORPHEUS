//! ORPHEUS protocol and server components for retail build 104319.

#![forbid(unsafe_code)]

pub use orpheus_bnet::{bnet_protocol, bnet_rpc, bnet_service, bnet_session_key};
pub use orpheus_content::{catalog, game_heroes, skin_resolver};
pub use orpheus_core::service_tcp;
#[cfg(feature = "inspector")]
pub(crate) use orpheus_inspector as debug_http;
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
#[cfg(feature = "lua-debug")]
pub use orpheus_sim::ai_script;
#[cfg(any(test, feature = "inspector"))]
pub use orpheus_sim::debug_geometry;
#[cfg(feature = "lua-mods")]
pub use orpheus_sim::mod_script;
#[cfg(feature = "inspector")]
pub use orpheus_sim::owner_trace;
pub use orpheus_sim::{
    combat_voice, ecs as sim_ecs, entity_script_host, facing, game_body, game_bots, game_clock,
    game_combat, game_combat_messages, game_content, game_controller, game_debug, game_egress,
    game_hitscan, game_ingress, game_instance, game_messages, game_parameters, game_params,
    game_pools, game_progression, game_projectiles, game_replay, game_replication, game_stats,
    game_timing, hero_ability_rules, linked_aim, map_environment, match_scene, npc_catalog,
    patrol_script, pipeline as sim_pipeline, projectile_flight, projectile_wire, pve_encounter,
    pvp_mode, room_primitives, scene_assets, script_enemy, script_player, script_snapshot_wire,
    script_stream, vitals, weapon_spread, world,
};
pub use orpheus_statescript::{
    script_codecs, script_destination, script_entity_state, script_expr, script_graph, script_init,
    script_modifiers, script_runtime, script_voice, script_wire,
};
pub use orpheus_wire::{
    bits, commands, game_link, jam_cipher, jam_codec, jam_framing, jam_handshake,
};

#[cfg(all(test, feature = "inspector"))]
mod debug_http_tests;
pub mod game_connection;
#[cfg(test)]
mod game_replication_lobby_tests;
pub mod game_service;
pub mod lobby_practice;
#[cfg(test)]
mod lobby_session_sim_tests;
pub mod server;
