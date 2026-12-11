use super::*;

impl WorldDelivery {
    pub fn present_bot_controllers(&mut self, scene: &PreparedScene) -> io::Result<()> {
        if !self.world_started() {
            return Ok(());
        }
        for bot in scene.simulation().seated_bots() {
            let Some(&state) = self.bot_controllers.get(&bot.controller) else {
                self.bot_controllers
                    .insert(bot.controller, BotControllerState::default());
                self.push(Record {
                    update: bot_controller_create(bot.controller, bot.slot, bot.team)?,
                    delivery: Delivery::BotControllerCreate,
                });
                continue;
            };
            if state.created
                && self.created.contains(&bot.body)
                && self.tracks_current_bot(bot.body)
                && state.possessed != Some(bot.body)
            {
                if let Some(entry) = self.bot_controllers.get_mut(&bot.controller) {
                    entry.possessed = Some(bot.body);
                }
                self.push(Record {
                    update: bot_controller_possession(bot.controller, bot.body, bot.hero),
                    delivery: Delivery::BotPossession { body: bot.body },
                });
            }
        }
        Ok(())
    }

    pub(in crate::game_replication) fn present_scene_script(
        &mut self,
        projection: crate::script_snapshot_wire::SceneProjection<'_>,
    ) -> io::Result<()> {
        self.present_scene_script_with_dead(projection, false, None)
    }

    pub(in crate::game_replication) fn present_scene_script_with_dead(
        &mut self,
        projection: crate::script_snapshot_wire::SceneProjection<'_>,
        bot_dead: bool,
        selected: Option<&[u16]>,
    ) -> io::Result<()> {
        let entity = projection.snapshot.entity;
        if self.gate != Some(entity)
            && self.bots.get(&entity) != Some(&BotLifetime::Live)
            && !self
                .remote_players
                .get(&entity)
                .is_some_and(|&(_, life)| life == BotLifetime::Live)
        {
            return Ok(());
        }
        let bot = self.bots.contains_key(&entity);
        let controller_ready = !self
            .bot_controllers
            .values()
            .any(|state| state.possessed == Some(entity))
            || self
                .bot_controllers
                .values()
                .any(|state| state.possessed_acked == Some(entity));
        let can_introduce = self.mode_ready() && !bot_dead && controller_ready;
        let stream = self
            .scene_views
            .entry(entity)
            .or_insert_with(|| BodyStream::new(entity));
        if self.created.contains(&entity) {
            stream.create_arrived();
        }
        let pending: Vec<_> = stream
            .pending()
            .map(|(last, snapshot, _)| (last, snapshot.has_practice_nameplate()))
            .collect();
        if !pending.is_empty() {
            let allow_pipeline =
                bot_dead && stream.base().is_some() && pending.iter().all(|&(_, has_np)| has_np);
            if !allow_pipeline {
                return Ok(());
            }
            for (last, _) in pending {
                if stream.discard_unsent(last) {
                    self.queued.retain(|record| {
                        record.update.entity != entity
                            || !matches!(record.delivery, Delivery::SceneScript { last: queued } if queued == last)
                    });
                }
            }
        }
        let encoder = projection.encoder;
        let revision = projection.snapshot.revision;
        let can_cache_clean = !projection.snapshot.has_time_sensitive_projection()
            && (!bot || !self.observed_projectiles.has_active_volleys_for(entity));
        if can_cache_clean && stream.observer_matches_clean(revision, bot_dead, can_introduce) {
            return Ok(());
        }
        let chunk = if let Some((_, base)) = stream.base() {
            let mut snapshot = match selected {
                Some(ids) => encoder.scene_instances(projection.snapshot, ids, Some(base)),
                None => encoder.project_next(projection.snapshot, base),
            }
            .map_err(invalid)?;
            if bot {
                snapshot.stage_practice_nameplates((!bot_dead).then_some(base), can_introduce);
            }
            self.observed_projectiles.retain_volleys(&mut snapshot);
            snapshot.map_entity_references(|id| self.projectile_references.resolve(id));
            let delta = encoder
                .queue_delta(stream, &snapshot, DeltaKind::Observer { resend: true }, 16)
                .map_err(invalid)?;
            if delta.is_none() && can_cache_clean {
                stream.mark_observer_clean(revision, bot_dead, can_introduce);
            }
            delta
        } else {
            let mut snapshot = match selected {
                Some(ids) => encoder.scene_instances(projection.snapshot, ids, None),
                None => encoder.project(projection.snapshot, View::Observer),
            }
            .map_err(invalid)?;
            if bot {
                snapshot.stage_practice_nameplates(None, false);
            }
            self.observed_projectiles.retain_volleys(&mut snapshot);
            snapshot.map_entity_references(|id| self.projectile_references.resolve(id));
            Some(encoder.queue_full(stream, &snapshot).map_err(invalid)?)
        };
        if let Some(chunk) = chunk {
            ensure_script_chunk_fits(
                &chunk.update,
                "scene script chunk exceeds the datagram budget",
            )?;
            if bot && bot_dead {
                self.retiring_nameplate_chunks.insert((entity, chunk.last));
            }
            #[cfg(feature = "inspector")]
            if crate::owner_trace::playtest_enabled() {
                let graphs: Vec<_> = projection
                    .snapshot
                    .instances
                    .values()
                    .take(32)
                    .map(|v| v.graph)
                    .collect();
                crate::owner_trace::playtest(format_args!(
                    "scene-script event=queued owner={:08x} entity={entity:08x} last={} revision={revision} graphs={graphs:?} selected={selected:?}",
                    self.owner, chunk.last
                ));
            }
            self.push(Record {
                update: chunk.update,
                delivery: Delivery::SceneScript { last: chunk.last },
            });
        }
        Ok(())
    }

    pub fn queue_encounter_presentation(&mut self, scene: &PreparedScene) -> io::Result<()> {
        if !self.mode_ready() || self.mode.data_in_flight() {
            return Ok(());
        }
        let sim = scene.simulation();
        // Phase/signal states on `0x0C8C` (including `0x06AF` which hides player
        // ability/portrait HUD on match end, `0x06C4`, `0x06F9`, `0x069D`) must
        // replicate promptly and NEVER be blocked by `encounter_outcome_queued`.
        if self.encounter_notifications.is_some() || sim.encounter_ended() {
            if let Some((next_phases, payload)) =
                sim.encounter_phase_wire(&self.encounter_phases)?
            {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.encounter_phases = next_phases;
                return Ok(());
            }
        }
        // Retail order: Outcome (`0x08F9`/`0x08FA` + Component 114 `winner`) and
        // Result Summary (`0x0CC7`) arrive BEFORE Phase 5 (`0x0695`) starts the
        // post-match screen sequence (`0x180A`).
        if !self.encounter_outcome_queued {
            if let Some(stamp) = self.mode.latest_data().checked_add(1) {
                if let Some(payload) = sim.encounter_outcome_wire(stamp)? {
                    let mut chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                    if let Some(result) = sim.encounter_match_result() {
                        chunk.update.operation = Some(Operation::Update(vec![result]));
                    }
                    self.push(Record::script(chunk, false));
                    self.encounter_outcome_queued = true;
                    return Ok(());
                }
            }
        }
        if !self.encounter_result_queued {
            if let Some(payload) = sim.encounter_result_wire()? {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.encounter_result_queued = true;
                return Ok(());
            }
        }
        if !self.encounter_post_match_queued {
            if let Some(payload) = sim.encounter_post_match_wire()? {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.encounter_post_match_queued = true;
                return Ok(());
            }
        }
        if self.encounter_post_match_queued {
            if let Some((snapshot, payload)) =
                sim.encounter_screen_delta(self.encounter_screens.as_ref())?
            {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.encounter_screens = Some(snapshot);
                return Ok(());
            }
        }
        if self.encounter_result_queued || self.encounter_outcome_queued {
            return Ok(());
        }
        let countdown = sim
            .encounter_countdown()
            .filter(|value| self.countdown.as_ref() != Some(value));
        // Both projections can change every tick because they read the clock.
        // Alternate when both are pending so either leaves room for the other.
        if !self.encounter_post_match_queued
            && (self.encounter_notification_turn || countdown.is_none())
        {
            if let Some((snapshot, payload)) =
                sim.encounter_notification_delta(self.encounter_notifications.as_ref())?
            {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.encounter_notifications = Some(snapshot);
                self.encounter_notification_turn = false;
                return Ok(());
            }
        }
        if let Some(countdown) = countdown {
            if let Some(payload) = sim.encounter_countdown_wire(&countdown)? {
                let chunk = self.mode.reliable_delta(&payload).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.countdown = Some(countdown);
                self.encounter_notification_turn = true;
            }
        }
        Ok(())
    }

    pub fn encounter_screens_delivered(&self) -> bool {
        // After cleanup the manager is the only instance in this projection.
        self.encounter_screens
            .as_ref()
            .is_some_and(|screens| screens.instance_count() == 1)
            && !self.mode.data_in_flight()
    }

    pub(in crate::game_replication) fn can_handle_game_message(&self) -> bool {
        self.started.is_some()
            && self.controller.latest_data() != 0
            && self.created.contains(&self.owner)
            && !self.team_updates.contains_key(&self.owner)
    }

    pub(in crate::game_replication) fn defer_hero_pick(
        &mut self,
        heroes: &crate::game_heroes::HeroCatalog,
        received: Duration,
        message: Message,
    ) {
        if !self.world_started() || self.viewer_team == crate::room_primitives::SPECTATOR_TEAM {
            return;
        }
        let Some(request) =
            ClientGameMessage::read(&message).filter(|msg| msg.entity == self.owner)
        else {
            return;
        };
        match request.hero_select(heroes) {
            Some(HeroSelectRequest::Pick(Some(_))) => {
                self.deferred_hero_pick = Some((received, message));
            }
            Some(HeroSelectRequest::ReopenAssembly) => self.deferred_hero_pick = None,
            _ => {}
        }
    }

    pub(in crate::game_replication) fn queue_deferred_hero_pick(&mut self, tick: u32) {
        if let Some((received, message)) = self.deferred_hero_pick.take() {
            self.input.push(InputWork::Message {
                message,
                tick,
                received,
            });
        }
    }

    pub(in crate::game_replication) fn game_message(
        &mut self,
        scene: &mut PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        now: Duration,
        quanta: u32,
        message: &Message,
    ) -> io::Result<()> {
        if !self.can_handle_game_message() {
            self.defer_hero_pick(scene.heroes(), now, message.clone());
            return Ok(());
        }
        if viewer.team == crate::room_primitives::SPECTATOR_TEAM {
            return Ok(());
        }
        let Some(message) = ClientGameMessage::read(message) else {
            return Ok(());
        };
        if message.entity != self.owner
            && !self
                .body
                .is_some_and(|body| body.id.entity == message.entity)
        {
            return Ok(());
        }
        enum HeroSelectAction {
            Pick(Hero),
            ReopenAssembly,
            OpenOrClose(Option<bool>),
            TargetHero { hero: Option<Hero>, confirmed: bool },
            OpenTargetHero,
            CloseTargetHero,
        }
        let action = match message.hero_select(scene.heroes()) {
            Some(HeroSelectRequest::Pick(Some(hero))) => Some(HeroSelectAction::Pick(hero.clone())),
            Some(HeroSelectRequest::ReopenAssembly) => Some(HeroSelectAction::ReopenAssembly),
            Some(HeroSelectRequest::OpenOrClose(wanted)) => {
                Some(HeroSelectAction::OpenOrClose(wanted))
            }
            Some(HeroSelectRequest::TargetHero { hero, confirmed }) => {
                Some(HeroSelectAction::TargetHero {
                    hero: hero.cloned(),
                    confirmed,
                })
            }
            Some(HeroSelectRequest::OpenTargetHero) => Some(HeroSelectAction::OpenTargetHero),
            Some(HeroSelectRequest::CloseTargetHero) => Some(HeroSelectAction::CloseTargetHero),
            _ => None,
        };
        match action {
            Some(HeroSelectAction::Pick(hero)) if message.entity == self.owner => {
                if viewer
                    .card
                    .role
                    .is_some_and(|role| role != 0 && hero.role_number() != u8::try_from(role).ok())
                {
                    return Ok(());
                }
                let assembling = scene.selected_phase() == Some(MatchPhase::Assemble);
                if scene.holds_assembly_spawn(viewer.team) {
                    self.assembly_choice = Some(hero.guid);
                    self.assembly_confirmed = assembling;
                    return self.queue_controller(scene, tick, true, Some(hero.guid));
                }
                if assembling && scene.has_objective_presenter() {
                    self.assembly_choice = Some(hero.guid);
                    self.assembly_confirmed = true;
                } else {
                    self.assembly_choice = None;
                    self.assembly_confirmed = false;
                }
                let skin = viewer
                    .card
                    .skins
                    .get(&hero.guid)
                    .copied()
                    .unwrap_or_default();
                if self.body.is_some_and(|body| {
                    (body.hero, body.skin) == (hero.guid, skin)
                        && !scene
                            .simulation()
                            .player_body(body.id)
                            .is_some_and(PlayerBodyState::needs_runtime_restart)
                }) {
                    self.queue_controller(scene, tick, self.assembly_confirmed, Some(hero.guid))?;
                } else if let Some(entity) = self.next_body(now) {
                    let transition = if self.body.is_some_and(|body| body.hero == hero.guid) {
                        BodyTransition::SkinRefresh
                    } else {
                        BodyTransition::Create
                    };
                    self.switch_at(
                        scene,
                        viewer,
                        tick,
                        quanta,
                        entity,
                        (&hero, skin),
                        None,
                        transition,
                    )?;
                }
            }
            Some(HeroSelectAction::ReopenAssembly)
                if self.assembly_confirmed
                    && scene.selected_phase() == Some(MatchPhase::Assemble) =>
            {
                self.assembly_confirmed = false;
                self.queue_controller(
                    scene,
                    tick,
                    true,
                    self.assembly_choice.or(self.body.map(|body| body.hero)),
                )?;
            }
            Some(HeroSelectAction::OpenOrClose(wanted)) if message.entity == self.owner => {
                if self.near_practice_console(scene) {
                    // The console swaps the training partner, never the
                    // player's own hero: keep (or put) the own picker closed.
                    if wanted != Some(false) {
                        scene.simulation_mut().cycle_practice_target_hero(tick);
                    }
                    let hero = self.assembly_choice.or(self.body.map(|body| body.hero));
                    self.queue_controller(scene, tick, false, hero)?;
                    return Ok(());
                }
                let in_spawn_room = self
                    .body
                    .is_some_and(|body| scene.player_in_spawn_room(body.id.entity));
                let open = self.body.is_none()
                    || self.assembly_confirmed
                    || scene.holds_assembly_spawn(viewer.team)
                    || if scene.map().map_guid == crate::game_content::PRACTICE_RANGE_MAP {
                        in_spawn_room && wanted.unwrap_or(!self.select_open)
                    } else {
                        wanted.unwrap_or(!self.select_open)
                    };
                let hero = self.assembly_choice.or(self.body.map(|body| body.hero));
                self.queue_controller(scene, tick, open, hero)?;
            }
            Some(HeroSelectAction::OpenTargetHero) if self.near_practice_console(scene) => {
                self.practice_target_picker_open = true;
            }
            Some(HeroSelectAction::CloseTargetHero) => {
                self.practice_target_picker_open = false;
            }
            Some(HeroSelectAction::TargetHero { hero, confirmed }) => {
                self.practice_target_picker_open = false;
                if confirmed {
                    if let Some(hero) = hero {
                        scene
                            .simulation_mut()
                            .set_practice_target_hero(hero.guid, tick);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn advance_assembly_selection(
        &mut self,
        scene: &mut PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        quanta: u32,
        now: Duration,
    ) -> io::Result<()> {
        let Some(guid) = self.assembly_choice else {
            return Ok(());
        };
        if scene.selected_phase() == Some(MatchPhase::Assemble)
            || self.custom_mode_view.is_none_or(|(phase, _)| {
                matches!(phase, MatchPhase::Waiting | MatchPhase::Assemble)
            })
            || self.mode.data_in_flight()
        {
            return Ok(());
        }
        if self.body.is_some_and(|body| body.hero == guid) {
            self.assembly_choice = None;
            self.assembly_confirmed = false;
            return Ok(());
        }
        let Some(entity) = self.next_body(now) else {
            return Ok(());
        };
        let Some(hero) = scene.heroes().get(guid).cloned() else {
            return Ok(());
        };
        let skin = viewer.card.skins.get(&guid).copied().unwrap_or_default();
        self.assembly_choice = None;
        self.assembly_confirmed = false;
        self.switch(scene, viewer, tick, quanta, entity, (&hero, skin))
    }

    pub fn command_ack(&self, tick: u32) -> u32 {
        self.input.processed.unwrap_or_else(|| {
            self.input
                .first_admitted
                .map_or(tick, |frame| tick.min(frame.saturating_sub(1)))
        })
    }

    pub fn queue_game_message(&mut self, tick: u32, received: Duration, message: Message) {
        if let Some(report) = ClientGameMessage::read(&message).and_then(ClientWheelUse::read) {
            if let Some(body) = self
                .active_body_id()
                .filter(|&id| id.entity == report.entity && self.owner_body_ready(id))
            {
                self.input.push(InputWork::WheelUse { body, report });
            }
            return;
        }
        if self.can_handle_game_message() {
            self.queue_deferred_hero_pick(tick);
            self.input.push(InputWork::Message {
                message,
                tick,
                received,
            });
        }
    }

    pub fn queue_game_message_with_heroes(
        &mut self,
        heroes: &crate::game_heroes::HeroCatalog,
        tick: u32,
        received: Duration,
        message: Message,
    ) {
        if let Some(report) = ClientGameMessage::read(&message).and_then(ClientWheelUse::read) {
            if let Some(body) = self
                .active_body_id()
                .filter(|&id| id.entity == report.entity && self.owner_body_ready(id))
            {
                self.input.push(InputWork::WheelUse { body, report });
            }
            return;
        }
        if self.can_handle_game_message() {
            self.queue_deferred_hero_pick(tick);
            self.input.push(InputWork::Message {
                message,
                tick,
                received,
            });
        } else {
            self.defer_hero_pick(heroes, received, message);
        }
    }

    pub fn queue_wheel_action(
        &mut self,
        simulation: &RoomSimulation,
        message: &Message,
        command_frame: Option<u32>,
    ) {
        let Some(body) = self
            .active_body_id()
            .filter(|&id| self.owner_body_ready(id))
        else {
            return;
        };
        if !simulation
            .player_body(body)
            .filter(|state| state.owner == self.owner && state.alive())
            .and_then(|state| state.runtime.as_deref())
            .is_some_and(OwnerBodyRuntime::wheel_actions_available)
        {
            return;
        }
        if let Some(action) = ClientWheelAction::read(message) {
            if let Some(target) = action.target() {
                if target == body.entity || !simulation.tracks_living_actor(target) {
                    return;
                }
            }
            self.input.push(InputWork::WheelAction {
                body,
                action,
                command_frame,
            });
        }
    }

    pub fn queue_skin(&mut self, hero: u64, tick: u32, received: Duration) {
        if self.can_handle_game_message() {
            self.input.push(InputWork::Skin {
                hero,
                tick,
                received,
            });
        }
    }

    pub(in crate::game_replication) fn apply_skin(
        &mut self,
        scene: &mut PreparedScene,
        viewer: &PlayerAppearance<'_>,
        hero: u64,
        tick: u32,
        now: Duration,
        quanta: u32,
    ) -> io::Result<()> {
        let Some(body) = self.body.filter(|body| body.hero == hero) else {
            return Ok(());
        };
        let Some(&skin) = viewer
            .card
            .skins
            .get(&hero)
            .filter(|&&skin| skin != body.skin)
        else {
            return Ok(());
        };
        if let Some(entity) = self.next_body(now) {
            let hero =
                scene.heroes().get(hero).cloned().ok_or_else(|| {
                    invalid("active player hero is absent from the scene catalog")
                })?;
            self.switch_at(
                scene,
                viewer,
                tick,
                quanta,
                entity,
                (&hero, skin),
                None,
                BodyTransition::SkinRefresh,
            )?;
        }
        Ok(())
    }

    pub fn queue_commands(&mut self, tick: u32, commands: &[Command]) {
        if self.started.is_some() {
            self.input
                .commands(tick, commands, self.body_script.as_ref().map(|s| s.frame));
        }
    }

    pub fn has_input_work(&self) -> bool {
        !self.input.work.is_empty()
    }

    pub fn combat_body_active(&self) -> bool {
        self.body_script.is_some()
    }

    pub fn take_hitscan(
        &self,
        simulation: &mut RoomSimulation,
    ) -> Vec<(PosedHitscan, crate::game_hitscan::HitTargetPolicy)> {
        let Some(id) = self.active_body_id() else {
            return Vec::new();
        };
        simulation.take_player_hitscan(id)
    }

    pub fn advance_fields(
        &mut self,
        simulation: &mut RoomSimulation,
        tick: u32,
    ) -> io::Result<Option<(BodyId, Vec<HealingPulse>)>> {
        let Some(id) = self
            .body_script
            .as_ref()
            .filter(|script| script.projectiles.is_some())
            .map(|script| script.id)
        else {
            return Ok(None);
        };
        let Some((pulses, expired_tokens)) = simulation.advance_player_fields(id, tick) else {
            return Ok(None);
        };
        let Some(projectiles) = self
            .body_script
            .as_mut()
            .and_then(|script| script.projectiles.as_mut())
        else {
            return Ok(None);
        };
        let mut deliveries = Vec::new();
        for token in expired_tokens {
            projectiles.cancel(token, &mut deliveries);
        }
        self.queue_projectiles(id, deliveries)?;
        Ok((!pulses.is_empty()).then_some((id, pulses)))
    }

    /// Reconcile the deployed Venom Mines for this viewer: every live actor
    /// this connection has not been shown yet gets the accepted create — the
    /// landing position rides the movement block (channel 4), the create
    /// carries no components, and the team tag follows as the comp-26
    /// update — and every seen actor that left the room is destroyed, like
    /// the reference lane's per-viewer delivery pass.
    pub fn sync_mines(&mut self, simulation: &RoomSimulation) -> io::Result<()> {
        if !self.can_handle_game_message() {
            return Ok(());
        }
        let mut live = Vec::new();
        for mine in simulation.live_mines() {
            live.push(mine.entity);
            if self.mine_seen.contains_key(&mine.entity) {
                continue;
            }
            let entity = if let Some(&(token, wire)) = self.mine_owner_handoffs.get(&mine.entity) {
                let active = self
                    .body_script
                    .as_ref()
                    .and_then(|body| body.projectiles.as_ref())
                    .is_some_and(|tracker| tracker.contains(token));
                if active || self.projectile_destroys.contains_key(&wire) {
                    continue;
                }
                wire
            } else if let Some(&(batch, wire)) = self.mine_observer_handoffs.get(&mine.entity) {
                if self.observed_projectiles.contains(batch) {
                    continue;
                }
                wire
            } else {
                mine.entity
            };
            let team = crate::match_scene::team_bit(mine.team)
                .map_err(|error| invalid(error.to_string()))?;
            let mut create = Create::new(mine.definition, Vec::new());
            create.skin = mine.skin;
            create.position = mine.position.map(|axis| axis as f32);
            let (yaw, body_pitch) = crate::game_combat::mine_room::surface_angles(mine.normal);
            create.movement = Some(Movement {
                position: mine.position,
                yaw,
                body_pitch,
                ..Movement::default()
            });
            self.push(Record {
                update: EntityUpdate {
                    entity,
                    operation: Some(Operation::Create(Box::new(create))),
                    ..EntityUpdate::default()
                },
                delivery: Delivery::MineActor,
            });
            self.push(Record {
                update: EntityUpdate {
                    entity,
                    operation: Some(Operation::Update(vec![WorldComponent {
                        index: 26,
                        fields: vec![Some(crate::world::ComponentValue::Id(team))],
                    }])),
                    ..EntityUpdate::default()
                },
                delivery: Delivery::MineActor,
            });
            self.mine_seen.insert(mine.entity, entity);
        }
        let gone = self
            .mine_seen
            .keys()
            .copied()
            .filter(|entity| !live.contains(entity))
            .collect::<Vec<_>>();
        for entity in gone {
            let entity = self.mine_seen.remove(&entity).expect("seen mine");
            self.push(Record {
                update: EntityUpdate {
                    entity,
                    operation: Some(Operation::Destroy),
                    ..EntityUpdate::default()
                },
                delivery: Delivery::MineActor,
            });
        }
        self.mine_owner_handoffs
            .retain(|actor, _| live.contains(actor));
        self.mine_observer_handoffs
            .retain(|actor, _| live.contains(actor));
        Ok(())
    }

    pub(in crate::game_replication) fn retire_biotic_views(
        &mut self,
        keep: impl Fn(&BioticView) -> bool,
    ) {
        for (&entity, view) in &mut self.biotic_views {
            if !view.retiring && !keep(view) {
                view.retiring = true;
                self.queued.push(Arc::new(Record {
                    update: EntityUpdate {
                        entity,
                        operation: Some(Operation::Destroy),
                        ..EntityUpdate::default()
                    },
                    delivery: Delivery::BioticDestroy,
                }));
            }
        }
    }

    pub fn advance_biotic_views(
        &mut self,
        simulation: &RoomSimulation,
        tick: u32,
    ) -> io::Result<()> {
        let Some((body, script)) = self.body.zip(self.body_script.as_ref()) else {
            return Ok(());
        };
        let Some(projectiles) = &script.projectiles else {
            return Ok(());
        };
        let Some(state) = simulation.player_body(script.id) else {
            return Ok(());
        };
        if state.fields.is_empty() && self.biotic_views.is_empty() {
            return Ok(());
        }
        let mut active = Vec::new();
        for (token, field) in &state.fields {
            if let Some(faded) = field.presentation(tick) {
                active.extend(
                    projectiles
                        .confirmed_entities(*token)
                        .map(|parent| (*token, parent, faded)),
                );
            }
        }
        // Retire the attached child before allowing its predicted parent to be destroyed.
        self.retire_biotic_views(|view| {
            active
                .iter()
                .any(|&(token, parent, _)| token == view.token && parent == view.parent)
        });
        for (token, parent, faded) in active {
            let existing = self
                .biotic_views
                .iter_mut()
                .find(|(_, view)| view.token == token && view.parent == parent);
            if let Some((_, view)) = existing {
                if view.created && !view.retiring && view.faded != Some(faded) {
                    let Some(runtime) = &state.runtime else {
                        return Ok(());
                    };
                    let payload = runtime
                        .encoder()
                        .biotic_field_frame(faded)
                        .map_err(invalid)?;
                    let chunk = view.stream.full(&payload).map_err(invalid)?;
                    view.faded = Some(faded);
                    self.push(Record {
                        update: chunk.update,
                        delivery: Delivery::BioticFrame { last: chunk.last },
                    });
                }
                continue;
            }
            if self.next_biotic_view == END_BIOTIC_VIEW {
                continue;
            }
            let entity = self.next_biotic_view;
            self.next_biotic_view += 1;
            let mut create = Create::new(BIOTIC_FIELD_ENTITY, Vec::new());
            create.skin.guid = body.skin.guid;
            create.movement_parent = Some(parent);
            create.movement = Some(Movement {
                flags: KEEP_MOVEMENT_ROTATION,
                ..Movement::default()
            });
            self.biotic_views.insert(
                entity,
                BioticView {
                    token,
                    parent,
                    created: false,
                    faded: None,
                    retiring: false,
                    stream: Stream::new(entity),
                },
            );
            self.push(Record {
                update: EntityUpdate {
                    entity,
                    operation: Some(Operation::Create(Box::new(create))),
                    ..EntityUpdate::default()
                },
                delivery: Delivery::BioticCreate,
            });
        }
        self.remove_stale();
        Ok(())
    }

    pub fn take_projectile_launches(
        &self,
        simulation: &mut RoomSimulation,
    ) -> Option<(BodyId, Vec<AdmittedFlight>)> {
        let script = self.body_script.as_ref()?;
        let launches = simulation.take_player_projectile_launches(script.id)?;
        Some((script.id, launches))
    }

    pub fn finish_projectiles(
        &mut self,
        id: BodyId,
        tick: u32,
        outcomes: Vec<FlightOutcome>,
    ) -> io::Result<()> {
        let Some(projectiles) = self
            .body_script
            .as_mut()
            .filter(|script| script.id == id)
            .and_then(|script| script.projectiles.as_mut())
        else {
            return Ok(());
        };
        let mut deliveries = Vec::new();
        for outcome in outcomes {
            match outcome {
                FlightOutcome::Ended {
                    token,
                    travelled,
                    impact,
                    point,
                } => {
                    let travelled = (travelled / TICK_PERIOD.as_secs_f64()).ceil() as u32;
                    projectiles.flight_ended_at(
                        token,
                        travelled,
                        tick,
                        impact,
                        point.map(|point| point.map(|axis| axis as f32)),
                    );
                }
                FlightOutcome::Failed(token) => projectiles.cancel(token, &mut deliveries),
                FlightOutcome::Handoff(token, actor) => {
                    if let Some(wire) = projectiles.original_entity(token) {
                        self.mine_owner_handoffs.insert(actor, (token, wire));
                    }
                }
            }
        }
        deliveries.extend(projectiles.advance(tick));
        self.queue_projectiles(id, deliveries)
    }

    pub(in crate::game_replication) fn queue_projectiles(
        &mut self,
        id: BodyId,
        deliveries: Vec<ProjectileDelivery>,
    ) -> io::Result<()> {
        if deliveries.is_empty() {
            return Ok(());
        }
        for delivery in deliveries {
            let update = delivery.update().map_err(invalid)?;
            let delivery = match delivery {
                ProjectileDelivery::Confirm { token, .. } => {
                    self.projectile_destroys.remove(&update.entity);
                    Delivery::ProjectileConfirm { id, token }
                }
                ProjectileDelivery::Destroy { token, .. } => {
                    self.projectile_destroys.insert(update.entity, (id, token));
                    Delivery::ProjectileDestroy { id, token }
                }
            };
            self.push(Record { update, delivery });
        }
        self.remove_stale();
        Ok(())
    }

    /// One unit per physics pose, unposed VM frame, pre-body command, or queued game message.
    /// A fresh frame is committed only after its final pose has completed.
    pub fn advance_input(
        &mut self,
        scene: &mut PreparedScene,
        viewer: &PlayerAppearance<'_>,
        quanta: u32,
        budget: usize,
    ) -> io::Result<(usize, bool)> {
        let mut remaining = budget;
        while remaining != 0 {
            let Some(work) = self.input.work.pop_front() else {
                break;
            };
            // Let the room settle these shots before a selection despawns
            // the body that owns them, even if its script has stopped.
            if matches!(work, InputWork::Message { .. } | InputWork::Skin { .. })
                && self
                    .active_body_id()
                    .and_then(|id| scene.simulation().player_body(id))
                    .is_some_and(|body| !body.hitscan.is_empty())
            {
                self.input.work.push_front(work);
                break;
            }
            match work {
                InputWork::Message {
                    message,
                    tick,
                    received,
                } => {
                    self.game_message(scene, viewer, tick, received, quanta, &message)?;
                    remaining -= 1;
                }
                InputWork::WheelAction {
                    body,
                    action,
                    command_frame,
                } => {
                    let command_frame = command_frame.filter(|&frame| {
                        self.input
                            .admitted
                            .is_some_and(|admitted| frame <= admitted)
                    });
                    let runtime = self
                        .active_body_id()
                        .filter(|&active| active == body && self.owner_body_ready(active))
                        .and_then(|id| scene.simulation_mut().player_body_mut(id))
                        .filter(|state| state.owner == self.owner && state.alive())
                        .and_then(|state| state.runtime.as_mut())
                        .filter(|runtime| runtime.wheel_actions_available());
                    if let Some(runtime) = runtime {
                        // A full or halted VM queue rejects the request locally.
                        let _ = runtime.queue_wheel_selection(action, command_frame);
                    }
                    remaining -= 1;
                }
                InputWork::WheelUse { body, report } => {
                    let sent_instance_start = self
                        .body_script
                        .as_ref()
                        .filter(|script| script.id == body)
                        .and_then(|script| script.sent_spray_origin(report));
                    if self.active_body_id() == Some(body) && self.owner_body_ready(body) {
                        if let Some(runtime) = scene
                            .simulation_mut()
                            .player_body_mut(body)
                            .filter(|state| state.owner == self.owner && state.alive())
                            .and_then(|state| state.runtime.as_mut())
                        {
                            let _ = runtime.queue_wheel_use(report, sent_instance_start);
                        }
                    }
                    remaining -= 1;
                }
                InputWork::Skin {
                    hero,
                    tick,
                    received,
                } => {
                    self.apply_skin(scene, viewer, hero, tick, received, quanta)?;
                    remaining -= 1;
                }
                InputWork::Command {
                    command,
                    mut pending,
                } => {
                    let (used, complete) =
                        self.advance_command(scene, command, &mut pending, quanta, remaining)?;
                    remaining -= used;
                    if !complete {
                        self.input
                            .work
                            .push_front(InputWork::Command { command, pending });
                        break;
                    }
                    self.input.processed = Some(command.frame);
                }
                InputWork::Leave => return Ok((budget - remaining + 1, true)),
            }
        }
        Ok((budget - remaining, false))
    }

    pub(in crate::game_replication) fn advance_command(
        &mut self,
        scene: &mut PreparedScene,
        #[cfg_attr(not(feature = "lua-mods"), allow(unused_mut))] mut command: Command,
        pending: &mut Option<PendingCommand>,
        frame_us: u32,
        budget: usize,
    ) -> io::Result<(usize, bool)> {
        let Some(id) = self.body.map(|body| body.id) else {
            return Ok((1, true));
        };
        #[cfg(feature = "lua-mods")]
        {
            let injected = scene.simulation_mut().take_mod_injected_buttons(self.owner);
            if injected != 0 {
                command.buttons |= injected;
            }
        }
        let command = self.drive_temporary_control(scene, command, frame_us, budget)?;
        let needs_deadeye = scene.simulation().player_body(id).and_then(|state| {
            state
                .runtime
                .as_deref()
                .filter(|runtime| runtime.has_deadeye())
                .map(|_| state.team)
        });
        if let Some(team) = needs_deadeye {
            if let Ok(deadeye) = scene.deadeye_scene(team) {
                if let Some(runtime) = scene
                    .simulation_mut()
                    .player_body_mut(id)
                    .and_then(|state| state.runtime.as_deref_mut())
                {
                    runtime.set_deadeye_targets(deadeye);
                }
            }
        }
        let movement_scale = scene
            .simulation()
            .pvp_objective()
            .map_or(1.0, |mode| mode.movement_scale());
        let (simulation, rays) = scene.simulation_and_rays();
        let motion_frame = simulation.movement_contact_frame();
        let Some(state) = simulation.player_body_mut(id) else {
            return Ok((1, true));
        };
        let alive = state.alive();
        state.mover.set_player_dead(!alive);
        let pending = pending.get_or_insert_with(|| {
            PendingCommand::new(
                state.mover.pending_poses(command),
                self.body_script.as_ref(),
            )
        });
        let mut used = 0;
        let mut fault = None;
        let team = state.team;
        let blockers = motion_frame.as_ref().map_or_else(Vec::new, |frame| {
            self.owner_movement_blockers(frame, id.entity, team)
        });
        let world_started = self.world_started();
        let created = &self.created;
        let pending_respawn = &self.pending_respawn_presentation;
        let can_contact =
            |entity| world_started && acknowledged_contact(entity, created, pending_respawn);
        let previously_processed = self.input.processed;
        let script = &mut self.body_script;
        let detached_motion = &mut self.detached_motion;
        let PlayerBodyState {
            mover,
            runtime,
            frame: body_frame,
            fields,
            launches,
            hitscan,
            ..
        } = state;
        let mut buffers = StepBuffers {
            frame: body_frame,
            fields,
            launches,
            hitscan,
        };
        if let Some((script, runtime)) = script.as_mut().zip(runtime.as_deref_mut()) {
            for (frame, step) in pending.gap.by_ref().take(budget) {
                used += 1;
                let neutral = Command {
                    frame,
                    ..Command::default()
                };
                if let Err(error) = script.advance_step(
                    runtime,
                    mover,
                    &mut buffers,
                    neutral,
                    step,
                    frame_us,
                    previously_processed,
                ) {
                    mover.track_modifiers(frame, &BTreeMap::new());
                    mover.clear_pending_script_motion();
                    pending.gap = ScriptGap::default();
                    fault = Some((frame, step, error));
                    break;
                }
            }
        }
        if fault.is_none() && used < budget && pending.poses.len() != 0 {
            if let Some(runtime) = runtime.as_deref_mut() {
                stage_scripted_motion(runtime, mover);
            }
        }
        let mut posed_buttons: Vec<u32> = Vec::new();
        let dt = f64::from(frame_us) * movement_scale / 1_000_000.0;
        let stepped = mover.step_pending(
            rays,
            &mut pending.poses,
            dt,
            budget - used,
            || &blockers,
            |mover, command| {
                if alive {
                    posed_buttons.push(command.buttons);
                    if let Some(frame) = &motion_frame {
                        // Use the resulting capsule on every posed frame, before
                        // saving it for owner correction or running body scripts.
                        let separation = frame.ally_separation_where(
                            id.entity,
                            team,
                            mover.contact_capsule(),
                            dt,
                            can_contact,
                        );
                        mover.apply_ally_separation(separation, &blockers, dt);
                    }
                }
                if script.is_none()
                    && frame_us != 0
                    && mover.needs_owner_correction_at(command.frame)
                {
                    if detached_motion
                        .as_ref()
                        .is_some_and(|(owner, _)| *owner != id)
                    {
                        *detached_motion = None;
                    }
                    let (_, history) = detached_motion.get_or_insert_with(|| {
                        (
                            id,
                            CorrectionHistory::new(id.entity, id.generation)
                                .with_processed_at_spawn(previously_processed),
                        )
                    });
                    history.swept_motion(command.frame, frame_us);
                }
                if let Some((_, history)) =
                    detached_motion.as_mut().filter(|(owner, _)| *owner == id)
                {
                    history.record(mover.pose());
                }
                if let Some(script) = script.as_mut() {
                    // The pose already moved even if the state's next update fails.
                    script.record_authoritative_movement(
                        mover,
                        command.frame,
                        frame_us,
                        previously_processed,
                    );
                    if fault.is_some() {
                        if let Some(history) = script.scripted_motion_history() {
                            history.record(mover.pose());
                        }
                    }
                }
                if let Some((script, runtime)) = script
                    .as_mut()
                    .zip(runtime.as_deref_mut())
                    .filter(|_| fault.is_none())
                {
                    if let Err(error) = script.advance_step(
                        runtime,
                        mover,
                        &mut buffers,
                        command,
                        BodyStep::Posed,
                        frame_us,
                        previously_processed,
                    ) {
                        mover.track_modifiers(command.frame, &BTreeMap::new());
                        mover.clear_pending_script_motion();
                        fault = Some((command.frame, BodyStep::Posed, error));
                    }
                }
            },
        );
        let complete = pending.poses.len() == 0;
        if alive && !posed_buttons.is_empty() {
            if let Some(state) = simulation.player_body_mut(id) {
                for buttons in posed_buttons {
                    let pressed = buttons & !state.last_buttons;
                    let released = state.last_buttons & !buttons;
                    state.last_buttons = buttons;
                    state.pending_pressed_buttons |= pressed;
                    state.pending_released_buttons |= released;
                }
            }
        }
        if let Some((frame, step, error)) = fault {
            eprintln!("body owner statescript stopped at frame {frame} during {step:?}: {error}");
            #[cfg(any(test, feature = "test-support"))]
            {
                self.owner_script_fault = Some(OwnerScriptFault {
                    id,
                    frame,
                    step: Some(step),
                    error,
                });
            }
            self.cancel_body_script(Some(simulation));
        }
        match stepped {
            Ok(n) => used += n,
            Err(error) => {
                eprintln!(
                    "mover contact fault for controller {:08X} (keeping previous pose): {error}",
                    self.owner
                );
            }
        }
        Ok((used, complete))
    }
}
