//! Orthogonal pure-data `bevy_ecs` components and room resources for the
//! GDC 1024001 simulation architecture.

use std::collections::{BTreeMap, VecDeque};

use bevy_ecs::component::Component;
use bevy_ecs::resource::Resource;
use serde::{Deserialize, Serialize};

/// Unified combat actor family tag across all 4 combat actor types in `RoomSimulation`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Component, Serialize, Deserialize)]
pub enum CombatActorKind {
    Player,
    StockBot,
    EncounterEnemy,
    Deployable,
}

/// Unified pure-data combat actor summary synchronized into `RoomSimulation.world`
/// for single-ECS spatial, targeting, and telemetry queries across all 4 actor families.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct CombatActorSummary {
    pub wire_entity: u32,
    pub kind: CombatActorKind,
    pub team: u8,
    pub position: [f64; 3],
    pub alive: bool,
    pub health: f64,
    pub max_health: f64,
}

/// Pure-data actor identity shared by human players, AI heroes, PvE units, and deployables.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Component, Serialize, Deserialize)]
pub struct IdentityComponent {
    pub wire_entity: u32,
    pub controller_entity: u32,
    pub generation: u64,
    pub hero_guid: u64,
    pub body_guid: u64,
    pub team: u8,
    pub slot: u8,
}

/// Pure-data world-space transform and quantized aim pose.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct TransformPoseComponent {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: i32,
    pub pitch: i32,
    pub eye_height: f64,
    pub grounded: bool,
    pub crouched: bool,
}

/// Pure-data mover kinematic snapshot decoupled from `ContactWorld` solver state.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct CharacterMoverComponent {
    pub collision_category: u16,
    pub walk_speed: f32,
    pub gravity_scale: f32,
    pub speed_scale: f32,
    pub air_ticks: u32,
    pub movement_flags: u16,
}

/// Pure-data health/armor/shield totals synced each command frame.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct VitalsComponent {
    pub health: f64,
    pub max_health: f64,
    pub armour: f64,
    pub max_armour: f64,
    pub shields: f64,
    pub max_shields: f64,
    pub alive: bool,
    pub death_frame: Option<u32>,
}

impl VitalsComponent {
    pub fn total(&self) -> f64 {
        self.health + self.armour + self.shields
    }

    pub fn maximum(&self) -> f64 {
        self.max_health + self.max_armour + self.max_shields
    }
}

/// Pure-data weapon ammo, firing cadence, and ultimate charge snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct WeaponStateComponent {
    pub active_slot: u8,
    pub ammo: i32,
    pub max_ammo: i32,
    pub ultimate_charge: f32,
    pub reloading: bool,
}

/// Pure-data StateScript VM revision and diagnostic telemetry summary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Component, Serialize, Deserialize)]
pub struct StatescriptComponent {
    pub instance_count: u16,
    pub snapshot_revision: u64,
    pub variables_revision: u64,
    pub diagnostics_count: u16,
    pub tolerated_unknowns_count: u16,
}

/// Pure-data hurtbox capsule / rig envelope used by lag-compensated hitscan & projectiles.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct HurtboxRigComponent {
    pub capsule_radius: f64,
    pub capsule_height: f64,
    pub head_radius: f64,
    pub head_offset_y: f64,
}

/// Pure-data possession link (e.g., D.Va Pilot <-> MEKA, Junkrat <-> RIP-Tire).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Component, Serialize, Deserialize)]
pub struct PossessionComponent {
    pub primary_body_guid: u64,
    pub active_body_guid: u64,
    pub possessed_entity: Option<u32>,
}

/// Layer 3 Lua Super-Mod cosmetic override component (zero conflict with Layer 2 OW1 Workshop).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Component, Serialize, Deserialize)]
pub struct SkinOverrideComponent {
    /// Non-zero when overridden by a Layer 3 Lua Super-Mod (`SetSkin`).
    pub skin_guid: Option<u64>,
    /// True when golden weapon override is active (`SetWeaponSkin`).
    pub golden_weapon: Option<bool>,
}

/// Data-driven corpse retirement specification (zero hardcoded unit GUIDs).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Component, Serialize, Deserialize)]
pub struct CorpseLifecycleSpec {
    pub grace_ms: Option<u64>,
}

/// Generic destructible map objective specification.
#[derive(Clone, Copy, Debug, PartialEq, Component, Serialize, Deserialize)]
pub struct DestructibleObjectiveSpec {
    pub entity_wire: u32,
    pub graph_index: u32,
    pub remaining_ratio: f64,
    pub destroyed: bool,
}

// ---------------------------------------------------------------------------
// Room-Level ECS Resources
// ---------------------------------------------------------------------------

/// Authoritative fixed-step command-frame clock (16 ms grid).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Resource)]
pub struct CommandFrameClock {
    pub tick: u32,
    pub now_ms: u64,
    pub frame_ms: u64,
}

impl CommandFrameClock {
    pub const FRAME_MS: u64 = 16;

    pub fn advance(&mut self, tick: u32) {
        self.tick = tick;
        self.frame_ms = Self::FRAME_MS;
        self.now_ms = u64::from(tick) * Self::FRAME_MS;
    }
}

/// Active room mode, map, and ruleset settings resource.
#[derive(Clone, Debug, Default, Resource)]
pub struct MatchRulesResource {
    pub map_guid: u64,
    pub mode_guid: u64,
    pub free_for_all: bool,
    pub friendly_fire: bool,
    pub gravity_scale: f32,
    pub movement_speed_scale: f32,
    pub cooldown_scale: f32,
}

/// Bounded lag-compensation pose history ring indexed by command-frame tick.
#[derive(Clone, Debug, Default, Resource)]
pub struct RewindHistoryResource {
    pub max_frames: usize,
    pub poses: VecDeque<(u32, BTreeMap<u32, [f64; 3]>)>,
}

impl RewindHistoryResource {
    pub fn with_capacity(max_frames: usize) -> Self {
        Self {
            max_frames: max_frames.max(1),
            poses: VecDeque::with_capacity(max_frames.max(1)),
        }
    }

    pub fn record(&mut self, tick: u32, snapshot: BTreeMap<u32, [f64; 3]>) {
        if self.poses.len() >= self.max_frames {
            self.poses.pop_front();
        }
        self.poses.push_back((tick, snapshot));
    }

    pub fn position_at(&self, tick: u32, wire_entity: u32) -> Option<[f64; 3]> {
        self.poses
            .iter()
            .rev()
            .find(|(frame, _)| *frame <= tick)
            .and_then(|(_, map)| map.get(&wire_entity).copied())
    }
}

/// Summary of the current spatial/navigation world attached to the room.
#[derive(Clone, Copy, Debug, Default, Resource)]
pub struct SpatialWorldResource {
    pub has_collision: bool,
    pub has_navigation: bool,
    pub nav_walkable_volumes: usize,
    pub captured_tick: u32,
}

/// Queued combat settlement events produced in Stage 4/5 and consumed by Stage 6 (Workshop/Mods).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueuedCombatEvent {
    pub tick: u32,
    pub attacker: u32,
    pub victim: u32,
    pub damage: f64,
    pub critical: bool,
    pub killed: bool,
}

#[derive(Clone, Debug, Default, Resource)]
pub struct CombatEventQueue {
    pub events: Vec<QueuedCombatEvent>,
}

impl CombatEventQueue {
    pub fn push(&mut self, event: QueuedCombatEvent) {
        self.events.push(event);
    }

    pub fn drain(&mut self) -> Vec<QueuedCombatEvent> {
        std::mem::take(&mut self.events)
    }
}
