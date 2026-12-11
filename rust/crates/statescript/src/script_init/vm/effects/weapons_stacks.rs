use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn begin_cosmetic(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let target = match script_expr::lvalue(field(&node.fields, "m_1DEF59FA")) {
            Ok(Some(target)) => source_key(key.instance, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(key.instance, node), Issue::Expression(error));
                return Ok(());
            }
        };
        self.state_mut(key)
            .expect("active cosmetic")
            .linked_variable = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority: LINK_PRIORITY,
                stack: false,
                output: LinkValue::Fixed(Value::Handle {
                    kind: 1,
                    instance: u32::from(key.instance),
                    state: key.raw,
                    extra: 0,
                }),
            },
            depth,
        )
    }

    pub(in crate::script_init) fn begin_chase(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let target = match script_expr::lvalue(field(&node.fields, "m_out_Var")) {
            Ok(target) => target.map(|target| source_key(id, target)),
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        let initial = field(&node.fields, "m_EB0FC261");
        let current = if initial.is_null() {
            target.map_or(Value::Null, |target| self.machine.value(target, None))
        } else {
            let Some(value) = self.evaluate(id, node, initial, None) else {
                return Ok(());
            };
            value
        };
        let current = chase_value(&current);
        let remaining_ms = if configured(node, "m_5BEFF040") {
            let Some(value) = self.evaluate(id, node, field(&node.fields, "m_5BEFF040"), None)
            else {
                return Ok(());
            };
            Some((script_expr::to_float(&value) * 1000.0) as i64)
        } else {
            None
        };
        let now = self.machine.now_ms;
        let state = self.state_mut(key).expect("active chase");
        state.chase = Some(ChasePayload {
            current: current.clone(),
            reached: false,
            remaining_ms,
            last_ms: now,
        });
        state.linked_variable = target;
        if let Some(target) = target {
            let old = self.machine.value(target, None);
            self.set_base(target, current);
            self.insert_link(
                target,
                VariableLink {
                    state: key,
                    priority: LINK_PRIORITY,
                    output: LinkValue::Chase,
                    stack: false,
                },
                depth,
            )?;
            self.notify_value(target, &old, None)?;
        }
        self.register_tick(key, now);
        Ok(())
    }

    pub(in crate::script_init) fn tick_chase(&mut self, key: StateKey) -> Result<(), InitFault> {
        let id = key.instance;
        let now = self.machine.now_ms;
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let target = state.linked_variable;
        let Some(chase) = state.chase.as_mut() else {
            return Ok(());
        };
        let elapsed = (now - chase.last_ms) as i64;
        chase.last_ms = now;
        if elapsed == 0 || chase.reached {
            return Ok(());
        }
        let mut next = chase.clone();
        let before = target.map(|target| self.machine.value(target, None));
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("chase state");
        let start_ms = self.state(key).map_or(now, |state| state.start_ms);
        let Some(destination) = self.chase_destination(key, node) else {
            if (configured(node, "m_destinationBone") || configured(node, "m_destinationObject"))
                && (field(&node.fields, "m_destination").is_null()
                    || now.saturating_sub(start_ms) >= 2_000)
            {
                return self.post(id, Event::Abort(key.raw));
            }
            return Ok(());
        };
        if let Some(remaining) = next.remaining_ms {
            if remaining <= elapsed {
                next.current = destination;
                next.reached = true;
            } else {
                let share = f64::from((elapsed as f64 / remaining as f64) as f32);
                next.current = chase_lerp(next.current, destination, share);
                next.remaining_ms = Some(remaining - elapsed);
            }
        } else {
            let rate = field(&node.fields, "m_9B0385B4");
            let rate = if rate.is_null() {
                1.0
            } else {
                let Some(value) = self.evaluate(id, node, rate, Some(key)) else {
                    return Ok(());
                };
                script_expr::to_float(&value)
            };
            if rate > 0.0 {
                let per_ms = (rate * f64::from(0.001_f32)) as f32;
                let distance = (f64::from(per_ms) * elapsed as f64) as f32;
                let step = f64::from((f64::from(distance) + script_expr::EPSILON) as f32);
                (next.current, next.reached) = chase_step(next.current, destination, step);
            }
        }
        let reached = next.reached;
        self.state_mut(key).expect("active chase").chase = Some(next);
        if let (Some(target), Some(before)) = (target, before) {
            self.notify_value(target, &before, None)?
        }
        if reached {
            self.post(id, Event::CheckTransitions(key.raw))?;
            if !configured(node, "m_CB671004") {
                self.post(id, Event::Finish(key.raw))?
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn chase_destination(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Option<Value> {
        let object = field(&node.fields, "m_destinationObject");
        let bone = field(&node.fields, "m_destinationBone");
        let offset = field(&node.fields, "m_destination");
        if object.is_null() && bone.is_null() {
            return self
                .evaluate(key.instance, node, offset, Some(key))
                .map(|v| chase_value(&v));
        }
        let Value::Entity(entity) = self.evaluate(key.instance, node, object, Some(key))? else {
            return None;
        };
        if !script_expr::valid_entity(entity) {
            return None;
        }
        let bone = if bone.is_null() {
            0
        } else if let Value::Asset(id) = self.evaluate(key.instance, node, bone, Some(key))? {
            id
        } else {
            return None;
        };
        let local = if offset.is_null() {
            [0.0; 3]
        } else if let Value::Vector(v) = self.evaluate(key.instance, node, offset, Some(key))? {
            v
        } else {
            return None;
        };
        // Both endpoints of the interpolation must use the same world frame.
        // An unobserved bone leaves the last sample in place until the next tick.
        self.world
            .body_bone_point(entity, bone, local)
            .map(Value::Vector)
    }

    pub(in crate::script_init) fn chase_write(
        &mut self,
        key: StateKey,
        target: VarKey,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("chase state");
        match field(&node.fields, "m_1E10B2B1").as_i64().unwrap_or(0) {
            0 => self.unlink_single_output(key, self.output_write_depth)?,
            1 => {
                let value = chase_value(&stored(&self.machine.snapshot, target));
                if let Some(chase) = self.state_mut(key).and_then(|state| state.chase.as_mut()) {
                    chase.current = value;
                }
            }
            _ => (),
        }
        Ok(())
    }

    pub(in crate::script_init) fn finish_chase(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let Some(target) = state.linked_variable.take() else {
            return Ok(());
        };
        let current = state.chase.as_ref().map(|chase| chase.current.clone());
        self.remove_link(key, target, current, depth)
    }

    pub(in crate::script_init) fn volley_config(
        &mut self,
        id: u16,
        node: &Node,
        name: &str,
        default: Value,
    ) -> Option<Value> {
        let config = field(&node.fields, name);
        if config.is_null() {
            Some(default)
        } else {
            self.evaluate(id, node, config, None)
        }
    }

    pub(in crate::script_init) fn begin_volley(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let names = [
            "m_A17BE89B",
            "m_A55BC904",
            "m_5F40D9D3",
            "m_numShotsPerSecond",
        ];
        let mut config = [
            Value::Integer(1),
            Value::Integer(1),
            Value::Integer(1),
            Value::Float(1.0),
        ];
        for (value, name) in config.iter_mut().zip(names) {
            let Some(found) = self.volley_config(id, node, name, value.clone()) else {
                return Ok(());
            };
            *value = found;
        }
        let [max, min, per, rate] = config;
        let (Ok(maximum), Ok(minimum)) = (
            u32::try_from(script_expr::to_int(&max, 0).max(0)),
            u32::try_from(script_expr::to_int(&min, 0).max(0)),
        ) else {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("weapon volley shot count"),
            );
            return Ok(());
        };
        let per_shot = script_expr::to_int(&per, 0).max(0);
        let rate = if rate == Value::Null {
            1.0
        } else {
            script_expr::to_float(&rate).max(1e-5)
        };
        if !rate.is_finite() {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("weapon volley rate"),
            );
            return Ok(());
        }
        let mut outputs = [None; 3];
        for (output, name) in outputs
            .iter_mut()
            .zip(["m_24E351A4", "m_17770E7E", "m_3FFC9EB9"])
        {
            let cfg = field(&node.fields, name);
            if cfg.is_null() {
                continue;
            }
            *output = match script_expr::lvalue(cfg) {
                Ok(Some(var)) => Some(var),
                Ok(None) => {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("weapon volley output"),
                    );
                    return Ok(());
                }
                Err(error) => {
                    self.report(self.site(id, node), Issue::Expression(error));
                    return Ok(());
                }
            };
        }
        let [ammo_var, _, _] = outputs;
        let outputs = outputs.map(|output| output.map(|var| source_key(id, var)));
        for (index, output) in outputs.iter().enumerate() {
            if output.is_some() && outputs[..index].contains(output) {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("duplicate weapon volley output"),
                );
                return Ok(());
            }
        }
        let ammo0 = outputs[0].map_or_else(
            || i64::from(maximum).saturating_mul(per_shot),
            |var| script_expr::to_int(&self.machine.value(var, None), 0).max(0),
        );
        let spread = outputs[2].map_or(0.0, |var| {
            script_expr::to_float(&self.machine.value(var, None)).clamp(0.0, 1.0)
        });
        if !spread.is_finite() {
            self.report(
                self.site(id, node),
                Issue::UnsupportedField("weapon volley spread"),
            );
            return Ok(());
        }
        let planned = if per_shot == 0 {
            maximum
        } else {
            (ammo0 / per_shot).min(i64::from(maximum)) as u32
        };
        let launch = field(&node.fields, "m_5EC1EB38");
        let (spread_ramp, spread_delay_ms) = if launch["$"] == "STU_239B571E" {
            let delay = field(launch, "m_23C72C36");
            let delay_ms = if delay.is_null() {
                Some(0)
            } else {
                self.evaluate(id, node, delay, None)
                    .map(|value| script_expr::to_float(&value))
                    .filter(|secs| secs.is_finite() && *secs >= 0.0)
                    .map(|secs| (secs * 1000.0).round() as u64)
            };
            let config = field(launch, "m_AC20B1C1");
            let ramp = if config.is_null() {
                Some(0.0)
            } else {
                self.evaluate(id, node, config, None)
                    .map(|value| script_expr::to_float(&value) as f32)
                    .filter(|ramp| ramp.is_finite() && *ramp >= 0.0)
            };
            match (ramp, delay_ms) {
                (Some(ramp), Some(delay_ms)) => (Some(ramp), delay_ms),
                _ => (None, 0),
            }
        } else {
            (None, 0)
        };
        let start_ms = self.machine.now_ms;
        self.state_mut(key).expect("active volley").kind = StateKind::WeaponVolley {
            volleys: 1,
            offset_ms: 0,
            ammo0,
            ammo_var,
        };
        self.machine.volleys.insert(
            key,
            Volley {
                start_ms,
                ammo0,
                per_shot,
                rate,
                spread,
                last_spread: spread,
                spread_ramp,
                spread_delay_ms,
                planned,
                reported: 0,
                unposed_rounds: 0,
                outputs,
            },
        );
        for (slot, (target, base)) in outputs
            .into_iter()
            .zip([
                Value::Integer(ammo0),
                Value::Float(rate),
                Value::Float(spread),
            ])
            .enumerate()
        {
            let Some(target) = target else { continue };
            let before = self.machine.value(target, None);
            self.set_base(target, base);
            self.insert_link(
                target,
                VariableLink {
                    state: key,
                    priority: LINK_PRIORITY,
                    stack: false,
                    output: LinkValue::Volley(slot as u8),
                },
                depth,
            )?;
            self.notify_value(target, &before, None)?;
        }
        if per_shot == 0 || i64::from(minimum) < ammo0 / per_shot {
            self.post_after(
                id,
                shot_delay(minimum.saturating_sub(1), rate),
                Event::Timer(key.raw, 1),
            )?;
        }
        self.post_after(
            id,
            shot_delay(planned.saturating_sub(1), rate),
            Event::Timer(key.raw, 2),
        )
    }

    pub(in crate::script_init) fn report_active_volleys(&mut self) -> Result<(), InitFault> {
        let active: Vec<_> = self
            .machine
            .snapshot
            .instances
            .iter()
            .flat_map(|(&id, instance)| {
                instance.states.iter().filter_map(move |(&raw, state)| {
                    (state.active && matches!(state.kind, StateKind::WeaponVolley { .. }))
                        .then_some(StateKey { instance: id, raw })
                })
            })
            .collect();
        for key in active {
            self.report_volley(key)?
        }
        Ok(())
    }

    pub(in crate::script_init) fn report_volley(&mut self, key: StateKey) -> Result<(), InitFault> {
        if self.machine.owner_dead {
            return Ok(());
        }
        let Some(activation) = self.state(key).map(|state| state.activation) else {
            return Ok(());
        };
        let instance = &self.machine.snapshot.instances[&key.instance];
        let Some(volley) = self.machine.volleys.get_mut(&key) else {
            return Ok(());
        };
        if !self.machine.permit_weapon_shots {
            // Locate the first round past the new clock without walking an
            // arbitrarily long, unposed interval one shot at a time.
            let mut first = volley.reported;
            let mut end = volley.planned;
            while first < end {
                let middle = first + (end - first) / 2;
                let due = volley
                    .start_ms
                    .saturating_add(shot_delay(middle, volley.rate));
                if due <= self.machine.now_ms {
                    first = middle + 1;
                } else {
                    end = middle;
                }
            }
            volley.unposed_rounds += first - volley.reported;
            volley.reported = first;
            return Ok(());
        }
        let start_ms = volley.start_ms;
        let rate = volley.rate;
        let graph = instance.graph;
        let mut ordinal = volley.reported;
        let planned = volley.planned;
        let mut presentation = None;
        let spread = (volley.spread, volley.spread_ramp, volley.spread_delay_ms);
        while ordinal < planned {
            let time_ms = start_ms.saturating_add(shot_delay(ordinal, rate));
            if time_ms > self.machine.now_ms {
                break;
            }
            if self.machine.shots.len() == MAX_PENDING_SHOTS {
                return Err(InitFault::PendingShots);
            }
            let (presentation, presentation_states) =
                presentation.get_or_insert_with(|| self.volley_presentation(key));
            self.machine.shots.push(ReportedShot {
                event: ShotEvent {
                    entity: self.machine.snapshot.entity,
                    instance: key.instance,
                    graph,
                    raw_state: key.raw,
                    frame: (time_ms / FRAME_MS) as u32,
                    time_ms,
                    activation,
                    activation_ms: start_ms,
                    ordinal,
                },
                presentation: presentation.clone(),
                presentation_states: presentation_states.clone(),
                normalized_spread: Volley::normalized_shot_spread(
                    spread.0,
                    spread.1,
                    spread.2,
                    time_ms - start_ms,
                    rate,
                ),
            });
            ordinal += 1;
        }
        let (spread_change, spread_var) = {
            let volley = self.machine.volleys.get_mut(&key).expect("reported volley");
            volley.reported = ordinal;
            let current = volley.spread_at(self.machine.now_ms);
            if volley.spread_ramp.is_some() && (current - volley.last_spread).abs() > 1e-7 {
                let before = volley.last_spread;
                volley.last_spread = current;
                (Some(before), volley.outputs[2])
            } else {
                (None, None)
            }
        };
        if let (Some(before), Some(var_key)) = (spread_change, spread_var) {
            self.notify_value(var_key, &Value::Float(before), None)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn volley_presentation(
        &self,
        key: StateKey,
    ) -> (Vec<(Variable, Value)>, Vec<u16>) {
        let instance = &self.machine.snapshot.instances[&key.instance];
        if instance.is_server_only() {
            return (Vec::new(), Vec::new());
        }
        let graph = self.graph(key.instance);
        let Some(volley_node) = graph.state(usize::from(key.raw)) else {
            return (Vec::new(), Vec::new());
        };
        let is_synced = |variable: &Variable| {
            let scope = u8::from(variable.scope == Scope::Entity);
            graph
                .sync_vars
                .iter()
                .any(|sync| sync.0 == Some(variable.id) && sync.1 == scope)
                && (variable.scope == Scope::Entity
                    || graph
                        .owner_only_instance_vars()
                        .binary_search(&variable.id)
                        .is_err())
                && !graph.server_only_variables().any(|id| id == variable.id)
        };
        let mut presented = Vec::new();
        let mut presented_states = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut push_var = |variable: Variable, value: Value| {
            if seen.insert((matches!(variable.scope, Scope::Entity), variable.id)) {
                presented.push((variable, value));
            }
        };
        if let Some(plug) = volley_node.field("m_subgraphPlug") {
            let children = array_field(plug, SUBGRAPH_STATES);
            if !children.is_empty() {
                for (&raw, state) in &instance.states {
                    if !state.active {
                        continue;
                    }
                    let Some(node) = graph.state(usize::from(raw)) else {
                        continue;
                    };
                    if raw_indices(children).any(|child| child == raw)
                        && node.is_networked()
                        && graph.remote_positions().contains(&node.pos)
                        && matches!(
                            node.class.as_str(),
                            "STUStatescriptStateStack" | "STUStatescriptStateDataFlowMapping"
                        )
                    {
                        presented_states.push(raw);
                    }
                    let var_field = match node.class.as_str() {
                        "STUStatescriptStateDataFlowMapping"
                            if node.is_networked()
                                && graph.remote_positions().contains(&node.pos) =>
                        {
                            "m_answer"
                        }
                        "STUStatescriptStateStack"
                            if node.is_networked()
                                && graph.remote_positions().contains(&node.pos) =>
                        {
                            "m_out_Var"
                        }
                        _ => continue,
                    };
                    let Ok(Some(variable)) = script_expr::lvalue(field(&node.fields, var_field))
                    else {
                        continue;
                    };
                    if !is_synced(&variable) {
                        continue;
                    }
                    let source = source_key(key.instance, variable);
                    let Some(top) = self.machine.links.get(&source).and_then(|list| list.last())
                    else {
                        continue;
                    };
                    if top.state.instance != key.instance
                        || !raw_indices(children).any(|child| child == top.state.raw)
                    {
                        continue;
                    }
                    push_var(variable, self.machine.value(source, None));
                }
            }
        }
        if let Some(sync_vars) = volley_node.frame_action_variables() {
            for variable in sync_vars {
                if !is_synced(&variable) {
                    continue;
                }
                let value = self.machine.value(source_key(key.instance, variable), None);
                if !matches!(value, Value::Null) {
                    push_var(variable, value);
                }
            }
        }
        (presented, presented_states)
    }

    pub(in crate::script_init) fn finish_volley(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        self.report_volley(key)?;
        let Some(volley) = self.machine.volleys.get(&key) else {
            return Ok(());
        };
        let outputs = volley.outputs;
        let at = self.machine.now_ms.saturating_add(1);
        let values =
            [0, 1, 2].map(|slot| volley.output(slot, at, self.machine.permit_weapon_shots));
        for (target, value) in outputs.into_iter().zip(values) {
            if let Some(target) = target {
                self.remove_link(key, target, Some(value), depth)?
            }
        }
        self.machine.volleys.remove(&key);
        Ok(())
    }

    pub(in crate::script_init) fn insert_link(
        &mut self,
        target: VarKey,
        link: VariableLink,
        depth: usize,
    ) -> Result<(), InitFault> {
        let old = self.machine.value(target, None);
        self.machine.snapshot_dirty = true;
        match target {
            VarKey::Entity(id) => self
                .machine
                .snapshot
                .variables
                .entry(id)
                .or_insert(Value::Null),
            VarKey::Instance(instance, id) => self.machine.snapshot.instances[&instance]
                .variables
                .entry(id)
                .or_insert(Value::Null),
        };
        let entries = self.machine.links.entry(target).or_default();
        entries.retain(|entry| entry.state != link.state);
        let at = entries
            .iter()
            .position(|entry| {
                entry.priority.level > link.priority.level
                    || (entry.priority.level == link.priority.level && !link.priority.above_equals)
            })
            .unwrap_or(entries.len());
        entries.insert(at, link);
        self.notify_priority_change(target, &old)?;
        self.sync_stack(target, depth)
    }

    pub(in crate::script_init) fn sync_stack(
        &mut self,
        variable: VarKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        if depth >= MAX_PLUG_DEPTH {
            return Err(InitFault::PlugDepth);
        }
        let Some(entries) = self.machine.links.get(&variable) else {
            return Ok(());
        };
        let states: Vec<_> = entries
            .iter()
            .filter(|entry| entry.stack)
            .map(|entry| entry.state)
            .collect();
        for key in states {
            self.spend("stack position change")?;
            let Some(state) = self
                .state(key)
                .filter(|state| state.active && !state.ending)
            else {
                continue;
            };
            let top = self
                .machine
                .links
                .get(&variable)
                .and_then(|entries| entries.last());
            if let StateKind::Ability { flags } = state.kind {
                if flags & ABILITY_PUSHED != 0 && state.ability_stack == Some(variable) {
                    let node = self
                        .graph(key.instance)
                        .state(usize::from(key.raw))
                        .expect("ability state");
                    if top.is_some_and(|entry| {
                        entry.state == key && matches!(entry.output, LinkValue::AbilityStack)
                    }) {
                        if flags & ABILITY_RUNNING == 0 {
                            self.start_ability(key, node, depth + 1)?;
                        }
                    } else {
                        self.stop_ability(key, node, depth + 1)?;
                    }
                }
                continue;
            }
            if state.linked_variable != Some(variable) {
                continue;
            }
            let top = top.is_some_and(|entry| entry.state == key);
            let kind = StateKind::Stack { top, under: !top };
            if state.kind == kind {
                continue;
            }
            self.state_mut(key).expect("active stack").kind = kind;
            let node = self
                .graph(key.instance)
                .state(usize::from(key.raw))
                .expect("stack state");
            let (old, next) = if top {
                ("m_underSubgraphPlug", "m_topSubgraphPlug")
            } else {
                ("m_topSubgraphPlug", "m_underSubgraphPlug")
            };
            self.exit_subgraph(key.instance, node, old, depth + 1)?;
            self.follow(key.instance, node, next, Some(key), depth)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn unlink_single_output(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(target) = self
            .state_mut(key)
            .and_then(|state| state.linked_variable.take())
        else {
            return Ok(());
        };
        self.remove_link(key, target, None, depth)
    }

    pub(in crate::script_init) fn remove_link(
        &mut self,
        key: StateKey,
        target: VarKey,
        bake: Option<Value>,
        depth: usize,
    ) -> Result<(), InitFault> {
        self.unlink_output(key, target, bake)?;
        self.sync_stack(target, depth)
    }

    pub(in crate::script_init) fn unlink_output(
        &mut self,
        key: StateKey,
        target: VarKey,
        bake: Option<Value>,
    ) -> Result<(), InitFault> {
        let old = self.machine.value(target, None);
        if let Some(value) = bake {
            self.set_base(target, value);
        }
        if let Some(entries) = self.machine.links.get_mut(&target) {
            entries.retain(|entry| entry.state != key);
            if entries.is_empty() {
                self.machine.links.remove(&target);
            }
        }
        self.notify_priority_change(target, &old)
    }

    pub(in crate::script_init) fn update_stack(&mut self, key: StateKey) -> Result<(), InitFault> {
        let Some(target) = self.state(key).and_then(|state| state.linked_variable) else {
            return Ok(());
        };
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("stack state");
        let Some(value) = node.stack_value().filter(|config| !config.is_null()) else {
            return Ok(());
        };
        let Some(value) = self.evaluate(id, node, value, Some(key)) else {
            return Ok(());
        };
        if self.rejects_stack_value(key, node, &value) {
            return Ok(());
        }
        let old = self.machine.value(target, None);
        if let Some(LinkValue::Fixed(current)) = self
            .machine
            .links
            .get_mut(&target)
            .and_then(|entries| entries.iter_mut().find(|entry| entry.state == key))
            .map(|entry| &mut entry.output)
        {
            if !same(current, &value) {
                *current = value;
                self.notify_value(target, &old, Some(key))?;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn authored_pet_owner(
        &mut self,
        id: u16,
        node: &Node,
    ) -> Result<Option<Option<u32>>, InitFault> {
        let mut config = field(&node.fields, "m_D749D7D8");
        if config.is_null() {
            return Ok(Some(None));
        }
        let mut depth = 0;
        while script_expr::native_shape(config, "STU_06610EBC", Some("m_configVars")) {
            depth += 1;
            if depth > MAX_PLUG_DEPTH {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("pet owner config depth"),
                );
                return Ok(None);
            }
            self.spend("pet owner config selection")?;
            config = config
                .get("m_configVars")
                .and_then(Json::as_array)
                .and_then(|v| v.first())
                .unwrap_or(&Json::Null);
        }
        let value = if script_expr::native_shape(config, "STU_DB742151", Some("m_entity")) {
            let Some(source) =
                self.creation_scalar(id, node, field(config, "m_entity"), Value::Entity(0))?
            else {
                return Ok(None);
            };
            let mut first = &source;
            while let Value::Array(items) = first {
                let Some(item) = items.first() else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("creation primary possessor source"),
                    );
                    return Ok(None);
                };
                first = item;
            }
            let Value::Entity(entity) = first else {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("creation primary possessor source"),
                );
                return Ok(None);
            };
            let Some(owner) = self
                .world
                .creation_primary_possessor(self.site(id, node), *entity)
            else {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("creation primary possessor"),
                );
                return Ok(None);
            };
            Value::Entity(owner)
        } else {
            let Some(value) = self.creation_scalar(id, node, config, Value::Entity(0))? else {
                return Ok(None);
            };
            value
        };
        let mut value = &value;
        while let Value::Array(items) = value {
            let Some(first) = items.first() else {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("pet owner entity"),
                );
                return Ok(None);
            };
            value = first;
        }
        if let Value::Entity(owner) = value {
            if *owner == 0 || script_expr::valid_entity(*owner) {
                return Ok(Some(Some(*owner)));
            }
        }
        self.report(
            self.site(id, node),
            Issue::UnsupportedField("pet owner entity"),
        );
        Ok(None)
    }

    #[inline(never)]
    pub(in crate::script_init) fn begin_pet(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let Some(Value::Asset(definition)) = self.evaluate(
            id,
            node,
            field(&node.fields, "m_entityDefinition"),
            Some(key),
        ) else {
            return Ok(());
        };
        if definition >> 48 != 0x0400 || definition & 0x0000_ffff_ffff_ffff == 0 {
            return Ok(());
        }
        let bone_attached = !field(&node.fields, "m_888BCD8B").is_null();
        // `m_AA26E7DD` names the owner/subject entity (e.g. Mei Ice Wall `0x05FE:17`
        // passes `self` with `m_888BCD8B = null`), while `m_888BCD8B` specifies an actual
        // skeleton bone attachment (e.g. Reinhardt Barrier `0x0095:47`). Only parent the
        // pet onto the owner's movement transform when bone-attached!
        let attach = if bone_attached {
            match self.evaluate(id, node, field(&node.fields, "m_AA26E7DD"), Some(key)) {
                Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => Some(entity),
                _ => None,
            }
        } else {
            None
        };
        let position = match self.evaluate(id, node, field(&node.fields, "m_position"), Some(key)) {
            Some(Value::Vector(pos)) if pos.iter().all(|c| c.is_finite()) => Some(pos),
            Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                self.world.position(entity)
            }
            _ => None,
        };
        let possessable = matches!(
            self.evaluate(id, node, field(&node.fields, "m_E5312022"), Some(key)),
            Some(Value::Bool(true)) | Some(Value::Integer(1))
        );
        let Some(pet_owner) = self.authored_pet_owner(id, node)? else {
            return Ok(());
        };
        let Some(pet_id) = self.world.spawn_pet(
            site,
            PetSpawn {
                definition,
                pet_owner,
                attach,
                position,
                bone_attached,
                possessable,
            },
        ) else {
            return Ok(());
        };
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::Pet {
                entity: Some(pet_id),
            };
        }
        if let Ok(Some(target)) = script_expr::lvalue(field(&node.fields, "m_B3019338")) {
            self.write(source_key(id, target), Value::Entity(pet_id))?;
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn end_pet(
        &mut self,
        key: StateKey,
        node: &Node,
        entity: u32,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        self.world.despawn_pet(site, entity);
        if let Ok(Some(target)) = script_expr::lvalue(field(&node.fields, "m_B3019338")) {
            let var_key = source_key(id, target);
            if same(&self.machine.value(var_key, None), &Value::Entity(entity)) {
                self.write(var_key, Value::Null)?;
            }
        }
        Ok(())
    }

    // Publish on activation, dependency changes and explicit polling, rather
    // than rerolling random-valued rows whenever a mover reads its properties.
}
