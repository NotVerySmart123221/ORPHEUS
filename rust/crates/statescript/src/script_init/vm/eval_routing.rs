use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn state(&self, key: StateKey) -> Option<&State> {
        self.machine
            .snapshot
            .instances
            .get(&key.instance)?
            .states
            .get(&key.raw)
    }

    pub(in crate::script_init) fn state_mut(&mut self, key: StateKey) -> Option<&mut State> {
        let inst = self.machine.snapshot.instances.get_mut(&key.instance)?;
        let state = inst.states.get_mut(&key.raw)?;
        self.machine.snapshot_dirty = true;
        inst.revision = inst.revision.wrapping_add(1).max(1);
        Some(state)
    }

    pub(in crate::script_init) fn evaluate(
        &mut self,
        id: u16,
        node: &Node,
        config: &Json,
        watcher: Option<StateKey>,
    ) -> Option<Value> {
        let site = self.site(id, node);
        self.evaluate_at(site, config, watcher)
    }

    pub(in crate::script_init) fn evaluate_at(
        &mut self,
        site: Site,
        config: &Json,
        watcher: Option<StateKey>,
    ) -> Option<Value> {
        self.evaluate_at_with_initial(site, config, watcher, Value::Null)
    }

    pub(in crate::script_init) fn evaluate_at_with_initial(
        &mut self,
        site: Site,
        config: &Json,
        watcher: Option<StateKey>,
        initial: Value,
    ) -> Option<Value> {
        self.evaluate_selected_at(site, config, watcher, initial, false)
    }

    pub(in crate::script_init) fn evaluate_selected_at(
        &mut self,
        site: Site,
        config: &Json,
        watcher: Option<StateKey>,
        initial: Value,
        scalar: bool,
    ) -> Option<Value> {
        match self.evaluate_with_context(site, config, watcher, initial, scalar) {
            Ok(value) => Some(value),
            Err(script_expr::EvalError::UnavailableEntityPosition(_))
                if site
                    .node
                    .and_then(|position| self.graphs.graph(site.graph)?.node(position))
                    .is_some_and(|node| node.server_only) =>
            {
                self.report(site, Issue::ObservationUnavailable);
                None
            }
            Err(error) => {
                self.report(site, Issue::Expression(error));
                None
            }
        }
    }

    pub(in crate::script_init) fn evaluate_with_context(
        &mut self,
        site: Site,
        config: &Json,
        watcher: Option<StateKey>,
        initial: Value,
        scalar: bool,
    ) -> Result<Value, EvalError> {
        let compiled = (!scalar)
            .then(|| {
                let pos = site.node?;
                self.graphs
                    .graph(site.graph)?
                    .node(pos)?
                    .compiled_expr_for(config)
            })
            .flatten();
        self.with_instance_context(site, watcher, |context| {
            if let Some(expr) = compiled {
                script_expr::evaluate_compiled_with_initial(expr, context, initial)
            } else if scalar {
                script_expr::evaluate_scalar_with_initial(config, context, initial)
            } else {
                script_expr::evaluate_with_initial(config, context, initial)
            }
        })
    }

    pub(in crate::script_init) fn with_instance_context<T>(
        &mut self,
        site: Site,
        watcher: Option<StateKey>,
        evaluate: impl FnOnce(&mut InstanceContext<'_>) -> Result<T, EvalError>,
    ) -> Result<T, EvalError> {
        let mut context = InstanceContext {
            machine: self.machine,
            graphs: self.graphs,
            world: self.world,
            site,
            reads: Vec::new(),
            priority_reads: Vec::new(),
            foreign_reads: Vec::new(),
            parameters: self.parameters.as_deref(),
            cycle_candidate: None,
            health_target_facts: self.health_context.target_facts.as_deref(),
            observed_sample: self
                .observed_input
                .as_ref()
                .map(|input| input.sample.as_ref()),
            settled_damage: self.settled_damage_receiver == Some(site.instance),
            watcher,
            read_native: false,
            read_clock: false,
            untrusted_native: false,
            tolerated_configs: Vec::new(),
        };
        let result = evaluate(&mut context);
        let reads = context.reads;
        let priority_reads = context.priority_reads;
        let foreign_reads = context.foreign_reads;
        let tolerated_configs = context.tolerated_configs;
        let needs_ticks = context.read_native || context.read_clock;
        let untrusted_native = context.untrusted_native;
        for class in tolerated_configs {
            self.record_tolerated_unknown(
                site,
                Issue::Expression(EvalError::UnsupportedConfig(class)),
            );
        }
        if untrusted_native {
            // Like the reference, the record outlives the activation.
            if let Some(state) = watcher.and_then(|key| self.state_mut(key)) {
                state.untrusted_native = true;
            }
        }
        if let Some(watcher) = watcher.filter(|&key| {
            self.state(key)
                .is_some_and(|state| state.active && !state.ending)
        }) {
            for key in reads {
                self.watch(key, watcher);
            }
            for key in priority_reads {
                self.machine.priority_watches.insert((key, watcher));
            }
            for key in foreign_reads {
                let watchers = self.machine.foreign_watchers.entry(key).or_default();
                if !watchers.contains(&watcher) {
                    watchers.push(watcher);
                    self.machine
                        .state_foreign_watches
                        .entry(watcher)
                        .or_default()
                        .push(key);
                }
            }
            if let Some(start) = self
                .state(watcher)
                .filter(|state| {
                    needs_ticks
                        && matches!(
                            state.kind,
                            StateKind::BooleanSwitch(_)
                                | StateKind::Switch { .. }
                                | StateKind::Watch
                                | StateKind::AiBehavior { .. }
                                | StateKind::ExplosionContact
                                | StateKind::MovementMod
                                | StateKind::LogicalButton { .. }
                        )
                })
                .map(|state| state.start_ms)
            {
                self.register_tick(watcher, start);
            }
        }
        result
    }

    pub(in crate::script_init) fn watch(&mut self, key: VarKey, watcher: StateKey) {
        let watchers = self.machine.watchers.entry(key).or_default();
        if !watchers.contains(&watcher) {
            watchers.push(watcher);
            self.machine
                .state_watches
                .entry(watcher)
                .or_default()
                .push(key);
        }
    }

    pub(in crate::script_init) fn write(
        &mut self,
        key: VarKey,
        value: Value,
    ) -> Result<(), InitFault> {
        let old = self.machine.value(key, None);
        self.set_base(key, value);
        let outputs: Vec<_> = self
            .machine
            .links
            .get(&key)
            .into_iter()
            .flatten()
            .filter_map(|link| match link.output {
                LinkValue::Chase => Some((link.state, false)),
                LinkValue::Cooldown => Some((link.state, true)),
                _ => None,
            })
            .collect();
        for (state, cooldown) in outputs {
            if !self
                .state(state)
                .is_some_and(|state| state.active && state.linked_variable == Some(key))
            {
                continue;
            }
            if self.output_write_depth == MAX_PLUG_DEPTH {
                return Err(InitFault::PlugDepth);
            }
            self.output_write_depth += 1;
            let result = if cooldown {
                let node = self
                    .graph(state.instance)
                    .state(usize::from(state.raw))
                    .expect("ability state");
                self.restart_cooldown(state, node, self.output_write_depth)
            } else {
                self.chase_write(state, key)
            };
            self.output_write_depth -= 1;
            result?;
        }
        self.notify_value(key, &old, None)
    }

    pub(in crate::script_init) fn set_base(&mut self, key: VarKey, value: Value) {
        if let Some(sample) = self
            .observed_input
            .as_mut()
            .map(|input| &mut input.sample)
            .filter(|sample| {
                sample
                    .input
                    .as_ref()
                    .is_some_and(|(output, _)| *output == key)
            })
        {
            Arc::make_mut(sample).input = Some((key, value.clone()));
        }
        let prev = match key {
            VarKey::Entity(id) => self.machine.snapshot.variables.insert(id, value.clone()),
            VarKey::Instance(instance, id) => self.machine.snapshot.instances[&instance]
                .variables
                .insert(id, value.clone()),
        };
        if prev.as_ref().is_none_or(|old| !same(old, &value)) {
            self.machine.snapshot_dirty = true;
            match key {
                VarKey::Entity(_) => {
                    self.machine.snapshot.variables_revision = self
                        .machine
                        .snapshot
                        .variables_revision
                        .wrapping_add(1)
                        .max(1);
                }
                VarKey::Instance(instance, _) => {
                    if let Some(inst) = self.machine.snapshot.instances.get_mut(&instance) {
                        inst.bump_revision();
                    }
                }
            }
        }
    }

    pub(in crate::script_init) fn notify_value(
        &mut self,
        key: VarKey,
        old: &Value,
        source: Option<StateKey>,
    ) -> Result<(), InitFault> {
        self.notify_variable(key, old, source, false)
    }

    pub(in crate::script_init) fn notify_priority_change(
        &mut self,
        key: VarKey,
        old: &Value,
    ) -> Result<(), InitFault> {
        self.notify_variable(key, old, None, true)
    }

    fn notify_variable(
        &mut self,
        key: VarKey,
        old: &Value,
        source: Option<StateKey>,
        priority_changed: bool,
    ) -> Result<(), InitFault> {
        let changed = !same(old, &self.machine.value(key, None));
        let watchers = self.machine.watchers.get(&key).cloned().unwrap_or_default();
        for watcher in watchers {
            let Some(state) = self
                .state(watcher)
                .filter(|state| state.active && !state.ending && !state.pending_change)
            else {
                continue;
            };
            if matches!(state.kind, StateKind::Stack { .. }) && state.linked_variable == Some(key) {
                if let Some(source) = source {
                    let above = self.machine.links.get(&key).is_some_and(|entries| {
                        entries
                            .iter()
                            .skip_while(|entry| entry.state != source)
                            .skip(1)
                            .any(|entry| entry.state == watcher)
                    });
                    if !above {
                        continue;
                    }
                }
            } else if !changed
                && !(priority_changed && self.machine.priority_watches.contains(&(key, watcher)))
            {
                continue;
            }
            self.state_mut(watcher)
                .expect("active watcher")
                .pending_change = true;
            self.post(watcher.instance, Event::Changed(watcher.raw))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn follow(
        &mut self,
        id: u16,
        node: &Node,
        path: &str,
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        if depth >= MAX_PLUG_DEPTH {
            return Err(InitFault::PlugDepth);
        }
        self.spend("plug traversal")?;
        let mut taken = false;
        for link in node.links(path) {
            taken |= self.route_link(id, node, (node.pos, path), link, caller, depth)?;
        }
        Ok(taken)
    }

    /// Takes one decoded plug link. A target position naming a subgraph box
    /// with recorded begin edges routes through the box (a taken edge into a
    /// box forwards to the edge leaving it); a tag-only box keeps the loud
    /// missing-node report, because the packer carried no routing for it and
    /// the launch edge's meaning is not something to guess back.
    pub(in crate::script_init) fn route_link(
        &mut self,
        id: u16,
        node: &Node,
        via: (u16, &str),
        link: (Option<u16>, &str),
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        if depth >= MAX_PLUG_DEPTH {
            return Err(InitFault::PlugDepth);
        }
        self.spend("plug target")?;
        let (position, input) = link;
        let Some(position) = position else {
            // The reference treats an unresolved plug as taken.
            return Ok(true);
        };
        let graph = self.graph(id);
        let Some(target) = graph.node(position) else {
            let links = graph
                .container(position)
                .filter(|container| !container.links.is_empty())
                .map(|container| container.links.clone());
            let Some(links) = links else {
                self.report(self.site(id, node), Issue::MissingNode(position));
                return Ok(true);
            };
            let mut taken = false;
            for forwarded in &links {
                let Some(link) = decode_link(forwarded) else {
                    taken = true;
                    continue;
                };
                taken |= self.route_link(id, node, via, link, caller, depth + 1)?;
            }
            return Ok(taken);
        };
        if target.host_event_kind().is_some() || !self.observed_server_path(id, target) {
            return Ok(false);
        }
        if target.is_state() {
            let Some(raw) = target.state else {
                return Ok(false);
            };
            let key = StateKey { instance: id, raw };
            if target.class == "STU_01178155" && input == "m_inPlug" {
                let state = self.machine.snapshot.instances[&id]
                    .states
                    .entry(raw)
                    .or_insert_with(|| State::dormant(StateKind::ActiveQuery));
                let output = if state.active {
                    "m_7273C81B"
                } else {
                    "m_C6F3744E"
                };
                self.follow(id, target, output, Some(key), depth + 1)?;
                return Ok(true);
            }
            if target.class == "STU_7B9E8909" && input == "m_inPlug" {
                // The bridge consumes its input even when inactive. Only an
                // explicit begin request can open it.
                let state = self.machine.snapshot.instances[&id]
                    .states
                    .entry(raw)
                    .or_insert_with(|| State::dormant(StateKind::Plain));
                if state.active {
                    self.follow(id, target, "m_outPlug", Some(key), depth + 1)?;
                }
                return Ok(true);
            }
            if target.class == "STU_5E805B5A" && input == "m_F4DD996D" {
                if self.state(key).is_some_and(|state| state.active) {
                    self.select_recent_input(key, target, depth + 1)?;
                }
                return Ok(true);
            }
            if target.class == "STUStatescriptStateAbility" && input == "m_3B7BED2E" {
                self.stop_ability(key, target, depth + 1)?;
                return Ok(true);
            }
            if input == "m_6647ED22" && target.class == "STU_4C96470A" {
                if self.state(key).is_some_and(|state| {
                    state.active
                        && !state.ending
                        && matches!(
                            state.kind,
                            StateKind::PlacementSelector {
                                confirmed: false,
                                ..
                            }
                        )
                }) {
                    self.confirm_placement_selector(key, target, depth + 1)?;
                }
                return Ok(true);
            }
            let event = if input == ABORT_PLUG {
                Event::Abort(raw)
            } else if let Some(input) = &self.observed_input {
                Event::BeginObserved {
                    state: raw,
                    input: input.clone(),
                }
            } else {
                Event::Begin(raw)
            };
            self.post(id, event)?;
            return Ok(true);
        }
        let caller = if target.is_action() { None } else { caller };
        let linked = if target.class == "STU_1113EBD5" {
            self.join_inputs(id, target, via, caller, depth + 1)?
        } else {
            self.run_node(id, target, caller, depth + 1)?
        };
        Ok(linked)
    }

    #[inline(never)]
    pub(in crate::script_init) fn join_inputs(
        &mut self,
        id: u16,
        node: &Node,
        source: (u16, &str),
        caller: Option<StateKey>,
        depth: usize,
    ) -> Result<bool, InitFault> {
        self.spend("join input")?;
        let states = array_field(&node.fields, "m_122DF0CA")
            .iter()
            .map(|raw| raw.as_u64().and_then(|raw| u16::try_from(raw).ok()))
            .collect::<Option<Vec<_>>>();
        let required = field(&node.fields, "m_B24D1794").as_u64();
        let (Some(states), Some(required @ 2..=64)) = (states, required) else {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("join configuration"),
            );
            return Ok(false);
        };
        let inputs = &mut self.machine.snapshot.instances[&id].join_inputs;
        let arrived = inputs.entry(node.pos).or_default();
        if !arrived.insert((source.0, source.1.to_owned())) {
            return Ok(false);
        }
        let count = arrived.len() as u64;
        if count == 1 {
            for raw in states {
                self.spend("join completion check")?;
                let key = StateKey { instance: id, raw };
                if Some(key) != caller && self.state(key).is_some_and(|state| state.active) {
                    self.post(id, Event::CheckTransitions(raw))?;
                }
            }
            return Ok(false);
        }
        if count < required {
            return Ok(false);
        }
        inputs.remove(&node.pos);
        if !self.follow(id, node, "m_outPlug", caller, depth)? {
            return Ok(false);
        }
        for raw in states {
            self.spend("join state abort")?;
            if self
                .state(StateKey { instance: id, raw })
                .is_some_and(|state| state.active)
            {
                self.post(id, Event::Abort(raw))?;
            }
        }
        Ok(true)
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

    pub(in crate::script_init) fn record_tolerated_unknown(&mut self, site: Site, issue: Issue) {
        const MAX_TOLERATED_UNKNOWNS: usize = 256;
        let list = &mut self.machine.snapshot.tolerated_unknowns;
        if list.len() >= MAX_TOLERATED_UNKNOWNS
            || list
                .iter()
                .any(|existing| existing.site == site && existing.issue == issue)
        {
            return;
        }
        let server_only = self
            .machine
            .snapshot
            .instances
            .get(&site.instance)
            .is_some_and(Instance::is_server_only);
        list.push(Diagnostic {
            site,
            issue,
            registration_rejected: false,
            server_only,
        });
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
