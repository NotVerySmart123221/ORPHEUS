//! Room-owned generic destructible objective and encounter state inside `RoomSimulation`'s ECS world.

mod objective;

#[cfg(test)]
pub(crate) use self::objective::GateDamageStage;
pub(crate) use self::objective::{
    DestructibleObjectiveComponent, DestructibleObjectiveSchema, GateComponent, GateHandle,
    GateHealth, GateRuntime, GateState, SpawnerWaveSystem,
};

use std::{collections::BTreeSet, io, sync::Arc};

use bevy_ecs::{component::Component, entity::Entity};

use crate::{
    bits::BitWriter,
    collision_scene::CollisionScene,
    game_combat::{CombatError, RoomSimulation},
    game_heroes::HeroCatalog,
    mover_settings::{MoverCatalog, MoverSettings},
    pve_encounter::messages::POST_MATCH_PHASE,
    pve_encounter::spawn::SpawnSearches,
    scene_assets::{JunkensteinGate, SpawnAnchors},
    script_codecs::CodecTable,
    script_graph::GraphStore,
    script_init::{self, InitFault, Site},
    script_snapshot_wire::{
        COUNTDOWN_STATES, COUNTDOWN_VAR, CountdownFrame, ProjectedSnapshot, SceneProjection,
        SnapshotEncoder, encounter_countdown_delta, encounter_message_delta,
        encounter_states_delta, mode_action_delta,
    },
    script_wire::{Value, Variables},
    world::{Component as WireComponent, ComponentValue, GAME_MODE_ENTITY},
};

pub const ENCOUNTER_INSTANCE: u16 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncounterPhase {
    PendingStart,
    Countdown,
    Active,
    PostMatch,
    Complete,
}

impl EncounterPhase {
    pub fn from_state(
        first_tick: Option<u32>,
        snapshot: Option<&script_init::Snapshot>,
        result_action: Option<Site>,
        screens_complete: bool,
    ) -> Self {
        if screens_complete {
            Self::Complete
        } else if result_action.is_some() {
            Self::PostMatch
        } else if first_tick.is_none() {
            Self::PendingStart
        } else if snapshot
            .and_then(|s| s.instances.get(&ENCOUNTER_INSTANCE))
            .is_some_and(|inst| {
                inst.states
                    .get(&COUNTDOWN_STATES[0])
                    .is_some_and(|s| s.active)
                    && inst
                        .states
                        .get(&COUNTDOWN_STATES[1])
                        .is_none_or(|s| s.activation == 0)
            })
        {
            Self::Countdown
        } else {
            Self::Active
        }
    }
}

#[derive(Component)]
pub struct EncounterComponent {
    pub(crate) voice_set: u64,
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) npcs: Option<Arc<crate::npc_catalog::NpcCatalog>>,
    pub(crate) heroes: Arc<HeroCatalog>,
    pub(crate) movers: Arc<MoverCatalog>,
    pub(crate) mode: u64,
    pub(crate) script: script_init::Component,
    pub(crate) codecs: Option<Arc<CodecTable>>,
    pub(crate) searches: SpawnSearches,
    pub(crate) team: u8,
    pub(crate) difficulty: u64,
    pub(crate) ready_message: u64,
    pub(crate) ready_parameter: u32,
    pub(crate) first_tick: Option<u32>,
    pub(crate) ready_hero: Option<u64>,
    pub(crate) result_action: Option<Site>,
    pub(crate) screens_complete: bool,
    pub(crate) phase: EncounterPhase,
    pub(crate) boss_pause: bool,
}

pub struct EncounterRegistration {
    pub(crate) voice_set: u64,
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) npcs: Option<Arc<crate::npc_catalog::NpcCatalog>>,
    pub(crate) heroes: Arc<HeroCatalog>,
    pub(crate) movers: Arc<MoverCatalog>,
    pub(crate) mode: u64,
    pub(crate) script: script_init::Component,
    pub(crate) codecs: Option<Arc<CodecTable>>,
    pub(crate) gate_script: script_init::Component,
    pub(crate) gate_state: GateState,
    pub(crate) team: u8,
    pub(crate) difficulty: u64,
    pub(crate) ready_message: u64,
    pub(crate) ready_parameter: u32,
    pub(crate) result_action: Option<Site>,
    pub(crate) screens_complete: bool,
}

impl RoomSimulation {
    pub fn register_junkenstein_gate(
        &mut self,
        gate: JunkensteinGate,
        anchors: Arc<SpawnAnchors>,
    ) -> Result<GateHandle, CombatError> {
        if self.actors_index().gate_handle.is_some() {
            return Err(CombatError::GateAlreadyRegistered(gate.entity));
        }
        if gate.entity == 0 || gate.position.iter().any(|axis| !axis.is_finite()) {
            return Err(CombatError::InvalidGate(
                "gate entity or position is invalid",
            ));
        }
        let wire = gate.entity;
        let entity = self
            .world
            .spawn(GateComponent {
                definition: gate,
                anchors: Arc::clone(&anchors),
                runtime: None,
            })
            .id();
        let handle = GateHandle { entity, wire };
        self.actors_index_mut().gate_handle = Some(handle);
        self.config_mut().spawn_anchors = Some(anchors);
        self.debug_assert_encounter_invariants();
        Ok(handle)
    }

    pub fn register_junkenstein_encounter(
        &mut self,
        registration: EncounterRegistration,
    ) -> Result<Entity, CombatError> {
        if self.actors_index().encounter_entity.is_some() {
            return Err(CombatError::EncounterAlreadyRegistered);
        }
        let Some(handle) = self.actors_index().gate_handle else {
            return Err(CombatError::MissingEncounterGate);
        };
        let gate_graph = {
            let gate =
                self.world
                    .get::<GateComponent>(handle.entity)
                    .ok_or(CombatError::MissingGate {
                        wire: handle.wire,
                        entity: handle.entity,
                    })?;
            if gate.definition.entity != handle.wire {
                return Err(CombatError::GateIdentity {
                    wire: handle.wire,
                    actual: gate.definition.entity,
                });
            }
            if gate.runtime.is_some() {
                return Err(CombatError::EncounterAlreadyRegistered);
            }
            gate.definition.graph
        };
        if registration.gate_state.team != Some(2) {
            return Err(CombatError::InvalidEncounter(
                "Junkenstein gate script did not initialize team 2",
            ));
        }
        let schema = DestructibleObjectiveSchema::from_graph(&registration.graphs, gate_graph);
        let (health, phase, boss_pause) = {
            let gate_snapshot = registration
                .gate_script
                .snapshot()
                .filter(|snapshot| schema.is_initialized(snapshot))
                .ok_or(CombatError::InvalidEncounter(
                    "Junkenstein gate script did not initialize its health",
                ))?;
            let mode_snapshot =
                registration
                    .script
                    .snapshot()
                    .ok_or(CombatError::InvalidEncounter(
                        "Junkenstein encounter script did not complete initialization",
                    ))?;
            (
                GateHealth::from_snapshot(gate_snapshot, &registration.graphs, gate_graph),
                EncounterPhase::from_state(
                    None,
                    Some(mode_snapshot),
                    registration.result_action,
                    registration.screens_complete,
                ),
                mode_snapshot.boss_pause_active(),
            )
        };
        let voice_set = registration.voice_set;
        let gate_runtime = GateRuntime {
            graphs: Arc::clone(&registration.graphs),
            mode: registration.mode,
            codecs: registration.codecs.clone(),
            script: registration.gate_script,
            state: registration.gate_state,
            health,
            schema: schema.clone(),
        };
        let objective_component = DestructibleObjectiveComponent {
            entity_wire: handle.wire,
            graph: gate_graph,
            schema,
            health,
        };
        let wave_system = SpawnerWaveSystem {
            active_spawners: 0,
            total_spawned: 0,
            boss_pause,
        };
        let encounter = EncounterComponent {
            voice_set,
            graphs: registration.graphs,
            npcs: registration.npcs,
            heroes: registration.heroes,
            movers: registration.movers,
            mode: registration.mode,
            script: registration.script,
            codecs: registration.codecs,
            searches: SpawnSearches::default(),
            team: registration.team,
            difficulty: registration.difficulty,
            ready_message: registration.ready_message,
            ready_parameter: registration.ready_parameter,
            first_tick: None,
            ready_hero: None,
            result_action: registration.result_action,
            screens_complete: registration.screens_complete,
            phase,
            boss_pause,
        };
        self.world
            .entity_mut(handle.entity)
            .insert(objective_component);
        self.world
            .get_mut::<GateComponent>(handle.entity)
            .expect("validated gate entity")
            .runtime = Some(gate_runtime);
        let entity = self.world.spawn((encounter, wave_system)).id();
        self.actors_index_mut().encounter_entity = Some(entity);
        self.set_mode_voice_set(voice_set);
        self.config_mut().mode_boss_pause = boss_pause;
        self.debug_assert_encounter_invariants();
        Ok(entity)
    }

    pub fn validate_gate_and_encounter_handles(&self) -> Result<(), CombatError> {
        let (gate_handle, encounter_entity) = {
            let idx = self.actors_index();
            (idx.gate_handle, idx.encounter_entity)
        };
        if let Some(handle) = gate_handle {
            let gate =
                self.world
                    .get::<GateComponent>(handle.entity)
                    .ok_or(CombatError::MissingGate {
                        wire: handle.wire,
                        entity: handle.entity,
                    })?;
            if gate.definition.entity != handle.wire {
                return Err(CombatError::GateIdentity {
                    wire: handle.wire,
                    actual: gate.definition.entity,
                });
            }
            if encounter_entity.is_some() && gate.runtime.is_none() {
                return Err(CombatError::MissingGate {
                    wire: handle.wire,
                    entity: handle.entity,
                });
            }
        }
        if let Some(entity) = encounter_entity {
            if gate_handle.is_none() {
                return Err(CombatError::MissingEncounterGate);
            }
            if self.world.get::<EncounterComponent>(entity).is_none() {
                return Err(CombatError::MissingEncounter { entity });
            }
        }
        Ok(())
    }

    pub fn debug_assert_encounter_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        let (gate_handle, encounter_entity) = {
            let idx = self.actors_index();
            (idx.gate_handle, idx.encounter_entity)
        };
        if let Some(handle) = gate_handle {
            let gate = self
                .world
                .get::<GateComponent>(handle.entity)
                .expect("gate_handle references missing GateComponent");
            debug_assert_eq!(gate.definition.entity, handle.wire);
            debug_assert!(self.config().spawn_anchors.is_some());
            debug_assert_eq!(gate.runtime.is_some(), encounter_entity.is_some());
        } else {
            debug_assert!(encounter_entity.is_none());
        }
        if let Some(entity) = encounter_entity {
            let encounter = self
                .world
                .get::<EncounterComponent>(entity)
                .expect("encounter_entity references missing EncounterComponent");
            debug_assert_eq!(self.config().mode_voice_set, Some(encounter.voice_set));
            debug_assert_eq!(encounter.boss_pause, self.config().mode_boss_pause);
        }
    }

    fn gate_component(&self) -> Option<&GateComponent> {
        let handle = self.actors_index().gate_handle?;
        let gate = self.world.get::<GateComponent>(handle.entity)?;
        (gate.definition.entity == handle.wire).then_some(gate)
    }

    fn encounter_component(&self) -> Option<&EncounterComponent> {
        let entity = self.actors_index().encounter_entity?;
        self.world.get::<EncounterComponent>(entity)
    }

    pub fn junkenstein_gate(&self) -> Option<&JunkensteinGate> {
        self.gate_component().map(|gate| &gate.definition)
    }

    #[cfg(test)]
    pub fn gate_health(&self) -> Option<GateHealth> {
        self.gate_component()
            .and_then(|gate| gate.runtime.as_ref())
            .map(|runtime| runtime.health)
    }

    #[cfg(test)]
    pub fn gate_damage_stage(&self) -> Option<GateDamageStage> {
        self.gate_health().map(|health| health.stage)
    }

    pub fn gate_projection(&self) -> Option<crate::script_snapshot_wire::SceneProjection<'_>> {
        let runtime = self.gate_component()?.runtime.as_ref()?;
        Some(SceneProjection {
            snapshot: runtime.script.snapshot()?,
            encoder: SnapshotEncoder::new(&runtime.graphs, runtime.codecs.as_deref()?),
        })
    }

    pub fn set_gate_capacity(&mut self, capacity: f64) -> io::Result<()> {
        let capacity = f64::from(capacity as f32);
        if !capacity.is_finite() || capacity <= 0.0 {
            return Err(invalid("gate capacity must be positive and finite"));
        }
        self.validate_gate_and_encounter_handles()
            .map_err(io::Error::other)?;
        let Some(handle) = self.actors_index().gate_handle else {
            return Err(invalid("missing Junkenstein gate"));
        };
        let Some(mode_variables) = self
            .encounter_snapshot()
            .map(|snapshot| snapshot.variables.clone())
        else {
            return Err(invalid("missing Junkenstein encounter"));
        };
        let (gate_graph, original_runtime) = {
            let mut gate = self
                .world
                .get_mut::<GateComponent>(handle.entity)
                .ok_or_else(|| invalid("missing Junkenstein gate component"))?;
            let runtime = gate
                .runtime
                .take()
                .ok_or_else(|| invalid("missing Junkenstein gate runtime"))?;
            (gate.definition.graph, runtime)
        };
        let mut runtime = original_runtime.clone();
        let result = self.with_gate_script_world(
            Arc::clone(&runtime.graphs),
            runtime.mode,
            handle.wire,
            &mut runtime.state,
            Arc::new(mode_variables),
            |world| {
                runtime
                    .script
                    .set_instance_variable(1, 8567, Value::Float(capacity), world)
                    .map_err(invalid)
                    .and_then(|()| runtime.script.run_now(world).map_err(invalid))
                    .and_then(|()| {
                        if runtime.script.resolved_variable(
                            0,
                            crate::script_expr::Variable {
                                scope: crate::script_expr::Scope::Entity,
                                id: 7786,
                            },
                        ) != Some(Value::Float(capacity))
                        {
                            Err(invalid(
                                "gate capacity override did not reach its authored binding",
                            ))
                        } else {
                            Ok(())
                        }
                    })
            },
        );
        let final_runtime = if result.is_ok() {
            if let Some(snapshot) = runtime.script.snapshot() {
                runtime.health =
                    runtime
                        .schema
                        .sample_health(snapshot, &runtime.graphs, gate_graph);
            }
            runtime
        } else {
            original_runtime
        };
        self.world
            .get_mut::<GateComponent>(handle.entity)
            .expect("validated gate component")
            .runtime = Some(final_runtime);
        result
    }

    pub fn take_gate_voice_requests(&mut self) -> Vec<crate::pve_encounter::voice::VoiceRequest> {
        let Some(handle) = self.actors_index().gate_handle else {
            return Vec::new();
        };
        let Some(mut gate) = self.world.get_mut::<GateComponent>(handle.entity) else {
            return Vec::new();
        };
        gate.runtime.as_mut().map_or_else(Vec::new, |runtime| {
            std::mem::take(&mut runtime.state.voice_requests)
        })
    }

    pub fn encounter_snapshot(&self) -> Option<&script_init::Snapshot> {
        self.encounter_component()?.script.snapshot()
    }

    #[cfg(test)]
    pub fn encounter_phase(&self) -> Option<EncounterPhase> {
        self.encounter_component().map(|encounter| encounter.phase)
    }

    pub fn encounter_boss_pause(&self) -> bool {
        self.encounter_component()
            .map_or(self.config().mode_boss_pause, |encounter| {
                encounter.boss_pause
            })
    }

    pub fn encounter_countdown(&self) -> Option<CountdownFrame> {
        let snapshot = self.encounter_snapshot()?;
        let instance = snapshot.instances.get(&ENCOUNTER_INSTANCE)?;
        if instance.states.get(&COUNTDOWN_STATES[0])?.activation == 0 {
            return None;
        }
        let value = snapshot
            .resolved_bindings
            .get(&(0, COUNTDOWN_VAR))
            .or_else(|| snapshot.variables.get(&COUNTDOWN_VAR))?
            .clone();
        Some(CountdownFrame {
            value,
            states: COUNTDOWN_STATES.map(|raw| {
                instance
                    .states
                    .get(&raw)
                    .filter(|state| state.active)?
                    .chase
                    .clone()
            }),
        })
    }

    pub fn encounter_countdown_wire(
        &self,
        countdown: &CountdownFrame,
    ) -> io::Result<Option<BitWriter>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let Some(codecs) = &encounter.codecs else {
            return Ok(None);
        };
        let instance = encounter
            .script
            .snapshot()
            .and_then(|snapshot| snapshot.instances.get(&ENCOUNTER_INSTANCE))
            .ok_or_else(|| invalid("missing Junkenstein encounter instance"))?;
        let graph = encounter
            .script
            .graph_store()
            .graph(instance.graph)
            .ok_or_else(|| invalid("missing Junkenstein encounter graph"))?;
        encounter_countdown_delta(graph, codecs, ENCOUNTER_INSTANCE, countdown)
            .map(Some)
            .map_err(invalid)
    }

    pub fn encounter_screens_complete(&self) -> bool {
        self.encounter_component()
            .is_some_and(|encounter| encounter.screens_complete)
    }

    pub fn encounter_screen_delta(
        &self,
        previous: Option<&ProjectedSnapshot>,
    ) -> io::Result<Option<(ProjectedSnapshot, BitWriter)>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let (Some(snapshot), Some(codecs)) =
            (encounter.script.snapshot(), encounter.codecs.as_ref())
        else {
            return Ok(None);
        };
        let encoder = SnapshotEncoder::new(&encounter.graphs, codecs);
        let Some(current) = encoder.post_match_screens(snapshot).map_err(invalid)? else {
            return Ok(None);
        };
        let Some(payload) = encoder
            .post_match_delta(previous, &current)
            .map_err(invalid)?
        else {
            return Ok(None);
        };
        Ok(Some((current, payload)))
    }

    pub fn encounter_notification_delta(
        &self,
        previous: Option<&ProjectedSnapshot>,
    ) -> io::Result<Option<(ProjectedSnapshot, BitWriter)>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let (Some(snapshot), Some(codecs)) =
            (encounter.script.snapshot(), encounter.codecs.as_ref())
        else {
            return Ok(None);
        };
        let encoder = SnapshotEncoder::new(&encounter.graphs, codecs);
        let Some(current) = encoder.mission_notifications(snapshot).map_err(invalid)? else {
            return Ok(None);
        };
        let Some(payload) = encoder.mounted_delta(previous, &current).map_err(invalid)? else {
            return Ok(None);
        };
        Ok(Some((current, payload)))
    }

    pub fn encounter_phase_wire(
        &self,
        delivered: &std::collections::BTreeMap<u16, u16>,
    ) -> io::Result<Option<(std::collections::BTreeMap<u16, u16>, BitWriter)>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let (Some(snapshot), Some(codecs)) =
            (encounter.script.snapshot(), encounter.codecs.as_ref())
        else {
            return Ok(None);
        };
        let Some(instance) = snapshot.instances.get(&ENCOUNTER_INSTANCE) else {
            return Ok(None);
        };
        let graph = encounter
            .graphs
            .graph(instance.graph)
            .ok_or_else(|| invalid("missing Junkenstein encounter graph"))?;
        // Replicate both activations AND deactivations for all networked
        // `PersistentSend` states on `0x0C8C` (except `POST_MATCH_PHASE`, which
        // `encounter_post_match_wire` sends with winner/score variables). Sending
        // deactivations prevents transient states like pre-match `0x06AF` (`raw=25`
        // HUD hide) and `0x0692` (`raw=4` assembly) from latching ON for the whole match.
        let mut transitions = Vec::new();
        let mut next_delivered = delivered.clone();
        let mut entity_vars = Variables::new();
        let mut instance_vars = Variables::new();
        let remote_positions = graph.remote_positions();
        let is_eligible_node = |raw: u16| -> Option<&crate::script_graph::Node> {
            let node = graph.state(usize::from(raw))?;
            if node.class != "STU_38EE1100"
                || !node.is_networked()
                || !remote_positions.contains(&node.pos)
                || !codecs
                    .codec(&node.class)
                    .is_some_and(|codec| codec.projected())
            {
                return None;
            }
            Some(node)
        };
        for (&raw, state) in &instance.states {
            let script_init::StateKind::PersistentSend(message) = state.kind else {
                continue;
            };
            if message == POST_MATCH_PHASE {
                continue;
            }
            let Some(node) = is_eligible_node(raw) else {
                continue;
            };
            if state.active {
                if delivered.get(&raw) != Some(&state.activation) {
                    transitions.push((raw, true));
                    next_delivered.insert(raw, state.activation);
                    for sync in node
                        .field("m_8BF03679")
                        .or_else(|| node.field("m_BF5B22B7"))
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        if let Some(guid) = sync
                            .get("m_0D09D2D9")
                            .and_then(crate::script_graph::asset_guid)
                        {
                            let var_id = (guid & 0xffff) as u32;
                            let is_instance =
                                sync.get("m_56341592").and_then(|v| v.as_u64()) == Some(1);
                            if is_instance {
                                if let Some(val) = instance.variables.get(&var_id) {
                                    instance_vars.insert(var_id, val.clone());
                                }
                            } else if let Some(val) = snapshot.variables.get(&var_id) {
                                entity_vars.insert(var_id, val.clone());
                            }
                        }
                    }
                }
            } else if next_delivered.remove(&raw).is_some() {
                transitions.push((raw, false));
            }
        }
        for &raw in delivered.keys() {
            if !instance.states.contains_key(&raw) && is_eligible_node(raw).is_some() {
                next_delivered.remove(&raw);
                transitions.push((raw, false));
            }
        }
        if transitions.is_empty() {
            return Ok(None);
        }
        let payload = encounter_states_delta(
            graph,
            codecs,
            (ENCOUNTER_INSTANCE, None),
            &transitions,
            &entity_vars,
            instance_vars,
        )
        .map_err(invalid)?;
        Ok(Some((next_delivered, payload)))
    }

    pub fn encounter_active(&self) -> bool {
        self.encounter_component()
            .is_some_and(|encounter| encounter.result_action.is_none())
    }

    pub fn encounter_ended(&self) -> bool {
        self.encounter_component()
            .is_some_and(|encounter| encounter.result_action.is_some())
    }

    pub fn gate_team_entity(&self) -> Option<(u32, i8)> {
        let gate = self.gate_component()?;
        let team = gate.runtime.as_ref()?.state.team?;
        Some((gate.definition.entity, team))
    }

    /// Resolve a Team 0 player spawn pose data-driven from `0x0C8C` var `8364`
    /// (`0x0D60000000000310`) via `SpawnAnchors`.
    pub fn junkenstein_spawn_for_slot(&self, slot: usize) -> Option<([f64; 3], f64)> {
        let gate = self.gate_component()?;
        let tag = self
            .encounter_component()
            .and_then(|encounter| encounter.script.snapshot())
            .and_then(|snapshot| snapshot.variables.get(&8364))
            .and_then(|value| match value {
                Value::Asset(guid) if *guid != 0 => Some(*guid),
                _ => None,
            })
            .unwrap_or(0x0d60_0000_0000_0310);
        let targets = gate.anchors.targets(tag)?;
        if targets.is_empty() {
            return None;
        }
        let anchor_id = targets[slot % targets.len()];
        let position = gate.anchors.position(anchor_id)?;
        let forward = gate.anchors.forward(anchor_id).unwrap_or([0.0, 0.0, -1.0]);
        let yaw = forward[0].atan2(forward[2]).to_degrees();
        Some((position, yaw))
    }

    pub fn encounter_match_result(&self) -> Option<WireComponent> {
        let encounter = self.encounter_component()?;
        encounter.result_action?;
        let snapshot = encounter.script.snapshot()?;
        let instance = snapshot.instances.get(&ENCOUNTER_INSTANCE)?;
        let Value::Integer(winner) = instance.variables.get(&7525)? else {
            return None;
        };
        let winner = i32::try_from(*winner).ok()?;
        // Retail MECGameMode: the winner at +168 is compared with the local
        // team; the native MatchTime binding reads the float at +170.
        let mut fields = vec![None; 10];
        fields[7] = Some(ComponentValue::I32(winner));
        fields[9] = Some(ComponentValue::F32(
            encounter.script.now_ms() as f32 / 1000.0,
        ));
        Some(WireComponent { index: 114, fields })
    }

    pub fn encounter_post_match_wire(&self) -> io::Result<Option<BitWriter>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let (Some(snapshot), Some(codecs)) =
            (encounter.script.snapshot(), encounter.codecs.as_ref())
        else {
            return Ok(None);
        };
        let Some(instance) = snapshot.instances.get(&ENCOUNTER_INSTANCE) else {
            return Ok(None);
        };
        let raw = 8;
        if !instance.states.get(&raw).is_some_and(|state| {
            state.active && state.kind == script_init::StateKind::PersistentSend(POST_MATCH_PHASE)
        }) {
            return Ok(None);
        }
        let graph = encounter
            .graphs
            .graph(instance.graph)
            .ok_or_else(|| invalid("missing Junkenstein encounter graph"))?;
        let entity_variables = snapshot
            .variables
            .get(&8619)
            .map(|value| (8619, value.clone()))
            .into_iter()
            .collect();
        let instance_variables = instance
            .variables
            .get(&7525)
            .map(|value| (7525, value.clone()))
            .into_iter()
            .collect();
        encounter_message_delta(
            graph,
            codecs,
            (ENCOUNTER_INSTANCE, None),
            raw,
            &entity_variables,
            instance_variables,
        )
        .map(Some)
        .map_err(invalid)
    }

    pub fn encounter_result_wire(&self) -> io::Result<Option<BitWriter>> {
        use crate::pve_encounter::messages::RESULT_SUMMARY;
        use crate::script_init::StateKind;

        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let (Some(snapshot), Some(codecs)) =
            (encounter.script.snapshot(), encounter.codecs.as_ref())
        else {
            return Ok(None);
        };
        let Some((&id, instance, parent, raw)) =
            snapshot.instances.iter().find_map(|(id, inst)| {
                let parent = inst.parent.filter(|(p, _)| *p == ENCOUNTER_INSTANCE)?;
                let (&raw, _) = inst.states.iter().find(|(_, state)| {
                    state.active && state.kind == StateKind::PersistentSend(RESULT_SUMMARY)
                })?;
                Some((id, inst, parent, raw))
            })
        else {
            return Ok(None);
        };
        let graph = encounter
            .graphs
            .graph(instance.graph)
            .ok_or_else(|| invalid("missing Junkenstein results graph"))?;
        let select = |variables: &Variables, ids: &[u32]| -> Variables {
            ids.iter()
                .filter_map(|&id| variables.get(&id).map(|value| (id, value.clone())))
                .collect()
        };
        let is_early_summary = graph.states.iter().enumerate().find_map(|(slot, &pos)| {
            let node = graph.node(pos?)?;
            (node.class == "STU_38EE1100"
                && node
                    .field("m_gameMessage.m_gameMessage")
                    .and_then(crate::script_graph::asset_guid)
                    == Some(RESULT_SUMMARY))
            .then_some(slot as u16)
        }) == Some(raw);
        let (entity_ids, instance_ids): (&[u32], &[u32]) = if is_early_summary {
            (&[8525, 8642, 8643], &[])
        } else {
            (&[1303], &[176, 11817])
        };
        encounter_message_delta(
            graph,
            codecs,
            (id, Some(parent)),
            raw,
            &select(&snapshot.variables, entity_ids),
            select(&instance.variables, instance_ids),
        )
        .map(Some)
        .map_err(invalid)
    }

    pub fn encounter_outcome_wire(&self, stamp: u32) -> io::Result<Option<BitWriter>> {
        let Some(encounter) = self.encounter_component() else {
            return Ok(None);
        };
        let Some(site) = encounter.result_action else {
            return Ok(None);
        };
        let graph = encounter
            .graphs
            .graph(site.graph)
            .ok_or_else(|| invalid("missing encounter outcome graph"))?;
        let position = site
            .node
            .ok_or_else(|| invalid("missing encounter outcome node"))?;
        mode_action_delta(graph, site.instance, position, stamp)
            .map(Some)
            .map_err(invalid)
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn encounter_debug(&self) -> Option<crate::game_debug::Encounter> {
        let encounter = self.encounter_component()?;
        encounter.first_tick?;
        let snapshot = encounter.script.snapshot()?;
        let instance = snapshot.instances.get(&ENCOUNTER_INSTANCE)?;
        Some(crate::game_debug::Encounter {
            elapsed_ms: encounter.script.now_ms(),
            countdown_started: instance
                .states
                .get(&52)
                .is_some_and(|state| state.activation != 0),
        })
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(super) fn push_encounter_debug_spawn_candidates(
        &self,
        out: &mut Vec<crate::game_debug::DebugSpawnCandidate>,
        truncated: &mut bool,
    ) {
        let Some(encounter) = self.encounter_component() else {
            return;
        };
        let (candidates, search_truncated) = encounter.searches.debug_candidates();
        *truncated |= search_truncated;
        let remaining = crate::game_debug::MAX_DEBUG_SPAWN_CANDIDATES.saturating_sub(out.len());
        if candidates.len() > remaining {
            *truncated = true;
        }
        out.extend(candidates.iter().copied().take(remaining));
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(super) fn push_encounter_debug_scripts(
        &self,
        out: &mut Vec<crate::game_debug::EntityScriptSnapshot>,
    ) {
        if let Some(encounter) = self.encounter_component() {
            if let Some(snapshot) = encounter.script.snapshot() {
                out.push(crate::game_debug::summarize_script_snapshot(
                    GAME_MODE_ENTITY,
                    "encounter",
                    snapshot,
                ));
            }
        }
        if let Some(gate) = self.gate_component() {
            if let Some(runtime) = gate.runtime.as_ref() {
                if let Some(snapshot) = runtime.script.snapshot() {
                    out.push(crate::game_debug::summarize_script_snapshot(
                        gate.definition.entity,
                        "gate",
                        snapshot,
                    ));
                }
            }
        }
    }

    pub fn step_encounter(
        &mut self,
        collision: &CollisionScene,
        spawn_mover: &MoverSettings,
        tick: u32,
        hero: Option<u64>,
    ) -> Result<(), CombatError> {
        self.validate_gate_and_encounter_handles()?;
        let (gate_handle, encounter_entity) = {
            let idx = self.actors_index();
            (idx.gate_handle, idx.encounter_entity)
        };
        let (Some(gate_handle), Some(encounter_entity)) = (gate_handle, encounter_entity) else {
            return Ok(());
        };
        let mut encounter = self
            .world
            .get_entity_mut(encounter_entity)
            .map_err(|_| CombatError::MissingEncounter {
                entity: encounter_entity,
            })?
            .take::<EncounterComponent>()
            .ok_or(CombatError::MissingEncounter {
                entity: encounter_entity,
            })?;
        let (gate, anchors, mut gate_runtime) = {
            let mut gate_component = self
                .world
                .get_mut::<GateComponent>(gate_handle.entity)
                .ok_or(CombatError::MissingGate {
                    wire: gate_handle.wire,
                    entity: gate_handle.entity,
                })?;
            let runtime = gate_component
                .runtime
                .take()
                .ok_or(CombatError::MissingGate {
                    wire: gate_handle.wire,
                    entity: gate_handle.entity,
                })?;
            (
                gate_component.definition.clone(),
                Arc::clone(&gate_component.anchors),
                runtime,
            )
        };
        match self.step_encounter_components(
            &gate,
            &anchors,
            &mut gate_runtime,
            &mut encounter,
            collision,
            spawn_mover,
            tick,
            hero,
        ) {
            Ok(()) => {
                if let Ok(mut gate_entity) = self.world.get_entity_mut(gate_handle.entity) {
                    if let Some(mut gate_component) = gate_entity.get_mut::<GateComponent>() {
                        gate_component.runtime = Some(gate_runtime);
                    }
                }
                if let Ok(mut entity_mut) = self.world.get_entity_mut(encounter_entity) {
                    entity_mut.insert(encounter);
                }
                self.debug_assert_encounter_invariants();
            }
            Err(fault) => {
                eprintln!("Junkenstein encounter halted: {fault}");
                self.set_mode_boss_pause(false);
                self.world.despawn(encounter_entity);
                self.actors_index_mut().encounter_entity = None;
                self.debug_assert_encounter_invariants();
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn step_encounter_components(
        &mut self,
        gate: &JunkensteinGate,
        anchors: &Arc<SpawnAnchors>,
        gate_runtime: &mut GateRuntime,
        encounter: &mut EncounterComponent,
        collision: &CollisionScene,
        spawn_mover: &MoverSettings,
        tick: u32,
        hero: Option<u64>,
    ) -> Result<(), InitFault> {
        // E1: advance room-relative encounter clock.
        let first = *encounter.first_tick.get_or_insert(tick);
        let frame = tick.saturating_sub(first);
        // E2: drain combat scene messages into gate and mode scripts.
        for message in self.take_scene_messages() {
            if message.target == gate.entity {
                gate_runtime.script.queue_entity_frame_message(
                    frame,
                    message.message,
                    message.parameters,
                )?;
            } else if message.target == GAME_MODE_ENTITY {
                encounter.script.queue_entity_frame_message(
                    frame,
                    message.message,
                    message.parameters,
                )?;
            }
        }
        // E3: forward boss intro starts from live enemy scripts.
        for (body, parameters) in self.take_boss_intro_starts() {
            encounter.script.queue_frame_message_from(
                frame,
                body,
                crate::pve_encounter::messages::BOSS_INTRO_STARTED,
                parameters,
            )?;
        }
        // E4: advance collision-backed spawn searches.
        encounter
            .searches
            .step(frame, &mut encounter.script, collision, spawn_mover)?;
        // E5: advance gate script against current mode variables.
        let previous_gate_variables = gate_runtime
            .script
            .snapshot()
            .ok_or(InitFault::Halted)?
            .variables
            .clone();
        {
            let mode_variables = Arc::new(
                encounter
                    .script
                    .snapshot()
                    .ok_or(InitFault::Halted)?
                    .variables
                    .clone(),
            );
            self.with_gate_script_world(
                Arc::clone(&gate_runtime.graphs),
                gate_runtime.mode,
                gate.entity,
                &mut gate_runtime.state,
                mode_variables,
                |gate_world| gate_runtime.script.advance_frame(frame, gate_world),
            )?;
        }
        // E6: notify mode script of changed gate entity variables.
        let gate_variables = &gate_runtime
            .script
            .snapshot()
            .ok_or(InitFault::Halted)?
            .variables;
        for id in previous_gate_variables
            .keys()
            .chain(gate_variables.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            if previous_gate_variables.get(&id) != gate_variables.get(&id) {
                encounter
                    .script
                    .queue_foreign_variable_change(frame, gate.entity, id)?;
            }
        }
        // E7: deliver queued gate -> mode messages before advancing mode.
        for message in std::mem::take(&mut gate_runtime.state.messages) {
            encounter.script.queue_entity_frame_message(
                frame,
                message.message,
                message.parameters,
            )?;
        }
        // E8: notify encounter instance when a player hero becomes ready.
        if let Some(hero) = hero.filter(|&hero| encounter.ready_hero != Some(hero)) {
            // The persistent 0C8C receiver aggregates its 0C90 sender as an array.
            let parameters = Variables::from([(
                encounter.ready_parameter,
                Value::Array(vec![Value::Asset(hero)]),
            )]);
            if encounter.script.queue_frame_message(
                frame,
                ENCOUNTER_INSTANCE,
                encounter.ready_message,
                parameters,
            )? != 0
            {
                encounter.ready_hero = Some(hero);
            }
        }
        // E9: advance encounter mode script.
        let gate_variables = gate_runtime
            .script
            .snapshot()
            .ok_or(InitFault::Halted)?
            .variables
            .clone();
        let mode_variables = Arc::new(
            encounter
                .script
                .snapshot()
                .ok_or(InitFault::Halted)?
                .variables
                .clone(),
        );
        let was_ended = encounter.result_action.is_some();
        let spawner = encounter.codecs.as_ref().map(|codecs| {
            crate::room_script_world::components::DirectorEnemySpawner {
                graphs: Arc::clone(&encounter.graphs),
                codecs: Arc::clone(codecs),
                catalog: encounter.npcs.clone(),
                heroes: Arc::clone(&encounter.heroes),
                movers: Arc::clone(&encounter.movers),
                mode: encounter.mode,
                tick,
                mode_variables,
            }
        });
        self.with_encounter_script_world(
            Arc::clone(&encounter.graphs),
            encounter.mode,
            gate.clone(),
            Arc::clone(anchors),
            gate_variables,
            encounter.team,
            encounter.difficulty,
            spawner,
            &mut encounter.result_action,
            &mut encounter.screens_complete,
            |world| encounter.script.advance_frame(frame, world),
        )?;
        // E10: publish mode variables, boss pause, match winner, and derived ECS projections.
        let mode = encounter.script.snapshot().ok_or(InitFault::Halted)?;
        let newly_ended_winner = (!was_ended && encounter.result_action.is_some()).then(|| {
            mode.instances
                .get(&ENCOUNTER_INSTANCE)
                .and_then(|instance| instance.variables.get(&7525))
                .and_then(|value| match value {
                    Value::Integer(winner) => u8::try_from(*winner).ok(),
                    _ => None,
                })
                .unwrap_or(1)
        });
        if let Some(winner) = newly_ended_winner {
            self.services_mut().pending_match_winner = Some(winner);
        }
        self.set_mode_variables(Arc::new(mode.variables.clone()));
        let boss_pause = mode.boss_pause_active();
        self.set_mode_boss_pause(boss_pause);
        encounter.boss_pause = boss_pause;
        if let Some(gate_snapshot) = gate_runtime.script.snapshot() {
            gate_runtime.health =
                GateHealth::from_snapshot(gate_snapshot, &gate_runtime.graphs, gate.graph);
        }
        encounter.phase = EncounterPhase::from_state(
            encounter.first_tick,
            Some(mode),
            encounter.result_action,
            encounter.screens_complete,
        );
        Ok(())
    }

    #[cfg(test)]
    pub fn gate_snapshot(&self) -> Option<&script_init::Snapshot> {
        self.gate_component()?.runtime.as_ref()?.script.snapshot()
    }

    #[cfg(test)]
    pub fn gate_resolved_variable(
        &self,
        instance: u16,
        variable: crate::script_expr::Variable,
    ) -> Option<Value> {
        self.gate_component()?
            .runtime
            .as_ref()?
            .script
            .resolved_variable(instance, variable)
    }

    #[cfg(test)]
    pub fn gate_team(&self) -> Option<i8> {
        self.gate_component()?
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.state.team)
    }

    #[cfg(test)]
    pub fn step_test_gate_frame(
        &mut self,
        frame: u32,
        message: u64,
        parameters: Variables,
    ) -> Result<(), InitFault> {
        let handle = self
            .actors_index()
            .gate_handle
            .expect("registered Junkenstein gate");
        let mode_variables = self
            .encounter_snapshot()
            .expect("live encounter")
            .variables
            .clone();
        let (gate_graph, mut runtime) = {
            let mut gate = self
                .world
                .get_mut::<GateComponent>(handle.entity)
                .expect("live gate component");
            (
                gate.definition.graph,
                gate.runtime.take().expect("live gate runtime"),
            )
        };
        let result = self.with_gate_script_world(
            Arc::clone(&runtime.graphs),
            runtime.mode,
            handle.wire,
            &mut runtime.state,
            Arc::new(mode_variables),
            |world| {
                runtime
                    .script
                    .queue_entity_frame_message(frame, message, parameters)
                    .and_then(|_| runtime.script.advance_frame(frame, world))
            },
        );
        if result.is_ok() {
            if let Some(snapshot) = runtime.script.snapshot() {
                runtime.health =
                    runtime
                        .schema
                        .sample_health(snapshot, &runtime.graphs, gate_graph);
            }
        }
        self.world
            .get_mut::<GateComponent>(handle.entity)
            .expect("live gate component")
            .runtime = Some(runtime);
        result
    }

    #[cfg(test)]
    pub fn queue_test_encounter_entity_message(
        &mut self,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        let entity = self
            .actors_index()
            .encounter_entity
            .expect("registered encounter");
        let mut encounter = self
            .world
            .get_mut::<EncounterComponent>(entity)
            .expect("live encounter component");
        encounter.script.queue_entity_message(message, parameters)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn queue_test_encounter_frame_message(
        &mut self,
        frame: u32,
        instance: u16,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        let entity = self
            .actors_index()
            .encounter_entity
            .expect("registered encounter");
        let mut encounter = self
            .world
            .get_mut::<EncounterComponent>(entity)
            .expect("live encounter component");
        encounter
            .script
            .queue_frame_message(frame, instance, message, parameters)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn queue_test_spawn_result(
        &mut self,
        frame: u32,
        key: script_init::SpawnSearchKey,
        positions: Vec<[f64; 3]>,
    ) -> Result<(), InitFault> {
        let entity = self
            .actors_index()
            .encounter_entity
            .expect("registered encounter");
        let mut encounter = self
            .world
            .get_mut::<EncounterComponent>(entity)
            .expect("live encounter component");
        encounter.script.queue_spawn_result(frame, key, positions)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn encounter_spawn_search_keys(
        &self,
    ) -> Vec<(script_init::SpawnSearchKey, script_init::SpawnSearch)> {
        self.encounter_component()
            .map_or_else(Vec::new, |encounter| {
                encounter.script.spawn_searches().collect()
            })
    }

    #[cfg(test)]
    pub fn invalidate_gate_component(&mut self) -> bool {
        let Some(handle) = self.actors_index().gate_handle else {
            return false;
        };
        let Ok(mut entity) = self.world.get_entity_mut(handle.entity) else {
            return false;
        };
        entity.take::<GateComponent>().is_some()
    }

    #[cfg(test)]
    pub fn corrupt_gate_identity(&mut self, wire: u32) -> bool {
        let Some(handle) = self.actors_index().gate_handle else {
            return false;
        };
        let Some(mut gate) = self.world.get_mut::<GateComponent>(handle.entity) else {
            return false;
        };
        gate.definition.entity = wire;
        true
    }

    #[cfg(test)]
    pub fn invalidate_encounter_component(&mut self) -> bool {
        let Some(entity) = self.actors_index().encounter_entity else {
            return false;
        };
        let Ok(mut entity_mut) = self.world.get_entity_mut(entity) else {
            return false;
        };
        entity_mut.take::<EncounterComponent>().is_some()
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
