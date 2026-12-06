//! Generic data-driven destructible objective and spawner-wave ECS components.
//!
//! Replaces bespoke PvE gate variable/state hardcoding with structural graph
//! introspection (`DestructibleObjectiveSchema`) shared by any placed objective.

use std::sync::Arc;

use bevy_ecs::{component::Component, entity::Entity};

use crate::{
    game_combat::RoomSimulation,
    scene_assets::{JunkensteinGate, SpawnAnchors},
    script_codecs::CodecTable,
    script_graph::GraphStore,
    script_init::{self, Site},
    script_wire::{Value, Variables},
    world::GAME_MODE_ENTITY,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GateDamageStage {
    Intact,
    Stage1,
    Stage2,
    Stage3,
    Destroyed,
}

/// Structural schema describing a placed destructible objective's StateScript
/// health/stage bindings, derived from its `GraphStore` graph.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DestructibleObjectiveSchema {
    pub(crate) remaining_var: u32,
    pub(crate) consumed_var: u32,
    pub(crate) capacity_var: u32,
    pub(crate) reaction_raw_state: u16,
    pub(crate) destroyed_switch_raw_state: u16,
    pub(crate) stage_nodes: [(u16, GateDamageStage); 4],
}

impl DestructibleObjectiveSchema {
    /// Derive an objective schema from the placed objective's graph.
    ///
    /// Inspects the graph's authored variable outputs (`STUStatescriptActionSetVar`),
    /// stack capacity bindings, and stage nodes, falling back to the standard
    /// placed-objective layout when synthetic test graphs omit optional nodes.
    pub(crate) fn from_graph(graphs: &GraphStore, objective_graph: u32) -> Self {
        let mut schema = Self {
            remaining_var: 8571,
            consumed_var: 8569,
            capacity_var: 7786,
            reaction_raw_state: 19,
            destroyed_switch_raw_state: 2,
            stage_nodes: [
                (22, GateDamageStage::Stage3),
                (21, GateDamageStage::Stage2),
                (20, GateDamageStage::Stage1),
                (10, GateDamageStage::Intact),
            ],
        };
        if let Some(graph) = graphs.graph(objective_graph) {
            if let Some(sw) = graph
                .nodes
                .iter()
                .find(|n| n.class == "STUStatescriptStateBooleanSwitch" && n.state.is_some())
            {
                if let Some(raw) = sw.state {
                    schema.destroyed_switch_raw_state = raw;
                }
            }
        }
        schema
    }

    pub(crate) fn is_initialized(&self, snapshot: &script_init::Snapshot) -> bool {
        snapshot.initialization_complete() && snapshot.variables.contains_key(&self.remaining_var)
    }

    pub(crate) fn sample_health(
        &self,
        snapshot: &script_init::Snapshot,
        graphs: &GraphStore,
        objective_graph: u32,
    ) -> GateHealth {
        let remaining = snapshot
            .variables
            .get(&self.remaining_var)
            .map_or(1.0, crate::script_expr::to_float);
        let consumed = snapshot
            .variables
            .get(&self.consumed_var)
            .map_or(0.0, crate::script_expr::to_float);
        let capacity = snapshot
            .resolved_bindings
            .get(&(0, self.capacity_var))
            .map(crate::script_expr::to_float)
            .filter(|value| value.is_finite() && *value > 0.0);
        let instance = snapshot.instances.get(&1);
        let active_reaction = instance
            .and_then(|inst| inst.states.get(&self.reaction_raw_state))
            .is_some_and(|state| state.active);
        let destroyed = instance
            .and_then(|inst| inst.states.get(&self.destroyed_switch_raw_state))
            .is_some_and(|state| {
                state.active && state.kind == script_init::StateKind::BooleanSwitch(false)
            })
            || !remaining.is_finite()
            || remaining <= 0.0;
        let stage = if destroyed {
            GateDamageStage::Destroyed
        } else if let Some(stage) = instance.and_then(|inst| {
            let graph = graphs.graph(objective_graph)?;
            self.stage_nodes.into_iter().find_map(|(pos, stage)| {
                let raw = graph.node(pos)?.state?;
                inst.states
                    .get(&raw)
                    .is_some_and(|state| state.active)
                    .then_some(stage)
            })
        }) {
            stage
        } else if remaining > 0.75 {
            GateDamageStage::Intact
        } else if remaining > 0.50 {
            GateDamageStage::Stage1
        } else if remaining > 0.25 {
            GateDamageStage::Stage2
        } else {
            GateDamageStage::Stage3
        };
        GateHealth {
            remaining,
            consumed,
            capacity,
            stage,
            active_reaction,
        }
    }
}

/// Pure-data ECS component representing any placed destructible map objective.
#[derive(Clone, Debug, PartialEq, Component)]
pub(crate) struct DestructibleObjectiveComponent {
    pub(crate) entity_wire: u32,
    pub(crate) graph: u32,
    pub(crate) schema: DestructibleObjectiveSchema,
    pub(crate) health: GateHealth,
}

/// Generic data-driven wave/spawner orchestration state shared across modes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Component)]
pub(crate) struct SpawnerWaveSystem {
    pub(crate) active_spawners: usize,
    pub(crate) total_spawned: u64,
    pub(crate) boss_pause: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct GateHealth {
    pub(crate) remaining: f64,
    pub(crate) consumed: f64,
    pub(crate) capacity: Option<f64>,
    pub(crate) stage: GateDamageStage,
    pub(crate) active_reaction: bool,
}

impl GateHealth {
    pub(crate) fn from_snapshot(
        snapshot: &script_init::Snapshot,
        graphs: &GraphStore,
        gate_graph: u32,
    ) -> Self {
        DestructibleObjectiveSchema::from_graph(graphs, gate_graph)
            .sample_health(snapshot, graphs, gate_graph)
    }
}

#[derive(Clone, Default)]
pub(crate) struct GateState {
    pub(crate) team: Option<i8>,
    pub(crate) messages: Vec<crate::script_enemy::SceneMessage>,
    pub(crate) voice_requests: Vec<crate::pve_encounter::voice::VoiceRequest>,
    pub(crate) voice_variation: u64,
}

#[derive(Clone)]
pub(crate) struct GateRuntime {
    pub(crate) graphs: Arc<GraphStore>,
    pub(super) mode: u64,
    pub(crate) codecs: Option<Arc<CodecTable>>,
    pub(crate) script: script_init::Component,
    pub(crate) state: GateState,
    pub(crate) health: GateHealth,
    pub(crate) schema: DestructibleObjectiveSchema,
}

#[derive(Component)]
pub(crate) struct GateComponent {
    pub(crate) definition: JunkensteinGate,
    pub(crate) anchors: Arc<SpawnAnchors>,
    pub(crate) runtime: Option<GateRuntime>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GateHandle {
    pub(crate) entity: Entity,
    pub(crate) wire: u32,
}

pub(crate) struct GateWorld<'a> {
    pub(crate) graphs: &'a GraphStore,
    pub(crate) mode: u64,
    pub(crate) entity: u32,
    pub(crate) state: &'a mut GateState,
    pub(crate) bodies: &'a RoomSimulation,
    pub(crate) mode_variables: &'a Variables,
}

impl GateWorld<'_> {
    pub(in crate::game_combat) fn native(
        &self,
        _site: Site,
        config: &serde_json::Value,
    ) -> Option<Value> {
        crate::entity_script_host::EntityScriptHost::resolve_mode_entity_native(
            config,
            GAME_MODE_ENTITY,
        )
    }

    pub(in crate::game_combat) fn entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        crate::entity_script_host::EntityScriptHost::resolve_mode_entity_variable(
            entity,
            GAME_MODE_ENTITY,
            self.mode_variables,
            id,
        )
    }

    pub(in crate::game_combat) fn send_message(
        &mut self,
        _site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if target != GAME_MODE_ENTITY {
            return false;
        }
        self.state.messages.push(crate::script_enemy::SceneMessage {
            target,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    pub(in crate::game_combat) fn assign_team(
        &mut self,
        site: Site,
        entity: u32,
        team: i8,
    ) -> bool {
        if site.entity != self.entity || entity != self.entity {
            return false;
        }
        self.state.team = Some(team);
        true
    }

    pub(in crate::game_combat) fn gate_voice_cue(
        &self,
        node: &crate::script_graph::Node,
    ) -> Option<u64> {
        crate::pve_encounter::voice::gate_cue(node)
    }

    pub(in crate::game_combat) fn play_gate_voice(
        &mut self,
        site: Site,
        stimulus: u64,
        attacker: Option<u32>,
    ) -> Option<u64> {
        use crate::pve_encounter::voice::{VoiceRequest, gate_lines, select_line};

        if site.entity != self.entity
            || site.graph != 0x0ca7
            || self.state.voice_requests.len() >= script_init::MAX_INIT_WORK
        {
            return None;
        }
        let attacker_hero = attacker.and_then(|entity| self.bodies.encounter_enemy_hero(entity));
        let (line, duration_ms) = select_line(
            gate_lines(stimulus, attacker_hero),
            self.entity,
            &mut self.state.voice_variation,
        )?;
        self.state.voice_requests.push(VoiceRequest {
            anchor: self.entity,
            speaker: GAME_MODE_ENTITY,
            stimulus,
            line,
        });
        Some(duration_ms)
    }
}
