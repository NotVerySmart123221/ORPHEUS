//! Unified 104319 physics: collision scene, GJK/EPA contact solver, character mover,
//! posture/ground kinematics, owner correction history, and `0x12` navigation chunk loaders.

#![forbid(unsafe_code)]

pub use orpheus_collision::{
    collision_cache, collision_index, collision_scene, contact_body, contact_cache, contact_gjk,
    contact_hull, contact_manifolds, contact_math, contact_mesh, contact_round, contact_solver,
    contact_triangle, contact_world, navigation, static_ray, surface_mask,
};

pub(crate) mod world {
    pub use orpheus_core::{Movement, NO_INPUT};
    pub use orpheus_statescript::script_runtime::POSITION_UNITS;
}
pub(crate) use orpheus_statescript::script_init;
pub(crate) use orpheus_wire::commands;

pub mod mover;
pub mod mover_correction;
pub mod mover_ground;
pub mod mover_kinematics;
pub mod mover_modifiers;
pub mod mover_posture;
pub mod mover_settings;
pub mod nav_chunks;
pub mod nav_pathfinding;
