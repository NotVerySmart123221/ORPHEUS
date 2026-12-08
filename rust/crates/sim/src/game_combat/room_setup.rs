use super::*;

impl RoomSimulation {
    pub fn create_enemy(
        &mut self,
        spawn: crate::script_enemy::EnemySpawn<'_>,
    ) -> Result<u32, String> {
        use crate::{
            script_enemy::{EnemyBinding, EnemyScripts},
            script_init::CreationKind,
        };
        let crate::script_enemy::EnemySpawn {
            graphs,
            codecs,
            definition,
            request,
            mode,
            mode_variables,
            tick,
            walk,
            gate,
        } = spawn;
        let CreationKind::Hero {
            hero,
            team,
            yaw,
            controller,
            skin,
            ..
        } = &request.kind
        else {
            return Err("scene enemy factory needs an authored hero request".into());
        };
        let pair = graphs
            .enemy_pair(*hero)
            .ok_or("missing authored enemy pair")?;
        let is_boss = graphs
            .enemy_body(pair.body)
            .is_some_and(|body| body.manager.is_some());
        if ((is_boss || controller.is_some()) && *controller != Some(pair.controller))
            || definition.body != pair.body
            || definition.hero != *hero
            || *team > 1
            || !yaw.is_finite()
            || definition.pools.health <= 0.0
            || [
                definition.pools.health,
                definition.pools.armour,
                definition.pools.shields,
                definition.pools.total(),
            ]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0 || *value > f64::from(f32::MAX))
            || request
                .position
                .iter()
                .any(|value| !value.is_finite() || value.abs() > f64::from(f32::MAX))
        {
            return Err("scene enemy creation differs from its validated definition".into());
        }
        let body = self.actors_index().next_bot;
        let control = body.checked_add(1).ok_or("enemy IDs exhausted")?;
        if !(BOT_ENTITY..0xd000_0000).contains(&body)
            || control >= 0xd000_0000
            || self.actors_index().by_wire.contains_key(&body)
            || self.actors_index().by_wire.contains_key(&control)
            || self
                .checked_states()
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter_map(|state| state.enemy.as_ref())
                .any(|enemy| [body, control].contains(&enemy.binding.controller))
        {
            return Err("enemy entity allocator exhausted or collided".into());
        }
        let bot = Bot::scene_enemy(body, definition, *team, request.position, *yaw, walk, tick);
        let binding = EnemyBinding {
            mode_voice_set: self.config().mode_voice_set,
            body,
            controller: control,
            hero: *hero,
            pair,
            mode,
            mode_variables,
            team: *team,
            skin: *skin,
            pose: bot.movement(tick),
            gate,
            roster: None,
            spatial_frame: self
                .spatial()
                .spatial_frame
                .as_ref()
                .map(|(_, frame)| Arc::clone(frame)),
            retired_entities: Arc::clone(&self.actors_index().retired_entity_ids),
            frame: tick,
            now_secs: 0.0,
            spawn_anchors: self.config().spawn_anchors.clone(),
            game_params: Some(Arc::clone(&self.config().game_params)),
        };
        let mut vitals = definition.pools.vitals();
        let scripts =
            EnemyScripts::start(Arc::clone(&graphs), definition, &binding, tick, &mut vitals)?;
        let encoder = crate::script_snapshot_wire::SnapshotEncoder::new(&graphs, &codecs);
        let snapshot = encoder
            .project(
                scripts.body.snapshot().expect("started body"),
                crate::script_snapshot_wire::View::Observer,
            )
            .map_err(|error| error.to_string())?;
        let payload = encoder.full(&snapshot).map_err(|error| error.to_string())?;
        let projection = crate::world::EntityUpdate {
            entity: body,
            chunk: Some(
                crate::script_wire::chunk(&payload, 0, 1).map_err(|error| error.to_string())?,
            ),
            ..Default::default()
        };
        if crate::world::frame(u32::MAX, u32::MAX, &[], &[], &[&projection])
            .map_err(|error| error.to_string())?
            .len()
            > crate::world::MAX_PAYLOAD
        {
            return Err("enemy observer baseline exceeds the datagram budget".into());
        }
        let mut created = bot_create(&bot, Some(&vitals)).map_err(|error| error.to_string())?;
        if let Some(skin) = skin {
            let Some(Operation::Create(definition)) = &mut created.operation else {
                unreachable!()
            };
            definition.skin.guid = *skin;
        }
        let reaper_exit = ReaperExit::at_spawn(&bot);
        let boss_pursuit = scripts.is_boss().then(Box::default);
        let state = BotState {
            bot,
            vitals,
            history: TargetHistory::new(None),
            respawn_at: None,
            resurrect_pending: None,
            stock_script: None,
            base_target_tags: Default::default(),
            enemy: Some(EnemyState {
                scripts,
                binding,
                graphs,
                codecs,
                fault: None,
                gate_approach: gate.and_then(|gate| GateApproach::new(*hero, gate.position)),
                objective_mover_attached: false,
                reaper_exit,
                boss_pursuit,
                boss_handoff_complete: false,
            }),
        };
        // All fallible preparation precedes the identity and wire publication boundary.
        let entity = self.world.spawn(state).id();
        self.actors_index_mut().by_wire.insert(body, entity);
        self.actors_index_mut().entity_registry.register(
            body,
            entity,
            crate::sim_ecs::CombatActorKind::EncounterEnemy,
        );
        self.actors_index_mut().next_bot = control + 1;
        self.events_mut().created.push(created);
        self.config_mut().combat_active = true;
        Ok(body)
    }

    pub fn take_created(&mut self) -> Vec<EntityUpdate> {
        std::mem::take(&mut self.events_mut().created)
    }

    pub fn queue_scene_message(&mut self, message: crate::script_enemy::SceneMessage) {
        self.events_mut().scene_messages.push(message);
    }
    #[cfg(test)]
    pub fn set_external_targets(&mut self, mut targets: Vec<crate::script_enemy::EnemyTarget>) {
        targets.sort_unstable_by_key(|target| target.entity);
        self.events_mut().external_targets = Some(targets);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn take_external_enemy_damage(&mut self) -> Vec<crate::script_enemy::EnemyDamage> {
        std::mem::take(&mut self.events_mut().external_enemy_damage)
    }

    /// Synthetic post-AI ingress for testing the real room/owner damage boundary.
    #[cfg(any(test, feature = "test-support"))]
    pub fn queue_test_external_enemy_damage(&mut self, hit: crate::script_enemy::EnemyDamage) {
        self.events_mut().external_enemy_damage.push(hit);
    }
    pub fn take_scripted_health(&mut self) -> Vec<EntityUpdate> {
        std::mem::take(&mut self.events_mut().scripted_health)
    }
    pub fn take_retired_enemies(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.events_mut().retired_enemies)
    }
    pub fn take_scene_messages(&mut self) -> Vec<crate::script_enemy::SceneMessage> {
        std::mem::take(&mut self.events_mut().scene_messages)
    }

    pub fn initial_creates(&self) -> io::Result<Vec<EntityUpdate>> {
        let mut updates = self
            .states()
            .map(|state| {
                let state = state.map_err(io::Error::other)?;
                let mut update = bot_create(&state.bot, Some(&state.vitals))?;
                if let Some(skin) = state.enemy.as_ref().and_then(|enemy| enemy.binding.skin) {
                    if let Some(Operation::Create(definition)) = &mut update.operation {
                        definition.skin.guid = skin;
                    }
                }
                Ok(update)
            })
            .collect::<io::Result<Vec<_>>>()?;
        updates.extend(self.ultimate_station_creates());
        updates.extend(self.initial_deployable_creates());
        Ok(updates)
    }

    pub fn tracks_scene_entity(&self, entity: u32) -> bool {
        self.actors_index().by_wire.contains_key(&entity)
            || self.actors_index().pet_entities.contains_key(&entity)
            || self
                .actors_index()
                .deployable_entities
                .contains_key(&entity)
    }

    pub fn load_bot_target_tags(&mut self, graphs: &crate::script_graph::GraphStore) {
        static EMPTY_TAGS: std::sync::LazyLock<std::collections::BTreeSet<u64>> =
            std::sync::LazyLock::new(std::collections::BTreeSet::new);
        let entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                let body = graphs.entity_body(state.bot.spawn.body);
                state.base_target_tags =
                    crate::script_init::TargetTagEffects::default().snapshot(Some(
                        body.and_then(|body| body.target_tags.as_ref())
                            .unwrap_or(&EMPTY_TAGS),
                    ));
            }
        }
    }

    pub fn set_script_graphs(&mut self, graphs: Arc<crate::script_graph::GraphStore>, mode: u64) {
        self.config_mut().script_graphs = Some((graphs, mode));
    }

    pub fn set_script_codecs(&mut self, codecs: Arc<crate::script_codecs::CodecTable>) {
        self.config_mut().script_codecs = Some(codecs);
    }

    pub fn set_practice_target_bot(
        &mut self,
        entity: u32,
        position: [f64; 3],
        yaw: f64,
        heroes: Vec<(u64, u64, String, crate::game_pools::HealthPools)>,
    ) {
        self.services_mut().practice_target_bot = Some(PracticeTargetBotState {
            entity,
            position,
            yaw,
            heroes,
            index: 0,
            cooldown_until_tick: 0,
        });
    }

    pub fn set_practice_target_hero(&mut self, hero_guid: u64, tick: u32) -> bool {
        let Some(next_index) = self
            .services()
            .practice_target_bot
            .as_ref()
            .and_then(|target| target.heroes.iter().position(|(g, ..)| *g == hero_guid))
        else {
            return false;
        };
        self.swap_practice_target_index(next_index, tick)
    }

    pub fn practice_target_hero(&self) -> Option<u64> {
        let target = self.services().practice_target_bot.as_ref()?;
        target.heroes.get(target.index).map(|(g, ..)| *g)
    }

    /// Advance the Practice Range target-hero bot to its next hero.
    pub fn cycle_practice_target_hero(&mut self, tick: u32) -> bool {
        let Some(target) = self.services().practice_target_bot.as_ref() else {
            return false;
        };
        if target.heroes.len() <= 1 || tick < target.cooldown_until_tick {
            return false;
        }
        let next_index = (target.index + 1) % target.heroes.len();
        self.swap_practice_target_index(next_index, tick)
    }

    pub(in crate::game_combat) fn try_cycle_practice_target_bot(
        &mut self,
        player_pos: [f64; 3],
        tick: u32,
    ) {
        let Some(target) = self.services().practice_target_bot.as_ref() else {
            return;
        };
        if target.heroes.len() <= 1 || tick < target.cooldown_until_tick {
            return;
        }
        let dist = (player_pos[0] - target.position[0])
            .hypot(player_pos[1] - target.position[1])
            .hypot(player_pos[2] - target.position[2]);
        if dist > 7.5 {
            return;
        }
        let next_index = (target.index + 1) % target.heroes.len();
        self.swap_practice_target_index(next_index, tick);
    }

    pub(in crate::game_combat) fn swap_practice_target_index(
        &mut self,
        next_index: usize,
        tick: u32,
    ) -> bool {
        let Some((old_wire, hero, body, name, pools, position, yaw)) = self
            .services()
            .practice_target_bot
            .as_ref()
            .and_then(|target| {
                let (hero, body, name, pools) = target.heroes.get(next_index)?.clone();
                Some((
                    target.entity,
                    hero,
                    body,
                    name,
                    pools,
                    target.position,
                    target.yaw,
                ))
            })
        else {
            return false;
        };
        let new_wire = self.actors_index().next_bot;
        if !(BOT_ENTITY..0xd000_0000).contains(&new_wire)
            || self.actors_index().by_wire.contains_key(&new_wire)
        {
            return false;
        }
        self.actors_index_mut().next_bot = new_wire.saturating_add(1);
        if let Some(target) = self.services_mut().practice_target_bot.as_mut() {
            target.index = next_index;
            target.entity = new_wire;
            target.cooldown_until_tick = tick.saturating_add(31);
        }

        let preserved_slot = self
            .actors_index_mut()
            .by_wire
            .shift_remove(&old_wire)
            .and_then(|ecs_entity| {
                let slot = self
                    .world
                    .get::<BotState>(ecs_entity)
                    .and_then(|s| s.bot.slot);
                self.world.despawn(ecs_entity);
                self.remove_actor_status(old_wire);
                Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(old_wire);
                self.events_mut().retired_enemies.push(old_wire);
                slot
            });
        let mut bot = Bot::practice_target(
            new_wire,
            hero,
            body,
            name,
            pools.total(),
            position,
            yaw,
            Default::default(),
            tick,
        );
        bot.slot = preserved_slot;
        let vitals = pools.vitals();
        if let Ok(update) = bot_create(&bot, Some(&vitals)) {
            let state = BotState {
                bot,
                vitals,
                history: crate::game_hitscan::TargetHistory::new(None),
                respawn_at: None,
                resurrect_pending: None,
                enemy: None,
                stock_script: None,
                base_target_tags: Default::default(),
            };
            let entity = self.world.spawn(state).id();
            self.actors_index_mut().by_wire.insert(new_wire, entity);
            self.actors_index_mut().entity_registry.register(
                new_wire,
                entity,
                crate::sim_ecs::CombatActorKind::StockBot,
            );
            self.events_mut().created.push(update);
            return true;
        }
        false
    }

    pub fn script_graphs_and_codecs(
        &self,
    ) -> Option<(
        &crate::script_graph::GraphStore,
        &crate::script_codecs::CodecTable,
    )> {
        let (graphs, _) = self.config().script_graphs.as_ref()?;
        Some((graphs.as_ref(), self.config().script_codecs.as_deref()?))
    }

    pub fn enable_stock_bot_scripts(
        &mut self,
        graphs: Arc<crate::script_graph::GraphStore>,
        codecs: Arc<crate::script_codecs::CodecTable>,
        mode: u64,
    ) {
        self.config_mut().script_graphs = Some((Arc::clone(&graphs), mode));
        self.config_mut().script_codecs = Some(Arc::clone(&codecs));
        let catalog = stock_bot::StockBotCatalog {
            graphs,
            codecs,
            mode,
            anim_timing: None,
        };
        let entities: Vec<_> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            let mut state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle");
            if state.enemy.is_none() && state.stock_script.is_none() && !state.bot.spawn.hero_body {
                state.stock_script = stock_bot::StockBotScript::start(
                    &catalog,
                    &state.bot,
                    crate::game_clock::FIRST_TICK,
                    stock_bot::BodyEntry::Initial,
                );
            }
        }
        self.config_mut().stock_bots = Some(catalog);
    }

    pub fn set_stock_bot_anim_timing(&mut self, timing: Arc<crate::anim_timing::AnimationTiming>) {
        if let Some(catalog) = self.config_mut().stock_bots.as_mut() {
            catalog.anim_timing = Some(Arc::clone(&timing));
        }
        let entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                if let Some(script) = state.stock_script.as_mut() {
                    script.set_anim_timing(Arc::clone(&timing));
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_stock_bot_scripts(&mut self) {
        self.config_mut().stock_bots = None;
        let entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            if let Some(mut state) = self.world.get_mut::<BotState>(entity) {
                state.stock_script = None;
            }
        }
    }

    pub fn seat_bots(&mut self, map: &crate::game_content::GameMap, player_count: usize) {
        if map.free_for_all {
            return;
        }
        let first = map
            .team_sizes
            .iter()
            .map(|&count| usize::from(count))
            .sum::<usize>()
            .max(player_count);
        let entities: Vec<_> = self.actors_index().by_wire.values().copied().collect();
        let mut offset = 0usize;
        for entity in entities {
            let state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle")
                .into_inner();
            if state.enemy.is_some() {
                continue;
            }
            let seat = first.saturating_add(offset);
            offset += 1;
            state.bot.slot = (seat < crate::game_instance::PARTICIPANTS)
                .then(|| u8::try_from(seat).expect("participant slot fits in u8"));
        }
    }

    pub fn seated_bots(&self) -> Vec<SeatedBotInfo> {
        self.actors_index()
            .by_wire
            .values()
            .filter_map(|&entity| {
                let state = self.world.get::<BotState>(entity)?;
                if state.enemy.is_some() {
                    return None;
                }
                let slot = state.bot.slot?;
                let controller = state.bot.controller()?;
                Some(SeatedBotInfo {
                    slot,
                    controller,
                    body: state.bot.entity,
                    hero: state.bot.spawn.hero,
                    team: state.bot.spawn.team,
                    name: state.bot.spawn.name.clone(),
                })
            })
            .collect()
    }

    pub fn is_bot_dead(&self, wire: u32) -> bool {
        self.actors_index()
            .by_wire
            .get(&wire)
            .and_then(|&entity| self.world.get::<BotState>(entity))
            .is_some_and(|state| state.bot.dead)
    }

    pub fn tracks_living_actor(&self, wire: u32) -> bool {
        self.actors_index()
            .by_wire
            .get(&wire)
            .and_then(|&entity| self.world.get::<BotState>(entity))
            .is_some_and(|state| !state.bot.dead)
            || self
                .actors_index()
                .players_by_wire
                .get(&wire)
                .and_then(|&entity| self.world.get::<PlayerBodyState>(entity))
                .is_some_and(|state| state.id.entity == wire && state.alive())
    }

    pub(in crate::game_combat) fn advance_stock_bots(
        &mut self,
        queries: &BotQueries<'_>,
        tick: u32,
    ) -> Vec<observed_projectiles::StockShotBatch> {
        let mut launches = Vec::new();
        let contacts = self.movement_contact_frame();
        let entities: Vec<_> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            let state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle")
                .into_inner();
            if let Some(script) = state.stock_script.as_mut() {
                let bot = &mut state.bot;
                let before_vitals = script.vitals_snapshot();
                let prior_move = script.owner_move();
                if let Some((key, destination, speed)) = prior_move.filter(|_| !bot.dead) {
                    if let Some(contacts) = &contacts {
                        contacts.stage_bot(bot, tick);
                    }
                    if queries.ensure_bot_mover(bot) {
                        if let Some(outcome) = bot.follow_script_move(tick, destination, speed) {
                            script.report_move(tick, key, outcome);
                        }
                    }
                } else {
                    bot.end_script_move(tick);
                }
                let prior_walk = script.walk_request();
                if let Some((destination, speed)) = prior_walk.filter(|_| {
                    prior_move.is_none()
                        && !bot.dead
                        && !bot.is_stunned(tick)
                        && !bot.patrol_active()
                }) {
                    if let Some(contacts) = &contacts {
                        contacts.stage_bot(bot, tick);
                    }
                    queries.step_ai_walk(bot, tick, destination, speed);
                }
                script.advance(tick, bot);
                if prior_move.is_some() && script.owner_move().is_none() {
                    bot.end_script_move(tick);
                }
                if let Some(modifiers) = script.movement_modifiers() {
                    bot.track_movement_modifiers(tick, &modifiers);
                }
                let velocity_changes = script.take_velocity_changes();
                if !velocity_changes.is_empty() && !bot.dead && state.vitals.death().is_none() {
                    bot.queue_status_velocity_changes(velocity_changes);
                }
                if prior_walk.is_some() && !bot.patrol_active() && script.walk_request().is_none() {
                    bot.end_walk_request(tick);
                }
                let vitals_changed = script.sync_vitals_into(&before_vitals, &mut state.vitals);
                launches.extend(script.take_projectiles(tick, &state.bot));
                if vitals_changed {
                    let update = bot_health_update(state, false);
                    self.events_mut().scripted_health.push(update);
                }
            }
        }
        launches
    }

    pub fn enemy_projections(
        &self,
    ) -> Result<impl Iterator<Item = crate::script_snapshot_wire::SceneProjection<'_>>, CombatError>
    {
        Ok(self.checked_states()?.into_iter().filter_map(|state| {
            if let Some(enemy) = state.enemy.as_ref().filter(|enemy| enemy.fault.is_none()) {
                return Some(crate::script_snapshot_wire::SceneProjection {
                    snapshot: enemy.scripts.body.snapshot()?,
                    encoder: crate::script_snapshot_wire::SnapshotEncoder::new(
                        &enemy.graphs,
                        &enemy.codecs,
                    ),
                });
            }
            state
                .stock_script
                .as_ref()
                .and_then(stock_bot::StockBotScript::projection)
        }))
    }

    pub fn set_mode_voice_set(&mut self, definition: u64) {
        if self.config().mode_voice_set == Some(definition) {
            return;
        }
        self.config_mut().mode_voice_set = Some(definition);
        let entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            let mut state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle");
            if let Some(enemy) = state.enemy.as_mut() {
                enemy.binding.mode_voice_set = Some(definition);
            }
        }
    }

    pub fn set_mode_variables(&mut self, variables: Arc<crate::script_wire::Variables>) {
        let entities: Vec<Entity> = self.actors_index().by_wire.values().copied().collect();
        for entity in entities {
            let mut state = self
                .world
                .get_mut::<BotState>(entity)
                .expect("live bot handle");
            if let Some(enemy) = state.enemy.as_mut() {
                enemy.binding.mode_variables = Arc::clone(&variables);
            }
        }
    }
    pub fn set_mode_boss_pause(&mut self, active: bool) {
        self.config_mut().mode_boss_pause = active;
        if let Some(entity) = self.actors_index().encounter_entity {
            if let Some(mut encounter) = self.world.get_mut::<EncounterComponent>(entity) {
                encounter.boss_pause = active;
            }
        }
    }
    pub fn new(bots: Vec<Bot>) -> Result<Self, CombatError> {
        let mut world = World::new();
        crate::sim_pipeline::CommandFramePipeline::init_world_resources(&mut world);
        let mut next_bot = BOT_ENTITY;
        let mut by_wire = IndexMap::with_capacity(bots.len());
        let mut entity_registry = crate::sim_ecs::EntityRegistry::new();
        for bot in bots {
            if by_wire.contains_key(&bot.entity) {
                return Err(CombatError::BotIdInUse(bot.entity));
            }
            next_bot = next_bot.max(
                bot.entity
                    .checked_add(1)
                    .ok_or(CombatError::BotIdsExhausted)?,
            );
            let wire = bot.entity;
            let entity = world.spawn(BotState::new(bot, None)).id();
            by_wire.insert(wire, entity);
            entity_registry.register(wire, entity, crate::sim_ecs::CombatActorKind::StockBot);
        }
        world.insert_resource(RoomActorsIndexResource {
            by_wire,
            entity_registry,
            next_bot,
            ..RoomActorsIndexResource::default()
        });
        world.insert_resource(RoomConfigResource::default());
        world.insert_resource(RoomSpatialStateResource::default());
        world.insert_resource(RoomEventsOutboxResource::default());
        world.insert_resource(RoomServicesResource::default());
        world.insert_resource(mine_room::MineTrackerResource::default());
        world.insert_resource(message_state::PersistentMessageRegistry::default());
        Ok(Self { world })
    }

    #[cfg(test)]
    pub fn interactive_props(&self) -> &crate::room_primitives::InteractivePropRuntime {
        &self.services().interactive_props
    }

    #[cfg(any(test, feature = "lua-mods"))]
    pub fn interactive_props_mut(&mut self) -> &mut crate::room_primitives::InteractivePropRuntime {
        &mut self.services_mut().interactive_props
    }

    #[cfg(test)]
    pub fn set_interactive_prop_floor_y(&mut self, floor_y: f64) {
        if floor_y.is_finite() {
            self.services_mut().interactive_prop_floor_y = floor_y;
        }
    }

    #[cfg(test)]
    pub fn take_prop_cues(&mut self) -> Vec<crate::room_primitives::PropCueEvent> {
        self.services_mut().interactive_props.take_emitted_cues()
    }

    pub fn pvp_objective(&self) -> Option<&crate::pvp_mode::PvpObjectiveRuntime> {
        self.services().pvp_objective.as_ref()
    }

    pub fn set_pvp_objective(
        &mut self,
        mut runtime: crate::pvp_mode::PvpObjectiveRuntime,
        custom_start: bool,
    ) {
        if custom_start {
            runtime.wait_for_assembly();
        }
        self.services_mut().pvp_hud_room_managed = custom_start;
        self.services_mut().pvp_objective = Some(runtime);
    }

    pub fn pvp_objective_mut(&mut self) -> Option<&mut crate::pvp_mode::PvpObjectiveRuntime> {
        self.services_mut().pvp_objective.as_mut()
    }

    pub fn set_payload_contacts(
        &mut self,
        base: Arc<crate::contact_world::ContactWorld>,
        route: &crate::game_content::PayloadRoute,
    ) -> io::Result<()> {
        if let Some(round) = self
            .services()
            .pvp_objective
            .as_ref()
            .and_then(crate::pvp_mode::PvpObjectiveRuntime::escort_round)
        {
            let mut contacts = crate::pvp_mode::collision::PayloadContacts::new(base, route)?;
            contacts.update(round, 0.0)?;
            self.services_mut().payload_contacts = Some(contacts);
        }
        Ok(())
    }

    pub fn set_capture_contacts(
        &mut self,
        base: Arc<orpheus_collision::contact_world::ContactWorld>,
        course: &crate::game_content::CaptureCourse,
    ) -> io::Result<()> {
        if let Some(crate::pvp_mode::PvpObjectiveRuntime::Assault(round)) =
            &self.services().pvp_objective
        {
            let mut contacts =
                crate::pvp_mode::collision::PayloadContacts::capture(base, &course.room_models)?;
            contacts.update_capture(round, 0.0)?;
            self.services_mut().payload_contacts = Some(contacts);
        }
        Ok(())
    }

    pub fn payload_contact_world(&self) -> Option<&Arc<crate::contact_world::ContactWorld>> {
        self.services()
            .payload_contacts
            .as_ref()
            .map(|contacts| contacts.world())
    }

    pub fn set_player_names(&mut self, names: HashMap<u32, String>) {
        self.actors_index_mut().player_names = names;
    }

    pub(in crate::game_combat) fn step_interactive_props_and_pvp(
        &mut self,
        tick: u32,
        now: Duration,
    ) -> Result<(), CombatError> {
        const MELEE_BUTTON_BIT: u32 = 0x0800;
        let now_secs = now.as_secs_f64();
        let mut interact_positions = Vec::new();
        let mut melee_centers = Vec::new();
        #[cfg(feature = "lua-mods")]
        let mut button_edges = Vec::new();
        let has_props = !self.services().interactive_props.props.is_empty()
            || !self.services().interactive_props.buttons.is_empty()
            || !self.actors_index().pet_entities.is_empty()
            || !self.actors_index().deployable_entities.is_empty();
        #[cfg(feature = "lua-mods")]
        let has_mods = self.services().mod_host.is_some();
        #[cfg(not(feature = "lua-mods"))]
        let has_mods = false;
        let has_workshop = self.has_workshop_program();
        let mut teleports: Vec<(BodyId, u32, Vec3, u32)> = Vec::new();
        if has_props || has_mods || has_workshop {
            let tp_candidates: Vec<(BodyId, u8, u32, Vec3)> = self
                .actors_index()
                .players_by_wire
                .values()
                .filter_map(|&entity| {
                    let state = self.world.get::<PlayerBodyState>(entity)?;
                    (state.alive()
                        && state.pending_pressed_buttons
                            & crate::room_primitives::INTERACT_BUTTON_BIT
                            != 0)
                        .then(|| {
                            (
                                state.id,
                                state.team,
                                state.frame,
                                state.mover.pose().position,
                            )
                        })
                })
                .collect();
            for (id, team, frame, pos) in tp_candidates {
                if let Some((exit, tp_owner)) = self.teleporter_exit_for(pos, team) {
                    teleports.push((id, frame, exit, tp_owner));
                }
            }
            for (id, frame, exit, tp_owner) in teleports {
                if let Some(reloc) = crate::script_init::Relocation::new(exit) {
                    if let Some(state) = self.player_body_mut(id) {
                        state.mover.queue_scripted_motion(
                            frame.saturating_add(1),
                            crate::script_init::ScriptedMotion::Teleport(reloc),
                        );
                    }
                    if tp_owner != id.entity {
                        self.award_retail_score_event(
                            tp_owner,
                            25,
                            crate::game_progression::SCORE_LABEL_PLAYER_TELEPORTED,
                            tick,
                        );
                    }
                }
            }
            let has_practice_target = self.services().practice_target_bot.is_some();
            let players: Vec<(u32, Entity)> = self
                .actors_index()
                .players_by_wire
                .iter()
                .map(|(&w, &e)| (w, e))
                .collect();
            for (wire, entity) in players {
                if let Some(mut state) = self.world.get_mut::<PlayerBodyState>(entity) {
                    let pressed = std::mem::take(&mut state.pending_pressed_buttons);
                    let released = std::mem::take(&mut state.pending_released_buttons);
                    if (pressed == 0 && released == 0) || !state.alive() {
                        continue;
                    }
                    #[cfg(feature = "lua-mods")]
                    button_edges.push((wire, pressed, released));
                    #[cfg(not(feature = "lua-mods"))]
                    let _ = wire;
                    if (has_props || has_practice_target) && pressed != 0 {
                        let pose = state.mover.pose();
                        if pressed & crate::room_primitives::INTERACT_BUTTON_BIT != 0 {
                            interact_positions.push(pose.position);
                        }
                        if pressed & MELEE_BUTTON_BIT != 0 {
                            let [fx, fy, fz] =
                                crate::game_hitscan::aim_direction(&crate::commands::Command {
                                    yaw: pose.yaw,
                                    pitch: pose.pitch,
                                    ..Default::default()
                                });
                            let eye = [
                                pose.position[0],
                                pose.position[1]
                                    + state.mover.eye_height()
                                    + f64::from(state.mover.spring_offset()),
                                pose.position[2],
                            ];
                            melee_centers.push([
                                eye[0] + fx * 1.5,
                                eye[1] + fy * 1.5,
                                eye[2] + fz * 1.5,
                            ]);
                        }
                    }
                }
            }
            if has_props {
                for center in melee_centers {
                    self.services_mut()
                        .interactive_props
                        .hit_props_in_sphere(center, 2.0, 11.0);
                }
                if !self.services().interactive_props.props.is_empty() {
                    let floor_y = self.services().interactive_prop_floor_y;
                    self.services_mut().interactive_props.step(
                        crate::game_clock::TICK_PERIOD.as_secs_f64(),
                        floor_y,
                        &[],
                    );
                }
                for pos in &interact_positions {
                    self.services_mut()
                        .interactive_props
                        .press_nearby_button(*pos, now_secs);
                }
            }
            for pos in interact_positions {
                self.try_cycle_practice_target_bot(pos, tick);
            }
            // Layer 2: Native OW1 Workshop runs strictly before Layer 3 Lua Super-Mods.
            if has_workshop {
                self.step_workshop_tick(tick);
            }
            // Layer 3: Privileged Lua 5.4 Super-Mod overlay (deterministic post-Workshop arbitration).
            #[cfg(feature = "lua-mods")]
            if has_mods {
                self.step_mod_host(&button_edges, tick, now);
            }
        }
        if let Some(mut pvp) = self.services_mut().pvp_objective.take() {
            let step_result = (|| -> Result<(), CombatError> {
                use crate::pvp_mode::PvpObjectiveRuntime;
                let previous_cart = pvp
                    .escort_round()
                    .filter(|_| self.services().payload_contacts.is_some())
                    .map(|round| round.pose());
                let mut actors = Vec::with_capacity(
                    self.actors_index().players_by_wire.len() + self.actors_index().by_wire.len(),
                );
                let mut wire_to_owner: HashMap<u32, u32> = HashMap::new();
                for (&wire, &entity) in &self.actors_index().players_by_wire {
                    if let Some(state) = self.world.get::<PlayerBodyState>(entity) {
                        wire_to_owner.insert(wire, state.owner);
                        actors.push(crate::room_primitives::ActorSample {
                            entity: wire,
                            team: state.team,
                            position: state.mover.pose().position,
                            alive: state.alive(),
                        });
                    }
                }
                for (&wire, &entity) in &self.actors_index().by_wire {
                    if let Some(state) = self.world.get::<BotState>(entity) {
                        actors.push(crate::room_primitives::ActorSample {
                            entity: wire,
                            team: state.bot.spawn.team,
                            position: state.bot.position,
                            alive: !state.bot.dead && state.vitals.death().is_none(),
                        });
                    }
                }
                // High-HP autonomous companions (e.g. Ashe's B.O.B. >= 800 HP) contest and
                // capture PvP objectives just like retail Overwatch.
                for (&wire, &entity) in &self.actors_index().pet_entities {
                    let Some(pet) = self.world.get::<deployables::RoomPet>(entity) else {
                        continue;
                    };
                    if pet.attach.is_none()
                        && pet
                            .vitals
                            .as_ref()
                            .is_some_and(|v| v.death().is_none() && v.maximum() >= 800.0)
                    {
                        actors.push(crate::room_primitives::ActorSample {
                            entity: wire,
                            team: pet.team,
                            position: pet.position,
                            alive: true,
                        });
                    }
                }
                pvp.advance(now_secs, &actors);
                let dt = crate::game_clock::TICK_PERIOD.as_secs_f64();
                let (obj_label, obj_min, obj_cd) = if pvp.payload_entity_update().is_some() {
                    (crate::game_progression::SCORE_LABEL_PAYLOAD, 25.0, 5.0)
                } else {
                    (
                        crate::game_progression::SCORE_LABEL_CAPTURE_POINT,
                        25.0,
                        2.5,
                    )
                };
                if let PvpObjectiveRuntime::Control(round) = &pvp {
                    for actor in actors.iter().filter(|actor| {
                        actor.alive && round.in_healing_room(actor.team, actor.position)
                    }) {
                        let Some(&entity) = self.actors_index().players_by_wire.get(&actor.entity)
                        else {
                            continue;
                        };
                        let health_component = self
                            .world
                            .get_mut::<PlayerBodyState>(entity)
                            .and_then(|mut state| {
                                (state.heal(400.0 * dt) > 0.0)
                                    .then(|| state.take_health_update())
                                    .flatten()
                            });
                        // The room's native heal is environmental and does not generate player credit.
                        if let Some(component) = health_component {
                            self.events_mut().scripted_health.push(EntityUpdate {
                                entity: actor.entity,
                                operation: Some(crate::world::Operation::Update(vec![component])),
                                ..Default::default()
                            });
                        }
                    }
                }
                for wire in pvp.objective_occupants(&actors) {
                    if let Some(&owner) = wire_to_owner.get(&wire) {
                        self.services_mut().scoreboard.record_objective_progress(
                            owner, dt, obj_label, obj_min, obj_cd, now_secs,
                        );
                    }
                }
                if !self.services().pvp_completion_emitted {
                    if let Some(winner) = pvp.winner() {
                        self.services_mut().pvp_completion_emitted = true;
                        self.services_mut().pending_match_winner = Some(winner);
                    }
                }
                // Replicate live payload movement pose whenever the cart moves >= 1cm.
                let authored_payload = pvp
                    .escort_round()
                    .is_some_and(|round| round.payload_origin.is_some());
                if !authored_payload {
                    if let Some((pos, update)) = pvp.payload_entity_update() {
                        let moved = self.services().last_pvp_payload_pos.is_none_or(|prev| {
                            (pos[0] - prev[0])
                                .hypot(pos[1] - prev[1])
                                .hypot(pos[2] - prev[2])
                                >= 0.01
                        });
                        if moved {
                            self.services_mut().last_pvp_payload_pos = Some(pos);
                            self.events_mut().scripted_health.push(update);
                        }
                    }
                }
                // Replicate live GAME_MODE_ENTITY HUD countdown, phase & TAB match timer whenever state changes.
                let hud_key = pvp.hud_state_key(now_secs);
                let elapsed_sec = now_secs.max(0.0).floor() as u32;
                if !self.services().pvp_hud_room_managed
                    && !authored_payload
                    && (self.services().last_pvp_hud_key != Some(hud_key)
                        || self.services().last_mode_clock_second != Some(elapsed_sec))
                {
                    self.services_mut().last_pvp_hud_key = Some(hud_key);
                    self.services_mut().last_mode_clock_second = Some(elapsed_sec);
                    let script_graphs = self
                        .config()
                        .script_graphs
                        .as_ref()
                        .map(|(g, m)| (Arc::clone(g), *m));
                    if let Some((graphs, mode_guid)) = script_graphs {
                        let mut vars = crate::script_wire::Variables::new();
                        if let Some(authored) = graphs.mode_variables(mode_guid) {
                            for (&id, &value) in authored {
                                vars.insert(id, crate::script_wire::Value::from(value));
                            }
                        }
                        for (id, value) in pvp.hud_variables(now_secs) {
                            vars.insert(id, value);
                        }
                        vars.insert(
                            crate::match_scene::MATCH_ELAPSED_VAR,
                            crate::script_wire::Value::Float(f64::from(elapsed_sec)),
                        );
                        if let Ok(payload) = crate::match_scene::mode_presentation_for_mode(
                            &graphs,
                            mode_guid,
                            Some(pvp.phase()),
                            &vars,
                            None,
                        ) {
                            if let Ok(chunk) = crate::script_wire::chunk(&payload, 0, 1) {
                                self.events_mut().scripted_health.push(EntityUpdate {
                                    entity: crate::world::GAME_MODE_ENTITY,
                                    chunk: Some(chunk),
                                    ..EntityUpdate::default()
                                });
                            }
                        }
                    }
                }
                if let Some(mut contacts) = self.services_mut().payload_contacts.take() {
                    let contacts_result = (|| -> Result<(), CombatError> {
                        use crate::room_primitives::RiderCarry;
                        let mut riders = Vec::new();
                        if let (Some(previous_pose), Some(round)) =
                            (previous_cart, pvp.escort_round())
                        {
                            let pose = round.pose();
                            if pose != previous_pose {
                                for &entity in self.actors_index().players_by_wire.values() {
                                    if let Some(player) = self.world.get::<PlayerBodyState>(entity)
                                    {
                                        let feet = player.mover.pose();
                                        let category = crate::scene_assets::mover_category_for_team(
                                            false,
                                            player.team,
                                        );
                                        if player.alive()
                                            && feet.velocity[1] <= 0.1
                                            && contacts.supported_by_cart(feet.position, category)
                                        {
                                            let local = RiderCarry::local_anchor(
                                                previous_pose,
                                                feet.position,
                                            );
                                            let next = RiderCarry::world_target(pose, local);
                                            riders.push((
                                                entity,
                                                std::array::from_fn(|axis| {
                                                    next[axis] - feet.position[axis]
                                                }),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        let changed = match &pvp {
                            PvpObjectiveRuntime::Escort(round) => contacts.update(round, now_secs),
                            PvpObjectiveRuntime::Hybrid(round) => {
                                contacts.update(&round.escort, now_secs)
                            }
                            PvpObjectiveRuntime::Assault(round) => {
                                contacts.update_capture(round, now_secs)
                            }
                            PvpObjectiveRuntime::Control(round) => {
                                contacts.update_control(round, now_secs)
                            }
                        }
                        .map_err(CombatError::ObjectiveContacts)?;
                        if changed {
                            let mut riders: HashMap<_, _> = riders.into_iter().collect();
                            let player_entities: Vec<Entity> = self
                                .actors_index()
                                .players_by_wire
                                .values()
                                .copied()
                                .collect();
                            for entity in player_entities {
                                if let Some(mut player) =
                                    self.world.get_mut::<PlayerBodyState>(entity)
                                {
                                    player
                                        .mover
                                        .set_room_contacts(
                                            Arc::clone(contacts.world()),
                                            riders.remove(&entity),
                                            dt,
                                        )
                                        .map_err(|error| {
                                            CombatError::ObjectiveContacts(io::Error::other(error))
                                        })?;
                                }
                            }
                        }
                        Ok(())
                    })();
                    self.services_mut().payload_contacts = Some(contacts);
                    contacts_result?;
                }
                Ok(())
            })();
            self.services_mut().pvp_objective = Some(pvp);
            step_result?;
        } else if self.actors_index().encounter_entity.is_none()
            && !self.actors_index().players_by_wire.is_empty()
        {
            // Replicate live TAB match elapsed time (var 2499) once per second for non-PvP modes
            // while keeping the authored mode graph + 06DF scoreboard state active.
            let elapsed_sec = now_secs.max(0.0).floor() as u32;
            if elapsed_sec > 0 && self.services().last_mode_clock_second != Some(elapsed_sec) {
                self.services_mut().last_mode_clock_second = Some(elapsed_sec);
                let script_graphs = self
                    .config()
                    .script_graphs
                    .as_ref()
                    .map(|(g, m)| (Arc::clone(g), *m));
                if let Some((graphs, mode_guid)) = script_graphs {
                    let mut vars = crate::script_wire::Variables::new();
                    if let Some(authored) = graphs.mode_variables(mode_guid) {
                        for (&id, &value) in authored {
                            vars.insert(id, crate::script_wire::Value::from(value));
                        }
                    }
                    vars.insert(
                        crate::match_scene::MATCH_ELAPSED_VAR,
                        crate::script_wire::Value::Float(f64::from(elapsed_sec)),
                    );
                    if let Ok(payload) = crate::match_scene::mode_presentation_for_mode(
                        &graphs, mode_guid, None, &vars, None,
                    ) {
                        if let Ok(chunk) = crate::script_wire::chunk(&payload, 0, 1) {
                            self.events_mut().scripted_health.push(EntityUpdate {
                                entity: crate::world::GAME_MODE_ENTITY,
                                chunk: Some(chunk),
                                ..EntityUpdate::default()
                            });
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn take_match_winner(&mut self) -> Option<u8> {
        self.services_mut().pending_match_winner.take()
    }

    pub fn record_completed_career_matches(&mut self, winner: u8, mode_name: &str, now_secs: f64) {
        let Some((catalog, mode)) = self
            .config()
            .stats_catalog
            .as_ref()
            .map(|(c, m)| (Arc::clone(c), *m))
        else {
            return;
        };
        let participants: Vec<(u32, u8)> = self
            .actors_index()
            .players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .map(|state| (state.owner, state.team))
            .collect();
        for (owner, team) in participants {
            let won = team == winner;
            if let Some(rec) = self
                .services()
                .scoreboard
                .build_career_record(&catalog, mode, mode_name, owner, won, false, now_secs)
            {
                self.services_mut().scoreboard.mark_career_flushed(owner);
                self.events_mut()
                    .completed_career_records
                    .push((owner, rec));
            }
        }
    }

    /// Flush a leaving player's partial per-hero time & combat stats (e.g. mid-match leave
    /// or Practice Range exit) without double-counting completed matches.
    pub fn flush_leaving_player_career(&mut self, owner: u32, mode_name: &str, now_secs: f64) {
        let mode = self
            .config()
            .stats_catalog
            .as_ref()
            .map_or(0, |(_, mode)| *mode);
        if let Some(rec) = self
            .services_mut()
            .scoreboard
            .build_leave_career_record(mode, mode_name, owner, now_secs)
        {
            self.events_mut()
                .completed_career_records
                .push((owner, rec));
        }
    }
}
