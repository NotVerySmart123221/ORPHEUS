use super::*;

impl RoomSimulation {
    /// Step specialized data-driven hero mechanics each tick:
    /// - Autonomous combat turrets / B.O.B. (charge + knockup + LOS target acquisition & cadence fire)
    /// - Gliding Self-Destruct bombs (3s glide + 1000-dmg 20m LOS/barrier-occluded blast)
    /// - Echo Duplicate 15s expiry revert
    /// - Mercy Resurrect soul anchor expiry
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

        // 3. Step gliding Self-Destruct bombs and detonate with LOS + barrier occlusion.
        let mut detonated_bombs = Vec::new();
        let frame_arc = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, f)| Arc::clone(f));
        let mut bomb_entities: Vec<(u64, Entity)> = self
            .world
            .iter_entities()
            .filter_map(|e| {
                e.get::<SelfDestructBombComponent>()
                    .map(|b| (b.order, e.id()))
            })
            .collect();
        bomb_entities.sort_by_key(|(order, _)| *order);
        let mut expired_bombs = Vec::new();
        for (_, entity) in bomb_entities {
            let Some(mut bomb) = self.world.get_mut::<SelfDestructBombComponent>(entity) else {
                continue;
            };
            let speed = bomb.velocity[0].hypot(bomb.velocity[2]);
            if speed > 0.1 {
                let step = [
                    bomb.velocity[0] * dt,
                    bomb.velocity[1] * dt,
                    bomb.velocity[2] * dt,
                ];
                let step_len = step[0].hypot(step[1]).hypot(step[2]);
                let blocked = if step_len > 1e-4 {
                    let dir = [step[0] / step_len, step[1] / step_len, step[2] / step_len];
                    frame_arc.as_deref().is_some_and(|frame| {
                        let origin = [bomb.position[0], bomb.position[1] + 0.9, bomb.position[2]];
                        let site = Site {
                            entity: bomb.owner,
                            instance: 0,
                            graph: 0,
                            node: None,
                        };
                        frame
                            .ray_cast(site, tick, origin, dir, step_len + 0.7)
                            .flatten()
                            .is_some()
                    })
                } else {
                    false
                };
                if blocked {
                    bomb.velocity = [0.0; 3];
                } else {
                    bomb.position[0] += step[0];
                    bomb.position[1] += step[1];
                    bomb.position[2] += step[2];
                    // Gentle drag + gravity settling
                    bomb.velocity[0] *= 0.97;
                    bomb.velocity[2] *= 0.97;
                }
            }
            if tick >= bomb.detonate_tick {
                detonated_bombs.push(*bomb);
                expired_bombs.push(entity);
            }
        }
        for entity in expired_bombs {
            let _ = self.world.despawn(entity);
        }

        for bomb in detonated_bombs {
            let origin = [bomb.position[0], bomb.position[1] + 1.0, bomb.position[2]];
            let radius = 20.0_f64;
            let targets: Vec<(u32, Vec3, f64)> = frame_arc
                .as_deref()
                .map(|frame| {
                    frame
                        .candidates()
                        .iter()
                        .filter(|c| self.config().free_for_all || c.team != Some(bomb.team))
                        .filter_map(|c| {
                            let target_pos = [c.position[0], c.position[1] + 1.0, c.position[2]];
                            let dx = target_pos[0] - origin[0];
                            let dy = target_pos[1] - origin[1];
                            let dz = target_pos[2] - origin[2];
                            let d = dx.hypot(dy).hypot(dz);
                            (d <= radius).then_some((c.entity, target_pos, d))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let death = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: bomb.owner,
            };
            for (target, target_pos, d) in targets {
                let dir = if d > 1e-4 {
                    [
                        (target_pos[0] - origin[0]) / d,
                        (target_pos[1] - origin[1]) / d,
                        (target_pos[2] - origin[2]) / d,
                    ]
                } else {
                    [0.0, 1.0, 0.0]
                };
                // Strict world LOS check
                let world_blocked = d > 0.5
                    && frame_arc.as_deref().is_some_and(|frame| {
                        let site = Site {
                            entity: bomb.owner,
                            instance: 0,
                            graph: 0,
                            node: None,
                        };
                        frame
                            .ray_cast(site, tick, origin, dir, d - 0.35)
                            .flatten()
                            .is_some()
                    });
                if world_blocked {
                    continue;
                }
                // Barrier occlusion (Reinhardt/Sigma/Orisa/Winston/Mei Wall blocks Self-Destruct!)
                if let Some((barrier_wire, is_pet, bdist, _)) = self.probe_barrier_ray(
                    Some(bomb.team),
                    self.config().free_for_all,
                    origin,
                    dir,
                    d,
                ) {
                    if bdist < d {
                        let dmg = (1000.0 * (1.0 - (bdist / radius) * 0.9)).clamp(100.0, 1000.0);
                        self.damage_barrier_or_deployable(
                            barrier_wire,
                            is_pet,
                            dmg,
                            bomb.owner,
                            tick,
                            now,
                        );
                        continue;
                    }
                }
                let dmg = (1000.0 * (1.0 - (d / radius) * 0.9)).clamp(100.0, 1000.0);
                if let Ok(Some(outcome)) = self.apply_health(
                    target,
                    crate::game_combat::HealthEffect::Damage(dmg),
                    death,
                    now,
                    None,
                ) {
                    if outcome.delta < 0.0 {
                        self.emit_ability_damage_feedback(
                            bomb.owner,
                            target,
                            tick,
                            -outcome.delta,
                            outcome.killed,
                            outcome.elim_fire,
                            None,
                        );
                    }
                }
                let _ =
                    self.queue_combat_impulse(target, tick, [dir[0] * 12.0, 7.5, dir[2] * 12.0]);
            }
        }

        // 4. Autonomous combat pets (Torbjörn Turret 250 HP & Ashe B.O.B. >= 800 HP),
        //    Wrecking Ball Minefield proximity detonation, and
        //    Junkrat Steel Trap proximity root from HeroAbilityRules.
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

            let trap_rule = self.config().ability_rules.junkrat_trap.clone();
            let mut triggered_traps: Vec<(u32, u32, u32)> = Vec::new();
            for (dep_wire, dep) in self.iter_deployables() {
                let is_trap = trap_rule.matches_entity(dep.definition)
                    || dep.vitals.as_ref().is_some_and(|v| {
                        (90.0..=110.0).contains(&v.maximum()) && dep.component.is_none()
                    });
                if !is_trap || dep.vitals.as_ref().is_some_and(|v| v.death().is_some()) {
                    continue;
                }
                for c in frame.candidates() {
                    if c.entity == dep.owner || c.entity == dep_wire {
                        continue;
                    }
                    if !self.config().free_for_all && c.team == Some(dep.team) {
                        continue;
                    }
                    let dist =
                        (c.position[0] - dep.position[0]).hypot(c.position[2] - dep.position[2]);
                    if dist <= trap_rule.trigger_radius
                        && (c.position[1] - dep.position[1]).abs() <= trap_rule.trigger_height
                    {
                        triggered_traps.push((dep_wire, dep.owner, c.entity));
                        break;
                    }
                }
            }
            for (trap_wire, trap_owner, victim) in triggered_traps {
                if self.remove_deployable_entity(trap_wire).is_some() {
                    Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids)
                        .insert(trap_wire);
                    self.events_mut().retired_enemies.push(trap_wire);
                }
                let death = Death {
                    time: now.as_secs_f64(),
                    frame: tick,
                    killer: trap_owner,
                };
                if let Ok(Some(outcome)) = self.apply_health(
                    victim,
                    crate::game_combat::HealthEffect::Damage(trap_rule.damage),
                    death,
                    now,
                    None,
                ) {
                    if outcome.delta < 0.0 {
                        self.emit_ability_damage_feedback(
                            trap_owner,
                            victim,
                            tick,
                            -outcome.delta,
                            outcome.killed,
                            outcome.elim_fire,
                            None,
                        );
                    }
                }
                if let Some(mut st) = self.actor_status_mut(victim) {
                    st.rooted_until = Some(
                        st.rooted_until
                            .unwrap_or(0)
                            .max(tick.saturating_add(trap_rule.root_ticks)),
                    );
                }
                self.award_retail_score_event(
                    trap_owner,
                    25,
                    crate::game_progression::SCORE_LABEL_ENEMY_TRAPPED,
                    tick,
                );
                if let Some((owner, _)) = self.resolve_player_owner(trap_owner) {
                    self.services_mut().scoreboard.record_offensive_assist_link(
                        owner,
                        victim,
                        Self::sim_now_secs(tick),
                    );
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

    /// Scale continuous beam weapon ticks cleanly from `HeroAbilityRules`:
    /// - Symmetra LMB: 1.0x -> 2.0x -> 3.0x (`beam_charge` ramp)
    /// - Echo Focusing Beam: execute multiplier when target HP <= configured ratio
    pub(in crate::game_combat) fn scale_continuous_beam_damage(
        &mut self,
        source_wire: u32,
        target_wire: u32,
        base_damage: f64,
        tick: u32,
    ) -> f64 {
        let beam = self.config().ability_rules.beam_scaling;
        if base_damage <= 0.0
            || base_damage > beam.max_base_tick_damage
            || source_wire == target_wire
        {
            return base_damage;
        }
        let source_body = self
            .actors_index()
            .players_by_wire
            .get(&source_wire)
            .and_then(|&ent| self.world.get::<super::PlayerBodyState>(ent))
            .map(|p| p.body_template);
        if source_body == Some(beam.symmetra_body) {
            if let Some(mut st) = self.actor_status_mut(source_wire) {
                st.beam_charge =
                    (st.beam_charge + beam.symmetra_charge_per_tick).min(beam.symmetra_max_charge);
                st.beam_last_hit_tick = tick;
                let mult = 1.0 + f64::from(st.beam_charge.floor());
                base_damage * mult
            } else {
                base_damage
            }
        } else if source_body == Some(beam.echo_body) {
            let low_hp = self
                .actors_index()
                .by_wire
                .get(&target_wire)
                .and_then(|&ent| self.world.get::<super::BotState>(ent))
                .is_some_and(|b| {
                    b.vitals.total() <= b.vitals.maximum() * beam.echo_execute_hp_ratio
                })
                || self
                    .actors_index()
                    .players_by_wire
                    .get(&target_wire)
                    .and_then(|&ent| self.world.get::<super::PlayerBodyState>(ent))
                    .and_then(|p| p.vitals())
                    .is_some_and(|v| v.total() <= v.maximum() * beam.echo_execute_hp_ratio);
            if low_hp {
                base_damage * beam.echo_execute_multiplier
            } else {
                base_damage
            }
        } else {
            base_damage
        }
    }

    /// Engage Roadhog 2-stage Chain Hook pull (with LOS check in `step_status_effects`).
    pub(in crate::game_combat) fn attach_roadhog_hook_pull(
        &mut self,
        puller_wire: u32,
        victim_wire: u32,
        tick: u32,
    ) {
        if puller_wire == victim_wire || self.actor_is_cc_immune(victim_wire, tick) {
            return;
        }
        let hook = self.config().ability_rules.roadhog_hook;
        let Some((puller_pos, puller_yaw)) = self
            .actors_index()
            .players_by_wire
            .get(&puller_wire)
            .and_then(|&ent| self.world.get::<super::PlayerBodyState>(ent))
            .map(|p| {
                let pose = p.mover.pose();
                (pose.position, pose.yaw)
            })
        else {
            return;
        };
        let Some(victim_pos) = self
            .sample_health_body(victim_wire)
            .and_then(|s| s.position(&self.world))
        else {
            return;
        };
        let dist = (victim_pos[0] - puller_pos[0]).hypot(victim_pos[2] - puller_pos[2]);
        if !(hook.min_distance..=hook.max_distance).contains(&dist) {
            return;
        }
        let rad = f64::from(puller_yaw) * std::f64::consts::TAU / 65_536.0;
        let (sin_y, cos_y) = rad.sin_cos();
        let dest = [
            puller_pos[0] + sin_y * hook.pull_stop_distance,
            puller_pos[1],
            puller_pos[2] + cos_y * hook.pull_stop_distance,
        ];
        self.apply_actor_stun(victim_wire, tick, hook.pull_ticks);
        if let Some(mut st) = self.actor_status_mut(victim_wire) {
            st.hook_pull = Some((puller_wire, dest, tick.saturating_add(hook.pull_ticks)));
        }
        self.award_retail_score_event(
            puller_wire,
            25,
            crate::game_progression::SCORE_LABEL_ENEMY_HOOKED,
            tick,
        );
        if let Some((owner, _)) = self.resolve_player_owner(puller_wire) {
            self.services_mut().scoreboard.record_offensive_assist_link(
                owner,
                victim_wire,
                Self::sim_now_secs(tick),
            );
        }
    }

    /// Detonate owner's oldest Junkrat Concussion Mine for AoE damage +
    /// knockback and zero-self-damage mine-jumping impulse.
    pub(in crate::game_combat) fn detonate_owner_concussion_mine(
        &mut self,
        owner_wire: u32,
        tick: u32,
        now: Duration,
    ) {
        let mine = self.config().ability_rules.junkrat_mine;
        let Some((mine_wire, mine_team, center)) = self
            .iter_deployables()
            .find(|(_, d)| d.owner == owner_wire && d.definition == mine.entity)
            .map(|(w, d)| (w, d.team, d.position))
        else {
            return;
        };
        if self.remove_deployable_entity(mine_wire).is_some() {
            Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(mine_wire);
            self.events_mut().retired_enemies.push(mine_wire);
        }
        let targets: Vec<(u32, Vec3, f64)> = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| {
                frame
                    .candidates()
                    .iter()
                    .filter(|c| {
                        c.entity == owner_wire
                            || self.config().free_for_all
                            || c.team != Some(mine_team)
                    })
                    .filter_map(|c| {
                        let d = (c.position[0] - center[0])
                            .hypot(c.position[2] - center[2])
                            .hypot((c.position[1] + 0.8) - center[1]);
                        (d <= mine.blast_radius).then_some((c.entity, c.position, d))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: owner_wire,
        };
        let falloff_span = 1.0 - mine.min_damage_ratio;
        for (target, pos, d) in targets {
            let dx = pos[0] - center[0];
            let dz = pos[2] - center[2];
            let hlen = dx.hypot(dz).max(1e-4);
            if target == owner_wire {
                // Zero self-damage mine jump!
                let _ = self.queue_combat_impulse(
                    owner_wire,
                    tick,
                    [
                        dx / hlen * mine.self_horizontal_impulse,
                        mine.self_vertical_impulse,
                        dz / hlen * mine.self_horizontal_impulse,
                    ],
                );
            } else {
                let falloff = (1.0 - (d / mine.blast_radius) * falloff_span)
                    .clamp(mine.min_damage_ratio, 1.0);
                if let Ok(Some(outcome)) = self.apply_health(
                    target,
                    crate::game_combat::HealthEffect::Damage(mine.max_damage * falloff),
                    death,
                    now,
                    None,
                ) {
                    if outcome.delta < 0.0 {
                        self.emit_ability_damage_feedback(
                            owner_wire,
                            target,
                            tick,
                            -outcome.delta,
                            outcome.killed,
                            outcome.elim_fire,
                            None,
                        );
                    }
                }
                let _ = self.queue_combat_impulse(
                    target,
                    tick,
                    [
                        dx / hlen * mine.enemy_horizontal_impulse,
                        mine.enemy_vertical_impulse,
                        dz / hlen * mine.enemy_horizontal_impulse,
                    ],
                );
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

    /// Register an active Echo Duplicate transform.
    pub(in crate::game_combat) fn start_echo_duplicate(
        &mut self,
        owner: u32,
        original_body: u64,
        tick: u32,
    ) {
        let duration = self.config().ability_rules.echo_duplicate.duration_ticks;
        self.insert_active_duplicate(owner, original_body, tick.saturating_add(duration));
    }

    pub(crate) fn take_pending_duplicate_revert(&mut self, owner: u32) -> Option<u64> {
        self.remove_pending_duplicate_revert(owner)
    }

    /// Spawn a gliding D.Va Self-Destruct bomb that explodes after its configured fuse.
    pub(crate) fn spawn_self_destruct_bomb(
        &mut self,
        owner: u32,
        team: u8,
        position: Vec3,
        velocity: Vec3,
        tick: u32,
    ) {
        let fuse = self
            .config()
            .ability_rules
            .dva_mech
            .self_destruct_fuse_ticks;
        self.spawn_self_destruct_bomb_entity(
            owner,
            team,
            position,
            velocity,
            tick.saturating_add(fuse),
        );
    }

    /// D.Va Call Mech crush: AoE damage + knockback to nearby enemies.
    pub(crate) fn apply_call_mech_crush(
        &mut self,
        owner_wire: u32,
        team: u8,
        center: Vec3,
        tick: u32,
        now: Duration,
    ) {
        let dva = self.config().ability_rules.dva_mech;
        let targets: Vec<(u32, Vec3)> = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| {
                frame
                    .candidates()
                    .iter()
                    .filter(|c| {
                        c.entity != owner_wire
                            && (self.config().free_for_all || c.team != Some(team))
                    })
                    .filter_map(|c| {
                        let d = (c.position[0] - center[0])
                            .hypot(c.position[2] - center[2])
                            .hypot(c.position[1] - center[1]);
                        (d <= dva.call_mech_crush_radius).then_some((c.entity, c.position))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: owner_wire,
        };
        for (target, pos) in targets {
            let dx = pos[0] - center[0];
            let dz = pos[2] - center[2];
            let len = dx.hypot(dz).max(1e-4);
            if let Ok(Some(outcome)) = self.apply_health(
                target,
                crate::game_combat::HealthEffect::Damage(dva.call_mech_crush_damage),
                death,
                now,
                None,
            ) {
                if outcome.delta < 0.0 {
                    self.emit_ability_damage_feedback(
                        owner_wire,
                        target,
                        tick,
                        -outcome.delta,
                        outcome.killed,
                        outcome.elim_fire,
                        None,
                    );
                }
            }
            let _ = self.queue_combat_impulse(target, tick, [dx / len * 9.0, 5.5, dz / len * 9.0]);
        }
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
