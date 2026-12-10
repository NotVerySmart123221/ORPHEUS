use super::*;

impl RoomSimulation {
    pub fn advance_projectiles(
        &mut self,
        queries: &BotQueries<'_>,
        connection: u32,
        owner: BodyId,
        mut launches: Vec<AdmittedFlight>,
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
        for launch in &mut launches {
            self.start_projectile_controller(owner, context.team, context.tick, launch);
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
            let original_owner = owner;
            let (source, team) = self
                .world
                .get::<AdmittedFlight>(entity)
                .and_then(|active| active.flight.combat_owner())
                .unwrap_or((owner.entity, context.team));
            let owner = self.player_handle_for_wire(source).unwrap_or(BodyId {
                entity: source,
                ..owner
            });
            let context = ShotContext { team, ..context };
            let proj_shooter_owner = self.resolve_player_owner(source).map(|(owner, _)| owner);
            if let Some((wire, token, travelled)) =
                self.world.get::<AdmittedFlight>(entity).and_then(|active| {
                    Some((
                        active.flight.script_entity?,
                        active.token,
                        active.flight.travelled_seconds(),
                    ))
                })
            {
                if self.deployable(wire).is_none() {
                    outcomes.push(FlightOutcome::Ended {
                        token,
                        travelled,
                        impact: false,
                        point: None,
                    });
                    self.complete_observed_projectile(entity, context.tick, false, None);
                    if let Some(server_wire) = self
                        .world
                        .get::<ServerProjectileWireComponent>(entity)
                        .map(|w| w.0)
                    {
                        self.events_mut().retired_enemies.push(server_wire);
                    }
                    if !self.world.despawn(entity) {
                        return Err(CombatError::MissingFlight { connection, entity });
                    }
                    continue;
                }
                if self.deployable(wire).is_some_and(|dep| {
                    dep.projectile_controller_stopped
                        || dep.pull.as_ref().is_some_and(|pull| pull.requested)
                }) {
                    // Keep the native alias alive while its stopped controller runs
                    // the authored post-flight effects and cleanup.
                    continue;
                }
            }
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
            let incoming = self
                .world
                .get::<AdmittedFlight>(entity)
                .map_or([0.0; 3], |active| active.flight.velocity());
            let interceptors: Vec<u32> = candidates
                .iter()
                .filter_map(|(wire, _)| {
                    let healing = policy.healing
                        || (policy.affects_allies
                            && !ffa
                            && self.actor_team(*wire) == Some(context.team));
                    (!healing && self.check_player_deflect(*wire, incoming).is_some())
                        .then_some(*wire)
                })
                .collect();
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
            let amp_surfaces =
                self.amplification_surfaces(owner.entity, Some(context.team), ffa, context.tick);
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
                active.flight.set_contact_interceptors(interceptors);
                let blast_radius = active.flight.blast_radius();
                let direct_effect = active.flight.direct_effect();
                let blast_effect = active.flight.blast_effect();
                let proj_dir = active.flight.velocity();
                let result = active.flight.advance_combat_amplified(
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
                    |origin, direction, reach| amp_surfaces.crossings(origin, direction, reach),
                    |wire| {
                        policy.healing
                            || (policy.affects_allies
                                && (wire == owner.entity
                                    || (!ffa
                                        && all_weapon_targets.iter().any(|target| {
                                            target.wire == wire && target.team == context.team
                                        }))))
                    },
                );
                let proj_barrier_damage = active.flight.barrier_impact_damage();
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
                    self.position_projectile_controller(entity, context.tick);
                    self.report_rebound_position(entity, context.tick);
                    continue;
                }
                Ok(Some(end)) => {
                    if let Some((deflector, (reflect, _eye, aim))) = end
                        .contact
                        .filter(|wire| {
                            !policy.healing
                                && !(policy.affects_allies
                                    && !ffa
                                    && self.actor_team(*wire) == Some(context.team))
                        })
                        .and_then(|wire| {
                            self.check_player_deflect(wire, proj_dir)
                                .map(|state| (wire, state))
                        })
                    {
                        let team = self.actor_team(deflector).unwrap_or(context.team);
                        if reflect
                            && self.world.get_mut::<AdmittedFlight>(entity).is_some_and(
                                |mut active| {
                                    active.flight.redirect(
                                        deflector,
                                        team,
                                        end.point,
                                        aim,
                                        context.tick,
                                    )
                                },
                            )
                        {
                            self.position_projectile_controller(entity, context.tick);
                            self.report_rebound_position(entity, context.tick);
                            continue;
                        }
                        // Absorption ends the original alias without an impact script,
                        // explosion, attachment, knockback, or a manufactured hit.
                        self.finish_projectile_controller(
                            entity,
                            end.point,
                            false,
                            false,
                            context.tick,
                        );
                        outcomes.push(FlightOutcome::Ended {
                            token,
                            travelled: end.travelled,
                            impact: false,
                            point: None,
                        });
                        self.complete_observed_projectile(
                            entity,
                            context.tick,
                            false,
                            Some(end.point),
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
                        continue;
                    }
                    if end.expired && !end.impact && end.contact.is_none() {
                        let children = self
                            .world
                            .get_mut::<AdmittedFlight>(entity)
                            .and_then(|mut active| {
                                let pattern = active.expiry_volley.take()?;
                                let children: Vec<_> = pattern
                                    .launch_continuation(end.point, proj_dir, context.tick)
                                    .map(|mut flight| {
                                        flight.inherit_continuation(&active.flight);
                                        AdmittedFlight {
                                            expiry_volley: None,
                                            token: active.token,
                                            launch_frame: active.launch_frame,
                                            flight,
                                            stun: None,
                                            hit_effect: None,
                                            impact_spawn: None,
                                            mine: None,
                                            presentation: None,
                                        }
                                    })
                                    .collect();
                                Some(children)
                            })
                            .unwrap_or_default();
                        for mut child in children {
                            let Some(sequence) =
                                self.services().next_continuation_projectile.checked_add(1)
                            else {
                                break;
                            };
                            self.services_mut().next_continuation_projectile = sequence;
                            child.token = ProjectileToken::continuation(sequence);
                            self.spawn_admitted_launches(connection, original_owner, vec![child]);
                        }
                    }
                    let authored_continuation = self.finish_projectile_controller(
                        entity,
                        end.point,
                        end.impact,
                        end.expired,
                        context.tick,
                    );
                    if let Some((definition, profile)) = self
                        .world
                        .get::<AdmittedFlight>(entity)
                        .and_then(|active| active.flight.definition())
                        .and_then(|d| {
                            Some((
                                d,
                                self.config()
                                    .script_graphs
                                    .as_ref()?
                                    .0
                                    .projectile_field(d)?,
                            ))
                        })
                    {
                        // A native travelling continuation creates its own actor and
                        // complete parameterized PlayScript. Do not spawn/damage a
                        // second manual copy when its termination entry was queued.
                        if !(authored_continuation
                            && matches!(
                                profile,
                                crate::script_graph::ProjectileField::Travel { .. }
                            ))
                        {
                            self.begin_projectile_field(
                                owner,
                                context.team,
                                definition,
                                profile,
                                &end,
                                proj_dir,
                                context.tick,
                            );
                        }
                    }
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
                    // Settle impact and expiry effects before retaining the flight:
                    // stopped controllers skip future simulation ticks, so any
                    // unprocessed consequences would otherwise be lost forever.
                    if self
                        .world
                        .get::<AdmittedFlight>(entity)
                        .and_then(|active| active.flight.script_entity)
                        .and_then(|wire| self.deployable(wire))
                        .is_some_and(|dep| dep.projectile_controller_stopped)
                    {
                        continue;
                    }
                    outcomes.push(FlightOutcome::Ended {
                        token,
                        travelled: end.travelled,
                        impact: end.impact,
                        point: end.impact.then_some(end.point),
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
                        if let Some(wire) = self
                            .world
                            .get::<AdmittedFlight>(entity)
                            .and_then(|active| active.flight.script_entity)
                        {
                            self.retire_projectile_controller(wire);
                        }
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
