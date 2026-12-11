use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn refresh_movement_modifier(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        if let Some((factor, _)) = node.movement_scale() {
            self.spend("movement modifier")?;
            self.machine.movement_modifiers.insert(
                ModifierKey {
                    instance: id,
                    state: key.raw,
                    slot: 0,
                },
                Modifier {
                    index: SPEED_SLOT,
                    operation: Operation::Multiply,
                    value: narrow(factor),
                    priority: 0.0,
                },
            );
            return Ok(());
        }
        let mut modifiers = BTreeMap::new();
        let mut directions = BTreeMap::new();
        for (slot, config) in array_field(&node.fields, "m_BC5E91CF").iter().enumerate() {
            self.spend("movement modifier")?;
            let shape = config.get("$").and_then(Json::as_str);
            let (operation, default) = match shape {
                Some("STU_4CB0950F") => (Operation::Add, 0.0),
                Some("STU_D8CC6B10") => (Operation::Multiply, 1.0),
                Some("STU_56DEE1BB") => (Operation::Set, 0.0),
                Some("STU_C61711C8") => (Operation::Minimum, f64::from(f32::MAX)),
                Some("STU_F197CFBF") => (Operation::Maximum, f64::from(f32::MIN_POSITIVE)),
                Some("STU_09F9B1FE")
                    if self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
                {
                    if let Some(value) =
                        self.evaluate(id, node, field(config, "m_9B7A63EA"), Some(key))
                    {
                        let mode = config.get("m_CFEC5F76").and_then(Json::as_u64).unwrap_or(0);
                        if mode == 2 {
                            if let Value::Vector([vx, vy, vz]) = value {
                                if vx.is_finite() && vy.is_finite() && vz.is_finite() {
                                    let priority = self
                                        .movement_number(
                                            key,
                                            node,
                                            field(config, "m_priority"),
                                            0.0,
                                        )
                                        .unwrap_or(0.0);
                                    directions.insert(
                                        ModifierKey {
                                            instance: id,
                                            state: key.raw,
                                            slot,
                                        },
                                        DirectionModifier {
                                            operation: Operation::Set,
                                            value: [vx as f32, vy as f32, vz as f32],
                                            priority,
                                        },
                                    );
                                }
                                continue;
                            }
                        }
                        let op = match (mode, value) {
                            (0, Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => {
                                Some(VelocityOp::SetVector(v))
                            }
                            (0, val @ (Value::Float(_) | Value::Integer(_))) => {
                                let speed = script_expr::to_float(&val);
                                if speed.is_finite() {
                                    Some(if speed == 0.0 {
                                        VelocityOp::SetVector([0.0; 3])
                                    } else {
                                        VelocityOp::SetSpeed {
                                            axis: VelocityAxis::All,
                                            value: speed,
                                        }
                                    })
                                } else {
                                    None
                                }
                            }
                            (1, Value::Vector([vx, _, vz])) if vx.is_finite() && vz.is_finite() => {
                                Some(VelocityOp::SetHorizontalVector([vx, vz]))
                            }
                            (1, val @ (Value::Float(_) | Value::Integer(_))) => {
                                let speed = script_expr::to_float(&val);
                                if speed.is_finite() {
                                    Some(if speed == 0.0 {
                                        VelocityOp::SetHorizontalVector([0.0, 0.0])
                                    } else {
                                        VelocityOp::SetSpeed {
                                            axis: VelocityAxis::Horizontal,
                                            value: speed,
                                        }
                                    })
                                } else {
                                    None
                                }
                            }
                            (2, val @ (Value::Float(_) | Value::Integer(_))) => {
                                let speed = script_expr::to_float(&val);
                                speed.is_finite().then_some(VelocityOp::SetSpeed {
                                    axis: VelocityAxis::Vertical,
                                    value: speed,
                                })
                            }
                            _ => None,
                        };
                        if let Some(op) = op {
                            self.world.apply_velocity_ops(
                                self.site(id, node),
                                self.machine.frame,
                                &[op],
                            );
                        }
                    }
                    continue;
                }
                Some("STU_ED2B22BD")
                    if self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
                {
                    if let Some(component) = config.get("m_9B7A63EA").filter(|c| {
                        c.get("$").and_then(Json::as_str) == Some("STUCharacterMoverComponent")
                    }) {
                        // Retail full-form override (e.g. Wrecking Ball Roll `1203:STU_316CFEF2_1`):
                        // swap the entire MoverSettings profile while this state is active instead
                        // of approximating with partial ratios.
                        if let Some(profile) =
                            crate::script_modifiers::MoverProfile::from_stu_component(component)
                        {
                            self.machine.mover_overrides.insert(key, profile);
                            continue;
                        }
                        let priority = self
                            .movement_number(key, node, field(config, "m_priority"), 0.0)
                            .unwrap_or(0.0);
                        let base_slot = 1000usize.saturating_add(slot.saturating_mul(8));
                        let mut push = |sub: usize, index: u8, operation: Operation, value: f64| {
                            if value.is_finite() {
                                modifiers.insert(
                                    ModifierKey {
                                        instance: id,
                                        state: key.raw,
                                        slot: base_slot + sub,
                                    },
                                    Modifier {
                                        index,
                                        operation,
                                        value: narrow(value),
                                        priority,
                                    },
                                );
                            }
                        };
                        if let Some(v) = component
                            .get("m_CFD3E635")
                            .or_else(|| component.get("m_19452F15"))
                            .and_then(Json::as_f64)
                        {
                            if v.is_finite() && v > 0.0 && (v - 5.5).abs() > 1e-4 {
                                push(0, SPEED_SLOT, Operation::Multiply, v / 5.5);
                            }
                        }
                        if let Some(v) = component.get("m_DAA0618B").and_then(Json::as_f64) {
                            if v.is_finite() && v >= 0.0 && (v - 35.0).abs() > 1e-4 {
                                push(1, 1, Operation::Multiply, v / 35.0);
                            }
                        }
                        if let Some(v) = component.get("m_E631BA84").and_then(Json::as_f64) {
                            if v.is_finite() && v >= 0.0 && (v - 3.5).abs() > 1e-4 {
                                push(2, 2, Operation::Multiply, v / 3.5);
                            }
                        }
                        if let Some(v) = component.get("m_EC289987").and_then(Json::as_f64) {
                            if v.is_finite() && v >= 0.0 && (v - 6.0).abs() > 1e-4 {
                                push(3, 10, Operation::Set, v);
                            }
                        }
                        if let Some(v) = component.get("m_C2C40969").and_then(Json::as_f64) {
                            if v.is_finite() && (v - 1.75).abs() > 1e-4 {
                                push(4, 11, Operation::Multiply, v / 1.75);
                            }
                        }
                        if let Some(v) = component.get("m_1FF06061").and_then(Json::as_f64) {
                            if v == 0.0 {
                                push(5, 22, Operation::Set, 0.0);
                            }
                        }
                    }
                    continue;
                }
                _ => {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("movement modifier operation"),
                    );
                    continue;
                }
            };
            let index_field = config.get("m_A9561CA0");
            let Some(index) = (if index_field.is_none_or(Json::is_null) {
                Some(SPEED_SLOT)
            } else {
                index_field
                    .and_then(Json::as_u64)
                    .and_then(|value| u8::try_from(value).ok())
            }) else {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("movement modifier index"),
                );
                continue;
            };
            let Some(value) = self.movement_number(key, node, field(config, "m_9B7A63EA"), default)
            else {
                continue;
            };
            let Some(priority) = self.movement_number(key, node, field(config, "m_priority"), 0.0)
            else {
                continue;
            };
            modifiers.insert(
                ModifierKey {
                    instance: id,
                    state: key.raw,
                    slot,
                },
                Modifier {
                    index,
                    operation,
                    value,
                    priority,
                },
            );
        }
        self.machine
            .movement_modifiers
            .retain(|entry, _| entry.instance != id || entry.state != key.raw);
        self.machine.movement_modifiers.extend(modifiers);
        self.machine
            .direction_modifiers
            .retain(|entry, _| entry.instance != id || entry.state != key.raw);
        self.machine.direction_modifiers.extend(directions);
        Ok(())
    }

    pub(in crate::script_init) fn movement_number(
        &mut self,
        key: StateKey,
        node: &Node,
        config: &Json,
        default: f64,
    ) -> Option<f64> {
        if config.is_null() {
            return Some(default);
        }
        let value = self.evaluate(key.instance, node, config, Some(key))?;
        Some(match value {
            Value::Null => 0.0,
            Value::Bool(_) | Value::Integer(_) | Value::Float(_) => {
                f64::from(script_expr::to_float(&value) as f32)
            }
            _ => default,
        })
    }

    pub(in crate::script_init) fn register_tick(&mut self, key: StateKey, start_ms: u64) {
        self.machine
            .ticking
            .entry(key.instance)
            .or_default()
            .entry(key.raw)
            .or_insert(start_ms);
    }

    pub(in crate::script_init) fn begin_shockwave(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let immediate = self
            .evaluate(key.instance, node, field(&node.fields, "m_3418CEA4"), None)
            .is_some_and(|value| truthy(&value));
        let has_target = script_expr::lvalue(field(&node.fields, "m_8A2905A0"))
            .ok()
            .flatten()
            .is_some();
        if has_target
            && !immediate
            && node
                .fields
                .get("m_04F3240D")
                .and_then(|v| v.get("m_value"))
                .and_then(|v| v.as_i64())
                == Some(1)
            && !field(&node.fields, "m_05BE62DD").is_null()
            && !field(&node.fields, "m_D59188D5").is_null()
        {
            return self.begin_ground_wave(key, node);
        }
        if has_target
            && field(&node.fields, "m_04F3240D").is_null()
            && immediate
            && self.collect_shockwave(key, node, 0.0)?
        {
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::Shockwave { managed: true };
            }
            self.register_tick(key, self.machine.now_ms);
        } else if self.world.admits_generic_player_runtime(site) {
            self.post(key.instance, Event::Finish(key.raw))?;
        } else {
            self.report(site, Issue::UnsupportedField("shockwave service"));
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_ground_wave(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        use crate::script_expr::EvalError;
        use crate::script_init::GroundWave;

        let site = self.site(key.instance, node);
        let fields = &node.fields;
        let get_profile = |field: &str| {
            fields[field]["m_C1903771"]
                .get("m_C1903771")
                .and_then(asset_guid)
        };
        if fields["m_04F3240D"]["m_value"] != 1
            || get_profile("m_3D667CE3") != Some(0x0690_0000_0000_002d)
            || get_profile("m_9A8CA980") != Some(0x0690_0000_0000_012d)
            || fields["m_filter"]["m_4EA686DB"] != 20
            || fields["m_filter"]["m_84065FD1"] != 64
            || fields["m_filter"]["m_89831602"] != 1
            || fields["m_filter"]["m_condition"].is_null()
        {
            self.report(
                site,
                Issue::UnsupportedField("ground wave collision profile"),
            );
            return Ok(());
        }
        let wave = self.with_instance_context(site, None, |context| {
            let mut vector = |name| match script_expr::evaluate(&fields[name], context)? {
                Value::Vector(xyz) if xyz.into_iter().all(f64::is_finite) => Ok(xyz),
                _ => Err(EvalError::MalformedConfig("ground wave position")),
            };
            let centre = vector("m_05BE62DD")?;
            let sight_origin = vector("m_D59188D5")?;
            let mut scalar = |name| {
                pool_number(script_expr::evaluate(&fields[name], context)?)
                    .filter(|v| v.is_finite())
                    .ok_or(EvalError::MalformedConfig("ground wave scalar"))
            };
            let wave = GroundWave {
                centre,
                sight_origin,
                yaw: scalar("m_D45E22FA")?,
                aperture: scalar("m_A30B383E")?,
                distance: scalar("m_6A79BD98")?,
                speed: scalar("m_speed")?,
                max_rise: scalar("m_E81B2985")?,
                max_drop: scalar("m_FF3B7DF2")?,
                ground_range: scalar("m_525E5A40")?,
            };
            if wave.speed <= 0.0
                || wave.distance <= 0.0
                || !(0.0..=360.0).contains(&wave.aperture)
                || [wave.max_rise, wave.max_drop, wave.ground_range]
                    .into_iter()
                    .any(|v| v < 0.0)
            {
                return Err(EvalError::MalformedConfig("ground wave bounds"));
            }
            Ok(wave)
        });
        match wave {
            Ok(wave) => self.state_mut(key).expect("wave state").ground_wave = Some(Box::new(wave)),
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return Ok(());
            }
        }
        if self.collect_shockwave(key, node, 0.0)? {
            self.state_mut(key).expect("wave state").kind = StateKind::Shockwave { managed: true };
            self.register_tick(key, self.machine.now_ms);
        } else {
            self.report(site, Issue::UnsupportedField("ground wave room sample"));
        }
        Ok(())
    }

    pub(in crate::script_init) fn collect_shockwave(
        &mut self,
        key: StateKey,
        node: &Node,
        reach: f64,
    ) -> Result<bool, InitFault> {
        let site = self.site(key.instance, node);
        let Some(target) = script_expr::lvalue(field(&node.fields, "m_8A2905A0"))
            .ok()
            .flatten()
        else {
            return Ok(false);
        };
        let wave = self
            .state(key)
            .and_then(|state| state.ground_wave.as_deref())
            .copied();
        let bodies = if let Some(wave) = wave {
            let Some(candidates) = self.world.ground_wave_targets(site, &wave, reach) else {
                return Ok(false);
            };
            let mut accepted = Vec::new();
            for candidate in candidates {
                self.spend("ground wave candidate")?;
                let previous = self
                    .parameters
                    .replace(Arc::new(Variables::from([(8, Value::Entity(candidate))])));
                let condition = self.evaluate(
                    key.instance,
                    node,
                    &node.fields["m_filter"]["m_condition"],
                    None,
                );
                self.parameters = previous;
                let Some(condition) = condition else {
                    return Ok(false);
                };
                if truthy(&condition) {
                    accepted.push(candidate);
                }
            }
            accepted
        } else {
            let Some(candidates) = self.world.shockwave_targets(site, reach) else {
                return Ok(false);
            };
            candidates
        };
        let var_key = source_key(key.instance, target);
        let mut items = match self.machine.value(var_key, None) {
            Value::Array(items) => items,
            _ => Vec::new(),
        };
        let mut seen: std::collections::HashSet<u32> = items
            .iter()
            .filter_map(|item| match *item {
                Value::Entity(id) if id != 0 => Some(id),
                _ => None,
            })
            .collect();
        let before = items.len();
        for body in bodies {
            if body != 0 && seen.insert(body) {
                items.push(Value::Entity(body));
            }
        }
        if items.len() != before {
            self.write(var_key, Value::Array(items))?;
        }
        Ok(true)
    }

    pub(in crate::script_init) fn tick_shockwave(
        &mut self,
        key: StateKey,
    ) -> Result<(), InitFault> {
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("shockwave state");
        if let Some(state) = self.state(key) {
            if let Some(wave) = state.ground_wave.as_deref() {
                let elapsed = self.machine.now_ms.saturating_sub(state.start_ms);
                let reach = wave.reach(elapsed);
                let finished = reach >= wave.distance;
                if !self.collect_shockwave(key, node, reach)? {
                    self.report(
                        self.site(key.instance, node),
                        Issue::UnsupportedField("ground wave room sample"),
                    );
                    return Ok(());
                }
                if finished {
                    self.post(key.instance, Event::Finish(key.raw))?;
                }
                return Ok(());
            }
        }
        let reach = self
            .evaluate(key.instance, node, field(&node.fields, "m_6A79BD98"), None)
            .and_then(|value| match value {
                Value::Bool(_) | Value::Integer(_) | Value::Float(_) => {
                    let f = script_expr::to_float(&value);
                    Some(if f.is_finite() { f.max(0.0) } else { 0.0 })
                }
                _ => None,
            })
            .unwrap_or(0.0);
        if !self.collect_shockwave(key, node, reach)? {
            let site = self.site(key.instance, node);
            self.report(site, Issue::UnsupportedField("shockwave service"));
        }
        self.post(key.instance, Event::Finish(key.raw))
    }

    pub(in crate::script_init) fn begin_placement_selector(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let generic = self.world.admits_generic_player_runtime(site);
        let enabled = if generic {
            let toggle = field(&node.fields, "m_A6BB0869");
            toggle.is_null()
                || self
                    .evaluate(key.instance, node, toggle, None)
                    .is_none_or(|value| truthy(&value))
        } else {
            !field(&node.fields, "m_B02B1FD7").is_null()
                && self
                    .evaluate(key.instance, node, field(&node.fields, "m_A6BB0869"), None)
                    .is_some_and(|value| truthy(&value))
        };
        if enabled {
            self.register_tick(key, self.machine.now_ms);
        }
        Ok(())
    }

    pub(in crate::script_init) fn tick_placement_selector(
        &mut self,
        key: StateKey,
    ) -> Result<(), InitFault> {
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("placement selector state");
        let site = self.site(key.instance, node);
        let generic = self.world.admits_generic_player_runtime(site);
        let sampled = matches!(
            self.state(key).map(|state| state.kind),
            Some(StateKind::PlacementSelector { sampled: true, .. })
        );
        let frame_ms = crate::script_runtime::FRAME_MS;
        let at_frame_end = self.machine.now_ms % frame_ms == frame_ms - 1;
        let ready_field = field(&node.fields, "m_B02B1FD7");
        let ready = if generic && ready_field.is_null() {
            true
        } else {
            self.evaluate(key.instance, node, ready_field, None)
                .is_some_and(|value| truthy(&value))
        };
        if (sampled && !at_frame_end) || !ready {
            return Ok(());
        }
        if let Some(StateKind::PlacementSelector { sampled, .. }) =
            self.state_mut(key).map(|state| &mut state.kind)
        {
            *sampled = true;
        }
        self.sample_placement_selector(key, node, site)?;
        Ok(())
    }

    pub(in crate::script_init) fn sample_placement_selector(
        &mut self,
        key: StateKey,
        node: &Node,
        site: Site,
    ) -> Result<Option<bool>, InitFault> {
        let point = match self.world.select_landing(site) {
            crate::script_init::LandingSelection::Unhandled => {
                self.report(site, Issue::UnsupportedField("landing selection"));
                return Ok(None);
            }
            crate::script_init::LandingSelection::Invalid => None,
            crate::script_init::LandingSelection::Point(point) => Some(point),
        };
        if let Some(point) = point {
            for field_name in ["m_2FECD1E3", "m_1549F0F9"] {
                if let Some(target) = script_expr::lvalue(field(&node.fields, field_name))
                    .ok()
                    .flatten()
                {
                    self.write(source_key(key.instance, target), Value::Entity(0))?;
                }
            }
            if let Some(target) = script_expr::lvalue(field(&node.fields, "m_30710B76"))
                .ok()
                .flatten()
            {
                self.write(source_key(key.instance, target), Value::Vector(point))?;
            }
        }
        if let Some(target) = script_expr::lvalue(field(&node.fields, "m_C3240FFC"))
            .ok()
            .flatten()
        {
            self.write(
                source_key(key.instance, target),
                Value::Bool(point.is_some()),
            )?;
        }
        if point.is_some() {
            self.post(key.instance, Event::CheckTransitions(key.raw))?;
        }
        Ok(Some(point.is_some()))
    }

    pub(in crate::script_init) fn confirm_placement_selector(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let Some(valid) = self.sample_placement_selector(key, node, site)? else {
            return Ok(());
        };
        if let Some(StateKind::PlacementSelector { confirmed, .. }) =
            self.state_mut(key).map(|state| &mut state.kind)
        {
            *confirmed = valid;
        }
        self.follow(
            key.instance,
            node,
            if valid { "m_F6955E81" } else { "m_425337C6" },
            Some(key),
            depth,
        )?;
        if valid {
            self.confirm_placement_probe(key, node, site)?;
        }
        Ok(())
    }

    /// In 104319 a confirmed placement is reported by the shared placement probe
    /// (`0x1DD3`, graph `0x185D` node 52), which sends `0x0BFE` to its creator with
    /// the placement point (`0x4E7`) and facing (`0x6F`). The probe entity is not
    /// created here, so deliver its confirmation to graphs that listen for it.
    fn confirm_placement_probe(
        &mut self,
        key: StateKey,
        node: &Node,
        site: Site,
    ) -> Result<(), InitFault> {
        const PLACEMENT_CONFIRMED: u64 = 0x0240_0000_0000_0bfe;
        const POINT: u32 = 0x04e7;
        const FACING: u32 = 0x006f;
        let listens = self.graph(key.instance).nodes.iter().any(|entry| {
            entry.class == "STUStatescriptEntryGameMessage"
                && entry.game_message_id() == Some(PLACEMENT_CONFIRMED)
        });
        if !listens {
            return Ok(());
        }
        let Some(Value::Vector(point)) = script_expr::lvalue(field(&node.fields, "m_30710B76"))
            .ok()
            .flatten()
            .map(|target| self.machine.value(source_key(key.instance, target), None))
        else {
            return Ok(());
        };
        let origin = self.world.position(site.entity).unwrap_or(point);
        let (dx, dz) = (point[0] - origin[0], point[2] - origin[2]);
        let length = dx.hypot(dz);
        let facing = if length > 1e-6 {
            [dx / length, 0.0, dz / length]
        } else {
            self.world
                .forward(site.entity)
                .map(|f| {
                    let l = f[0].hypot(f[2]);
                    if l > 1e-6 {
                        [f[0] / l, 0.0, f[2] / l]
                    } else {
                        [0.0, 0.0, 1.0]
                    }
                })
                .unwrap_or([0.0, 0.0, 1.0])
        };
        let mut parameters = crate::script_wire::Variables::new();
        parameters.insert(POINT, Value::Vector(point));
        parameters.insert(FACING, Value::Vector(facing));
        self.machine.queue_local_game_message(
            self.graphs,
            PLACEMENT_CONFIRMED,
            parameters,
            Default::default(),
        )?;
        Ok(())
    }

    pub(in crate::script_init) fn begin_move_to(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        if node.class == "STU_194D744E" {
            let site = self.site(key.instance, node);
            let destination =
                self.evaluate(key.instance, node, field(&node.fields, "m_BD2A95EE"), None);
            if let (Some(Value::Vector(destination)), Some(speed)) =
                (destination, self.world.ai_walk_speed(site))
            {
                self.set_move_request(key, destination, speed);
            }
            return Ok(());
        }
        let site = self.site(key.instance, node);
        let generic_player = self.world.admits_generic_player_runtime(site);
        let speed_config = field(&node.fields, "m_speed");
        let duration_config = field(&node.fields, "m_5BEFF040");
        if (speed_config.is_null() && duration_config.is_null())
            || (!generic_player && field(&node.fields, "m_B060F688").as_u64() != Some(0))
        {
            return Ok(());
        }
        self.register_tick(key, self.machine.now_ms);
        self.refresh_world_move_to(key, node)
    }

    pub(in crate::script_init) fn refresh_world_move_to(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        // native 104319 registration 158D49B binds 5BEFF040 to +150;
        // D3404F derives target speed as distance / duration.
        let duration_config = field(&node.fields, "m_5BEFF040");
        let duration = if duration_config.is_null() {
            None
        } else {
            self.evaluate(key.instance, node, duration_config, None)
                .and_then(pool_number)
                .filter(|seconds| seconds.is_finite() && *seconds > 1e-6)
        };
        let tracking = self
            .evaluate(key.instance, node, field(&node.fields, "m_84D349FB"), None)
            .is_some_and(|value| script_expr::truthy(&value));
        if duration.is_some()
            && !tracking
            && self
                .state(key)
                .is_some_and(|state| state.move_request().is_some())
        {
            // D31180 latches the initial controller when 84D349FB is false.
            return Ok(());
        }
        // an unavailable operand must not keep driving the previous request.
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::MoveTo { movement: None };
        }
        let speed_config = field(&node.fields, "m_speed");
        let bone_config = field(&node.fields, "m_destinationBone");
        let bone = if bone_config.is_null() {
            0
        } else {
            match self.evaluate(key.instance, node, bone_config, None) {
                // A static map hit clears its attachment output with a null asset.
                None
                | Some(Value::Null | Value::Integer(0) | Value::Float(0.0) | Value::Asset(0)) => 0,
                Some(Value::Asset(bone)) => bone,
                _ => return Ok(()),
            }
        };
        let entity_config = field(&node.fields, "m_destinationEntity");
        let entity = if entity_config.is_null() {
            None
        } else {
            match self.evaluate(key.instance, node, entity_config, None) {
                Some(Value::Entity(0)) => None,
                Some(Value::Entity(entity))
                    if script_expr::valid_entity(entity)
                        && self
                            .world
                            .admits_generic_player_runtime(self.site(key.instance, node)) =>
                {
                    Some(entity)
                }
                _ => return Ok(()),
            }
        };
        let vector_config = field(&node.fields, "m_865F3D01");
        let point = if vector_config.is_null() && entity.is_some() {
            [0.0; 3]
        } else if let Some(Value::Vector(point)) =
            self.evaluate(key.instance, node, vector_config, None)
        {
            point
        } else {
            return Ok(());
        };
        let destination = match entity {
            Some(actor) => {
                let Some(point) = self.world.body_bone_point(actor, bone, point) else {
                    return Ok(());
                };
                point
            }
            None if bone == 0 => point,
            None => return Ok(()),
        };
        let speed = if let Some(seconds) = duration {
            let site = self.site(key.instance, node);
            let Some(position) = self.world.position(site.entity) else {
                return Ok(());
            };
            let distance = destination
                .into_iter()
                .zip(position)
                .map(|(target, current)| (target - current).powi(2))
                .sum::<f64>()
                .sqrt();
            // D3404F divides f32 distance by authored f32 duration with divss.
            f64::from((distance as f32) / (seconds as f32))
        } else {
            match self.evaluate(key.instance, node, speed_config, None) {
                Some(Value::Integer(n)) => n as f64,
                Some(Value::Float(f)) => f,
                _ => return Ok(()),
            }
        };
        self.set_move_request(key, destination, speed);
        Ok(())
    }

    pub(in crate::script_init) fn set_move_request(
        &mut self,
        key: StateKey,
        destination: [f64; 3],
        speed: f64,
    ) {
        let max_axis = MAX_MOVEMENT_AXIS;
        if speed > 0.0
            && speed <= max_axis
            && destination
                .iter()
                .all(|&axis| (-max_axis..=max_axis).contains(&axis))
        {
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::MoveTo {
                    movement: Some((destination, speed)),
                };
            }
        }
    }

    #[inline(never)]
    pub(in crate::script_init) fn run_create_entity(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) -> Result<(), InitFault> {
        let site = self.site(id, node);
        let mut spawned = Value::Null;
        if let Some(Value::Asset(definition)) =
            self.evaluate(id, node, field(&node.fields, "m_entityDefinition"), caller)
        {
            if definition >> 48 == 0x0400 && definition & 0x0000_ffff_ffff_ffff != 0 {
                let Some(pet_owner) = self.authored_pet_owner(id, node)? else {
                    return Ok(());
                };
                let attach =
                    match self.evaluate(id, node, field(&node.fields, "m_AA26E7DD"), caller) {
                        Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                            Some(entity)
                        }
                        _ => None,
                    };
                let position =
                    match self.evaluate(id, node, field(&node.fields, "m_position"), caller) {
                        Some(Value::Vector(pos)) if pos.iter().all(|c| c.is_finite()) => Some(pos),
                        Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                            self.world.position(entity)
                        }
                        _ => None,
                    };
                let bone_attached = !field(&node.fields, "m_888BCD8B").is_null();
                let possessable = matches!(
                    self.evaluate(id, node, field(&node.fields, "m_E5312022"), caller),
                    Some(Value::Bool(true)) | Some(Value::Integer(1))
                );
                if let Some(pet_id) = self.world.spawn_pet(
                    site,
                    crate::script_init::PetSpawn {
                        pet_owner,
                        definition,
                        attach,
                        position,
                        bone_attached,
                        possessable,
                    },
                ) {
                    spawned = Value::Entity(pet_id);
                }
            }
        }
        if let Ok(Some(output)) = script_expr::lvalue(field(&node.fields, "m_B3019338")) {
            let target = source_key(id, output);
            if spawned != Value::Null || stored(&self.machine.snapshot, target) == Value::Null {
                self.write(target, spawned)?;
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn refresh_filter_array(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let Ok(Some(output)) = script_expr::lvalue(field(&node.fields, "m_F2805C84")) else {
            return Ok(());
        };
        let source = self
            .evaluate(id, node, field(&node.fields, "m_814F8EC3"), Some(key))
            .unwrap_or(Value::Null);
        let items = match source {
            Value::Array(items) => items,
            Value::Null => Vec::new(),
            other => vec![other],
        };
        let filter = {
            let primary = field(&node.fields, "m_filter");
            if !primary.is_null() {
                primary
            } else {
                field(&node.fields, "m_3D667CE3")
            }
        };
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let own_team = self.world.entity_team(site, site.entity);
        let mut filtered = Vec::with_capacity(items.len());
        for item in items {
            let keep = match item {
                Value::Entity(entity) if script_expr::valid_entity(entity) => {
                    if !self.world.entity_alive(site, entity) {
                        false
                    } else {
                        let target_team = self.world.entity_team(site, entity);
                        match (team_mode, hostile_flag) {
                            (1, 0) => own_team.is_some() && target_team == own_team,
                            (2, _) | (_, 1) => own_team.is_none() || target_team != own_team,
                            _ => true,
                        }
                    }
                }
                Value::Entity(_) | Value::Null => false,
                _ => true,
            };
            if keep {
                filtered.push(item);
            }
        }
        let target_key = source_key(id, output);
        let result = Value::Array(filtered);
        if !same(&self.machine.value(target_key, None), &result) {
            self.write(target_key, result)?;
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn begin_combat_mod(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let stat = asset_guid(field(&node.fields, "m_60703B1E")).unwrap_or(0);
        let multiplicative = field(&node.fields, "m_41B10FF2").as_u64() == Some(1);
        let mut value = self
            .evaluate(id, node, field(&node.fields, "m_50530EAB"), None)
            .and_then(pool_number)
            .filter(|v| v.is_finite())
            .unwrap_or(if multiplicative { 1.0 } else { 0.0 });
        if multiplicative
            && value == 0.0
            && field(&node.fields, "m_50530EAB")
                .get("$")
                .and_then(Json::as_str)
                == Some("STUConfigVarExpression")
        {
            // Custom-game damage/healing multipliers evaluate `var * ruleset[...]`.
            // Unset ruleset scalars default to 1.0 rather than zeroing all combat
            // damage and healing.
            value = 1.0;
        }
        let cc_immune = self
            .evaluate(id, node, field(&node.fields, "m_941C56C2"), None)
            .is_some_and(|v| truthy(&v));
        if self.world.set_combat_mod(
            site,
            Some(crate::script_init::CombatModEntry {
                stat,
                multiplicative,
                value,
                cc_immune,
            }),
        ) {
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::CombatModFilter { registered: true };
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn begin_deflect(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let reflect = field(&node.fields, "m_82DA44E0").as_u64() == Some(1);
        let half_angle_deg = self
            .evaluate(id, node, field(&node.fields, "m_025D0C39"), None)
            .and_then(pool_number)
            .filter(|a| a.is_finite() && *a > 0.0 && *a <= 180.0)
            .unwrap_or(90.0);
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::DeflectProjectiles {
                reflect,
                half_angle_deg,
            };
        }
        let _ = self.world.set_deflect_state(
            site,
            Some(crate::script_init::DeflectState {
                reflect,
                half_angle_deg,
            }),
        );
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn refresh_generic_contact_sweep(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let reach = self
            .evaluate(id, node, field(&node.fields, "m_3B671E99"), None)
            .and_then(pool_number)
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(2.5)
            .clamp(0.5, 22.0);
        let origin = match self.evaluate(id, node, field(&node.fields, "m_5BC939F0"), None) {
            Some(Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => Some(v),
            _ => self
                .world
                .body_eye_position(site.entity)
                .or_else(|| self.world.position(site.entity)),
        };
        let direction = match self.evaluate(id, node, field(&node.fields, "m_04732804"), None) {
            Some(Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => {
                let len = v[0].hypot(v[1]).hypot(v[2]);
                if len > 1e-4 {
                    Some([v[0] / len, v[1] / len, v[2] / len])
                } else {
                    self.world.forward(site.entity)
                }
            }
            _ => self.world.forward(site.entity),
        };
        // `m_53FCEDBF` is the input subject entity/array (e.g. `STU_B5A0CAF0` in `0x0D06:20`,
        // `var 375` punched-target array in `0x0D06:70`) — evaluate for watch registration
        // without overwriting it!
        let _ = self.evaluate(id, node, field(&node.fields, "m_53FCEDBF"), Some(key));
        static HOSTILE_FILTER: std::sync::LazyLock<Json> =
            std::sync::LazyLock::new(|| serde_json::json!({ "m_66747E7D": 2, "m_89831602": 1 }));
        if let Ok(Some(pt_var)) = script_expr::lvalue(field(&node.fields, "m_7AD5153D")) {
            if let Some(contact) = self.world.generic_beam_contact(
                site,
                origin,
                direction,
                Some(reach),
                0.55,
                &HOSTILE_FILTER,
            ) {
                if let Some(pt) = contact.point {
                    self.write(source_key(id, pt_var), Value::Vector(pt))?;
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn refresh_target_aura(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        // a target subscript is a lifetime-bound recipient graph, not a child
        // running on the caster. keep its typed graph identity through the host.
        let effect = if node.class == "STU_CB4905E9" {
            asset_guid(field(field(&node.fields, "m_script"), "m_graph")).or_else(|| {
                asset_guid(field(
                    field(field(&node.fields, "m_69F4B52C"), "m_6525E98B"),
                    "m_graph",
                ))
            })
        } else {
            asset_guid(field(field(&node.fields, "m_A76A8CF6"), "m_A76A8CF6"))
        }
        .unwrap_or(0);
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::TargetAura { effect };
        }
        let target_field = field(&node.fields, "m_targets");
        let target_val = if target_field.is_null() {
            Value::Entity(site.entity)
        } else {
            self.evaluate(id, node, target_field, None)
                .unwrap_or(Value::Null)
        };
        let mut targets = Vec::new();
        match target_val {
            Value::Entity(e) if script_expr::valid_entity(e) => targets.push(e),
            Value::Array(items) => {
                for item in items {
                    if let Value::Entity(e) = item {
                        if script_expr::valid_entity(e) {
                            targets.push(e);
                        }
                    }
                }
            }
            _ => {}
        }
        let mut parameters = Variables::new();
        let mut param = None;
        for (index, row) in array_field(&node.fields, "m_params").iter().enumerate() {
            let Some(value) = self.evaluate(id, node, field(row, "m_value"), None) else {
                continue;
            };
            if index == 0 {
                param = pool_number(value.clone()).filter(|v| v.is_finite());
            }
            if let Some(identifier) = asset_guid(field(row, "m_B5051BCE")) {
                parameters.insert(u32::from(identifier as u16), value);
            }
        }
        let _ = self
            .world
            .set_target_aura(site, &targets, effect, param, &parameters, elapsed_ms);
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn begin_target_subscript(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        if !field(&node.fields, "m_targets").is_null() {
            self.refresh_target_aura(key, node, 0)?;
            self.register_tick(key, self.machine.now_ms);
            return Ok(());
        }
        let graph_guid =
            asset_guid(field(field(&node.fields, "m_script"), "m_graph")).or_else(|| {
                asset_guid(field(
                    field(field(&node.fields, "m_69F4B52C"), "m_6525E98B"),
                    "m_graph",
                ))
            });
        let Some(guid) = graph_guid else {
            return Ok(());
        };
        let graph = u32::from(guid as u16);
        if self.graphs.graph(graph).is_none() {
            return Ok(());
        }
        let scope = self.instance_scope(id);
        let Ok(child) = self.machine.next_instance_id(scope.is_isolated()) else {
            return Ok(());
        };
        if self
            .create(
                child,
                graph,
                Some((id, key.raw)),
                Variables::new(),
                crate::script_init::Startup::Ordinary,
                scope,
            )
            .is_ok()
        {
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::TargetSubScript { child: Some(child) };
            }
        }
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn tick_constant_accel(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead || elapsed_ms == 0 {
            return Ok(());
        }
        let id = key.instance;
        let site = self.site(id, node);
        let dt = (elapsed_ms as f64 / 1000.0).min(0.05);
        let accel = match self.evaluate(id, node, field(&node.fields, "m_16882D22"), None) {
            Some(Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => v,
            _ => [0.0, 26.0, 0.0],
        };
        let max_up = self
            .evaluate(id, node, field(&node.fields, "m_B74245E8"), None)
            .and_then(pool_number)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(5.5);
        let frame = self.machine.frame;
        let ops = [
            crate::script_init::VelocityOp::AddVector([
                accel[0] * dt,
                accel[1] * dt,
                accel[2] * dt,
            ]),
            crate::script_init::VelocityOp::CapSpeed {
                axis: crate::script_init::VelocityAxis::VerticalUp,
                max: max_up,
            },
        ];
        let _ = self.world.apply_velocity_ops(site, frame, &ops);
        Ok(())
    }

    #[inline(never)]
    pub(in crate::script_init) fn tick_wall_ride_legacy(
        &mut self,
        key: StateKey,
        node: &Node,
        elapsed_ms: u64,
    ) -> Result<(), InitFault> {
        if self.machine.owner_dead {
            return Ok(());
        }
        let id = key.instance;
        let site = self.site(id, node);
        let Some(pos) = self.world.position(site.entity) else {
            return Ok(());
        };
        let Some(fwd) = self.world.forward(site.entity) else {
            return Ok(());
        };
        let origin = [pos[0], pos[1] + 1.0, pos[2]];
        let probe_dist = self
            .evaluate(id, node, field(&node.fields, "m_1190FA0E"), None)
            .and_then(pool_number)
            .filter(|d| d.is_finite() && *d > 0.2 && *d < 4.0)
            .unwrap_or(1.25)
            .max(1.25);
        let right = [fwd[2], 0.0, -fwd[0]];
        let dirs = if node.class == "STU_92ED01D0" {
            vec![
                fwd,
                [
                    fwd[0] * 0.866 + right[0] * 0.5,
                    0.0,
                    fwd[2] * 0.866 + right[2] * 0.5,
                ],
                [
                    fwd[0] * 0.866 - right[0] * 0.5,
                    0.0,
                    fwd[2] * 0.866 - right[2] * 0.5,
                ],
            ]
        } else {
            // 8-direction ring so Lúcio maintains wallride cleanly around curved/angled walls.
            vec![
                right,
                [-right[0], 0.0, -right[2]],
                [
                    fwd[0] * 0.707 + right[0] * 0.707,
                    0.0,
                    fwd[2] * 0.707 + right[2] * 0.707,
                ],
                [
                    fwd[0] * 0.707 - right[0] * 0.707,
                    0.0,
                    fwd[2] * 0.707 - right[2] * 0.707,
                ],
                fwd,
                [
                    -fwd[0] * 0.707 + right[0] * 0.707,
                    0.0,
                    -fwd[2] * 0.707 + right[2] * 0.707,
                ],
                [
                    -fwd[0] * 0.707 - right[0] * 0.707,
                    0.0,
                    -fwd[2] * 0.707 - right[2] * 0.707,
                ],
                [-fwd[0], 0.0, -fwd[2]],
            ]
        };
        let mut wall_normal = None;
        for dir in dirs {
            if let Some(Some(hit)) =
                self.world
                    .spatial_ray_cast(site, self.machine.frame, origin, dir, probe_dist)
            {
                if hit.normal[1].abs() < 0.55 {
                    wall_normal = Some(hit.normal);
                    break;
                }
            }
        }
        let touching = wall_normal.is_some();
        if let Ok(Some(flag_var)) = script_expr::lvalue(field(&node.fields, "m_7F8E47ED")) {
            let var_key = source_key(id, flag_var);
            let val = Value::Bool(touching);
            if !same(&self.machine.value(var_key, None), &val) {
                self.write(var_key, val)?;
            }
        }
        if let Some(normal) = wall_normal {
            for field_name in ["m_DF4A5F82", "m_068B20CE", "m_24680BA9"] {
                if let Ok(Some(n_var)) = script_expr::lvalue(field(&node.fields, field_name)) {
                    let var_key = source_key(id, n_var);
                    let val = Value::Vector(normal);
                    if !same(&self.machine.value(var_key, None), &val) {
                        self.write(var_key, val)?;
                    }
                }
            }
            let frame = self.machine.frame;
            let dt = (elapsed_ms as f64 / 1000.0).min(0.05);
            if node.class == "STU_92ED01D0" {
                let speed = self
                    .evaluate(id, node, field(&node.fields, "m_4E3BB2CE"), None)
                    .and_then(pool_number)
                    .filter(|s| s.is_finite() && *s > 0.0 && *s <= 20.0)
                    .unwrap_or(7.5);
                let _ = self.world.apply_velocity_ops(
                    site,
                    frame,
                    &[crate::script_init::VelocityOp::SetSpeed {
                        axis: crate::script_init::VelocityAxis::Vertical,
                        value: speed,
                    }],
                );
            } else if !field(&node.fields, "m_4573AFA0").is_null() && dt > 0.0 {
                // WallRide (Lúcio): project forward glide tangent to the wall normal with gentle
                // inward cling so Lúcio rides continuously along straight and curved walls.
                let dot = fwd[0] * normal[0] + fwd[2] * normal[2];
                let tx = fwd[0] - normal[0] * dot;
                let tz = fwd[2] - normal[2] * dot;
                let tlen = tx.hypot(tz);
                let (gx, gz) = if tlen > 1e-4 {
                    (tx / tlen, tz / tlen)
                } else {
                    (fwd[0], fwd[2])
                };
                let boost = 28.0 * dt;
                let cling = 3.0 * dt;
                let _ = self.world.apply_velocity_ops(
                    site,
                    frame,
                    &[
                        crate::script_init::VelocityOp::SetSpeed {
                            axis: crate::script_init::VelocityAxis::Vertical,
                            value: 0.35,
                        },
                        crate::script_init::VelocityOp::AddVector([
                            gx * boost - normal[0] * cling,
                            0.0,
                            gz * boost - normal[2] * cling,
                        ]),
                        crate::script_init::VelocityOp::CapSpeed {
                            axis: crate::script_init::VelocityAxis::Horizontal,
                            max: 10.5,
                        },
                    ],
                );
            }
        }
        Ok(())
    }
}
