use super::*;

impl RoomSimulation {
    /// authenticate deferred intents against live room ECS entities
    fn persistent_message_identities(&self) -> std::collections::HashMap<u32, u64> {
        let idx = self.actors_index();
        idx.by_wire
            .iter()
            .chain(idx.players_by_wire.iter())
            .chain(idx.pet_entities.iter())
            .chain(idx.deployable_entities.iter())
            .filter(|(wire, entity)| {
                !idx.retired_entity_ids.contains(wire) && self.world.entities().contains(**entity)
            })
            .map(|(&wire, &entity)| (wire, entity.to_bits()))
            .collect()
    }

    fn prune_persistent_messages(&mut self) {
        let identities = self.persistent_message_identities();
        self.world
            .resource_mut::<super::super::message_state::PersistentMessageRegistry>()
            .retain_live(|wire| identities.get(&wire).copied());
    }

    /// Collect every actor's outgoing work before routing to any recipient.
    pub(in super::super::super) fn settle_authored_requests(
        &mut self,
        tick: u32,
        now: Duration,
    ) -> Result<(), CombatError> {
        self.prune_persistent_messages();
        if self.spatial().spatial_frame.is_none() {
            return Ok(());
        }
        let mut batches = Vec::new();
        let players: Vec<(u32, Entity)> = self
            .actors_index()
            .players_by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (wire, entity) in players {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                if let Some(runtime) = state.runtime.as_mut() {
                    let requests = runtime.take_script_requests();
                    if !requests.is_empty() {
                        batches.push((SampledBody { wire, entity }, requests));
                    }
                }
            }
        }
        let bots: Vec<(u32, Entity)> = self
            .actors_index()
            .by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (wire, entity) in bots {
            if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                if let Some(enemy) = &mut state.enemy {
                    let requests = enemy.scripts.take_script_requests();
                    if !requests.is_empty()
                        && enemy.fault.is_none()
                        && !enemy.scripts.retirement_requested
                    {
                        batches.push((SampledBody { wire, entity }, requests));
                    }
                }
                if let Some(script) = &mut state.stock_script {
                    let requests = script.take_script_requests();
                    if !requests.is_empty() {
                        batches.push((SampledBody { wire, entity }, requests));
                    }
                }
            }
        }
        for (owner, requests) in self.drain_deployable_script_requests() {
            if let Some(source) = self.sample_health_body(owner) {
                batches.push((source, requests));
            }
        }
        for (source, requests) in batches {
            for request in requests {
                self.settle_script_request(request, source, tick, now)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn settle_test_script_requests(
        &mut self,
        source_wire: u32,
        requests: Vec<RoomScriptRequest>,
        tick: u32,
    ) -> Result<(), CombatError> {
        let Some(source) = self.sample_health_body(source_wire) else {
            return Ok(());
        };
        for request in requests {
            self.settle_script_request(request, source, tick, Duration::ZERO)?;
        }
        Ok(())
    }

    pub(in super::super) fn settle_script_request(
        &mut self,
        request: RoomScriptRequest,
        source: SampledBody,
        tick: u32,
        now: Duration,
    ) -> Result<(), CombatError> {
        if !self.room_body_generation_current(request.wire, request.entity)
            || !self.room_body_generation_current(source.wire, source.entity)
        {
            return Ok(());
        }
        let death = Death {
            time: now.as_secs_f64(),
            frame: tick,
            killer: source.wire,
        };
        let authored_message = matches!(&request.effect, ScriptEffect::AuthoredMessage(_));
        match request.effect {
            ScriptEffect::PublishPersistentMessage(sender) => {
                if sender.token.site.entity == request.wire
                    && sender.token.generation == request.entity.to_bits()
                {
                    let identities = self.persistent_message_identities();
                    self.world
                        .resource_mut::<super::super::message_state::PersistentMessageRegistry>()
                        .publish(sender, |wire| identities.get(&wire).copied());
                }
            }
            ScriptEffect::ClearPersistentMessage(token) => {
                if token.site.entity == request.wire && token.generation == request.entity.to_bits()
                {
                    self.world
                        .resource_mut::<super::super::message_state::PersistentMessageRegistry>()
                        .clear(token);
                }
            }
            ScriptEffect::Health(effect, tags) => {
                let is_heal = matches!(effect, HealthEffect::Heal(_));
                let impact = match effect {
                    HealthEffect::Damage(damage) | HealthEffect::Heal(damage)
                        if !tags.as_slice().is_empty() =>
                    {
                        Some(crate::game_hitscan::Impact {
                            boost_sources: Default::default(),
                            tags,
                            entity: request.wire,
                            distance: 0.0,
                            damage,
                            critical: false,
                            loadout: None,
                            impulse: None,
                            geometry: None,
                        })
                    }
                    _ => None,
                };
                if let Some(outcome) =
                    self.apply_health(request.wire, effect, death, now, impact.as_ref())?
                {
                    if is_heal && outcome.delta > 0.0 {
                        self.deliver_applied_heal(source.wire, request.wire, outcome.delta);
                    }
                }
            }
            ScriptEffect::Contact {
                source_frame,
                instigator,
                damage,
                loadout,
                tags,
                impulse,
            } => {
                let attacker = instigator
                    .and_then(|wire| self.sample_health_body(wire))
                    .unwrap_or(source);
                let contact_death = Death {
                    time: now.as_secs_f64(),
                    frame: tick,
                    killer: attacker.wire,
                };
                let same_team_other = attacker.wire != request.wire && {
                    #[cfg(feature = "lua-mods")]
                    let ffa = self.config().free_for_all || self.mod_friendly_fire();
                    #[cfg(not(feature = "lua-mods"))]
                    let ffa = self.config().free_for_all;
                    if ffa {
                        false
                    } else {
                        let source_team = self.actor_team(attacker.wire);
                        let target_team = self.actor_team(request.wire);
                        source_team.is_some() && source_team == target_team
                    }
                };
                if same_team_other {
                    return Ok(());
                }
                if damage > 0.0 {
                    let target_facts = self
                        .sample_health_body(request.wire)
                        .and_then(|body| body.health_target_facts(&self.world));
                    let contact_impact = crate::game_hitscan::Impact {
                        boost_sources: Default::default(),
                        tags,
                        entity: request.wire,
                        distance: 0.0,
                        damage,
                        critical: false,
                        loadout,
                        impulse,
                        geometry: None,
                    };
                    let settled = self.apply_health(
                        request.wire,
                        HealthEffect::Damage(damage),
                        contact_death,
                        now,
                        Some(&contact_impact),
                    )?;
                    if let Some(outcome) = settled.filter(|outcome| outcome.delta < 0.0) {
                        let dealt = -outcome.delta;
                        // Ensure monotonic non-zero `shot_frame` so client `0x6c3043`
                        // always processes `CombatNotice::Hit` and reveals overhead healthbars.
                        let hit_frame = source_frame.max(tick).max(1);
                        self.record_contact_feedback(
                            attacker,
                            request.wire,
                            hit_frame,
                            dealt,
                            outcome.killed,
                            outcome.elim_fire,
                            loadout,
                        );
                        if attacker.wire != request.wire {
                            if let Some(mut facts) = target_facts {
                                if let Some(body) = self.sample_health_body(request.wire) {
                                    facts.room_status = self.sample_health_target_room_status(body);
                                }
                                self.deliver_applied_damage_by_wire(super::super::AppliedDamage {
                                    source: attacker.wire,
                                    amount: dealt,
                                    named_pool_losses: outcome.named_pool_losses,
                                    tags: contact_impact.tags,
                                    target_facts: facts,
                                });
                            }
                        }
                        if let Some(id) = self.player_handle_for_wire(request.wire) {
                            if let Some(owner) = self.player_body(id).map(|p| p.owner) {
                                self.record_received_damage(
                                    owner,
                                    id,
                                    source.wire,
                                    dealt as f32,
                                    None,
                                    false,
                                    false,
                                    false,
                                );
                            }
                        }
                    }
                }
                if let Some(delta) = impulse {
                    self.record_recent_attacker(source.wire, request.wire, tick);
                    self.queue_combat_impulse(request.wire, tick, delta)?;
                }
            }
            ScriptEffect::Play {
                caller,
                request: played,
                instigator,
            } => {
                if caller.entity == source.wire
                    && self.room_body_generation_current(played.source, instigator)
                {
                    self.run_status_script(
                        request.wire,
                        super::super::status_scripts::StatusScriptOp::Play {
                            caller,
                            request: &played,
                        },
                    );
                }
            }
            ScriptEffect::Message(message) | ScriptEffect::AuthoredMessage(message) => {
                // Route authored StateScript messages directly to the target entity VM.
                let topic = message.id;
                if request.wire == source.wire
                    && matches!(
                        topic,
                        0x0240_0000_0000_0785 | 0x0240_0000_0000_1bbe | 0x0240_0000_0000_0959
                    )
                {
                    if let (Some(team), Some(pos)) =
                        (self.actor_team(source.wire), source.position(&self.world))
                    {
                        if self
                            .try_resurrect_nearest_ally(source.wire, team, pos, tick, now)
                            .is_some()
                        {
                            self.award_retail_score_event(
                                source.wire,
                                50,
                                crate::game_progression::SCORE_LABEL_RESURRECTION,
                                tick,
                            );
                        }
                    }
                }
                self.route_room_message(
                    request.wire,
                    request.entity,
                    source.wire,
                    message,
                    authored_message,
                );
            }
            ScriptEffect::StartDuplicate {
                target_wire,
                original_body,
            } => {
                self.activate_echo_duplicate(source.wire, target_wire, original_body, tick);
            }
            ScriptEffect::SpawnPet {
                pet_id,
                pet_owner,
                pending_plays,
                definition,
                attach,
                position,
                yaw,
                max_health,
                local_offset,
            } => {
                let team = self.actor_team(source.wire).unwrap_or(0);
                let already_exists = self.actors_index().pet_entities.contains_key(&pet_id);
                self.spawn_room_pet_with_owner(
                    source.wire,
                    team,
                    pet_id,
                    definition,
                    attach,
                    position,
                    yaw,
                    max_health,
                    local_offset,
                    tick,
                    pet_owner,
                );
                #[cfg(feature = "inspector")]
                if crate::owner_trace::playtest_enabled() {
                    crate::owner_trace::playtest(format_args!(
                        "entity-spawn tick={tick} owner={:08x} entity={pet_id:08x} definition={definition:016x} prior={already_exists} exists={} pending_plays={}",
                        source.wire,
                        self.actors_index().pet_entities.contains_key(&pet_id),
                        pending_plays.len()
                    ));
                }
                if !already_exists && self.actors_index().pet_entities.contains_key(&pet_id) {
                    for (caller, played, instigator) in pending_plays {
                        if caller.entity == source.wire
                            && self.room_body_generation_current(played.source, instigator)
                        {
                            #[cfg(feature = "inspector")]
                            crate::owner_trace::playtest(format_args!(
                                "entity-play event=settle tick={tick} owner={:08x} entity={pet_id:08x} graph={:04x}",
                                source.wire, played.graph
                            ));
                            self.run_status_script(
                                pet_id,
                                super::super::status_scripts::StatusScriptOp::Play {
                                    caller,
                                    request: &played,
                                },
                            );
                        }
                    }
                }
            }
            ScriptEffect::DespawnPet { pet_id } => {
                self.despawn_room_pet(pet_id);
            }
            ScriptEffect::Stun { ticks } => {
                let same_team_other = source.wire != request.wire && {
                    #[cfg(feature = "lua-mods")]
                    let ffa = self.config().free_for_all || self.mod_friendly_fire();
                    #[cfg(not(feature = "lua-mods"))]
                    let ffa = self.config().free_for_all;
                    if ffa {
                        false
                    } else {
                        let source_team = self.actor_team(source.wire);
                        let target_team = self.actor_team(request.wire);
                        source_team.is_some() && source_team == target_team
                    }
                };
                if same_team_other {
                    return Ok(());
                }
                self.apply_actor_stun(request.wire, tick, ticks);
                if request.wire != source.wire {
                    self.award_retail_score_event(
                        source.wire,
                        25,
                        crate::game_progression::SCORE_LABEL_ENEMY_STUNNED,
                        tick,
                    );
                    if let Some((owner, _)) = self.resolve_player_owner(source.wire) {
                        self.services_mut().scoreboard.record_offensive_assist_link(
                            owner,
                            request.wire,
                            Self::sim_now_secs(tick),
                        );
                    }
                }
            }
            ScriptEffect::HackHealthPack { position } => {
                if let Some(team) = self.actor_team(source.wire) {
                    let _ = self.hack_health_pack(position, team, tick);
                }
            }
            ScriptEffect::AttachAuraStatus {
                site,
                effect,
                parameters,
            } => {
                let immediate = self.attach_aura_status_with_parameters(
                    source.wire,
                    site,
                    request.wire,
                    effect,
                    source.wire,
                    &parameters,
                );
                for follow_up in immediate {
                    self.settle_script_request(follow_up, source, tick, now)?;
                }
            }
            ScriptEffect::DetachAuraStatus { site, effect } => {
                self.detach_aura_status_script(source.wire, site, request.wire, effect);
            }
            ScriptEffect::SetEntityVariable { variable, value } => {
                self.route_entity_variable_write(request.wire, request.entity, variable, value);
            }
            ScriptEffect::RecordStat { stat, amount } => {
                if let Some(owner) = self
                    .world
                    .get::<PlayerBodyState>(request.entity)
                    .map(|player| player.owner)
                {
                    self.services_mut().scoreboard.record_hero_stat(
                        owner,
                        stat,
                        amount,
                        Self::sim_now_secs(tick),
                    );
                }
            }
            ScriptEffect::Cue(cue, source_entity, voice_wire, voice_entity, death_self) => {
                if source_entity != source.entity
                    || !self.room_body_generation_current(voice_wire, voice_entity)
                {
                    return Ok(());
                }
                if let Some((owner, listener)) = self
                    .world
                    .get::<PlayerBodyState>(request.entity)
                    .filter(|player| {
                        player.alive()
                            || death_self && request.wire == voice_wire && !player.alive()
                    })
                    .map(|player| (player.owner, player.id))
                {
                    let speaker = match cue.speaker {
                        RoomCueSpeaker::Actor => voice_wire,
                        RoomCueSpeaker::Mode => GAME_MODE_ENTITY,
                    };
                    self.events_mut().player_cues.push(PlayerRoomCue {
                        owner,
                        listener,
                        source: RoomBodyIdentity {
                            wire: voice_wire,
                            generation: voice_entity.to_bits(),
                        },
                        notice: CombatNotice::Voice {
                            anchor: speaker,
                            speaker,
                            listener: request.wire,
                            stimulus: cue.stimulus,
                            line: cue.line,
                        },
                    });
                    if cue.stimulus == crate::actor_voice::STIMULUS_HELLO
                        && request.wire == voice_wire
                    {
                        self.trigger_nearby_bot_hello_reply(voice_wire, tick);
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_contact_feedback(
        &mut self,
        source: SampledBody,
        target: u32,
        shot_frame: u32,
        dealt: f64,
        killed: bool,
        elim_fire: u8,
        loadout: Option<u64>,
    ) {
        let Some((shooter_owner, shooter_id)) = self
            .world
            .get::<PlayerBodyState>(source.entity)
            .map(|s| (s.owner, s.id))
        else {
            return;
        };
        let source = source.identity();
        let notices = [
            Some(CombatNotice::Hit {
                target,
                dealt,
                critical: false,
                killed,
                shot_frame,
            }),
            killed.then_some(CombatNotice::Elimination {
                killer: source.wire,
                victim: target,
                loadout: loadout.unwrap_or(0),
                fire: elim_fire,
                assist: false,
            }),
        ];
        self.events_mut()
            .player_cues
            .extend(notices.into_iter().flatten().map(|notice| PlayerRoomCue {
                owner: shooter_owner,
                listener: shooter_id,
                source,
                notice,
            }));
    }

    #[allow(clippy::too_many_arguments)]
    pub(in super::super::super) fn emit_ability_damage_feedback(
        &mut self,
        attacker_wire: u32,
        target: u32,
        tick: u32,
        dealt: f64,
        killed: bool,
        elim_fire: u8,
        loadout: Option<u64>,
    ) {
        if dealt <= 0.0 && !killed {
            return;
        }
        let Some((_, body_wire)) = self.resolve_player_owner(attacker_wire) else {
            return;
        };
        if body_wire == target {
            return;
        }
        let Some(source) = self.sample_health_body(body_wire) else {
            return;
        };
        self.record_contact_feedback(
            source,
            target,
            tick.max(1),
            dealt.max(1.0),
            killed,
            elim_fire,
            loadout,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in super::super::super) fn record_received_damage(
        &mut self,
        owner: u32,
        victim: BodyId,
        source: u32,
        dealt: f32,
        geometry: Option<ImpactGeometry>,
        critical: bool,
        armor_or_shield: bool,
        special_vfx: bool,
    ) {
        if !self.config().received_damage_feedback
            || victim.entity == source
            || !dealt.is_finite()
            || dealt <= 0.0
        {
            return;
        }
        let Some(source) = self.sample_health_body(source) else {
            return;
        };
        let origin = geometry
            .map(ImpactGeometry::origin)
            .or_else(|| source.position(&self.world));
        let victim_state = self
            .actors_index()
            .players_by_wire
            .get(&victim.entity)
            .and_then(|&entity| self.world.get::<PlayerBodyState>(entity));
        let victim_center = victim_state.map(|state| {
            let p = state.mover.pose().position;
            [p[0], p[1] + state.mover.eye_height() * 0.75, p[2]]
        });
        let normal = geometry.and_then(ImpactGeometry::surface_normal);
        let fallback_dir = match (origin, victim_center) {
            (Some(orig), Some(vc)) => {
                let delta = [orig[0] - vc[0], orig[1] - vc[1], orig[2] - vc[2]];
                let len = crate::static_ray::norm(delta);
                (len > 1e-6).then(|| delta.map(|v| v / len))
            }
            _ => None,
        };
        let impact_point = match (victim_center, normal.or(fallback_dir)) {
            (Some(vc), Some(n)) => Some([
                vc[0] + n[0] * 0.35,
                vc[1] + n[1] * 0.25,
                vc[2] + n[2] * 0.35,
            ]),
            (vc, _) => vc,
        };
        let contact_set = victim_state
            .and_then(|state| {
                self.config()
                    .body_contact_sets
                    .get(&state.body_template)
                    .copied()
                    .filter(|&set| set != 0)
            })
            .unwrap_or(0);
        self.events_mut().player_cues.push(PlayerRoomCue {
            owner,
            listener: victim,
            source: source.identity(),
            notice: CombatNotice::DamageReceived {
                source: source.wire,
                victim: victim.entity,
                dealt,
                origin,
                impact_point,
                normal,
                contact_set,
                critical,
                armor_or_shield,
                special_vfx,
            },
        });
    }

    /// Trigger a client-side `25000` (`@0xd0 = true`) status hit reaction on a
    /// stunned/slept/frozen/anti-healed player victim so affected players display
    /// immediate impact VFX/flinch feedback on status application.
    pub(in super::super::super) fn emit_status_vfx_feedback(
        &mut self,
        source_wire: u32,
        target_wire: u32,
    ) {
        if !self.config().received_damage_feedback || source_wire == target_wire {
            return;
        }
        if let Some(id) = self.player_handle_for_wire(target_wire) {
            if let Some(owner) = self.player_body(id).map(|p| p.owner) {
                self.record_received_damage(owner, id, source_wire, 1.0, None, false, false, true);
            }
        }
    }

    pub fn room_cue_source_current(&self, source: RoomBodyIdentity) -> bool {
        self.sample_health_body(source.wire)
            .is_some_and(|body| body.identity() == source)
    }

    pub(super) fn room_body_generation_current(&self, wire: u32, entity: Entity) -> bool {
        self.actors_index()
            .by_wire
            .get(&wire)
            .or_else(|| self.actors_index().players_by_wire.get(&wire))
            .or_else(|| self.actors_index().pet_entities.get(&wire))
            .or_else(|| self.actors_index().deployable_entities.get(&wire))
            == Some(&entity)
    }

    pub fn room_cue_listener_current(&self, owner: u32, listener: BodyId) -> bool {
        self.player_body(listener)
            .is_some_and(|player| player.owner == owner && player.alive())
    }

    pub fn take_player_cues(&mut self) -> Vec<PlayerRoomCue> {
        let mut cues = std::mem::take(&mut self.events_mut().player_cues);
        cues.retain(|cue| {
            self.room_cue_source_current(cue.source)
                && self.room_cue_listener_current(cue.owner, cue.listener)
        });
        cues
    }

    pub(in super::super::super) fn record_actor_hurt_voice(
        &mut self,
        speaker_wire: u32,
        is_bot: bool,
        attacker: u32,
        critical: bool,
        killed: bool,
        frame: u32,
    ) {
        if !self.config().combat_voice.has_hurt_cues()
            || !crate::script_expr::valid_entity(speaker_wire)
        {
            return;
        }
        if is_bot && !self.actors_index().players_by_wire.contains_key(&attacker) {
            return;
        }
        let prev = self
            .actor_entity_for_wire(speaker_wire)
            .and_then(|e| self.world.get::<super::super::HurtVoiceHistoryComponent>(e))
            .map(|h| (h.last_tick, h.variant));
        let cooldown = self.config().combat_voice.hurt_cooldown_ticks();
        if !killed
            && prev.is_some_and(|(last_frame, _)| frame.saturating_sub(last_frame) < cooldown)
        {
            return;
        }
        let history_count = self
            .world
            .iter_entities()
            .filter(|e| e.get::<super::super::HurtVoiceHistoryComponent>().is_some())
            .count();
        let pick = prev.map_or(history_count, |(_, count)| count);
        let body = if is_bot {
            self.actors_index()
                .by_wire
                .get(&speaker_wire)
                .and_then(|&entity| {
                    self.world
                        .get::<BotState>(entity)
                        .map(|state| state.bot.spawn.body)
                })
        } else {
            self.actors_index()
                .players_by_wire
                .get(&speaker_wire)
                .and_then(|&entity| {
                    self.world
                        .get::<PlayerBodyState>(entity)
                        .map(|state| state.body_template)
                })
        };
        let Some((stimulus, line)) = self
            .config()
            .combat_voice
            .hurt_cue(body, is_bot, critical, killed, pick)
        else {
            return;
        };
        let last_frame = prev.map_or(frame, |(last, _)| last.max(frame));
        if let Some(entity) = self.actor_entity_for_wire(speaker_wire) {
            self.world
                .entity_mut(entity)
                .insert(super::super::HurtVoiceHistoryComponent {
                    last_tick: last_frame,
                    variant: pick.wrapping_add(1),
                });
        }
        let listeners: Vec<(u32, Entity)> = self
            .actors_index()
            .players_by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (listener_wire, player_entity) in listeners {
            let Some((owner, listener)) = self
                .world
                .get::<PlayerBodyState>(player_entity)
                .filter(|player| player.id.entity == listener_wire && player.alive())
                .map(|player| (player.owner, player.id))
            else {
                continue;
            };
            self.events_mut().player_cues.push(PlayerRoomCue {
                owner,
                listener,
                source: RoomBodyIdentity {
                    wire: listener_wire,
                    generation: player_entity.to_bits(),
                },
                notice: CombatNotice::Voice {
                    anchor: speaker_wire,
                    speaker: speaker_wire,
                    listener: listener_wire,
                    stimulus,
                    line,
                },
            });
        }
    }

    pub(in super::super::super) fn record_enemy_elimination(
        &mut self,
        killer_wire: u32,
        victim_wire: u32,
        victim_team: u8,
        frame: u32,
    ) {
        if killer_wire == victim_wire || !crate::script_expr::valid_entity(killer_wire) {
            return;
        }
        let Some((_, killer_wire)) = self.resolve_player_owner(killer_wire) else {
            return;
        };
        if killer_wire == victim_wire {
            return;
        }
        let Some(&entity) = self.actors_index().players_by_wire.get(&killer_wire) else {
            return;
        };
        let Some(player) = self
            .world
            .get::<PlayerBodyState>(entity)
            .filter(|player| player.id.entity == killer_wire)
        else {
            return;
        };
        if !self.config().free_for_all && player.team == victim_team {
            return;
        }
        let owner = player.owner;
        let listener = player.id;
        let now_secs = Self::sim_now_secs(frame);
        let on_objective = self
            .services()
            .pvp_objective
            .as_ref()
            .zip(
                self.sample_health_body(victim_wire)
                    .and_then(|sample| sample.position(&self.world)),
            )
            .is_some_and(|(pvp, pos)| pvp.is_on_objective(pos));
        let awards = self.services_mut().scoreboard.record_elimination(
            owner,
            victim_wire,
            on_objective,
            now_secs,
        );
        // Notify any other damage contributors (ELIMINATED, assist=false) and
        // pure offensive/defensive supporters (ASSIST / 助攻消灭, assist=true).
        for award in &awards {
            if award.owner == owner {
                continue;
            }
            if let Some(&other_handle) = self.actors_index().players_by_owner.get(&award.owner) {
                if let Some(other_player) = self.world.get::<PlayerBodyState>(other_handle.entity) {
                    let other_listener = other_player.id;
                    let other_source = RoomBodyIdentity {
                        wire: other_player.id.entity,
                        generation: other_handle.entity.to_bits(),
                    };
                    self.events_mut().player_cues.push(PlayerRoomCue {
                        owner: award.owner,
                        listener: other_listener,
                        source: other_source,
                        notice: CombatNotice::Elimination {
                            killer: killer_wire,
                            victim: victim_wire,
                            loadout: 0,
                            fire: award.fire,
                            assist: award.is_assist,
                        },
                    });
                }
                if award.ignited {
                    if let Some(mut other_player) =
                        self.world.get_mut::<PlayerBodyState>(other_handle.entity)
                    {
                        if let Some(runtime) = other_player.runtime.as_mut() {
                            runtime.set_on_fire(true);
                        }
                    }
                }
            }
        }
        let owner_on_fire = self
            .services()
            .scoreboard
            .player(owner)
            .is_some_and(|board| board.on_fire.on_fire);
        // Both the elimination event and the OnFire transition are forwarded to
        // the body VM below. Its graph owns waits, speakers and voice criteria.
        self.services_mut()
            .replay
            .record_event(crate::game_replay::ReplayEvent {
                tick: frame,
                kind: crate::game_replay::ReplayEventKind::Elimination {
                    killer: killer_wire,
                    victim: victim_wire,
                    critical: false,
                    environmental: false,
                    ult_shutdown: false,
                    lifesaver: false,
                    distance: 10.0,
                },
            });
        let target = self.authored_elimination_target(victim_wire);
        let window = self.config().combat_voice.multikill_window_ticks();
        let eligible = window != 0
            && (!self.config().combat_voice.has_multikill_exclusions()
                || target
                    .as_ref()
                    .map(|facts| {
                        self.config()
                            .combat_voice
                            .multikill_target_allowed(&facts.tags)
                    })
                    .unwrap_or_else(|| {
                        self.sample_health_body(victim_wire)
                            .and_then(|body| body.health_target_facts(&self.world))
                            .is_some_and(|facts| {
                                self.config()
                                    .combat_voice
                                    .multikill_target_allowed(&facts.tags)
                            })
                    }));
        let Some(mut player) = self.world.get_mut::<PlayerBodyState>(entity) else {
            return;
        };
        if let Some(runtime) = player.runtime.as_mut() {
            runtime.set_on_fire(owner_on_fire);
        }
        if let Some((target, runtime)) = target.zip(player.runtime.as_mut()) {
            let _ = runtime.receive_authored_elimination_feedback(target.into());
        }
        if !eligible {
            return;
        }
        let streak = player.elimination_streak.get_or_insert(EliminationStreak {
            last_frame: frame,
            expires_at: frame.saturating_add(window),
            count: 0,
        });
        if frame < streak.last_frame {
            // Older settlements cannot rewind the announcer's window.
            return;
        }
        streak.count = if frame <= streak.expires_at {
            streak.count.saturating_add(1)
        } else {
            1
        };
        // On the expiry frame, message actions can still announce against the
        // old count. The finishing wait then clears it and cancels its reentry.
        if frame != streak.expires_at {
            streak.expires_at = frame.saturating_add(window);
        }
        streak.last_frame = frame;
        let count = streak.count;
        if let Some((stimulus, line)) = self
            .config()
            .combat_voice
            .multikill_cue(count, count as usize)
        {
            self.events_mut().player_cues.push(PlayerRoomCue {
                owner,
                listener,
                source: RoomBodyIdentity {
                    wire: killer_wire,
                    generation: entity.to_bits(),
                },
                notice: CombatNotice::Voice {
                    anchor: GAME_MODE_ENTITY,
                    speaker: GAME_MODE_ENTITY,
                    listener: killer_wire,
                    stimulus,
                    line,
                },
            });
        }
    }

    pub(super) fn route_room_message(
        &mut self,
        _wire: u32,
        entity: Entity,
        source: u32,
        message: RoomMessage,
        authored: bool,
    ) {
        // A full or halted recipient can drop the message. Scheduling does
        // not execute that VM or turn its local queue rejection into a room fault.
        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
            if state.alive() {
                if let Some(runtime) = &mut state.runtime {
                    let _ = if authored {
                        runtime.receive_authored_entity_message(source, message)
                    } else {
                        runtime.receive_room_message(source, message)
                    };
                }
            }
        } else if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
            if !state.bot.dead && state.vitals.death().is_none() {
                if let Some(enemy) = state
                    .enemy
                    .as_mut()
                    .filter(|enemy| enemy.fault.is_none() && !enemy.scripts.retirement_requested)
                {
                    let _ = if authored {
                        enemy
                            .scripts
                            .receive_authored_entity_message(source, message)
                    } else {
                        enemy.scripts.receive_room_message(source, message)
                    };
                } else if let Some(script) = &mut state.stock_script {
                    if authored {
                        script.receive_authored_entity_message(source, message);
                    } else {
                        script.receive_room_message(source, message);
                    }
                }
            }
        } else if let Some(mut pet) = self
            .world
            .get_mut::<super::super::deployables::RoomPet>(entity)
        {
            if let Some(component) = pet.component.as_mut() {
                let _ = if authored {
                    component.queue_authored_entity_message_from(source, message)
                } else {
                    component.queue_room_message_from(source, message)
                };
            }
        } else if let Some(mut dep) = self
            .world
            .get_mut::<super::super::deployables::RoomDeployable>(entity)
        {
            if source == dep.owner {
                if let Some(pull) = dep.pull.as_mut() {
                    if pull.activate == message.id {
                        pull.requested = true;
                    }
                }
            }
            if let Some(component) = dep.component.as_mut() {
                let _ = if authored {
                    component.queue_authored_entity_message_from(source, message)
                } else {
                    component.queue_room_message_from(source, message)
                };
            }
        }
    }

    pub(super) fn route_entity_variable_write(
        &mut self,
        _wire: u32,
        entity: Entity,
        variable: u32,
        value: crate::script_wire::Value,
    ) {
        if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
            if state.alive() {
                if let Some(runtime) = &mut state.runtime {
                    let _ = runtime.set_entity_variable(variable, value);
                }
            }
        } else if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
            if !state.bot.dead && state.vitals.death().is_none() {
                if let Some(enemy) = state
                    .enemy
                    .as_mut()
                    .filter(|enemy| enemy.fault.is_none() && !enemy.scripts.retirement_requested)
                {
                    let _ = enemy.scripts.set_entity_variable(variable, value);
                } else if let Some(script) = &mut state.stock_script {
                    let _ = script.set_entity_variable(variable, value);
                }
            }
        } else if let Some(mut pet) = self
            .world
            .get_mut::<super::super::deployables::RoomPet>(entity)
        {
            if let Some(component) = pet.component.as_mut() {
                let _ = component.set_entity_variable(
                    variable,
                    value,
                    &mut crate::script_init::EmptyWorld,
                );
            }
        } else if let Some(mut dep) = self
            .world
            .get_mut::<super::super::deployables::RoomDeployable>(entity)
        {
            if let Some(component) = dep.component.as_mut() {
                let _ = component.set_entity_variable(
                    variable,
                    value,
                    &mut crate::script_init::EmptyWorld,
                );
            }
        }
    }
}
