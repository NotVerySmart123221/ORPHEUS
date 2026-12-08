//! Initialization and supported frame events of authored statescript graphs.
//!
//! This covers Entry, typed variable writes, conditional links and static
//! SubScript instances. Diagnostics make a partial snapshot unsuitable for
//! gameplay replication. The component also advances static waits and dispatches
//! scoped message entries. Input, combat and other authored actions still need
//! their corresponding runtime.

use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
use orpheus_wire::commands::Command;
use serde_json::Value as Json;

use crate::{
    script_expr::{self, EmptyContext, EvalError, StackPriority, Variable},
    script_graph::{Body, GraphBinding, GraphStore, Node, asset_guid},
    script_modifiers::{DirectionModifier, Modifier, ModifierKey},
    script_runtime::{FRAME_MS, frame_start},
    script_wire::{Value, Variables},
};

const HIT_PRESENTATION_MESSAGE: u64 = 0x0240_0000_0000_0012;
const ELIMINATION_PRESENTATION_MESSAGE: u64 = 0x0240_0000_0000_0093;

pub const MAX_INIT_WORK: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceTargetMode {
    pub min_y: f64,
    pub stay_under_roof: bool,
    pub max_climb_height: f64,
}
const MAX_PLUG_DEPTH: usize = 64;
const MAX_EVENTS_PER_UPDATE: usize = 1000;
const MAX_PENDING_EVENTS: usize = 16_384;
const MAX_PENDING_SHOTS: usize = 256;
const MAX_PLAY_INSTANCES: usize = 1500;
const SCRIPT_SOURCE: u32 = 0x1b;
const ABILITY_RUNNING: u8 = 1;
const ABILITY_PUSHED: u8 = 2;
const ABILITY_HELD: u8 = 4;
const SWITCH_TO_TRUE: u16 = 1;
const SWITCH_TO_FALSE: u16 = 2;
const LINK_PRIORITY: StackPriority = StackPriority {
    level: 0,
    above_equals: true,
};
#[doc(hidden)]
pub const ABORT_PLUG: &str = "m_F198FD3A";
const SUBGRAPH_STATES: &str = "m_FF3DAF1E";
const MOVEMENT_BOOLEAN_OUTPUTS: [&str; 12] = [
    "m_105DF1D6",
    "m_49F4B33C",
    "m_56AC7B36",
    "m_16BC4759",
    "m_F620FC2A",
    "m_6306AA29",
    "m_103A8581",
    "m_958FF5C0",
    "m_4C55BB03",
    "m_2EB48682",
    "m_45EB431F",
    "m_BF152E27",
];

fn has_presentation_entry(
    graph: &crate::script_graph::Graph,
    message: u64,
    parameters: &[u32],
    server_only: bool,
) -> bool {
    use crate::script_graph::{EntryTopic, message_parameter_id};

    let mut entries = graph.entry_handlers(EntryTopic::Message(message));
    let Some(entry) = entries.next() else {
        return false;
    };
    entry.server_only == server_only
        && !entry.client_only
        && entries.next().is_none()
        && entry
            .field("m_params")
            .and_then(Json::as_array)
            .is_some_and(|fields| {
                fields.len() == parameters.len()
                    && parameters.iter().all(|key| {
                        fields
                            .iter()
                            .any(|field| message_parameter_id(field) == *key)
                    })
            })
}

fn presentation_target_available(target: &HealthTargetFacts) -> bool {
    target.tags.has_known_base()
        && !matches!(
            target.script_state,
            crate::script_entity_state::EntityScriptState::Unavailable
        )
}

#[derive(Clone, Debug)]
pub struct Root {
    pub id: u16,
    pub graph: u32,
    pub variables: Variables,
    run_startup: bool,
    initial_state: Option<u16>,
    server_only: bool,
}

impl Root {
    pub fn new(id: u16, graph: u32) -> Self {
        Self {
            id,
            graph,
            variables: Variables::new(),
            run_startup: true,
            initial_state: None,
            server_only: false,
        }
    }

    /// Mount a private root. The VM assigns its instance ID separately.
    pub fn server_only(graph: u32) -> Self {
        Self {
            server_only: true,
            ..Self::new(0, graph)
        }
    }

    pub fn is_server_only(&self) -> bool {
        self.server_only
    }

    #[doc(hidden)]
    pub fn listener(id: u16, graph: u32, initial_state: Option<u16>) -> Self {
        Self {
            run_startup: false,
            initial_state,
            ..Self::new(id, graph)
        }
    }

    fn with_binding(mut self, binding: &GraphBinding) -> Result<Self, InitFault> {
        for field in binding.sync.iter().flatten() {
            let key = field
                .get("m_0D09D2D9")
                .and_then(asset_guid)
                .map_or(0, |guid| guid as u16);
            let value = script_expr::evaluate(
                field.get("m_value").unwrap_or(&Json::Null),
                &mut EmptyContext,
            )
            .map_err(|error| InitFault::RootBinding {
                id: self.id,
                graph: self.graph,
                error,
            })?;
            self.variables.insert(u32::from(key), value);
        }
        Ok(self)
    }
}

fn public_body_roots(body: &Body) -> Result<Vec<Root>, InitFault> {
    let mut roots = Vec::new();
    for (offset, binding) in body.graphs.iter().enumerate() {
        if let Some(graph) = binding.graph {
            let id = u16::try_from(offset + 1).map_err(|_| InitFault::InstanceIdExhausted)?;
            roots.push(Root::new(id, graph).with_binding(binding)?);
        }
    }
    Ok(roots)
}

fn append_server_body_roots(body: &Body, roots: &mut Vec<Root>) -> Result<(), InitFault> {
    for binding in &body.server_graphs {
        if let Some(graph) = binding.graph {
            roots.push(Root::server_only(graph).with_binding(binding)?);
        }
    }
    Ok(())
}

/// Initial body bindings use their asset order. Private roots follow those bindings.
pub fn body_roots(body: &Body) -> Result<Vec<Root>, InitFault> {
    let mut roots = public_body_roots(body)?;
    append_server_body_roots(body, &mut roots)?;
    Ok(roots)
}

/// Body bindings, manager and equipped weapon slots in asset order, then private roots.
pub fn player_roots(body: &Body, graphs: &GraphStore) -> Result<Vec<Root>, InitFault> {
    let mut roots = public_body_roots(body)?;
    let mut id = roots.last().map_or(0, |root| root.id);
    let mut append = |graph, slot: Option<usize>| {
        id = id.checked_add(1).ok_or(InitFault::InstanceIdExhausted)?;
        let mut root = Root::new(id, graph);
        if let Some(slot) = slot {
            root.variables.insert(28, Value::Integer(slot as i64));
        }
        roots.push(root);
        Ok::<_, InitFault>(())
    };
    if let Some(manager) = body.manager {
        append(manager, None)?;
    }
    for (slot, graph) in body.weapons.iter().enumerate() {
        if let Some(graph) = graph {
            append(*graph, Some(slot))?;
        }
    }
    append_server_body_roots(body, &mut roots)?;
    if let Some(root) = roots.iter().find(|root| graphs.graph(root.graph).is_none()) {
        return Err(InitFault::MissingPlayerGraph(root.graph));
    }
    Ok(roots)
}

#[doc(hidden)]
pub const OWNER_HEALTH: u32 = 253;
#[doc(hidden)]
pub const HUD_HEALTH: u32 = 1732;
#[doc(hidden)]
pub const HUD_MAX_HEALTH: u32 = 1737;

pub fn player_entity_variables(body: &Body, health: f64, maximum_health: f64) -> Variables {
    let slots = body
        .weapons
        .iter()
        .map(|weapon| Value::Bool(weapon.is_some()))
        .collect();
    let first = body.weapons.iter().position(Option::is_some).unwrap_or(0);
    Variables::from([
        (29, Value::Array(slots)),
        (16_515, Value::Integer(first as i64)),
        (OWNER_HEALTH, Value::Float(health)),
        (HUD_HEALTH, Value::Float(health)),
        (HUD_MAX_HEALTH, Value::Float(maximum_health)),
        (342, Value::Float(0.0)),
    ])
}

mod component_ops;
mod knockback;
mod machine;
mod message_state;
mod shapes;
#[cfg(test)]
mod tests;
mod types;
mod vm;
mod voice;
mod world;

mod world_types;
pub use knockback::Knockback;
pub use machine::component_random_at;
pub use message_state::{
    MAX_PERSISTENT_MESSAGE_PARAMETERS, PersistentMessagePolicy, PersistentMessagePriority,
    PersistentMessageSender, PersistentMessageToken,
};
pub use types::{
    AbilityCooldown, ChasePayload, Diagnostic, FrameAction, FrameCallout, InitFault, Instance,
    Issue, MoveOutcome, MoveToKey, NodeObservations, PendingTimer, RandomCheckpoint, ReportedShot,
    ShotEvent, Snapshot, SpawnSearch, SpawnSearchKey, StackBinding, State, StateKind,
    UnknownsPolicy,
};
pub use types::{SprayAttachment, SprayPlacement, TetherConstraint};
pub use world::{
    AiBehaviorRequest, AiControlOverride, AiFacing, AiWeaponOverride, BeamContact, CombatModEntry,
    ContactTarget, ContactVolume, CreationKind, DeflectState, EmptyWorld, EntityCreation,
    GenericBeamContact, GroundWave, HealthTargetFacts, HitTags, HookPullGeometry, HostEvent,
    HostHealthContext, LandingSelection, MovementSample, NamedPoolLoss, PetSpawn, PlayScript,
    Relocation, RoomBodyIdentity, RoomCue, RoomCueSpeaker, RoomEntityStatus, RoomMessage,
    ScriptedMotion, Site, SweptDisplacement, TargetTagEffect, TargetTagEffects, TargetTagSnapshot,
    TrackedTarget, VelocityAxis, VelocityOp, ViewSightProfile, ViewTargetQuery, World,
    named_pool_records,
};

use machine::{Event, Machine, Startup, VarKey};
use shapes::source_key;
use vm::Vm;
use voice::InstanceContext;

/// A single body using the same authored graph engine as one-shot initialization.
#[derive(Clone)]
pub struct Component {
    graphs: Arc<GraphStore>,
    machine: Machine,
    halted: bool,
    status_children: std::collections::BTreeMap<u16, Vec<(u16, u32)>>,
}

impl Component {
    /// Rebind the VM's owner wire entity ID when transferring a live entity
    /// between player possession and an unpossessed room entity (e.g. D.Va MEKA).
    pub fn rebind_owner(&mut self, entity: u32) {
        self.machine.snapshot.entity = entity;
    }

    /// Release host effects and queued work, including after a fatal VM fault.
    pub fn teardown(&mut self, world: &mut impl World) -> Result<(), InitFault> {
        let notify_observers = !self.halted;
        self.run_with_budget(world, |vm| {
            let roots = vm
                .machine
                .snapshot
                .instances
                .iter()
                .filter_map(|(&id, instance)| instance.parent.is_none().then_some(id))
                .collect::<Vec<_>>();
            for root in roots {
                vm.destroy(root)?;
            }
            if notify_observers {
                vm.notify_code(1)?;
            }
            Ok(())
        })
    }
    pub fn register_code_observer(&mut self, token: u64, identifier: Option<u64>) {
        if !self.machine.code_observers.contains(&(token, identifier)) {
            self.machine.code_observers.push((token, identifier));
        }
    }

    pub fn unregister_code_observer(&mut self, token: u64) {
        self.machine
            .code_observers
            .retain(|(registered, _)| *registered != token);
    }

    pub fn code_value(
        &mut self,
        identifier: u64,
        initial: Value,
        world: &mut impl World,
    ) -> Result<(bool, Value), InitFault> {
        let mut result = None;
        self.run(world, |vm| {
            result = Some(vm.code_value(identifier, initial)?);
            Ok(())
        })?;
        Ok(result.expect("completed code value operation"))
    }
    pub fn start(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        max_work: usize,
    ) -> Result<Self, InitFault> {
        Self::start_with_options(
            graphs,
            entity,
            entity_variables,
            roots,
            frame,
            world,
            (max_work, false, true),
        )
    }

    /// Starts the machine under the reference component policy. `strict`
    /// mirrors `Component.strict`: strict keeps every unresolved native and
    /// unmodeled state class a loud report; the normal policy applies the
    /// reference fallbacks (typed null from `default_native`, plain base
    /// lifecycle for unmodeled classes).
    pub fn start_with_policy(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        (max_work, strict): (usize, bool),
    ) -> Result<Self, InitFault> {
        Self::start_with_options(
            graphs,
            entity,
            entity_variables,
            roots,
            frame,
            world,
            (max_work, false, strict),
        )
    }

    pub fn start_with_public_schema(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        max_work: usize,
    ) -> Result<Self, InitFault> {
        Self::start_with_options(
            graphs,
            entity,
            entity_variables,
            roots,
            frame,
            world,
            (max_work, true, true),
        )
    }

    pub fn start_with_public_schema_policy(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        (max_work, strict): (usize, bool),
    ) -> Result<Self, InitFault> {
        Self::start_with_options(
            graphs,
            entity,
            entity_variables,
            roots,
            frame,
            world,
            (max_work, true, strict),
        )
    }

    /// Starts the machine under an explicit `UnknownsPolicy`.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_unknowns_policy(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        max_work: usize,
        policy: UnknownsPolicy,
    ) -> Result<Self, InitFault> {
        Self::start_with_options(
            graphs,
            entity,
            entity_variables,
            roots,
            frame,
            world,
            (max_work, false, policy.is_refuse()),
        )
    }

    pub fn unknowns_policy(&self) -> UnknownsPolicy {
        self.machine.snapshot.unknowns_policy
    }

    pub fn set_unknowns_policy(&mut self, policy: UnknownsPolicy) {
        let strict = policy.is_refuse();
        self.machine.strict = strict;
        self.machine.snapshot.strict = strict;
        self.machine.snapshot.unknowns_policy = policy;
    }

    fn start_with_options(
        graphs: Arc<GraphStore>,
        entity: u32,
        entity_variables: Variables,
        roots: Vec<Root>,
        frame: u32,
        world: &mut impl World,
        (max_work, public_schemas, strict): (usize, bool, bool),
    ) -> Result<Self, InitFault> {
        let mut machine = Machine::new(entity, entity_variables, frame, max_work)?;
        machine.public_schemas = public_schemas;
        machine.strict = strict;
        machine.snapshot.strict = strict;
        machine.snapshot.unknowns_policy = UnknownsPolicy::from_strict(strict);
        Vm::new(&graphs, world, &mut machine).start(roots)?;
        machine.capture_outputs();
        Ok(Self {
            graphs,
            machine,
            halted: false,
            status_children: std::collections::BTreeMap::new(),
        })
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        (!self.halted).then_some(&self.machine.snapshot)
    }

    /// Whether any active state drives server-authoritative motion that the
    /// client does not predict locally (and therefore needs an owner correction
    /// window and 62.5 Hz streaming while active).
    ///
    /// Structural retail criteria (no hero/graph GUID hardcoding):
    /// 1. Any active `server_only` `STU_316CFEF2` movement modifier state.
    /// 2. Any active `STU_4773DA56` server-driven direction/dash state.
    /// 3. Any active `STUStatescriptStateChaseVar` inside a graph that also
    ///    contains both `STU_4773DA56` and a `server_only` `STU_316CFEF2`
    ///    (the charge-lead phase immediately preceding a server-driven dash).
    pub fn requires_server_motion_window(&self) -> bool {
        let Some(snapshot) = self.snapshot() else {
            return false;
        };
        for instance in snapshot.instances.values() {
            let Some(graph) = self.graphs.graph(instance.graph) else {
                continue;
            };
            let mut has_server_dash_graph = None;
            for (&raw, state) in &instance.states {
                if !state.active {
                    continue;
                }
                let Some(node) = graph.state(usize::from(raw)) else {
                    continue;
                };
                if node.class == "STU_4773DA56"
                    || (node.server_only && node.class == "STU_316CFEF2")
                {
                    return true;
                }
                if node.class == "STUStatescriptStateChaseVar" {
                    let is_server_dash_graph = *has_server_dash_graph.get_or_insert_with(|| {
                        let has_dir_mod = graph.nodes.iter().any(|n| n.class == "STU_4773DA56");
                        let has_srv_move_mod = graph
                            .nodes
                            .iter()
                            .any(|n| n.server_only && n.class == "STU_316CFEF2");
                        has_dir_mod && has_srv_move_mod
                    });
                    if is_server_dash_graph {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Inspect the component's random stream without drawing from it.
    pub fn random_checkpoint(&self) -> RandomCheckpoint {
        self.machine.random_checkpoint()
    }

    pub fn graph_store(&self) -> &GraphStore {
        &self.graphs
    }

    pub fn now_ms(&self) -> u64 {
        self.machine.now_ms
    }

    pub fn spawn_searches(&self) -> impl Iterator<Item = (SpawnSearchKey, SpawnSearch)> + '_ {
        self.snapshot()
            .into_iter()
            .flat_map(|snapshot| &snapshot.instances)
            .flat_map(|(&instance, state)| {
                state.states.iter().filter_map(move |(&raw, state)| {
                    let search = state.spawn_search.filter(|_| state.active)?;
                    Some((
                        SpawnSearchKey {
                            instance,
                            raw,
                            activation: state.activation,
                            start_ms: state.start_ms,
                        },
                        search,
                    ))
                })
            })
    }

    pub fn queue_spawn_result(
        &mut self,
        frame: u32,
        key: SpawnSearchKey,
        positions: Vec<[f64; 3]>,
    ) -> Result<(), InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        let active = self
            .machine
            .snapshot
            .instances
            .get(&key.instance)
            .and_then(|instance| instance.states.get(&key.raw))
            .is_some_and(|state| {
                state.active
                    && state.activation == key.activation
                    && state.start_ms == key.start_ms
                    && state.spawn_search.is_some()
            });
        if !active {
            return Ok(());
        }
        let due_ms = frame_start(frame);
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        self.machine
            .queues
            .push(key.instance, due_ms, Event::SpawnResult { key, positions })?;
        Ok(())
    }

    /// Report the outcome of an in-flight owner move request to its state.
    /// The state clears the request at delivery, so only the first report
    /// for an activation reaches the graph. Results for exited or replaced
    /// activations are discarded without an error.
    pub fn queue_move_result(
        &mut self,
        frame: u32,
        key: MoveToKey,
        outcome: MoveOutcome,
    ) -> Result<(), InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        let active = self
            .machine
            .snapshot
            .instances
            .get(&key.instance)
            .and_then(|instance| instance.states.get(&key.raw))
            .is_some_and(|state| state.accepts_move_result(key));
        if !active || self.machine.owner_dead {
            return Ok(());
        }
        // Settle current-frame input and scope cancellation before delivery.
        let due_ms = frame_start(frame) + FRAME_MS - 1;
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        self.machine
            .queues
            .push(key.instance, due_ms, Event::MoveResult { key, outcome })?;
        Ok(())
    }

    /// Consume reports only after the body graph path is ready for authority.
    pub fn take_shots(&mut self) -> Option<Vec<ShotEvent>> {
        Some(
            self.take_reported_shots()?
                .into_iter()
                .map(|shot| shot.event)
                .collect(),
        )
    }

    pub fn take_reported_shots(&mut self) -> Option<Vec<ReportedShot>> {
        let shots = std::mem::take(&mut self.machine.shots);
        self.snapshot()?.initialization_complete().then_some(shots)
    }

    pub fn shot_node(&self, shot: &ShotEvent) -> Option<&Node> {
        let snapshot = self.snapshot()?;
        let instance = snapshot.instances.get(&shot.instance)?;
        if snapshot.entity != shot.entity || instance.graph != shot.graph {
            return None;
        }
        self.graphs
            .graph(shot.graph)?
            .state(usize::from(shot.raw_state))
            .filter(|node| node.class == "STUStatescriptStateWeaponVolley")
    }

    pub fn evaluate_shot_config(
        &self,
        shot: &ShotEvent,
        config: &Json,
        world: &mut impl World,
    ) -> Result<Value, EvalError> {
        self.shot_node(shot)
            .ok_or(EvalError::MalformedConfig("shot source"))?;
        self.evaluate_state_config(shot.instance, shot.raw_state, config, world)
    }

    pub fn evaluate_state_config(
        &self,
        instance: u16,
        raw_state: u16,
        config: &Json,
        world: &mut impl World,
    ) -> Result<Value, EvalError> {
        let snapshot = self
            .snapshot()
            .ok_or(EvalError::MalformedConfig("state source"))?;
        let graph = snapshot
            .instances
            .get(&instance)
            .ok_or(EvalError::MalformedConfig("state source"))?
            .graph;
        let node = self
            .graphs
            .graph(graph)
            .and_then(|graph| graph.state(usize::from(raw_state)))
            .ok_or(EvalError::MalformedConfig("state source"))?;
        let mut context = InstanceContext {
            machine: &self.machine,
            graphs: &self.graphs,
            world,
            site: Site {
                entity: snapshot.entity,
                instance,
                graph,
                node: Some(node.pos),
            },
            reads: Vec::new(),
            priority_reads: Vec::new(),
            foreign_reads: Vec::new(),
            cycle_candidate: None,
            parameters: None,
            health_target_facts: None,
            observed_sample: None,
            settled_damage: false,
            watcher: None,
            read_native: false,
            read_clock: false,
            untrusted_native: false,
            tolerated_configs: Vec::new(),
        };
        script_expr::evaluate(config, &mut context)
    }

    pub fn resolved_variable(&self, instance: u16, variable: Variable) -> Option<Value> {
        (!self.halted).then(|| self.machine.value(source_key(instance, variable), None))
    }

    pub fn permits_entity_stack(&self, id: u32, priority: StackPriority) -> Option<bool> {
        (!self.halted).then(|| {
            self.machine
                .allows_stack(VarKey::Entity(id), priority, None)
        })
    }

    /// Publish authoritative totals after the host settles a health-pool change.
    pub fn sync_body_health(&mut self, world: &mut impl World) -> Result<(), InitFault> {
        let site = Site {
            entity: self.machine.snapshot.entity,
            instance: 0,
            graph: 0,
            node: None,
        };
        self.run(world, |vm| vm.publish_health_totals(site))
    }

    pub fn set_entity_variable(
        &mut self,
        id: u32,
        value: Value,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| {
            let key = VarKey::Entity(id);
            let old = vm.machine.value(key, None);
            vm.set_base(key, value);
            vm.notify_value(key, &old, None)
        })
    }

    #[doc(hidden)]
    pub fn set_instance_variable(
        &mut self,
        instance: u16,
        id: u32,
        value: Value,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| {
            let key = VarKey::Instance(instance, id);
            let old = vm.machine.value(key, None);
            vm.set_base(key, value);
            vm.notify_value(key, &old, None)
        })
    }

    #[doc(hidden)]
    pub fn begin_state(
        &mut self,
        instance: u16,
        raw: u16,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| vm.begin(machine::StateKey { instance, raw }, 0))
    }

    /// Read the rows published by state lifecycle and dependency events.
    /// Authoritative modifiers require a fully supported runtime path.
    pub fn movement_modifiers(
        &mut self,
        _world: &mut impl World,
    ) -> Result<Option<BTreeMap<ModifierKey, Modifier>>, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        Ok(self
            .machine
            .snapshot
            .initialization_complete()
            .then(|| self.machine.movement_modifiers.clone()))
    }

    pub fn published_movement_modifiers(&self) -> Option<&BTreeMap<ModifierKey, Modifier>> {
        (!self.halted).then_some(&self.machine.movement_modifiers)
    }

    /// Read active channel-2 `MOVE_DIRECTION` vector modifiers published by
    /// `STU_316CFEF2` states (e.g. Doomfist Rocket Punch `0x0D06:76`).
    pub fn direction_modifiers(&self) -> Option<&BTreeMap<ModifierKey, DirectionModifier>> {
        (!self.halted && self.machine.snapshot.initialization_complete())
            .then_some(&self.machine.direction_modifiers)
    }

    /// Read the tether belonging to a live ticking state of this body.
    pub fn active_tether(&self) -> Option<TetherConstraint> {
        let snapshot = self.snapshot()?;
        self.machine.ticking.iter().find_map(|(instance, ticks)| {
            let states = &snapshot.instances.get(instance)?.states;
            ticks
                .keys()
                .filter_map(|raw| states.get(raw))
                .find_map(State::tether)
        })
    }

    /// Return the active complete inline `STUCharacterMoverComponent` override
    /// (e.g. Wrecking Ball Roll form `STU_ED2B22BD`) when exactly one is active.
    pub fn active_mover_override(&self) -> Option<crate::script_modifiers::MoverProfile> {
        if self.halted || self.machine.mover_overrides.len() != 1 {
            return None;
        }
        self.machine.mover_overrides.values().next().copied()
    }
}

pub fn initialize(
    graphs: &GraphStore,
    entity: u32,
    entity_variables: Variables,
    roots: Vec<Root>,
    world: &mut impl World,
    max_work: usize,
) -> Result<Snapshot, InitFault> {
    let mut machine = Machine::new(entity, entity_variables, 0, max_work)?;
    Vm::new(graphs, world, &mut machine).start(roots)?;
    machine.capture_outputs();
    Ok(machine.snapshot)
}
