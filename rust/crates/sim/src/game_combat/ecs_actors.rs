use super::*;

impl RoomSimulation {
    pub fn take_completed_career_records(
        &mut self,
    ) -> Vec<(u32, crate::game_progression::CareerMatchRecord)> {
        std::mem::take(&mut self.events_mut().completed_career_records)
    }

    pub fn set_status_scripts(
        &mut self,
        scripts: Arc<crate::status_catalog::StatusScriptsCatalog>,
    ) {
        self.config_mut().status_scripts = scripts;
    }

    pub fn set_game_params(&mut self, params: Arc<crate::game_params::GameParamsCatalog>) {
        self.config_mut().game_params = params;
    }

    pub fn set_skin_resolver(&mut self, resolver: Arc<crate::skin_resolver::SkinResolver>) {
        self.config_mut().skin_resolver = resolver;
    }

    /// Query all 4 combat actor families (`Player`, `StockBot`, `EncounterEnemy`,
    /// `Deployable`) directly from their authoritative `bevy_ecs::Component`
    /// storage in `self.world` with zero temporary mirror entity churn.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn query_ecs_combat_actors(&self) -> Vec<crate::sim_ecs::CombatActorSummary> {
        use crate::sim_ecs::{CombatActorKind, CombatActorSummary};

        let mut summaries = Vec::with_capacity(
            self.actors_index().players_by_wire.len()
                + self.actors_index().by_wire.len()
                + self.actors_index().deployable_entities.len()
                + self.actors_index().pet_entities.len(),
        );
        for (&wire, &entity) in &self.actors_index().players_by_wire {
            if let Some(player) = self.world.get::<PlayerBodyState>(entity) {
                let (alive, health, max_health) = player.vitals().map_or((true, 0.0, 0.0), |v| {
                    (v.death().is_none(), v.total(), v.maximum())
                });
                summaries.push(CombatActorSummary {
                    wire_entity: wire,
                    kind: CombatActorKind::Player,
                    team: player.team,
                    position: player.mover.pose().position,
                    alive,
                    health,
                    max_health,
                });
            }
        }
        for (&wire, &entity) in &self.actors_index().by_wire {
            if let Some(state) = self.world.get::<BotState>(entity) {
                let kind = if state.enemy.is_some() {
                    CombatActorKind::EncounterEnemy
                } else {
                    CombatActorKind::StockBot
                };
                summaries.push(CombatActorSummary {
                    wire_entity: wire,
                    kind,
                    team: state.bot.spawn.team,
                    position: state.bot.position,
                    alive: !state.bot.dead,
                    health: state.vitals.total(),
                    max_health: state.vitals.maximum(),
                });
            }
        }
        for (wire, dep) in self.iter_deployables() {
            let (alive, health, max_health) = dep.vitals.as_ref().map_or((true, 0.0, 0.0), |v| {
                (v.death().is_none(), v.total(), v.maximum())
            });
            summaries.push(CombatActorSummary {
                wire_entity: wire,
                kind: CombatActorKind::Deployable,
                team: dep.team,
                position: dep.position,
                alive,
                health,
                max_health,
            });
        }
        for (wire, pet) in self.iter_pets() {
            let (alive, health, max_health) = pet.vitals.as_ref().map_or((true, 0.0, 0.0), |v| {
                (v.death().is_none(), v.total(), v.maximum())
            });
            summaries.push(CombatActorSummary {
                wire_entity: wire,
                kind: CombatActorKind::Deployable,
                team: pet.team,
                position: pet.position,
                alive,
                health,
                max_health,
            });
        }
        summaries
    }

    pub(super) fn pet(&self, wire: u32) -> Option<&deployables::RoomPet> {
        let &entity = self.actors_index().pet_entities.get(&wire)?;
        self.world.get::<deployables::RoomPet>(entity)
    }

    pub(super) fn pet_mut(
        &mut self,
        wire: u32,
    ) -> Option<bevy_ecs::world::Mut<'_, deployables::RoomPet>> {
        let &entity = self.actors_index().pet_entities.get(&wire)?;
        self.world.get_mut::<deployables::RoomPet>(entity)
    }

    pub(super) fn iter_pets(&self) -> impl Iterator<Item = (u32, &deployables::RoomPet)> + '_ {
        self.actors_index()
            .pet_entities
            .iter()
            .filter_map(|(&wire, &entity)| {
                Some((wire, self.world.get::<deployables::RoomPet>(entity)?))
            })
    }

    pub(super) fn insert_pet_entity(&mut self, wire: u32, pet: deployables::RoomPet) {
        let entity = pet.ecs_entity;
        self.world.entity_mut(entity).insert(pet);
        self.actors_index_mut().pet_entities.insert(wire, entity);
        self.actors_index_mut().entity_registry.register(
            wire,
            entity,
            crate::sim_ecs::CombatActorKind::Deployable,
        );
    }

    pub(super) fn remove_pet_entity(&mut self, wire: u32) -> Option<deployables::RoomPet> {
        let entity = self.actors_index_mut().pet_entities.shift_remove(&wire)?;
        self.actors_index_mut().entity_registry.remove(wire);
        let pet = self
            .world
            .get_entity_mut(entity)
            .ok()
            .and_then(|mut e| e.take::<deployables::RoomPet>());
        let _ = self.world.despawn(entity);
        pet
    }

    pub(super) fn deployable(&self, wire: u32) -> Option<&deployables::RoomDeployable> {
        let &entity = self.actors_index().deployable_entities.get(&wire)?;
        self.world.get::<deployables::RoomDeployable>(entity)
    }

    pub(super) fn deployable_mut(
        &mut self,
        wire: u32,
    ) -> Option<bevy_ecs::world::Mut<'_, deployables::RoomDeployable>> {
        let &entity = self.actors_index().deployable_entities.get(&wire)?;
        self.world.get_mut::<deployables::RoomDeployable>(entity)
    }

    pub(super) fn iter_deployables(
        &self,
    ) -> impl Iterator<Item = (u32, &deployables::RoomDeployable)> + '_ {
        self.actors_index()
            .deployable_entities
            .iter()
            .filter_map(|(&wire, &entity)| {
                Some((wire, self.world.get::<deployables::RoomDeployable>(entity)?))
            })
    }

    pub(super) fn insert_deployable_entity(&mut self, wire: u32, dep: deployables::RoomDeployable) {
        let entity = dep.ecs_entity;
        self.world.entity_mut(entity).insert(dep);
        self.actors_index_mut()
            .deployable_entities
            .insert(wire, entity);
        self.actors_index_mut().entity_registry.register(
            wire,
            entity,
            crate::sim_ecs::CombatActorKind::Deployable,
        );
    }

    pub(super) fn remove_deployable_entity(
        &mut self,
        wire: u32,
    ) -> Option<deployables::RoomDeployable> {
        let entity = self
            .actors_index_mut()
            .deployable_entities
            .shift_remove(&wire)?;
        self.actors_index_mut().entity_registry.remove(wire);
        let dep = self
            .world
            .get_entity_mut(entity)
            .ok()
            .and_then(|mut e| e.take::<deployables::RoomDeployable>());
        let _ = self.world.despawn(entity);
        dep
    }

    #[cfg(test)]
    pub fn set_spawn_anchors(&mut self, anchors: Arc<crate::scene_assets::SpawnAnchors>) {
        self.config_mut().spawn_anchors = Some(anchors);
    }

    pub fn spawn_anchors(&self) -> Option<&Arc<crate::scene_assets::SpawnAnchors>> {
        self.config().spawn_anchors.as_ref()
    }

    pub fn set_free_for_all(&mut self, free_for_all: bool) {
        self.config_mut().free_for_all = free_for_all;
    }

    pub fn enable_received_damage_feedback(&mut self) {
        self.config_mut().received_damage_feedback = true;
    }

    pub fn set_combat_voice(&mut self, catalog: Arc<crate::combat_voice::CombatVoiceCatalog>) {
        self.config_mut().combat_voice = catalog;
    }

    pub fn set_body_contact_sets(&mut self, sets: BTreeMap<u64, u16>) {
        self.config_mut().body_contact_sets = sets;
    }

    pub fn set_stats_catalog(
        &mut self,
        catalog: Arc<crate::game_stats::StatsCatalog>,
        mode_guid: u64,
    ) {
        self.config_mut().stats_catalog = Some((catalog, mode_guid));
    }

    pub fn scoreboard_mut(&mut self) -> &mut crate::game_progression::MatchScoreboard {
        &mut self.services_mut().scoreboard
    }

    pub fn replay(&self) -> &crate::game_replay::HighlightRecorder {
        &self.services().replay
    }

    pub fn voice_chat_mut(&mut self) -> &mut crate::game_replay::VoiceChatRouter {
        &mut self.services_mut().voice_chat
    }

    pub(super) fn sim_now_secs(tick: u32) -> f64 {
        f64::from(tick) * crate::game_clock::TICK_PERIOD.as_secs_f64()
    }

    /// Resolve a player body wire (or a pet/deployable wire owned by a player)
    /// into `(controller_owner, body_wire)`.
    pub(super) fn resolve_player_owner(&self, wire: u32) -> Option<(u32, u32)> {
        let body_wire = if self.actors_index().players_by_wire.contains_key(&wire) {
            wire
        } else if let Some(pet) = self.pet(wire) {
            pet.owner
        } else {
            self.deployable(wire)?.owner
        };
        let id = self.player_handle_for_wire(body_wire)?;
        let player = self.player_body(id)?;
        Some((player.owner, body_wire))
    }

    pub(super) fn record_recent_attacker(
        &mut self,
        attacker_wire: u32,
        victim_wire: u32,
        tick: u32,
    ) {
        if attacker_wire == victim_wire || !crate::script_expr::valid_entity(attacker_wire) {
            return;
        }
        let body_wire = self
            .resolve_player_owner(attacker_wire)
            .map_or(attacker_wire, |(_, b)| b);
        if body_wire == victim_wire {
            return;
        }
        let hostile = self.config().free_for_all
            || match (self.actor_team(body_wire), self.actor_team(victim_wire)) {
                (Some(a), Some(b)) => a != b,
                _ => true,
            };
        if hostile {
            if let Some(entity) = self.actor_entity_for_wire(victim_wire) {
                self.world
                    .entity_mut(entity)
                    .insert(RecentAttackerComponent {
                        attacker_wire: body_wire,
                        tick,
                    });
            }
        }
    }

    pub(super) fn recent_attacker_for_environmental_kill(
        &self,
        victim_wire: u32,
        tick: u32,
    ) -> Option<u32> {
        const ENVIRONMENTAL_CREDIT_TICKS: u32 = 625; // 10 seconds at 62.5 Hz
        let entity = self.actor_entity_for_wire(victim_wire)?;
        let recent = self.world.get::<RecentAttackerComponent>(entity)?;
        (tick.saturating_sub(recent.tick) <= ENVIRONMENTAL_CREDIT_TICKS)
            .then_some(recent.attacker_wire)
    }

    pub(super) fn award_retail_score_event(
        &mut self,
        actor_wire: u32,
        points: u16,
        label: u64,
        tick: u32,
    ) {
        if let Some((owner, _)) = self.resolve_player_owner(actor_wire) {
            self.services_mut().scoreboard.record_score_event(
                owner,
                points,
                label,
                Self::sim_now_secs(tick),
            );
        }
    }

    pub(super) fn advance_progression_and_replay(&mut self, tick: u32) {
        let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
        let now_secs = Self::sim_now_secs(tick);
        self.services_mut().scoreboard.tick_on_fire(dt, now_secs);
        let popups = self.services_mut().scoreboard.take_score_popups();
        for popup in popups {
            if let Some(&handle) = self.actors_index().players_by_owner.get(&popup.owner) {
                if let Some(listener) = self
                    .world
                    .get::<PlayerBodyState>(handle.entity)
                    .map(|p| p.id)
                {
                    self.events_mut().player_cues.push(PlayerRoomCue {
                        owner: popup.owner,
                        listener,
                        source: crate::script_init::RoomBodyIdentity {
                            wire: listener.entity,
                            generation: handle.entity.to_bits(),
                        },
                        notice: CombatNotice::ScorePopup {
                            score: popup.score,
                            label: popup.label,
                        },
                    });
                }
            }
        }
        let owner_fire_states: Vec<(u32, bool)> = self
            .actors_index()
            .players_by_owner
            .keys()
            .map(|&owner| {
                (
                    owner,
                    self.services()
                        .scoreboard
                        .player(owner)
                        .is_some_and(|b| b.on_fire.on_fire),
                )
            })
            .collect();
        for (owner, on_fire) in owner_fire_states {
            if let Some(&handle) = self.actors_index().players_by_owner.get(&owner) {
                if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(handle.entity) {
                    if let Some(runtime) = state.runtime.as_mut() {
                        runtime.set_on_fire(on_fire);
                    }
                }
            }
        }
        let stats_catalog = self
            .config()
            .stats_catalog
            .as_ref()
            .map(|(catalog, mode)| (Arc::clone(catalog), *mode));
        if let Some((catalog, mode)) = stats_catalog {
            let (owner_updates, observer_updates) = self
                .services_mut()
                .scoreboard
                .collect_board_updates_with_observers(&catalog, mode, tick, 6);
            for (_, update) in owner_updates {
                self.events_mut().scripted_health.push(update);
            }
            self.events_mut()
                .observer_player_health
                .extend(observer_updates);
        }
        // Record compact 30Hz actor snapshots for Killcam & POTG playback.
        if tick % 2 == 0 && !self.actors_index().players_by_wire.is_empty() {
            let mut poses = Vec::with_capacity(
                self.actors_index().players_by_wire.len() + self.actors_index().by_wire.len(),
            );
            for (&wire, &entity) in &self.actors_index().players_by_wire {
                if let Some(p) = self.world.get::<PlayerBodyState>(entity) {
                    let mp = p.mover.pose();
                    poses.push(crate::game_replay::ReplayActorPose {
                        entity: wire,
                        team: p.team,
                        hero: p.hero,
                        position: mp.position,
                        yaw: mp.yaw,
                        pitch: mp.pitch,
                        health: p.vitals().map_or(0.0, |v| v.total() as f32),
                        alive: p.alive(),
                    });
                }
            }
            for (&wire, &entity) in &self.actors_index().by_wire {
                if let Some(s) = self.world.get::<BotState>(entity) {
                    let mp = s.bot.movement(tick);
                    poses.push(crate::game_replay::ReplayActorPose {
                        entity: wire,
                        team: s.bot.spawn.team,
                        hero: s.bot.spawn.hero,
                        position: mp.position,
                        yaw: mp.yaw,
                        pitch: mp.pitch,
                        health: s.vitals.total() as f32,
                        alive: !s.bot.dead,
                    });
                }
            }
            self.services_mut().replay.record_frame(tick, poses);
        }
    }

    pub(super) fn schedule_bot_voice_reply(
        &mut self,
        bot_wire: u32,
        stimulus: u64,
        delay_ticks: u32,
        now_tick: u32,
    ) {
        if self
            .actor_entity_for_wire(bot_wire)
            .and_then(|e| self.world.get::<BotReplyCooldownComponent>(e))
            .is_some_and(|cd| now_tick < cd.ready_tick)
        {
            return;
        }
        let Some(hero) = self
            .actors_index()
            .by_wire
            .get(&bot_wire)
            .and_then(|&entity| self.world.get::<BotState>(entity))
            .filter(|s| !s.bot.dead)
            .map(|s| s.bot.spawn.hero)
        else {
            return;
        };
        let Some(catalog) = self
            .spatial()
            .spatial_queries
            .as_ref()
            .and_then(|q| q.actor_voice.as_deref())
        else {
            return;
        };
        let pick = (now_tick as usize).wrapping_add(bot_wire as usize);
        let Some((resolved_stimulus, line)) = catalog
            .stimulus_options(hero, 0, stimulus)
            .and_then(|opts| opts.choose(&mut |count| pick % count))
        else {
            return;
        };
        if let Some(entity) = self.actor_entity_for_wire(bot_wire) {
            self.world
                .entity_mut(entity)
                .insert(BotReplyCooldownComponent {
                    ready_tick: now_tick.saturating_add(62 * 6),
                });
        }
        self.events_mut().scheduled_voices.push((
            now_tick.saturating_add(delay_ticks),
            bot_wire,
            resolved_stimulus,
            line,
        ));
    }

    pub(super) fn trigger_nearby_bot_hello_reply(&mut self, speaker_wire: u32, tick: u32) {
        let Some(speaker_pos) = self
            .actors_index()
            .players_by_wire
            .get(&speaker_wire)
            .and_then(|&entity| self.world.get::<PlayerBodyState>(entity))
            .map(|p| p.mover.pose().position)
        else {
            return;
        };
        let mut nearest: Option<(f64, u32)> = None;
        for (&wire, &entity) in &self.actors_index().by_wire {
            let Some(state) = self.world.get::<BotState>(entity) else {
                continue;
            };
            if state.bot.dead {
                continue;
            }
            let d = (state.bot.position[0] - speaker_pos[0])
                .hypot(state.bot.position[1] - speaker_pos[1])
                .hypot(state.bot.position[2] - speaker_pos[2]);
            if d <= 12.0 && nearest.is_none_or(|(prev, _)| d < prev) {
                nearest = Some((d, wire));
            }
        }
        if let Some((_, bot_wire)) = nearest {
            if self
                .actor_entity_for_wire(bot_wire)
                .and_then(|e| self.world.get::<BotReplyCooldownComponent>(e))
                .is_some_and(|cd| tick < cd.ready_tick)
            {
                return;
            }
            let mut handled_by_script = false;
            if let Some(&entity) = self.actors_index().by_wire.get(&bot_wire) {
                if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                    if !state.bot.dead {
                        // Face stationary, non-firing bots toward the greeting speaker.
                        if !state.bot.patrol_active() && state.bot.spawn.placement_graphs.is_empty()
                        {
                            let dx = speaker_pos[0] - state.bot.position[0];
                            let dz = speaker_pos[2] - state.bot.position[2];
                            if dx.hypot(dz) > 0.25 {
                                state.bot.apply_encounter_facing([dx, 0.0, dz], tick);
                            }
                        }
                        if let Some(script) = state.stock_script.as_mut() {
                            handled_by_script = script.on_hello(speaker_wire);
                        }
                    }
                }
            }
            if handled_by_script {
                // Retail `0x174F` -> `0x0686` -> `0x0341` drives both the 3rd-person
                // wave animation (`Anim 0x02DE`) and the authored Hello voice line;
                // schedule the voice line only as a fallback when actor voice is missing.
                if let Some(entity) = self.actor_entity_for_wire(bot_wire) {
                    self.world
                        .entity_mut(entity)
                        .insert(BotReplyCooldownComponent {
                            ready_tick: tick.saturating_add(62 * 6),
                        });
                }
            } else {
                self.schedule_bot_voice_reply(
                    bot_wire,
                    crate::actor_voice::STIMULUS_HELLO,
                    28,
                    tick,
                );
            }
        }
    }

    pub(super) fn advance_scheduled_voices(&mut self, tick: u32) {
        if !self.config().banter_scheduled
            && self.actors_index().players_by_wire.len() >= 2
            && tick > 62 * 3
        {
            if let Some(catalog) = self
                .spatial()
                .spatial_queries
                .as_ref()
                .and_then(|q| q.actor_voice.as_ref().map(Arc::clone))
            {
                let active: Vec<(u32, u64)> = self
                    .actors_index()
                    .players_by_wire
                    .values()
                    .filter_map(|&e| self.world.get::<PlayerBodyState>(e))
                    .filter(|p| p.alive())
                    .map(|p| (p.id.entity, p.hero))
                    .collect();
                let heroes: Vec<u64> = active.iter().map(|&(_, h)| h).collect();
                if let Some(conv) = catalog.matching_conversation(self.config().map_guid, &heroes) {
                    let mut cursor = tick.saturating_add(62);
                    let mut queued = Vec::new();
                    for turn in &conv.turns {
                        if let Some(&(wire, _)) = active.iter().find(|&&(_, h)| h == turn.hero) {
                            queued.push((cursor, wire, turn.stimulus, turn.line));
                            let dur =
                                catalog.line_duration(turn.line) + turn.delay_after_secs.max(0.5);
                            cursor = cursor.saturating_add((dur * 62.5).ceil() as u32);
                        }
                    }
                    self.events_mut().scheduled_voices.extend(queued);
                    self.config_mut().banter_scheduled = true;
                }
            }
        }
        if self.events().scheduled_voices.is_empty() {
            return;
        }
        let mut due = Vec::new();
        self.events_mut().scheduled_voices.retain(|entry| {
            if entry.0 <= tick {
                due.push(*entry);
                false
            } else {
                true
            }
        });
        for (_, speaker_wire, stimulus, line) in due {
            let Some(source) = self.sample_health_body(speaker_wire) else {
                continue;
            };
            let source_id = source.identity();
            let listeners: Vec<(u32, BodyId)> = self
                .actors_index()
                .players_by_wire
                .values()
                .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
                .filter(|p| p.alive())
                .map(|p| (p.owner, p.id))
                .collect();
            for (owner, listener) in listeners {
                self.events_mut().player_cues.push(PlayerRoomCue {
                    owner,
                    listener,
                    source: source_id,
                    notice: CombatNotice::Voice {
                        anchor: speaker_wire,
                        speaker: speaker_wire,
                        listener: listener.entity,
                        stimulus,
                        line,
                    },
                });
            }
        }
    }

    pub fn enable_spatial_queries(
        &mut self,
        free_for_all: bool,
        ground: Arc<CollisionScene>,
        needs: RoomSpatialNeeds,
    ) {
        self.config_mut().free_for_all = free_for_all;
        self.spatial_mut().spatial_queries = Some(RoomSpatialQueries {
            free_for_all,
            ground,
            breakables: None,
            needs,
            actor_movers: None,
            actor_voice: None,
        });
    }

    pub fn set_breakables(&mut self, breakables: Arc<crate::collision_scene::BreakableState>) {
        if let Some(queries) = &mut self.spatial_mut().spatial_queries {
            queries.breakables = Some(breakables);
        }
    }

    pub fn set_map_guid(&mut self, map: u64) {
        self.config_mut().map_guid = Some(map);
    }

    pub fn enable_actor_voice(&mut self, catalog: Arc<ActorVoiceCatalog>) {
        if let Some(queries) = &mut self.spatial_mut().spatial_queries {
            queries.actor_voice = Some(catalog);
        }
    }

    pub fn enable_spatial_actor_rays(&mut self, movers: Arc<crate::mover_settings::MoverCatalog>) {
        if let Some(queries) = &mut self.spatial_mut().spatial_queries {
            queries.actor_movers = Some(movers);
        }
    }

    /// Capture room state without changing the room's published frame.
    pub fn capture_spatial_frame(
        &self,
        frame: u32,
    ) -> Result<Option<Arc<RoomSpatialFrame>>, CombatError> {
        let Some(queries) = &self.spatial().spatial_queries else {
            return Ok(None);
        };
        let capacity =
            self.actors_index().players_by_wire.len() + self.actors_index().by_wire.len();
        let mut candidates = Vec::with_capacity(capacity);
        let actor_queries = queries
            .actor_movers
            .as_ref()
            .map(|movers| BotQueries::new(queries.free_for_all, movers, &queries.ground, None));
        let mut actor_capsules = actor_queries.as_ref().map(|_| BTreeMap::new());
        let mut entity_facts = (queries.needs >= RoomSpatialNeeds::EntityFacts).then(BTreeMap::new);
        let include_tags = queries.needs == RoomSpatialNeeds::EntityTags;
        let mut script_targets = HashMap::with_capacity(capacity);
        let mut dead_positions = HashMap::new();
        let mut dead_voice = HashMap::new();
        let mut player_wires = HashMap::with_capacity(self.actors_index().players_by_wire.len());
        let actor_voice = queries.actor_voice.as_ref().map(Arc::clone);
        for (state, &entity) in self.states().zip(self.actors_index().by_wire.values()) {
            let state = state?;
            let bot = &state.bot;
            let alive = !bot.dead && state.vitals.death().is_none();
            let team = (!queries.free_for_all).then_some(bot.spawn.team);
            if !alive {
                dead_positions.insert(bot.entity, bot.position);
            }
            if !alive && actor_voice.is_some() && state.stock_script.is_some() {
                dead_voice.insert(
                    bot.entity,
                    script_requests::DeathVoiceBody {
                        entity,
                        team,
                        voice: (bot.spawn.hero, 0),
                        listener: false,
                    },
                );
            }
            if let Some(facts) = &mut entity_facts {
                let tags = if include_tags {
                    state.target_tags()
                } else {
                    Default::default()
                };
                facts.insert(bot.entity, RoomEntityFacts { team, alive, tags });
            }
            if alive {
                let pose = bot.movement(frame);
                if let Some((capsules, actor_queries)) =
                    actor_capsules.as_mut().zip(actor_queries.as_ref())
                {
                    // Use the same collision proxy dimensions as other room
                    // queries, including their catalog fallback policy.
                    let mut capsule = actor_queries.target(bot);
                    capsule.feet = pose.position;
                    capsules.insert(bot.entity, capsule);
                }
                script_targets.insert(
                    bot.entity,
                    RoomScriptTarget {
                        entity,
                        pet_owner: None,
                        creator_body: None,
                        hero: bot.spawn.hero,
                        candidate_index: Some(candidates.len()),
                        position: pose.position,
                        angles: [pose.yaw, pose.pitch],
                        velocity: bot.velocity,
                        controller: bot.controller(),
                        model: Some((
                            bot.spawn.body,
                            state
                                .enemy
                                .as_ref()
                                .and_then(|enemy| enemy.binding.skin)
                                .unwrap_or(0),
                        )),
                        eye_position: None,
                        filter_flags: state.native_filter_flags(),
                        script_state: state.script_state(),
                        health: true,
                        health_snapshot: Some(ActorHealthSnapshot::from_vitals(&state.vitals)),
                        messages: state.enemy.as_ref().is_some_and(|enemy| {
                            enemy.fault.is_none() && !enemy.scripts.retirement_requested
                        }) || state
                            .stock_script
                            .as_ref()
                            .is_some_and(|script| script.accepts_room_messages()),
                        cue_listener: false,
                        voice: actor_voice
                            .as_ref()
                            .and_then(|_| state.stock_script.as_ref().map(|_| (bot.spawn.hero, 0))),
                    },
                );
                candidates.push(SpatialCandidate {
                    entity: bot.entity,
                    position: pose.position,
                    team,
                });
            }
        }
        for (&wire, &entity) in &self.actors_index().players_by_wire {
            let state = self
                .world
                .get::<PlayerBodyState>(entity)
                .ok_or(CombatError::MissingPlayerBody { wire, entity })?;
            if state.id.entity != wire {
                return Err(CombatError::PlayerBodyIdentity {
                    wire,
                    actual: state.id.entity,
                });
            }
            player_wires.insert(state.owner, wire);
            let alive = state.alive();
            let team = (!queries.free_for_all).then_some(state.team);
            if !alive {
                dead_positions.insert(wire, state.mover.pose().position);
            }
            if !alive && actor_voice.is_some() {
                dead_voice.insert(
                    wire,
                    script_requests::DeathVoiceBody {
                        entity,
                        team,
                        voice: (state.hero, state.selected_model.map_or(0, |(_, skin)| skin)),
                        listener: true,
                    },
                );
            }
            if let Some(facts) = &mut entity_facts {
                let tags = if include_tags {
                    state
                        .runtime
                        .as_ref()
                        .map_or_else(Default::default, |runtime| runtime.target_tags())
                } else {
                    Default::default()
                };
                facts.insert(wire, RoomEntityFacts { team, alive, tags });
            }
            if alive {
                let pose = state.mover.pose();
                if let Some(capsules) = &mut actor_capsules {
                    capsules.insert(wire, state.target_pose());
                }
                script_targets.insert(
                    wire,
                    RoomScriptTarget {
                        entity,
                        pet_owner: None,
                        creator_body: None,
                        hero: state.hero,
                        candidate_index: Some(candidates.len()),
                        position: pose.position,
                        angles: [pose.yaw, pose.pitch],
                        velocity: pose.velocity,
                        controller: Some(state.owner),
                        model: state.selected_model,
                        eye_position: state.script_eye_position(),
                        filter_flags: state.native_filter_flags(),
                        script_state: state
                            .runtime
                            .as_ref()
                            .and_then(|runtime| runtime.snapshot())
                            .map_or(
                                crate::script_entity_state::EntityScriptState::Unavailable,
                                |snapshot| {
                                    crate::script_entity_state::EntityScriptState::Running(
                                        Arc::new(snapshot.variables.clone()),
                                    )
                                },
                            ),
                        health: state.vitals().is_some(),
                        health_snapshot: state.vitals().map(ActorHealthSnapshot::from_vitals),
                        messages: state.runtime.is_some(),
                        cue_listener: true,
                        voice: actor_voice.as_ref().map(|_| {
                            (state.hero, state.selected_model.map_or(0, |(_, skin)| skin))
                        }),
                    },
                );
                candidates.push(SpatialCandidate {
                    entity: wire,
                    position: pose.position,
                    team,
                });
            }
        }
        let component_script_state = |component: Option<&crate::script_init::Component>| {
            use crate::script_entity_state::EntityScriptState;
            match component {
                None => EntityScriptState::Absent,
                Some(comp) => comp.snapshot().map_or(EntityScriptState::Unavailable, |s| {
                    EntityScriptState::Running(Arc::new(s.variables.clone()))
                }),
            }
        };
        for (wire, pet) in self.iter_pets() {
            if pet.vitals.as_ref().is_none_or(|v| v.death().is_none()) {
                script_targets.insert(
                    wire,
                    RoomScriptTarget {
                        entity: pet.ecs_entity,
                        pet_owner: pet.pet_owner(),
                        creator_body: Some(pet.owner),
                        hero: 0,
                        controller: None,
                        model: Some((pet.definition, 0)),
                        candidate_index: None,
                        position: pet.position,
                        angles: [pet.yaw, 0],
                        velocity: [0.0; 3],
                        eye_position: None,
                        filter_flags: None,
                        script_state: component_script_state(pet.component.as_ref()),
                        health: pet.vitals.is_some(),
                        health_snapshot: pet.vitals.as_ref().map(ActorHealthSnapshot::from_vitals),
                        messages: pet.component.is_some(),
                        cue_listener: false,
                        voice: None,
                    },
                );
            }
        }
        for (wire, dep) in self.iter_deployables() {
            if dep.vitals.as_ref().is_none_or(|v| v.death().is_none()) {
                script_targets.insert(
                    wire,
                    RoomScriptTarget {
                        entity: dep.ecs_entity,
                        pet_owner: dep.has_pet_owner.then_some(dep.owner),
                        creator_body: Some(dep.owner),
                        hero: 0,
                        controller: None,
                        model: Some((dep.definition, 0)),
                        candidate_index: None,
                        position: dep.position,
                        angles: [dep.yaw, 0],
                        velocity: [0.0; 3],
                        eye_position: None,
                        filter_flags: None,
                        script_state: component_script_state(dep.component.as_ref()),
                        health: dep.vitals.is_some(),
                        health_snapshot: dep.vitals.as_ref().map(ActorHealthSnapshot::from_vitals),
                        messages: dep.component.is_some(),
                        cue_listener: false,
                        voice: None,
                    },
                );
            }
        }

        Ok(Some(Arc::new(RoomSpatialFrame {
            candidates,
            actor_capsules,
            entity_facts,
            script_targets,
            dead_positions,
            dead_voice,
            player_wires,
            persistent_messages: self
                .world
                .resource::<message_state::PersistentMessageRegistry>()
                .snapshot(),
            ground: Arc::clone(&queries.ground),
            breakables: queries.breakables.as_ref().map(Arc::clone),
            actor_voice,
            map_guid: self.config().map_guid,
            retired: Arc::clone(&self.actors_index().retired_entity_ids),
            #[cfg(any(test, feature = "inspector", feature = "test-support"))]
            captured_tick: frame,
            #[cfg(any(test, feature = "inspector", feature = "test-support"))]
            debug_rays: Arc::clone(&self.spatial().debug_rays),
        })))
    }

    #[cfg(test)]
    pub fn spatial_frame(&self) -> Option<Arc<RoomSpatialFrame>> {
        self.spatial()
            .spatial_frame
            .as_ref()
            .map(|(_, frame)| Arc::clone(frame))
    }

    /// Read the frozen room frame without the owner's captured body generation.
    pub fn owner_startup_spatial_frame(&self, owner: u32) -> Option<Arc<RoomSpatialFrame>> {
        let mut frame = Arc::clone(&self.spatial().spatial_frame.as_ref()?.1);
        let Some(&wire) = frame.player_wires.get(&owner) else {
            return Some(frame);
        };
        let view = Arc::make_mut(&mut frame);
        view.player_wires.remove(&owner);
        if let Some(capsules) = &mut view.actor_capsules {
            capsules.remove(&wire);
        }
        if let Some(facts) = &mut view.entity_facts {
            facts.remove(&wire);
        }
        if let Some(removed) = view.script_targets.remove(&wire) {
            if let Some(index) = removed.candidate_index {
                view.candidates.remove(index);
                for target in view.script_targets.values_mut() {
                    if let Some(idx) = &mut target.candidate_index {
                        if *idx > index {
                            *idx -= 1;
                        }
                    }
                }
            }
        }
        Some(frame)
    }

    /// Freeze room queries at the first use of this room frame.
    pub fn prepare_spatial_frame(&mut self, frame: u32) -> Result<(), CombatError> {
        if self
            .spatial()
            .spatial_frame
            .as_ref()
            .is_some_and(|(previous, _)| *previous == frame)
        {
            return Ok(());
        }
        let Some(spatial) = self.capture_spatial_frame(frame)? else {
            return Ok(());
        };
        let player_entities: Vec<Entity> = self
            .actors_index()
            .players_by_wire
            .values()
            .copied()
            .collect();
        for entity in player_entities {
            if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                if let Some(runtime) = state.runtime.as_mut() {
                    runtime.set_spatial_frame(Arc::clone(&spatial));
                }
            }
        }
        let bot_entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in bot_entities {
            if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                if let Some(enemy) = state.enemy.as_mut() {
                    enemy.binding.spatial_frame = Some(Arc::clone(&spatial));
                }
                if let Some(script) = state.stock_script.as_mut() {
                    script.set_spatial_frame(Arc::clone(&spatial));
                }
            }
        }
        self.spatial_mut().spatial_frame = Some((frame, spatial));
        Ok(())
    }

    pub(in crate::game_combat) fn states(
        &self,
    ) -> impl ExactSizeIterator<Item = Result<&BotState, CombatError>> {
        self.actors_index().by_wire.iter().map(|(&wire, &entity)| {
            let state = self
                .world
                .get::<BotState>(entity)
                .ok_or(CombatError::MissingBot { wire, entity })?;
            check_bot_identity(wire, state)?;
            Ok(state)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn observed_bot_death(
        &self,
        wire: u32,
    ) -> Result<Option<(crate::vitals::Death, Duration)>, CombatError> {
        Ok(self
            .states()
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .find(|state| state.bot.entity == wire)
            .and_then(|state| state.vitals.death().zip(state.respawn_at)))
    }

    pub(in crate::game_combat) fn checked_states(&self) -> Result<Vec<&BotState>, CombatError> {
        self.states().collect()
    }

    pub(in crate::game_combat) fn state_mut(
        &mut self,
        wire: u32,
    ) -> Result<Option<&mut BotState>, CombatError> {
        let Some(&entity) = self.actors_index().by_wire.get(&wire) else {
            return Ok(None);
        };
        let state = self
            .world
            .get_mut::<BotState>(entity)
            .ok_or(CombatError::MissingBot { wire, entity })?
            .into_inner();
        check_bot_identity(wire, state)?;
        Ok(Some(state))
    }

    pub fn bodies(&self) -> Result<impl ExactSizeIterator<Item = &Bot>, CombatError> {
        let bodies = self
            .states()
            .map(|state| state.map(|state| &state.bot))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(bodies.into_iter())
    }

    pub fn body_script_state(&self, body: u32) -> crate::script_entity_state::EntityScriptState {
        self.actors_index()
            .by_wire
            .get(&body)
            .and_then(|entity| self.world.get::<BotState>(*entity))
            .map_or_else(Default::default, |state| state.script_state())
    }

    pub fn body_healths(&self) -> Result<std::collections::BTreeMap<u32, f64>, CombatError> {
        self.states()
            .map(|state| state.map(|state| (state.bot.entity, state.vitals.total())))
            .collect()
    }

    pub fn boss_view_subjects(
        &self,
    ) -> Result<std::collections::BTreeMap<u32, crate::script_player::ViewSubject>, CombatError>
    {
        Ok(self
            .checked_states()?
            .into_iter()
            .filter_map(|state| {
                let enemy = state
                    .enemy
                    .as_ref()
                    .filter(|enemy| enemy.fault.is_none() && enemy.scripts.is_boss())?;
                let forward = crate::game_hitscan::aim_direction(&Command {
                    yaw: enemy.binding.pose.yaw,
                    pitch: 0,
                    ..Default::default()
                });
                Some((
                    state.bot.entity,
                    crate::script_player::ViewSubject {
                        position: state.bot.position,
                        forward,
                        tags: enemy.scripts.target_tags(&enemy.graphs, &enemy.binding),
                    },
                ))
            })
            .collect())
    }

    pub fn living_enemies(
        &self,
        team: u8,
    ) -> Result<impl Iterator<Item = (&Bot, f64)>, CombatError> {
        Ok(self.checked_states()?.into_iter().filter_map(move |state| {
            let bot = &state.bot;
            (bot.spawn.team != team && !bot.dead && state.vitals.death().is_none())
                .then(|| (bot, state.vitals.total()))
        }))
    }

    pub fn encounter_body_alive(&self, wire_id: u32) -> bool {
        self.actors_index()
            .by_wire
            .get(&wire_id)
            .and_then(|&entity| self.world.get::<BotState>(entity))
            .is_some_and(|state| !state.bot.dead && state.vitals.death().is_none())
    }

    pub fn encounter_enemy_hero(&self, wire_id: u32) -> Option<u64> {
        let state = self
            .world
            .get::<BotState>(*self.actors_index().by_wire.get(&wire_id)?)?;
        Some(state.enemy.as_ref()?.binding.hero)
    }

    pub fn encounter_possessor(&self, body: u32) -> Option<u32> {
        let state = self
            .world
            .get::<BotState>(*self.actors_index().by_wire.get(&body)?)?;
        let enemy = state.enemy.as_ref()?;
        (!state.bot.dead && state.vitals.death().is_none() && enemy.fault.is_none())
            .then_some(enemy.binding.controller)
    }

    pub fn encounter_body_has_target_tag(&self, body: u32, tag: u64) -> Option<bool> {
        let state = self
            .world
            .get::<BotState>(*self.actors_index().by_wire.get(&body)?)?;
        let enemy = state.enemy.as_ref()?;
        enemy
            .scripts
            .body_has_target_tag(&enemy.graphs, &enemy.binding, tag)
    }

    pub fn take_boss_intro_starts(&mut self) -> Vec<(u32, crate::script_wire::Variables)> {
        let mut starts = Vec::new();
        let bots: Vec<(u32, Entity)> = self
            .actors_index()
            .by_wire
            .iter()
            .map(|(&b, &h)| (b, h))
            .collect();
        for (body, handle) in bots {
            let state = self
                .world
                .get_mut::<BotState>(handle)
                .expect("live bot handle");
            if let Some(enemy) = &mut state.into_inner().enemy {
                starts.extend(
                    enemy
                        .scripts
                        .take_boss_intro_starts()
                        .into_iter()
                        .map(|parameters| (body, parameters)),
                );
            }
        }
        starts
    }

    pub fn queue_encounter_wave(
        &mut self,
        caller: crate::script_init::Site,
        controller: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        // create_enemy allocates the controller immediately after its body.
        let Some(body) = controller.checked_sub(1) else {
            return false;
        };
        let Some(state) = self.state_mut(body).ok().flatten() else {
            return false;
        };
        let Some(enemy) = state.enemy.as_mut().filter(|enemy| {
            enemy.binding.controller == controller
                && enemy.fault.is_none()
                && !state.bot.dead
                && state.vitals.death().is_none()
        }) else {
            return false;
        };
        enemy
            .scripts
            .queue_wave_script(&enemy.binding, caller, request)
    }

    pub fn for_each_body_mut(&mut self, mut step: impl FnMut(&mut Bot)) -> Result<(), CombatError> {
        let bots: Vec<(u32, Entity)> = self
            .actors_index()
            .by_wire
            .iter()
            .map(|(&w, &e)| (w, e))
            .collect();
        for (wire, entity) in bots {
            let mut state = self
                .world
                .get_mut::<BotState>(entity)
                .ok_or(CombatError::MissingBot { wire, entity })?;
            check_bot_identity(wire, &state)?;
            step(&mut state.bot);
            check_bot_identity(wire, &state)?;
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn body_mut(&mut self, wire_id: u32) -> Option<&mut Bot> {
        Some(&mut self.state_mut(wire_id).unwrap()?.bot)
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub(in crate::game_combat) fn record_debug_ray(&self, ray: crate::game_debug::DebugRay) {
        self.spatial().debug_rays.push(ray);
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn debug_physics(&self) -> Result<Option<crate::game_debug::PhysicsOverlay>, CombatError> {
        use crate::game_debug::{
            MAX_DEBUG_CONTACT_NORMALS, MAX_DEBUG_GROUND_PROBES, PhysicsOverlay, PhysicsTruncation,
        };

        let (rays, rays_truncated) = self.spatial().debug_rays.snapshot();
        let mut contact_normals = Vec::new();
        let mut ground_probes = Vec::new();
        let mut truncated = PhysicsTruncation {
            rays: rays_truncated,
            contact_normals: false,
            ground_probes: false,
        };

        self.push_player_debug_physics(
            &mut contact_normals,
            &mut truncated.contact_normals,
            &mut ground_probes,
            &mut truncated.ground_probes,
        );

        for state in self.states() {
            let state = state?;
            for contact in state.bot.debug_contact_normals() {
                if contact_normals.len() == MAX_DEBUG_CONTACT_NORMALS {
                    truncated.contact_normals = true;
                    break;
                }
                contact_normals.push(contact);
            }
            if let Some(mover) = state
                .enemy
                .as_ref()
                .and_then(|enemy| enemy.reaper_exit.as_ref())
                .and_then(|exit| exit.debug_mover())
            {
                if let Some(probe) = mover.debug_ground_probe(state.bot.entity) {
                    if ground_probes.len() == MAX_DEBUG_GROUND_PROBES {
                        truncated.ground_probes = true;
                    } else {
                        ground_probes.push(probe);
                    }
                }
                for contact in mover.debug_contact_normals(state.bot.entity) {
                    if contact_normals.len() == MAX_DEBUG_CONTACT_NORMALS {
                        truncated.contact_normals = true;
                        break;
                    }
                    contact_normals.push(contact);
                }
            }
        }

        if rays.is_empty()
            && contact_normals.is_empty()
            && ground_probes.is_empty()
            && truncated == PhysicsTruncation::default()
        {
            return Ok(None);
        }

        Ok(Some(PhysicsOverlay {
            rays,
            contact_normals,
            ground_probes,
            truncated,
        }))
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn debug_navigation(
        &self,
    ) -> Result<Option<crate::game_debug::NavigationOverlay>, CombatError> {
        use crate::game_debug::{MAX_DEBUG_ROUTES, NavigationOverlay, NavigationTruncation};

        let mut routes = Vec::new();
        let mut truncated = NavigationTruncation::default();
        let push_route =
            |routes: &mut Vec<_>,
             truncated: &mut bool,
             route: Option<crate::game_debug::DebugBotRoute>| {
                if let Some(route) = route {
                    if routes.len() == MAX_DEBUG_ROUTES {
                        *truncated = true;
                    } else {
                        routes.push(route);
                    }
                }
            };

        for state in self.states() {
            let state = state?;
            push_route(&mut routes, &mut truncated.routes, state.bot.debug_route());
            if let Some(enemy) = state.enemy.as_ref() {
                push_route(
                    &mut routes,
                    &mut truncated.routes,
                    enemy
                        .gate_approach
                        .as_ref()
                        .and_then(|approach| approach.debug_route(state.bot.entity)),
                );
                push_route(
                    &mut routes,
                    &mut truncated.routes,
                    enemy
                        .boss_pursuit
                        .as_ref()
                        .and_then(|pursuit| pursuit.debug_route(state.bot.entity)),
                );
            }
        }

        let mut spawn_candidates = Vec::new();
        self.push_encounter_debug_spawn_candidates(
            &mut spawn_candidates,
            &mut truncated.spawn_candidates,
        );

        if routes.is_empty()
            && spawn_candidates.is_empty()
            && truncated == NavigationTruncation::default()
        {
            return Ok(None);
        }

        Ok(Some(NavigationOverlay {
            routes,
            spawn_candidates,
            truncated,
        }))
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn debug_scripts(
        &self,
    ) -> Result<(Vec<crate::game_debug::EntityScriptSnapshot>, bool), CombatError> {
        use crate::game_debug::{MAX_DEBUG_VM_ENTITIES, summarize_script_snapshot};

        let mut scripts = Vec::new();
        self.push_player_debug_scripts(&mut scripts);
        for state in self.states() {
            let state = state?;
            if let Some(enemy) = state.enemy.as_ref() {
                if let Some(snapshot) = enemy.scripts.body.snapshot() {
                    scripts.push(summarize_script_snapshot(
                        enemy.binding.body,
                        "enemy_body",
                        snapshot,
                    ));
                }
                if let Some(snapshot) = enemy.scripts.controller.snapshot() {
                    scripts.push(summarize_script_snapshot(
                        enemy.binding.controller,
                        "enemy_controller",
                        snapshot,
                    ));
                }
            }
        }
        self.push_encounter_debug_scripts(&mut scripts);
        scripts.sort_unstable_by(|a, b| a.entity.cmp(&b.entity).then_with(|| a.kind.cmp(b.kind)));
        let truncated = scripts.len() > MAX_DEBUG_VM_ENTITIES;
        scripts.truncate(MAX_DEBUG_VM_ENTITIES);
        Ok((scripts, truncated))
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn debug_actors(&self) -> Result<impl ExactSizeIterator<Item = Actor>, CombatError> {
        let states = self.states().collect::<Result<Vec<_>, _>>()?;
        let players = self.player_debug_actors();
        Ok(states
            .into_iter()
            .map(|state| {
                let bot = &state.bot;
                Actor {
                    entity: bot.entity,
                    generation: None,
                    kind: ActorKind::Bot,
                    team: bot.spawn.team,
                    position: bot.position,
                    velocity: bot.velocity,
                    alive: !bot.dead,
                    health: Some(if self.config().combat_active {
                        state.vitals.total()
                    } else {
                        bot.spawn.health
                    }),
                    script_active: bot.patrol_active(),
                    last_contact_clip: bot.last_contact_clip(),
                }
            })
            .chain(players)
            .collect::<Vec<_>>()
            .into_iter())
    }

    pub fn set_junkenstein_defenders(&mut self, defenders: Arc<[u32]>) {
        let handles: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for handle in handles {
            let mut state = self
                .world
                .get_mut::<BotState>(handle)
                .expect("live bot handle");
            if let Some(enemy) = &mut state.enemy {
                enemy.scripts.set_defenders(Arc::clone(&defenders));
            }
        }
    }

    pub fn take_defender_sightings(
        &mut self,
    ) -> Vec<crate::pve_encounter::messages::DefenderSighting> {
        let handles: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        handles
            .into_iter()
            .filter_map(|handle| {
                self.world
                    .get_mut::<BotState>(handle)
                    .expect("live bot handle")
                    .into_inner()
                    .enemy
                    .as_mut()
                    .map(|enemy| enemy.scripts.take_sightings())
            })
            .flatten()
            .collect()
    }
}
