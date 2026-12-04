//! StateScript virtual machine execution, scheduling, abilities, and node dispatch.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use indexmap::IndexMap;
use orpheus_runtime::format::parse_guid;
use orpheus_wire::commands::Command;
use serde_json::Value as Json;

use crate::{
    script_expr::{self, EvalError, Scope, StackPriority, truthy},
    script_graph::{
        Graph, GraphStore, Node, asset_guid, decode_link, directed_numeric_payload,
        message_parameter_id,
    },
    script_runtime::{ButtonEdge, DispatchOrigin, FRAME_MS, button_edges, frame_start},
    script_wire::{Value, Variables},
};

use super::{
    ABILITY_HELD, ABILITY_PUSHED, ABILITY_RUNNING, ABORT_PLUG, MAX_EVENTS_PER_UPDATE,
    MAX_PLAY_INSTANCES, MAX_PLUG_DEPTH, Root, SCRIPT_SOURCE,
    machine::{
        AbilityPress, Event, LinkValue, LogicalButtonStage, Machine, ObservationInput,
        ObservedSample, Startup, StateKey, UnavailableSample, VarKey, VariableLink,
    },
    shapes::{
        ability_is_stacked, array_field, configured, field, is_entry, is_self_target, same,
        source_key, stored,
    },
    types::{
        AbilityCooldown, BufferedPress, Diagnostic, InitFault, Instance, InstanceScope, Issue,
        State, StateKind,
    },
    voice::InstanceContext,
    world::{HostHealthContext, PlayScript, RoomCue, RoomMessage, Site, World},
};

mod contact_combat;
mod effects;
mod eval_routing;
mod messaging;
mod nodes;
mod retail_catalog;
mod static_trace;
mod switches_lifecycle;
mod target_tracking;
mod transitions;

pub(super) struct Vm<'graph, 'world, 'machine, W> {
    pub(super) graphs: &'graph GraphStore,
    pub(super) world: &'world mut W,
    pub(super) machine: &'machine mut Machine,
    pub(super) parameters: Option<Arc<Variables>>,
    health_context: HostHealthContext,
    observed_input: Option<ObservationInput>,
    pub(super) command_frame: Option<u32>,
    origin: DispatchOrigin,
    settled_damage_receiver: Option<u16>,
    pub(super) output_write_depth: usize,
}

impl<'graph, 'world, 'machine, W: World> Vm<'graph, 'world, 'machine, W> {
    pub(in crate::script_init) fn new(
        graphs: &'graph GraphStore,
        world: &'world mut W,
        machine: &'machine mut Machine,
    ) -> Self {
        Self {
            graphs,
            world,
            machine,
            parameters: None,
            health_context: HostHealthContext::default(),
            observed_input: None,
            command_frame: None,
            origin: DispatchOrigin::Ordinary,
            settled_damage_receiver: None,
            output_write_depth: 0,
        }
    }

    pub(in crate::script_init) fn start(&mut self, mut roots: Vec<Root>) -> Result<(), InitFault> {
        let mut seen = HashSet::new();
        for root in &roots {
            let valid = if root.is_server_only() {
                root.id == 0
            } else {
                root.id != 0 && seen.insert(root.id)
            };
            if !valid {
                return Err(InitFault::InvalidRoot(root.id));
            }
        }
        let private_count = roots.len() - seen.len();
        if private_count != 0 {
            let highest_public = seen.into_iter().max().unwrap_or(0);
            if private_count > usize::from(u16::MAX - highest_public) {
                return Err(InitFault::InstanceIdExhausted);
            }
            roots.sort_by_key(Root::is_server_only);
        }
        for root in roots {
            let (id, scope) = if root.is_server_only() {
                (
                    self.machine.next_instance_id(true)?,
                    InstanceScope::Isolated,
                )
            } else {
                (root.id, InstanceScope::Projected)
            };
            let startup = if root.run_startup {
                Startup::Ordinary
            } else {
                Startup::Passive
            };
            if self.create(id, root.graph, None, root.variables, startup, scope)? {
                if let Some(raw) = root.initial_state {
                    self.post(id, Event::Begin(raw))?;
                }
            }
        }
        self.run()
    }

    pub(in crate::script_init) fn instance_scope(&self, id: u16) -> InstanceScope {
        self.machine
            .snapshot
            .instances
            .get(&id)
            .map_or(InstanceScope::Projected, |instance| instance.scope)
    }

    pub(in crate::script_init) fn spend(
        &mut self,
        operation: &'static str,
    ) -> Result<(), InitFault> {
        self.machine.work_left =
            self.machine
                .work_left
                .checked_sub(1)
                .ok_or(InitFault::WorkBudget {
                    limit: self.machine.max_work,
                    operation,
                })?;
        Ok(())
    }

    pub(in crate::script_init) fn create(
        &mut self,
        id: u16,
        graph: u32,
        parent: Option<(u16, u16)>,
        mut variables: Variables,
        startup: Startup,
        scope: InstanceScope,
    ) -> Result<bool, InitFault> {
        self.spend("instance creation")?;
        let Some(definition) = self.graphs.graph(graph) else {
            self.record_diagnostic(Diagnostic {
                site: Site {
                    entity: self.machine.snapshot.entity,
                    instance: id,
                    graph,
                    node: None,
                },
                issue: Issue::MissingGraph(graph),
                registration_rejected: false,
                server_only: scope.is_server_only(),
            });
            return Ok(false);
        };
        let apply_schema =
            self.machine.public_schemas && !matches!(startup, Startup::Played { .. });
        self.machine.claim_instance_id(id, scope.is_isolated())?;
        self.machine.snapshot_dirty = true;
        self.machine.snapshot.instances.insert(
            id,
            Instance {
                graph,
                revision: 1,
                start_ms: self.machine.now_ms,
                retire_after_frame: matches!(startup, Startup::Played { auto_retire: true })
                    .then(|| self.machine.frame.saturating_add(1)),
                scope,
                parent,
                variables: if apply_schema {
                    Variables::new()
                } else {
                    std::mem::take(&mut variables)
                },
                states: IndexMap::new(),
                join_inputs: BTreeMap::new(),
            },
        );
        if apply_schema {
            let site = Site {
                entity: self.machine.snapshot.entity,
                instance: id,
                graph,
                node: None,
            };
            let schema = field(&definition.fields, "m_publicSchema");
            let mut defaults = Variables::new();
            if !schema.is_null() {
                if !matches!(
                    field(schema, "$").as_str(),
                    Some("STUStatescriptSchema" | "STU_77990ED7")
                ) || (!field(schema, "m_89EAAC40").is_null()
                    && (field(schema, "$").as_str() != Some("STU_77990ED7")
                        || field(schema, "m_89EAAC40").as_str().and_then(parse_guid)
                            != Some(0x0580_0000_0000_0000 | u64::from(graph))))
                {
                    self.report(site, Issue::UnsupportedField("played graph schema"));
                } else {
                    let rows = field(schema, "m_entries");
                    if !rows.is_null() && !rows.is_array() {
                        self.report(site, Issue::UnsupportedField("played graph schema entries"));
                    }
                    for row in array_field(schema, "m_entries") {
                        self.spend("public schema evaluation")?;
                        if !row.is_object() {
                            self.report(site, Issue::UnsupportedField("played graph schema row"));
                            continue;
                        }
                        let config = field(row, "m_value");
                        if config.is_null() {
                            continue;
                        }
                        let identifier_config = field(row, "m_0D09D2D9");
                        if identifier_config.is_null() {
                            continue;
                        }
                        let Some(identifier) = identifier_config.as_str().and_then(parse_guid)
                        else {
                            self.report(
                                site,
                                Issue::UnsupportedField("played graph schema identifier"),
                            );
                            continue;
                        };
                        if identifier == 0 {
                            continue;
                        }
                        if let Some(value) = self.evaluate_at(site, config, None) {
                            defaults.insert(u32::from(identifier as u16), value);
                        }
                    }
                }
            }
            defaults.extend(variables);
            self.machine
                .snapshot
                .instances
                .get_mut(&id)
                .expect("created instance")
                .variables = defaults;
        }
        if !matches!(startup, Startup::Passive | Startup::Played { .. }) {
            for position in definition.entries.iter().flatten() {
                if definition
                    .node(*position)
                    .is_some_and(|node| node.runs_on_server() && is_entry(node))
                {
                    self.post(id, Event::Entry(*position))?;
                }
            }
        }
        Ok(true)
    }

    pub(in crate::script_init) fn run(&mut self) -> Result<(), InitFault> {
        loop {
            self.update()?;
            self.notify_code(1)?;
            if self
                .machine
                .queues
                .next_due()
                .is_none_or(|due| due > self.machine.now_ms)
            {
                return Ok(());
            }
        }
    }

    pub(in crate::script_init) fn advance_frame(
        &mut self,
        frame: u32,
        command: Option<Command>,
    ) -> Result<(), InitFault> {
        self.machine.frame = frame;
        self.machine.now_ms = frame_start(frame);
        if let Some(command) = command {
            self.queue_buttons(command)?;
        }
        let end = self.machine.now_ms + FRAME_MS - 1;
        loop {
            let due = self
                .machine
                .queues
                .next_due()
                .filter(|&due| due <= end)
                .unwrap_or(end);
            self.machine.now_ms = self.machine.now_ms.max(due);
            self.update()?;
            self.notify_code(1)?;
            if self.machine.now_ms == end
                && self.machine.queues.next_due().is_none_or(|due| due > end)
            {
                return self.report_active_volleys();
            }
        }
    }

    pub(in crate::script_init) fn queue_buttons(
        &mut self,
        mut command: Command,
    ) -> Result<(), InitFault> {
        if self.machine.control_blocked {
            command.buttons = 0;
            command.action = 0;
            command.forward = 0;
            command.right = 0;
        }
        let next_directions = crate::script_runtime::direction_bits(command.forward, command.right);
        let edges: Vec<_> = button_edges(
            self.machine.command_buttons,
            command.buttons,
            command.action,
        )
        .chain(crate::script_runtime::direction_edges(
            self.machine.command_directions,
            next_directions,
        ))
        .collect();
        self.machine
            .queues
            .reserve(edges.len() * self.machine.snapshot.instances.len())?;
        for &id in self.machine.snapshot.instances.keys() {
            for &edge in &edges {
                self.machine
                    .queues
                    .push(id, self.machine.now_ms, Event::Button(edge))?;
            }
        }
        self.machine.command_buttons = command.buttons;
        self.machine.command_directions = next_directions;
        Ok(())
    }

    pub(in crate::script_init) fn button_edge(
        &mut self,
        id: u16,
        edge: ButtonEdge,
    ) -> Result<(), InitFault> {
        if edge.pressed {
            if !self.machine.held_buttons.contains(&edge.button) {
                self.machine.held_buttons.push(edge.button);
                self.machine.button_press_seq = self.machine.button_press_seq.wrapping_add(1);
                let seq = self.machine.button_press_seq;
                if let Some((_, ts, press_seq)) = self
                    .machine
                    .button_press_ms
                    .iter_mut()
                    .find(|(b, _, _)| *b == edge.button)
                {
                    *ts = self.machine.now_ms;
                    *press_seq = seq;
                } else {
                    self.machine
                        .button_press_ms
                        .push((edge.button, self.machine.now_ms, seq));
                }
            }
        } else {
            self.machine
                .held_buttons
                .retain(|&button| button != edge.button);
        }
        let graph = self.graph(id);
        for raw in graph.logical_button_slots() {
            let Some(node) = graph.state(usize::from(raw)) else {
                continue;
            };
            if !node.runs_on_server() {
                continue;
            }
            let key = StateKey { instance: id, raw };
            if node.class == "STUStatescriptStateAbility" {
                self.spend("ability button edge")?;
                self.ability_edge(key, node, edge)?;
                continue;
            }
            if node.class != "STUStatescriptStateLogicalButton" {
                continue;
            }
            self.spend("logical button edge")?;
            if self.logical_button_id(id, node, None) != Some(edge.button)
                || self.logical_button_blocked(key, node, edge.button)
            {
                continue;
            }
            if edge.pressed && !self.logical_button_allows_press(id, node) {
                continue;
            }
            if edge.pressed {
                let state = self.machine.snapshot.instances[&id]
                    .states
                    .entry(raw)
                    .or_insert_with(|| State::dormant(StateKind::LogicalButton { down: false }));
                state.buffered_press = Some(BufferedPress {
                    time_ms: self.machine.now_ms,
                    activation: state.activation.wrapping_add(u16::from(!state.active)),
                    button: edge.button,
                });
            }
            if self.state(key).is_some_and(|state| {
                state.active && !state.ending
                    && matches!(state.kind, StateKind::LogicalButton { down } if down != edge.pressed)
            }) {
                self.set_button_down(key, node, edge.pressed, 0)?;
            }
        }
        if edge.pressed {
            let mut recheck = Vec::new();
            for condition in &self.graph(id).nodes {
                if condition.class != "STU_7DEB522D"
                    || (!configured(condition, "m_00994FF0")
                        && !configured(condition, "m_87F97379"))
                {
                    continue;
                }
                if self.logical_button_id(id, condition, None) != Some(edge.button) {
                    continue;
                }
                for target in array_field(&condition.fields, "m_122DF0CA") {
                    if let Some(raw) = target.as_u64().and_then(|value| u16::try_from(value).ok()) {
                        recheck.push(raw);
                    }
                }
            }
            for raw in recheck {
                let key = StateKey { instance: id, raw };
                if self
                    .state(key)
                    .is_some_and(|state| state.active && !state.ending)
                {
                    if let Some(node) = self.graph(id).state(usize::from(raw)) {
                        self.try_complete(key, node, 0)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn logical_button_id(
        &mut self,
        id: u16,
        node: &Node,
        watcher: Option<StateKey>,
    ) -> Option<u8> {
        let value = self.evaluate(id, node, field(&node.fields, "m_logicalButton"), watcher)?;
        u8::try_from(script_expr::to_int(&value, 0)).ok()
    }

    pub(in crate::script_init) fn button_held(&mut self, key: StateKey, node: &Node) -> bool {
        self.logical_button_id(key.instance, node, None)
            .is_some_and(|button| self.machine.held_buttons.contains(&button))
    }

    pub(in crate::script_init) fn button_is_blocked(&self, button: u8) -> bool {
        self.machine.control_blocked || self.machine.button_blocks[usize::from(button)] != 0
    }

    pub(in crate::script_init) fn effective_button_held(&self, button: u8) -> bool {
        self.machine.held_buttons.contains(&button) && !self.button_is_blocked(button)
    }

    pub(in crate::script_init) fn logical_button_blocked(
        &mut self,
        key: StateKey,
        node: &Node,
        button: u8,
    ) -> bool {
        self.button_is_blocked(button)
            && !self
                .evaluate(key.instance, node, field(&node.fields, "m_53C4B6A6"), None)
                .is_some_and(|value| truthy(&value))
    }

    pub(in crate::script_init) fn logical_button_allows_press(
        &mut self,
        id: u16,
        node: &Node,
    ) -> bool {
        !self.machine.owner_dead
            || self
                .evaluate(id, node, field(&node.fields, "m_5AE05408"), None)
                .is_some_and(|value| truthy(&value))
    }

    pub(in crate::script_init) fn logical_button_admitted_and_held(
        &mut self,
        key: StateKey,
        node: &Node,
        button: u8,
    ) -> bool {
        self.machine.held_buttons.contains(&button)
            && !self.logical_button_blocked(key, node, button)
            && self.logical_button_allows_press(key.instance, node)
    }

    pub(in crate::script_init) fn resync_logical_buttons(
        &mut self,
        button_filter: Option<u8>,
        depth: usize,
    ) -> Result<(), InitFault> {
        let keys: Vec<_> = self
            .machine
            .snapshot
            .instances
            .iter()
            .flat_map(|(&instance, script)| {
                script.states.iter().filter_map(move |(&raw, state)| {
                    (state.active
                        && !state.ending
                        && matches!(state.kind, StateKind::LogicalButton { .. }))
                    .then_some(StateKey { instance, raw })
                })
            })
            .collect();
        for key in keys {
            self.spend("logical button resync")?;
            let Some(state) = self
                .state(key)
                .filter(|state| state.active && !state.ending)
            else {
                continue;
            };
            let StateKind::LogicalButton { down } = state.kind else {
                continue;
            };
            if button_filter.is_none() && !down {
                continue;
            }
            let node = self
                .graph(key.instance)
                .state(usize::from(key.raw))
                .expect("logical button state");
            let Some(button) = self
                .logical_button_id(key.instance, node, None)
                .filter(|&button| button_filter.is_none_or(|filter| filter == button))
            else {
                continue;
            };
            let held = self.logical_button_admitted_and_held(key, node, button);
            if held != down {
                self.set_button_down(key, node, held, depth)?;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn release_button_block(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let StateKind::ButtonBlock(Some(button)) = state.kind else {
            return Ok(());
        };
        // Clear ownership before button callbacks can end or destroy this state again.
        state.kind = StateKind::ButtonBlock(None);
        let count = &mut self.machine.button_blocks[usize::from(button)];
        *count -= 1;
        self.resync_logical_buttons(Some(button), depth)
    }

    pub(in crate::script_init) fn enter_button(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let state = self.state(key).expect("active logical button");
        let activation = state.activation;
        let initial_stage = LogicalButtonStage {
            activation,
            revision: state.logical_button_revision,
            down: false,
        };
        let buffer = state
            .buffered_press
            .filter(|press| press.activation == activation);
        let button = self.logical_button_id(key.instance, node, Some(key));
        self.state_mut(key)
            .expect("active logical button")
            .logical_button_binding = button;
        let buffer = buffer.filter(|press| button == Some(press.button));
        let blocked = button.is_some_and(|button| self.logical_button_blocked(key, node, button))
            || !self.logical_button_allows_press(key.instance, node);
        let duration = field(&node.fields, "m_246438AD");
        let early = if let Some(press) = buffer.filter(|_| !duration.is_null() && !blocked) {
            let waited = ((self.machine.now_ms - press.time_ms) as f64 / 1000.0) as f32;
            self.evaluate(key.instance, node, duration, None)
                .is_some_and(|value| f64::from(waited) <= script_expr::to_float(&value))
        } else {
            false
        };
        if early {
            self.follow(key.instance, node, "m_onGoingDownPlug", Some(key), depth)?;
        }
        if !self.logical_button_stage_is_current(key, initial_stage) {
            return Ok(());
        }
        let blocked = blocked
            || (early
                && (button.is_some_and(|button| self.logical_button_blocked(key, node, button))
                    || !self.logical_button_allows_press(key.instance, node)));
        let require_fresh_press = self
            .evaluate(key.instance, node, field(&node.fields, "m_4B925089"), None)
            .is_some_and(|value| truthy(&value));
        let held = !require_fresh_press && !blocked && self.button_held(key, node);
        let buffered = early && !blocked;
        let down = held || buffered;
        self.state_mut(key).expect("active logical button").kind =
            StateKind::LogicalButton { down };
        let stage = LogicalButtonStage {
            down,
            ..initial_stage
        };
        if early {
            self.queue_logical_button_branch(key, stage)?;
        } else {
            self.follow_logical_button_branch(
                key,
                stage,
                self.current_observation_sample(),
                depth,
            )?;
        }
        if buffered && !held {
            self.post_after(key.instance, 1, Event::Timer(key.raw, 1))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn refresh_logical_button_binding(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let button = self.logical_button_id(key.instance, node, Some(key));
        let state = self.state_mut(key).expect("active logical button");
        let StateKind::LogicalButton { down } = state.kind else {
            return Ok(());
        };
        if state.ending || state.logical_button_binding == button {
            return Ok(());
        }
        state.logical_button_binding = button;
        state.buffered_press = state
            .buffered_press
            .filter(|press| Some(press.button) == button);
        // A synthetic release scheduled for the old buffer cannot release the new binding.
        self.machine.queues.retain(
            key.instance,
            |_, event| !matches!(event, Event::Timer(raw, 1) if *raw == key.raw),
        );
        let held =
            button.is_some_and(|button| self.logical_button_admitted_and_held(key, node, button));
        if held != down {
            self.set_button_down(key, node, held, 0)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn set_button_down(
        &mut self,
        key: StateKey,
        node: &Node,
        down: bool,
        depth: usize,
    ) -> Result<(), InitFault> {
        let state = self.state_mut(key).expect("active logical button");
        if state.kind == (StateKind::LogicalButton { down }) {
            return Ok(());
        }
        state.kind = StateKind::LogicalButton { down };
        // A listener can leave and re-enter the same branch before its queue runs.
        state.logical_button_revision = state.logical_button_revision.wrapping_add(1);
        let stage = LogicalButtonStage {
            activation: state.activation,
            revision: state.logical_button_revision,
            down,
        };
        let (previous, edge) = if down {
            ("m_1C9EF058", "m_onGoingDownPlug")
        } else {
            ("m_80AF45FB", "m_onComingUpPlug")
        };
        self.exit_subgraph(key.instance, node, previous, depth + 1)?;
        if !self.logical_button_stage_is_current(key, stage) {
            return Ok(());
        }
        self.follow(key.instance, node, edge, Some(key), depth)?;
        if self.logical_button_stage_is_current(key, stage) {
            self.queue_logical_button_branch(key, stage)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn queue_logical_button_branch(
        &mut self,
        key: StateKey,
        stage: LogicalButtonStage,
    ) -> Result<(), InitFault> {
        // Edge callbacks can schedule state changes for this same instant.
        self.post(
            key.instance,
            Event::LogicalButtonBranch {
                state: key.raw,
                stage,
                sample: self.current_observation_sample(),
            },
        )
    }

    pub(in crate::script_init) fn current_observation_sample(&self) -> Option<Arc<ObservedSample>> {
        self.observed_input
            .as_ref()
            .map(|input| Arc::clone(&input.sample))
    }

    pub(in crate::script_init) fn logical_button_stage_is_current(
        &self,
        key: StateKey,
        stage: LogicalButtonStage,
    ) -> bool {
        self.state(key).is_some_and(|state| {
            state.active
                && !state.ending
                && state.activation == stage.activation
                && state.logical_button_revision == stage.revision
                && state.kind == (StateKind::LogicalButton { down: stage.down })
        })
    }

    pub(in crate::script_init) fn follow_logical_button_branch(
        &mut self,
        key: StateKey,
        stage: LogicalButtonStage,
        sample: Option<Arc<ObservedSample>>,
        depth: usize,
    ) -> Result<(), InitFault> {
        if self.logical_button_stage_is_current(key, stage) {
            let node = self
                .graph(key.instance)
                .state(usize::from(key.raw))
                .expect("logical button state");
            let path = if stage.down {
                "m_80AF45FB"
            } else {
                "m_1C9EF058"
            };
            let follow = |vm: &mut Self| {
                vm.follow(key.instance, node, path, Some(key), depth)
                    .map(|_| ())
            };
            if let Some(sample) = sample {
                // Once the input transition commits, its branch owns the lifecycle.
                self.resume_observed(
                    ObservationInput {
                        sample,
                        on_unavailable: UnavailableSample::ReadCurrent,
                    },
                    follow,
                )?;
            } else {
                follow(self)?;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn ability_buttons(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Option<[u8; 3]> {
        let mut buttons = [0; 3];
        for (button, field_name) in
            buttons
                .iter_mut()
                .zip(["m_A5F1A77B", "m_A368407D", "m_8CBD15DA"])
        {
            let value = self.evaluate(key.instance, node, field(&node.fields, field_name), None)?;
            *button = u8::try_from(script_expr::to_int(&value, 0)).ok()?;
        }
        Some(buttons)
    }

    pub(in crate::script_init) fn ability_edge(
        &mut self,
        key: StateKey,
        node: &Node,
        edge: ButtonEdge,
    ) -> Result<(), InitFault> {
        if !edge.pressed
            || edge.button == 0
            || self.button_is_blocked(edge.button)
            || !self
                .ability_buttons(key, node)
                .is_some_and(|buttons| buttons.contains(&edge.button))
        {
            return Ok(());
        }
        let state = self.state(key);
        let active = state.is_some_and(|state| state.active);
        let activation = state
            .map_or(0, |state| state.activation)
            .wrapping_add(u16::from(!active));
        let now = self.machine.now_ms;
        let presses = self.machine.ability_presses.entry(key).or_default();
        presses.retain(|press| now - press.time_ms < 2000);
        presses.push(AbilityPress {
            button: edge.button,
            time_ms: now,
            activation,
        });
        if active {
            self.post(key.instance, Event::AbilityCheck(key.raw))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn take_ability_press(
        &mut self,
        key: StateKey,
        node: &Node,
        button: u8,
    ) -> bool {
        self.ability_press(key, node, button, false)
    }

    pub(in crate::script_init) fn ability_press(
        &mut self,
        key: StateKey,
        node: &Node,
        button: u8,
        retain: bool,
    ) -> bool {
        let early = field(&node.fields, "m_246438AD");
        let window = if early.is_null() {
            0.0
        } else {
            let Some(value) = self.evaluate(key.instance, node, early, None) else {
                return false;
            };
            ((script_expr::to_float(&value) * 1000.0) as f32).round()
        };
        let now = self.machine.now_ms;
        let activation = self.state(key).expect("active ability").activation;
        let Some(presses) = self.machine.ability_presses.get_mut(&key) else {
            return false;
        };
        let Some(index) = presses.iter().position(|press| {
            press.button == button
                && (now - press.time_ms) as f32 <= window
                && press.activation <= activation
        }) else {
            return false;
        };
        if !retain {
            presses.remove(index);
        }
        true
    }

    pub(in crate::script_init) fn ability_flags(&self, key: StateKey) -> Option<u8> {
        let StateKind::Ability { flags } = self.state(key).filter(|state| state.active)?.kind
        else {
            return None;
        };
        Some(flags)
    }

    pub(in crate::script_init) fn set_ability_flags(&mut self, key: StateKey, flags: u8) {
        self.state_mut(key).expect("active ability").kind = StateKind::Ability { flags };
    }

    pub(in crate::script_init) fn ability_condition(
        &mut self,
        key: StateKey,
        node: &Node,
        name: &str,
    ) -> bool {
        let config = field(&node.fields, name);
        config.is_null()
            || self
                .evaluate(key.instance, node, config, Some(key))
                .is_some_and(|value| truthy(&value))
    }

    pub(in crate::script_init) fn ability_stack_allows(
        &mut self,
        key: StateKey,
        node: &Node,
        name: &str,
    ) -> bool {
        let config = field(&node.fields, name);
        if config.is_null() {
            return true;
        }
        let variable = match script_expr::lvalue(field(&node.fields, "m_out_StackVar")) {
            Ok(Some(variable)) => source_key(key.instance, variable),
            Ok(None) => return true,
            Err(error) => {
                self.report(self.site(key.instance, node), Issue::Expression(error));
                return false;
            }
        };
        match script_expr::stack_priority(config) {
            Ok(priority) => {
                self.watch(variable, key);
                self.machine.allows_stack(variable, priority, Some(key))
            }
            Err(error) => {
                self.report(self.site(key.instance, node), Issue::Expression(error));
                false
            }
        }
    }

    pub(in crate::script_init) fn activate_ability(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(flags) = self.ability_flags(key) else {
            return Ok(());
        };
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("ability state");
        if self.machine.owner_dead || self.machine.control_blocked {
            return self.stop_ability(key, node, depth);
        }
        let Some(buttons) = self.ability_buttons(key, node) else {
            return Ok(());
        };
        let active_flag = if ability_is_stacked(node) {
            ABILITY_PUSHED
        } else {
            ABILITY_RUNNING
        };
        if flags & active_flag != 0 {
            self.keep_ability(key, node, flags, buttons, depth)
        } else {
            self.try_start_ability(key, node, flags, buttons, depth)
        }
    }

    pub(in crate::script_init) fn keep_ability(
        &mut self,
        key: StateKey,
        node: &Node,
        mut flags: u8,
        [start, hold, stop]: [u8; 3],
        depth: usize,
    ) -> Result<(), InitFault> {
        if !self.effective_button_held(start) {
            flags &= !ABILITY_HELD;
            self.set_ability_flags(key, flags);
        }
        let keep_held = field(&node.fields, "m_755F9921");
        if hold == 0
            || (!keep_held.is_null()
                && self
                    .evaluate(key.instance, node, keep_held, Some(key))
                    .is_some_and(|value| truthy(&value)))
        {
            if stop != 0 && self.take_ability_press(key, node, stop) {
                if stop == start {
                    self.set_ability_flags(key, flags | ABILITY_HELD);
                }
                return self.stop_ability(key, node, depth);
            }
        } else if !self.effective_button_held(hold) {
            return self.stop_ability(key, node, depth);
        }
        if !self.ability_condition(key, node, "m_F495731F")
            || !self.ability_stack_allows(key, node, "m_343E99EE")
        {
            self.stop_ability(key, node, depth)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn try_start_ability(
        &mut self,
        key: StateKey,
        node: &Node,
        flags: u8,
        [start, hold, _]: [u8; 3],
        depth: usize,
    ) -> Result<(), InitFault> {
        let mut pressed = false;
        if start != 0 {
            pressed = self.ability_press(key, node, start, true);
            if !pressed {
                if !self.effective_button_held(start) {
                    self.set_ability_flags(key, flags & !ABILITY_HELD);
                    return Ok(());
                }
                if flags & ABILITY_HELD != 0 {
                    return Ok(());
                }
            }
        } else if hold != 0 && !self.effective_button_held(hold) {
            return Ok(());
        }
        if self.cooldown_remaining(key) > 0.0
            || !self.ability_condition(key, node, "m_150F0D92")
            || !self.ability_condition(key, node, "m_F495731F")
            || !self.ability_stack_allows(key, node, "m_3C0EB4A6")
        {
            return Ok(());
        }
        if pressed {
            self.take_ability_press(key, node, start);
        }
        self.set_ability_flags(key, flags | if start != 0 { ABILITY_HELD } else { 0 });
        if ability_is_stacked(node) {
            self.push_ability(key, node, depth)
        } else {
            self.start_ability(key, node, depth)
        }
    }

    pub(in crate::script_init) fn push_ability(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let target = match script_expr::lvalue(field(&node.fields, "m_out_StackVar")) {
            Ok(Some(target)) => source_key(id, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        let priority = match script_expr::stack_priority(field(&node.fields, "m_5E561E77")) {
            Ok(priority) => priority,
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        if self.state(key).and_then(|state| state.linked_variable) == Some(target) {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("overlapping ability outputs"),
            );
            return Ok(());
        }
        let state = self.state_mut(key).expect("active ability");
        let StateKind::Ability { flags } = state.kind else {
            unreachable!("active ability")
        };
        state.kind = StateKind::Ability {
            flags: flags | ABILITY_PUSHED,
        };
        state.ability_stack = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority,
                output: LinkValue::AbilityStack,
                stack: true,
            },
            depth,
        )
    }

    pub(in crate::script_init) fn start_ability(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let flags = self.ability_flags(key).expect("active ability");
        self.set_ability_flags(key, flags | ABILITY_RUNNING);
        self.ability_vars(id, node, "m_EF3C5C73")?;
        self.follow(id, node, "m_B969AFC9", Some(key), depth)?;
        self.follow(id, node, "m_4E22B5C4", Some(key), depth)?;
        Ok(())
    }

    pub(in crate::script_init) fn stop_ability(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        self.unlink_ability_stack(key, depth)?;
        let Some(flags) = self
            .ability_flags(key)
            .filter(|flags| flags & ABILITY_RUNNING != 0)
        else {
            return Ok(());
        };
        let id = key.instance;
        self.set_ability_flags(key, flags & !ABILITY_RUNNING);
        self.exit_subgraph(id, node, "m_B969AFC9", depth + 1)?;
        self.follow(id, node, "m_6EEEC0AA", Some(key), depth)?;
        self.ability_vars(id, node, "m_19899EAC")
    }

    pub(in crate::script_init) fn unlink_ability_stack(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(flags) = self
            .ability_flags(key)
            .filter(|flags| flags & ABILITY_PUSHED != 0)
        else {
            return Ok(());
        };
        self.set_ability_flags(key, flags & !ABILITY_PUSHED);
        if let Some(target) = self
            .state_mut(key)
            .and_then(|state| state.ability_stack.take())
        {
            self.remove_link(key, target, None, depth + 1)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn cooldown_remaining(&self, key: StateKey) -> f64 {
        self.state(key)
            .and_then(|state| state.ability_cooldown)
            .map_or(0.0, |cooldown| cooldown.remaining(self.machine.now_ms))
    }

    pub(in crate::script_init) fn restart_cooldown(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let target = match script_expr::lvalue(field(&node.fields, "m_out_CooldownVar")) {
            Ok(Some(target)) => source_key(id, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        let modifier = self.machine.value(VarKey::Entity(3652), None);
        let mut rate = (script_expr::to_float(&modifier) + 1.0) as f32;
        if (self.machine.cooldown_scale - 1.0).abs() > 1e-9 && self.machine.cooldown_scale > 0.0 {
            rate = (f64::from(rate) / self.machine.cooldown_scale.clamp(0.05, 10.0)) as f32;
        }
        let scalar = field(&node.fields, "m_F7CAF887");
        if !scalar.is_null() {
            let Some(value) = self.evaluate(id, node, scalar, None) else {
                return Ok(());
            };
            rate = (f64::from(rate) * script_expr::to_float(&value)) as f32;
        }
        let current = script_expr::to_float(&stored(&self.machine.snapshot, target)).max(0.0);
        let delay = ((current * 1000.0) as f32 / rate).round();
        if !current.is_finite() || !rate.is_finite() || (rate > 0.0 && !delay.is_finite()) {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("ability cooldown"),
            );
            return Ok(());
        }
        // The reference removes its previous slot before relinking at the same priority.
        if let Some(entries) = self.machine.links.get_mut(&target) {
            entries.retain(|entry| entry.state != key);
        }
        let cooldown = AbilityCooldown {
            current,
            rate: f64::from(rate),
            last_ms: self.machine.now_ms,
        };
        let state = self.state_mut(key).expect("active ability");
        state.linked_variable = Some(target);
        state.ability_cooldown = Some(cooldown);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority: StackPriority {
                    level: 0,
                    above_equals: true,
                },
                output: LinkValue::Cooldown,
                stack: false,
            },
            depth,
        )?;
        self.machine.queues.retain(
            id,
            |_, event| !matches!(event, Event::Timer(raw, 2) if *raw == key.raw),
        );
        if current > 0.0 && rate > 0.0 {
            self.post_after(id, delay.max(1.0) as u64, Event::Timer(key.raw, 2))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn finish_cooldown(
        &mut self,
        key: StateKey,
    ) -> Result<(), InitFault> {
        let remaining = self.cooldown_remaining(key);
        if let Some(target) = self
            .state_mut(key)
            .and_then(|state| state.linked_variable.take())
        {
            self.unlink_output(key, target, Some(Value::Float(remaining)))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn ability_vars(
        &mut self,
        id: u16,
        node: &Node,
        name: &str,
    ) -> Result<(), InitFault> {
        for item in array_field(&node.fields, name)
            .iter()
            .filter(|item| item.is_object())
        {
            self.store(id, node, item, false)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn update(&mut self) -> Result<(), InitFault> {
        self.spend("component update")?;
        self.retire_stale_actor_children()?;
        // Release scopes that cannot accept input before timers or observations
        // sample their next frame. Physical input remains available to opt-ins.
        if std::mem::take(&mut self.machine.logical_buttons_need_resync) {
            self.resync_logical_buttons(None, 0)?;
        }
        let instances: Vec<_> = self.machine.snapshot.instances.keys().copied().collect();
        for id in instances {
            let mut events = 0;
            loop {
                if !self.machine.snapshot.instances.contains_key(&id) {
                    break;
                }
                // Settle script work before the next input edge at this instant.
                // A press and release can share a timestamp.
                while let Some((event, origin)) =
                    self.machine
                        .queues
                        .pop_due_with_origin(id, self.machine.now_ms, |event| {
                            !matches!(event, Event::Button(_))
                        })
                {
                    if events == MAX_EVENTS_PER_UPDATE {
                        return Err(InitFault::EventBudget { instance: id });
                    }
                    events += 1;
                    self.spend("event dispatch")?;
                    self.origin = origin;
                    self.command_frame = match origin {
                        DispatchOrigin::Command(frame) => Some(frame),
                        _ => None,
                    };
                    let key = |raw| StateKey { instance: id, raw };
                    match event {
                        Event::Entry(position) => {
                            if let Some(node) = self.graph(id).node(position) {
                                self.run_node(id, node, None, 0)?;
                            }
                        }
                        Event::Assign(target, value) => self.write(target, value)?,
                        Event::ExitInstance => self.exit_instance(id)?,
                        Event::Begin(raw) => self.begin(key(raw), 0)?,
                        Event::BeginObserved { state, input } => {
                            self.resume_observed(input, |vm| vm.begin(key(state), 0))?;
                        }
                        Event::Finish(raw) => self.end(key(raw), true, 0)?,
                        Event::Abort(raw) => self.end(key(raw), false, 0)?,
                        Event::Changed(raw) => self.changed(key(raw))?,
                        Event::Reevaluate(raw) => self.reevaluate(key(raw), 0)?,
                        Event::Timer(raw, parameter) => self.timer(key(raw), parameter)?,
                        Event::Button(edge) => self.button_edge(id, edge)?,
                        Event::LogicalButtonBranch {
                            state,
                            stage,
                            sample,
                        } => self.follow_logical_button_branch(
                            StateKey {
                                instance: id,
                                raw: state,
                            },
                            stage,
                            sample,
                            0,
                        )?,
                        Event::AbilityCheck(raw) => self.timer(key(raw), 1)?,
                        Event::CheckTransitions(raw) => {
                            if self.state(key(raw)).is_some_and(|state| state.active) {
                                let node =
                                    self.graph(id).state(usize::from(raw)).expect("chase state");
                                self.try_complete(key(raw), node, 0)?;
                            }
                        }
                        Event::WatchChanged(raw) => self.deliver_watch(key(raw))?,
                        Event::ObserveSample {
                            raw,
                            activation,
                            frame,
                            available,
                        } => {
                            self.deliver_observed_sample(key(raw), activation, frame, available)?;
                        }

                        Event::SpawnResult { key, positions } => {
                            self.finish_spawn_search(key, positions)?
                        }
                        Event::MoveResult { key, outcome } => {
                            self.deliver_move_result(key, outcome)?
                        }
                        Event::Message {
                            position,
                            sender,
                            parameters,
                            health_context,
                            settled_damage,
                            room_directed,
                        } => {
                            if !room_directed || !self.machine.owner_dead {
                                self.deliver(
                                    id,
                                    position,
                                    sender,
                                    parameters,
                                    health_context,
                                    settled_damage,
                                )?;
                            }
                        }
                    }
                    self.command_frame = None;
                    self.origin = DispatchOrigin::Ordinary;
                }
                if !self.machine.snapshot.instances.contains_key(&id) {
                    break;
                }
                let samples_queued = self.tick_states(id)?;
                let deferred = self.run_deferred(id)?;
                if !deferred && !samples_queued {
                    break;
                }
            }
            self.retire_played_instance(id)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn run_deferred(&mut self, id: u16) -> Result<bool, InitFault> {
        let pending = self.machine.deferred.remove(&id).unwrap_or_default();
        if pending.is_empty() {
            return Ok(false);
        }
        // Swap out the batch before delivery. Registrations made by a callback
        // run after another ordinary event/tick phase in the same update.
        for (_, raw) in pending.into_iter().rev() {
            self.spend("deferred state callback")?;
            let key = StateKey { instance: id, raw };
            if self.state(key).is_some_and(|state| state.active) {
                self.timer(key, 1)?;
            }
        }
        Ok(true)
    }

    pub(in crate::script_init) fn graph(&self, id: u16) -> &'graph Graph {
        let graph = self.machine.snapshot.instances[&id].graph;
        self.graphs.graph(graph).expect("registered graph")
    }

    pub(in crate::script_init) fn site(&self, instance: u16, node: &Node) -> Site {
        Site {
            entity: self.machine.snapshot.entity,
            instance,
            graph: self.machine.snapshot.instances[&instance].graph,
            node: Some(node.pos),
        }
    }

    #[inline]
    #[cfg_attr(
        not(feature = "node-observations"),
        allow(
            clippy::needless_pass_by_ref_mut,
            reason = "Inspector builds record the target"
        )
    )]
    pub(in crate::script_init) fn observed_server_path(&mut self, id: u16, node: &Node) -> bool {
        let runs_on_server = node.runs_on_server();
        #[cfg(feature = "node-observations")]
        {
            let graph = self.graph(id).index;
            self.machine
                .snapshot
                .node_observations
                .record(graph, node.pos, !runs_on_server);
        }
        #[cfg(not(feature = "node-observations"))]
        let _ = id;
        runs_on_server
    }

    pub(in crate::script_init) fn report(&mut self, site: Site, issue: Issue) {
        self.report_diagnostic(site, issue, false);
    }

    pub(in crate::script_init) fn report_diagnostic(
        &mut self,
        site: Site,
        issue: Issue,
        registration_rejected: bool,
    ) {
        let server_only = self
            .machine
            .snapshot
            .instances
            .get(&site.instance)
            .is_some_and(Instance::is_server_only)
            || site
                .node
                .and_then(|position| self.graphs.graph(site.graph)?.node(position))
                .is_some_and(|node| {
                    node.target_child_binding().is_some()
                        || node.declares_stack_claim()
                        || node.declares_room_cue_action()
                });
        self.record_diagnostic(Diagnostic {
            site,
            issue,
            registration_rejected,
            server_only,
        });
    }

    pub(in crate::script_init) fn record_diagnostic(&mut self, diagnostic: Diagnostic) {
        if !self
            .machine
            .snapshot
            .diagnostics
            .iter()
            .any(|existing| existing.site == diagnostic.site && existing.issue == diagnostic.issue)
        {
            self.machine.snapshot_dirty = true;
            self.machine.snapshot.diagnostics.push(diagnostic);
        }
    }

    pub(in crate::script_init) fn post(&mut self, id: u16, event: Event) -> Result<(), InitFault> {
        self.post_after(id, 0, event)
    }

    pub(in crate::script_init) fn post_after(
        &mut self,
        id: u16,
        delay_ms: u64,
        event: Event,
    ) -> Result<(), InitFault> {
        // Carry the input view through immediate graph work, including child
        // startup. Later timers sample their own current frame.
        let origin = if matches!(self.origin, DispatchOrigin::BodyDeath(_))
            && matches!(
                &event,
                Event::Begin(_) | Event::Finish(_) | Event::Timer(..)
            ) {
            self.origin
        } else if delay_ms == 0 {
            self.command_frame
                .map_or(DispatchOrigin::Ordinary, DispatchOrigin::Command)
        } else {
            DispatchOrigin::Ordinary
        };
        self.machine.queues.push_with_origin(
            id,
            self.machine.now_ms.saturating_add(delay_ms),
            event,
            origin,
        )?;
        Ok(())
    }
}
