//! Acyclic pure-data simulation crate for ORPHEUS.
//!
//! Zero dependency on `orpheus-lobby`, networking sockets, or wall-clock timers.
//! Provides orthogonal `bevy_ecs` components, room resources, the deterministic
//! 7-stage Command-Frame pipeline, and the unified `EntityScriptHost` shared
//! across human players, AI heroes, training bots, PvE units, and deployables.

#![forbid(unsafe_code)]

pub(crate) use orpheus_collision::static_ray;
pub(crate) use orpheus_statescript::{script_expr, script_graph, script_init, script_wire};

pub mod ecs;
pub mod entity_script_host;
pub mod facing;
pub mod hero_ability_rules;
pub mod linked_aim;
pub mod pipeline;
pub mod weapon_spread;

#[cfg(test)]
mod dag_tests {
    #[test]
    fn sim_crate_has_zero_dependency_on_lobby() {
        let manifest = include_str!("../Cargo.toml");
        assert!(
            !manifest.contains("orpheus-lobby"),
            "orpheus-sim must never depend on orpheus-lobby"
        );
    }
}
