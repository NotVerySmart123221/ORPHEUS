use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntityVectorQuery {
    Forward,
    Right,
    Up,
    EyePosition,
}

const ENTITY_VECTOR_QUERIES: &[(&str, EntityVectorQuery)] = &[
    ("STU_021D01CD", EntityVectorQuery::Forward),
    ("STU_24087C9E", EntityVectorQuery::Forward),
    ("STU_66F3B89E", EntityVectorQuery::Right),
    ("STU_EE66D6C3", EntityVectorQuery::Up),
    ("STU_FC99C77E", EntityVectorQuery::EyePosition),
];

impl EntityVectorQuery {
    fn from_stu_class(class: &str) -> Option<Self> {
        ENTITY_VECTOR_QUERIES
            .iter()
            .find(|&&(name, _)| name == class)
            .map(|&(_, kind)| kind)
    }
}

impl BodyWorld {
    pub(super) fn world_voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        _actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        if !self.actor_voice_available(site) {
            return Ok(None);
        }
        if !targets.is_empty() && !targets.contains(&site.entity) {
            return Ok(Some(0));
        }
        let pick = self.voice_variant_counter;
        self.voice_variant_counter = self.voice_variant_counter.wrapping_add(1);
        let Some((cue, listeners)) = self.spatial_frame.as_deref().and_then(|frame| {
            frame.actor_voice_request(
                site.entity,
                crate::game_combat::ActorVoiceQuery::Stimulus(stimulus.guid),
                &mut |count| pick % count,
            )
        }) else {
            return Ok(Some(0));
        };
        Ok(Some(u32::from(self.queue_room_cue(site, &listeners, cue))))
    }

    pub(super) fn world_route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &crate::script_wire::Variables,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(frame) = self.spatial_frame.as_deref() {
            // The VM's return value describes routing support. A full room
            // outbox rejects this broadcast without invalidating the script.
            let _ = self.script_requests.queue_broadcast_others(
                frame,
                self.entity,
                RoomMessage {
                    id: message,
                    parameters: parameters.clone(),
                },
            );
        }
        true
    }

    pub(super) fn world_apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return false;
        }
        let mut applied = false;
        for &op in ops {
            applied |= self.queue_velocity_change(site, frame, VelocityChange::from_script_op(op));
        }
        applied
    }

    pub(super) fn world_queue_blink(&mut self, site: Site, frame: u32, distance: f64) -> bool {
        if !self.is_player_site(site)
            || self.vitals.death().is_some()
            || !distance.is_finite()
            || distance <= 0.0
        {
            return false;
        }
        let yaw = f64::from(self.movement.yaw) * std::f64::consts::TAU / 65_536.0;
        let (sin, cos) = yaw.sin_cos();
        let forward = [sin, 0.0, cos];
        let right = [cos, 0.0, -sin];
        let [t_right, t_forward] = self.throttles.map(f64::from);
        let dir = if t_right != 0.0 || t_forward != 0.0 {
            let raw = [
                forward[0] * t_forward + right[0] * t_right,
                0.0,
                forward[2] * t_forward + right[2] * t_right,
            ];
            let len = raw[0].hypot(raw[2]);
            if len > 1e-6 {
                [raw[0] / len, 0.0, raw[2] / len]
            } else {
                forward
            }
        } else {
            forward
        };
        let delta = [dir[0] * distance, 0.0, dir[2] * distance];
        let Some(displacement) = crate::script_init::SweptDisplacement::new(delta) else {
            return false;
        };
        self.queue_scripted_motion(site, frame, ScriptedMotion::Sweep(displacement)) == Some(true)
    }

    pub(super) fn world_queue_scripted_motion(
        &mut self,
        site: Site,
        frame: u32,
        motion: ScriptedMotion,
    ) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if self.vitals.death().is_some() || self.scripted_motion.is_some() {
            return Some(false);
        }
        self.scripted_motion = Some((frame, motion));
        Some(true)
    }

    pub(super) fn world_set_cinematic_aim_lock(&mut self, site: Site, active: bool) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if active {
            self.cinematic_aim
                .insert(site, [self.movement.yaw, self.movement.pitch]);
        } else {
            self.cinematic_aim.shift_remove(&site);
        }
        true
    }

    pub(super) fn world_set_captured_aim_lock(
        &mut self,
        site: Site,
        degrees: Option<[f64; 2]>,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if let Some(degrees) = degrees {
            let Some(aim) = crate::linked_aim::unparented_lock(degrees) else {
                return false;
            };
            self.cinematic_aim.insert(site, aim);
        } else {
            self.cinematic_aim.shift_remove(&site);
        }
        true
    }

    pub(super) fn world_set_facing_claim(
        &mut self,
        site: Site,
        record: crate::script_init::AiFacing,
        active: bool,
    ) -> Option<bool> {
        if !self.is_player_site(site) {
            return None;
        }
        if active {
            if record.target != self.entity
                || self.vitals.death().is_some()
                || crate::facing::angles(record.direction).is_none()
            {
                return Some(false);
            }
            self.facing_claims.insert(site, record);
        } else {
            self.facing_claims.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn world_queue_health_change(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
    ) -> bool {
        if !self.is_player_site(site) || !delta.is_finite() || delta == 0.0 {
            return false;
        }
        if self
            .spatial_frame
            .as_deref()
            .is_some_and(|frame| self.script_requests.queue_health(frame, target, delta))
        {
            return true;
        }
        if target == self.entity && delta > 0.0 && self.vitals.death().is_none() {
            self.vitals.heal(delta);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn world_queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
    ) -> bool {
        if !self.is_player_site(site) || !delta.is_finite() {
            return false;
        }
        if delta < 0.0 || impulse.is_some() {
            let damage = (-delta).max(0.0);
            let frame_num = self.movement.frame.unwrap_or(0);
            if let Some(frame) = self.spatial_frame.as_deref() {
                return self.script_requests.queue_contact_damage_with_instigator(
                    frame,
                    frame_num,
                    instigator,
                    damage,
                    loadout,
                    tags,
                    &[(target, impulse)],
                );
            }
            return false;
        }
        if delta > 0.0 {
            return self.queue_health_change(site, target, delta);
        }
        false
    }

    pub(super) fn world_queue_health_changes(
        &mut self,
        site: Site,
        changes: &[(u32, f64)],
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        self.spatial_frame
            .as_deref()
            .is_some_and(|frame| self.script_requests.queue_health_changes(frame, changes))
    }

    pub(super) fn world_queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        self.spatial_frame
            .as_deref()
            .is_some_and(|frame| self.script_requests.queue_message(frame, target, message))
    }

    pub(super) fn world_write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        if !self.is_player_site(site) || target == self.entity {
            return false;
        }
        self.spatial_frame.as_deref().is_some_and(|frame| {
            self.script_requests
                .queue_entity_variable_write(frame, target, variable, value)
        })
    }

    pub(super) fn world_queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: crate::script_init::RoomCue,
    ) -> bool {
        self.is_player_site(site)
            && self.spatial_frame.as_deref().is_some_and(|frame| {
                self.script_requests
                    .queue_cue(frame, site.entity, targets, cue)
            })
    }

    pub(super) fn world_queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        let Some(spatial) = self.spatial_frame.as_deref() else {
            return;
        };
        let Some(generation) = spatial.actor_identity(speaker) else {
            return;
        };
        let tick = self.movement.frame.unwrap_or(0);
        let cooldown_key = (criterion, generation);
        if tick > 0
            && self
                .voice_cooldowns
                .get(&cooldown_key)
                .is_some_and(|&last| tick.saturating_sub(last) < 90)
        {
            return;
        }
        if let Some((cue, listeners)) = spatial.actor_voice_request_with_audience(
            speaker,
            crate::game_combat::ActorVoiceQuery::Criterion(criterion),
            subject,
            audience,
            choose,
        ) {
            if self.script_requests.queue_speaker_cue(
                spatial,
                site.entity,
                speaker,
                &listeners,
                cue,
            ) && tick > 0
            {
                self.voice_cooldowns
                    .retain(|_, last| tick.saturating_sub(*last) < 90);
                self.voice_cooldowns.insert(cooldown_key, tick);
            }
        }
    }

    pub(super) fn world_send_message(
        &mut self,
        site: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if is_junkenstein_mode(self.mode)
            && (site.graph, site.node) == (0x01ca, Some(127))
            && message == SIGHTING
            && self.defenders.contains(&target)
            && self.sightings.len() < MAX_INIT_WORK
        {
            self.sightings.push(DefenderSighting {
                target,
                source: SightingSource {
                    entity: self.entity,
                    position: self.position,
                    tags: SIGHTING_TAGS.map(|tag| self.has_target_tag(site, self.entity, tag)),
                    filter_flags: Some(self.body_filter),
                },
                parameters: parameters.clone(),
            });
            return true;
        }
        // Generic cross-entity message delivery in live rooms (Whip Shot, Chain Hook,
        // Concussion Mine, Halt, Translocator, Resurrect, Ice Wall, Teleporter, etc.).
        if (target == GAME_MODE_ENTITY || target == self.controller) && self.spatial_frame.is_some()
        {
            return true;
        }
        if valid_entity(target) {
            if let Some(frame) = self.spatial_frame.as_deref() {
                let _ = self.script_requests.queue_message(
                    frame,
                    target,
                    crate::script_init::RoomMessage {
                        id: message,
                        parameters: parameters.clone(),
                    },
                );
                return true;
            }
        }
        false
    }

    pub(super) fn world_spawn_pet(
        &mut self,
        site: Site,
        spawn: crate::script_init::PetSpawn,
    ) -> Option<u32> {
        if !self.is_player_site(site) || self.vitals.death().is_some() {
            return None;
        }
        let pet_id = crate::game_combat::next_pet_wire_id();
        if spawn.possessable && self.graphs.entity_body(spawn.definition).is_some() {
            self.spawned_possessables.insert(pet_id, spawn.definition);
            return Some(pet_id);
        }
        let mut pos = spawn.position.unwrap_or(self.position);
        // World-placed pets whose `m_position` resolves to the caster's own feet (e.g.
        // Mei Ice Wall `0x05FE:17`, Torb Turret, barriers with `m_position = self`) should
        // land at the aimed ground point in front of the caster instead of wrapping the caster.
        let rules = crate::hero_ability_rules::HeroAbilityRules::defaults();
        let at_self = (pos[0] - self.position[0]).hypot(pos[2] - self.position[2]) < 0.35;
        if spawn.attach.is_none() && at_self && spawn.definition == rules.ice_wall.entity {
            let aimed = match self.select_landing(site) {
                crate::script_init::LandingSelection::Point(pt) => pt,
                crate::script_init::LandingSelection::Unhandled
                | crate::script_init::LandingSelection::Invalid => {
                    let rad = f64::from(self.movement.yaw) * std::f64::consts::TAU / 65_536.0;
                    let (sin_y, cos_y) = rad.sin_cos();
                    [
                        self.position[0] + sin_y * 6.0,
                        self.position[1],
                        self.position[2] + cos_y * 6.0,
                    ]
                }
            };
            pos = aimed;
        }
        let authored_pools = self.graphs.entity_body(spawn.definition).and_then(|body| {
            crate::game_pools::authored_pools(&self.graphs, body)
                .ok()
                .flatten()
        });
        let max_health = authored_pools
            .map(|p| p.total())
            .filter(|h| *h > 0.0)
            .or_else(|| self.authored_pet_max_health(site.graph));
        let local_offset = spawn.attach.map(|_| {
            if let Some(world_pos) = spawn.position {
                let dx = world_pos[0] - self.position[0];
                let dy = (world_pos[1] - self.position[1]).clamp(0.0, 2.2);
                let dz = world_pos[2] - self.position[2];
                let rad = f64::from(self.movement.yaw) * std::f64::consts::TAU / 65_536.0;
                let (sin, cos) = rad.sin_cos();
                let local_x = (dx * cos - dz * sin).clamp(-2.0, 2.0);
                let mut local_z = (dx * sin + dz * cos).clamp(-2.0, 2.0);
                let y = if spawn.bone_attached {
                    if local_z < 0.85 {
                        local_z = 1.35;
                    }
                    dy.clamp(1.05, 1.45)
                } else {
                    dy
                };
                [local_x, y, local_z]
            } else if spawn.bone_attached {
                [0.0, 1.15, 1.35]
            } else {
                [0.0, 0.0, 0.0]
            }
        });
        let cached_hp = max_health.unwrap_or_else(|| self.vitals.maximum().max(200.0));
        self.pet_positions.insert(pet_id, (pos, cached_hp));
        if let Some(frame) = self.spatial_frame.as_deref() {
            let _ = self.script_requests.queue_spawn_pet(
                frame,
                self.entity,
                pet_id,
                spawn.definition,
                spawn.attach,
                pos,
                self.movement.yaw,
                max_health,
                local_offset,
            );
        }
        Some(pet_id)
    }

    pub(super) fn world_request_corpse_retirement(
        &mut self,
        site: Site,
        entity: u32,
        _phase_exit: bool,
    ) -> bool {
        if !self.is_player_site(site) || !valid_entity(entity) {
            return false;
        }
        if entity == self.entity {
            if let Some(primary) = self.primary_hero_body() {
                if primary != self.body_definition {
                    self.pending_body_swap = Some(primary);
                    return true;
                }
            }
            return false;
        }
        if self.pet_positions.contains_key(&entity)
            || self.spawned_possessables.contains_key(&entity)
        {
            return self.despawn_pet(site, entity);
        }
        false
    }

    pub(super) fn world_set_target_aura(
        &mut self,
        site: Site,
        targets: &[u32],
        effect: u64,
        param: Option<f64>,
        elapsed_ms: u64,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        let rules = crate::hero_ability_rules::HeroAbilityRules::defaults();
        if targets.is_empty() {
            let removed = self.active_auras.remove(&site);
            if let Some(frame) = self.spatial_frame.as_deref() {
                if let Some((prev, prev_effect, _)) = removed {
                    for prev_target in prev {
                        if valid_entity(prev_target) {
                            let _ = self.script_requests.queue_detach_aura_status(
                                frame,
                                prev_target,
                                site,
                                prev_effect,
                            );
                        }
                    }
                }
                if effect == rules.sombra_hack.effect {
                    let _ = self.script_requests.queue_hack_health_pack(
                        frame,
                        self.entity,
                        self.position,
                    );
                }
            }
            return true;
        }
        let previously_latched = self
            .active_auras
            .get(&site)
            .map(|(prev, _, _)| prev.clone())
            .unwrap_or_default();
        self.active_auras
            .insert(site, (targets.to_vec(), effect, param));
        let Some(frame) = self.spatial_frame.as_deref() else {
            return true;
        };
        for &prev_target in &previously_latched {
            if valid_entity(prev_target) && !targets.contains(&prev_target) {
                let _ =
                    self.script_requests
                        .queue_detach_aura_status(frame, prev_target, site, effect);
            }
        }
        let dt = (elapsed_ms as f64 / 1000.0).min(0.05);
        let own_team = crate::match_scene::team_from_spawn_filter(self.body_filter);
        let mut hacked_enemy = false;
        for &target in targets {
            if !valid_entity(target) {
                continue;
            }
            if !previously_latched.contains(&target) {
                let _ = self
                    .script_requests
                    .queue_attach_aura_status(frame, target, site, effect);
            }
            let is_ally = target == self.entity
                || frame
                    .candidates()
                    .iter()
                    .find(|c| c.entity == target)
                    .is_some_and(|c| own_team.is_some() && c.team == own_team);
            if is_ally {
                if dt > 0.0 && rules.is_heal_aura_effect(effect) {
                    if let Some(rate) = param.filter(|r| r.is_finite() && *r > 1.0 && *r <= 300.0) {
                        let _ = self.script_requests.queue_health(frame, target, rate * dt);
                    }
                }
            } else if effect == rules.sombra_hack.effect && !previously_latched.contains(&target) {
                // Authored Sombra Hack interrupt & silence on latch.
                let _ = self.script_requests.queue_stun(
                    frame,
                    target,
                    rules.sombra_hack.interrupt_ticks,
                );
                hacked_enemy = true;
            }
        }
        if effect == rules.sombra_hack.effect && !hacked_enemy && previously_latched.is_empty() {
            let _ = self
                .script_requests
                .queue_hack_health_pack(frame, self.entity, self.position);
        }
        true
    }

    pub(super) fn world_play_script(
        &mut self,
        site: Site,
        target: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        if !self.is_player_site(site) {
            return false;
        }
        if target != self.entity && valid_entity(target) {
            if let Some(ticks) =
                crate::game_combat::extract_play_script_stun_ticks(&self.graphs, &request)
            {
                if let Some(frame) = self.spatial_frame.as_deref() {
                    let _ = self.script_requests.queue_stun(frame, target, ticks);
                }
            }
            if self.graphs.graph(request.graph).is_some()
                && !self.graphs.is_client_only_graph(request.graph)
            {
                if let Some(frame) = self.spatial_frame.as_deref() {
                    if self
                        .script_requests
                        .queue_play_script(frame, site, target, request.clone())
                    {
                        return true;
                    }
                }
            }
            if self.pet_positions.contains_key(&target)
                || self.spawned_possessables.contains_key(&target)
            {
                return true;
            }
        }
        self.graphs.is_client_only_graph(request.graph)
            || self.graphs.graph(request.graph).is_some()
    }

    pub(super) fn world_related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        if !self.is_player_site(site)
            || !valid_entity(self.controller)
            || self.controller == self.entity
        {
            return None;
        }
        if matches!(relation, EntityRelation::OwningController)
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| frame.is_unowned_body(entity) || frame.is_retired(entity))
        {
            return Some(0);
        }
        let host = crate::entity_script_host::EntityHostIdentity {
            body: self.entity,
            controller: self.controller,
            team: 0,
            position: self.position,
            movement: self.movement,
        };
        if let Some(resolved) = crate::entity_script_host::EntityScriptHost::resolve_relation(
            host,
            relation,
            entity,
            self.in_transfer_startup,
        ) {
            return Some(resolved);
        }
        match relation {
            EntityRelation::OwningController => {
                self.spatial_frame.as_deref()?.actor_controller(entity)
            }
            EntityRelation::PossessedBody if !valid_entity(entity) => Some(0),
            EntityRelation::ControllerBodyField if entity == self.controller => Some(self.entity),
            EntityRelation::ControllerBodyField
                if entity == self.entity || !valid_entity(entity) =>
            {
                Some(0)
            }
            // Human bodies and live room actors have no separate AI control entity.
            EntityRelation::AiControlEntity
                if entity == self.entity || self.spatial_frame.is_some() =>
            {
                Some(0)
            }
            _ => None,
        }
    }

    pub(super) fn world_native(&mut self, site: Site, config: &Json) -> Option<Value> {
        if self.is_player_site(site)
            && config
                .get("m_entity")
                .is_some_and(|entity| native_shape(entity, "STU_B5A0CAF0", None))
        {
            if let Some(kind) = config
                .get("$")
                .and_then(Json::as_str)
                .and_then(EntityVectorQuery::from_stu_class)
            {
                let yaw = f64::from(self.movement.yaw) * std::f64::consts::TAU / 65_536.0;
                let (sin, cos) = yaw.sin_cos();
                let vector = match kind {
                    EntityVectorQuery::Forward => [sin, 0.0, cos],
                    EntityVectorQuery::Right => [cos, 0.0, -sin],
                    EntityVectorQuery::Up => [0.0, 1.0, 0.0],
                    EntityVectorQuery::EyePosition => self.eye_position.unwrap_or(self.position),
                };
                return Some(Value::Vector(vector.map(|v| f64::from(v as f32))));
            }
        }

        if self.is_player_site(site) {
            if crate::pve_encounter::messages::sighting_selector(config) {
                if !self.defenders.is_empty() {
                    return Some(crate::pve_encounter::messages::recipients(&self.defenders));
                }
                if let Some(frame) = self.spatial_frame.as_deref() {
                    let bits = (self.body_filter >> 23) & 31;
                    let own_team = (bits != 0).then(|| bits.trailing_zeros() as u8);
                    let allies: Vec<Value> = frame
                        .candidates()
                        .iter()
                        .filter(|c| {
                            c.entity != self.entity && own_team.is_some() && c.team == own_team
                        })
                        .map(|c| Value::Entity(c.entity))
                        .collect();
                    return Some(Value::Array(allies));
                }
            }
            if crate::pve_encounter::messages::self_team_query(config) {
                let team = (self.body_filter >> 23) & 31;
                return Some(Value::Integer(if team == 0 {
                    -1
                } else {
                    i64::from(team.trailing_zeros())
                }));
            }
        }
        match config.get("$")?.as_str()? {
            "STU_1FF67CA6" => Some(Value::Entity(self.entity)),
            "STU_310D6529" => {
                const THROTTLE_UNIT: f32 = 1.0 / 127.0;
                let [right, forward] = self
                    .throttles
                    .map(|byte| f64::from(f32::from(byte) * THROTTLE_UNIT));
                Some(Value::Vector([right, forward, 0.0]))
            }
            "STU_F4C77F4A"
                if self.is_player_site(site)
                    && self.mode != 0
                    && self
                        .related_entity(site, EntityRelation::OwningController, self.entity)
                        .is_some()
                    && crate::script_expr::native_fields(config, &["m_4BA4C058", "m_value"])
                    && config["m_4BA4C058"].as_u64() == Some(1) =>
            {
                // The scoped current-mode query compares a room-wide fact against
                // game-mode GUIDs. Other nested expressions may depend on the owner.
                let inner = config.get("m_value")?;
                if !native_shape(inner, "STU_37F20D24", Some("m_resourceKey"))
                    || inner.get("m_resourceKey") != Some(&Json::Null)
                {
                    return None;
                }
                self.native(site, inner)
            }
            "STU_37F20D24" => Some(Value::Asset(self.mode)),
            "STU_A3DEF368"
                if self.is_player_site(site)
                    && native_shape(config, "STU_A3DEF368", None)
                    && self.entity_exists(GAME_MODE_ENTITY) == Some(true) =>
            {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_E72F6348"
                if self.is_player_site(site)
                    && self.entity_exists(GAME_MODE_ENTITY) == Some(false)
                    && native_shape(config, "STU_E72F6348", Some("m_entity"))
                    && config
                        .get("m_entity")
                        .is_some_and(|mode| native_shape(mode, "STU_A3DEF368", None)) =>
            {
                // An existence check still has an answer when the mode
                // supplies no script entity for the bare selector to return.
                Some(Value::Bool(false))
            }
            "STU_4A101787" => Some(Value::Bool(false)),
            "STU_D3685C04"
                if self.is_player_site(site) && native_shape(config, "STU_D3685C04", None) =>
            {
                Some(Value::Bool(false))
            }
            "STU_ED45C5E8"
                if self.is_player_site(site)
                    && config
                        .get("m_B2ABF4FF")
                        .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None)) =>
            {
                let max_range = config
                    .pointer("/m_2BA6230F/m_value")
                    .and_then(Json::as_f64)
                    .unwrap_or(0.0);
                let allies: Vec<Value> = if let Some(frame) = self.spatial_frame.as_deref() {
                    let bits = (self.body_filter >> 23) & 31;
                    let own_team = (bits != 0).then(|| bits.trailing_zeros() as u8);
                    frame
                        .candidates()
                        .iter()
                        .filter(|c| {
                            if c.entity == self.entity || own_team.is_none() || c.team != own_team {
                                return false;
                            }
                            if max_range > 0.0 {
                                let dx = c.position[0] - self.position[0];
                                let dy = c.position[1] - self.position[1];
                                let dz = c.position[2] - self.position[2];
                                dx.hypot(dy).hypot(dz) <= max_range
                            } else {
                                true
                            }
                        })
                        .map(|c| Value::Entity(c.entity))
                        .collect()
                } else {
                    Vec::new()
                };
                Some(Value::Array(allies))
            }
            "STU_65ABFCCC"
                if self.is_player_site(site)
                    && config
                        .get("m_target")
                        .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None)) =>
            {
                Some(Value::Null)
            }
            "STU_A77AC2AC"
                if self.is_player_site(site)
                    && self.mode != 0
                    && native_shape(config, "STU_A77AC2AC", None) =>
            {
                Some(Value::Bool(self.mode == TUTORIAL_MODE))
            }
            // The reference has no model for this entity selector and
            // defaults it to None. It never reaches the 01CA site where the
            // owner VM meets it, and that graph handles the message it sends
            // to the selection, so None probably drops a local delivery. Only
            // the all-false form around the owner is answered; the original
            // selection is unverified.
            "STU_ED45C5E8"
                if self.is_player_site(site)
                    && self.mode != 0
                    && crate::script_expr::is_zeroed_owner_selector(config) =>
            {
                Some(Value::Null)
            }
            _ => None,
        }
    }
}
