use super::*;

impl<'graph, 'world, 'machine, W: World> Vm<'graph, 'world, 'machine, W> {
    pub(in crate::script_init) fn deliver(
        &mut self,
        id: u16,
        position: u16,
        sender: Option<u32>,
        parameters: Arc<Variables>,
        health_context: HostHealthContext,
        settled_damage: bool,
    ) -> Result<(), InitFault> {
        let Some(node) = self.graph(id).node(position) else {
            return Ok(());
        };
        if !self.observed_server_path(id, node) {
            return Ok(());
        }
        self.parameters = Some(parameters);
        self.health_context = health_context;
        self.settled_damage_receiver = settled_damage.then_some(id);
        let result = self.deliver_entry(id, node, sender);
        self.settled_damage_receiver = None;
        self.health_context = HostHealthContext::default();
        self.parameters = None;
        result
    }

    pub(in crate::script_init) fn deliver_entry(
        &mut self,
        id: u16,
        node: &Node,
        sender: Option<u32>,
    ) -> Result<(), InitFault> {
        let path = if node.is_state() {
            let Some(raw) = node.state else { return Ok(()) };
            let key = StateKey { instance: id, raw };
            let Some(state) = self.state(key).filter(|state| state.active) else {
                return Ok(());
            };
            if state.kind != StateKind::MessageIdle {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("state game message delivery"),
                );
                return Ok(());
            }
            ("m_452862E6", Some(key))
        } else {
            ("m_outPlug", None)
        };
        let site = self.site(id, node);
        let mut writes = Vec::new();
        for field in array_field(&node.fields, "m_params") {
            if !field.is_object() {
                continue;
            }
            let target = match script_expr::lvalue(field.get("m_out_Var").unwrap_or(&Json::Null)) {
                Ok(Some(target)) => source_key(id, target),
                Ok(None) => continue,
                Err(error) => {
                    self.report(site, Issue::Expression(error));
                    return Ok(());
                }
            };
            let key = message_parameter_id(field);
            let value = self
                .parameters
                .as_deref()
                .and_then(|params| params.get(&key))
                .cloned()
                .unwrap_or(Value::Null);
            writes.push((target, value));
        }
        if let Some(sender) = sender.filter(|_| path.1.is_none()) {
            for output in ["m_B60ABDA4", "m_FF703F20"] {
                match script_expr::dynamic(field(&node.fields, output)) {
                    Ok(Some(target)) => {
                        writes.push((source_key(id, target), Value::Entity(sender)));
                    }
                    Ok(None) => (),
                    Err(error) => {
                        self.report(site, Issue::Expression(error));
                        return Ok(());
                    }
                }
            }
        }
        // A malformed later binding must leave earlier outputs and the receiver's
        // active branch intact. Valid deliveries still exit before applying writes.
        if path.1.is_some() {
            self.exit_subgraph(id, node, "m_33DA5163", 1)?;
        }
        for (target, value) in writes {
            self.write(target, value)?;
        }
        self.follow(id, node, path.0, path.1, 0)?;
        Ok(())
    }

    pub(in crate::script_init) fn play_script(
        &mut self,
        id: u16,
        node: &Node,
        depth: usize,
    ) -> Result<bool, InitFault> {
        let site = self.site(id, node);
        let overrides_config = field(&node.fields, "m_69F4B52C");
        let mut resource = None;
        if !overrides_config.is_null() {
            if !script_expr::native_shape(overrides_config, "STU_9DB46B98", Some("m_6525E98B")) {
                self.report(site, Issue::UnsupportedField("PlayScript override config"));
                return Ok(false);
            }
            match self.evaluate(id, node, overrides_config, None) {
                Some(Value::Map(rows)) => {
                    let mut graph = None;
                    let mut overrides = Vec::new();
                    for (key, value) in rows {
                        let Value::Integer(key) = key else {
                            return Ok(false);
                        };
                        if key == 0x4065 {
                            if let Value::Asset(guid) = value {
                                graph = Some(guid);
                            }
                        } else if key != 0 {
                            overrides.push((0x0d80_0000_0000_0000 | key as u64, value));
                        }
                    }
                    resource = graph.map(|graph| (graph, overrides));
                }
                Some(Value::Integer(0)) => (),
                _ => return Ok(false),
            }
        }
        if resource.is_none() {
            let script = field(&node.fields, "m_script");
            if !script.is_null()
                && (script.get("$").and_then(Json::as_str) != Some("STU_105E1BCC")
                    || !script_expr::native_fields(script, &["m_graph", "m_resourceKey"])
                    || !field(script, "m_resourceKey").is_null())
            {
                self.report(site, Issue::UnsupportedField("PlayScript resource"));
                return Ok(false);
            }
            resource = asset_guid(field(script, "m_graph")).map(|graph| (graph, Vec::new()));
        }
        let Some((guid, overrides)) = resource else {
            self.follow(id, node, "m_outPlug", None, depth)?;
            return Ok(true);
        };
        if guid >> 48 != 0x0580
            || guid & 0x0000_ffff_ffff_ffff == 0
            || guid & 0x0000_ffff_ffff_ffff > u64::from(u32::MAX)
        {
            self.report(site, Issue::UnsupportedField("PlayScript graph identity"));
            return Ok(false);
        }
        let graph = (guid & 0x0000_ffff_ffff_ffff) as u32;
        let policy = match field(&node.fields, "m_AA4DE426") {
            Json::Null => 0,
            value => match value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .filter(|value| *value < 4)
            {
                Some(value) => value,
                None => {
                    self.report(site, Issue::UnsupportedField("PlayScript policy"));
                    return Ok(false);
                }
            },
        };
        let auto_retire = match field(&node.fields, "m_7ABA409C") {
            Json::Null => false,
            value => match value.as_u64().and_then(|value| u8::try_from(value).ok()) {
                Some(value) => value == 0,
                None => {
                    self.report(site, Issue::UnsupportedField("PlayScript wire flag"));
                    return Ok(false);
                }
            },
        };
        if !field(&node.fields, "m_6D7701B7").is_null()
            || !matches!(field(&node.fields, "m_params"), Json::Null | Json::Array(_))
        {
            self.report(
                site,
                Issue::UnsupportedField("PlayScript resource or policy"),
            );
            return Ok(false);
        }
        let Some(target) = self.evaluate(id, node, field(&node.fields, "m_targets"), None) else {
            return Ok(false);
        };
        match target {
            Value::Null => (),
            Value::Entity(target) if !script_expr::valid_entity(target) => (),
            Value::Entity(target) => {
                let Some(params) = self.play_parameters(id, node)? else {
                    return Ok(false);
                };
                let source = match self
                    .machine
                    .value(VarKey::Instance(id, SCRIPT_SOURCE), None)
                {
                    Value::Entity(source) if script_expr::valid_entity(source) => source,
                    _ => site.entity,
                };
                let request = PlayScript {
                    policy,
                    overrides,
                    graph,
                    source,
                    parameters: params,
                    auto_retire,
                };
                if target == site.entity {
                    self.start_loaded_script(site, &request)?;
                } else if !self.world.play_script(site, target, request) {
                    self.report(site, Issue::UnsupportedField("PlayScript target component"));
                    return Ok(false);
                }
            }
            Value::Array(targets) if self.world.admits_generic_player_runtime(site) => {
                let Some(params) = self.play_parameters(id, node)? else {
                    return Ok(false);
                };
                let source = match self
                    .machine
                    .value(VarKey::Instance(id, SCRIPT_SOURCE), None)
                {
                    Value::Entity(source) if script_expr::valid_entity(source) => source,
                    _ => site.entity,
                };
                for item in targets {
                    if let Value::Entity(target) = item {
                        if !script_expr::valid_entity(target) {
                            continue;
                        }
                        let request = PlayScript {
                            policy,
                            overrides: overrides.clone(),
                            graph,
                            source,
                            parameters: params.clone(),
                            auto_retire,
                        };
                        if target == site.entity {
                            self.start_loaded_script(site, &request)?;
                        } else {
                            let _ = self.world.play_script(site, target, request);
                        }
                    }
                }
            }
            _ => {
                self.report(site, Issue::UnsupportedField("PlayScript target component"));
                return Ok(false);
            }
        }
        if self.machine.snapshot.instances.contains_key(&id) {
            self.follow(id, node, "m_outPlug", None, depth)?;
        }
        Ok(true)
    }

    pub(in crate::script_init) fn play_parameters(
        &mut self,
        id: u16,
        node: &Node,
    ) -> Result<Option<Vec<(u64, Value)>>, InitFault> {
        let site = self.site(id, node);
        let mut params = Vec::new();
        for row in array_field(&node.fields, "m_params") {
            self.spend("PlayScript parameter")?;
            let identifier = field(row, "m_B5051BCE");
            if row.is_null() || (row.is_object() && identifier.is_null()) {
                continue;
            }
            let Some(parameter) = asset_guid(identifier) else {
                self.report(
                    site,
                    Issue::UnsupportedField("PlayScript parameter identifier"),
                );
                return Ok(None);
            };
            let Some(value) = self.evaluate(id, node, field(row, "m_value"), None) else {
                return Ok(None);
            };
            let mut values = Vec::new();
            let mut pending = match value {
                Value::Array(items) => items,
                Value::Null => Vec::new(),
                item => vec![item],
            };
            pending.reverse();
            while let Some(item) = pending.pop() {
                self.spend("PlayScript parameter item")?;
                match item {
                    Value::Array(items) => pending.extend(items.into_iter().rev()),
                    _ => values.push(item),
                }
            }
            params.push((parameter, Value::Array(values)));
        }
        Ok(Some(params))
    }

    pub(in crate::script_init) fn start_loaded_script(
        &mut self,
        site: Site,
        request: &PlayScript,
    ) -> Result<(), InitFault> {
        let PlayScript {
            graph,
            source,
            parameters,
            auto_retire,
            policy,
            overrides,
        } = request;
        if *policy > 3 {
            self.report(site, Issue::UnsupportedField("PlayScript policy"));
            return Ok(());
        }
        // Instance IDs belong to their component. Only a local caller's
        // instance can determine the scope inside this component.
        let scope = if site.entity == self.machine.snapshot.entity {
            self.instance_scope(site.instance)
        } else {
            InstanceScope::Projected
        };
        let matches: Vec<_> = self
            .machine
            .snapshot
            .instances
            .iter()
            .filter_map(|(&id, instance)| {
                (instance.graph == *graph && instance.scope == scope).then_some(id)
            })
            .collect();
        if *policy == 0 && !matches.is_empty() {
            return Ok(());
        }
        if *policy == 3 {
            for id in &matches {
                self.destroy(*id)?;
            }
        }
        if self.machine.snapshot.instances.len() > MAX_PLAY_INSTANCES {
            return Ok(());
        }
        if self.graphs.graph(*graph).is_none() {
            self.report(site, Issue::MissingGraph(*graph));
            return Ok(());
        }
        let reused = if *policy == 2 {
            matches.first().copied()
        } else {
            None
        };
        let id = if let Some(id) = reused {
            id
        } else {
            let id = self.machine.next_instance_id(scope.is_isolated())?;
            self.create(
                id,
                *graph,
                None,
                Variables::from([(SCRIPT_SOURCE, Value::Entity(*source))]),
                Startup::Played {
                    auto_retire: *auto_retire,
                },
                scope,
            )?;
            id
        };
        self.queue_play_schema(id, *graph, overrides)?;
        if reused.is_none() {
            let definition = self.graphs.graph(*graph).expect("created played graph");
            for position in definition.entries.iter().flatten() {
                if definition
                    .node(*position)
                    .is_some_and(|node| node.runs_on_server() && is_entry(node))
                {
                    self.post(id, Event::Entry(*position))?;
                }
            }
        }
        self.queue_script_start(id, *graph, site.entity, parameters)
    }

    pub(in crate::script_init) fn queue_play_schema(
        &mut self,
        id: u16,
        graph: u32,
        overrides: &[(u64, Value)],
    ) -> Result<(), InitFault> {
        let definition = self.graphs.graph(graph).expect("played graph");
        let site = Site {
            entity: self.machine.snapshot.entity,
            instance: id,
            graph,
            node: None,
        };
        let schema = field(&definition.fields, "m_publicSchema");
        if !schema.is_null() {
            if !matches!(
                field(schema, "$").as_str(),
                Some("STUStatescriptSchema" | "STU_77990ED7")
            ) || (!field(schema, "m_89EAAC40").is_null()
                && asset_guid(field(schema, "m_89EAAC40"))
                    != Some(0x0580_0000_0000_0000 | u64::from(graph)))
                || !matches!(field(schema, "m_entries"), Json::Null | Json::Array(_))
            {
                self.report(site, Issue::UnsupportedField("played graph schema"));
                return Ok(());
            }
            for row in array_field(schema, "m_entries") {
                self.spend("played schema evaluation")?;
                if !row.is_object() {
                    self.report(site, Issue::UnsupportedField("played graph schema row"));
                    continue;
                }
                let config = field(row, "m_value");
                let identifier = field(row, "m_0D09D2D9");
                if config.is_null() || identifier.is_null() {
                    continue;
                }
                let Some(key) = asset_guid(identifier) else {
                    self.report(
                        site,
                        Issue::UnsupportedField("played graph schema identifier"),
                    );
                    continue;
                };
                if key != 0 {
                    if let Some(value) = self.evaluate_at(site, config, None) {
                        self.post(
                            id,
                            Event::Assign(VarKey::Instance(id, u32::from(key as u16)), value),
                        )?;
                    }
                }
            }
        }
        for (key, value) in overrides {
            self.spend("played override assignment")?;
            self.post(
                id,
                Event::Assign(VarKey::Instance(id, u32::from(*key as u16)), value.clone()),
            )?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn queue_script_start(
        &mut self,
        id: u16,
        graph: u32,
        source: u32,
        parameters: &[(u64, Value)],
    ) -> Result<(), InitFault> {
        let definition = self.graphs.graph(graph).expect("created played graph");
        for position in definition.entries.iter().flatten() {
            let Some(node) = definition.node(*position).filter(|node| {
                node.runs_on_server()
                    && node.class == "STU_BB4AC733"
                    && !configured(node, "m_5AEA0A51")
            }) else {
                continue;
            };
            if self
                .machine
                .disabled_start_entries
                .contains(&(id, *position))
            {
                continue;
            }
            if configured(node, "m_FDBDCB70") {
                self.machine.disabled_start_entries.insert((id, *position));
            }
            self.spend("PlayScript start entry")?;
            let rows = array_field(&node.fields, "m_params");
            for (index, (parameter, value)) in parameters.iter().enumerate() {
                for (row_index, row) in rows.iter().enumerate() {
                    self.spend("PlayScript start parameter binding")?;
                    let matches = if *parameter == 0 {
                        row_index == index
                    } else {
                        asset_guid(field(row, "m_B5051BCE")) == Some(*parameter)
                    };
                    let output = field(row, "m_out_Var");
                    if matches && !output.is_null() {
                        self.queue_play_binding(id, node, output, value.clone())?;
                        break;
                    }
                }
            }
            if script_expr::valid_entity(source) {
                self.queue_play_binding(
                    id,
                    node,
                    field(&node.fields, "m_B60ABDA4"),
                    Value::Entity(source),
                )?;
            }
            self.post(id, Event::Entry(*position))?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn scoped_children(&self, key: StateKey) -> Vec<u16> {
        self.machine
            .snapshot
            .instances
            .iter()
            .filter_map(|(&id, child)| {
                (child.parent == Some((key.instance, key.raw))).then_some(id)
            })
            .collect()
    }

    pub(in crate::script_init) fn refresh_phase_scripts(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let Ok(Some(target)) = script_expr::dynamic(field(&node.fields, "m_3DC6FAAA")) else {
            self.report(
                site,
                Issue::UnsupportedField("phase script list destination"),
            );
            return Ok(());
        };
        if target.scope != Scope::Instance {
            self.report(
                site,
                Issue::UnsupportedField("phase script list destination"),
            );
            return Ok(());
        }
        let Some(value) = self.evaluate(id, node, field(&node.fields, "m_814F8EC3"), Some(key))
        else {
            return Ok(());
        };
        let mut remaining = self.scoped_children(key);
        let mut added = Vec::new();
        if let Value::Array(items) = value {
            for value in items.into_iter().filter(|item| *item != Value::Null) {
                self.spend("phase script list item")?;
                let mut reused = None;
                for (index, &child) in remaining.iter().enumerate() {
                    self.spend("phase script list match")?;
                    if same(
                        &value,
                        &self.machine.value(VarKey::Instance(child, target.id), None),
                    ) {
                        reused = Some(index);
                        break;
                    }
                }
                if let Some(index) = reused {
                    remaining.remove(index);
                } else {
                    added.push(value);
                }
            }
        }
        for child in remaining {
            self.destroy(child)?;
        }
        let scope = self.instance_scope(id);
        for value in added {
            let child = self.machine.next_instance_id(scope.is_isolated())?;
            let values = Variables::from([
                (target.id, value),
                (SCRIPT_SOURCE, Value::Entity(site.entity)),
            ]);
            if self.create(
                child,
                site.graph,
                Some((id, key.raw)),
                values,
                Startup::Passive,
                scope,
            )? {
                self.follow(child, node, "m_C41A9BE2", None, 0)?;
            }
        }
        Ok(())
    }

    pub(in crate::script_init) fn begin_phase_script(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        if self.machine.snapshot.instances[&id].parent.is_none()
            || !is_self_target(node, "m_targets")
            || !script_expr::native_shape(
                field(&node.fields, "m_69F4B52C"),
                "STU_9DB46B98",
                Some("m_6525E98B"),
            )
            || node
                .field("m_69F4B52C.m_6525E98B")
                .is_some_and(|value| !value.is_null())
        {
            self.report(site, Issue::UnsupportedField("phase script scope"));
            return Ok(());
        }
        let Some(Value::Asset(guid)) =
            self.evaluate(id, node, field(&node.fields, "m_script"), None)
        else {
            return Ok(());
        };
        let Some(graph) = (guid >> 48 == 0x0580)
            .then(|| u32::try_from(guid & 0x0000_ffff_ffff_ffff).ok())
            .flatten()
        else {
            self.report(site, Issue::UnsupportedField("phase script graph"));
            return Ok(());
        };
        let Some(parameters) = self.play_parameters(id, node)? else {
            return Ok(());
        };
        let scope = self.instance_scope(id);
        let child = self.machine.next_instance_id(scope.is_isolated())?;
        let values = Variables::from([(SCRIPT_SOURCE, Value::Entity(site.entity))]);
        if self.create(
            child,
            graph,
            Some((id, key.raw)),
            values,
            Startup::Played { auto_retire: false },
            scope,
        )? {
            self.queue_script_start(child, graph, site.entity, &parameters)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn queue_play_binding(
        &mut self,
        id: u16,
        node: &Node,
        output: &Json,
        value: Value,
    ) -> Result<(), InitFault> {
        match script_expr::dynamic(output) {
            Ok(Some(target)) if target.id != 0 => {
                self.post(id, Event::Assign(source_key(id, target), value))?;
            }
            Ok(_) if output.is_null() => (),
            Ok(Some(_)) => (),
            Ok(None) => self.report(
                self.site(id, node),
                Issue::UnsupportedField("PlayScript start binding"),
            ),
            Err(error) => self.report(self.site(id, node), Issue::Expression(error)),
        }
        Ok(())
    }

    pub(in crate::script_init) fn retire_played_instance(
        &mut self,
        id: u16,
    ) -> Result<(), InitFault> {
        let Some(instance) = self.machine.snapshot.instances.get(&id) else {
            return Ok(());
        };
        if instance
            .retire_after_frame
            .is_none_or(|frame| self.machine.frame <= frame)
            || instance.states.values().any(|state| state.active)
            || self.machine.queues.iter(id).next().is_some()
        {
            return Ok(());
        }
        let graph = self.graph(id);
        for node in graph
            .entries
            .iter()
            .flatten()
            .filter_map(|position| graph.node(*position))
        {
            self.spend("PlayScript retirement entry")?;
            if !node.is_message_entry()
                && node.host_event_kind().is_none()
                && !matches!(node.class.as_str(), "STU_BB4AC733" | "STU_8A7E9DA8")
            {
                return Ok(());
            }
        }
        self.destroy(id)
    }

    pub(in crate::script_init) fn expired_health_event_body(&self, wire: u32) -> bool {
        if wire == self.machine.snapshot.entity {
            return false;
        }
        [
            self.health_context.source_body,
            self.health_context.target_body,
        ]
        .into_iter()
        .flatten()
        .any(|body| {
            body.wire == wire && self.world.room_body_generation(wire) != Some(body.generation)
        })
    }

    pub(in crate::script_init) fn forwarded_health_context(
        &self,
        parameters: &Variables,
    ) -> HostHealthContext {
        let context = &self.health_context;
        let carries_entity = |wire| {
            parameters
                .values()
                .any(|value| matches!(value, Value::Entity(entity) if *entity == wire))
        };
        HostHealthContext {
            source_body: context.source_body.filter(|body| carries_entity(body.wire)),
            target_body: context.target_body.filter(|body| carries_entity(body.wire)),
            target_facts: context
                .target_facts
                .as_ref()
                .filter(|facts| carries_entity(facts.target))
                .cloned(),
            named_pool_losses: None,
            critical_hit: None,
            damage_frame: None,
        }
    }

    pub(in crate::script_init) fn send_game_message(
        &mut self,
        id: u16,
        node: &Node,
    ) -> Result<bool, InitFault> {
        let Some(message) = node.game_message_id().filter(|&id| id != 0) else {
            return Ok(true);
        };
        let site = self.site(id, node);
        let target = node
            .fields
            .get("m_targets")
            .or_else(|| node.fields.get("m_target"))
            .unwrap_or(&Json::Null);
        let value = if target.is_null() {
            Value::Entity(site.entity)
        } else {
            let Some(value) = self.evaluate(id, node, target, None) else {
                return Ok(false);
            };
            value
        };
        let directed_parameter = node.directed_numeric_parameter();
        if directed_parameter.is_some() && !matches!(value, Value::Entity(_) | Value::Null) {
            self.report(
                site,
                Issue::UnsupportedField("directed numeric message target"),
            );
            return Ok(false);
        }
        let entities: Vec<_> = match value {
            Value::Entity(entity) if entity != 0 => vec![entity],
            Value::Array(items) => items
                .into_iter()
                .filter_map(|value| {
                    let Value::Entity(entity) = value else {
                        return None;
                    };
                    (entity != 0 && entity & 0x1fff_ffff != 0x1fff_ffff).then_some(entity)
                })
                .collect(),
            _ => Vec::new(),
        };
        // The reference evaluates the parameters before the recipients, but
        // a message without recipients delivers none of them. Skipping them
        // also skips any random draw they would make.
        if entities.is_empty() {
            return Ok(true);
        }
        let Some(parameters) = self.game_message_parameters(id, node)? else {
            return Ok(false);
        };
        for entity in entities {
            self.spend("game message routing")?;
            if entity == site.entity {
                self.world.observe_local_game_message(site, message);
                // A local relay can carry the authenticated identity of each
                // event participant named by a typed parameter.
                let health_context = self.forwarded_health_context(&parameters);
                self.machine.queue_local_game_message(
                    self.graphs,
                    message,
                    parameters.clone(),
                    health_context,
                )?;
            } else {
                let delivered = if let Some(slot) = directed_parameter {
                    script_expr::valid_entity(entity)
                        && directed_numeric_payload(slot, &parameters)
                        && (self.expired_health_event_body(entity)
                            || self.world.queue_room_message(
                                site,
                                entity,
                                RoomMessage {
                                    id: message,
                                    parameters: parameters.clone(),
                                },
                            ))
                } else {
                    self.world.send_message(site, entity, message, &parameters)
                };
                if !delivered {
                    self.report(
                        site,
                        Issue::UnsupportedField("external game message delivery"),
                    );
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    pub(in crate::script_init) fn send_room_message(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) -> Result<bool, InitFault> {
        let site = self.site(id, node);
        let Some(target) = self.evaluate(id, node, field(&node.fields, "m_target"), caller) else {
            return Ok(false);
        };
        let Value::Entity(target) = target else {
            self.report(
                site,
                Issue::Expression(EvalError::MalformedConfig(
                    "room message target must be a bound entity",
                )),
            );
            return Ok(false);
        };
        if !script_expr::valid_entity(target) || target == site.entity {
            self.report(
                site,
                Issue::Expression(EvalError::MalformedConfig(
                    "room message target must be a different bound entity",
                )),
            );
            return Ok(false);
        }
        let Some(message) = node.game_message_id() else {
            return Ok(false);
        };
        let Some(parameters) = self.message_parameters(id, node, caller)? else {
            return Ok(false);
        };
        let message = RoomMessage {
            id: message,
            parameters,
        };
        if !message.is_valid() {
            self.report(
                site,
                Issue::Expression(EvalError::MalformedConfig(
                    "room message parameters must be bounded scalar or finite vector values",
                )),
            );
            return Ok(false);
        }
        self.spend("room message admission")?;
        if !self.expired_health_event_body(target)
            && !self.world.queue_room_message(site, target, message)
        {
            self.report(site, Issue::UnsupportedField("room message request"));
            return Ok(false);
        }
        Ok(true)
    }

    pub(in crate::script_init) fn capture_frame_action(&mut self, id: u16, node: &Node) -> bool {
        use crate::script_init::{FrameAction, FrameCallout};

        const HISTORY: usize = 32;
        let Some(remote) = usize::try_from(node.remote).ok() else {
            return false;
        };
        if !node.is_action()
            || !node.is_networked()
            || self.machine.snapshot.instances[&id].is_server_only()
            || self
                .graph(id)
                .remote_node(remote)
                .is_none_or(|mapped| mapped.pos != node.pos)
        {
            return false;
        }
        let Some(variables) = node.frame_action_variables() else {
            return false;
        };
        let values = variables
            .into_iter()
            .map(|variable| {
                let key = source_key(id, variable);
                let owner = match key {
                    VarKey::Entity(_) => 0,
                    VarKey::Instance(instance, _) => instance,
                };
                ((owner, variable.id), self.machine.value(key, None))
            })
            .collect();
        self.machine.snapshot_dirty = true;
        let history = &mut self.machine.snapshot.frame_actions;
        let previous = history.back().map_or(0, |action| action.callout.serial);
        let Some(serial) = previous.checked_add(1) else {
            return false;
        };
        if history.len() == HISTORY {
            history.pop_front();
        }
        history.push_back(FrameAction {
            callout: FrameCallout {
                serial,
                instance: id,
                position: node.pos,
            },
            values,
        });
        true
    }

    pub(in crate::script_init) fn play_actor_criterion(&mut self, id: u16, node: &Node) {
        let site = self.site(id, node);
        let from_death = match self.origin {
            DispatchOrigin::BodyDeath(generation) if generation == self.machine.life_generation => {
                true
            }
            DispatchOrigin::BodyDeath(_) => return,
            _ if self.machine.owner_dead => return,
            _ => false,
        };
        if !from_death && !self.world.actor_voice_available(site) {
            return;
        }
        // Criteria may belong to other services. An unavailable voice operand
        // leaves the ordinary continuation intact.
        let Ok(Value::Asset(criterion)) = self.evaluate_with_context(
            site,
            field(&node.fields, "m_identifier"),
            None,
            Value::Null,
            false,
        ) else {
            return;
        };
        let targets_field = field(&node.fields, "m_targets");
        let speaker = if script_expr::assignment_group_source(targets_field).is_some() {
            self.assignment_group(id, node, targets_field)
                .ok()
                .flatten()
        } else {
            self.evaluate_with_context(site, targets_field, None, Value::Null, false)
                .ok()
        };
        let speakers = match speaker {
            Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => vec![entity],
            Some(Value::Array(items)) if items.len() <= RoomCue::MAX_TARGETS => {
                let mut seen = std::collections::BTreeSet::new();
                items
                    .into_iter()
                    .filter_map(|item| match item {
                        Value::Entity(entity)
                            if script_expr::valid_entity(entity) && seen.insert(entity) =>
                        {
                            Some(entity)
                        }
                        _ => None,
                    })
                    .collect()
            }
            _ => return,
        };
        let subject_field = field(&node.fields, "m_8C8C5285");
        let subject = if subject_field.is_null() {
            None
        } else {
            match self.evaluate_with_context(site, subject_field, None, Value::Null, false) {
                Ok(Value::Entity(wire)) if script_expr::valid_entity(wire) => Some(wire),
                _ => None,
            }
        };
        let audience_field = field(&node.fields, "m_297E0B63");
        let explicit_audience = if audience_field.is_null() {
            None
        } else {
            let evaluated = if script_expr::assignment_group_source(audience_field).is_some() {
                self.assignment_group(id, node, audience_field)
                    .ok()
                    .flatten()
            } else {
                self.evaluate_with_context(site, audience_field, None, Value::Null, false)
                    .ok()
            };
            match evaluated {
                Some(Value::Entity(entity)) if script_expr::valid_entity(entity) => {
                    Some(vec![entity])
                }
                Some(Value::Array(items)) => {
                    let list: Vec<u32> = items
                        .into_iter()
                        .filter_map(|item| match item {
                            Value::Entity(entity) if script_expr::valid_entity(entity) => {
                                Some(entity)
                            }
                            _ => None,
                        })
                        .collect();
                    Some(list)
                }
                _ => None,
            }
        };
        for speaker in speakers {
            let mut choose =
                |count| ((u128::from(self.machine.random_u64()) * count as u128) >> 64) as usize;
            if from_death && self.machine.owner_dead {
                if speaker == site.entity {
                    self.world.queue_owner_death_voice(
                        site,
                        criterion,
                        subject,
                        explicit_audience.as_deref(),
                        &mut choose,
                    );
                }
            } else {
                self.world.queue_actor_voice_with_audience(
                    site,
                    criterion,
                    speaker,
                    subject,
                    explicit_audience.as_deref(),
                    &mut choose,
                );
            }
        }
    }

    pub(in crate::script_init) fn send_room_cue(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) -> Result<bool, InitFault> {
        let site = self.site(id, node);
        let Some(audience) = self.evaluate(id, node, field(&node.fields, "audience"), caller)
        else {
            return Ok(false);
        };
        let Value::Array(audience) = audience else {
            self.report(
                site,
                Issue::Expression(EvalError::MalformedConfig(
                    "expected a room cue audience array",
                )),
            );
            return Ok(false);
        };
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        for listener in audience {
            self.spend("room cue listener")?;
            let entity = match listener {
                Value::Entity(entity) if script_expr::valid_entity(entity) => entity,
                _ => {
                    self.report(
                        site,
                        Issue::Expression(EvalError::MalformedConfig("invalid room cue listener")),
                    );
                    return Ok(false);
                }
            };
            if !self.expired_health_event_body(entity) && seen.insert(entity) {
                if targets.len() == RoomCue::MAX_TARGETS {
                    self.report(site, Issue::UnsupportedField("room cue audience limit"));
                    return Ok(false);
                }
                targets.push(entity);
            }
        }
        let Some(cue) = node.room_cue() else {
            return Ok(false);
        };
        if targets.is_empty() {
            return Ok(true);
        }
        self.spend("room cue admission")?;
        if !self.world.queue_room_cue(site, &targets, cue) {
            self.report(site, Issue::UnsupportedField("room cue request"));
            return Ok(false);
        }
        Ok(true)
    }

    pub(in crate::script_init) fn request_radial_health(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) -> bool {
        let site = self.site(id, node);
        let result = self.with_instance_context(site, caller, |context| {
            script_expr::radial_health_changes(
                field(&node.fields, "area"),
                field(&node.fields, "delta"),
                node.field("edge_scale"),
                context,
            )
        });
        let changes = match result {
            Ok(changes) => changes,
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return false;
            }
        };
        if changes.is_empty() || self.world.queue_health_changes(site, &changes) {
            true
        } else {
            self.report(site, Issue::UnsupportedField("radial health request"));
            false
        }
    }

    pub(in crate::script_init) fn game_message_parameters(
        &mut self,
        id: u16,
        node: &Node,
    ) -> Result<Option<Variables>, InitFault> {
        self.message_parameters(id, node, None)
    }

    pub(in crate::script_init) fn message_parameters(
        &mut self,
        id: u16,
        node: &Node,
        caller: Option<StateKey>,
    ) -> Result<Option<Variables>, InitFault> {
        if node
            .game_message_id()
            .is_some_and(|topic| self.graphs.is_projected_message_topic(topic))
        {
            self.report(self.site(id, node), Issue::UnsupportedMessageRegistration);
            return Ok(None);
        }
        let mut parameters = Variables::new();
        for parameter in array_field(&node.fields, "m_params")
            .iter()
            .filter(|value| value.is_object())
        {
            self.spend("game message parameter")?;
            let Some(value) = self.evaluate(id, node, field(parameter, "m_value"), caller) else {
                return Ok(None);
            };
            parameters.insert(message_parameter_id(parameter), value);
        }
        Ok(Some(parameters))
    }
}
