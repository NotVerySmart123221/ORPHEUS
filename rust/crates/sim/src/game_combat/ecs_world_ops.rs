//! Direct `bevy_ecs::world::World` operations shared between [`RoomSimulation`]
//! and [`crate::room_script_world::RoomScriptWorld`].
//!
//! Because `RoomSimulation` is a pure single-field `{ world: World }` wrapper,
//! mutable room operations move `World` in O(1) via `std::mem::take`, run the
//! authoritative `RoomSimulation` method, and restore `World` before returning.

use std::sync::Arc;

use bevy_ecs::world::World;

use super::{BotState, GateState, RoomActorsIndexResource, RoomSimulation};
use crate::{
    pve_encounter::messages::DefenderMessage,
    room_script_world::{
        RoomScriptWorld,
        components::{
            DirectorEnemySpawner, ScriptEncounterComponent, ScriptEnvResource, ScriptGateComponent,
        },
    },
    scene_assets::{JunkensteinGate, SpawnAnchors},
    script_enemy::EnemySpawn,
    script_graph::GraphStore,
    script_init::{PlayScript, Site},
    script_wire::Variables,
};

impl RoomSimulation {
    pub(crate) fn with_gate_script_world<R>(
        &mut self,
        graphs: Arc<GraphStore>,
        mode: u64,
        entity_wire: u32,
        state: &mut GateState,
        mode_variables: Arc<Variables>,
        f: impl FnOnce(&mut RoomScriptWorld<'_>) -> R,
    ) -> R {
        let mut env = ScriptEnvResource::new(graphs, mode);
        env.mode_variables = mode_variables;
        self.world.insert_resource(env);
        let existing = self.actors_index().gate_handle.map(|h| h.entity);
        let subject = existing.unwrap_or_else(|| self.world.spawn_empty().id());
        self.world.entity_mut(subject).insert(ScriptGateComponent {
            entity: entity_wire,
            team: state.team,
            messages: std::mem::take(&mut state.messages),
            voice_requests: std::mem::take(&mut state.voice_requests),
            voice_variation: state.voice_variation,
        });
        let result = {
            let mut host = RoomScriptWorld::new(&mut self.world, subject);
            f(&mut host)
        };
        if let Some(gate) = self.world.entity_mut(subject).take::<ScriptGateComponent>() {
            state.team = gate.team;
            state.messages = gate.messages;
            state.voice_requests = gate.voice_requests;
            state.voice_variation = gate.voice_variation;
        }
        if existing.is_none() {
            let _ = self.world.despawn(subject);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn with_encounter_script_world<R>(
        &mut self,
        graphs: Arc<GraphStore>,
        mode: u64,
        gate: JunkensteinGate,
        anchors: Arc<SpawnAnchors>,
        gate_variables: Variables,
        director_team: u8,
        difficulty: u64,
        spawner: Option<DirectorEnemySpawner>,
        result_action: &mut Option<Site>,
        screens_complete: &mut bool,
        f: impl FnOnce(&mut RoomScriptWorld<'_>) -> R,
    ) -> R {
        self.world
            .insert_resource(ScriptEnvResource::new(graphs, mode));
        let existing = self.actors_index().encounter_entity;
        let subject = existing.unwrap_or_else(|| self.world.spawn_empty().id());
        self.world
            .entity_mut(subject)
            .insert(ScriptEncounterComponent {
                gate,
                anchors,
                gate_variables,
                director_team,
                difficulty,
                result_action: *result_action,
                screens_complete: *screens_complete,
                spawner,
            });
        let result = {
            let mut host = RoomScriptWorld::new(&mut self.world, subject);
            f(&mut host)
        };
        if let Some(enc) = self
            .world
            .entity_mut(subject)
            .take::<ScriptEncounterComponent>()
        {
            *result_action = enc.result_action;
            *screens_complete = enc.screens_complete;
        }
        if existing.is_none() {
            let _ = self.world.despawn(subject);
        }
        result
    }
}

pub(crate) fn encounter_body_alive_in_world(world: &World, wire_id: u32) -> bool {
    let Some(index) = world.get_resource::<RoomActorsIndexResource>() else {
        return false;
    };
    index
        .by_wire
        .get(&wire_id)
        .and_then(|&entity| world.get::<BotState>(entity))
        .is_some_and(|state| !state.bot.dead && state.vitals.death().is_none())
}

pub(crate) fn encounter_enemy_hero_in_world(world: &World, wire_id: u32) -> Option<u64> {
    let index = world.get_resource::<RoomActorsIndexResource>()?;
    let state = world.get::<BotState>(*index.by_wire.get(&wire_id)?)?;
    Some(state.enemy.as_ref()?.binding.hero)
}

pub(crate) fn encounter_possessor_in_world(world: &World, body: u32) -> Option<u32> {
    let index = world.get_resource::<RoomActorsIndexResource>()?;
    let state = world.get::<BotState>(*index.by_wire.get(&body)?)?;
    let enemy = state.enemy.as_ref()?;
    (!state.bot.dead && state.vitals.death().is_none() && enemy.fault.is_none())
        .then_some(enemy.binding.controller)
}

pub(crate) fn encounter_body_has_target_tag_in_world(
    world: &World,
    body: u32,
    tag: u64,
) -> Option<bool> {
    let index = world.get_resource::<RoomActorsIndexResource>()?;
    let state = world.get::<BotState>(*index.by_wire.get(&body)?)?;
    let enemy = state.enemy.as_ref()?;
    enemy
        .scripts
        .body_has_target_tag(&enemy.graphs, &enemy.binding, tag)
}

pub(crate) fn create_enemy_in_world(
    world: &mut World,
    spawn: EnemySpawn<'_>,
) -> Result<u32, String> {
    let mut sim = RoomSimulation {
        world: std::mem::take(world),
    };
    let result = sim.create_enemy(spawn);
    *world = sim.world;
    result
}

pub(crate) fn queue_encounter_wave_in_world(
    world: &mut World,
    caller: Site,
    controller: u32,
    request: PlayScript,
) -> bool {
    let mut sim = RoomSimulation {
        world: std::mem::take(world),
    };
    let result = sim.queue_encounter_wave(caller, controller, request);
    *world = sim.world;
    result
}

pub(crate) fn queue_enemy_result_in_world(world: &mut World, parameters: &Variables) {
    let mut sim = RoomSimulation {
        world: std::mem::take(world),
    };
    sim.queue_enemy_result(parameters);
    *world = sim.world;
}

pub(crate) fn queue_defender_message_in_world(
    world: &mut World,
    message: DefenderMessage,
) -> bool {
    let mut sim = RoomSimulation {
        world: std::mem::take(world),
    };
    let result = sim.queue_defender_message(message);
    *world = sim.world;
    result
}
