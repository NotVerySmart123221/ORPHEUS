use super::*;

impl RoomSimulation {
    pub fn queue_defender_message(&mut self, message: DefenderMessage) -> bool {
        if self.events().defender_messages.len() >= crate::script_init::MAX_INIT_WORK {
            return false;
        }
        self.events_mut().defender_messages.push(message);
        true
    }

    pub fn queue_enemy_result(&mut self, parameters: &crate::script_wire::Variables) {
        let handles: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for handle in handles {
            let state = self
                .world
                .get_mut::<BotState>(handle)
                .expect("live bot handle")
                .into_inner();
            let Some(enemy) = state.enemy.as_mut().filter(|enemy| enemy.fault.is_none()) else {
                continue;
            };
            let body = &mut enemy.scripts.body;
            let graphs = body.graph_store();
            if body.snapshot().is_some_and(|snapshot| {
                snapshot.instances.values().any(|instance| {
                    graphs.graph(instance.graph).is_some_and(|g| {
                        g.entries.iter().filter_map(|&pos| g.node(pos?)).any(|n| {
                            n.game_message_id()
                                == Some(crate::pve_encounter::messages::ENCOUNTER_RESULT)
                        })
                    })
                })
            }) {
                if let Err(error) = body.queue_entity_message_from(
                    crate::world::GAME_MODE_ENTITY,
                    crate::pve_encounter::messages::ENCOUNTER_RESULT,
                    parameters.clone(),
                ) {
                    eprintln!(
                        "enemy {} result delivery failed: {error}",
                        enemy.binding.body
                    );
                    enemy.halt(&mut state.bot, error.to_string());
                }
            }
        }
    }

    pub fn take_defender_messages(&mut self) -> Vec<DefenderMessage> {
        let mut messages = std::mem::take(&mut self.events_mut().defender_messages);
        let handles: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for handle in handles {
            let state = self
                .world
                .get_mut::<BotState>(handle)
                .expect("live bot handle");
            if let Some(enemy) = &mut state.into_inner().enemy {
                messages.extend(enemy.scripts.take_defender_messages());
            }
        }
        messages
    }

    pub fn queue_mode_voice(&mut self, request: crate::pve_encounter::voice::VoiceRequest) {
        self.events_mut().mode_voice_requests.push(request);
    }

    pub fn take_encounter_voice_requests(
        &mut self,
    ) -> Vec<crate::pve_encounter::voice::VoiceRequest> {
        let mut requests = self.take_gate_voice_requests();
        requests.extend(std::mem::take(&mut self.events_mut().mode_voice_requests));
        let handles: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        requests.extend(
            handles
                .into_iter()
                .filter_map(|handle| {
                    self.world
                        .get_mut::<BotState>(handle)
                        .expect("live bot handle")
                        .into_inner()
                        .enemy
                        .as_mut()
                        .map(|enemy| enemy.scripts.take_voice_requests())
                })
                .flatten(),
        );
        requests
    }

    pub fn activate_combat(&mut self) {
        self.config_mut().combat_active = true;
    }

    pub(in crate::game_combat) fn record_poses(
        &mut self,
        queries: &BotQueries<'_>,
        tick: u32,
    ) -> Result<(), CombatError> {
        let bots: Vec<(u32, Entity)> = self
            .actors_index()
            .by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (wire, entity) in bots {
            let state = self
                .world
                .get_mut::<BotState>(entity)
                .ok_or(CombatError::MissingBot { wire, entity })?;
            check_bot_identity(wire, &state)?;
            if state.bot.spawn_hitbox_ready(tick) {
                let state = state.into_inner();
                state.history.record(tick, queries.target(&state.bot));
            }
        }
        self.record_player_poses(tick);
        Ok(())
    }

    pub(super) fn actor_combat_modifiers(&self, wire: u32) -> (f64, f64, f64, f64, bool) {
        if let Some(&entity) = self.actors_index().players_by_wire.get(&wire) {
            if let Some(player) = self.world.get::<PlayerBodyState>(entity) {
                if let Some(runtime) = player.runtime.as_deref() {
                    return runtime.combat_modifiers();
                }
            }
        }
        if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
            if let Some(bot) = self.world.get::<BotState>(entity) {
                if let Some(script) = bot.stock_script.as_ref() {
                    return script.combat_modifiers();
                }
            }
        }
        (1.0, 1.0, 1.0, 1.0, false)
    }

    pub(super) fn check_player_deflect(
        &self,
        target_wire: u32,
        incoming_dir: Vec3,
    ) -> Option<(bool, Vec3, Vec3)> {
        let &entity = self.actors_index().players_by_wire.get(&target_wire)?;
        let player = self.world.get::<PlayerBodyState>(entity)?;
        if !player.alive() {
            return None;
        }
        let deflect = player.runtime.as_deref()?.deflect_state()?;
        let pose = player.mover.pose();
        let aim = crate::game_hitscan::direction_for_angles(pose.yaw, pose.pitch);
        let in_len = crate::static_ray::norm(incoming_dir);
        if in_len > 1e-5 {
            // Incoming projectile travels toward defender, so `-incoming_dir` points back at shooter.
            let dot =
                (-incoming_dir[0] * aim[0] - incoming_dir[1] * aim[1] - incoming_dir[2] * aim[2])
                    / in_len;
            let min_dot = deflect.half_angle_deg.to_radians().cos();
            if dot < min_dot {
                return None;
            }
        }
        let eye = player.script_eye_position().unwrap_or(pose.position);
        Some((deflect.reflect, eye, aim))
    }

    pub(super) fn is_biotic_over_time_status_effect(&self, effect_guid: Option<u64>) -> bool {
        let Some(effect_guid) = effect_guid else {
            return false;
        };
        let Some(graph_id) = self.config().status_scripts.graph_for(effect_guid) else {
            return false;
        };
        let Some((store, _)) = self.config().script_graphs.as_ref() else {
            return false;
        };
        let Some(root_graph) = store.graph(graph_id) else {
            return false;
        };
        let has_dual_over_time = |g: &crate::script_graph::Graph| -> bool {
            let mut has_dmg = false;
            let mut has_heal = false;
            for node in &g.nodes {
                if node.class != "STUStatescriptStateModifyHealth" {
                    continue;
                }
                if node
                    .fields
                    .get("m_8B707686")
                    .and_then(serde_json::Value::as_u64)
                    != Some(1)
                {
                    continue;
                }
                let kind = node
                    .fields
                    .pointer("/m_modifyHealth/m_93CDFD2F")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                if kind == 1 {
                    has_dmg = true;
                } else {
                    has_heal = true;
                }
            }
            has_dmg && has_heal
        };
        if has_dual_over_time(root_graph) {
            return true;
        }
        root_graph.nodes.iter().any(|node| {
            if node.class != "STUStatescriptActionPlayScript" {
                return false;
            }
            node.fields
                .pointer("/m_script/m_graph")
                .and_then(serde_json::Value::as_str)
                .and_then(orpheus_core::parse_guid)
                .map(|guid| (guid & 0xffff_ffff) as u32)
                .and_then(|child_id| store.graph(child_id))
                .is_some_and(has_dual_over_time)
        })
    }

    pub(super) fn actor_team(&self, wire: u32) -> Option<u8> {
        if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
            return self.world.get::<BotState>(entity).map(|s| s.bot.spawn.team);
        }
        if let Some(&entity) = self.actors_index().players_by_wire.get(&wire) {
            return self.world.get::<PlayerBodyState>(entity).map(|s| s.team);
        }
        None
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hitscan(
        &mut self,
        queries: &BotQueries<'_>,
        shot: PosedHitscan,
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
    ) -> Result<Option<BotHit>, CombatError> {
        self.hitscan_with_policy(
            queries,
            shot,
            crate::game_hitscan::HitTargetPolicy::default(),
            context,
            visible,
        )
    }

    pub fn hitscan_with_policy(
        &mut self,
        queries: &BotQueries<'_>,
        shot: PosedHitscan,
        policy: crate::game_hitscan::HitTargetPolicy,
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
    ) -> Result<Option<BotHit>, CombatError> {
        let shooter_owner = policy
            .affects_enemies
            .then(|| {
                self.resolve_player_owner(shot.source)
                    .map(|(owner, _)| owner)
            })
            .flatten();
        if let Some(owner) = shooter_owner {
            self.services_mut()
                .scoreboard
                .record_shot_fired(owner, Self::sim_now_secs(context.tick));
        }
        let view = ViewFrame::from_command(&shot.command, context.quanta);
        let ray = HitscanShot::with_direction(shot.origin, shot.direction, shot.reach, shot.hit);
        // Scene order breaks exact ray ties.
        #[cfg(feature = "lua-mods")]
        let ffa = queries.free_for_all() || self.mod_friendly_fire();
        #[cfg(not(feature = "lua-mods"))]
        let ffa = queries.free_for_all();
        let mut candidates = Vec::with_capacity(
            self.actors_index().by_wire.len() + self.actors_index().players_by_wire.len(),
        );
        for state in self.states() {
            let state = state?;
            let bot = &state.bot;
            if bot.dead
                || bot.entity == shot.source
                || !bot.spawn_hitbox_ready(context.tick)
                || !visible(bot.entity)
            {
                continue;
            }
            let same_team = !ffa && bot.spawn.team == context.team;
            let allowed = if same_team {
                policy.affects_allies
            } else {
                policy.affects_enemies
            };
            if !allowed {
                continue;
            }
            if let Some(pose) = state.history.at(view, queries.target(bot)) {
                candidates.push((
                    bot.entity,
                    queries.hurt_pose(bot.spawn.body, pose).with_stance(
                        crate::game_hitscan::SkeletalStance {
                            yaw: bot.yaw.round_ties_even() as i32,
                            speed: bot.velocity[0].hypot(bot.velocity[2]),
                            crouched: false,
                            head_protected: false,
                            posture: crate::game_hitscan::HurtPosture::Standard,
                        },
                    ),
                ));
            }
        }
        self.push_player_hitscan_candidates_with_policy(
            shot.source,
            context.team,
            policy,
            queries,
            view,
            &visible,
            &mut candidates,
        );
        if self
            .detonate_owner_deployable_ray(
                shot.source,
                context.team,
                ffa,
                ray.origin,
                ray.direction,
                ray.reach,
                context.tick,
                context.now,
            )
            .is_some()
        {
            return Ok(None);
        }
        let barrier_probe = if policy.affects_enemies
            && (!self.actors_index().pet_entities.is_empty()
                || !self.actors_index().deployable_entities.is_empty())
        {
            self.probe_barrier_ray(
                Some(context.team),
                ffa,
                ray.origin,
                ray.direction,
                ray.reach,
            )
        } else {
            None
        };
        let effective_reach = barrier_probe.map_or(ray.reach, |(_, _, d, _)| d);
        let ray =
            HitscanShot::with_direction(shot.origin, shot.direction, effective_reach, shot.hit);
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        let mut blocking_wall = None;
        let mut last_wall = None;
        let mut breakable_hits = Vec::new();
        let Some(impact) = ray.resolve_combat(candidates, |origin, direction, reach| {
            let weapon_hit = queries.combat_weapon_ray(origin, direction, reach)?;
            breakable_hits = weapon_hit.breakables;
            last_wall = weapon_hit.wall;
            #[cfg(any(test, feature = "inspector", feature = "test-support"))]
            {
                blocking_wall = weapon_hit.wall.filter(|hit| hit.distance < reach);
            }
            Ok(weapon_hit.wall.map(|hit| hit.distance))
        })?
        else {
            let wall = if last_wall.is_some() || !breakable_hits.is_empty() {
                for (dist, placement) in breakable_hits {
                    let limit = last_wall.map_or(ray.reach, |w| w.distance);
                    if dist <= limit {
                        queries.mark_breakable(placement);
                    }
                }
                last_wall
            } else {
                queries
                    .combat_weapon_ray(ray.origin, ray.direction, ray.reach)
                    .ok()
                    .and_then(|hit| {
                        for (dist, placement) in hit.breakables {
                            let limit = hit.wall.map_or(ray.reach, |w| w.distance);
                            if dist <= limit {
                                queries.mark_breakable(placement);
                            }
                        }
                        hit.wall
                    })
            };
            let wall_dist = wall.map_or(ray.reach, |s| s.distance);
            if let Some((b_wire, b_is_pet, b_dist, _)) = barrier_probe {
                if b_dist <= wall_dist {
                    let dmg = shot.hit.damage_at(b_dist, false);
                    let (out_dmg, _, _, _, _) = self.actor_combat_modifiers(shot.source);
                    self.damage_barrier_or_deployable(
                        b_wire,
                        b_is_pet,
                        dmg * out_dmg,
                        shot.source,
                        context.tick,
                        context.now,
                    );
                }
            }
            #[cfg(any(test, feature = "inspector", feature = "test-support"))]
            {
                let wall = blocking_wall.or(wall);
                let (hit, end) = match wall {
                    Some(surface) => ("world", surface.point),
                    None => (
                        "none",
                        crate::static_ray::along(ray.origin, ray.direction, ray.reach),
                    ),
                };
                self.record_debug_ray(crate::game_debug::DebugRay {
                    tick: context.tick,
                    source: shot.source,
                    kind: "hitscan",
                    origin: ray.origin,
                    end,
                    hit,
                    target: None,
                    critical: false,
                    surface: wall.map(|surface| crate::game_debug::DebugRaySurface {
                        geometry: queries.combat_ray_geometry(),
                        mask: surface.mask,
                        surface_flags: surface.surface,
                        normal: surface.normal,
                        cache_source: queries.combat_ray_source(surface),
                    }),
                    script: None,
                });
            }
            let prop_reach = wall.map_or(ray.reach, |surface| surface.distance);
            self.services_mut().interactive_props.hit_prop_by_ray(
                ray.origin,
                ray.direction,
                prop_reach,
                12.0,
            );
            return Ok(None);
        };
        self.services_mut().interactive_props.hit_prop_by_ray(
            ray.origin,
            ray.direction,
            impact.distance,
            12.0,
        );
        for (dist, placement) in breakable_hits {
            if dist <= impact.distance {
                queries.mark_breakable(placement);
            }
        }
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        self.record_debug_ray(crate::game_debug::DebugRay {
            tick: context.tick,
            source: shot.source,
            kind: "hitscan",
            origin: ray.origin,
            end: crate::static_ray::along(ray.origin, ray.direction, impact.distance),
            hit: "actor",
            target: Some(impact.entity),
            critical: impact.critical,
            surface: None,
            script: None,
        });
        let is_ally_heal = policy.healing
            || (policy.affects_allies
                && !ffa
                && self.actor_team(impact.entity) == Some(context.team));
        let is_over_time_dart = self.is_biotic_over_time_status_effect(policy.status_effect);
        if is_ally_heal {
            let death = Death {
                time: context.now.as_secs_f64(),
                frame: context.tick,
                killer: shot.source,
            };
            let instant_heal = if is_over_time_dart {
                let rem = impact.damage * 0.75;
                if let Some(mut entry) = self.actor_status_mut(impact.entity) {
                    entry.hot_ticks = 37;
                    entry.hot_per_tick = rem / 37.0;
                    entry.hot_source = shot.source;
                }
                impact.damage * 0.25
            } else {
                impact.damage
            };
            if let Some(outcome) = self.apply_health(
                impact.entity,
                HealthEffect::Heal(instant_heal),
                death,
                context.now,
                None,
            )? {
                if outcome.delta > 0.0 {
                    self.deliver_applied_heal(shot.source, impact.entity, outcome.delta);
                }
            }
            return Ok(None);
        }
        if let Some(owner) = shooter_owner {
            self.services_mut()
                .scoreboard
                .record_shot_hit(owner, Self::sim_now_secs(context.tick));
        }
        if is_over_time_dart {
            let mut dot_impact = impact;
            dot_impact.damage = impact.damage * 0.25;
            let rem = impact.damage * 0.75;
            if let Some(mut entry) = self.actor_status_mut(impact.entity) {
                entry.dot_ticks = 37;
                entry.dot_per_tick = rem / 37.0;
                entry.dot_source = shot.source;
            }
            if self
                .actors_index()
                .players_by_wire
                .contains_key(&impact.entity)
            {
                return self.apply_player_impact(
                    shot.source,
                    shot.shot_frame,
                    context,
                    &dot_impact,
                );
            }
            return self.apply_bot_impact(shot.source, shot.shot_frame, context, &dot_impact);
        }
        if self
            .actors_index()
            .players_by_wire
            .contains_key(&impact.entity)
        {
            if let Some((reflect, _, _)) = self.check_player_deflect(impact.entity, shot.direction)
            {
                if reflect && impact.damage > 0.0 && shot.source != impact.entity {
                    let death = Death {
                        time: context.now.as_secs_f64(),
                        frame: context.tick,
                        killer: impact.entity,
                    };
                    let _ = self.apply_health(
                        shot.source,
                        HealthEffect::Damage(impact.damage),
                        death,
                        context.now,
                        None,
                    );
                }
                return Ok(None);
            }
            return self.apply_player_impact(shot.source, shot.shot_frame, context, &impact);
        }
        self.apply_bot_impact(shot.source, shot.shot_frame, context, &impact)
    }

    #[cfg(test)]
    pub fn heal_bots(
        &mut self,
        queries: &BotQueries<'_>,
        team: u8,
        pulses: &[HealingPulse],
    ) -> Result<Vec<EntityUpdate>, CombatError> {
        let start = self.events().scripted_health.len();
        self.heal_allies(queries, team, None, None, pulses)?;
        Ok(self.events_mut().scripted_health.split_off(start))
    }

    pub fn heal_allies(
        &mut self,
        queries: &BotQueries<'_>,
        team: u8,
        skip_player_wire: Option<u32>,
        field_owner: Option<BodyId>,
        pulses: &[HealingPulse],
    ) -> Result<(), CombatError> {
        if queries.free_for_all() || pulses.is_empty() {
            return Ok(());
        }
        self.activate_combat();
        let source = field_owner
            .filter(|&id| self.player_body(id).is_some())
            .and_then(|id| self.sample_health_body(id.entity));
        #[cfg(feature = "lua-mods")]
        let healing_scale = self.mod_healing_scale();
        let source_out_heal =
            field_owner.map_or(1.0, |id| self.actor_combat_modifiers(id.entity).2);
        let current_tick = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map_or(0, |(tick, _)| *tick);
        let mut credited_heals = Vec::new();
        let bots: Vec<(u32, Entity)> = self
            .actors_index()
            .by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (wire, entity) in bots {
            let status_scale = match self.actor_status(wire) {
                Some(status)
                    if status
                        .anti_heal_until
                        .is_some_and(|until| current_tick < until) =>
                {
                    0.0
                }
                Some(status)
                    if status
                        .heal_boost_until
                        .is_some_and(|until| current_tick < until) =>
                {
                    1.5
                }
                _ => 1.0,
            };
            if status_scale <= 0.0 {
                continue;
            }
            let (_, _, _, victim_in_heal, _) = self.actor_combat_modifiers(wire);
            let state = self
                .world
                .get_mut::<BotState>(entity)
                .ok_or(CombatError::MissingBot { wire, entity })?
                .into_inner();
            check_bot_identity(wire, state)?;
            let bot = &state.bot;
            if bot.dead || bot.spawn.team != team {
                continue;
            }
            let amount = HealingPulse::total_at(pulses, queries.target(bot))
                * source_out_heal
                * victim_in_heal
                * status_scale;
            #[cfg(feature = "lua-mods")]
            let amount = amount * healing_scale;
            let healed = state.vitals.heal(amount);
            if healed <= 0.0 {
                continue;
            }
            if let Some(script) = &mut state.stock_script {
                script.on_heal(source.map_or(0, |s| s.wire), state.vitals.total(), healed);
            }
            let update = bot_health_update(state, false);
            self.events_mut().scripted_health.push(update);
            if let Some(owner_body) = source {
                credited_heals.push((owner_body.wire, wire, healed));
            }
            let target = SampledBody { wire, entity };
            let room_status = self.sample_health_target_room_status(target);
            self.world.resource_scope(
                |world, mut services: bevy_ecs::world::Mut<'_, RoomServicesResource>| {
                    services.health_events.stage(
                        source,
                        target,
                        healed,
                        false,
                        HealthEventContext {
                            world,
                            damage: None,
                        },
                        room_status,
                    );
                },
            );
        }
        for (healer, target, healed) in credited_heals {
            self.deliver_applied_heal(healer, target, healed);
        }
        self.heal_player_bodies(team, skip_player_wire, source, pulses);
        Ok(())
    }

    pub(in crate::game_combat) fn weapon_targets(
        &self,
        queries: &BotQueries<'_>,
        tick: u32,
    ) -> Result<Vec<WeaponTarget>, CombatError> {
        let mut targets = Vec::with_capacity(
            self.actors_index().by_wire.len() + self.actors_index().players_by_wire.len(),
        );
        for state in self.states() {
            let bot = &state?.bot;
            if bot.spawn_hitbox_ready(tick) {
                targets.push(WeaponTarget {
                    wire: bot.entity,
                    team: bot.spawn.team,
                    pose: queries
                        .hurt_pose(bot.spawn.body, queries.target(bot))
                        .with_stance(crate::game_hitscan::SkeletalStance {
                            yaw: bot.yaw.round_ties_even() as i32,
                            speed: bot.velocity[0].hypot(bot.velocity[2]),
                            crouched: false,
                            head_protected: false,
                            posture: crate::game_hitscan::HurtPosture::Standard,
                        }),
                });
            }
        }
        self.extend_player_weapon_targets(queries, &mut targets);
        Ok(targets)
    }

    pub(in crate::game_combat) fn npc_weapon_targets(
        &self,
        queries: &BotQueries<'_>,
        tick: u32,
    ) -> Result<Vec<WeaponTarget>, CombatError> {
        let targets = self.weapon_targets(queries, tick)?;
        #[cfg(test)]
        let targets = {
            let mut targets = targets;
            targets.extend(
                self.events()
                    .external_targets
                    .iter()
                    .flatten()
                    .filter(|target| target.alive)
                    .map(|target| WeaponTarget {
                        wire: target.entity,
                        team: target.team,
                        pose: target.pose.into(),
                    }),
            );
            targets
        };
        Ok(targets)
    }

    pub fn advance_projectiles(
        &mut self,
        queries: &BotQueries<'_>,
        connection: u32,
        owner: BodyId,
        launches: Vec<AdmittedFlight>,
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
    ) -> Result<(Vec<FlightOutcome>, Vec<BotHit>), CombatError> {
        if !self.player_body_generation_current(owner) {
            return Ok((Vec::new(), Vec::new()));
        }
        if let Some((batch_owner, batch_order)) =
            self.player_flight_entities_by_connection(connection)
        {
            // Body generations are monotonic within a live connection. Late
            // work cannot inspect, advance or retire the replacement's batch.
            if owner.generation < batch_owner.generation {
                return Ok((Vec::new(), Vec::new()));
            }
            if owner.generation == batch_owner.generation && owner.entity != batch_owner.entity {
                return Err(CombatError::FlightOwnerIdentity {
                    connection,
                    generation: owner.generation,
                    expected: batch_owner.entity,
                    actual: owner.entity,
                });
            }
            for entity in batch_order {
                if self.world.get::<AdmittedFlight>(entity).is_none() {
                    return Err(CombatError::MissingFlight { connection, entity });
                }
            }
            if batch_owner != owner {
                self.retire_projectiles(connection);
            }
        }
        let proj_shooter_owner = self.resolve_player_owner(owner.entity).map(|(o, _)| o);
        if let Some(p_owner) = proj_shooter_owner {
            let now_secs = Self::sim_now_secs(context.tick);
            for launch in &launches {
                if launch.flight.target_policy().affects_enemies {
                    self.services_mut()
                        .scoreboard
                        .record_shot_fired(p_owner, now_secs);
                }
            }
        }
        self.spawn_admitted_launches(connection, owner, launches);
        let order = self
            .player_flight_entities_by_connection(connection)
            .map_or_else(Vec::new, |(_, order)| order);
        let mut outcomes = Vec::new();
        let mut hits = Vec::new();
        if order.is_empty() {
            return Ok((outcomes, hits));
        }

        self.activate_combat();
        #[cfg(feature = "lua-mods")]
        let ffa = queries.free_for_all() || self.mod_friendly_fire();
        #[cfg(not(feature = "lua-mods"))]
        let ffa = queries.free_for_all();
        let all_weapon_targets = self.weapon_targets(queries, context.tick)?;
        let mut killed_in_tick: Vec<u32> = Vec::new();
        let mut candidates: Vec<(u32, crate::game_hitscan::HurtPose)> =
            Vec::with_capacity(all_weapon_targets.len());
        for entity in order {
            let (policy, piercing, mine_handoff) = self.world.get::<AdmittedFlight>(entity).map_or(
                (Default::default(), false, false),
                |active| {
                    (
                        active.flight.target_policy(),
                        active.flight.is_piercing(),
                        active.mine.is_some(),
                    )
                },
            );
            candidates.clear();
            for target in &all_weapon_targets {
                if !visible(target.wire)
                    || target.wire == owner.entity
                    || killed_in_tick.contains(&target.wire)
                {
                    continue;
                }
                let same_team = !ffa && target.team == context.team;
                let allowed = if same_team {
                    policy.affects_allies
                } else {
                    policy.affects_enemies
                };
                // A thrown mine ignores actors: the reference lane ray-casts
                // the solid world only, and its shot never detonates on a
                // contact the client cannot have predicted.
                if allowed && !mine_handoff {
                    candidates.push((target.wire, target.pose.clone()));
                }
            }
            // The shooter can receive splash (or self-heal splash) without blocking its own flight.
            let shooter = if self
                .world
                .get::<AdmittedFlight>(entity)
                .is_some_and(|active| active.flight.affects_shooter())
            {
                self.player_body(owner)
                    .filter(|state| state.alive())
                    .map(|state| {
                        (
                            owner.entity,
                            queries.hurt_pose(state.body_template, state.target_pose()),
                        )
                    })
            } else {
                None
            };
            let check_barriers = !piercing
                && !mine_handoff
                && policy.affects_enemies
                && (!self.actors_index().pet_entities.is_empty()
                    || !self.actors_index().deployable_entities.is_empty());
            let barrier_entries = if check_barriers {
                self.barrier_probe_entries()
            } else {
                Vec::new()
            };
            let mut hit_barrier: Option<(u32, bool, f64)> = None;
            let (
                token,
                launch_frame,
                stun,
                hit_effect,
                impact_spawn,
                mine,
                blast_radius,
                direct_effect,
                blast_effect,
                proj_barrier_damage,
                proj_dir,
                piercing_impacts,
                result,
            ) = {
                let barrier_probe_fn = |origin: Vec3, direction: Vec3, reach: f64| {
                    if check_barriers {
                        Self::probe_barrier_ray_entries(
                            &barrier_entries,
                            Some(context.team),
                            ffa,
                            origin,
                            direction,
                            reach,
                        )
                    } else {
                        None
                    }
                };
                let mut active = self
                    .world
                    .get_mut::<AdmittedFlight>(entity)
                    .ok_or(CombatError::MissingFlight { connection, entity })?;
                let blast_radius = active.flight.blast_radius();
                let direct_effect = active.flight.direct_effect();
                let blast_effect = active.flight.blast_effect();
                let proj_barrier_damage = active.flight.barrier_impact_damage();
                let proj_dir = active.flight.velocity();
                let result = active.flight.advance_combat(
                    context.tick,
                    &candidates,
                    shooter,
                    |origin, direction, reach, radius| {
                        let world_hit =
                            queries.projectile_wall(origin, direction, reach, radius)?;
                        let limit = world_hit.map_or(reach, |w| w.distance);
                        if let Some((b_wire, b_is_pet, b_dist, b_normal)) =
                            barrier_probe_fn(origin, direction, limit)
                        {
                            hit_barrier = Some((b_wire, b_is_pet, b_dist));
                            return Ok(Some(crate::static_ray::SurfaceHit {
                                distance: b_dist,
                                normal: b_normal,
                            }));
                        }
                        Ok(world_hit)
                    },
                );
                let piercing_impacts = active.flight.drain_piercing_impacts();
                (
                    active.token,
                    active.launch_frame,
                    active.stun,
                    active.hit_effect,
                    active.impact_spawn,
                    active.mine,
                    blast_radius,
                    direct_effect,
                    blast_effect,
                    proj_barrier_damage,
                    proj_dir,
                    piercing_impacts,
                    result,
                )
            };
            if let (Some((b_wire, b_is_pet, _)), Ok(Some(end))) = (hit_barrier, &result) {
                if end.impact && end.contact.is_none() && proj_barrier_damage > 0.0 {
                    let (out_dmg, _, _, _, _) = self.actor_combat_modifiers(owner.entity);
                    self.damage_barrier_or_deployable(
                        b_wire,
                        b_is_pet,
                        proj_barrier_damage * out_dmg,
                        owner.entity,
                        context.tick,
                        context.now,
                    );
                }
            }
            for impact in &piercing_impacts {
                let is_ally_heal = policy.healing
                    || (policy.affects_allies
                        && !ffa
                        && self.actor_team(impact.entity) == Some(context.team));
                if is_ally_heal {
                    let death = Death {
                        time: context.now.as_secs_f64(),
                        frame: context.tick,
                        killer: owner.entity,
                    };
                    if let Some(outcome) = self.apply_health(
                        impact.entity,
                        HealthEffect::Heal(impact.damage),
                        death,
                        context.now,
                        None,
                    )? {
                        if outcome.delta > 0.0 {
                            self.deliver_applied_heal(owner.entity, impact.entity, outcome.delta);
                        }
                    }
                } else if self
                    .actors_index()
                    .players_by_wire
                    .contains_key(&impact.entity)
                {
                    if let Some(hit) =
                        self.apply_player_impact(owner.entity, launch_frame, context, impact)?
                    {
                        if let Some(p_owner) = proj_shooter_owner {
                            self.services_mut()
                                .scoreboard
                                .record_shot_hit(p_owner, Self::sim_now_secs(context.tick));
                        }
                        hits.push(hit);
                    }
                } else if let Some(hit) =
                    self.apply_bot_impact(owner.entity, launch_frame, context, impact)?
                {
                    if let Some(p_owner) = proj_shooter_owner {
                        self.services_mut()
                            .scoreboard
                            .record_shot_hit(p_owner, Self::sim_now_secs(context.tick));
                    }
                    hits.push(hit);
                }
                if let Some(effect_guid) = direct_effect {
                    self.apply_projectile_status_effect(
                        effect_guid,
                        owner.entity,
                        impact.entity,
                        is_ally_heal,
                        context.tick,
                    );
                }
            }
            let mut completed_impact = false;
            let mut completed_point = None;
            match result {
                Ok(None) => {
                    continue;
                }
                Ok(Some(end)) => {
                    completed_impact = end.impact;
                    completed_point = Some(end.point);
                    if end.impact || (end.expired && impact_spawn.is_some()) {
                        if let Some(spawn) = impact_spawn {
                            if let Some(actor) = mine {
                                // The thrown model sticks to the first world
                                // contact (a surface normal is required) and
                                // expires silently; the room deploys the
                                // contract's actor with the accepted movement
                                // create instead of a catalog deployable.
                                if let (false, Some(normal)) = (end.expired, end.normal) {
                                    let actor_entity = mine_room::deploy_mine_ecs(
                                        &mut self.world,
                                        &actor,
                                        mine_room::MineDeployer {
                                            owner: owner.entity,
                                            body: owner.entity,
                                            team: context.team,
                                            skin: crate::world::SkinTheme::default(),
                                        },
                                        end.point,
                                        normal,
                                        context.tick,
                                    )?;
                                    outcomes.push(FlightOutcome::Handoff(token, actor_entity));
                                    self.report_projectile_handoff(entity, actor_entity);
                                }
                            } else {
                                let yaw = self
                                    .player_body(owner)
                                    .map(|state| state.mover.pose().yaw)
                                    .unwrap_or(0);
                                self.spawn_impact_deployable(
                                    owner.entity,
                                    context.team,
                                    spawn,
                                    end.point,
                                    yaw,
                                    context.tick,
                                );
                            }
                        }
                        if end.impact && blast_radius > 0.0 {
                            queries.break_in_sphere(end.point, blast_radius);
                        }
                        if end.impact {
                            self.services_mut().interactive_props.hit_props_in_sphere(
                                end.point,
                                blast_radius.max(1.5),
                                14.0,
                            );
                        }
                    }
                    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
                    self.record_debug_ray(crate::game_debug::DebugRay {
                        tick: context.tick,
                        source: owner.entity,
                        kind: "projectile",
                        origin: crate::static_ray::along(
                            end.point,
                            {
                                let len = crate::static_ray::norm(proj_dir);
                                if len > 1e-6 {
                                    proj_dir.map(|v| v / len)
                                } else {
                                    [0.0, 0.0, 1.0]
                                }
                            },
                            -end.travelled.min(5.0),
                        ),
                        end: end.point,
                        hit: if end.contact.is_some() {
                            "actor"
                        } else if end.expired {
                            "none"
                        } else {
                            "world"
                        },
                        target: end.contact,
                        critical: end.impacts.iter().any(|i| i.critical),
                        surface: None,
                        script: None,
                    });
                    #[cfg(feature = "inspector")]
                    {
                        let surface = if end.expired {
                            "expiry"
                        } else if end.contact.is_some() {
                            "actor"
                        } else {
                            "world"
                        };
                        crate::owner_trace::playtest(format_args!(
                            "projectile event=ended peer={connection} owner={:08x} token={token:?} tick={} surface={surface} contact={:?} point={:?} travelled_s={} impacts={}",
                            owner.entity,
                            context.tick,
                            end.contact,
                            end.point,
                            end.travelled,
                            end.impacts.len()
                        ));
                    }
                    let mut recorded_hit = false;
                    let mut record_projectile_hit =
                        |scoreboard: &mut crate::game_progression::MatchScoreboard| {
                            if !recorded_hit {
                                recorded_hit = true;
                                if let Some(p_owner) = proj_shooter_owner {
                                    scoreboard
                                        .record_shot_hit(p_owner, Self::sim_now_secs(context.tick));
                                }
                            }
                        };
                    for impact in &end.impacts {
                        #[cfg(feature = "inspector")]
                        crate::owner_trace::playtest(format_args!(
                            "projectile event=impact peer={connection} owner={:08x} token={token:?} tick={} target={:08x} raw_damage={} distance={}",
                            owner.entity,
                            context.tick,
                            impact.entity,
                            impact.damage,
                            impact.distance
                        ));
                        if let Some(delta) = impact.impulse {
                            self.queue_combat_impulse(impact.entity, context.tick, delta)?;
                        }
                        let is_ally_heal = policy.healing
                            || (policy.affects_allies
                                && (impact.entity == owner.entity
                                    || (!ffa
                                        && self.actor_team(impact.entity) == Some(context.team))));
                        let effect_guid = match impact.geometry {
                            Some(crate::game_hitscan::ImpactGeometry::Blast { .. }) => {
                                blast_effect.or(direct_effect)
                            }
                            _ => direct_effect.or(blast_effect),
                        };
                        // A declared recipient graph owns the status lifecycle. Legacy
                        // flights may carry only the old physical control descriptor.
                        let stun = stun.filter(|_| {
                            !effect_guid.is_some_and(|effect| {
                                crate::script_control::LEGACY_PROJECTILE_CONTROL
                                    .has_effect_marker(&crate::script_wire::Value::Asset(effect))
                                    && self.config().status_scripts.graph_for(effect).is_some()
                            })
                        });
                        if impact.damage == 0.0 {
                            if let Some(effect_guid) = effect_guid {
                                self.apply_projectile_status_effect(
                                    effect_guid,
                                    owner.entity,
                                    impact.entity,
                                    is_ally_heal,
                                    context.tick,
                                );
                            }
                            continue;
                        }
                        let is_over_time_dart = !matches!(
                            impact.geometry,
                            Some(crate::game_hitscan::ImpactGeometry::Blast { .. })
                        ) && self
                            .is_biotic_over_time_status_effect(effect_guid);
                        if is_ally_heal {
                            let death = Death {
                                time: context.now.as_secs_f64(),
                                frame: context.tick,
                                killer: owner.entity,
                            };
                            let instant_heal = if is_over_time_dart {
                                let rem = impact.damage * 0.75;
                                if let Some(mut entry) = self.actor_status_mut(impact.entity) {
                                    entry.hot_ticks = 37;
                                    entry.hot_per_tick = rem / 37.0;
                                    entry.hot_source = owner.entity;
                                }
                                impact.damage * 0.25
                            } else {
                                impact.damage
                            };
                            if let Some(outcome) = self.apply_health(
                                impact.entity,
                                HealthEffect::Heal(instant_heal),
                                death,
                                context.now,
                                None,
                            )? {
                                if outcome.delta > 0.0 {
                                    self.deliver_applied_heal(
                                        owner.entity,
                                        impact.entity,
                                        outcome.delta,
                                    );
                                }
                            }
                            if let Some(effect_guid) = effect_guid {
                                self.apply_projectile_status_effect(
                                    effect_guid,
                                    owner.entity,
                                    impact.entity,
                                    true,
                                    context.tick,
                                );
                            }
                            continue;
                        }
                        if is_over_time_dart {
                            let mut dot_impact = *impact;
                            dot_impact.damage = impact.damage * 0.25;
                            let rem = impact.damage * 0.75;
                            if let Some(mut entry) = self.actor_status_mut(impact.entity) {
                                entry.dot_ticks = 37;
                                entry.dot_per_tick = rem / 37.0;
                                entry.dot_source = owner.entity;
                            }
                            if self
                                .actors_index()
                                .players_by_wire
                                .contains_key(&impact.entity)
                            {
                                if let Some(hit) = self.apply_player_impact(
                                    owner.entity,
                                    launch_frame,
                                    context,
                                    &dot_impact,
                                )? {
                                    record_projectile_hit(&mut self.services_mut().scoreboard);
                                    hits.push(hit);
                                }
                            } else if let Some(hit) = self.apply_bot_impact(
                                owner.entity,
                                launch_frame,
                                context,
                                &dot_impact,
                            )? {
                                record_projectile_hit(&mut self.services_mut().scoreboard);
                                hits.push(hit);
                            }
                            continue;
                        }
                        if self
                            .actors_index()
                            .players_by_wire
                            .contains_key(&impact.entity)
                        {
                            if impact.entity != owner.entity {
                                if let Some((reflect, _, _)) =
                                    self.check_player_deflect(impact.entity, proj_dir)
                                {
                                    if reflect && impact.damage > 0.0 {
                                        let death = Death {
                                            time: context.now.as_secs_f64(),
                                            frame: context.tick,
                                            killer: impact.entity,
                                        };
                                        let _ = self.apply_health(
                                            owner.entity,
                                            HealthEffect::Damage(impact.damage),
                                            death,
                                            context.now,
                                            None,
                                        );
                                    }
                                    continue;
                                }
                            }
                            if let Some(hit) = self.apply_player_impact(
                                owner.entity,
                                launch_frame,
                                context,
                                impact,
                            )? {
                                if impact.entity != owner.entity {
                                    record_projectile_hit(&mut self.services_mut().scoreboard);
                                }
                                if hit.notices[1].is_some() {
                                    killed_in_tick.push(impact.entity);
                                }
                                hits.push(hit);
                            }
                            if let Some(stun) = stun {
                                self.apply_actor_stun(impact.entity, context.tick, stun.ticks);
                            }
                            if let Some(effect_guid) = effect_guid {
                                self.apply_projectile_status_effect(
                                    effect_guid,
                                    owner.entity,
                                    impact.entity,
                                    false,
                                    context.tick,
                                );
                            }
                            continue;
                        }
                        if let Some(hit) =
                            self.apply_bot_impact(owner.entity, launch_frame, context, impact)?
                        {
                            record_projectile_hit(&mut self.services_mut().scoreboard);
                            if hit.notices[1].is_some() {
                                killed_in_tick.push(impact.entity);
                            }
                            if let Some(stun) = stun {
                                if let Some(state) = self.state_mut(impact.entity)? {
                                    let mut control_allowed = true;
                                    let reaction =
                                        hit_effect.filter(|_| !state.bot.dead).and_then(|caller| {
                                            state
                                                .enemy
                                                .as_mut()
                                                .filter(|enemy| enemy.fault.is_none())
                                                .map(|enemy| (caller, enemy))
                                        });
                                    if let Some((caller, enemy)) = reaction {
                                        match enemy.scripts.apply_legacy_projectile_control(
                                            &enemy.graphs,
                                            &enemy.binding,
                                            caller,
                                        ) {
                                            Ok(allowed) => control_allowed = allowed,
                                            Err(error) => {
                                                control_allowed = false;
                                                enemy.halt(&mut state.bot, error);
                                            }
                                        }
                                    }
                                    if control_allowed {
                                        state.bot.stun_for(context.tick, stun.ticks);
                                    }
                                }
                            }
                            if let Some(effect_guid) = effect_guid {
                                self.apply_projectile_status_effect(
                                    effect_guid,
                                    owner.entity,
                                    impact.entity,
                                    false,
                                    context.tick,
                                );
                            }
                            hits.push(hit);
                        }
                    }
                    outcomes.push(FlightOutcome::Ended {
                        token,
                        travelled: end.travelled,
                        impact: end.impact,
                    });
                }
                // A query exceeding the bounded ray budget cancels only this
                // flight. Broken geometry and ECS ownership are room faults.
                Err(error) => {
                    #[cfg(feature = "inspector")]
                    crate::owner_trace::playtest(format_args!(
                        "projectile event=failed peer={connection} owner={:08x} token={token:?} tick={} reason={error:?}",
                        owner.entity, context.tick
                    ));
                    if matches!(error, IndexError::RayTraversalLimit) {
                        outcomes.push(FlightOutcome::Failed(token));
                    } else {
                        return Err(error.into());
                    }
                }
            }
            self.complete_observed_projectile(
                entity,
                context.tick,
                completed_impact,
                completed_point,
            );
            if let Some(wire) = self
                .world
                .get::<ServerProjectileWireComponent>(entity)
                .map(|w| w.0)
            {
                self.events_mut().retired_enemies.push(wire);
            }
            if !self.world.despawn(entity) {
                return Err(CombatError::MissingFlight { connection, entity });
            }
        }
        Ok((outcomes, hits))
    }
}
