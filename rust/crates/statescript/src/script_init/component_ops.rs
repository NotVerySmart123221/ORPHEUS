//! Runtime message, status-script, and frame-advance operations on `Component`.

use std::sync::Arc;

use orpheus_wire::commands::Command;

use crate::{
    script_expr,
    script_runtime::{FRAME_MS, frame_start},
    script_wire::{Value, Variables},
};

use super::{
    Component, ELIMINATION_PRESENTATION_MESSAGE, HIT_PRESENTATION_MESSAGE, HealthTargetFacts,
    HitTags, HostEvent, HostHealthContext, InitFault, Issue, PlayScript, RoomMessage,
    SCRIPT_SOURCE, Site, State, StateKind, World, has_presentation_entry,
    machine::{Event, Startup, StateKey},
    presentation_target_available, shapes, types,
    vm::Vm,
};

impl Component {
    /// Queue the authored entries of one instance at the current clock.
    pub fn queue_message(
        &mut self,
        instance: u16,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        self.queue_message_at(self.machine.now_ms, instance, message, parameters)
    }

    /// Queue one instance's ordinary message with room-authenticated target facts.
    pub fn queue_settled_damage_message(
        &mut self,
        instance: u16,
        message: u64,
        parameters: Variables,
        target_facts: Arc<HealthTargetFacts>,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !script_expr::valid_entity(target_facts.target)
            || !parameters.values().any(
                |value| matches!(value, Value::Entity(entity) if *entity == target_facts.target),
            )
        {
            return Ok(0);
        }
        self.machine.queue_settled_damage_entries(
            &self.graphs,
            Some(instance),
            None,
            message,
            parameters,
            HostHealthContext {
                target_facts: Some(target_facts),
                ..HostHealthContext::default()
            },
        )
    }

    /// Broadcast a settled-damage message with room-authenticated target facts
    /// to all active instances on this body (optionally excluding an inhibited
    /// ultimate-charge graph instance so passive listeners like Doomfist `0x0DDD`
    /// still receive settled damage).
    pub fn queue_settled_damage_broadcast(
        &mut self,
        exclude: Option<u16>,
        message: u64,
        parameters: Variables,
        target_facts: Arc<HealthTargetFacts>,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !script_expr::valid_entity(target_facts.target)
            || !parameters.values().any(
                |value| matches!(value, Value::Entity(entity) if *entity == target_facts.target),
            )
        {
            return Ok(0);
        }
        self.machine.queue_settled_damage_entries(
            &self.graphs,
            None,
            exclude,
            message,
            parameters,
            HostHealthContext {
                target_facts: Some(target_facts),
                ..HostHealthContext::default()
            },
        )
    }

    /// Route a confirmed impact to the active native hit-presentation entry.
    pub fn queue_authored_hit_feedback(
        &mut self,
        event: HostEvent,
        context: &HostHealthContext,
        variant: f32,
    ) -> Result<usize, InitFault> {
        let HostEvent::HealthApplied {
            source,
            target,
            delta,
            hit_tags,
            ..
        } = event;
        let Some((tags, critical, target_facts)) = hit_tags
            .zip(context.critical_hit)
            .zip(context.target_facts.as_ref())
            .map(|((tags, critical), facts)| (tags, critical, facts))
        else {
            return Ok(0);
        };
        let owner = self.machine.snapshot.entity;
        let damage = -(delta as f32);
        if source != Some(owner)
            || target == owner
            || target_facts.target != target
            || !presentation_target_available(target_facts)
            || !damage.is_finite()
            || damage <= 0.0
            || !variant.is_finite()
            || variant < 0.0
        {
            return Ok(0);
        }

        let Some(instance) = self.combat_presentation_instance(false) else {
            return Ok(0);
        };
        self.queue_settled_damage_message(
            instance,
            HIT_PRESENTATION_MESSAGE,
            Variables::from([
                (0x13, Value::Float(f64::from(damage))),
                (0x15, Value::Entity(target)),
                (
                    0x3d,
                    Value::Array(tags.as_slice().iter().copied().map(Value::Asset).collect()),
                ),
                (0x95, Value::Bool(critical)),
                (0x724, Value::Float(f64::from(variant))),
            ]),
            Arc::clone(target_facts),
        )
    }

    /// Route credited elimination presentation to the active shared combat receiver.
    pub fn queue_authored_elimination_feedback(
        &mut self,
        target: Arc<HealthTargetFacts>,
        final_blow: bool,
    ) -> Result<usize, InitFault> {
        if target.target == self.machine.snapshot.entity || !presentation_target_available(&target)
        {
            return Ok(0);
        }
        let Some(instance) = self.combat_presentation_instance(true) else {
            return Ok(0);
        };
        self.queue_settled_damage_message(
            instance,
            ELIMINATION_PRESENTATION_MESSAGE,
            Variables::from([
                (0x15, Value::Entity(target.target)),
                (0x91, Value::Bool(final_blow)),
            ]),
            target,
        )
    }

    fn combat_presentation_instance(&self, require_elimination: bool) -> Option<u16> {
        let mut receivers = self
            .machine
            .snapshot
            .instances
            .iter()
            .filter_map(|(&id, instance)| {
                if instance.is_server_only() {
                    return None;
                }
                let graph = self.graphs.graph(instance.graph)?;
                // Other elimination consumers bind different data or drive gameplay.
                // Identify the shared presenter by the contracts on the same graph.
                (has_presentation_entry(
                    graph,
                    HIT_PRESENTATION_MESSAGE,
                    &[0x13, 0x15, 0x3d, 0x95, 0x724],
                    true,
                ) && (!require_elimination
                    || has_presentation_entry(
                        graph,
                        ELIMINATION_PRESENTATION_MESSAGE,
                        &[0x15, 0x91],
                        false,
                    )))
                .then_some(id)
            });
        let instance = receivers.next()?;
        receivers.next().is_none().then_some(instance)
    }

    pub fn queue_frame_message(
        &mut self,
        frame: u32,
        instance: u16,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        let due_ms = frame_start(frame);
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        self.queue_message_at(due_ms, instance, message, parameters)
    }

    /// Publish a real foreign component slot change at the room frame boundary.
    pub fn queue_foreign_variable_change(
        &mut self,
        frame: u32,
        entity: u32,
        variable: u32,
    ) -> Result<(), InitFault> {
        let due = frame_start(frame);
        if due < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        if self.halted {
            return Err(InitFault::Halted);
        }
        let watchers = self
            .machine
            .foreign_watchers
            .get(&(entity, variable))
            .cloned()
            .unwrap_or_default();
        for key in watchers {
            let Some(state) = self
                .machine
                .snapshot
                .instances
                .get_mut(&key.instance)
                .and_then(|instance| instance.states.get_mut(&key.raw))
                .filter(|state| state.active && !state.ending && !state.pending_change)
            else {
                continue;
            };
            self.machine
                .queues
                .push(key.instance, due, Event::Changed(key.raw))?;
            state.pending_change = true;
        }
        Ok(())
    }

    pub fn queue_frame_message_from(
        &mut self,
        frame: u32,
        sender: u32,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        let due_ms = frame_start(frame);
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        if self.halted {
            return Err(InitFault::Halted);
        }
        self.machine.queue_entries_from(
            &self.graphs,
            None,
            Some(sender),
            message,
            parameters,
            due_ms,
        )
    }

    /// Schedule an authored room message at the start of the next VM frame.
    pub fn queue_room_message_from(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !script_expr::valid_entity(sender)
            || sender == self.machine.snapshot.entity
            || !message.is_valid()
        {
            return Ok(0);
        }
        let Some(due_ms) = self.next_vm_frame_ms() else {
            return Ok(0);
        };
        self.machine
            .queue_room_entries_from(&self.graphs, sender, message, due_ms)
    }

    pub fn queue_authored_entity_message_from(
        &mut self,
        sender: u32,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if self.machine.owner_dead
            || !script_expr::valid_entity(sender)
            || sender == self.machine.snapshot.entity
            || !message.is_valid()
        {
            return Ok(0);
        }
        let Some(due_ms) = self.next_vm_frame_ms() else {
            return Ok(0);
        };
        self.machine
            .queue_authored_entity_entries_from(&self.graphs, sender, message, due_ms)
    }

    /// Notify explicitly subscribed server graphs at the next receiver VM frame.
    pub fn queue_host_event(&mut self, event: HostEvent) -> Result<usize, InitFault> {
        self.queue_host_event_with_context(event, HostHealthContext::default())
    }

    /// Deliver facts for the event's original target with its server notification.
    /// Facts are available only to immediate foreign queries during delivery.
    pub fn queue_host_event_with_target_facts(
        &mut self,
        event: HostEvent,
        target_facts: Option<Arc<HealthTargetFacts>>,
    ) -> Result<usize, InitFault> {
        self.queue_host_event_with_context(
            event,
            HostHealthContext {
                target_facts,
                ..HostHealthContext::default()
            },
        )
    }

    /// Notify a receiver with room-authenticated body identities and settlement facts.
    pub fn queue_host_event_with_context(
        &mut self,
        event: HostEvent,
        mut context: HostHealthContext,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if context
            .target_facts
            .as_ref()
            .is_some_and(|facts| facts.target != event.target())
            || context
                .target_body
                .is_some_and(|body| body.wire != event.target())
            || context
                .source_body
                .is_some_and(|body| Some(body.wire) != event.source())
        {
            return Ok(0);
        }
        let Some(due_ms) = self.next_vm_frame_ms() else {
            return Ok(0);
        };
        let Some((kind, parameters)) = event.bindings_for(self.machine.snapshot.entity, &context)
        else {
            return Ok(0);
        };
        context.named_pool_losses = None;
        context.critical_hit = None;
        context.damage_frame = None;
        self.machine
            .queue_host_entries(&self.graphs, kind, parameters, due_ms, context)
    }

    fn next_vm_frame_ms(&self) -> Option<u64> {
        u32::try_from(self.machine.now_ms / FRAME_MS + 1)
            .ok()
            .map(frame_start)
    }

    pub(super) fn queue_message_at(
        &mut self,
        due_ms: u64,
        instance: u16,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        self.machine
            .queue_entries(&self.graphs, Some(instance), message, parameters, due_ms)
    }

    pub fn run_now(&mut self, world: &mut impl World) -> Result<(), InitFault> {
        self.run(world, |vm| vm.run())
    }

    pub fn refresh_boss_pause(
        &mut self,
        world: &mut impl World,
        room_pause: bool,
    ) -> Result<(), InitFault> {
        let snapshot = &self.machine.snapshot;
        let pause = room_pause || snapshot.boss_pause_active();
        let receivers: Vec<_> = snapshot
            .instances
            .iter()
            .flat_map(|(&id, instance)| {
                instance.states.iter().filter_map(move |(&raw, state)| {
                    (state.active
                        && matches!(
                            state.kind,
                            StateKind::BossPauseReceiver { receiving } if receiving != pause
                        ))
                    .then_some(StateKey { instance: id, raw })
                })
            })
            .collect();
        if receivers.is_empty() {
            return Ok(());
        }
        self.run(world, |vm| {
            for key in receivers {
                vm.spend("Boss pause receiver")?;
                let node = vm
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("Boss pause receiver");
                let (exit, enter) = if pause {
                    ("m_33DA5163", "m_452862E6")
                } else {
                    ("m_452862E6", "m_33DA5163")
                };
                vm.exit_subgraph(key.instance, node, exit, 1)?;
                vm.state_mut(key).expect("active Boss pause receiver").kind =
                    StateKind::BossPauseReceiver { receiving: pause };
                vm.follow(key.instance, node, enter, Some(key), 0)?;
            }
            vm.run()
        })
    }

    pub fn receive_play_script(
        &mut self,
        caller: Site,
        request: &PlayScript,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| {
            vm.start_loaded_script(caller, request)?;
            vm.run()
        })
    }

    /// Receive a remote actor's authored PlayScript. Keep the original component
    /// usable if the receiving graph cannot initialize on this body's host.
    pub fn receive_room_play_script(
        &mut self,
        caller: Site,
        request: &PlayScript,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        let mut candidate = self.clone();
        candidate.receive_play_script(caller, request, world)?;
        self.commit_status_change(candidate, request.graph)
    }

    /// Mount an authored effect on its recipient. Deliver the native application
    /// message only to this instance, with the applying actor as its sender.
    pub fn attach_status_script(
        &mut self,
        graph: u32,
        source: u32,
        parameters: Variables,
        world: &mut impl World,
    ) -> Result<u16, InitFault> {
        if self.graphs.graph(graph).is_none() {
            return Err(InitFault::MissingPlayerGraph(graph));
        }
        if self.halted {
            return Err(InitFault::Halted);
        }
        let existing: std::collections::BTreeSet<u16> =
            self.machine.snapshot.instances.keys().copied().collect();
        let mut candidate = self.clone();
        let id = candidate.machine.next_instance_id(false)?;
        candidate.run(world, |vm| {
            let variables = Variables::from([(SCRIPT_SOURCE, Value::Entity(source))]);
            vm.create(
                id,
                graph,
                None,
                variables,
                Startup::Ordinary,
                types::InstanceScope::Projected,
            )?;
            vm.machine.queue_entries_from(
                vm.graphs,
                Some(id),
                Some(source),
                0x0240_0000_0000_000f,
                parameters,
                vm.machine.now_ms,
            )?;
            vm.run()
        })?;
        let spawned_children: Vec<(u16, u32)> = candidate
            .machine
            .snapshot
            .instances
            .iter()
            .filter(|&(&inst_id, _)| inst_id != id && !existing.contains(&inst_id))
            .map(|(&inst_id, inst)| (inst_id, inst.graph))
            .collect();
        if !spawned_children.is_empty() {
            candidate.status_children.insert(id, spawned_children);
        }
        self.commit_status_change(candidate, graph)?;
        Ok(id)
    }

    pub fn attach_target_subscript(
        &mut self,
        graph: u32,
        source: u32,
        parameters: &[(u64, Value)],
        world: &mut impl World,
    ) -> Result<u16, InitFault> {
        if self.graphs.graph(graph).is_none() {
            return Err(InitFault::MissingPlayerGraph(graph));
        }
        if self.halted {
            return Err(InitFault::Halted);
        }
        let existing: std::collections::BTreeSet<u16> =
            self.machine.snapshot.instances.keys().copied().collect();
        let mut candidate = self.clone();
        let id = candidate.machine.next_instance_id(false)?;
        candidate.run(world, |vm| {
            vm.create(
                id,
                graph,
                None,
                Variables::from([(SCRIPT_SOURCE, Value::Entity(source))]),
                Startup::Ordinary,
                types::InstanceScope::Projected,
            )?;
            vm.queue_script_start(id, graph, source, parameters)?;
            vm.run()
        })?;
        let spawned_children: Vec<(u16, u32)> = candidate
            .machine
            .snapshot
            .instances
            .iter()
            .filter(|&(&inst_id, _)| inst_id != id && !existing.contains(&inst_id))
            .map(|(&inst_id, inst)| (inst_id, inst.graph))
            .collect();
        if !spawned_children.is_empty() {
            candidate.status_children.insert(id, spawned_children);
        }
        self.commit_status_change(candidate, graph)?;
        Ok(id)
    }

    fn commit_status_change(&mut self, candidate: Self, graph: u32) -> Result<(), InitFault> {
        if let Some(diagnostic) = candidate.machine.snapshot.diagnostics.iter().find(|d| {
            d.issue != Issue::ObservationUnavailable
                && !self.machine.snapshot.diagnostics.contains(d)
        }) {
            return Err(InitFault::StatusScript {
                graph,
                diagnostic: Box::new(diagnostic.clone()),
            });
        }
        *self = candidate;
        Ok(())
    }

    pub fn detach_status_script(
        &mut self,
        id: u16,
        graph: u32,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        let has_primary = self
            .machine
            .snapshot
            .instances
            .get(&id)
            .is_some_and(|instance| instance.graph == graph);
        let live_children: Vec<u16> = self
            .status_children
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|&&(child_id, child_graph)| {
                self.machine
                    .snapshot
                    .instances
                    .get(&child_id)
                    .is_some_and(|instance| instance.graph == child_graph)
            })
            .map(|&(child_id, _)| child_id)
            .collect();
        if !has_primary && live_children.is_empty() {
            self.status_children.remove(&id);
            return Ok(());
        }
        let mut candidate = self.clone();
        candidate.status_children.remove(&id);
        candidate.run(world, |vm| {
            if has_primary {
                vm.destroy(id)?;
            }
            for child_id in live_children {
                if vm.machine.snapshot.instances.contains_key(&child_id) {
                    vm.destroy(child_id)?;
                }
            }
            vm.run()
        })?;
        self.commit_status_change(candidate, graph)
    }

    pub fn attach_witch_staff(
        &mut self,
        graph: u32,
        source: u32,
        amount: f64,
        world: &mut impl World,
    ) -> Result<u16, InitFault> {
        self.attach_status_script(
            graph,
            source,
            Variables::from([(42, Value::Float(amount))]),
            world,
        )
    }

    pub fn detach_witch_staff(
        &mut self,
        id: u16,
        graph: u32,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.detach_status_script(id, graph, world)
    }

    /// Submit the common body death event with its authored parameter types.
    pub fn queue_body_death(
        &mut self,
        killer: u32,
        critical: bool,
        loadout: Option<u64>,
        frame: Option<u32>,
    ) -> Result<usize, InitFault> {
        self.queue_body_death_with_tags(killer, critical, loadout, HitTags::EMPTY, frame)
    }

    /// Body death subscribers bind the killing hit's identifier list from parameter 003D.
    pub fn queue_body_death_with_tags(
        &mut self,
        killer: u32,
        critical: bool,
        loadout: Option<u64>,
        tags: HitTags,
        frame: Option<u32>,
    ) -> Result<usize, InitFault> {
        self.queue_body_death_with_sources(killer, critical, loadout, tags, &[], frame)
    }

    /// Body death subscribers bind killing hit tags (`0x3d`) and boost sources (`0x3e7`).
    pub fn queue_body_death_with_sources(
        &mut self,
        killer: u32,
        critical: bool,
        loadout: Option<u64>,
        tags: HitTags,
        sources: &[u32],
        frame: Option<u32>,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        let mut credited = Vec::new();
        for &source in sources.iter().take(8) {
            if script_expr::valid_entity(source) && source != killer && !credited.contains(&source)
            {
                credited.push(source);
            }
        }
        let parameters = Variables::from([
            (0x12, Value::Entity(killer)),
            (
                0x3d,
                Value::Array(tags.as_slice().iter().copied().map(Value::Asset).collect()),
            ),
            (0x95, Value::Bool(critical)),
            (0x3e6, loadout.map_or(Value::Null, Value::Asset)),
            (
                0x3e7,
                Value::Array(credited.into_iter().map(Value::Entity).collect()),
            ),
        ]);
        let due_ms = frame
            .map(frame_start)
            .unwrap_or_default()
            .max(self.machine.now_ms);
        self.machine
            .queue_body_death_entries(&self.graphs, killer, parameters, due_ms)
    }

    /// Queue an authenticated client report for an instance on this body.
    pub fn queue_local_instance_message(
        &mut self,
        instance: u16,
        message: RoomMessage,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !message.is_valid() {
            return Ok(0);
        }
        self.machine.queue_entries_from(
            &self.graphs,
            Some(instance),
            Some(self.machine.snapshot.entity),
            message.id,
            message.parameters,
            self.machine.now_ms,
        )
    }

    pub fn queue_entity_message(
        &mut self,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        self.queue_entity_message_at(None, message, parameters)
    }

    pub fn queue_entity_message_from(
        &mut self,
        sender: u32,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        if !script_expr::valid_entity(sender) {
            return self.queue_entity_message(message, parameters);
        }
        self.queue_entity_message_at(Some(sender), message, parameters)
    }

    fn queue_entity_message_at(
        &mut self,
        sender: Option<u32>,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        self.machine.queue_entries_from(
            &self.graphs,
            None,
            sender,
            message,
            parameters,
            self.machine.now_ms,
        )
    }

    /// Deliver a local input message using the view of its originating command.
    pub fn queue_command_message(
        &mut self,
        message: RoomMessage,
        command_frame: Option<u32>,
        earliest_frame: u32,
    ) -> Result<usize, InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        if !message.is_valid() {
            return Ok(0);
        }
        let due_ms = self.machine.now_ms.max(frame_start(earliest_frame));
        self.machine
            .queue_command_entries(&self.graphs, message, command_frame, due_ms)
    }

    pub fn queue_entity_frame_message(
        &mut self,
        frame: u32,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        let due_ms = frame_start(frame);
        if self.halted {
            return Err(InitFault::Halted);
        }
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        self.machine
            .queue_entries(&self.graphs, None, message, parameters, due_ms)
    }

    pub fn gate_approach_instance(&self) -> Option<u16> {
        const GATE_ARRIVAL_MESSAGE: u64 = 0x0240_0000_0000_0682;
        let snapshot = self.snapshot()?;
        if !snapshot.initialization_complete() {
            return None;
        }
        snapshot.instances.iter().find_map(|(&id, instance)| {
            (instance.retire_after_frame.is_none()
                && self.graphs.graph(instance.graph).is_some_and(|graph| {
                    graph.nodes.iter().any(|node| {
                        node.class == "STUStatescriptActionSendGameMessage"
                            && node.game_message_id() == Some(GATE_ARRIVAL_MESSAGE)
                    })
                }))
            .then_some(id)
        })
    }

    pub fn queue_gate_arrival(&mut self, frame: u32, instance: u16) -> Result<(), InitFault> {
        const GATE_ARRIVAL_MESSAGE: u64 = 0x0240_0000_0000_0682;
        let due_ms = frame_start(frame);
        if due_ms < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        let entry_pos = self
            .machine
            .snapshot
            .instances
            .get(&instance)
            .and_then(|inst| self.graphs.graph(inst.graph))
            .and_then(|graph| {
                graph.nodes.iter().find_map(|node| {
                    (node.class == "STUStatescriptActionSendGameMessage"
                        && node.game_message_id() == Some(GATE_ARRIVAL_MESSAGE))
                    .then_some(node.pos)
                })
            })
            .unwrap_or(20);
        self.machine
            .queues
            .push(instance, due_ms, Event::Entry(entry_pos))?;
        Ok(())
    }

    pub fn has_polled_voice(&self) -> bool {
        !self.machine.voice_poll.is_empty()
    }

    /// Explicit +80 phase, separate from ordinary graph ticks and deferred callbacks.
    pub fn poll_voice(&mut self, world: &mut impl World) -> Result<(), InitFault> {
        self.run(world, |vm| vm.poll_voice())
    }

    pub fn notify_voice_failure(
        &mut self,
        instance: u16,
        raw: u16,
        world: &mut impl World,
    ) -> Result<bool, InitFault> {
        let mut notified = false;
        self.run(world, |vm| {
            notified = vm.notify_voice_failure(StateKey { instance, raw })?;
            Ok(())
        })?;
        Ok(notified)
    }

    pub fn advance_frame(&mut self, frame: u32, world: &mut impl World) -> Result<(), InitFault> {
        self.advance(frame, None, true, world)
    }

    pub fn advance_command(
        &mut self,
        command: Command,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.advance(command.frame, Some(command), true, world)
    }

    /// Advance an owner's clock without a shot pose. The first gap frame
    /// supplies a release, and the interior only advances authored timers.
    pub fn advance_unposed(
        &mut self,
        frame: u32,
        release_buttons: bool,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        let command = release_buttons.then(|| Command {
            frame,
            ..Command::default()
        });
        self.advance(frame, command, false, world)
    }

    /// Interrupt through authored ability exit paths without treating a living
    /// controlled body as dead. Timers and passive script lifecycles keep running.
    pub fn set_control_blocked(
        &mut self,
        blocked: bool,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        if self.machine.control_blocked == blocked {
            return Ok(());
        }
        if !blocked {
            self.machine.control_blocked = false;
            return Ok(());
        }
        self.run(world, |vm| {
            vm.queue_buttons(Command {
                frame: vm.machine.frame,
                ..Default::default()
            })?;
            vm.run()?;
            vm.machine.control_blocked = true;
            vm.machine.held_buttons.clear();
            vm.machine.ability_presses.clear();
            let abilities: Vec<_> = vm
                .machine
                .snapshot
                .instances
                .iter()
                .flat_map(|(&instance, data)| {
                    data.states.iter().filter_map(move |(&raw, state)| {
                        (state.active && matches!(state.kind, StateKind::Ability { .. }))
                            .then_some(StateKey { instance, raw })
                    })
                })
                .collect();
            for key in abilities {
                let node = vm
                    .graph(key.instance)
                    .state(usize::from(key.raw))
                    .expect("active ability");
                vm.stop_ability(key, node, 0)?;
            }
            for data in vm.machine.snapshot.instances.values_mut() {
                for state in data.states.values_mut() {
                    state.buffered_press = None;
                }
            }
            vm.run()?;
            vm.machine.shots.clear();
            Ok(())
        })
    }

    pub fn set_owner_dead(&mut self, dead: bool) {
        if self.machine.owner_dead && !dead {
            self.machine.life_generation = self.machine.life_generation.wrapping_add(1);
        }
        self.machine.logical_buttons_need_resync |= dead && !self.machine.owner_dead;
        self.machine.owner_dead = dead;
    }

    /// Weapon slots held by active self-targeted AI fire states.
    pub fn ai_fire_slots(&self) -> impl Iterator<Item = i64> + '_ {
        self.snapshot()
            .into_iter()
            .flat_map(|snapshot| snapshot.instances.values())
            .flat_map(|instance| instance.states.values())
            .filter_map(|state| match state.kind {
                StateKind::AiWeaponFire(slot) if state.active && !state.ending => slot,
                _ => None,
            })
    }

    pub fn command_buttons(&self) -> u32 {
        self.machine.command_buttons
    }

    pub fn set_cooldown_scale(&mut self, scale: f64) {
        if scale.is_finite() && scale > 0.0 {
            self.machine.cooldown_scale = scale.clamp(0.05, 10.0);
        }
    }

    /// Immediately completes all active ability cooldown timers on this entity.
    pub fn reset_all_cooldowns(&mut self, world: &mut impl World) -> Result<usize, InitFault> {
        let mut reset = 0usize;
        self.run(world, |vm| {
            let keys: Vec<StateKey> = vm
                .machine
                .snapshot
                .instances
                .iter()
                .flat_map(|(&instance, inst)| {
                    inst.states.iter().filter_map(move |(&raw, state)| {
                        (state.active && state.ability_cooldown.is_some())
                            .then_some(StateKey { instance, raw })
                    })
                })
                .collect();
            let now_ms = vm.machine.now_ms;
            for key in keys {
                if let Some(target) = vm.state(key).and_then(|state| state.linked_variable) {
                    // writing through the slot cancels the old expiry and preserves the link
                    // that re-arms the next authored cooldown.
                    vm.write(target, Value::Float(0.0))?;
                } else if let Some(cd) = vm
                    .state_mut(key)
                    .and_then(|state| state.ability_cooldown.as_mut())
                {
                    cd.current = 0.0;
                    cd.last_ms = now_ms;
                    vm.machine.snapshot_dirty = true;
                }
                reset += 1;
            }
            vm.run()
        })?;
        Ok(reset)
    }

    pub(super) fn advance(
        &mut self,
        frame: u32,
        command: Option<Command>,
        permit_shots: bool,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        if frame_start(frame) < self.machine.now_ms {
            return Err(InitFault::FrameOrder {
                frame,
                now_ms: self.machine.now_ms,
            });
        }
        self.run(world, |vm| {
            vm.machine.permit_weapon_shots = permit_shots;
            vm.advance_frame(frame, command)
        })
    }

    #[doc(hidden)]
    pub fn debug_exit_instance(
        &mut self,
        instance: u16,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| vm.exit_instance(instance))
    }

    #[doc(hidden)]
    pub fn debug_begin_isolated_wave_health_pool(
        &mut self,
        instance: u16,
        raw: u16,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| {
            let node = vm
                .graph(instance)
                .state(usize::from(raw))
                .expect("wave health pool state exists");
            assert!(shapes::is_wave_health_pool(node));
            vm.machine.snapshot.instances[&instance].states.insert(
                raw,
                State {
                    active: true,
                    ..State::dormant(StateKind::HealthPool { pool: None })
                },
            );
            vm.begin_health_pool(StateKey { instance, raw }, node, true)
        })
    }

    #[doc(hidden)]
    pub fn debug_end_state(
        &mut self,
        instance: u16,
        raw: u16,
        world: &mut impl World,
    ) -> Result<(), InitFault> {
        self.run(world, |vm| vm.end(StateKey { instance, raw }, false, 0))
    }

    pub(super) fn run(
        &mut self,
        world: &mut dyn World,
        operation: impl FnOnce(&mut Vm<'_, '_, '_>) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        if self.halted {
            return Err(InitFault::Halted);
        }
        self.run_with_budget(world, operation)
    }

    pub(super) fn run_with_budget(
        &mut self,
        world: &mut dyn World,
        operation: impl FnOnce(&mut Vm<'_, '_, '_>) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        self.machine.work_left = self.machine.max_work;
        let result = operation(&mut Vm::new(&self.graphs, world, &mut self.machine));
        self.halted |= result.is_err();
        if !self.halted {
            self.machine.capture_outputs();
        }
        result
    }
}
