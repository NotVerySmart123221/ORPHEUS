use super::*;

impl<'graph, 'world, 'machine, W: World> Vm<'graph, 'world, 'machine, W> {
    #[inline(never)]
    pub(in crate::script_init) fn apply_generic_velocity_ops(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) {
        let rows = array_field(&node.fields, "m_BC5E91CF");
        let mut ops = Vec::with_capacity(rows.len());
        for row in rows {
            let class = row.get("$").and_then(Json::as_str);
            let axis = match row.get("m_A9561CA0").and_then(Json::as_u64) {
                Some(0) => VelocityAxis::All,
                Some(1) => VelocityAxis::Horizontal,
                Some(2) => VelocityAxis::Vertical,
                Some(3) => VelocityAxis::VerticalUp,
                _ => VelocityAxis::All,
            };
            match class {
                Some("STU_4635C5E2") => {
                    if let Some(Value::Vector(v)) =
                        self.evaluate(id, node, field(row, "m_9B7A63EA"), caller)
                    {
                        if v.iter().all(|a| (*a as f32).is_finite()) {
                            ops.push(VelocityOp::AddVector(v));
                        }
                    }
                }
                Some("STU_95A10547") => {
                    if let Some(Value::Vector(v)) =
                        self.evaluate(id, node, field(row, "m_9B7A63EA"), caller)
                    {
                        if v.iter().all(|a| (*a as f32).is_finite()) {
                            ops.push(VelocityOp::SetVector(v));
                        }
                    }
                }
                Some("STU_9AF0FA80") => {
                    if let Some(val) = self
                        .evaluate(id, node, field(row, "m_9B7A63EA"), caller)
                        .and_then(pool_number)
                        .filter(|v| (*v as f32).is_finite())
                    {
                        ops.push(VelocityOp::SetSpeed { axis, value: val });
                    }
                }
                Some("STU_748FC65A") => {
                    if let Some(val) = self
                        .evaluate(id, node, field(row, "m_9B7A63EA"), caller)
                        .and_then(pool_number)
                        .filter(|v| (*v as f32).is_finite() && *v >= 0.0)
                    {
                        ops.push(VelocityOp::CapSpeed { axis, max: val });
                    }
                }
                Some("STU_1308AA6A" | "STU_EC4841E7") => {
                    if let Some(val) = self
                        .evaluate(id, node, field(row, "m_9B7A63EA"), caller)
                        .and_then(pool_number)
                        .filter(|v| (*v as f32).is_finite() && *v >= 0.0)
                    {
                        ops.push(VelocityOp::ScaleSpeed { axis, factor: val });
                    }
                }
                Some("STU_20E18047") => {
                    let low = self
                        .evaluate(id, node, field(row, "m_8AD739CE"), caller)
                        .and_then(pool_number)
                        .filter(|v| (*v as f32).is_finite() && *v >= 0.0)
                        .unwrap_or(0.0);
                    if let Some(high) = self
                        .evaluate(id, node, field(row, "m_8213EB22"), caller)
                        .and_then(pool_number)
                        .filter(|v| (*v as f32).is_finite() && *v >= low)
                    {
                        ops.push(VelocityOp::ClampSpeed {
                            axis,
                            min: low,
                            max: high,
                        });
                    }
                }
                _ => {}
            }
        }
        if !ops.is_empty() {
            let _ = self
                .world
                .apply_velocity_ops(self.site(id, node), self.machine.frame, &ops);
        }
    }

    #[inline(never)]
    pub(in crate::script_init) fn execute_generic_or_unsupported_action(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
        depth: usize,
        registration_rejected: bool,
    ) -> Result<bool, InitFault> {
        if !node.is_state()
            && self
                .world
                .admits_generic_player_runtime(self.site(id, node))
        {
            if node.is_action() {
                match node.class.as_str() {
                    "STU_100EF8C2" => {
                        let _ = self.capture_frame_action(id, node);
                        self.follow(id, node, "m_outPlug", caller, depth)?;
                        return Ok(true);
                    }
                    "STU_9F3FE778" => {
                        self.follow(id, node, "m_outPlug", None, depth)?;
                        return Ok(true);
                    }
                    "STU_A90C5991" | "STU_A1DF3B2D" | "STU_D6EB7F8D" | "STU_74B41EA0"
                    | "STU_3E5D9838" | "STU_3218BAEB" | "STU_5EAA04BB" | "STU_DC33334B"
                    | "STU_85438EDF" | "STU_9D4A25D1" | "STU_7EBA8E5E" | "STU_6E18DEA0" => {
                        if node.remote >= 0 && node.is_networked() {
                            let _ = self.capture_frame_action(id, node);
                        }
                        self.follow(id, node, "m_outPlug", caller, depth)?;
                        return Ok(true);
                    }
                    _ => {}
                }
            }
            if let Some(behavior) =
                crate::script_init::vm::retail_catalog::classify_retail_action(&node.class)
            {
                return self.run_retail_action(id, node, caller, depth, behavior);
            }
        }
        if !self.machine.strict {
            self.record_tolerated_unknown(
                self.site(id, node),
                Issue::UnsupportedAction(node.class.clone()),
            );
            self.follow(id, node, "m_outPlug", caller, depth)?;
            return Ok(true);
        }
        self.report_diagnostic(
            self.site(id, node),
            Issue::UnsupportedAction(node.class.clone()),
            registration_rejected,
        );
        Ok(false)
    }

    pub(in crate::script_init) fn cycle_index(
        &mut self,
        id: u16,
        node: &Node,
        depth: usize,
    ) -> Result<bool, InitFault> {
        let site = self.site(id, node);
        let destination = match script_expr::dynamic(field(&node.fields, "m_339A63DB")) {
            Ok(Some(variable)) => source_key(id, variable),
            Ok(None) => return self.follow(id, node, "m_outPlug", None, depth),
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return Ok(false);
            }
        };
        let Some(count) = self.evaluate(id, node, field(&node.fields, "m_D10618D1"), None) else {
            return Ok(false);
        };
        let count = script_expr::to_int(&count, 0);
        let mut selected = None;
        if count > 0 {
            let Some(backwards) = self.evaluate(id, node, field(&node.fields, "m_C78954CB"), None)
            else {
                return Ok(false);
            };
            let step = if truthy(&backwards) { -1 } else { 1 };
            let mut candidate =
                script_expr::to_int(&self.machine.value(destination, None), 0).clamp(0, count - 1);
            for _ in 0..count {
                self.spend("cycle index candidate")?;
                candidate = (candidate + step).rem_euclid(count);
                let condition = field(&node.fields, "m_condition");
                let accepted = self.with_instance_context(site, None, |context| {
                    context.cycle_candidate = Some(candidate);
                    script_expr::evaluate(condition, context)
                });
                match accepted {
                    Ok(value) if truthy(&value) => {
                        selected = Some(candidate);
                        break;
                    }
                    Ok(_) => (),
                    Err(error) => {
                        self.report(site, Issue::Expression(error));
                        return Ok(false);
                    }
                }
            }
        }
        let index = match selected {
            Some(index) => index,
            None if field(&node.fields, "m_A53FE9DA").is_null() => -1,
            None => {
                let Some(failed) = self.evaluate(id, node, field(&node.fields, "m_A53FE9DA"), None)
                else {
                    return Ok(false);
                };
                script_expr::to_int(&failed, -1)
            }
        };
        self.write(destination, Value::Integer(index))?;
        self.follow(id, node, "m_outPlug", None, depth)?;
        Ok(true)
    }

    pub(in crate::script_init) fn assignment_value(
        &mut self,
        id: u16,
        node: &Node,
        config: &Json,
        initial: Value,
    ) -> Result<Option<Value>, InitFault> {
        if script_expr::assignment_group_source(config).is_some() {
            self.assignment_group(id, node, config)
        } else {
            Ok(self.evaluate_at_with_initial(self.site(id, node), config, None, initial))
        }
    }

    pub(in crate::script_init) fn assignment_group(
        &mut self,
        id: u16,
        node: &Node,
        config: &Json,
    ) -> Result<Option<Value>, InitFault> {
        let mut pending = vec![(config, 0)];
        let mut values = Vec::new();
        while let Some((config, depth)) = pending.pop() {
            let group = script_expr::assignment_group_source(config);
            let wrappers = group.map_or(0, |(_, wrappers)| wrappers);
            for _ in 0..=wrappers {
                self.spend("assignment config group")?;
            }
            let depth = depth + wrappers;
            if depth >= script_expr::MAX_CONFIG_DEPTH {
                self.report(
                    self.site(id, node),
                    Issue::Expression(script_expr::EvalError::NestingExceeded),
                );
                return Ok(None);
            }
            if config.is_null() {
                continue;
            }
            if let Some((configs, _)) = group {
                if configs.is_null() {
                    continue;
                }
                let Some(configs) = configs.as_array() else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("assignment config group"),
                    );
                    return Ok(None);
                };
                pending.extend(configs.iter().rev().map(|config| (config, depth + 1)));
                continue;
            }
            let Some(value) = self.evaluate(id, node, config, None) else {
                return Ok(None);
            };
            if value == Value::Null {
                continue;
            }
            let mut items = vec![(value, depth)];
            while let Some((value, depth)) = items.pop() {
                self.spend("assignment value array")?;
                if depth >= script_expr::MAX_CONFIG_DEPTH {
                    self.report(
                        self.site(id, node),
                        Issue::Expression(script_expr::EvalError::NestingExceeded),
                    );
                    return Ok(None);
                }
                if let Value::Array(array) = value {
                    items.extend(array.into_iter().rev().map(|value| (value, depth + 1)));
                } else {
                    values.push(value);
                }
            }
        }
        Ok(Some(Value::Array(values)))
    }

    pub(in crate::script_init) fn store(
        &mut self,
        id: u16,
        node: &Node,
        fields: &Json,
        indexed: bool,
    ) -> Result<bool, InitFault> {
        let config = field(fields, "m_value");
        let site = self.site(id, node);
        let value = self.assignment_value(id, node, config, Value::Integer(0))?;
        let Some(value) = value else { return Ok(false) };
        let destination = match script_expr::destination(field(fields, "m_out_Var")) {
            Ok(Some(target)) => target,
            Ok(None) => return Ok(true),
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return Ok(false);
            }
        };
        let target = source_key(id, destination.variable);
        if !destination.path.is_empty() {
            if self
                .machine
                .links
                .get(&target)
                .is_some_and(|links| !links.is_empty())
            {
                self.report(
                    site,
                    Issue::UnsupportedField("nested destination linked storage"),
                );
                return Ok(false);
            }
            if indexed && (!field(fields, "m_index").is_null() || !field(fields, "m_key").is_null())
            {
                self.report(
                    site,
                    Issue::UnsupportedField("combined expression/index destination"),
                );
                return Ok(false);
            }
            let mut path = Vec::new();
            for part in destination.path {
                path.push(match part {
                    script_expr::DestinationPart::Index(config) => {
                        let Some(index) = self.evaluate(id, node, &config, None) else {
                            return Ok(false);
                        };
                        crate::script_destination::Step::Index(script_expr::to_int(&index, 0) as u16)
                    }
                    script_expr::DestinationPart::Field(field) => crate::script_destination::Step::Field(field),
                });
            }
            let mut root = self.machine.value(target, None);
            let mut cost = 0;
            if let Err(error) =
                crate::script_destination::assign(&mut root, &path, value, &mut cost)
            {
                self.report(site, Issue::UnsupportedField(error));
                return Ok(false);
            }
            self.machine.work_left =
                self.machine
                    .work_left
                    .checked_sub(cost)
                    .ok_or(InitFault::WorkBudget {
                        limit: self.machine.max_work,
                        operation: "nested destination storage",
                    })?;
            self.write(target, root)?;
            return Ok(true);
        }
        if indexed && !field(fields, "m_key").is_null() {
            self.report(site, Issue::UnsupportedField("SetVar map key"));
            return Ok(false);
        }
        let index = field(fields, "m_index");
        if indexed && !index.is_null() {
            let index = if index.is_object() {
                let Some(value) = self.evaluate(id, node, index, None) else {
                    return Ok(false);
                };
                Some(script_expr::to_int(&value, 0))
            } else {
                index
                    .as_i64()
                    .or_else(|| index.as_f64().map(|value| value as i64))
                    .or_else(|| index.as_bool().map(i64::from))
                    .or_else(|| index.as_str()?.trim().parse().ok())
            };
            let Some(index) = index else {
                self.report(site, Issue::UnsupportedField("SetVar array index"));
                return Ok(false);
            };
            if let Ok(index) = usize::try_from(index) {
                let mut items = match self.machine.value(target, None) {
                    Value::Array(items) => items,
                    Value::Null => Vec::new(),
                    value => vec![value],
                };
                if index >= usize::from(u16::MAX) {
                    self.report(
                        site,
                        Issue::UnsupportedField("SetVar array exceeds the wire count"),
                    );
                    return Ok(false);
                }
                if index >= items.len() {
                    let extra = index + 1 - items.len();
                    self.machine.work_left =
                        self.machine
                            .work_left
                            .checked_sub(extra)
                            .ok_or(InitFault::WorkBudget {
                                limit: self.machine.max_work,
                                operation: "SetVar array extension",
                            })?;
                    items.resize(index + 1, Value::Null);
                }
                items[index] = value;
                self.write(target, Value::Array(items))?;
                return Ok(true);
            }
        }
        self.write(target, value)?;
        Ok(true)
    }

    pub(in crate::script_init) fn client_pulse(
        &mut self,
        id: u16,
        node: &Node,
        count: u8,
    ) -> StateKind {
        if let Some(slot) = equipped_voice_pulse_slot(self.graph(id), node) {
            let site = self.site(id, node);
            if let Some(Value::Integer(slot)) = self.evaluate(id, node, slot, None) {
                if let Ok(slot) = usize::try_from(slot) {
                    if self.world.queue_equipped_voice(site, slot, &mut |count| {
                        ((u128::from(self.machine.random_u64()) * count as u128) >> 64) as usize
                    }) {
                        return StateKind::ClientPulse {
                            count,
                            fresh_at: None,
                        };
                    }
                }
            }
        }

        let now = self.machine.now_ms;
        let start = self.machine.snapshot.instances[&id].start_ms;
        StateKind::ClientPulse {
            count: count.wrapping_add(1),
            fresh_at: (now / FRAME_MS > start / FRAME_MS).then_some(now),
        }
    }
}
