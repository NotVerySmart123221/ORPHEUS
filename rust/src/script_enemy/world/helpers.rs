use super::*;

impl EnemyWorld<'_> {
    pub(super) fn world_apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        if !self.admits_velocity_ops(site) {
            return false;
        }
        let mut applied = false;
        for &op in ops {
            let change = crate::mover::VelocityChange::from_script_op(op);
            if change.valid() && self.control_records.velocity_changes.len() < MAX_INIT_WORK {
                self.control_records
                    .velocity_changes
                    .push((frame.saturating_add(1), change));
                applied = true;
            }
        }
        applied
    }

    pub(super) fn world_tracked_targets(
        &self,
        site: Site,
        origin: u32,
        offset: [f64; 3],
        radius: f64,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        if site.entity != self.binding.body || origin != self.binding.body || site.graph != 0x0c89 {
            return None;
        }
        if site.node == Some(47) && filter.get("m_84065FD1").and_then(Json::as_u64) == Some(0x80) {
            // No damageable scene actor carries the gate's mask bit; its damage uses a message.
            return Some(Vec::new());
        }
        if site.node != Some(52) {
            return None;
        }
        let center: [f64; 3] = std::array::from_fn(|axis| {
            f64::from((self.binding.pose.position[axis] + offset[axis]) as f32)
        });
        let mut targets = Vec::new();
        for target in self.binding.roster.as_ref()?.iter() {
            if target.entity == origin
                || target
                    .pose
                    .feet
                    .iter()
                    .zip(center)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f64>()
                    .sqrt()
                    > radius
            {
                continue;
            }
            if target.alive {
                targets.push(target.entity);
            }
        }
        Some(targets)
    }

    pub(super) fn world_combat_targets(&self, site: Site, config: &Json) -> Option<Vec<u32>> {
        if site.entity != self.binding.body
            || !matches!(site.graph, 0x0ccd | 0x0071)
            || !is_junkenstein_mode(self.binding.mode)
        {
            return None;
        }
        let primary = &config["m_9C7BD8B8"];
        match site.graph {
            0x0ccd
                if crate::script_expr::target_tag_config(primary).is_some()
                    && config["m_filter"]["m_9C7BD8B8"].is_null() => {}
            0x0071
                if primary.is_null()
                    && config["m_filter"]["m_66747E7D"] == 1
                    && config["m_filter"]["m_89831602"] == 4 => {}
            _ => return None,
        }
        Some(
            self.binding
                .roster
                .as_ref()?
                .iter()
                .map(|target| target.entity)
                .collect(),
        )
    }

    pub(super) fn world_route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if !parameters.is_empty() {
            return false;
        }
        let Some(request) = DefenderMessage::authored(site, message) else {
            return false;
        };
        if site.entity != self.binding.body
            || !is_junkenstein_mode(self.binding.mode)
            || self.control_records.defender_messages.len() >= MAX_INIT_WORK
            || (message == BOSS_INTRO_ENDED && self.messages.len() >= MAX_INIT_WORK)
        {
            return false;
        }
        self.control_records.defender_messages.push(request);
        if message == BOSS_INTRO_ENDED {
            self.messages.push_back(PairDelivery {
                target: self.binding.controller,
                input: PairInput::Message {
                    sender: site.entity,
                    message,
                    parameters: Variables::new(),
                    required_graph: Some(0x0cdc),
                },
            });
        }
        true
    }

    pub(super) fn world_send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if (site.entity, site.graph, site.node, target, message)
            == (
                self.binding.body,
                0x0cbc,
                Some(30),
                GAME_MODE_ENTITY,
                BOSS_INTRO_STARTED,
            )
            && is_junkenstein_mode(self.binding.mode)
            && parameters.len() == 1
            && parameters.get(&8) == Some(&Value::Entity(site.entity))
            && self.control_records.boss_intro_starts.len() < MAX_INIT_WORK
        {
            self.control_records
                .boss_intro_starts
                .push(parameters.clone());
            return true;
        }
        if message == crate::pve_encounter::messages::FLASHBANG_HIT
            && site.entity == self.binding.body
            && is_junkenstein_mode(self.binding.mode)
            && self.control_records.defenders.contains(&target)
        {
            if self.control_records.defender_messages.len() >= MAX_INIT_WORK {
                return false;
            }
            if let Some(request) = DefenderMessage::flashbang(site, target, parameters) {
                self.control_records.defender_messages.push(request);
                return true;
            }
        }
        if ![self.binding.body, self.binding.controller, GAME_MODE_ENTITY].contains(&target)
            && !self.binding.gate.is_some_and(|gate| gate.entity == target)
            || self.messages.len() >= MAX_INIT_WORK
        {
            return self.queue_defender_sighting(site, target, message, parameters);
        }
        self.messages.push_back(PairDelivery {
            target,
            input: PairInput::Message {
                sender: site.entity,
                message,
                parameters: parameters.clone(),
                required_graph: None,
            },
        });
        true
    }

    pub(super) fn world_ai_behavior_request(
        &mut self,
        site: Site,
        record: script_init::AiBehaviorRequest,
        active: bool,
    ) -> Option<bool> {
        if site.entity != self.binding.controller {
            return None;
        }
        let key = (site.entity, site.instance, site.node?);
        if !active {
            self.behavior_records.shift_remove(&key);
            return Some(true);
        }
        if let Some(previous) = self.behavior_records.get_mut(&key) {
            *previous = record;
            return Some(true);
        }
        let previous = std::mem::take(self.behavior_records);
        let mut following = Vec::new();
        for (key, other) in previous {
            if record.priority > other.priority
                || (record.prefer_later && record.priority == other.priority)
            {
                following.push((key, other));
            } else {
                self.behavior_records.insert(key, other);
            }
        }
        self.behavior_records.insert(key, record);
        self.behavior_records.extend(following);
        Some(true)
    }

    pub(super) fn world_entity_health(
        &self,
        site: Site,
        target: u32,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        if (site.graph, site.node) == (0x01cf, Some(8)) {
            let source = self.control_records.witch_staff_sources.get(&target)?;
            let pool = match kind? {
                PoolKind::Health => 0,
                PoolKind::Armour => 1,
                PoolKind::Shields => return None,
            };
            return Some(if maximum {
                source.capacity[pool]
            } else {
                source.health[pool]
            });
        }
        (target == self.binding.body
            && [self.binding.body, self.binding.controller].contains(&site.entity))
        .then(|| self.vitals.amount(kind, maximum))
    }

    pub(super) fn world_set_outgoing_damage_filter(
        &mut self,
        site: Site,
        adjustment: Option<f64>,
    ) -> bool {
        if site.entity != self.binding.body
            || (site.graph, site.node, self.binding.hero) != (0x0cbc, Some(141), ROADHOG)
            || !is_junkenstein_mode(self.binding.mode)
        {
            return false;
        }
        if let Some(adjustment) = adjustment {
            let Some(excluded_tags) = self
                .graphs
                .graph(site.graph)
                .and_then(|graph| graph.node(141))
                .and_then(|node| node.field("m_5CFFCBAE"))
                .and_then(Json::as_array)
                .filter(|tags| !tags.is_empty())
                .and_then(|tags| {
                    tags.iter()
                        .map(|tag| asset_guid(tag).filter(|&guid| guid != 0))
                        .collect::<Option<Vec<_>>>()
                })
            else {
                return false;
            };
            self.control_records.outgoing_damage_filters.insert(
                site,
                OutgoingDamageFilter {
                    adjustment,
                    excluded_tags,
                },
            );
        } else {
            self.control_records
                .outgoing_damage_filters
                .shift_remove(&site);
        }
        true
    }

    pub(super) fn world_voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        use crate::pve_encounter::voice::BossSpeech;
        if self.voice_context(site).is_none() {
            return Ok(None);
        }
        let Some(kind) = crate::pve_encounter::voice::boss_speech(
            self.binding.hero,
            self.binding.skin,
            stimulus.guid,
        ) else {
            return Ok(None);
        };
        let hero = if matches!(kind, BossSpeech::Defeat(_)) {
            let actor = actor.ok_or("voice killer hero facts")?;
            let killer = crate::script_expr::entity_scalar(actor);
            if !crate::script_expr::valid_entity(killer)
                || [GAME_MODE_ENTITY, self.binding.controller].contains(&killer)
            {
                None
            } else if killer == self.binding.body {
                Some(self.binding.hero)
            } else {
                Some(
                    self.binding
                        .roster
                        .as_ref()
                        .and_then(|roster| roster.iter().find(|target| target.entity == killer))
                        .and_then(|target| target.hero)
                        .ok_or("voice killer hero facts")?,
                )
            }
        } else {
            None
        };
        let draw = if kind.needs_draw() {
            crate::pve_encounter::voice::voice_draw(
                site.entity,
                &mut self.control_records.voice_variation,
            )
        } else {
            0.0
        };
        let (handle, request) = crate::pve_encounter::voice::speech_submission(
            site,
            kind,
            stimulus.guid,
            hero,
            targets,
            draw,
        )?;
        if let Some(request) = request {
            if self.control_records.voice_requests.len() >= MAX_INIT_WORK {
                return Ok(None);
            }
            self.control_records.voice_requests.push(request);
        }
        Ok(Some(handle))
    }

    pub(super) fn world_play_boss_intro_voice(&mut self, site: Site, cue: IntroCue) -> Option<u64> {
        if site.entity != self.binding.body
            || site.graph != 0x0ce0
            || !is_junkenstein_mode(self.binding.mode)
            || !crate::npc_catalog::is_junkenstein_boss(self.binding.hero)
            || self.control_records.voice_requests.len() >= MAX_INIT_WORK
        {
            return None;
        }
        let lines =
            crate::pve_encounter::voice::intro_lines(cue, self.binding.hero, self.binding.skin);
        let Some((line, duration_ms)) = crate::pve_encounter::voice::select_line(
            lines,
            site.entity,
            &mut self.control_records.voice_variation,
        ) else {
            return Some(0);
        };
        self.control_records.voice_requests.push(VoiceRequest {
            anchor: site.entity,
            speaker: if cue.narrator {
                GAME_MODE_ENTITY
            } else {
                site.entity
            },
            stimulus: cue.stimulus,
            line,
        });
        Some(duration_ms)
    }

    pub(super) fn world_ai_control_override(
        &mut self,
        site: Site,
        record: script_init::AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        if record.target != self.binding.body {
            return None;
        }
        let key = (site.entity, site.instance, site.node?);
        self.control_records.overrides.shift_remove(&key);
        if active {
            let previous = std::mem::take(&mut self.control_records.overrides);
            let mut following = Vec::new();
            for (key, other) in previous {
                if record.priority > other.priority
                    || (record.prefer_later && record.priority == other.priority)
                {
                    following.push((key, other));
                } else {
                    self.control_records.overrides.insert(key, other);
                }
            }
            self.control_records.overrides.insert(key, record);
            self.control_records.overrides.extend(following);
        }
        Some(true)
    }

    pub(super) fn world_set_facing_claim(
        &mut self,
        site: Site,
        record: script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        if site.entity != self.binding.body {
            return None;
        }
        if active {
            if record.target != self.binding.body
                || self.vitals.death().is_some()
                || crate::facing::angles(record.direction).is_none()
            {
                return Some(false);
            }
            self.control_records.facing.insert(site, record);
        } else {
            self.control_records.facing.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn world_ai_facing(
        &mut self,
        site: Site,
        record: script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        if site.entity != self.binding.controller
            || !is_junkenstein_mode(self.binding.mode)
            || !matches!(
                (site.graph, site.node),
                (0x0c95, Some(5)) | (0x185d, Some(57))
            )
        {
            return None;
        }
        if record.target != self.binding.body || (active && self.vitals.death().is_some()) {
            return Some(false);
        }
        if active {
            self.control_records.facing.insert(site, record);
        } else {
            self.control_records.facing.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn world_ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        if record.target != self.binding.body
            || ![self.binding.body, self.binding.controller].contains(&site.entity)
            || site.node.is_none()
        {
            return None;
        }
        let control = self.graphs.enemy_body(self.binding.pair.controller)?;
        let identifiers = control
            .ai_weapon_identifiers
            .get(&record.slot.to_string())
            .and_then(Json::as_array);
        if identifiers.is_none_or(|values| {
            !values
                .iter()
                .any(|value| value.as_u64() == Some(record.identifier))
        }) {
            return Some(false);
        }
        self.control_records.weapons.shift_remove(&site);
        if active {
            let index = self
                .control_records
                .weapons
                .values()
                .position(|other| {
                    record.priority > other.priority
                        || (record.prefer_later && record.priority == other.priority)
                })
                .unwrap_or(self.control_records.weapons.len());
            self.control_records
                .weapons
                .shift_insert(index, site, record);
        }
        Some(true)
    }

    pub(super) fn world_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if self.binding.retired_entities.contains(&entity) {
            return Some(Value::Null);
        }
        let variables = if entity == GAME_MODE_ENTITY {
            &self.binding.mode_variables
        } else if entity == self.binding.body {
            self.body_variables
        } else if entity == self.binding.controller {
            self.controller_variables
        } else {
            return self
                .binding
                .roster
                .as_ref()?
                .iter()
                .find(|target| target.entity == entity)?
                .script_state
                .read(id);
        };
        Some(variables.get(&id).cloned().unwrap_or(Value::Null))
    }

    pub(super) fn world_authored_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.binding.body {
            return Some(self.binding.pose.position);
        }
        let frame = self.binding.spatial_frame.as_deref();
        if let Some((position, _)) = frame.and_then(|frame| frame.actor_pose(entity)) {
            return Some(position);
        }
        if self.binding.retired_entities.contains(&entity) {
            return None;
        }
        if frame.is_none() {
            return self.position(entity);
        }
        self.binding
            .gate
            .filter(|gate| gate.entity == entity)
            .map(|gate| gate.position)
            .or_else(|| self.binding.spawn_anchors.as_ref()?.position(entity))
    }

    pub(super) fn world_authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.binding.body {
            let pose = &self.binding.pose;
            return Some(direction_for_angles(pose.yaw, pose.pitch));
        }
        if let Some((_, [yaw, pitch])) = self
            .binding
            .spatial_frame
            .as_deref()
            .and_then(|frame| frame.actor_pose(entity))
        {
            return Some(direction_for_angles(yaw, pitch));
        }
        if self.binding.retired_entities.contains(&entity) {
            return None;
        }
        if let Some(forward) = self.forward(entity) {
            return Some(forward);
        }
        self.binding
            .roster
            .as_deref()
            .into_iter()
            .flatten()
            .find(|target| target.entity == entity)
            .map(|_| [0.0, 0.0, 1.0])
    }

    pub(super) fn world_body_bone_point(
        &mut self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        if entity == self.binding.body {
            if self.vitals.death().is_some() {
                return None;
            }
            let point = if bone == 0 {
                local
            } else {
                self.graphs.bone_reference_point(
                    self.binding.pair.body,
                    self.binding.skin.unwrap_or(0),
                    bone,
                    local,
                )?
            };
            let pose = &self.binding.pose;
            return crate::script_expr::body_space_point(
                pose.position,
                Some(direction_for_angles(pose.yaw, 0)),
                point,
            );
        }
        if let Some(frame) = self.binding.spatial_frame.as_ref() {
            if frame.is_retired(entity) {
                return None;
            }
            if frame.actor_alive(entity) {
                return frame.actor_bone_point(self.graphs, entity, bone, local);
            }
        }
        if bone != 0 || self.binding.retired_entities.contains(&entity) {
            return None;
        }
        let origin = self.authored_position(entity)?;
        crate::script_expr::body_space_point(origin, self.authored_forward(entity), local)
    }

    pub(super) fn world_targets_with_tag(
        &self,
        site: Site,
        tag: u64,
        excluded: u64,
    ) -> Option<Vec<u32>> {
        if (site.entity, site.graph, site.node) != (self.binding.body, 0x00ca, Some(33))
            || !is_junkenstein_mode(self.binding.mode)
            || (tag, excluded) != (0x0d60_0000_0000_0350, 0x0d60_0000_0000_0353)
        {
            return None;
        }
        let anchors = self.binding.spawn_anchors.as_ref()?;
        let excluded_placements = anchors.targets(excluded)?;
        let mut targets: Vec<_> = anchors
            .targets(tag)?
            .iter()
            .copied()
            .filter(|target| !excluded_placements.contains(target))
            .collect();
        // These encounter tags have no producer on foreign combat bodies.
        if body_has_target_tag(self.graphs, self.binding, self.target_tag_effects, tag)
            == Some(true)
            && body_has_target_tag(self.graphs, self.binding, self.target_tag_effects, excluded)
                != Some(true)
        {
            targets.push(self.binding.body);
        }
        Some(targets)
    }

    pub(super) fn world_total_health(
        &self,
        site: Site,
        entity: u32,
    ) -> crate::script_expr::HealthQuery {
        use crate::script_expr::HealthQuery;
        if ![self.binding.body, self.binding.controller].contains(&site.entity)
            || !is_junkenstein_mode(self.binding.mode)
        {
            return HealthQuery::Unavailable;
        }
        crate::entity_script_host::EntityScriptHost::resolve_total_health(
            self.binding.body,
            self.vitals.total(),
            entity,
            |other| {
                self.binding
                    .roster
                    .as_ref()
                    .and_then(|roster| roster.iter().find(|target| target.entity == other))
                    .and_then(|target| target.health)
            },
        )
    }

    pub(super) fn world_body_scale(
        &self,
        site: Site,
        target: u32,
        overridden: &Value,
    ) -> Option<f64> {
        if site.entity != self.binding.body || target != self.binding.body {
            return None;
        }
        crate::entity_script_host::EntityScriptHost::resolve_body_scale(overridden, false)
    }

    pub(super) fn world_has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        if site.entity != self.binding.body && site.entity != self.binding.controller {
            return None;
        }
        if entity == self.binding.body {
            return body_has_target_tag(self.graphs, self.binding, self.target_tag_effects, tag);
        }
        if entity != self.binding.controller {
            return self
                .binding
                .roster
                .as_ref()?
                .iter()
                .find(|target| target.entity == entity)?
                .tags
                .presence(tag);
        }
        let tags: &BTreeSet<_> = self
            .graphs
            .enemy_body(self.binding.pair.controller)?
            .target_tags
            .as_ref()?;
        Some(tags.contains(&tag))
    }

    pub(super) fn world_entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        if site.entity != self.binding.body && site.entity != self.binding.controller {
            return None;
        }
        let definition = if entity == self.binding.controller {
            self.binding.pair.controller
        } else if entity == self.binding.body {
            self.binding.pair.body
        } else if site.graph == 0x0079
            && self
                .control_records
                .witch_staff_sources
                .values()
                .any(|source| source.controller == entity)
        {
            self.graphs.enemy_pair(WITCH)?.controller
        } else {
            return None;
        };
        self.graphs.enemy_body(definition)?.component92_present
    }

    pub(super) fn world_related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        let host = crate::entity_script_host::EntityHostIdentity {
            body: self.binding.body,
            controller: self.binding.controller,
            team: self.binding.team,
            position: self.binding.pose.position,
            movement: self.binding.pose,
        };
        if let Some(resolved) = crate::entity_script_host::EntityScriptHost::resolve_relation(
            host, relation, entity, false,
        ) {
            return Some(resolved);
        }
        match relation {
            EntityRelation::AiControlEntity if entity == self.binding.body => {
                Some(self.binding.controller)
            }
            EntityRelation::AiControlEntity if entity == self.binding.controller => {
                Some(self.binding.controller)
            }
            EntityRelation::AiControlEntity if site.graph == 0x0079 => self
                .control_records
                .witch_staff_sources
                .get(&entity)
                .map(|source| source.controller),
            _ => None,
        }
    }

    pub(super) fn world_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<crate::script_expr::SceneFilterPolicy> {
        use crate::script_expr::{FilterPredicate, FilterRelation, SceneFilterPolicy};
        if site.entity != self.binding.body {
            return None;
        }
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let hostile = team_mode == 2 && (hostile_flag == 0 || hostile_flag == 1);
        let friendly = team_mode == 1 && matches!(hostile_flag, 0 | 4);
        if !hostile && !friendly {
            return None;
        }
        let predicate = filter
            .get("m_condition")
            .is_some_and(|value| !value.is_null());
        for key in ["m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"] {
            if filter.get(key).is_some_and(|value| {
                !value.is_null() && crate::script_expr::target_tag_config(value).is_none()
            }) {
                return None;
            }
        }
        Some(SceneFilterPolicy {
            relation: if friendly {
                FilterRelation::FriendlyOther
            } else {
                FilterRelation::Hostile
            },
            predicate: if !predicate {
                FilterPredicate::None
            } else if friendly {
                FilterPredicate::Target
            } else {
                FilterPredicate::Scalar
            },
        })
    }

    pub(super) fn world_entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
        if entity == self.binding.body {
            return Some(
                crate::entity_script_host::EntityScriptHost::encode_body_filter_flags(
                    self.binding.team,
                    self.vitals.death().is_some(),
                ),
            );
        }
        self.binding
            .roster
            .as_ref()?
            .iter()
            .find(|target| target.entity == entity)?
            .filter_flags
    }

    pub(super) fn world_native(&self, site: Site, config: &Json) -> Option<Value> {
        if site.entity == self.binding.body {
            let yaw = f64::from(self.binding.pose.yaw) * std::f64::consts::TAU / 65_536.0;
            let (sin, cos) = yaw.sin_cos();
            let vector = match config.get("$").and_then(Json::as_str) {
                Some("STU_021D01CD") | Some("STU_24087C9E") => Some([sin, 0.0, cos]),
                Some("STU_66F3B89E") => Some([cos, 0.0, -sin]),
                Some("STU_EE66D6C3") => Some([0.0, 1.0, 0.0]),
                Some("STU_FC99C77E") => Some(self.binding.pose.position),
                _ => None,
            };
            if let Some(vector) = vector {
                return Some(Value::Vector(vector.map(|v| f64::from(v as f32))));
            }
        }
        if site.entity == self.binding.body
            && crate::script_expr::native_fields(config, &["m_entity", "m_filter"])
            && config["$"] == "STU_AC829876"
            && config["m_filter"]
                .get("m_84065FD1")
                .and_then(Json::as_u64)
                .is_some_and(|mask| mask & 0x40 != 0)
        {
            // World-object mask bit 0x40 is absent on living actor bodies.
            return Some(Value::Bool(false));
        }
        if (site.entity, site.graph, site.node) == (self.binding.body, 0x0079, Some(0))
            && is_junkenstein_mode(self.binding.mode)
            && config["$"] == "STU_4049CF77"
            && crate::script_expr::dynamic(&config["m_C5D0FA56"])
                .ok()
                .flatten()
                .is_some_and(|source| source.id == 27)
            && asset_guid(&config["m_F00C2F3D"]["m_identifier"]) == Some(0x0d80_0000_0000_2162)
        {
            let tier = match self.binding.mode_variables.get(&6751)? {
                Value::Asset(0x0d80_0000_0000_195e) => 1.0,
                Value::Asset(0x0d80_0000_0000_195f) => 2.0,
                Value::Asset(0x0d80_0000_0000_26df) => 3.0,
                Value::Asset(0x0d80_0000_0000_1960) => 4.0,
                _ => return None,
            };
            return Some(Value::Float(tier));
        }
        if (site.entity, site.graph, site.node, self.binding.hero)
            == (self.binding.body, 0x157e, Some(17), 0x02e0_0000_0000_0016)
            && is_junkenstein_mode(self.binding.mode)
            && config["$"] == "STU_967463AB"
            && crate::script_expr::native_fields(config, &["m_92D12BE6", "m_C8655030"])
            && native_shape(&config["m_92D12BE6"], "STU_DB742151", Some("m_entity"))
            && native_shape(&config["m_92D12BE6"]["m_entity"], "STU_B5A0CAF0", None)
            && asset_guid(&config["m_C8655030"]["m_entityDef"]) == Some(0x0400_0000_0000_2658)
        {
            // A newly initialized Summoner owns no deployables.
            return Some(Value::Integer(0));
        }
        if site.entity == self.binding.body && is_junkenstein_mode(self.binding.mode) {
            if config.get("$").and_then(Json::as_str) == Some("STU_4049CF77")
                && config.get("m_C5D0FA56").is_none_or(Json::is_null)
                && config["m_F00C2F3D"]["$"] == "STUConfigVarIdentifier"
                && crate::script_expr::native_fields(
                    &config["m_F00C2F3D"],
                    &["m_identifier", "m_resourceKey"],
                )
                && config["m_F00C2F3D"]["m_resourceKey"].is_null()
            {
                let identifier = asset_guid(&config["m_F00C2F3D"]["m_identifier"])?;
                let amounts = match (
                    site.graph,
                    site.node,
                    self.binding.pair.body,
                    self.binding.pair.controller,
                    identifier,
                ) {
                    (
                        0x0019,
                        Some(10),
                        0x0400_0000_0000_0022,
                        0x0400_0000_0000_1958,
                        0x0d80_0000_0000_1961,
                    ) => [1.75, 3.5, 5.25, 7.0],
                    (
                        0x01c6,
                        Some(26 | 29),
                        0x0400_0000_0000_028f,
                        0x0400_0000_0000_1959,
                        0x0d80_0000_0000_1961 | 0x0d80_0000_0000_1962,
                    ) => [f64::from(1.8000001_f32), 4.5, 6.75, 9.0],
                    (
                        0x01c6,
                        Some(29),
                        0x0400_0000_0000_028f,
                        0x0400_0000_0000_1959,
                        0x0d80_0000_0000_1c98,
                    ) => [10.0, 25.0, 37.5, 50.0],
                    (
                        0x022b,
                        Some(31),
                        0x0400_0000_0000_0380,
                        0x0400_0000_0000_16fb,
                        0x0d80_0000_0000_1961,
                    ) => [15.0, 30.0, 30.0, 30.0],
                    (
                        0x022b,
                        Some(31),
                        0x0400_0000_0000_0380,
                        0x0400_0000_0000_16fb,
                        0x0d80_0000_0000_1962,
                    ) => [10.0, 20.0, 20.0, 20.0],
                    (
                        0x006d,
                        Some(10),
                        0x0400_0000_0000_00e4,
                        0x0400_0000_0000_172e,
                        0x0d80_0000_0000_1961,
                    ) => [5.0, 10.0, 15.0, 20.0],
                    (
                        0x0ca1,
                        Some(0),
                        0x0400_0000_0000_171c,
                        0x0400_0000_0000_171d,
                        0x0d80_0000_0000_1961,
                    ) => [30.0, 60.0, 60.0, 90.0],
                    (
                        0x157c,
                        Some(60),
                        0x0400_0000_0000_26f0,
                        0x0400_0000_0000_1dd3,
                        0x0d80_0000_0000_1961,
                    ) => [f64::from(3.2_f32), 8.0, 12.0, 16.0],
                    (
                        0x157c,
                        Some(207),
                        0x0400_0000_0000_26f0,
                        0x0400_0000_0000_1dd3,
                        0x0d80_0000_0000_1962,
                    ) => [16.0, 40.0, 60.0, 80.0],
                    _ => return None,
                };
                let difficulty = match self.binding.mode_variables.get(&6751)? {
                    Value::Asset(0x0d80_0000_0000_195e) => 0,
                    Value::Asset(0x0d80_0000_0000_195f) => 1,
                    Value::Asset(0x0d80_0000_0000_26df) => 2,
                    Value::Asset(0x0d80_0000_0000_1960) => 3,
                    _ => return None,
                };
                return Some(Value::Float(amounts[difficulty]));
            }
            if matches!(
                (site.graph, site.node),
                (0x01ca, Some(126)) | (0x00cb | 0x14b1, _)
            ) && crate::pve_encounter::messages::sighting_selector(config)
            {
                return Some(crate::pve_encounter::messages::recipients(
                    &self.control_records.defenders,
                ));
            }
            if matches!(
                (site.graph, site.node),
                (0x01ca, Some(127)) | (0x00cb | 0x14b1, _)
            ) && crate::pve_encounter::messages::self_team_query(config)
            {
                return Some(Value::Integer(i64::from(self.binding.team)));
            }
        }
        if native_shape(config, "STU_A3DEF368", None) {
            Some(Value::Entity(GAME_MODE_ENTITY))
        } else if native_shape(config, "STU_9622CAD6", None) {
            Some(Value::Entity(0))
        } else if native_shape(config, "STU_37F20D24", Some("m_resourceKey"))
            && config.get("m_resourceKey").is_none_or(Json::is_null)
        {
            Some(Value::Asset(self.binding.mode))
        } else if native_shape(config, "STU_A77AC2AC", None) {
            Some(Value::Bool(self.binding.mode == TUTORIAL_MODE))
        } else {
            None
        }
    }
}
