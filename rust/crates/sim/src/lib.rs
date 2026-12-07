//! Acyclic pure-data simulation crate for ORPHEUS.
//!
//! Zero dependency on `orpheus-lobby`, `orpheus-bnet`, `orpheus-casc`,
//! `orpheus-inspector`, `orpheus-assets`, networking sockets, or wall-clock
//! timers. Provides orthogonal `bevy_ecs` components, room resources, the
//! deterministic 7-stage Command-Frame pipeline, the unified `RoomScriptWorld`
//! StateScript host, and the full combat/replication/scene simulation runtime.

#![forbid(unsafe_code)]

pub use orpheus_content::{catalog, game_heroes, skin_resolver};
pub use orpheus_physics::{
    collision_cache, collision_index, collision_scene, contact_body, contact_cache, contact_gjk,
    contact_hull, contact_manifolds, contact_math, contact_mesh, contact_round, contact_solver,
    contact_triangle, contact_world, mover, mover_correction, mover_ground, mover_kinematics,
    mover_modifiers, mover_posture, mover_settings, nav_chunks, navigation, static_ray,
};
pub use orpheus_runtime as runtime;
pub use orpheus_statescript::{
    script_codecs, script_destination, script_entity_state, script_expr, script_graph, script_init,
    script_modifiers, script_runtime, script_voice, script_wire,
};
pub use orpheus_wire::{
    bits, commands, game_link, jam_cipher, jam_codec, jam_framing, jam_handshake,
};

pub mod deadeye;
pub mod ecs;
pub mod entity_script_host;
pub mod facing;
pub mod hero_ability_rules;
pub mod linked_aim;
pub mod pipeline;
pub mod pvp_rules;
pub mod weapon_spread;

pub use ecs as sim_ecs;
pub use pipeline as sim_pipeline;

mod actor_voice;
#[cfg(feature = "lua-debug")]
pub mod ai_script;
mod anim_timing;
mod body_ruleset;
pub mod combat_voice;
#[cfg(any(test, feature = "inspector", feature = "test-support"))]
pub mod debug_geometry;
pub mod game_body;
pub mod game_bots;
pub mod game_clock;
pub mod game_combat;
pub mod game_combat_messages;
pub mod game_content;
pub mod game_controller;
pub mod game_debug;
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
pub mod game_replication;
pub mod game_stats;
pub mod game_timing;
#[cfg(test)]
pub(crate) mod lockstep;
pub mod map_environment;
pub mod match_scene;
#[cfg(feature = "lua-mods")]
pub mod mod_script;
#[cfg(test)]
mod mover_correction_tests;
pub mod npc_catalog;
#[cfg(feature = "inspector")]
pub mod owner_trace;
pub mod patrol_script;
pub mod projectile_flight;
pub mod projectile_wire;
pub mod pve_encounter;
pub mod pvp_mode;
pub mod room_primitives;
mod room_script_world;
pub mod scene_assets;
mod script_control;
pub mod script_enemy;
#[cfg(test)]
mod script_init_host_tests;
pub mod script_player;
pub mod script_snapshot_wire;
pub mod script_stream;
pub mod vitals;
pub mod world;

#[cfg(test)]
mod dag_tests {
    #[test]
    fn sim_crate_has_zero_dependency_on_lobby() {
        let manifest = include_str!("../Cargo.toml");
        for forbidden in [
            "orpheus-lobby",
            "orpheus-bnet",
            "orpheus-casc",
            "orpheus-inspector",
            "orpheus-assets",
        ] {
            assert!(
                !manifest.contains(forbidden),
                "orpheus-sim must never depend on {forbidden}"
            );
        }
    }
}
