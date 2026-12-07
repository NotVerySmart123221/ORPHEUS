//! Room-authoritative health effects for player and NPC bodies.

use super::{
    BotState, CombatError, HealthDamageEvidence, PlayerBodyState, RoomSimulation,
    player::PlayerDeath,
};
use crate::{
    game_hitscan::Impact,
    script_expr::valid_entity,
    vitals::Death,
    world::{EntityUpdate, Operation},
};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum HealthEffect {
    Damage(f64),
    Heal(f64),
}

impl HealthEffect {
    pub(super) fn from_delta(delta: f64) -> Option<Self> {
        if !delta.is_finite() || delta == 0.0 {
            None
        } else if delta < 0.0 {
            Some(Self::Damage(-delta))
        } else {
            Some(Self::Heal(delta))
        }
    }
}

#[derive(Default)]
pub(super) struct SettledHealth {
    pub(super) delta: f64,
    pub(super) killed: bool,
    pub(super) elim_fire: u8,
    pub(super) named_pool_losses: Vec<crate::vitals::NamedPoolLoss>,
}

impl RoomSimulation {
    /// Return whether this room owns the target, including a dead or immune body.
    #[cfg(test)]
    pub(super) fn settle_health(
        &mut self,
        wire: u32,
        effect: HealthEffect,
        source: Death,
        now: Duration,
    ) -> Result<bool, CombatError> {
        self.settle_health_with_impact(wire, effect, source, now, None)
    }

    #[cfg(test)]
    pub fn apply_test_damage(
        &mut self,
        wire: u32,
        amount: f64,
        source: Death,
        now: Duration,
    ) -> Result<bool, CombatError> {
        self.settle_health(wire, HealthEffect::Damage(amount), source, now)
    }

    #[cfg(test)]
    pub fn self_destruct_bomb_count(&self) -> usize {
        self.world
            .iter_entities()
            .filter(|e| e.get::<super::SelfDestructBombComponent>().is_some())
            .count()
    }

    /// Echo Duplicate or possessed alternate body (e.g. D.Va MEKA, Junkrat RIP-Tire):
    /// reaching 0 HP reverts cleanly to the primary hero body instead of counting as a death.
    pub(super) fn try_revert_dying_player_body(
        &mut self,
        owner: u32,
        id: crate::game_replication::BodyId,
    ) -> bool {
        let possessed_revert = self.player_body(id).and_then(|state| {
            let body_template = state.body_template;
            let hero_guid = state.hero;
            let primary = self
                .config()
                .script_graphs
                .as_ref()
                .and_then(|(graphs, _)| {
                    graphs.bodies().iter().find_map(|(&guid, body)| {
                        (body.hero.as_deref().and_then(orpheus_core::parse_guid) == Some(hero_guid))
                            .then_some(guid)
                    })
                })
                .or_else(|| {
                    (body_template == self.config().ability_rules.dva_mech.meka_body)
                        .then_some(self.config().ability_rules.dva_mech.pilot_body)
                });
            primary.filter(|&primary| primary != body_template)
        });
        let Some(revert_body) = self
            .remove_active_duplicate(owner)
            .map(|dup| dup.original_body)
            .or(possessed_revert)
        else {
            return false;
        };
        if let Some(state) = self.player_body_mut(id) {
            let max_hp = state.vitals().map_or(200.0, |v| v.maximum());
            let _ = state.heal(max_hp);
        }
        self.insert_pending_duplicate_revert(owner, revert_body);
        true
    }

    pub(super) fn settle_health_with_impact(
        &mut self,
        wire: u32,
        effect: HealthEffect,
        source: Death,
        now: Duration,
        impact: Option<&Impact>,
    ) -> Result<bool, CombatError> {
        Ok(self
            .apply_health(wire, effect, source, now, impact)?
            .is_some())
    }

    /// A known target can settle with no health change.
    pub(super) fn apply_health(
        &mut self,
        wire: u32,
        effect: HealthEffect,
        source: Death,
        now: Duration,
        impact: Option<&Impact>,
    ) -> Result<Option<SettledHealth>, CombatError> {
        let (attacker_out_dmg, _, attacker_out_heal, _, _) =
            self.actor_combat_modifiers(source.killer);
        let (_, victim_in_dmg, _, victim_in_heal, _) = self.actor_combat_modifiers(wire);
        let effect = match effect {
            HealthEffect::Heal(amount) => {
                #[cfg(feature = "lua-mods")]
                let mod_heal = self.mod_healing_scale_for(source.killer, wire);
                #[cfg(not(feature = "lua-mods"))]
                let mod_heal = 1.0;
                let mut scaled = amount * attacker_out_heal * victim_in_heal * mod_heal;
                if let Some(status) = self.actor_status(wire) {
                    if status
                        .anti_heal_until
                        .is_some_and(|until| source.frame < until)
                    {
                        scaled = 0.0;
                    } else if status
                        .heal_boost_until
                        .is_some_and(|until| source.frame < until)
                    {
                        scaled *= 1.5;
                    }
                }
                HealthEffect::Heal(scaled)
            }
            HealthEffect::Damage(amount) => {
                let invulnerable = self
                    .actor_status(wire)
                    .and_then(|s| s.invulnerable_until)
                    .is_some_and(|until| source.frame < until);
                let base_scaled = if invulnerable {
                    0.0
                } else {
                    amount * attacker_out_dmg * victim_in_dmg
                };
                #[cfg(feature = "lua-mods")]
                let scaled = if base_scaled > 0.0 && source.killer != 0 {
                    self.mod_evaluate_damage(
                        source.killer,
                        wire,
                        base_scaled,
                        impact.is_some_and(|i| i.critical),
                        impact.is_none(),
                        -1,
                        source.frame,
                        now,
                    )
                } else {
                    base_scaled
                };
                #[cfg(not(feature = "lua-mods"))]
                let scaled = base_scaled;
                if scaled > 0.0 {
                    self.wake_sleeping_actor(wire, source.frame)?;
                }
                HealthEffect::Damage(scaled)
            }
        };
        let critical = impact.is_some_and(|impact| impact.critical);
        let effect = match effect {
            HealthEffect::Damage(amount) if amount > 0.0 => {
                let clamp_floor = if let Some(&entity) = self.actors_index().by_wire.get(&wire) {
                    self.world.get::<BotState>(entity).and_then(|s| {
                        (!s.bot.dead
                            && self.immortality_floor_active(s.bot.position, s.bot.spawn.team))
                        .then(|| (s.vitals.total(), s.vitals.maximum() * 0.20))
                    })
                } else if let Some(id) = self.player_handle_for_wire(wire) {
                    self.player_body(id).and_then(|p| {
                        let vitals = p.vitals()?;
                        (p.alive()
                            && self.immortality_floor_active(p.mover.pose().position, p.team))
                        .then(|| (vitals.total(), vitals.maximum() * 0.20))
                    })
                } else {
                    None
                };
                if let Some((current, floor)) = clamp_floor {
                    HealthEffect::Damage((current - floor).max(0.0).min(amount))
                } else {
                    HealthEffect::Damage(amount)
                }
            }
            other => other,
        };
        if let Some(state) = self.state_mut(wire)? {
            let victim_team = state.bot.spawn.team;
            let target_facts = impact.map(|_| state.health_target_facts());
            let (delta, killed, named_pool_losses) = match effect {
                HealthEffect::Damage(amount) => Self::damage_bot_with_hit(
                    state, amount, source, now, impact,
                )
                .map_or((0.0, false, None), |outcome| {
                    (
                        -outcome.dealt,
                        outcome.killed,
                        Some(outcome.named_pool_losses),
                    )
                }),
                HealthEffect::Heal(amount) if !state.bot.dead => {
                    (state.vitals.heal(amount), false, None)
                }
                HealthEffect::Heal(_) => (0.0, false, None),
            };
            let bot_death_pos = state.bot.position;
            let mut elim_fire = 100u8;
            if delta != 0.0 {
                if delta > 0.0 {
                    if let Some(script) = &mut state.stock_script {
                        script.on_heal(source.killer, state.vitals.total(), delta);
                    }
                }
                let update = super::bot_health_update(state, killed);
                self.events_mut().scripted_health.push(update);
                if delta < 0.0 {
                    self.record_recent_attacker(source.killer, wire, source.frame);
                    if let Some((attacker_owner, attacker_body)) =
                        self.resolve_player_owner(source.killer)
                    {
                        if attacker_body != wire {
                            self.services_mut().scoreboard.record_damage(
                                attacker_owner,
                                wire,
                                -delta,
                                critical,
                                Self::sim_now_secs(source.frame),
                            );
                            elim_fire = self
                                .services()
                                .scoreboard
                                .preview_elimination_fire(attacker_owner, wire);
                        }
                    }
                }
                self.record_health_applied(
                    source.killer,
                    wire,
                    delta,
                    killed,
                    named_pool_losses
                        .as_deref()
                        .map(|named_pool_losses| HealthDamageEvidence {
                            impact: impact.zip(target_facts.as_ref()),
                            named_pool_losses,
                            frame: Some(source.frame),
                        }),
                );
                if delta < 0.0 || killed {
                    self.record_actor_hurt_voice(
                        wire,
                        true,
                        source.killer,
                        critical,
                        killed,
                        source.frame,
                    );
                }
                if killed {
                    self.spawn_soul_anchor(
                        crate::game_replication::BodyId {
                            entity: wire,
                            generation: 0,
                        },
                        Some(wire),
                        victim_team,
                        bot_death_pos,
                        source.frame.saturating_add(62 * 10),
                    );
                    if let Some(e) = self.actor_entity_for_wire(wire) {
                        if let Ok(mut ent) = self.world.get_entity_mut(e) {
                            ent.remove::<super::RecentAttackerComponent>();
                        }
                    }
                    self.record_enemy_elimination(source.killer, wire, victim_team, source.frame);
                    #[cfg(feature = "lua-mods")]
                    self.mod_on_kill(source.killer, wire, critical, source.frame, now);
                }
                #[cfg(feature = "lua-mods")]
                if delta > 0.0 {
                    self.mod_on_heal(source.killer, wire, delta, source.frame, now);
                }
            }
            return Ok(Some(SettledHealth {
                delta,
                killed,
                elim_fire,
                named_pool_losses: named_pool_losses.unwrap_or_default(),
            }));
        }
        let Some((id, victim_team)) = self
            .player_handle_for_wire(wire)
            .and_then(|id| self.player_body(id).map(|state| (id, state.team)))
        else {
            // Also resolve live room pets and deployables (barriers, turrets, Ice Wall,
            // Immortality Field) so beams, melee, and AoE `ModifyHealth` can damage them.
            if let HealthEffect::Damage(amount) = effect {
                let is_pet = self.actors_index().pet_entities.contains_key(&wire);
                let is_dep = !is_pet && self.actors_index().deployable_entities.contains_key(&wire);
                if is_pet || is_dep {
                    let dealt = self.damage_barrier_or_deployable(
                        wire,
                        is_pet,
                        amount,
                        source.killer,
                        source.frame,
                        now,
                    );
                    let killed = if is_pet {
                        self.pet(wire)
                            .and_then(|p| p.vitals.as_ref())
                            .is_some_and(|v| v.death().is_some())
                    } else {
                        self.deployable(wire)
                            .and_then(|d| d.vitals.as_ref())
                            .is_some_and(|v| v.death().is_some())
                    };
                    return Ok(Some(SettledHealth {
                        delta: -dealt,
                        killed,
                        elim_fire: 0,
                        named_pool_losses: Vec::new(),
                    }));
                }
            }
            return Ok(None);
        };
        let mut settled = SettledHealth::default();
        match effect {
            HealthEffect::Damage(amount) => {
                let target_facts = impact
                    .and_then(|_| self.player_body(id))
                    .map(|state| state.health_target_facts());
                let evidence = impact.zip(target_facts.as_ref());
                if let Some((owner, outcome, health)) =
                    self.damage_player_body_by_wire(id, amount, source, evidence)
                {
                    self.events_mut().scripted_health.extend(health);
                    let mut elim_fire = 100u8;
                    if outcome.dealt > 0.0 {
                        let now_secs = Self::sim_now_secs(source.frame);
                        self.record_recent_attacker(source.killer, wire, source.frame);
                        if source.killer != wire {
                            self.services_mut().scoreboard.record_damage_taken(
                                owner,
                                outcome.dealt,
                                now_secs,
                            );
                        }
                        if let Some((attacker_owner, attacker_body)) =
                            self.resolve_player_owner(source.killer)
                        {
                            if attacker_body != wire {
                                self.services_mut().scoreboard.record_damage(
                                    attacker_owner,
                                    wire,
                                    outcome.dealt,
                                    critical,
                                    now_secs,
                                );
                                elim_fire = self
                                    .services()
                                    .scoreboard
                                    .preview_elimination_fire(attacker_owner, wire);
                            }
                        }
                    }
                    settled = SettledHealth {
                        delta: -outcome.dealt,
                        killed: outcome.killed,
                        elim_fire,
                        named_pool_losses: outcome.named_pool_losses,
                    };
                    if outcome.dealt > 0.0 || outcome.killed {
                        self.record_actor_hurt_voice(
                            wire,
                            false,
                            source.killer,
                            critical,
                            outcome.killed,
                            source.frame,
                        );
                    }
                    if outcome.killed && !self.try_revert_dying_player_body(owner, id) {
                        let death_pos = self
                            .player_body(id)
                            .map(|s| s.mover.pose().position)
                            .unwrap_or([0.0; 3]);
                        self.spawn_soul_anchor(
                            id,
                            None,
                            victim_team,
                            death_pos,
                            source.frame.saturating_add(62 * 10),
                        );
                        self.remove_actor_status(wire);
                        if let Some(e) = self.actor_entity_for_wire(wire) {
                            if let Ok(mut ent) = self.world.get_entity_mut(e) {
                                ent.remove::<super::RecentAttackerComponent>();
                            }
                        }
                        self.events_mut().player_deaths.push(PlayerDeath {
                            owner,
                            body: id,
                            source: source.killer,
                            killed_by: valid_entity(source.killer) && source.killer != wire,
                        });
                        self.record_enemy_elimination(
                            source.killer,
                            wire,
                            victim_team,
                            source.frame,
                        );
                        self.services_mut().scoreboard.record_death(owner, wire);
                        #[cfg(feature = "lua-mods")]
                        self.mod_on_kill(source.killer, wire, critical, source.frame, now);
                    }
                }
            }
            HealthEffect::Heal(amount) => {
                if let Some(state) = self
                    .player_body_mut(id)
                    .filter(|state| state.alive() && state.vitals().is_some())
                {
                    let healed = state.heal(amount);
                    if let Some(health) = state.take_health_update() {
                        self.events_mut().scripted_health.push(EntityUpdate {
                            entity: wire,
                            operation: Some(Operation::Update(vec![health])),
                            ..Default::default()
                        });
                    }
                    self.record_health_applied(source.killer, wire, healed, false, None);
                    #[cfg(feature = "lua-mods")]
                    if healed > 0.0 {
                        self.mod_on_heal(source.killer, wire, healed, source.frame, now);
                    }
                    settled.delta = healed;
                }
            }
        }
        Ok(Some(settled))
    }

    pub(super) fn actor_is_cc_immune(&self, wire: u32, tick: u32) -> bool {
        if self.actor_combat_modifiers(wire).4 {
            return true;
        }
        self.actor_status(wire)
            .and_then(|s| s.cc_immune_until)
            .is_some_and(|until| tick < until)
    }

    pub(super) fn wake_sleeping_actor(&mut self, wire: u32, tick: u32) -> Result<(), CombatError> {
        let was_sleeping = self.actor_status_mut(wire).and_then(|mut status| {
            if status.sleep_until.is_some_and(|until| tick < until) {
                status.sleep_until = None;
                Some(status.stunned_until.unwrap_or(tick).saturating_sub(tick))
            } else {
                None
            }
        });
        if let Some(remaining_stun) = was_sleeping {
            if let Some(state) = self.state_mut(wire)? {
                state.bot.clear_stun();
                if remaining_stun > 0 {
                    state.bot.stun_for(tick, remaining_stun);
                }
            } else if let Some(id) = self.player_handle_for_wire(wire) {
                if let Some(player) = self.player_body_mut(id) {
                    if remaining_stun == 0 {
                        player.mover.clear_stun();
                    }
                }
            }
            self.settle_control_scripts(tick);
        }
        Ok(())
    }

    pub(super) fn apply_actor_stun(&mut self, wire: u32, tick: u32, ticks: u32) {
        self.hold_actor(wire, tick, ticks, super::status_scripts::Control::Stun);
    }

    fn hold_actor(
        &mut self,
        wire: u32,
        tick: u32,
        ticks: u32,
        kind: super::status_scripts::Control,
    ) -> bool {
        if ticks == 0 || self.actor_is_cc_immune(wire, tick) {
            return false;
        }
        if let Ok(Some(state)) = self.state_mut(wire) {
            if state.bot.dead {
                return false;
            }
            state.bot.stun_for(tick, ticks);
        } else if let Some(id) = self.player_handle_for_wire(wire) {
            if let Some(player) = self.player_body_mut(id).filter(|p| p.alive()) {
                let frame = player.mover.pose().frame.unwrap_or(player.frame);
                player.mover.stun(frame.saturating_add(1));
            } else {
                return false;
            }
        } else {
            return false;
        }
        if let Some(mut entry) = self.actor_status_mut(wire) {
            let slot = match kind {
                super::status_scripts::Control::Sleep => &mut entry.sleep_until,
                super::status_scripts::Control::Stun => &mut entry.stunned_until,
            };
            let until = tick.saturating_add(ticks);
            *slot = Some(slot.map_or(until, |previous| previous.max(until)));
        }
        true
    }

    /// Apply a retail `m_277A4ECA` projectile status effect GUID to a live actor,
    /// resolving authored stun/sleep/freeze durations from the loaded `GraphStore`
    /// wrapper graphs when available instead of hardcoding hero-specific constants.
    pub(super) fn apply_projectile_status_effect(
        &mut self,
        effect_guid: u64,
        source_wire: u32,
        target_wire: u32,
        is_ally: bool,
        tick: u32,
    ) {
        use super::status_scripts::Control;
        use crate::hero_ability_rules::ProjectileStatusEffectBehavior as EffectBehavior;

        let Some(behavior) = self
            .config()
            .ability_rules
            .projectile_status_effect(effect_guid)
        else {
            return;
        };
        let graph = self.config().ability_rules.status_script(effect_guid);
        if !self.admits_projectile_control(target_wire, effect_guid) {
            return;
        }
        let graphs = self
            .config()
            .script_graphs
            .as_ref()
            .map(|(g, _)| std::sync::Arc::clone(g));
        let authored_secs = |wrapper_graph: u32, fallback: f64| -> f64 {
            graphs
                .as_deref()
                .and_then(|store| extract_wrapper_stun_seconds(store, wrapper_graph))
                .unwrap_or(fallback)
        };
        let secs_to_ticks = |secs: f64| -> u32 {
            crate::game_combat::Stun::from_seconds(secs).map_or(1, |s| s.ticks)
        };

        match behavior {
            EffectBehavior::Stun {
                wrapper_graph,
                fallback_secs,
            } if !is_ally => {
                let ticks = secs_to_ticks(authored_secs(wrapper_graph, fallback_secs));
                if self.hold_actor(target_wire, tick, ticks, Control::Stun) {
                    self.attach_control_script(
                        target_wire,
                        graph,
                        source_wire,
                        Control::Stun,
                        tick,
                        ticks,
                    );
                    self.emit_status_vfx_feedback(source_wire, target_wire);
                    self.award_retail_score_event(
                        source_wire,
                        25,
                        crate::game_progression::SCORE_LABEL_ENEMY_STUNNED,
                        tick,
                    );
                    if let Some((owner, _)) = self.resolve_player_owner(source_wire) {
                        self.services_mut().scoreboard.record_offensive_assist_link(
                            owner,
                            target_wire,
                            Self::sim_now_secs(tick),
                        );
                    }
                }
            }
            EffectBehavior::Sleep {
                wrapper_graph,
                fallback_secs,
            } if !is_ally => {
                let sleep_ticks = secs_to_ticks(authored_secs(wrapper_graph, fallback_secs));
                if self.hold_actor(target_wire, tick, sleep_ticks, Control::Sleep) {
                    self.attach_control_script(
                        target_wire,
                        graph,
                        source_wire,
                        Control::Sleep,
                        tick,
                        sleep_ticks,
                    );
                    self.emit_status_vfx_feedback(source_wire, target_wire);
                    self.award_retail_score_event(
                        source_wire,
                        25,
                        crate::game_progression::SCORE_LABEL_ENEMY_SLEPT,
                        tick,
                    );
                    if let Some((owner, _)) = self.resolve_player_owner(source_wire) {
                        self.services_mut().scoreboard.record_offensive_assist_link(
                            owner,
                            target_wire,
                            Self::sim_now_secs(tick),
                        );
                    }
                }
            }
            EffectBehavior::ChillFreeze {
                wrapper_graph,
                stacks,
                fallback_secs,
            } if !is_ally => {
                if !self.actor_is_cc_immune(target_wire, tick) {
                    let triggered_freeze =
                        if let Some(mut entry) = self.actor_status_mut(target_wire) {
                            if tick.saturating_sub(entry.chill_last_tick) > 62 {
                                entry.chill_stacks = 0;
                            }
                            entry.chill_last_tick = tick;
                            entry.chill_stacks = entry.chill_stacks.saturating_add(1);
                            if entry.chill_stacks >= stacks {
                                entry.chill_stacks = 0;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                    if triggered_freeze {
                        let freeze_ticks =
                            secs_to_ticks(authored_secs(wrapper_graph, fallback_secs));
                        self.apply_actor_stun(target_wire, tick, freeze_ticks);
                        self.emit_status_vfx_feedback(source_wire, target_wire);
                        self.award_retail_score_event(
                            source_wire,
                            25,
                            crate::game_progression::SCORE_LABEL_ENEMY_FROZEN,
                            tick,
                        );
                        if let Some((owner, _)) = self.resolve_player_owner(source_wire) {
                            self.services_mut().scoreboard.record_offensive_assist_link(
                                owner,
                                target_wire,
                                Self::sim_now_secs(tick),
                            );
                        }
                    }
                }
            }
            EffectBehavior::HealModifier { duration_secs } => {
                let ticks = secs_to_ticks(duration_secs);
                let until = tick.saturating_add(ticks);
                if let Some(mut entry) = self.actor_status_mut(target_wire) {
                    if is_ally {
                        entry.heal_boost_until = Some(until);
                    } else {
                        entry.anti_heal_until = Some(until);
                    }
                }
                if is_ally {
                    if let (Some((supporter, _)), Some((ally, _))) = (
                        self.resolve_player_owner(source_wire),
                        self.resolve_player_owner(target_wire),
                    ) {
                        self.services_mut().scoreboard.record_defensive_assist_link(
                            supporter,
                            ally,
                            Self::sim_now_secs(tick),
                        );
                    }
                } else {
                    self.emit_status_vfx_feedback(source_wire, target_wire);
                    if let Some((owner, _)) = self.resolve_player_owner(source_wire) {
                        self.services_mut().scoreboard.record_offensive_assist_link(
                            owner,
                            target_wire,
                            Self::sim_now_secs(tick),
                        );
                    }
                }
            }
            EffectBehavior::HoT {
                duration_secs,
                total_heal,
            } if is_ally => {
                let ticks = secs_to_ticks(duration_secs).clamp(1, u32::from(u16::MAX)) as u16;
                if let Some(mut entry) = self.actor_status_mut(target_wire) {
                    entry.hot_ticks = ticks;
                    entry.hot_per_tick = total_heal / f64::from(ticks);
                    entry.hot_source = source_wire;
                }
            }
            _ => {}
        }
    }

    pub(super) fn step_status_effects(&mut self, tick: u32) {
        let active_entities: Vec<(u32, bevy_ecs::entity::Entity, bool)> = {
            let idx = self.actors_index();
            idx.by_wire
                .iter()
                .filter_map(|(&wire, &entity)| {
                    self.world.get::<super::ActorStatusComponent>(entity)?;
                    let alive = self
                        .world
                        .get::<BotState>(entity)
                        .is_some_and(|s| !s.bot.dead);
                    Some((wire, entity, alive))
                })
                .chain(idx.players_by_wire.iter().filter_map(|(&wire, &entity)| {
                    self.world.get::<super::ActorStatusComponent>(entity)?;
                    let alive = self
                        .world
                        .get::<PlayerBodyState>(entity)
                        .is_some_and(|p| p.alive());
                    Some((wire, entity, alive))
                }))
                .collect()
        };
        if active_entities.is_empty() {
            self.settle_control_scripts(tick);
            return;
        }
        let mut heals = Vec::new();
        let mut dots = Vec::new();
        let mut unstunned_players = Vec::new();
        let mut rooted_wires = Vec::new();
        let mut hook_pulls: Vec<(u32, u32, [f64; 3])> = Vec::new();
        for &(wire, entity, alive) in &active_entities {
            if !alive {
                if self
                    .world
                    .get::<super::ActorStatusComponent>(entity)
                    .is_some_and(|s| s.stunned_until.is_some())
                {
                    unstunned_players.push(wire);
                }
                if let Ok(mut e) = self.world.get_entity_mut(entity) {
                    e.remove::<super::ActorStatusComponent>();
                }
            }
        }
        self.settle_control_scripts(tick);
        for (wire, entity, alive) in active_entities {
            if !alive {
                continue;
            }
            let keep = if let Some(mut status) =
                self.world.get_mut::<super::ActorStatusComponent>(entity)
            {
                if status.anti_heal_until.is_some_and(|until| tick >= until) {
                    status.anti_heal_until = None;
                }
                if status.heal_boost_until.is_some_and(|until| tick >= until) {
                    status.heal_boost_until = None;
                }
                if status.sleep_until.is_some_and(|until| tick >= until) {
                    status.sleep_until = None;
                    unstunned_players.push(wire);
                }
                if status.stunned_until.is_some_and(|until| tick >= until) {
                    status.stunned_until = None;
                    unstunned_players.push(wire);
                }
                if status.hacked_until.is_some_and(|until| tick >= until) {
                    status.hacked_until = None;
                }
                if status.invulnerable_until.is_some_and(|until| tick >= until) {
                    status.invulnerable_until = None;
                }
                if status.cc_immune_until.is_some_and(|until| tick >= until) {
                    status.cc_immune_until = None;
                }
                if status.chill_stacks > 0 && tick.saturating_sub(status.chill_last_tick) > 94 {
                    status.chill_stacks = 0;
                }
                if status.rooted_until.is_some_and(|until| tick >= until) {
                    status.rooted_until = None;
                } else if status.rooted_until.is_some() {
                    rooted_wires.push(wire);
                }
                if let Some((puller, dest, until)) = status.hook_pull {
                    if tick >= until {
                        status.hook_pull = None;
                    } else {
                        hook_pulls.push((wire, puller, dest));
                    }
                }
                if status.beam_charge > 0.0 && tick.saturating_sub(status.beam_last_hit_tick) > 124
                {
                    status.beam_charge = (status.beam_charge - 0.015).max(0.0);
                }
                if status.hot_ticks > 0 {
                    status.hot_ticks -= 1;
                    heals.push((status.hot_source, wire, status.hot_per_tick));
                }
                if status.dot_ticks > 0 {
                    status.dot_ticks -= 1;
                    dots.push((status.dot_source, wire, status.dot_per_tick));
                }
                status.anti_heal_until.is_some()
                    || status.heal_boost_until.is_some()
                    || status.sleep_until.is_some()
                    || status.stunned_until.is_some()
                    || status.hacked_until.is_some()
                    || status.invulnerable_until.is_some()
                    || status.cc_immune_until.is_some()
                    || status.rooted_until.is_some()
                    || status.hook_pull.is_some()
                    || status.beam_charge > 0.0
                    || status.chill_stacks > 0
                    || status.hot_ticks > 0
                    || status.dot_ticks > 0
            } else {
                false
            };
            if !keep {
                if let Ok(mut e) = self.world.get_entity_mut(entity) {
                    e.remove::<super::ActorStatusComponent>();
                }
            }
        }
        // Clamp horizontal velocity to zero on rooted targets (e.g. Junkrat Steel Trap).
        for wire in rooted_wires {
            if let Some(id) = self.player_handle_for_wire(wire) {
                if let Some(player) = self.player_body_mut(id).filter(|p| p.alive()) {
                    let frame = player.mover.pose().frame.unwrap_or(player.frame);
                    player.mover.queue_velocity_change(
                        frame.saturating_add(1),
                        crate::mover::VelocityChange::SetHorizontalVelocity([0.0, 0.0]),
                    );
                }
            }
        }
        // Step 2-stage Chain Hook pulls with LOS break validation.
        let frame_arc = self
            .spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, f)| std::sync::Arc::clone(f));
        for (victim, puller, dest) in hook_pulls {
            let Some(vpos) = self
                .sample_health_body(victim)
                .and_then(|s| s.position(&self.world))
            else {
                continue;
            };
            let dx = dest[0] - vpos[0];
            let dy = dest[1] - vpos[1];
            let dz = dest[2] - vpos[2];
            let dist = dx.hypot(dy).hypot(dz);
            if dist <= 0.6 {
                if let Some(mut st) = self.actor_status_mut(victim) {
                    st.hook_pull = None;
                }
                continue;
            }
            let dir = [dx / dist, dy / dist, dz / dist];
            let los_broken = frame_arc.as_deref().is_some_and(|frame| {
                let site = crate::script_init::Site {
                    entity: puller,
                    instance: 0,
                    graph: 0,
                    node: None,
                };
                frame
                    .ray_cast(
                        site,
                        tick,
                        [vpos[0], vpos[1] + 1.0, vpos[2]],
                        dir,
                        dist.min(20.0) - 0.3,
                    )
                    .flatten()
                    .is_some()
            });
            if los_broken {
                if let Some(mut st) = self.actor_status_mut(victim) {
                    st.hook_pull = None;
                }
                continue;
            }
            let pull_speed = 32.0_f64.min(dist * 18.0);
            let _ = self.queue_combat_impulse(
                victim,
                tick,
                [
                    dir[0] * pull_speed * 0.15,
                    dir[1] * 4.0,
                    dir[2] * pull_speed * 0.15,
                ],
            );
        }
        for wire in unstunned_players {
            if self
                .actor_status(wire)
                .is_some_and(|s| s.sleep_until.is_some() || s.stunned_until.is_some())
            {
                continue;
            }
            if let Some(id) = self.player_handle_for_wire(wire) {
                if let Some(player) = self.player_body_mut(id) {
                    player.mover.clear_stun();
                }
            }
        }
        let now =
            Duration::from_secs_f64(f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64());
        for (source, target, amount) in heals {
            let death = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: source,
            };
            if let Ok(Some(outcome)) =
                self.apply_health(target, HealthEffect::Heal(amount), death, now, None)
            {
                if outcome.delta > 0.0 {
                    self.deliver_applied_heal(source, target, outcome.delta);
                }
            }
        }
        for (source, target, amount) in dots {
            let death = Death {
                time: now.as_secs_f64(),
                frame: tick,
                killer: source,
            };
            if let Ok(Some(outcome)) =
                self.apply_health(target, HealthEffect::Damage(amount), death, now, None)
            {
                if outcome.delta < 0.0 {
                    self.emit_ability_damage_feedback(
                        source,
                        target,
                        tick,
                        -outcome.delta,
                        outcome.killed,
                        outcome.elim_fire,
                        None,
                    );
                }
            }
        }
    }
}

/// Inspect a retail effect wrapper graph (`0x0228`, `0x05E7`, `0x0BDE`, etc.) for a
/// `STUStatescriptActionPlayScript` targeting the shared stun control graph (`0x224E`)
/// and evaluate its authored duration override (`0x0D800000000000D7`).
fn extract_wrapper_stun_seconds(
    graphs: &crate::script_graph::GraphStore,
    wrapper_graph: u32,
) -> Option<f64> {
    const SHARED_STUN_GUID: u64 = 0x0580_0000_0000_224e;
    const DURATION_VAR_GUID: u64 = 0x0d80_0000_0000_00d7;
    let graph = graphs.graph(wrapper_graph)?;
    for node in &graph.nodes {
        if node.class != "STUStatescriptActionPlayScript" {
            continue;
        }
        let Some(spec) = node.field("m_69F4B52C.m_6525E98B") else {
            continue;
        };
        if crate::script_graph::asset_guid(spec.get("m_graph")?) != Some(SHARED_STUN_GUID) {
            continue;
        }
        let rows = spec.get("m_1EB5A024").and_then(|v| v.as_array())?;
        for row in rows {
            if crate::script_graph::asset_guid(row.get("m_0D09D2D9")?) == Some(DURATION_VAR_GUID) {
                let val = crate::script_expr::evaluate(
                    row.get("m_value")?,
                    &mut crate::script_expr::EmptyContext,
                )
                .ok()?;
                let secs = match val {
                    crate::script_wire::Value::Float(v) => v,
                    crate::script_wire::Value::Integer(v) => v as f64,
                    _ => continue,
                };
                if secs.is_finite() && secs > 0.0 {
                    return Some(secs);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
