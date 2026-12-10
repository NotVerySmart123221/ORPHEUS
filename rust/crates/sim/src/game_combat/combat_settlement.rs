use super::*;

impl RoomSimulation {
    /// One deployed-mine scan pass for the tick: owner guards, arming,
    /// the trigger volume and the poison accumulator. Returns the settled
    /// ModifyHealth hits for the caller to deliver like every other hit.
    pub fn step_mines(
        &mut self,
        tick: u32,
        now: Duration,
        queries: &BotQueries<'_>,
    ) -> Result<Vec<BotHit>, CombatError> {
        let weapon = self.weapon_targets(queries, tick)?;
        let free_for_all = queries.free_for_all();
        // Owner liveness is keyed by the wire the deployer recorded: the
        // body entity. A replaced body leaves this index, which retires the
        // actor and follows its poison out.
        let mut owners = BTreeMap::new();
        for handle in self.actors_index().players_by_owner.values() {
            if let Some(state) = self.world.get::<PlayerBodyState>(handle.entity) {
                owners.insert(state.id.entity, (state.id.entity, state.team));
            }
        }
        let targets = |team: u8| {
            weapon
                .iter()
                .filter(|target| free_for_all || target.team != team)
                .map(|target| (target.wire, target.pose.clone()))
                .collect()
        };
        let wall = |origin, direction, reach, radius| {
            queries
                .projectile_wall(origin, direction, reach, radius as f32)
                .ok()
                .flatten()
                .map(|hit| hit.distance)
        };
        let live = |owner: u32| owners.get(&owner).copied();
        let settlements = mine_room::step_mines_ecs(&mut self.world, tick, &targets, &wall, &live)?;
        let mut hits = Vec::new();
        for settlement in settlements {
            let context = ShotContext {
                team: settlement.team,
                quanta: 0,
                tick,
                now,
            };
            let impact = Impact {
                boost_sources: Default::default(),
                tags: settlement.tags,
                entity: settlement.target,
                distance: settlement.distance,
                damage: settlement.amount,
                critical: false,
                loadout: settlement.loadout,
                impulse: None,
                geometry: None,
            };
            if self
                .actors_index()
                .players_by_wire
                .contains_key(&settlement.target)
            {
                if let Some(hit) =
                    self.apply_player_impact(settlement.source, tick, context, &impact)?
                {
                    hits.push(hit);
                }
            } else if let Some(hit) =
                self.apply_bot_impact(settlement.source, tick, context, &impact)?
            {
                hits.push(hit);
            }
        }
        Ok(hits)
    }

    /// Deployed actors the delivery pass reconciles against each viewer.
    pub fn live_mines(&self) -> Vec<mine_room::DeployedMine> {
        mine_room::live_mines_ecs(&self.world)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_deploy_mine(&mut self, body: BodyId, position: [f64; 3], tick: u32) {
        let team = self.player_body(body).unwrap().team;
        let contract = impact_mine::MineContract {
            arm: 0.0,
            duration: 0.032,
            total: 2.0,
            ..impact_mine::FIXTURE_RELOCATED_MINE
        };
        mine_room::deploy_mine_ecs(
            &mut self.world,
            &impact_mine::ActorSpawn {
                definition: contract.deploy_definition,
                script: contract.deploy_script,
                contract,
            },
            mine_room::MineDeployer {
                owner: body.entity,
                body: body.entity,
                team,
                skin: Default::default(),
            },
            position,
            [0.0, 1.0, 0.0],
            tick,
        )
        .unwrap();
    }

    pub fn retire_projectiles(&mut self, connection: u32) {
        if let Some((_, order)) = self.player_flight_entities_by_connection(connection) {
            for entity in order {
                if let Some(wire) = self
                    .world
                    .get::<AdmittedFlight>(entity)
                    .and_then(|flight| flight.flight.script_entity)
                {
                    self.retire_projectile_controller(wire);
                }
                self.complete_observed_projectile(entity, 0, false, None);
                if let Some(wire) = self
                    .world
                    .get::<ServerProjectileWireComponent>(entity)
                    .map(|w| w.0)
                {
                    self.events_mut().retired_enemies.push(wire);
                }
                // Cleanup must remain usable while retiring a damaged room.
                let _ = self.world.despawn(entity);
            }
        }
    }

    pub fn clear_projectiles(&mut self) {
        mine_room::clear_mines_ecs(&mut self.world);
        let entities: Vec<Entity> = self
            .world
            .iter_entities()
            .filter_map(|e| e.get::<FlightOwnerComponent>().map(|_| e.id()))
            .collect();
        for entity in entities {
            if let Some(wire) = self
                .world
                .get::<AdmittedFlight>(entity)
                .and_then(|flight| flight.flight.script_entity)
            {
                self.retire_projectile_controller(wire);
            }
            self.complete_observed_projectile(entity, 0, false, None);
            if let Some(wire) = self
                .world
                .get::<ServerProjectileWireComponent>(entity)
                .map(|w| w.0)
            {
                self.events_mut().retired_enemies.push(wire);
            }
            let _ = self.world.despawn(entity);
        }
    }

    pub(in crate::game_combat) fn apply_bot_impact(
        &mut self,
        source: u32,
        shot_frame: u32,
        context: ShotContext,
        impact: &Impact,
    ) -> Result<Option<BotHit>, CombatError> {
        if self.state_mut(impact.entity)?.is_none() {
            // An impact carrying a retired wire identity must not damage its
            // replacement body.
            return Ok(None);
        }
        let (attacker_out_dmg, _, _, _, _) = self.actor_combat_modifiers(source);
        let (_, victim_in_dmg, _, _, _) = self.actor_combat_modifiers(impact.entity);
        let invulnerable = self
            .actor_status(impact.entity)
            .and_then(|s| s.invulnerable_until)
            .is_some_and(|until| context.tick < until);
        let raw_damage = if invulnerable {
            0.0
        } else {
            impact.damage * attacker_out_dmg * victim_in_dmg
        };
        #[cfg(feature = "lua-mods")]
        let damage_amount = self.mod_evaluate_damage(
            source,
            impact.entity,
            raw_damage,
            impact.critical,
            false,
            0,
            context.tick,
            context.now,
        );
        #[cfg(not(feature = "lua-mods"))]
        let damage_amount = raw_damage;
        if damage_amount <= 0.0 {
            return Ok(None);
        }
        self.wake_sleeping_actor(impact.entity, context.tick)?;
        let Some(state) = self.state_mut(impact.entity)? else {
            return Ok(None);
        };
        let Some(result) = Self::damage_bot_with_hit(
            state,
            damage_amount,
            Death {
                time: context.now.as_secs_f64(),
                frame: context.tick,
                killer: source,
            },
            context.now,
            Some(impact),
        ) else {
            return Ok(None);
        };
        let entity = state.bot.entity;
        let victim_team = state.bot.spawn.team;
        let victim_is_pve_enemy = state.enemy.is_some();
        let victim_is_boss = state
            .enemy
            .as_ref()
            .is_some_and(|enemy| enemy.scripts.is_boss());
        let target_facts = state.health_target_facts();
        let health = bot_health_update(state, result.killed);
        self.events_mut().scripted_health.push(health);
        self.record_recent_attacker(source, entity, context.tick);
        let attacker_owner = self.resolve_player_owner(source).map(|(owner, _)| owner);
        if let Some(attacker_owner) = attacker_owner {
            self.services_mut().scoreboard.record_damage(
                attacker_owner,
                entity,
                result.dealt,
                impact.critical,
                Self::sim_now_secs(context.tick),
            );
        }
        let elim_fire = attacker_owner.map_or(100, |owner| {
            self.services()
                .scoreboard
                .preview_elimination_fire(owner, entity)
        });
        let hit = BotHit {
            damage: AppliedDamage {
                source,
                amount: result.dealt,
                named_pool_losses: result.named_pool_losses,
                tags: impact.tags,
                target_facts,
            },
            notices: [
                Some(CombatNotice::Hit {
                    target: entity,
                    dealt: result.dealt,
                    critical: impact.critical,
                    killed: result.killed,
                    shot_frame,
                }),
                result.killed.then_some(CombatNotice::Elimination {
                    killer: source,
                    victim: entity,
                    loadout: impact.loadout.unwrap_or(0),
                    fire: elim_fire,
                    assist: false,
                }),
            ],
        };
        self.record_health_applied(
            source,
            entity,
            -result.dealt,
            result.killed,
            Some(HealthDamageEvidence {
                impact: Some((impact, &hit.damage.target_facts)),
                named_pool_losses: &hit.damage.named_pool_losses,
                frame: Some(context.tick),
            }),
        );
        self.record_actor_hurt_voice(
            entity,
            true,
            source,
            impact.critical,
            result.killed,
            context.tick,
        );
        if result.killed {
            if let Some(e) = self.actor_entity_for_wire(entity) {
                if let Ok(mut ent) = self.world.get_entity_mut(e) {
                    ent.remove::<RecentAttackerComponent>();
                }
            }
            self.record_enemy_elimination(source, entity, victim_team, context.tick);
            if let Some(attacker_owner) = attacker_owner {
                let now_secs = Self::sim_now_secs(context.tick);
                if impact.critical {
                    self.services_mut().scoreboard.record_elimination_detail(
                        attacker_owner,
                        true,
                        false,
                        false,
                        now_secs,
                    );
                }
                if victim_is_pve_enemy {
                    let stat = if victim_is_boss {
                        crate::game_stats::ELITE_KILLS
                    } else {
                        crate::game_stats::ZOMNIC_KILLS
                    };
                    self.services_mut().scoreboard.record_hero_stat(
                        attacker_owner,
                        stat,
                        1.0,
                        now_secs,
                    );
                }
            }
            #[cfg(feature = "lua-mods")]
            self.mod_on_kill(source, entity, impact.critical, context.tick, context.now);
        }
        Ok(Some(hit))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::game_combat) fn damage_bot(
        state: &mut BotState,
        amount: f64,
        source: Death,
        now: Duration,
    ) -> Option<crate::vitals::Damage> {
        Self::damage_bot_with_hit(state, amount, source, now, None)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn kill_bot_for_test(&mut self, entity: u32, tick: u32, now: Duration) {
        self.config_mut().combat_active = true;
        let state = self
            .state_mut(entity)
            .expect("test bot state lookup")
            .expect("test bot entity");
        Self::damage_bot(
            state,
            10_000.0,
            Death {
                killer: 0xa000_0100,
                frame: tick,
                time: now.as_secs_f64(),
            },
            now,
        );
    }

    pub(in crate::game_combat) fn damage_bot_with_hit(
        state: &mut BotState,
        amount: f64,
        source: Death,
        now: Duration,
        impact: Option<&Impact>,
    ) -> Option<crate::vitals::Damage> {
        if state.bot.dead {
            return None;
        }
        let tags = impact.map_or(&crate::script_init::HitTags::EMPTY, |hit| &hit.tags);
        let result = state.vitals.damage_with_tags(amount, source, tags);
        if let Some(script) = &mut state.stock_script {
            script.on_damage(state.vitals.total(), source, tags);
        }
        if result.killed {
            state.bot.died(source.frame);
            if let Some(script) = &mut state.stock_script {
                script.on_death(source, impact);
            }
            if let Some(enemy) = &mut state.enemy {
                if let Err(error) = enemy.scripts.queue_death(source, impact) {
                    enemy.halt(&mut state.bot, format!("enemy death input: {error}"));
                }
            }
            state.respawn_at = state
                .enemy
                .is_none()
                .then(|| now.saturating_add(BOT_RESPAWN_TIME));
        }
        (result.dealt > 0.0).then_some(result)
    }

    pub fn finish_tick(
        &mut self,
        queries: &BotQueries<'_>,
        tick: u32,
        now: Duration,
    ) -> Result<Vec<BotReplacement>, CombatError> {
        self.prepare_movement_frame(tick)?;
        self.prepare_spatial_frame(tick)?;
        self.advance_projectile_pulls(queries, tick)?;
        self.advance_projectile_fields(tick, now)?;
        let motion_frame = self.movement_contact_frame();
        self.states().try_for_each(|state| state.map(|_| ()))?;
        self.validate_gate_and_encounter_handles()?;
        if !self.actors_index().players_by_wire.is_empty() {
            let defenders: Arc<[u32]> = Arc::from(self.collect_junkenstein_defenders());
            self.set_junkenstein_defenders(Arc::clone(&defenders));
            self.set_player_defenders(defenders);
        }
        let stock_launches = self.advance_stock_bots(queries, tick);
        self.advance_attached_bodies(queries, tick)?;
        if !stock_launches.is_empty() || !self.events().external_enemy_damage.is_empty() {
            self.activate_combat();
        }
        if !self.config().combat_active {
            self.advance_deployables_at(tick, now);
            self.collect_local_health_events();
            self.settle_authored_requests(tick, now)?;
            self.settle_environment(tick, now)?;
            self.step_interactive_props_and_pvp(tick, now)?;
            self.flush_health_events();
            return self.respawn_due(tick, now);
        }
        let mut enemy_damage = std::mem::take(&mut self.events_mut().external_enemy_damage);
        let states = self.checked_states()?;
        let has_enemies = states.iter().any(|state| state.enemy.is_some());
        let external_and_players = if has_enemies {
            self.collect_player_enemy_targets()
        } else {
            Vec::new()
        };
        let has_roster = has_enemies
            && (self.config().player_targets_active
                || !self.actors_index().players_by_wire.is_empty()
                || self.events().external_targets.is_some()
                || !stock_launches.is_empty()
                || !self.enemy_projectile_entities_ordered().is_empty());
        let roster =
            has_roster.then(|| {
                Arc::new(
                    external_and_players
                        .iter()
                        .cloned()
                        .chain(states.iter().copied().map(|state| {
                            crate::script_enemy::EnemyTarget {
                                hero: Some(state.bot.spawn.hero),
                                filter_flags: Some(
                                    1 | (0x0080_0000 << state.bot.spawn.team)
                                        | if state.bot.dead { 0x10 } else { 0 },
                                ),
                                tags: state.target_tags(),
                                health: Some(state.vitals.total()),
                                velocity: Some(state.bot.velocity),
                                script_state: state.script_state(),
                                entity: state.bot.entity,
                                team: state.bot.spawn.team,
                                pose: queries.target(&state.bot),
                                alive: !state.bot.dead,
                            }
                        }))
                        .collect(),
                )
            });
        let npc_hitscan_targets = if has_roster {
            self.npc_weapon_targets(queries, tick)?
        } else {
            Vec::new()
        };
        let mut retired = Vec::new();
        let mut launched = Vec::new();
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        let mut recorded_rays = Vec::new();
        let witch_present = states.iter().copied().any(|state| {
            !state.bot.dead
                && state
                    .enemy
                    .as_ref()
                    .is_some_and(|enemy| enemy.scripts.has_ally_heal_beam())
        });
        let witch_allies = if witch_present {
            states
                .iter()
                .copied()
                .filter_map(|state| {
                    let enemy = state.enemy.as_ref()?;
                    let current = state.vitals.total();
                    let maximum = state.vitals.maximum();
                    (!state.bot.dead
                        && state.vitals.death().is_none()
                        && enemy.fault.is_none()
                        && current < maximum)
                        .then(|| {
                            let favored = enemy
                                .scripts
                                .body_has_target_tag(
                                    &enemy.graphs,
                                    &enemy.binding,
                                    0x0d60_0000_0000_011e,
                                )
                                .unwrap_or(false);
                            (state.bot.entity, (favored, current / maximum))
                        })
                })
                .collect::<HashMap<_, _>>()
        } else {
            HashMap::new()
        };
        let pause_senders = states
            .iter()
            .copied()
            .filter(|state| {
                state
                    .enemy
                    .as_ref()
                    .is_some_and(|enemy| enemy.fault.is_none() && enemy.scripts.boss_pause_active())
            })
            .count();
        let mode_boss_pause = self.encounter_boss_pause();
        let retired_entities_snapshot = Arc::clone(&self.actors_index().retired_entity_ids);
        let bot_entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        let mut pending_scene_messages = Vec::new();
        let mut pending_scripted_health = Vec::new();
        for entity in bot_entities {
            let mut state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle");
            let BotState {
                bot, vitals, enemy, ..
            } = &mut *state;
            if let Some(enemy) = enemy.as_mut().filter(|enemy| enemy.fault.is_none()) {
                if let Some(frame) = &motion_frame {
                    frame.stage_bot(bot, tick);
                }
                if bot.dead || vitals.death().is_some() {
                    enemy.scripts.clear_pending_script_motion();
                }
                if let Some(motion) = enemy
                    .scripts
                    .take_scripted_motion(tick)
                    .filter(|_| !bot.dead && vitals.death().is_none())
                {
                    if !enemy.objective_mover_attached {
                        enemy.objective_mover_attached = queries.attach_objective_mover(bot);
                    }
                    if enemy.objective_mover_attached {
                        bot.apply_scripted_motion(tick, motion);
                    }
                }
                enemy.binding.frame = tick;
                enemy.binding.now_secs = now.as_secs_f64();
                enemy.binding.retired_entities = Arc::clone(&retired_entities_snapshot);
                bot.queue_velocity_changes(enemy.scripts.take_velocity_changes());
                let stunned = bot.is_stunned(tick);
                enemy.scripts.set_control_blocked(stunned);
                let other_pause = pause_senders > usize::from(enemy.scripts.boss_pause_active());
                let room_pause = mode_boss_pause || other_pause;
                enemy.scripts.set_room_boss_pause(room_pause);
                if enemy.scripts.has_ally_heal_beam() {
                    let targets = roster.as_deref().map(Vec::as_slice).unwrap_or_default();
                    if let Err(error) = enemy.select_witch_targets(
                        bot,
                        tick,
                        queries,
                        if room_pause || stunned || vitals.death().is_some() {
                            &[]
                        } else {
                            targets
                        },
                        &witch_allies,
                    ) {
                        enemy.halt(bot, error.to_string());
                        continue;
                    }
                }
                if enemy.scripts.has_dual_beam_pursuit() {
                    let targets = roster.as_deref().map(Vec::as_slice).unwrap_or_default();
                    if let Err(error) = enemy.select_summoner_targets(
                        bot,
                        tick,
                        queries,
                        if room_pause || stunned || vitals.death().is_some() {
                            &[]
                        } else {
                            targets
                        },
                    ) {
                        enemy.halt(bot, error.to_string());
                        continue;
                    }
                }
                if enemy.scripts.has_ranged_arc_only() {
                    let targets = roster.as_deref().map(Vec::as_slice).unwrap_or_default();
                    enemy.aim_zombardier(
                        bot,
                        tick,
                        queries,
                        if room_pause || stunned || vitals.death().is_some() {
                            &[]
                        } else {
                            targets
                        },
                    );
                }
                if stunned {
                    bot.stop_objective(tick);
                } else if let Err(error) = enemy.approach_gate(bot, tick, queries) {
                    bot.stop_objective(tick);
                    enemy.halt(bot, error.to_string());
                    continue;
                }
                if let Err(error) = enemy.advance_boss_weapon(
                    bot,
                    tick,
                    queries,
                    room_pause || stunned || vitals.death().is_some(),
                    &external_and_players,
                ) {
                    bot.stop_objective(tick);
                    enemy.halt(bot, error.to_string());
                    continue;
                }
                let navigation_pose = bot.movement(tick);
                enemy.binding.pose = navigation_pose;
                enemy.binding.roster = roster.clone();
                // Sample the facing already held at entry without overriding the
                // bot's navigation pose if the script releases it this update.
                if let Some([yaw, pitch]) = enemy
                    .scripts
                    .authored_facing(enemy.binding.body)
                    .filter(|_| {
                        !bot.dead
                            && vitals.death().is_none()
                            && enemy.scripts.cinematic_aim().is_none()
                    })
                {
                    enemy.binding.pose.yaw = yaw;
                    enemy.binding.pose.pitch = pitch;
                }
                let advanced = enemy
                    .scripts
                    .advance(&enemy.graphs, &enemy.binding, vitals, tick);
                enemy.binding.pose = navigation_pose;
                if let Err(error) = advanced {
                    eprintln!("enemy {} halted: {error}", enemy.binding.body);
                    bot.stop_objective(tick);
                    enemy.halt(bot, error);
                } else if let Some(aim) = enemy.scripts.cinematic_aim() {
                    bot.apply_encounter_aim(aim, tick);
                } else if let Some(aim) = enemy.scripts.authored_facing(enemy.binding.body) {
                    bot.apply_encounter_aim(aim, tick);
                } else if enemy.scripts.is_boss() {
                    if let Some(direction) = enemy.scripts.facing_direction() {
                        bot.apply_encounter_facing(direction, tick);
                    }
                }
                if enemy.fault.is_none() {
                    let shots = enemy.scripts.take_weapon_shots(
                        &enemy.graphs,
                        &enemy.binding,
                        vitals,
                        tick,
                    );
                    launched.extend(shots.projectiles);
                    for volley in shots.hitscan {
                        for pellet in volley.pellets {
                            let targets = npc_hitscan_targets.iter().filter_map(|target| {
                                target.hostile_to(
                                    bot.entity,
                                    enemy.binding.team,
                                    queries.free_for_all(),
                                )
                            });
                            match pellet.resolve_combat(targets, |origin, direction, reach| {
                                queries.hitscan_wall(origin, direction, reach)
                            }) {
                                Ok(Some(impact)) => {
                                    #[cfg(any(
                                        test,
                                        feature = "inspector",
                                        feature = "test-support"
                                    ))]
                                    recorded_rays.push(crate::game_debug::DebugRay {
                                        tick,
                                        source: bot.entity,
                                        kind: "hitscan",
                                        origin: pellet.origin,
                                        end: crate::static_ray::along(
                                            pellet.origin,
                                            pellet.direction,
                                            impact.distance,
                                        ),
                                        hit: "actor",
                                        target: Some(impact.entity),
                                        critical: impact.critical,
                                        surface: None,
                                        script: None,
                                    });
                                    enemy_damage.push(crate::script_enemy::EnemyDamage {
                                        source: bot.entity,
                                        target: impact.entity,
                                        impact: Some(impact),
                                        amount: enemy
                                            .scripts
                                            .outgoing_damage(impact.damage, &volley.damage_tags),
                                    });
                                }
                                Ok(None) => {
                                    #[cfg(any(
                                        test,
                                        feature = "inspector",
                                        feature = "test-support"
                                    ))]
                                    {
                                        let (hit, end) = match queries
                                            .hitscan_wall(
                                                pellet.origin,
                                                pellet.direction,
                                                pellet.reach,
                                            )
                                            .ok()
                                            .flatten()
                                        {
                                            Some(distance) => (
                                                "world",
                                                crate::static_ray::along(
                                                    pellet.origin,
                                                    pellet.direction,
                                                    distance,
                                                ),
                                            ),
                                            None => (
                                                "none",
                                                crate::static_ray::along(
                                                    pellet.origin,
                                                    pellet.direction,
                                                    pellet.reach,
                                                ),
                                            ),
                                        };
                                        recorded_rays.push(crate::game_debug::DebugRay {
                                            tick,
                                            source: bot.entity,
                                            kind: "hitscan",
                                            origin: pellet.origin,
                                            end,
                                            hit,
                                            target: None,
                                            critical: false,
                                            surface: None,
                                            script: None,
                                        });
                                    }
                                }
                                Err(_) => {}
                            }
                        }
                    }
                }
                pending_scene_messages.extend(enemy.scripts.take_scene_messages());
                enemy_damage.extend(enemy.scripts.take_scripted_damage());
                if vitals.death().is_some() && !bot.dead {
                    bot.died(tick);
                    enemy.scripts.clear_pending_script_motion();
                }
                if let Some(health) = vitals.take_cumulative_update() {
                    pending_scripted_health.push(EntityUpdate {
                        entity: bot.entity,
                        operation: Some(Operation::Update(vec![health])),
                        ..Default::default()
                    });
                }
                if enemy.fault.is_none() {
                    if let Err(error) =
                        enemy
                            .scripts
                            .queue_common_corpse_retirement(&enemy.binding, vitals, tick)
                    {
                        enemy.halt(bot, error);
                    }
                }
                if enemy.fault.is_none() && enemy.scripts.retirement_requested {
                    if let Err(error) =
                        enemy
                            .scripts
                            .teardown(&enemy.graphs, &enemy.binding, vitals)
                    {
                        enemy.halt(bot, error);
                    } else {
                        retired.push(bot.entity);
                        pending_scene_messages.extend(enemy.scripts.take_scene_messages());
                    }
                }
            }
        }
        {
            let events = self.events_mut();
            events.scene_messages.extend(pending_scene_messages);
            events.scripted_health.extend(pending_scripted_health);
        }
        #[cfg(any(test, feature = "inspector", feature = "test-support"))]
        for ray in recorded_rays {
            self.record_debug_ray(ray);
        }
        self.collect_local_health_events();
        // +80 voice callbacks are a separate phase after all ordinary actor updates.
        // Select through read-only facts before taking a mutable actor reference.
        let voiced =
            self.states()
                .try_fold(Vec::new(), |mut bodies, state| -> Result<_, CombatError> {
                    let state = state?;
                    if let Some(enemy) = state.enemy.as_ref() {
                        if enemy.fault.is_none() && enemy.scripts.has_polled_voice() {
                            bodies.push(state.bot.entity);
                        }
                    }
                    Ok(bodies)
                })?;
        for body in voiced {
            let BotState {
                bot, vitals, enemy, ..
            } = self.state_mut(body)?.expect("checked voiced body");
            if let Some(enemy) = enemy.as_mut().filter(|enemy| enemy.fault.is_none()) {
                if let Err(error) = enemy
                    .scripts
                    .poll_voice(&enemy.graphs, &enemy.binding, vitals)
                {
                    bot.stop_objective(tick);
                    enemy.halt(bot, error);
                }
            }
        }
        self.collect_local_health_events();
        self.advance_enemy_projectiles(queries, tick, &mut enemy_damage)?;
        self.spawn_stock_shots(stock_launches);
        for projectile in launched {
            let order = self.alloc_ecs_order();
            self.world
                .spawn((projectile, EnemyFlightOrderComponent(order)));
        }
        for hit in enemy_damage {
            if !self.settle_health_with_impact(
                hit.target,
                HealthEffect::Damage(hit.amount),
                Death {
                    time: now.as_secs_f64(),
                    frame: tick,
                    killer: hit.source,
                },
                now,
                hit.impact.as_ref(),
            )? {
                self.events_mut().external_enemy_damage.push(hit);
            }
        }
        self.advance_deployables_at(tick, now);
        self.settle_authored_requests(tick, now)?;
        for wire in retired {
            let Some(entity) = self.actors_index_mut().by_wire.shift_remove(&wire) else {
                continue;
            };
            if let Some(enemy) = self
                .world
                .get::<BotState>(entity)
                .and_then(|state| state.enemy.as_ref())
            {
                let identities = [enemy.binding.body, enemy.binding.controller];
                Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).extend(identities);
            }
            self.world.despawn(entity);
            self.events_mut().retired_enemies.push(wire);
        }
        if witch_present || self.has_any_witch_staff_links() {
            self.sync_witch_staff_links()?;
            self.collect_local_health_events();
        }
        self.settle_environment(tick, now)?;
        self.step_interactive_props_and_pvp(tick, now)?;
        let replacements = self.respawn_due(tick, now);
        self.record_poses(queries, tick)?;
        let replacements = replacements?;
        self.flush_health_events();
        Ok(replacements)
    }

    pub(in crate::game_combat) fn sync_witch_staff_links(&mut self) -> Result<(), CombatError> {
        use crate::{script_enemy::WitchStaffSource, vitals::PoolKind};
        let pools = [Some(PoolKind::Health), Some(PoolKind::Armour)];
        let desired = self
            .checked_states()?
            .into_iter()
            .filter_map(|state| {
                let enemy = state.enemy.as_ref()?;
                if state.bot.dead || enemy.fault.is_some() || !enemy.scripts.has_ally_heal_beam() {
                    return None;
                }
                let (target, amount) = enemy.scripts.witch_staff_effect()?;
                let source = WitchStaffSource {
                    controller: enemy.binding.controller,
                    name: state.bot.spawn.name.clone(),
                    health: pools.map(|kind| state.vitals.amount(kind, false)),
                    capacity: pools.map(|kind| state.vitals.amount(kind, true)),
                };
                Some((state.bot.entity, (target, source, amount)))
            })
            .collect::<IndexMap<_, _>>();
        let mut links = self.take_witch_staff_links();
        let stale = links
            .extract_if(.., |source, (target, _)| {
                desired
                    .get(source)
                    .is_none_or(|(current, _, _)| current != target)
            })
            .collect::<Vec<_>>();
        for (source, (target, instance)) in stale {
            if let Some(state) = self.state_mut(target)? {
                if let Some(enemy) = state.enemy.as_mut().filter(|enemy| enemy.fault.is_none()) {
                    if let Err(error) = enemy.scripts.sync_witch_staff(
                        &enemy.graphs,
                        &enemy.binding,
                        &mut state.vitals,
                        Some((source, instance)),
                        None,
                    ) {
                        enemy.halt(&mut state.bot, error);
                    }
                }
            }
        }
        for (source, (target, caster, amount)) in desired {
            if let Some(state) = self.state_mut(target)?.filter(|state| !state.bot.dead) {
                if let Some(enemy) = state.enemy.as_mut().filter(|enemy| enemy.fault.is_none()) {
                    enemy.scripts.record_witch_staff_source(source, caster);
                    if links.contains_key(&source) {
                        continue;
                    }
                    match enemy.scripts.sync_witch_staff(
                        &enemy.graphs,
                        &enemy.binding,
                        &mut state.vitals,
                        None,
                        Some((source, amount)),
                    ) {
                        Ok(Some(instance)) => {
                            links.insert(source, (target, instance));
                        }
                        Ok(None) => (),
                        Err(error) => {
                            enemy.halt(&mut state.bot, error);
                        }
                    }
                }
            }
        }
        self.store_witch_staff_links(links);
        Ok(())
    }

    pub(in crate::game_combat) fn advance_enemy_projectiles(
        &mut self,
        queries: &BotQueries<'_>,
        tick: u32,
        damage: &mut Vec<crate::script_enemy::EnemyDamage>,
    ) -> Result<(), CombatError> {
        use crate::script_enemy::{EnemyDamage, EnemyProjectile};

        let pending = self.enemy_projectile_entities_ordered();
        if pending.is_empty() {
            return Ok(());
        }
        let targets = self.npc_weapon_targets(queries, tick)?;
        let mut children = Vec::new();
        let mut impulses = Vec::new();
        let mut candidates = Vec::with_capacity(targets.len());
        for handle in pending {
            let (prev_pos, seed_source, seed_team, incoming) = {
                let seed = self
                    .world
                    .get::<EnemyProjectile>(handle)
                    .expect("live enemy projectile");
                let (source, team) = seed
                    .flight
                    .combat_owner()
                    .unwrap_or((seed.source, seed.team));
                (seed.flight.position(), source, team, seed.flight.velocity())
            };
            let shooter_pose = self
                .world
                .get::<EnemyProjectile>(handle)
                .filter(|seed| seed.flight.affects_shooter())
                .and_then(|_| {
                    targets
                        .iter()
                        .find(|target| target.wire == seed_source)
                        .map(|target| (seed_source, target.pose.clone()))
                });
            candidates.clear();
            candidates.extend(targets.iter().filter_map(|target| {
                target.hostile_to(seed_source, seed_team, queries.free_for_all())
            }));
            let interceptors: Vec<u32> = candidates
                .iter()
                .filter_map(|(wire, _)| {
                    self.check_player_deflect(*wire, incoming)
                        .is_some()
                        .then_some(*wire)
                })
                .collect();
            let amp_surfaces = self.amplification_surfaces(
                seed_source,
                Some(seed_team),
                queries.free_for_all(),
                tick,
            );
            let (blast_radius, advanced, barrier_damage, next_pos) = {
                let mut projectile = self
                    .world
                    .get_mut::<EnemyProjectile>(handle)
                    .expect("live enemy projectile");
                projectile.flight.set_contact_interceptors(interceptors);
                let blast_radius = projectile.flight.blast_radius();
                let advanced = projectile.flight.advance_combat_amplified(
                    tick,
                    &candidates,
                    shooter_pose,
                    |origin, direction, reach, radius| {
                        queries.projectile_wall_readonly(origin, direction, reach, radius)
                    },
                    |origin, direction, reach| amp_surfaces.crossings(origin, direction, reach),
                    |_| false,
                );
                let barrier_damage = projectile.flight.barrier_impact_damage();
                let next_pos = advanced
                    .as_ref()
                    .ok()
                    .and_then(|end| end.as_ref())
                    .map_or_else(|| projectile.flight.position(), |end| end.point);
                (blast_radius, advanced, barrier_damage, next_pos)
            };
            let step_delta = [
                next_pos[0] - prev_pos[0],
                next_pos[1] - prev_pos[1],
                next_pos[2] - prev_pos[2],
            ];
            let step_dist = crate::static_ray::norm(step_delta);
            let barrier_hit = if step_dist > 1e-5
                && (!self.actors_index().pet_entities.is_empty()
                    || !self.actors_index().deployable_entities.is_empty())
            {
                let dir = step_delta.map(|v| v / step_dist);
                self.intercept_barrier_ray(
                    Some(seed_team),
                    queries.free_for_all(),
                    prev_pos,
                    dir,
                    step_dist,
                    barrier_damage,
                    seed_source,
                    tick,
                    Duration::from_secs_f64(
                        f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64(),
                    ),
                )
                .map(|(_, dist)| crate::static_ray::along(prev_pos, dir, dist))
            } else {
                None
            };
            if let Some(hit_pt) = barrier_hit {
                self.complete_observed_projectile(handle, tick, true, Some(hit_pt));
                self.world.despawn(handle);
                continue;
            }
            if let Ok(Some(end)) = &advanced {
                if let Some((deflector, (reflect, _eye, aim))) = end.contact.and_then(|wire| {
                    self.check_player_deflect(wire, incoming)
                        .map(|state| (wire, state))
                }) {
                    let team = self.actor_team(deflector).unwrap_or(seed_team);
                    if reflect
                        && self.world.get_mut::<EnemyProjectile>(handle).is_some_and(
                            |mut projectile| {
                                projectile
                                    .flight
                                    .redirect(deflector, team, end.point, aim, tick)
                            },
                        )
                    {
                        self.report_rebound_position(handle, tick);
                        continue;
                    }
                    self.complete_observed_projectile(handle, tick, false, Some(end.point));
                    self.world.despawn(handle);
                    continue;
                }
            }
            let reflected_damage_scale = if self
                .actors_index()
                .players_by_wire
                .contains_key(&seed_source)
            {
                self.actor_combat_modifiers(seed_source).0
            } else {
                1.0
            };
            let mut projectile = self
                .world
                .get_mut::<EnemyProjectile>(handle)
                .expect("live enemy projectile");
            let mut prop_blast_point = None;
            let mut impact_hit = false;
            let mut end_point = None;
            match advanced {
                Ok(None) => {
                    self.report_rebound_position(handle, tick);
                    continue;
                }
                Ok(Some(end)) => {
                    impact_hit = end.impact;
                    end_point = Some(end.point);
                    if end.impact {
                        if blast_radius > 0.0 {
                            queries.break_in_sphere(end.point, blast_radius);
                        }
                        prop_blast_point = Some(end.point);
                    }
                    let source = seed_source;
                    let team = seed_team;
                    #[cfg(feature = "inspector")]
                    crate::owner_trace::playtest(format_args!(
                        "npc-projectile event=ended source={source:08x} tick={tick} contact={:?} point={:?} travelled_s={} expired={} impacts={}",
                        end.contact,
                        end.point,
                        end.travelled,
                        end.expired,
                        end.impacts.len()
                    ));
                    if end.expired {
                        if let Some(split) = projectile.split.take() {
                            children.extend(split.launch(source, team, end.point, tick));
                        }
                    }
                    let tags = projectile.damage_tags.clone();
                    let shooter = self
                        .actors_index()
                        .by_wire
                        .get(&source)
                        .and_then(|&body| self.world.get::<BotState>(body))
                        .and_then(|state| state.enemy.as_ref());
                    for impact in end.impacts {
                        if let Some(delta) = impact.impulse {
                            impulses.push((impact.entity, delta));
                        }
                        if impact.damage > 0.0 {
                            damage.push(EnemyDamage {
                                source,
                                target: impact.entity,
                                impact: Some(impact),
                                amount: if self.actors_index().players_by_wire.contains_key(&source)
                                {
                                    impact.damage * reflected_damage_scale
                                } else {
                                    shooter.map_or(impact.damage, |enemy| {
                                        enemy.scripts.outgoing_damage(impact.damage, &tags)
                                    })
                                },
                            });
                        }
                    }
                }
                Err(_error) => {
                    #[cfg(feature = "inspector")]
                    crate::owner_trace::playtest(format_args!(
                        "npc-projectile event=failed source={:08x} tick={tick} reason={_error:?}",
                        projectile.source
                    ));
                }
            }
            self.complete_observed_projectile(handle, tick, impact_hit, end_point);
            self.world.despawn(handle);
            if let Some(point) = prop_blast_point {
                self.services_mut().interactive_props.hit_props_in_sphere(
                    point,
                    blast_radius.max(1.5),
                    14.0,
                );
            }
        }
        for projectile in children {
            let order = self.alloc_ecs_order();
            self.world
                .spawn((projectile, EnemyFlightOrderComponent(order)));
        }
        for (target, delta) in impulses {
            self.queue_combat_impulse(target, tick, delta)?;
        }
        Ok(())
    }

    pub(in crate::game_combat) fn respawn_due(
        &mut self,
        tick: u32,
        now: Duration,
    ) -> Result<Vec<BotReplacement>, CombatError> {
        // Validate the entire batch before retiring any entity handles.
        let mut prepared = Vec::new();
        let mut next_bot = self.actors_index().next_bot;
        for (slot, (&wire, &previous)) in self.actors_index().by_wire.iter().enumerate() {
            let state = self
                .world
                .get::<BotState>(previous)
                .ok_or(CombatError::MissingBot {
                    wire,
                    entity: previous,
                })?;
            check_bot_identity(wire, state)?;
            if !state.respawn_at.is_some_and(|deadline| deadline <= now) {
                continue;
            }
            if self.actors_index().by_wire.contains_key(&next_bot) {
                return Err(CombatError::BotIdInUse(next_bot));
            }
            let resurrect = state.resurrect_pending;
            let fresh = match resurrect {
                Some((pos, yaw, _)) => state.bot.respawned_at(
                    next_bot,
                    tick.saturating_add(BOT_RECORD_DELAY),
                    pos,
                    yaw,
                ),
                None => state
                    .bot
                    .respawned(next_bot, tick.saturating_add(BOT_RECORD_DELAY)),
            };
            next_bot = next_bot
                .checked_add(1)
                .ok_or(CombatError::BotIdsExhausted)?;
            let created =
                bot_create(&fresh, None).map_err(|source| CombatError::RespawnCreate {
                    wire: fresh.entity,
                    source,
                })?;
            prepared.push((
                slot,
                previous,
                fresh,
                state.base_target_tags.clone(),
                state.bot.entity,
                created,
                resurrect.map(|(_, _, healer)| healer),
            ));
        }
        let mut replacements = Vec::with_capacity(prepared.len());
        for (slot, previous, fresh, base_target_tags, retired, created, resurrected_by) in prepared
        {
            let fresh_wire = fresh.entity;
            if !self.world.despawn(previous) {
                return Err(CombatError::MissingBot {
                    wire: retired,
                    entity: previous,
                });
            }
            let stale_anchors: Vec<Entity> = self
                .world
                .iter_entities()
                .filter_map(|e| {
                    e.get::<SoulAnchorComponent>()
                        .is_some_and(|a| a.bot == Some(retired))
                        .then_some(e.id())
                })
                .collect();
            for entity in stale_anchors {
                let _ = self.world.despawn(entity);
            }
            self.remove_actor_status(retired);
            let stale_scripts: Vec<Entity> = self
                .world
                .iter_entities()
                .filter_map(|e| {
                    let is_ctrl = e
                        .get::<status_scripts::ActiveStatusScriptComponent>()
                        .is_some_and(|s| s.target_wire == retired);
                    let is_aura = e
                        .get::<status_scripts::ActiveAuraStatusComponent>()
                        .is_some_and(|a| a.key.0 == retired || a.key.2 == retired);
                    (is_ctrl || is_aura).then_some(e.id())
                })
                .collect();
            for entity in stale_scripts {
                let _ = self.world.despawn(entity);
            }
            let mut next_state = BotState::new(fresh, Some(tick));
            next_state.base_target_tags = base_target_tags;
            if let Some(catalog) = &self.config().stock_bots {
                next_state.stock_script = stock_bot::StockBotScript::start(
                    catalog,
                    &next_state.bot,
                    tick,
                    stock_bot::BodyEntry::Respawn,
                );
                if let (Some(healer), Some(script)) =
                    (resurrected_by, next_state.stock_script.as_mut())
                {
                    if let Some((_, frame)) = &self.spatial().spatial_frame {
                        script.set_spatial_frame(Arc::clone(frame));
                    }
                    script.on_resurrected(healer);
                }
            }
            let waits_for_presentation = next_state
                .stock_script
                .as_ref()
                .and_then(stock_bot::StockBotScript::projection)
                .is_some();
            let entity = self.world.spawn(next_state).id();
            self.actors_index_mut()
                .by_wire
                .replace_index(slot, fresh_wire)
                .map_err(|_| CombatError::BotIdInUse(fresh_wire))?;
            *self
                .actors_index_mut()
                .by_wire
                .get_index_mut(slot)
                .ok_or(CombatError::MissingBotSlot(slot))?
                .1 = entity;
            #[cfg(feature = "inspector")]
            crate::owner_trace::playtest(format_args!(
                "bot-respawn event=created tick={tick} old={retired:08x} new={fresh_wire:08x}"
            ));
            replacements.push(BotReplacement {
                retired,
                created,
                waits_for_presentation,
            });
        }
        self.actors_index_mut().next_bot = next_bot;
        Ok(replacements)
    }
}
