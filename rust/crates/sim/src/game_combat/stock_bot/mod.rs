//! Minimal generic body StateScript host for non-encounter room bots.
//!
//! Used by Practice Range stock bots when the runtime pack carries authored
//! entity definitions (such as `0x0C18` -> `0x0D24` nameplates).

use std::{
    collections::{BTreeMap, HashMap},
    f64::consts::TAU,
    sync::Arc,
};

use bevy_ecs::{entity::Entity, world::World as EcsWorld};
use serde_json::Value as Json;

use super::{
    RoomScriptRequest, RoomScriptRequests, RoomSpatialFrame,
    observed_projectiles::{ObservedShot, StockShotBatch},
};
use crate::{
    commands::Command,
    game_bots::Bot,
    game_projectiles::predicted_sync,
    mover::sample_movement_flags,
    room_script_world::{
        RoomScriptWorld,
        components::{
            ScriptAiControlComponent, ScriptEnvResource, ScriptMotionOutboxComponent,
            ScriptPoseComponent, ScriptRequestsOutboxComponent, ScriptSubjectComponent,
            ScriptTagsAndModsComponent, ScriptVitalsComponent,
        },
    },
    script_codecs::CodecTable,
    script_enemy::projectile_pattern,
    script_graph::{GraphStore, graph_asset_index},
    script_init::{
        self, Component, HUD_MAX_HEALTH, InitFault, Issue, MAX_INIT_WORK, MovementSample,
        OWNER_HEALTH, RoomMessage, Root, TargetTagEffects,
    },
    script_runtime::held_button_mask,
    script_snapshot_wire::{SceneProjection, SnapshotEncoder, View},
    script_wire::{Value, Variables},
    vitals::{Death, Vitals},
};

#[cfg(test)]
mod tests;

const HUD_HEALTH: u32 = 1732;
const RESET_MESSAGE: u64 = 0x0240_0000_0000_0013;
const HEALED_MESSAGE: u64 = 0x0240_0000_0000_003e;
const RESURRECTED_MESSAGE: u64 = 0x0240_0000_0000_006b;
const HELLO_MESSAGE: u64 = 0x0240_0000_0000_0b9c;
const YAW_UNITS: f64 = 65_536.0;

#[derive(Clone)]
pub(crate) struct StockBotCatalog {
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) codecs: Arc<CodecTable>,
    pub(crate) mode: u64,
    pub(crate) anim_timing: Option<Arc<crate::anim_timing::AnimationTiming>>,
}

mod script;
pub(in crate::game_combat) use script::{BodyEntry, StockBotScript};
