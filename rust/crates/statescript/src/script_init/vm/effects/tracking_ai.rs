use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn refresh_tracked_targets(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        if field(&node.fields, "m_8DCA77B6").is_null()
            && !field(&node.fields, "m_05BE62DD").is_null()
        {
            let radius = self
                .creation_scalar(
                    key.instance,
                    node,
                    field(&node.fields, "m_radius"),
                    Value::Null,
                )?
                .and_then(pool_number)
                .filter(|radius| *radius > 0.0 && radius.is_finite());
            if let Some(targets) =
                radius.and_then(|radius| self.world.witch_staff_targets(site, radius))
            {
                return self.publish_tracked_targets(key, node, targets);
            }
        }
        let Some(Value::Entity(origin)) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_8DCA77B6"),
            Value::Null,
        )?
        else {
            self.report(site, Issue::UnsupportedField("tracked target origin"));
            return Ok(());
        };
        let Some(Value::Vector(offset)) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_05BE62DD"),
            Value::Vector([0.0; 3]),
        )?
        else {
            self.report(site, Issue::UnsupportedField("tracked target offset"));
            return Ok(());
        };
        let Some(radius) = self
            .creation_scalar(
                key.instance,
                node,
                field(&node.fields, "m_radius"),
                Value::Null,
            )?
            .and_then(pool_number)
            .filter(|radius| *radius >= 0.0 && radius.is_finite())
        else {
            self.report(site, Issue::UnsupportedField("tracked target radius"));
            return Ok(());
        };
        let filter = {
            let primary = field(&node.fields, "m_filter");
            if !primary.is_null() {
                primary
            } else {
                field(&node.fields, "m_3D667CE3")
            }
        };
        let visible = field(&node.fields, "m_32AFE9AA").as_u64() == Some(1);
        let angle_field = field(&node.fields, "m_A30B383E");
        if !angle_field.is_null() {
            let Some(angle) = self
                .creation_scalar(key.instance, node, angle_field, Value::Null)?
                .and_then(pool_number)
                .filter(|angle| (0.0..=360.0).contains(angle))
            else {
                self.report(site, Issue::UnsupportedField("tracked target angle"));
                return Ok(());
            };
            let Some(targets) = self
                .world
                .cone_targets(site, origin, offset, radius, angle, visible, filter)
            else {
                self.report(site, Issue::UnsupportedField("tracked target cone service"));
                return Ok(());
            };
            return self.publish_tracked_targets(key, node, targets);
        }
        let candidates = if visible {
            self.world
                .swept_tracked_targets(site, origin, offset, None, false, radius, true, filter)
                .map(|samples| samples.into_iter().map(|s| s.entity).collect())
                .or_else(|| {
                    self.world
                        .tracked_targets(site, origin, offset, radius, filter)
                })
        } else {
            self.world
                .tracked_targets(site, origin, offset, radius, filter)
        };
        let Some(candidates) = candidates else {
            self.report(site, Issue::UnsupportedField("tracked target service"));
            return Ok(());
        };
        let mut targets = Vec::new();
        for candidate in candidates {
            self.spend("tracked target condition")?;
            if !script_expr::valid_entity(candidate) {
                self.report(site, Issue::UnsupportedField("tracked target identity"));
                return Ok(());
            }
            let condition = field(filter, "m_condition");
            let accepted = if condition.is_null() {
                true
            } else {
                let previous = self
                    .parameters
                    .replace(Arc::new(Variables::from([(8, Value::Entity(candidate))])));
                let value = self.evaluate(key.instance, node, condition, None);
                self.parameters = previous;
                let Some(value) = value else {
                    return Ok(());
                };
                truthy(&value)
            };
            if accepted {
                targets.push(candidate);
            }
        }
        self.publish_tracked_targets(key, node, targets)
    }

    pub(in crate::script_init) fn publish_tracked_targets(
        &mut self,
        key: StateKey,
        node: &Node,
        targets: Vec<u32>,
    ) -> Result<(), InitFault> {
        self.publish_tracked_samples(key, node, targets.into_iter().map(Into::into).collect())
    }

    pub(in crate::script_init) fn publish_tracked_samples(
        &mut self,
        key: StateKey,
        node: &Node,
        samples: Vec<crate::script_init::TrackedTarget>,
    ) -> Result<(), InitFault> {
        if let Some(output) = script_expr::lvalue(field(&node.fields, "m_CEE20F6F"))
            .map_err(|_| InitFault::InvalidRoot(key.instance))?
        {
            let Some(distances) = samples
                .iter()
                .map(|target| {
                    target
                        .surface_distance
                        .filter(|d| d.is_finite() && *d >= 0.0)
                        .map(|distance| Value::Float(f64::from(distance as f32)))
                })
                .collect::<Option<Vec<_>>>()
            else {
                self.report(
                    self.site(key.instance, node),
                    Issue::UnsupportedField("tracked capsule surface distance"),
                );
                return Ok(());
            };
            self.write(source_key(key.instance, output), Value::Array(distances))?;
        }
        let drop_exited = {
            let cfg = field(&node.fields, "m_8CBE558B");
            if cfg.is_null() {
                true
            } else {
                self.evaluate(key.instance, node, cfg, None)
                    .is_none_or(|value| truthy(&value))
            }
        };
        let mut targets: Vec<u32> = if !drop_exited && !self.machine.owner_dead {
            let site = self.site(key.instance, node);
            self.state(key)
                .map(|state| {
                    state
                        .tracked_targets
                        .iter()
                        .copied()
                        .filter(|&entity| self.world.entity_alive(site, entity))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for sample in samples {
            if !targets.contains(&sample.entity) {
                targets.push(sample.entity);
            }
        }
        if let Some(output) = script_expr::lvalue(field(&node.fields, "m_8A2905A0"))
            .map_err(|_| InitFault::InvalidRoot(key.instance))?
        {
            self.write(
                source_key(key.instance, output),
                Value::Array(
                    targets
                        .iter()
                        .map(|target| Value::Entity(*target))
                        .collect(),
                ),
            )?;
        }
        if let Some(output) = script_expr::lvalue(field(&node.fields, "m_1B89EA79"))
            .map_err(|_| InitFault::InvalidRoot(key.instance))?
        {
            self.write(
                source_key(key.instance, output),
                Value::Integer(targets.len() as i64),
            )?;
        }
        self.state_mut(key)
            .expect("tracked target state")
            .tracked_targets = targets;
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(in crate::script_init) fn refresh_deadeye_effects(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        const REAPPLY: u64 = 0x0240_0000_0000_000f;
        let site = self.site(key.instance, node);
        let effect_guid = node.field("m_A76A8CF6.m_A76A8CF6").and_then(asset_guid);
        let target_graph = effect_guid
            .and_then(|guid| self.world.status_script_graph(guid))
            .or_else(|| self.graphs.deadeye_target_graph(REAPPLY));
        let param_id = node
            .field("m_params[0].m_B5051BCE")
            .and_then(asset_guid)
            .and_then(|guid| u32::try_from(guid & 0xffff_ffff).ok())
            .unwrap_or(92);
        let targets_field = field(&node.fields, "m_targets");
        let raw_targets = if !targets_field.is_null() {
            self.evaluate(key.instance, node, targets_field, Some(key))
                .unwrap_or_else(|| stored(&self.machine.snapshot, VarKey::Entity(2551)))
        } else {
            stored(&self.machine.snapshot, VarKey::Entity(2551))
        };
        let selected = match (target_graph, raw_targets) {
            (Some(graph), Value::Array(values)) if self.graphs.graph(graph).is_some() => values
                .into_iter()
                .filter_map(|value| match value {
                    Value::Entity(entity) if self.world.entity_alive(site, entity) => Some(entity),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        self.retain_target_children(key, &selected)?;
        if let Some(target_graph) = target_graph {
            for entity in selected {
                let Some(child) =
                    self.ensure_target_child(key, entity, target_graph, false, None, || {
                        Variables::from([
                            (536, Value::Entity(entity)),
                            (SCRIPT_SOURCE, Value::Entity(site.entity)),
                        ])
                    })?
                else {
                    continue;
                };
                self.machine.queue_entries_from(
                    self.graphs,
                    Some(child),
                    Some(site.entity),
                    REAPPLY,
                    Variables::from([(param_id, Value::Entity(entity))]),
                    self.machine.now_ms,
                )?;
            }
        }
        self.register_tick(key, self.machine.now_ms);
        Ok(())
    }

    pub(in crate::script_init) fn begin_for_code(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        if !matches!(field(&node.fields, "m_DC897C87"), Json::Null)
            && !matches!(field(&node.fields, "m_DC897C87").as_u64(), Some(0 | 1))
        {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("for-code notification channel"),
            );
            return Ok(());
        }
        if !field(&node.fields, "m_values").is_null()
            && !field(&node.fields, "m_values")
                .as_array()
                .is_some_and(|rows| rows.iter().all(Json::is_object))
        {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("for-code value rows"),
            );
            return Ok(());
        }
        self.machine.code_states.push(key);
        self.register_tick(key, self.machine.now_ms);
        self.publish_for_code(key, node)
    }

    pub(in crate::script_init) fn publish_for_code(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let channel = field(&node.fields, "m_DC897C87").as_u64().unwrap_or(1) as usize;
        if channel > 1 {
            return Ok(());
        }
        for row in array_field(&node.fields, "m_values") {
            self.spend("native code value update")?;
            let config = field(row, "m_value");
            if !config.is_null() {
                self.evaluate(key.instance, node, config, None);
            }
            if let Some(identifier) = field(row, "m_identifier")
                .as_str()
                .and_then(parse_guid)
                .filter(|id| *id != 0)
            {
                self.machine.code_pending[channel].push(identifier);
            }
        }
        if channel == 0 {
            self.notify_code(0)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn notify_code(&mut self, channel: usize) -> Result<(), InitFault> {
        let pending = std::mem::take(&mut self.machine.code_pending[channel]);
        let mut selected = Vec::new();
        for identifier in pending {
            for (token, filter) in self.machine.code_observers.clone() {
                self.spend("native code observer selection")?;
                if filter.is_none_or(|filter| filter == identifier) && !selected.contains(&token) {
                    selected.push(token);
                }
            }
        }
        for token in selected {
            self.spend("native code notification")?;
            if !self.world.code_changed(self.machine.snapshot.entity, token) {
                self.report(
                    Site {
                        entity: self.machine.snapshot.entity,
                        instance: 0,
                        graph: 0,
                        node: None,
                    },
                    Issue::UnsupportedField("native code observer"),
                );
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn unregister_for_code(&mut self, key: StateKey) {
        if let Some(index) = self
            .machine
            .code_states
            .iter()
            .position(|registered| *registered == key)
        {
            self.machine.code_states.swap_remove(index);
        }
    }

    pub(in crate::script_init) fn code_value(
        &mut self,
        identifier: u64,
        mut initial: Value,
    ) -> Result<(bool, Value), InitFault> {
        for key in self.machine.code_states.clone() {
            let node = self
                .graph(key.instance)
                .state(usize::from(key.raw))
                .expect("registered code state");
            for row in array_field(&node.fields, "m_values") {
                self.spend("native code value lookup")?;
                if field(row, "m_identifier").as_str().and_then(parse_guid) == Some(identifier) {
                    let config = field(row, "m_value");
                    let failed_base = field(config, "$").as_str() == Some("STU_B40ACFBA")
                        && script_expr::native_fields(config, &["m_52EA7AB9"]);
                    if !config.is_null() && !failed_base {
                        if let Some(value) = self.evaluate(key.instance, node, config, None) {
                            initial = value;
                        }
                    }
                    return Ok((true, initial));
                }
            }
            initial = Value::Null;
        }
        Ok((false, initial))
    }

    pub(in crate::script_init) fn begin_ai_control_override(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let Some(Value::Entity(target)) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_00D49978"),
            Value::Null,
        )?
        else {
            self.report(site, Issue::UnsupportedField("AI control target"));
            return Ok(());
        };
        let priority = field(&node.fields, "m_priority");
        let (priority, prefer_later) = if priority.is_null() {
            (9999.0, false)
        } else {
            match script_expr::stack_priority(priority) {
                Ok(value) => (f64::from(value.level), value.above_equals),
                Err(error) => {
                    self.report(site, Issue::Expression(error));
                    return Ok(());
                }
            }
        };
        let limits = if node.class == "STU_473549CA" {
            let mut limits = [f64::from(std::f32::consts::PI); 2];
            for (index, name) in ["m_49EEBB65", "m_FD4D6C19"].into_iter().enumerate() {
                if !field(&node.fields, name).is_null() {
                    let Some(value) = self.creation_scalar(
                        key.instance,
                        node,
                        field(&node.fields, name),
                        Value::Float(limits[index]),
                    )?
                    else {
                        return Ok(());
                    };
                    limits[index] = script_expr::to_float(&value);
                }
            }
            if limits.iter().any(|value| !value.is_finite()) {
                self.report(site, Issue::UnsupportedField("AI control limits"));
                return Ok(());
            }
            Some(limits)
        } else {
            None
        };
        let record = AiControlOverride {
            target,
            limits,
            priority,
            prefer_later,
        };
        match self.world.ai_control_override(site, record, true) {
            Some(true) => {
                self.state_mut(key).expect("active AI control state").kind =
                    StateKind::AiControlOverride {
                        record: Some(record),
                    }
            }
            Some(false) => (),
            None => self.report(site, Issue::UnsupportedField("AI control component")),
        }
        Ok(())
    }

    pub(in crate::script_init) fn update_ai_control_setting(&mut self, key: StateKey, node: &Node) {
        let id = key.instance;
        let Some(scalar) = self.evaluate(id, node, field(&node.fields, "m_0468C6D4"), Some(key))
        else {
            return;
        };
        let Some(flag) = self.evaluate(id, node, field(&node.fields, "m_D6E83CD4"), Some(key))
        else {
            return;
        };
        let site = self.site(id, node);
        if !self.world.set_ai_control_setting(
            site,
            (script_expr::to_float(&scalar) as f32).max(0.1),
            truthy(&flag),
        ) {
            self.report(
                site,
                Issue::UnsupportedField("AI control setting component"),
            );
        }
    }

    pub(in crate::script_init) fn publish_facing_record(
        &mut self,
        node: &Node,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        if node.declares_facing_claim() {
            self.world.set_facing_claim(site, record, active)
        } else {
            self.world.ai_facing(site, record, active)
        }
    }

    pub(in crate::script_init) fn update_ai_facing(
        &mut self,
        key: StateKey,
        node: &Node,
        previous: Option<AiFacing>,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let authored = node.declares_facing_claim();
        let (target, priority) = if authored {
            (
                site.entity,
                node.facing_claim_priority()
                    .expect("validated facing claim priority"),
            )
        } else if let Some(previous) = previous {
            (previous.target, previous.priority)
        } else {
            let priority = field(&node.fields, "m_priority");
            if !field(&node.fields, "m_baseEntity").is_null()
                || asset_guid(field(priority, "m_priority")) != Some(0x0c40_0000_0000_0003)
                || !field(priority, "m_resourceKey").is_null()
            {
                self.report(site, Issue::UnsupportedField("AI facing options"));
                return Ok(());
            }
            let Some(Value::Entity(target)) =
                self.evaluate(key.instance, node, field(&node.fields, "m_00D49978"), None)
            else {
                self.report(site, Issue::UnsupportedField("AI facing target"));
                return Ok(());
            };
            (
                target,
                script_expr::stack_priority(priority).expect("validated priority asset"),
            )
        };
        let operand = if authored { "direction" } else { "m_7CCD8B4B" };
        let Some(direction) = self.evaluate(key.instance, node, field(&node.fields, operand), None)
        else {
            if authored {
                self.post(key.instance, Event::Abort(key.raw))?;
            }
            return Ok(());
        };
        let direction = match direction {
            Value::Vector(direction) if direction.iter().all(|axis| axis.is_finite()) => direction,
            _ => {
                self.report(
                    site,
                    Issue::UnsupportedField(if authored {
                        "facing claim direction"
                    } else {
                        "AI facing direction"
                    }),
                );
                if authored {
                    self.post(key.instance, Event::Abort(key.raw))?;
                }
                return Ok(());
            }
        };
        let direction = if authored {
            let scale = direction.into_iter().map(f64::abs).fold(0.0, f64::max);
            if scale == 0.0 {
                self.report(site, Issue::UnsupportedField("facing claim direction"));
                self.post(key.instance, Event::Abort(key.raw))?;
                return Ok(());
            }
            let scaled = direction.map(|axis| axis / scale);
            let magnitude = scaled.iter().map(|axis| axis * axis).sum::<f64>().sqrt();
            scaled.map(|axis| axis / magnitude)
        } else {
            direction
        };
        let record = AiFacing {
            target,
            direction,
            priority,
        };
        match self.publish_facing_record(node, site, record, true) {
            Some(true) => {
                self.state_mut(key).expect("active AI facing").kind =
                    StateKind::AiFacing(Some(record));
                self.register_tick(key, self.machine.now_ms);
            }
            Some(false) => self.post(key.instance, Event::Abort(key.raw))?,
            None => {
                self.report(
                    site,
                    Issue::UnsupportedField(if authored {
                        "facing claim component"
                    } else {
                        "AI facing component"
                    }),
                );
                if authored {
                    self.post(key.instance, Event::Abort(key.raw))?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_display_name(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let target = field(&node.fields, "m_14EDDDA7");
        let name = asset_guid(field(&node.fields, "m_overrideName"))
            .filter(|&id| id >> 48 == 0x0de0 && id & 0xffff_ffff_ffff != 0)
            .unwrap_or(0);
        let shape = script_expr::native_shape(target, "STU_B5A0CAF0", None)
            || script_expr::native_shape(target, "STU_DB742151", Some("m_entity"));
        if !shape || asset_guid(field(&node.fields, "m_overrideName")) != Some(name) {
            self.report(
                site,
                Issue::UnsupportedField("display name override options"),
            );
            return Ok(());
        }
        let Some(Value::Entity(entity)) = self.evaluate(key.instance, node, target, None) else {
            self.report(
                site,
                Issue::UnsupportedField("display name override target"),
            );
            return Ok(());
        };
        if !script_expr::valid_entity(entity)
            || self.world.entity_component92(site, entity) == Some(false)
        {
            return Ok(());
        }
        if !self.world.set_display_name(site, entity, name, true) {
            self.report(
                site,
                Issue::UnsupportedField("display name override target"),
            );
            return Ok(());
        }
        self.state_mut(key).expect("active display name").kind = StateKind::DisplayName {
            binding: Some((entity, name)),
        };
        Ok(())
    }

    pub(in crate::script_init) fn begin_ai_weapon_override(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let Some(Value::Entity(target)) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_00D49978"),
            Value::Null,
        )?
        else {
            self.report(site, Issue::UnsupportedField("AI weapon target"));
            return Ok(());
        };
        let Some(slot) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_D66E7D68"),
            Value::Integer(9999),
        )?
        else {
            return Ok(());
        };
        let Some(Value::Asset(identifier)) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_F2810377"),
            Value::Asset(0),
        )?
        else {
            self.report(site, Issue::UnsupportedField("AI weapon identifier"));
            return Ok(());
        };
        let Some(enabled) = self.creation_scalar(
            key.instance,
            node,
            field(&node.fields, "m_F8585ABF"),
            Value::Null,
        )?
        else {
            return Ok(());
        };
        let priority = field(&node.fields, "m_priority");
        let (priority, prefer_later) = if priority.is_null() {
            (9999.0, false)
        } else {
            let priority = match script_expr::stack_priority(priority) {
                Ok(priority) => priority,
                Err(error) => {
                    self.report(site, Issue::Expression(error));
                    return Ok(());
                }
            };
            (f64::from(priority.level), priority.above_equals)
        };
        let record = AiWeaponOverride {
            target,
            slot: script_expr::to_int(&slot, 9999),
            identifier,
            enabled: truthy(&enabled),
            priority,
            prefer_later,
        };
        match self.world.ai_weapon_override(site, record, true) {
            Some(true) => {
                self.state_mut(key).expect("active AI weapon state").kind =
                    StateKind::AiWeaponOverride {
                        record: Some(record),
                    }
            }
            Some(false) => (),
            None => self.report(site, Issue::UnsupportedField("AI weapon control component")),
        }
        Ok(())
    }

    pub(in crate::script_init) fn check_health_capacity(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let target = self.evaluate(key.instance, node, field(&node.fields, "m_FA3ECC43"), None);
        let amount = self
            .evaluate(key.instance, node, field(&node.fields, "m_amount"), None)
            .and_then(pool_number);
        if target != Some(Value::Entity(site.entity))
            || field(&node.fields, "m_7E8B666C").as_u64() != Some(0)
            || !amount.is_some_and(|amount| {
                amount > 0.0
                    && self.world.body_health(site, Some(PoolKind::Health), true) == Some(amount)
            })
        {
            self.report(
                site,
                Issue::UnsupportedField("authored NPC health capacity"),
            );
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_health_pool(
        &mut self,
        key: StateKey,
        node: &Node,
        wave_bonus: bool,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let generic_player = self.world.admits_generic_player_runtime(site);
        let target_field = field(&node.fields, "m_FA3ECC43");
        let target_ok = (generic_player && target_field.is_null())
            || matches!(
                self.evaluate(id, node, target_field, None),
                Some(Value::Entity(target)) if target == site.entity
            );
        if !target_ok {
            if !generic_player {
                self.report(site, Issue::UnsupportedField("health pool target"));
            }
            return Ok(());
        }
        if wave_bonus {
            return self.begin_wave_health(key, node, site);
        }
        let Some(maximum) = self
            .evaluate(id, node, field(&node.fields, "m_amount"), Some(key))
            .and_then(pool_number)
        else {
            if !generic_player {
                self.report(site, Issue::UnsupportedField("health pool capacity"));
            }
            return Ok(());
        };
        if generic_player && (!maximum.is_finite() || maximum <= 0.0) {
            return Ok(());
        }
        if let Some(identifier) = named_temporary_shield(node, key.raw) {
            let instance = &self.machine.snapshot.instances[&id];
            let stacked = instance.parent.is_none() && instance.retire_after_frame.is_some();
            if maximum == 0.0 {
                self.post(id, Event::Finish(key.raw))?;
                return Ok(());
            }
            let Some(pool) = self
                .world
                .add_temporary_shield(site, identifier, maximum, stacked)
            else {
                if !generic_player {
                    self.report(
                        site,
                        Issue::UnsupportedField("temporary shield registration"),
                    );
                }
                return Ok(());
            };
            self.state_mut(key).expect("active temporary shield").kind =
                StateKind::HealthPool { pool: Some(pool) };
            self.register_tick(key, self.machine.now_ms);
            if let Ok(Some(max_var)) = script_expr::lvalue(field(&node.fields, "m_C99FAFDD")) {
                let max_key = source_key(key.instance, max_var);
                let max_val = Value::Float(maximum);
                if !same(&self.machine.value(max_key, None), &max_val) {
                    self.write(max_key, max_val)?;
                }
            }
            return self.publish_health_pool(key, node, maximum);
        }
        let initial = field(&node.fields, "m_BCFDD2E9");
        let current = if initial.is_null() {
            maximum
        } else {
            let Some(current) = self.evaluate(id, node, initial, None).and_then(pool_number) else {
                if !generic_player {
                    self.report(site, Issue::UnsupportedField("health pool initial amount"));
                }
                return Ok(());
            };
            current
        };
        let Some(kind) = pool_kind(field(&node.fields, "m_7E8B666C")) else {
            if !generic_player {
                self.report(site, Issue::UnsupportedField("health pool kind"));
            }
            return Ok(());
        };
        let Some(pool) = self.world.add_health_pool(site, kind, maximum, current) else {
            if !generic_player {
                self.report(site, Issue::UnsupportedField("health pool registration"));
            }
            return Ok(());
        };
        self.state_mut(key).expect("active health pool").kind =
            StateKind::HealthPool { pool: Some(pool) };
        self.register_tick(key, self.machine.now_ms);
        self.publish_health_pool(key, node, current)
    }

    pub(in crate::script_init) fn begin_wave_health(
        &mut self,
        key: StateKey,
        node: &Node,
        site: Site,
    ) -> Result<(), InitFault> {
        const DIFFICULTY: u32 = 9948;
        let amount = field(&node.fields, "m_amount");
        let actual = self.world.entity_variable(GAME_MODE_ENTITY, DIFFICULTY);
        let local = self
            .machine
            .value(VarKey::Instance(key.instance, DIFFICULTY), None);
        let Some(Value::Integer(difficulty @ 0..=3)) = actual else {
            self.report(site, Issue::UnsupportedField("wave health difficulty"));
            return Ok(());
        };
        if Some(local) != actual
            || self
                .world
                .body_health(site, Some(PoolKind::Health), true)
                .is_none_or(|health| health <= 0.0)
        {
            self.report(
                site,
                Issue::UnsupportedField("wave health difficulty or base health"),
            );
            return Ok(());
        }
        let table = array_field(field(amount, "m_814F8EC3"), "m_configVars");
        let Some(amount) = self
            .evaluate(key.instance, node, &table[difficulty as usize], None)
            .and_then(pool_number)
        else {
            self.report(site, Issue::UnsupportedField("wave health amount"));
            return Ok(());
        };
        if amount == 0.0 && difficulty == 0 {
            return Ok(());
        }
        if amount <= 0.0 {
            self.report(site, Issue::UnsupportedField("wave health amount"));
            return Ok(());
        }
        let Some(pool) = self.world.add_wave_health(site, amount) else {
            self.report(site, Issue::UnsupportedField("wave health registration"));
            return Ok(());
        };
        if let Some(pool) = pool {
            self.state_mut(key).expect("active wave health pool").kind =
                StateKind::HealthPool { pool: Some(pool) };
            self.publish_health_totals(site)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn publish_health_pool(
        &mut self,
        key: StateKey,
        node: &Node,
        current: f64,
    ) -> Result<(), InitFault> {
        if let Ok(Some(output)) = script_expr::lvalue(field(&node.fields, "m_CEAB19E8")) {
            let output = source_key(key.instance, output);
            let current = Value::Float(current);
            if !same(&self.machine.value(output, None), &current) {
                self.write(output, current)?;
            }
        }
        self.publish_health_totals(self.site(key.instance, node))
    }

    pub(in crate::script_init) fn publish_health_totals(
        &mut self,
        site: Site,
    ) -> Result<(), InitFault> {
        for (variable, maximum) in [
            (OWNER_HEALTH, false),
            (HUD_HEALTH, false),
            (HUD_MAX_HEALTH, true),
        ] {
            if let Some(amount) = self.world.body_health(site, None, maximum) {
                let key = VarKey::Entity(variable);
                let value = Value::Float(amount);
                if !same(&self.machine.value(key, None), &value) {
                    self.write(key, value)?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn rejects_stack_value(
        &mut self,
        key: StateKey,
        node: &Node,
        value: &Value,
    ) -> bool {
        if node.declares_stack_claim() && matches!(value, Value::Map(_) | Value::IdentifierMap(_)) {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("map-valued stack claim"),
            );
            true
        } else {
            false
        }
    }

    pub(in crate::script_init) fn begin_stack(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(value) = self.evaluate(
            id,
            node,
            node.stack_value().unwrap_or(&Json::Null),
            Some(key),
        ) else {
            return Ok(());
        };
        if self.rejects_stack_value(key, node, &value) {
            return Ok(());
        }
        let (variable, priority) = if let Some((variable, priority, duration)) = node.stack_claim()
        {
            if let Some(frames) = duration {
                // The top subgraph can synchronously end its owner.
                self.post_after(
                    id,
                    u64::from(frames.get()) * FRAME_MS,
                    Event::Finish(key.raw),
                )?;
            }
            (variable, priority)
        } else {
            let variable = match script_expr::lvalue(field(&node.fields, "m_out_Var")) {
                Ok(Some(variable)) => variable,
                Ok(None) => return Ok(()),
                Err(error) => {
                    self.report(self.site(id, node), Issue::Expression(error));
                    return Ok(());
                }
            };
            let priority = match script_expr::stack_priority(field(&node.fields, "m_priority")) {
                Ok(priority) => priority,
                Err(error) => {
                    self.report(self.site(id, node), Issue::Expression(error));
                    return Ok(());
                }
            };
            (variable, priority)
        };
        let target = source_key(id, variable);
        self.state_mut(key).expect("active stack").linked_variable = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority,
                output: LinkValue::Fixed(value),
                stack: true,
            },
            depth,
        )
    }
}
