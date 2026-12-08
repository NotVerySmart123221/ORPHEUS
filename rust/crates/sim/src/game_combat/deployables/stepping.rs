use super::*;

impl RoomSimulation {
    /// Step generic room-authoritative deployable & lifecycle mechanics each tick:
    /// - Mercy Resurrect soul anchor expiry
    /// - Echo Duplicate expiry revert
    /// - Proximity mines (`Proximity` lowered from retail StateScript)
    /// - Autonomous combat pets (Turrets / B.O.B.)
    pub(in crate::game_combat) fn step_hero_mechanics(&mut self, tick: u32, now: Duration) {
        let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();

        // 1. Expire old fallen-ally Soul Anchors (10s window).
        let expired_anchors: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                e.get::<SoulAnchorComponent>()
                    .is_some_and(|a| tick >= a.expires_tick)
                    .then_some(e.id())
            })
            .collect();
        for entity in expired_anchors {
            let _ = self.world.despawn(entity);
        }

        // 2. Expire timed Echo Duplicates -> revert cleanly to original hero body.
        let expired_dups: Vec<(u32, u64)> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let dup = e.get::<DuplicateStateComponent>()?;
                (tick >= dup.expires_tick).then_some((dup.owner, dup.original_body))
            })
            .collect();
        for (owner, orig_body) in expired_dups {
            let _ = self.remove_active_duplicate(owner);
            self.insert_pending_duplicate_revert(owner, orig_body);
        }

        let frame_arc = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, f)| Arc::clone(f));

        // 3. Proximity mines & autonomous combat pets.
        if let Some(frame) = frame_arc {
            // 4a. Proximity damage retains its existing bounds independently of the observer.
            let mut triggered_mines = Vec::new();
            for (dep_wire, dep) in self.iter_deployables() {
                let Some(profile) = &dep.proximity else {
                    continue;
                };
                if dep.vitals.as_ref().is_some_and(|v| v.death().is_some())
                    || tick.saturating_sub(dep.spawned_tick) < profile.arm_ticks
                    || profile
                        .inhibit
                        .and_then(|id| frame.actor_variable(dep_wire, id))
                        .is_some_and(|v| crate::script_expr::truthy(&v))
                {
                    continue;
                }
                let center = [dep.position[0], dep.position[1] + 0.1, dep.position[2]];
                let mut triggered = false;
                let mut victims = Vec::new();
                for c in frame.candidates() {
                    if c.entity == dep.owner
                        || c.entity == dep_wire
                        || (!self.config().free_for_all && c.team == Some(dep.team))
                    {
                        continue;
                    }
                    let target = frame.actor_target_pose(c.entity, c.position);
                    let distance = target.surface_distance(center, None);
                    if distance > profile.trigger_radius.max(profile.damage_radius)
                        || !frame.aim_point_visible(center, target)
                    {
                        continue;
                    }
                    triggered |= distance <= profile.trigger_radius;
                    if distance <= profile.damage_radius {
                        victims.push((c.entity, target.feet, distance));
                    }
                }
                if triggered {
                    triggered_mines.push((
                        dep_wire,
                        dep.owner,
                        center,
                        profile.hit,
                        profile.impulse.clone(),
                        victims,
                    ));
                }
            }
            for (wire, owner, center, hit, impulse, victims) in triggered_mines {
                if self.remove_deployable_entity(wire).is_some() {
                    Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(wire);
                    self.events_mut().retired_enemies.push(wire);
                }
                let death = Death {
                    time: now.as_secs_f64(),
                    frame: tick,
                    killer: owner,
                };
                for (entity, position, distance) in victims {
                    let damage = hit.damage_at(distance, false);
                    let velocity = impulse
                        .as_ref()
                        .and_then(|force| force.delta(center, position, distance, true, 1.0));
                    let impact = crate::game_hitscan::Impact {
                        boost_sources: Default::default(),
                        tags: hit.tags,
                        entity,
                        distance,
                        damage,
                        critical: false,
                        loadout: hit.loadout,
                        impulse: velocity,
                        geometry: None,
                    };
                    if let Ok(Some(outcome)) = self.apply_health(
                        entity,
                        crate::game_combat::HealthEffect::Damage(damage),
                        death,
                        now,
                        Some(&impact),
                    ) {
                        if outcome.delta < 0.0 {
                            self.emit_ability_damage_feedback(
                                death.killer,
                                entity,
                                tick,
                                -outcome.delta,
                                outcome.killed,
                                outcome.elim_fire,
                                impact.loadout,
                            );
                        }
                    }
                    if let Some(velocity) = velocity {
                        let _ = self.queue_combat_impulse(entity, tick, velocity);
                    }
                }
            }

            let mut ai_hits: Vec<(u32, u32, f64, Option<Vec3>)> = Vec::new();
            let free_for_all = self.config().free_for_all;
            let pet_pairs: Vec<(u32, Entity)> = self
                .actors_index()
                .pet_entities
                .iter()
                .map(|(&w, &e)| (w, e))
                .collect();
            for (pet_wire, pet_entity) in pet_pairs {
                let Some(mut pet) = self.world.get_mut::<RoomPet>(pet_entity) else {
                    continue;
                };
                if pet.attach.is_some() || pet.solid_wall {
                    continue;
                }
                let Some(max_hp) = pet
                    .vitals
                    .as_ref()
                    .filter(|v| v.death().is_none())
                    .map(Vitals::maximum)
                else {
                    continue;
                };
                let is_bob = max_hp >= 800.0;
                let is_turret = (180.0..=300.0).contains(&max_hp) && pet.component.is_none();
                if !is_bob && !is_turret {
                    continue;
                }
                if is_bob && pet.charge_ticks > 0 {
                    pet.charge_ticks -= 1;
                    let rad = f64::from(pet.yaw) * std::f64::consts::TAU / 65_536.0;
                    let (sin_y, cos_y) = rad.sin_cos();
                    let dir = [sin_y, 0.0, cos_y];
                    let step = 15.0 * dt;
                    let origin = [pet.position[0], pet.position[1] + 1.0, pet.position[2]];
                    let site = Site {
                        entity: pet_wire,
                        instance: 0,
                        graph: 0,
                        node: None,
                    };
                    let hit_wall = frame
                        .ray_cast(site, tick, origin, dir, step + 0.85)
                        .flatten()
                        .is_some();
                    if hit_wall {
                        pet.charge_ticks = 0;
                    } else {
                        pet.position[0] += dir[0] * step;
                        pet.position[2] += dir[2] * step;
                        pet.published_movement = true;
                        for c in frame.candidates() {
                            if c.entity == pet.owner || c.entity == pet_wire {
                                continue;
                            }
                            if !free_for_all && c.team == Some(pet.team) {
                                continue;
                            }
                            let dist = (c.position[0] - pet.position[0])
                                .hypot(c.position[2] - pet.position[2]);
                            if dist <= 2.1 && (c.position[1] - pet.position[1]).abs() <= 2.2 {
                                ai_hits.push((
                                    pet.owner,
                                    c.entity,
                                    120.0,
                                    Some([dir[0] * 4.0, 9.5, dir[2] * 4.0]),
                                ));
                                pet.charge_ticks = 0;
                                break;
                            }
                        }
                    }
                    continue;
                }

                if pet.ai_fire_cooldown > 0 {
                    pet.ai_fire_cooldown -= 1;
                    continue;
                }
                let origin = [pet.position[0], pet.position[1] + 1.1, pet.position[2]];
                let site = Site {
                    entity: pet_wire,
                    instance: 0,
                    graph: 0,
                    node: None,
                };
                let mut best: Option<(f64, u32, f64, f64)> = None;
                for c in frame.candidates() {
                    if c.entity == pet.owner || c.entity == pet_wire {
                        continue;
                    }
                    if !free_for_all && c.team == Some(pet.team) {
                        continue;
                    }
                    let tpos = [c.position[0], c.position[1] + 1.0, c.position[2]];
                    let dx = tpos[0] - origin[0];
                    let dy = tpos[1] - origin[1];
                    let dz = tpos[2] - origin[2];
                    let dist = dx.hypot(dy).hypot(dz);
                    if dist <= 0.1 || dist > 40.0 || best.is_some_and(|(prev, ..)| dist >= prev) {
                        continue;
                    }
                    let dir = [dx / dist, dy / dist, dz / dist];
                    if frame
                        .ray_cast(site, tick, origin, dir, dist - 0.3)
                        .flatten()
                        .is_some()
                    {
                        continue;
                    }
                    best = Some((dist, c.entity, dx, dz));
                }
                if let Some((_, target, dx, dz)) = best {
                    let yaw_rad = dx.atan2(dz);
                    let new_yaw = (yaw_rad * 65_536.0 / std::f64::consts::TAU).round() as i32;
                    if new_yaw != pet.yaw {
                        pet.yaw = new_yaw;
                        pet.published_movement = true;
                    }
                    pet.ai_fire_cooldown = if is_bob { 8 } else { 15 };
                    ai_hits.push((pet.owner, target, 14.0, None));
                } else {
                    pet.ai_fire_cooldown = 6;
                }
            }
            for (owner, target, dmg, impulse) in ai_hits {
                let death = Death {
                    time: now.as_secs_f64(),
                    frame: tick,
                    killer: owner,
                };
                if let Ok(Some(outcome)) = self.apply_health(
                    target,
                    crate::game_combat::HealthEffect::Damage(dmg),
                    death,
                    now,
                    None,
                ) {
                    if outcome.delta < 0.0 {
                        self.emit_ability_damage_feedback(
                            owner,
                            target,
                            tick,
                            -outcome.delta,
                            outcome.killed,
                            outcome.elim_fire,
                            None,
                        );
                    }
                }
                if let Some(imp) = impulse {
                    let _ = self.queue_combat_impulse(target, tick, imp);
                }
            }
        }
    }

    /// Activate Echo Duplicate (`STUStatescriptStateCreateEntity` -> `STU_0AC15F78`):
    /// look up `target_wire`'s hero body definition, schedule body swap into that hero,
    /// and register the 15s / 0-HP revert back to `original_body`.
    pub(in crate::game_combat) fn activate_echo_duplicate(
        &mut self,
        echo_wire: u32,
        target_wire: u32,
        original_body: u64,
        tick: u32,
    ) {
        let Some(owner) = self
            .actors_index()
            .players_by_wire
            .get(&echo_wire)
            .and_then(|&ent| self.world.get::<super::PlayerBodyState>(ent))
            .map(|p| p.owner)
        else {
            return;
        };
        let target_body = self
            .actors_index()
            .players_by_wire
            .get(&target_wire)
            .and_then(|&ent| self.world.get::<super::PlayerBodyState>(ent))
            .map(|p| p.body_template)
            .or_else(|| {
                self.actors_index()
                    .by_wire
                    .get(&target_wire)
                    .and_then(|&ent| self.world.get::<super::BotState>(ent))
                    .map(|b| b.bot.spawn.body)
            });
        let Some(target_body) = target_body.filter(|&b| b != 0 && b != original_body) else {
            return;
        };
        let valid_body = self
            .deployable_graphs()
            .is_some_and(|(g, _)| g.entity_body(target_body).is_some());
        if !valid_body {
            return;
        }
        self.start_echo_duplicate(owner, original_body, tick);
        self.insert_pending_duplicate_revert(owner, target_body);
    }

    /// Mercy Resurrect: revive the nearest fallen ally soul anchor (player or
    /// friendly bot) within 5.5m by clearing their respawn timer immediately.
    pub(in crate::game_combat) fn try_resurrect_nearest_ally(
        &mut self,
        healer_wire: u32,
        healer_team: u8,
        healer_pos: Vec3,
        tick: u32,
        now: Duration,
    ) -> Option<SoulAnchorComponent> {
        let (anchor_entity, anchor) = self
            .world
            .iter_entities()
            .filter_map(|e| {
                let a = e.get::<SoulAnchorComponent>()?;
                if a.team != healer_team || tick >= a.expires_tick {
                    return None;
                }
                let d = (a.position[0] - healer_pos[0])
                    .hypot(a.position[2] - healer_pos[2])
                    .hypot(a.position[1] - healer_pos[1]);
                (d <= 5.5).then_some((e.id(), *a, d))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(e, a, _)| (e, a))?;
        let _ = self.world.despawn(anchor_entity);
        if let Some(bot_wire) = anchor.bot {
            if let Ok(Some(state)) = self.state_mut(bot_wire) {
                if state.bot.dead {
                    state.resurrect_pending = Some((anchor.position, state.bot.yaw, healer_wire));
                    state.respawn_at = Some(now);
                }
            }
        } else {
            self.schedule_player_respawn(anchor.body, now);
        }
        Some(anchor)
    }

    /// Register an active Echo Duplicate transform (duration from authored `STUStatescriptStateWait`
    /// or 15s default in headless unit fixtures without a graph bundle).
    pub(in crate::game_combat) fn start_echo_duplicate(
        &mut self,
        owner: u32,
        original_body: u64,
        tick: u32,
    ) {
        let duration = self
            .deployable_graphs()
            .and_then(|(graphs, _)| {
                let body = graphs.bodies().get(&original_body)?;
                for binding in &body.graphs {
                    let Some(graph) = binding.graph.and_then(|gid| graphs.graph(gid)) else {
                        continue;
                    };
                    if !graph
                        .nodes
                        .iter()
                        .any(|n| n.class == "STUStatescriptStateCreateEntity")
                    {
                        continue;
                    }
                    for node in &graph.nodes {
                        if node.class == "STUStatescriptStateWait" {
                            if let Some(secs) = node
                                .field("m_timeout")
                                .and_then(|v| script_expr::evaluate(v, &mut EmptyContext).ok())
                                .and_then(|v| match v {
                                    Value::Float(f) if f.is_finite() && f >= 5.0 => Some(f),
                                    Value::Integer(i) if i >= 5 => Some(i as f64),
                                    _ => None,
                                })
                            {
                                return Some(
                                    (secs * 1000.0 / crate::script_runtime::FRAME_MS as f64).ceil()
                                        as u32,
                                );
                            }
                        }
                    }
                }
                None
            })
            .unwrap_or(62 * 15);
        self.insert_active_duplicate(owner, original_body, tick.saturating_add(duration));
    }

    pub(crate) fn take_pending_duplicate_revert(&mut self, owner: u32) -> Option<u64> {
        self.remove_pending_duplicate_revert(owner)
    }

    pub(in crate::game_combat) fn drain_deployable_script_requests(
        &mut self,
    ) -> Vec<(u32, Vec<RoomScriptRequest>)> {
        let mut out = Vec::new();
        let pet_entities: Vec<Entity> =
            self.actors_index().pet_entities.values().copied().collect();
        for entity in pet_entities {
            let Some(owner) = self.world.get::<RoomPet>(entity).map(|p| p.owner) else {
                continue;
            };
            if let Some(mut outbox) =
                self.world
                    .get_mut::<crate::room_script_world::components::ScriptRequestsOutboxComponent>(
                        entity,
                    )
            {
                let reqs = outbox.script_requests.take();
                if !reqs.is_empty() {
                    out.push((owner, reqs));
                }
            }
        }
        let dep_entities: Vec<Entity> = self
            .actors_index()
            .deployable_entities
            .values()
            .copied()
            .collect();
        for entity in dep_entities {
            let Some(owner) = self.world.get::<RoomDeployable>(entity).map(|d| d.owner) else {
                continue;
            };
            if let Some(mut outbox) =
                self.world
                    .get_mut::<crate::room_script_world::components::ScriptRequestsOutboxComponent>(
                        entity,
                    )
            {
                let reqs = outbox.script_requests.take();
                if !reqs.is_empty() {
                    out.push((owner, reqs));
                }
            }
        }
        out
    }

    #[cfg(test)]
    pub(crate) fn active_room_pets(&self) -> usize {
        self.actors_index().pet_entities.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_room_deployables(&self) -> usize {
        self.actors_index().deployable_entities.len()
    }
}
