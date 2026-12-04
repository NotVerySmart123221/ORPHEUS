use super::*;

impl RoomSimulation {
    pub(crate) fn deliver_applied_heal(&mut self, source: u32, target: u32, amount: f64) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        let mut heal_cue = None;
        let mut self_heal_owner = None;
        if let Some(id) = self.player_handle_for_wire(source) {
            if let Some(state) = self.player_body_mut(id) {
                if let Some(runtime) = &mut state.runtime {
                    if let Err(error) = runtime.receive_applied_heal(source, target, amount) {
                        eprintln!(
                            "Owner heal event failed for {:08x}: {error}",
                            state.id.entity
                        );
                    }
                }
                if target != source {
                    heal_cue = Some((state.owner, state.id, state.frame));
                } else {
                    self_heal_owner = Some((state.owner, state.frame));
                }
            }
        }
        if let Some((owner, shot_frame)) = self_heal_owner {
            self.scoreboard
                .record_self_heal(owner, amount, Self::sim_now_secs(shot_frame));
        }
        if let Some((owner, listener, shot_frame)) = heal_cue {
            let now_secs = Self::sim_now_secs(shot_frame);
            self.scoreboard.record_heal(owner, amount, now_secs);
            if let Some((target_owner, _)) = self.resolve_player_owner(target) {
                self.scoreboard
                    .record_defensive_assist_link(owner, target_owner, now_secs);
            }
            self.replay.record_event(crate::game_replay::ReplayEvent {
                tick: shot_frame,
                kind: crate::game_replay::ReplayEventKind::HealBurst {
                    healer: source,
                    amount,
                },
            });
            if let Some(target_sample) = self.sample_health_body(target) {
                let target_full = self
                    .by_wire
                    .get(&target)
                    .and_then(|&entity| self.world.get::<super::super::BotState>(entity))
                    .map(|b| b.vitals.total() + 0.5 >= b.vitals.maximum())
                    .or_else(|| {
                        self.players_by_wire
                            .get(&target)
                            .and_then(|&entity| self.world.get::<PlayerBodyState>(entity))
                            .and_then(|p| p.vitals())
                            .map(|v| v.total() + 0.5 >= v.maximum())
                    })
                    .unwrap_or(false);
                let target_id = target_sample.identity();
                self.player_cues.push(super::super::PlayerRoomCue {
                    owner,
                    listener,
                    source: target_id,
                    notice: CombatNotice::HealConfirm {
                        target,
                        amount,
                        shot_frame,
                    },
                });
                self.player_cues.push(super::super::PlayerRoomCue {
                    owner,
                    listener,
                    source: target_id,
                    notice: CombatNotice::HealEvent {
                        healer: source,
                        target,
                        amount,
                        full: target_full,
                        loadout: 0,
                    },
                });
            }
            if amount >= 15.0 && self.by_wire.contains_key(&target) {
                self.schedule_bot_voice_reply(
                    target,
                    crate::actor_voice::STIMULUS_THANKS,
                    24,
                    shot_frame,
                );
            }
        }
    }

    pub(crate) fn take_player_projectile_launches(
        &mut self,
        id: BodyId,
    ) -> Option<Vec<AdmittedFlight>> {
        let state = self.player_body_mut(id)?;
        Some(std::mem::take(&mut state.launches))
    }

    pub(crate) fn take_player_hitscan(
        &mut self,
        id: BodyId,
    ) -> Vec<(PosedHitscan, crate::game_hitscan::HitTargetPolicy)> {
        self.player_body_mut(id)
            .map_or_else(Vec::new, |state| std::mem::take(&mut state.hitscan))
    }

    pub(crate) fn sync_player_activity(&mut self, activity: OwnerRoomActivity) {
        let ids: Vec<_> = self
            .players_by_owner
            .values()
            .map(|handle| handle.id)
            .collect();
        for id in ids {
            self.set_player_activity(id, activity);
        }
    }

    pub(crate) fn collect_player_enemy_targets(&self) -> Vec<EnemyTarget> {
        let mut targets: Vec<_> = self
            .players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter_map(PlayerBodyState::enemy_target)
            .collect();
        #[cfg(test)]
        if let Some(external) = &self.external_targets {
            targets.extend(external.iter().cloned());
        }
        targets.sort_unstable_by_key(|target| target.entity);
        targets
    }

    pub(crate) fn collect_junkenstein_defenders(&self) -> Vec<u32> {
        let mut defenders: Vec<_> = self
            .players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter_map(|state| Some((state.slot, state.junkenstein_defender()?)))
            .collect();
        defenders.sort_unstable_by_key(|entry| entry.0);
        defenders.into_iter().map(|entry| entry.1).collect()
    }

    pub(crate) fn team_member_counts(&self) -> Option<TeamMemberCounts> {
        self.team_member_counts
    }

    pub(crate) fn set_team_member_counts(&mut self, counts: TeamMemberCounts) {
        self.team_member_counts = Some(counts);
        for &entity in self.players_by_wire.values() {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                if let Some(runtime) = &mut state.runtime {
                    runtime.set_team_member_counts(counts);
                }
            }
        }
    }

    pub(crate) fn set_player_defenders(&mut self, defenders: Arc<[u32]>) {
        for &entity in self.players_by_wire.values() {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                if let Some(runtime) = &mut state.runtime {
                    runtime.set_defenders(Arc::clone(&defenders));
                }
            }
        }
    }

    pub(crate) fn take_player_defender_sightings(&mut self) -> Vec<DefenderSighting> {
        let mut sightings = Vec::new();
        for &entity in self.players_by_wire.values() {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                if let Some(runtime) = &mut state.runtime {
                    sightings.extend(runtime.take_sightings());
                }
            }
        }
        sightings
    }

    pub(crate) fn deliver_player_defender_sighting(&mut self, message: DefenderSighting) -> bool {
        let Some(&entity) = self.players_by_wire.get(&message.target) else {
            return false;
        };
        let Some(state) = self.world.get_mut::<PlayerBodyState>(entity) else {
            return false;
        };
        let state = state.into_inner();
        if state.junkenstein_defender() != Some(message.target) {
            return false;
        }
        if let Some(runtime) = &mut state.runtime {
            if let Err(error) = runtime.receive_sighting(message) {
                let id = state.id;
                eprintln!(
                    "Junkenstein defender message failed for {:08x}: {error}",
                    id.entity
                );
                if runtime.snapshot().is_none() {
                    self.retire_faulted_player_script(id);
                }
            }
        }
        true
    }

    pub(crate) fn deliver_player_defender_message(
        &mut self,
        id: BodyId,
        deadeye: Option<crate::script_player::DeadeyeScene>,
        message: DefenderMessage,
    ) -> bool {
        let Some(state) = self.player_body_mut(id) else {
            return false;
        };
        let Some(runtime) = &mut state.runtime else {
            return false;
        };
        if let Some(scene) = deadeye {
            runtime.set_deadeye_targets(scene);
        }
        match runtime.receive_defender_message(message) {
            Ok(_) => {
                state.mover.set_cinematic_aim(runtime.cinematic_aim());
                state.mover.set_authored_facing(runtime.authored_facing());
                true
            }
            Err(error) => {
                eprintln!(
                    "Junkenstein defender message failed for {:08x}: {error}",
                    id.entity
                );
                if runtime.snapshot().is_none() {
                    self.retire_faulted_player_script(id);
                } else {
                    state.mover.set_authored_facing(None);
                }
                false
            }
        }
    }

    pub(crate) fn deliver_player_defender_messages(
        &mut self,
        deadeye: Option<&crate::script_player::DeadeyeScene>,
        messages: &[DefenderMessage],
    ) {
        if messages.is_empty() {
            return;
        }
        let bodies: Vec<_> = self
            .players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter(|state| state.team == 0)
            .map(|state| state.id)
            .collect();
        for message in messages {
            for &id in &bodies {
                if !message.accepts_body(id.entity) {
                    continue;
                }
                self.deliver_player_defender_message(id, deadeye.cloned(), message.clone());
            }
        }
    }

    pub(crate) fn damage_player_body_by_wire(
        &mut self,
        id: BodyId,
        amount: f64,
        source: Death,
        impact: Option<(&Impact, &HealthTargetFacts)>,
    ) -> Option<(u32, Damage, Option<EntityUpdate>)> {
        let protected_hero = self.protected_hero;
        let state = self.player_body_mut(id)?;
        if protected_hero == Some(state.hero) {
            return None;
        }
        let owner = state.owner;
        let entity = state.id.entity;
        let had_armor_or_shield = state.vitals().is_some_and(|v| {
            v.amount(Some(crate::vitals::PoolKind::Armour), false) > 0.0
                || v.amount(Some(crate::vitals::PoolKind::Shields), false) > 0.0
        });
        let tags = impact.map_or(&crate::script_init::HitTags::EMPTY, |(hit, _)| &hit.tags);
        let outcome = state.receive_damage(amount, source, tags);
        let health = state.take_health_update().map(|component| EntityUpdate {
            entity,
            operation: Some(Operation::Update(vec![component])),
            ..EntityUpdate::default()
        });
        let mut death_script_fault = None;
        if outcome.killed {
            let source_facts = self.death_source_facts(source.killer);
            if let Some(runtime) = self
                .player_body_mut(id)
                .and_then(|state| state.runtime.as_mut())
            {
                death_script_fault = runtime
                    .publish_death(source.killer, impact.map(|(hit, _)| hit), source_facts)
                    .err();
            }
        }
        self.record_health_applied(
            source.killer,
            entity,
            -outcome.dealt,
            outcome.killed,
            Some(HealthDamageEvidence {
                impact,
                named_pool_losses: &outcome.named_pool_losses,
                frame: Some(source.frame),
            }),
        );
        if !outcome.killed {
            let critical = impact.is_some_and(|(impact, _)| impact.critical);
            let armor_or_shield =
                had_armor_or_shield || outcome.named_pool_losses.iter().any(|l| l.amount > 0.0);
            self.record_received_damage(
                owner,
                id,
                source.killer,
                outcome.dealt as f32,
                impact.and_then(|(impact, _)| impact.geometry),
                critical,
                armor_or_shield,
                false,
            );
        }
        if let Some(error) = death_script_fault {
            eprintln!("player {entity:08X} death script stopped: {error}");
            self.retire_faulted_player_script(id);
        }
        if outcome.dealt > 0.0 {
            let attacker = (source.killer != 0).then_some(source.killer);
            self.workshop_dispatch_damage(attacker, owner, outcome.dealt, source.frame);
        }
        Some((owner, outcome, health))
    }

    pub(super) fn death_source_facts(&self, wire: u32) -> Option<super::super::DeathSourceFacts> {
        if let Some(player) = self
            .player_handle_for_wire(wire)
            .and_then(|id| self.player_body(id))
        {
            return Some(super::super::DeathSourceFacts {
                target: player.health_target_facts(),
                velocity: player.mover.pose().velocity,
            });
        }
        let state = self
            .world
            .get::<super::super::BotState>(*self.by_wire.get(&wire)?)?;
        Some(super::super::DeathSourceFacts {
            target: state.health_target_facts(),
            velocity: state.bot.velocity,
        })
    }

    pub(crate) fn observer_player_creates(
        &self,
        exclude_owner: u32,
    ) -> Vec<(BodyId, EntityUpdate)> {
        self.players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter(|state| state.owner != exclude_owner)
            .filter_map(|state| {
                let mut update = state.observer_create.clone()?;
                let Operation::Create(create) = update.operation.as_mut()? else {
                    return None;
                };
                let pose = state.mover.pose();
                create.position = pose.position.map(|axis| axis as f32);
                create.rotation = crate::game_body::yaw_rotation(f64::from(pose.yaw));
                if let Some(health) = state.vitals().map(Vitals::component) {
                    if let Some(component) = create
                        .components
                        .iter_mut()
                        .find(|c| c.index == health.index)
                    {
                        *component = health;
                    }
                }
                Some((state.id, update))
            })
            .collect()
    }

    pub(crate) fn player_projections(
        &self,
        exclude_owner: u32,
    ) -> impl Iterator<Item = SceneProjection<'_>> {
        self.players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter(move |state| state.owner != exclude_owner)
            .filter_map(PlayerBodyState::projection)
    }

    pub(crate) fn observer_player_movements(
        &self,
        exclude_owner: u32,
        tick: u32,
    ) -> Vec<(u32, crate::world::Movement)> {
        self.players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter(|state| state.owner != exclude_owner)
            .map(|state| {
                let sampled_at = state
                    .observer_clock
                    .map_or(tick, |(_, room_tick)| room_tick);
                (state.id.entity, state.mover.pose().for_observer(sampled_at))
            })
            .collect()
    }

    #[cfg(any(test, feature = "inspector"))]
    pub(crate) fn player_debug_actors(&self) -> Vec<Actor> {
        self.players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .map(PlayerBodyState::debug_actor)
            .collect()
    }

    #[cfg(any(test, feature = "inspector"))]
    pub(in super::super::super) fn push_player_debug_physics(
        &self,
        contact_normals: &mut Vec<crate::game_debug::DebugContactNormal>,
        normals_truncated: &mut bool,
        ground_probes: &mut Vec<crate::game_debug::DebugGroundProbe>,
        probes_truncated: &mut bool,
    ) {
        for &entity in self.players_by_wire.values() {
            let Some(state) = self.world.get::<PlayerBodyState>(entity) else {
                continue;
            };
            if let Some(probe) = state.mover.debug_ground_probe(state.id.entity) {
                if ground_probes.len() == crate::game_debug::MAX_DEBUG_GROUND_PROBES {
                    *probes_truncated = true;
                } else {
                    ground_probes.push(probe);
                }
            }
            for contact in state.mover.debug_contact_normals(state.id.entity) {
                if contact_normals.len() == crate::game_debug::MAX_DEBUG_CONTACT_NORMALS {
                    *normals_truncated = true;
                    break;
                }
                contact_normals.push(contact);
            }
        }
    }

    #[cfg(any(test, feature = "inspector"))]
    pub(in super::super::super) fn push_player_debug_scripts(
        &self,
        out: &mut Vec<crate::game_debug::EntityScriptSnapshot>,
    ) {
        for &entity in self.players_by_wire.values() {
            let Some(state) = self.world.get::<PlayerBodyState>(entity) else {
                continue;
            };
            if let Some(snapshot) = state
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.snapshot())
            {
                out.push(crate::game_debug::summarize_script_snapshot(
                    state.id.entity,
                    "player",
                    snapshot,
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in super::super::super) fn push_player_hitscan_candidates_with_policy(
        &self,
        source: u32,
        team: u8,
        policy: crate::game_hitscan::HitTargetPolicy,
        queries: &crate::scene_assets::BotQueries<'_>,
        view: ViewFrame,
        visible: &impl Fn(u32) -> bool,
        candidates: &mut Vec<(u32, HurtPose)>,
    ) {
        #[cfg(feature = "lua-mods")]
        let free_for_all = queries.free_for_all() || self.mod_friendly_fire();
        #[cfg(not(feature = "lua-mods"))]
        let free_for_all = queries.free_for_all();
        for &entity in self.players_by_wire.values() {
            let Some(state) = self.world.get::<PlayerBodyState>(entity) else {
                continue;
            };
            if !state.alive() || state.id.entity == source || !visible(state.id.entity) {
                continue;
            }
            // In friendly-fire mods, keep heal-only ally beams/shots (e.g. Ana) treating teammates
            // as allies so healing still lands while damaging shots can hit everyone.
            let heal_only_ally = policy.affects_allies && !policy.affects_enemies;
            let same_team = if heal_only_ally {
                state.team == team
            } else {
                !free_for_all && state.team == team
            };
            let allowed = if same_team {
                policy.affects_allies
            } else {
                policy.affects_enemies
            };
            if !allowed {
                continue;
            }
            if let Some(pose) = state.history.at(view, state.target_pose()) {
                let stance = player_stance(state, &self.ability_rules.postures);
                candidates.push((
                    state.id.entity,
                    queries
                        .hurt_pose(state.body_template, pose)
                        .with_stance(stance),
                ));
            }
        }
    }

    pub(in super::super) fn extend_player_weapon_targets(
        &self,
        queries: &crate::scene_assets::BotQueries<'_>,
        targets: &mut Vec<super::super::WeaponTarget>,
    ) {
        targets.extend(
            self.players_by_wire
                .values()
                .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
                .filter(|state| state.alive())
                .map(|state| super::super::WeaponTarget {
                    wire: state.id.entity,
                    team: state.team,
                    pose: queries
                        .hurt_pose(state.body_template, state.target_pose())
                        .with_stance(player_stance(state, &self.ability_rules.postures)),
                }),
        );
    }

    pub(in super::super::super) fn apply_player_impact(
        &mut self,
        source: u32,
        shot_frame: u32,
        context: crate::game_combat::ShotContext,
        impact: &Impact,
    ) -> Result<Option<BotHit>, CombatError> {
        let Some(id) = self.player_handle_for_wire(impact.entity) else {
            return Ok(None);
        };
        let state = self.player_body(id).ok_or(CombatError::MissingPlayerBody {
            wire: id.entity,
            entity: *self
                .players_by_wire
                .get(&id.entity)
                .expect("checked wire handle"),
        })?;
        if self.protected_hero == Some(state.hero) || !state.alive() {
            return Ok(None);
        }
        let victim_team = state.team;
        let fallback_health = state.vitals().map(Vitals::cumulative_component);
        let target_facts = state.health_target_facts();
        let (attacker_out_dmg, _, _, _, _) = self.actor_combat_modifiers(source);
        let (_, victim_in_dmg, _, _, _) = self.actor_combat_modifiers(impact.entity);
        let invulnerable = self
            .actor_statuses
            .get(&impact.entity)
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
        let Some((owner, outcome, health)) = self.damage_player_body_by_wire(
            id,
            damage_amount,
            Death {
                time: context.now.as_secs_f64(),
                frame: context.tick,
                killer: source,
            },
            Some((impact, &target_facts)),
        ) else {
            return Ok(None);
        };
        if outcome.dealt <= 0.0 {
            self.scripted_health.extend(health);
            return Ok(None);
        }
        let killed = outcome.killed;
        let Some(health) = health.or_else(|| {
            killed.then(|| EntityUpdate {
                entity: id.entity,
                operation: fallback_health.map(|component| Operation::Update(vec![component])),
                ..EntityUpdate::default()
            })
        }) else {
            return Ok(None);
        };
        self.scripted_health.push(health);
        self.record_actor_hurt_voice(
            id.entity,
            false,
            source,
            impact.critical,
            killed,
            context.tick,
        );
        let self_hit = source == id.entity;
        let attacker_owner = (!self_hit)
            .then(|| self.resolve_player_owner(source).map(|(o, _)| o))
            .flatten();
        if !self_hit {
            self.record_recent_attacker(source, id.entity, context.tick);
            let now_secs = Self::sim_now_secs(context.tick);
            self.scoreboard
                .record_damage_taken(owner, outcome.dealt, now_secs);
            if let Some(attacker_owner) = attacker_owner {
                self.scoreboard.record_damage(
                    attacker_owner,
                    id.entity,
                    outcome.dealt,
                    impact.critical,
                    now_secs,
                );
            }
        }
        let elim_fire = attacker_owner.map_or(100, |attacker_owner| {
            self.scoreboard
                .preview_elimination_fire(attacker_owner, id.entity)
        });
        if killed && !self.try_revert_dying_player_body(owner, id) {
            self.actor_statuses.remove(&id.entity);
            self.recent_attackers.remove(&id.entity);
            self.player_deaths.push(PlayerDeath {
                owner,
                body: id,
                source,
                killed_by: !self_hit,
            });
            self.record_enemy_elimination(source, id.entity, victim_team, context.tick);
            if impact.critical {
                if let Some(attacker_owner) = attacker_owner {
                    self.scoreboard.record_elimination_detail(
                        attacker_owner,
                        true,
                        false,
                        false,
                        Self::sim_now_secs(context.tick),
                    );
                }
            }
            self.scoreboard.record_death(owner, id.entity);
            #[cfg(feature = "lua-mods")]
            self.mod_on_kill(
                source,
                id.entity,
                impact.critical,
                context.tick,
                context.now,
            );
        }
        if self_hit {
            return Ok(None);
        }
        Ok(Some(BotHit {
            damage: AppliedDamage {
                source,
                amount: outcome.dealt,
                named_pool_losses: outcome.named_pool_losses,
                tags: impact.tags,
                target_facts,
            },
            notices: [
                Some(CombatNotice::Hit {
                    target: id.entity,
                    dealt: outcome.dealt,
                    critical: impact.critical,
                    killed,
                    shot_frame,
                }),
                killed.then_some(CombatNotice::Elimination {
                    killer: source,
                    victim: id.entity,
                    loadout: impact.loadout.unwrap_or(0),
                    fire: elim_fire,
                    assist: false,
                }),
            ],
        }))
    }

    pub(in super::super) fn heal_player_bodies(
        &mut self,
        team: u8,
        skip_wire: Option<u32>,
        source: Option<SampledBody>,
        pulses: &[HealingPulse],
    ) {
        #[cfg(feature = "lua-mods")]
        let healing_scale = self.mod_healing_scale();
        let source_out_heal = source.map_or(1.0, |owner| self.actor_combat_modifiers(owner.wire).2);
        let current_tick = self.spatial_frame.as_ref().map_or(0, |(tick, _)| *tick);
        let mut credited_heals = Vec::new();
        for (&wire, &entity) in &self.players_by_wire {
            if Some(wire) == skip_wire {
                continue;
            }
            let status_scale = match self.actor_statuses.get(&wire) {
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
            let Some(state) = self.world.get_mut::<PlayerBodyState>(entity) else {
                continue;
            };
            let state = state.into_inner();
            if state.id.entity != wire || state.team != team || !state.alive() {
                continue;
            }
            let amount = HealingPulse::total_at(pulses, state.target_pose())
                * source_out_heal
                * victim_in_heal
                * status_scale;
            #[cfg(feature = "lua-mods")]
            let amount = amount * healing_scale;
            if amount <= 0.0 {
                continue;
            }
            let healed = state.heal(amount);
            if healed <= 0.0 {
                continue;
            }
            if let Some(component) = state.take_health_update() {
                self.scripted_health.push(EntityUpdate {
                    entity: wire,
                    operation: Some(Operation::Update(vec![component])),
                    ..EntityUpdate::default()
                });
            }
            if let Some(owner_body) = source {
                credited_heals.push((owner_body.wire, wire, healed));
            }
            let target = SampledBody { wire, entity };
            let room_status = self.sample_health_target_room_status(target);
            self.health_events.stage(
                source,
                target,
                healed,
                false,
                HealthEventContext {
                    world: &self.world,
                    damage: None,
                },
                room_status,
            );
        }
        for (healer, target, healed) in credited_heals {
            self.deliver_applied_heal(healer, target, healed);
        }
    }

    pub(crate) fn record_player_poses(&mut self, tick: u32) {
        let entities: Vec<_> = self.players_by_wire.values().copied().collect();
        for entity in entities {
            let Some(state) = self.world.get_mut::<PlayerBodyState>(entity) else {
                continue;
            };
            let state = state.into_inner();
            if state.alive() {
                let pose = state.target_pose();
                state.history.record(tick, pose);
            }
        }
    }
}

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(super) fn player_stance(
    state: &PlayerBodyState,
    postures: &crate::hero_ability_rules::PostureBodiesRule,
) -> crate::game_hitscan::SkeletalStance {
    let m_pose = state.mover.pose();
    let speed = m_pose.velocity[0].hypot(m_pose.velocity[2]);
    let pose = state.target_pose();
    let is_ball_roll = (state.body_template == postures.wrecking_ball_body
        || pose.radius >= postures.wrecking_ball_roll_min_radius)
        && pose.height <= postures.wrecking_ball_roll_max_height
        && speed > postures.wrecking_ball_roll_min_speed;
    let posture = if is_ball_roll {
        crate::game_hitscan::HurtPosture::Ball
    } else if state.body_template == postures.bastion_body
        && state.mover.crouched()
        && speed < postures.bastion_sentry_max_speed
    {
        crate::game_hitscan::HurtPosture::Sentry
    } else {
        crate::game_hitscan::HurtPosture::Standard
    };
    crate::game_hitscan::SkeletalStance {
        yaw: m_pose.yaw,
        speed,
        crouched: state.mover.crouched(),
        head_protected: is_ball_roll,
        posture,
    }
}
