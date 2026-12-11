use super::*;

impl WorldDelivery {
    pub(in crate::game_replication) fn prepare_body_updates(
        &mut self,
        simulation: &mut RoomSimulation,
    ) {
        // A split input gap can update physics history immediately. The owner
        // VM and health publish only after the queued command completes.
        if matches!(
            self.input.work.front(),
            Some(InputWork::Command {
                pending: Some(_),
                ..
            })
        ) {
            return;
        }
        let Some(id) = self.body_script.as_ref().map(|script| script.id) else {
            return;
        };
        let created = self.created.contains(&id.entity);
        let references = self.projectile_reference_aliases(simulation);
        let (health, next) = {
            let Some(runtime) = simulation
                .player_body_mut(id)
                .and_then(|state| state.runtime.as_deref_mut())
            else {
                self.cancel_body_script(Some(simulation));
                return;
            };
            let health = runtime.take_health_update();
            let next = self
                .body_script
                .as_mut()
                .expect("checked body script")
                .next_record(runtime, created, &references);
            (health, next)
        };
        self.publish_owner_health(simulation, id, health);
        let (record, replaced) = match next {
            Ok(Some(record)) => record,
            Ok(None) => return,
            Err(error) => {
                eprintln!("body {:08X} owner statescript stopped: {error}", id.entity);
                #[cfg(any(test, feature = "test-support"))]
                {
                    self.owner_script_fault =
                        self.body_script.as_ref().map(|script| OwnerScriptFault {
                            id,
                            frame: script.frame,
                            step: None,
                            error,
                        });
                }
                self.cancel_body_script(Some(simulation));
                return;
            }
        };
        if let Some(replaced) = replaced {
            self.queued.retain(|queued| {
                !matches!(queued.delivery, Delivery::BodyScript { id: queued_id, last, .. }
                    if queued_id == id && last == replaced)
            });
        }
        // A late copy of an immutable startup record must not put the old
        // HUD on top of newer health pools for this body.
        if let Some(script) = self.body_script.as_mut() {
            script.projected_health_revision = self.health_updates.get(&id.entity).copied();
        }
        self.push(record);
    }

    pub(in crate::game_replication) fn publish_owner_health(
        &mut self,
        simulation: &mut RoomSimulation,
        id: BodyId,
        health: Option<WorldComponent>,
    ) {
        if let Some(health) = health {
            let update = EntityUpdate {
                entity: id.entity,
                operation: Some(Operation::Update(vec![health])),
                ..EntityUpdate::default()
            };
            simulation.record_observer_player_health(self.owner, update.clone());
            self.queue_health(update);
        }
    }

    pub(in crate::game_replication) fn cancel_body_script(
        &mut self,
        simulation: Option<&mut RoomSimulation>,
    ) {
        if let Some(mut script) = self.body_script.take() {
            if self.body.is_some_and(|body| body.id == script.id) {
                self.detached_motion = script
                    .corrections
                    .take()
                    .filter(|history| history.impulse_correction().is_some())
                    .map(|history| (script.id, history));
            }
            self.retire_biotic_views(|_| false);
            script.stream.retire();
            if let Some(sim) = simulation {
                sim.clear_player_runtime(script.id);
                let health = sim
                    .player_body_mut(script.id)
                    .and_then(PlayerBodyState::take_health_update);
                self.publish_owner_health(sim, script.id, health);
            }
            if let Some(projectiles) = &mut script.projectiles {
                self.queue_projectiles(script.id, projectiles.retire())
                    .expect("projectile retirement has no release payload");
            }
            self.remove_stale();
        }
    }

    pub fn player_script_halted(&mut self, owner: u32, id: BodyId, health: Option<WorldComponent>) {
        if owner == self.owner {
            if self.active_body_id() != Some(id) {
                return;
            }
            if self
                .body_script
                .as_ref()
                .is_some_and(|script| script.id == id)
            {
                // The room already transferred the runtime and its health.
                self.cancel_body_script(None);
            }
        } else {
            if self.remote_players.get(&id.entity) != Some(&(id, BotLifetime::Live)) {
                return;
            }
            self.scene_views.remove(&id.entity);
            self.remove_stale();
        }
        if let Some(health) = health {
            self.queue_health(EntityUpdate {
                entity: id.entity,
                operation: Some(Operation::Update(vec![health])),
                ..EntityUpdate::default()
            });
        }
    }

    pub fn start(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
    ) -> io::Result<()> {
        let records = scene.initial_world(viewer)?;
        self.viewer_team = viewer.team;
        self.select_open = viewer.team != crate::room_primitives::SPECTATOR_TEAM;
        self.gate = scene
            .simulation()
            .junkenstein_gate()
            .map(|gate| gate.entity);
        let mut attached = Vec::new();
        for update in records {
            if scene.simulation().tracks_scene_entity(update.entity) {
                self.bots.insert(update.entity, BotLifetime::Live);
                let has_parent = matches!(
                    update.operation.as_ref(),
                    Some(Operation::Create(create)) if create.movement_parent.is_some()
                );
                let record = Record {
                    update,
                    delivery: Delivery::BotCreate { after: None },
                };
                if has_parent {
                    attached.push(record);
                } else {
                    self.push(record);
                }
            } else {
                self.push(Record::baseline(update));
            }
        }
        for (id, update) in scene.simulation().observer_player_creates(self.owner) {
            self.remote_players
                .insert(id.entity, (id, BotLifetime::Live));
            self.push(Record {
                update,
                delivery: Delivery::RemotePlayerCreate(id),
            });
        }
        for record in attached {
            self.push(record);
        }
        self.started = Some(tick);
        Ok(())
    }

    pub fn present(&mut self, scene: &PreparedScene, tick: u32) -> io::Result<()> {
        if self.controller.latest_data() == 0
            && self.created.contains(&self.owner)
            && !self.team_updates.contains_key(&self.owner)
            && (!scene.map().is_junkenstein() || self.mode_ready())
        {
            self.queue_controller(scene, tick, self.select_open, self.assembly_choice)?;
            self.refresh_selection = false;
        }
        if !self.controller.data_in_flight() && !self.team_updates.contains_key(&self.owner) {
            if let Some(frame) = self.controller_pending {
                let command_frame = self.command_ack(tick);
                let full = self.controller.latest_data() == 0;
                if let Some(record) = Self::controller_chunk(
                    &mut self.controller,
                    scene,
                    command_frame,
                    frame,
                    self.controller_skins,
                )? {
                    self.controller_pending = None;
                    self.controller_skins = frame.skins;
                    if full {
                        self.note_controller_full(frame);
                    }
                    self.push(record);
                }
            }
        }
        if self.mode.latest_data() == 0
            && self.created.contains(&GAME_MODE_ENTITY)
            && !scene.has_objective_presenter()
        {
            let chunk = self.mode.full(scene.mode_ui()).map_err(invalid)?;
            self.push(Record::script(chunk, false));
            self.custom_mode_view = scene.custom_mode_view();
        }
        self.presentation_due = self.controller.latest_data() == 0 || self.mode.latest_data() == 0;
        if self.can_handle_game_message() {
            self.queue_deferred_hero_pick(tick);
        }
        Ok(())
    }

    pub fn queue_custom_mode_presentation(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        team: u8,
        now: Duration,
    ) -> io::Result<()> {
        if self.team_updates.contains_key(&self.owner) {
            return Ok(());
        }
        if self.refresh_selection && self.created.contains(&self.owner) {
            self.queue_controller(scene, tick, self.select_open, None)?;
            self.refresh_selection = false;
        }
        self.sync_allow_select(scene, tick)?;
        self.sync_select_lock(scene, tick)?;
        self.queue_spawn_room_visuals(scene, team)?;
        if let Some((graphs, codecs)) = scene.payload_presentation() {
            return self.queue_payload_presentation(scene, tick, team, now, graphs, codecs);
        }
        if let Some((graphs, codecs)) = scene.objective_presentation() {
            if scene.control_round().is_some() {
                return self.queue_control_presentation(scene, tick, team, now, graphs, codecs);
            }
            self.queue_capture_presentation(scene, tick, team, now, graphs, codecs)?;
            return Ok(());
        }
        if scene.map().map_guid == crate::game_content::PRACTICE_RANGE_MAP {
            self.queue_practice_presentation(scene, tick, team, now)?;
        }
        let (Some(previous), Some(current)) = (self.custom_mode_view, scene.custom_mode_view())
        else {
            return Ok(());
        };
        if previous == current || self.mode.data_in_flight() {
            return Ok(());
        }
        let phase_changed = previous.0 != current.0;
        let chunk = if phase_changed {
            self.mode.full(scene.mode_ui()).map_err(invalid)?
        } else {
            self.mode
                .reliable_delta(&custom_countdown_delta(current.1)?)
                .map_err(invalid)?
        };
        self.push(Record::script(chunk, false));
        self.custom_mode_view = Some(current);
        self.update_assembly_controller(scene, tick, team, Some(previous.0), current.0)
    }

    /// Static spawn-room visuals. The scene prep already dropped rows that
    /// collide with objective barriers, so every remaining row owns its
    /// placeable: one placement per viewer team (visible or not, so team
    /// switches retract prior placements), then the visibility snapshot
    /// once the placement is confirmed and no view exists yet.
    fn queue_spawn_room_visuals(&mut self, scene: &PreparedScene, team: u8) -> io::Result<()> {
        if !self.mode_ready() {
            return Ok(());
        }
        let Some((visuals, encoder)) = scene.simulation().spawn_room_visuals() else {
            return Ok(());
        };
        for visual in visuals {
            let visible = visual.hidden.get(usize::from(team)) == Some(&false);
            // Request the placement for both states: a team switch must
            // retract a placement the other team could see.
            if !self.queue_objective_placement(visual.placeable, visible) {
                continue;
            }
            if !visible {
                continue;
            }
            let entity = crate::room_primitives::MAP_ENTITY_BIT | visual.placeable;
            if self.objective_views.contains_key(&entity) {
                continue;
            }
            let snapshot =
                crate::pvp_mode::presentation::spawn_room_visual(encoder.graphs, visual)?;
            self.queue_objective(&encoder, snapshot, None)?;
        }
        Ok(())
    }

    pub(in crate::game_replication) fn queue_practice_presentation(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        team: u8,
        now: Duration,
    ) -> io::Result<()> {
        if !self.mode_ready() {
            return Ok(());
        }
        let Some((graphs, codecs)) = scene.practice_presentation() else {
            return Ok(());
        };
        let encoder = SnapshotEncoder::new(graphs, codecs);
        let barriers = scene.practice_barriers();
        if !barriers.is_empty() {
            self.queue_objective_rooms(
                &encoder,
                barriers,
                now.as_secs_f64(),
                team,
                |_entry, _previous| crate::room_primitives::DoorState {
                    pose: crate::room_primitives::DoorPose::Open,
                    states: std::collections::BTreeSet::new(),
                    starts_at: 0.0,
                    ends_at: 0.0,
                    timed: false,
                    debris_played: false,
                },
                |_entry| true,
            )?;
        }
        let pack_states = scene.simulation().health_pack_visual_states(tick);
        for (&placeable, visual) in scene.practice_health_packs().iter().zip(pack_states) {
            let entity = crate::room_primitives::MAP_ENTITY_BIT | placeable;
            if !self.identity_ready(entity) {
                continue;
            }
            let prev_ready = self.health_pack_ready.get(&entity).copied();
            let actions: &[(u16, u16)] = match prev_ready {
                Some(true) if !visual.ready => &[(1, 2)],
                Some(false) if visual.ready => &[(1, 4)],
                _ => &[],
            };
            if self.queue_objective_with_actions(
                &encoder,
                crate::pvp_mode::presentation::health_pack(graphs, placeable, visual)?,
                None,
                actions,
                tick,
            )? {
                self.health_pack_ready.insert(entity, visual.ready);
            }
        }
        self.practice_console_pos = (scene.map().placeables.len() > 4)
            .then(|| scene.map().hero_target_console.map(|c| c.position))
            .flatten();
        let near_console = self.near_practice_console(scene);
        if self.practice_target_picker_open && !near_console {
            self.practice_target_picker_open = false;
        }
        if scene.map().placeables.contains(&267)
            && self.identity_ready(crate::room_primitives::MAP_ENTITY_BIT | 267)
        {
            let picker_body = if self.practice_target_picker_open {
                self.body.map_or(0, |b| b.id.entity)
            } else {
                0
            };
            self.queue_objective(
                &encoder,
                crate::pvp_mode::presentation::practice_target_console(
                    graphs,
                    267,
                    scene.simulation().practice_target_hero(),
                    picker_body,
                    false,
                )?,
                None,
            )?;
        }
        if scene.map().placeables.contains(&586)
            && self.identity_ready(crate::room_primitives::MAP_ENTITY_BIT | 586)
        {
            self.queue_objective(
                &encoder,
                crate::pvp_mode::presentation::practice_target_pedestal(graphs, 586)?,
                None,
            )?;
        }
        Ok(())
    }

    pub(in crate::game_replication) fn update_assembly_controller(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        team: u8,
        previous: Option<MatchPhase>,
        phase: MatchPhase,
    ) -> io::Result<()> {
        let phase_changed = previous != Some(phase);
        if phase_changed
            && team < 2
            && scene.has_objective_presenter()
            && self.controller.latest_data() != 0
        {
            let hero = self.assembly_choice.or(self.body.map(|body| body.hero));
            if phase == MatchPhase::Assemble {
                self.queue_controller(scene, tick, true, hero)?;
            } else if previous == Some(MatchPhase::Assemble) {
                self.assembly_confirmed = false;
                let awaiting_body = self.body.is_none_or(|body| hero != Some(body.hero));
                self.queue_controller(scene, tick, awaiting_body, hero)?;
            }
        }
        Ok(())
    }

    pub(in crate::game_replication) fn queue_objective(
        &mut self,
        encoder: &crate::script_snapshot_wire::SnapshotEncoder<'_>,
        snapshot: ProjectedSnapshot,
        initial_pose: Option<crate::world::Movement>,
    ) -> io::Result<bool> {
        self.queue_objective_with_actions(encoder, snapshot, initial_pose, &[], 0)
    }

    pub(in crate::game_replication) fn queue_objective_with_actions(
        &mut self,
        encoder: &crate::script_snapshot_wire::SnapshotEncoder<'_>,
        snapshot: ProjectedSnapshot,
        initial_pose: Option<crate::world::Movement>,
        actions: &[(u16, u16)],
        stamp: u32,
    ) -> io::Result<bool> {
        let entity = snapshot.entity();
        if !self.identity_ready(entity) {
            return Ok(false);
        }
        let chunk = if let Some(view) = self.objective_views.get_mut(&entity) {
            if view.stream.data_in_flight() {
                return Ok(false);
            }
            let frame = if actions.is_empty() {
                encoder
                    .mounted_delta(Some(&view.snapshot), &snapshot)
                    .map_err(invalid)?
            } else {
                encoder
                    .mounted_delta_with_actions(Some(&view.snapshot), &snapshot, stamp, actions)
                    .map_err(invalid)?
            };
            let Some(frame) = frame else {
                return Ok(false);
            };
            let chunk = view.stream.reliable_delta(&frame).map_err(invalid)?;
            view.snapshot = snapshot;
            chunk
        } else {
            let mut stream = Stream::new(entity);
            let mut chunk = stream
                .full(&encoder.full(&snapshot).map_err(invalid)?)
                .map_err(invalid)?;
            chunk.update.movement = initial_pose;
            self.objective_views.insert(
                entity,
                ObjectiveView {
                    stream,
                    snapshot,
                    door_state: None,
                    capture_state: None,
                },
            );
            chunk
        };
        self.push(Record {
            update: chunk.update,
            delivery: Delivery::ObjectiveScript { last: chunk.last },
        });
        Ok(true)
    }

    pub(in crate::game_replication) fn queue_objective_rooms(
        &mut self,
        encoder: &crate::script_snapshot_wire::SnapshotEncoder<'_>,
        entries: &[crate::room_primitives::BarrierEntry],
        now: f64,
        team: u8,
        door_state: impl Fn(
            &crate::room_primitives::BarrierEntry,
            Option<&crate::room_primitives::DoorState>,
        ) -> crate::room_primitives::DoorState,
        room_visual: impl Fn(&crate::room_primitives::BarrierEntry) -> bool,
    ) -> io::Result<()> {
        use crate::{pvp_mode::presentation, room_primitives::BarrierKind};
        let graphs = encoder.graphs;
        for entry in entries {
            if matches!(
                entry.kind,
                BarrierKind::Door | BarrierKind::CheckpointGate | BarrierKind::GateDebris
            ) {
                let previous = self
                    .objective_views
                    .get(&entry.entity)
                    .and_then(|view| view.door_state.as_ref());
                let state = door_state(entry, previous);
                if previous == Some(&state) {
                    continue;
                }
                let seen = previous.is_some();
                let snapshot = presentation::door(graphs, entry, &state, now)?;
                let pose = entry.rotation.filter(|_| !seen).map(|rotation| {
                    let [x, y, z] = crate::room_primitives::rotate_vec(rotation, [0.0, 0.0, 1.0]);
                    let units = 65536.0 / std::f64::consts::TAU;
                    crate::world::Movement {
                        position: entry.position,
                        yaw: i32::from((x.atan2(z) * units).round_ties_even() as i32 as i16),
                        body_pitch: ((-y).atan2(x.hypot(z)) * units).round_ties_even() as i32,
                        ..Default::default()
                    }
                });
                if self.queue_objective(encoder, snapshot, pose)? {
                    self.objective_views
                        .get_mut(&entry.entity)
                        .expect("queued objective view")
                        .door_state = Some(state);
                }
            } else if entry.kind.is_room_visual() {
                let visible = room_visual(entry);
                if self.queue_objective_placement(entry.placeable, visible) && visible {
                    self.queue_objective(
                        encoder,
                        presentation::room_visual(graphs, entry, team)?,
                        None,
                    )?;
                }
            }
        }
        Ok(())
    }

    // True once the viewer has confirmed the desired placement lifetime.
    pub(in crate::game_replication) fn queue_objective_placement(
        &mut self,
        placeable: u32,
        visible: bool,
    ) -> bool {
        let entity = crate::room_primitives::MAP_ENTITY_BIT | placeable;
        if self.objective_placements.contains_key(&entity) {
            return false;
        }
        if visible == self.identity_ready(entity) {
            return true;
        }
        if self
            .objective_views
            .get(&entity)
            .is_some_and(|view| view.stream.data_in_flight())
        {
            return false;
        }
        let operation = if visible {
            Operation::Placeable(placeable)
        } else {
            Operation::Destroy
        };
        self.objective_placements.insert(entity, visible);
        self.push(Record {
            update: EntityUpdate {
                entity,
                operation: Some(operation),
                ..Default::default()
            },
            delivery: Delivery::ObjectivePlacement { appearing: visible },
        });
        false
    }

    pub(in crate::game_replication) fn queue_payload_presentation(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        team: u8,
        now: Duration,
        graphs: &crate::script_graph::GraphStore,
        codecs: &crate::script_codecs::CodecTable,
    ) -> io::Result<()> {
        use crate::{
            pvp_mode::{
                AudioTimeline, ModeActionSnapshot, hud_clock_seconds, match_speech, mode_action,
                presentation,
            },
            room_primitives::MAP_ENTITY_BIT,
        };

        let Some(round) = scene.payload_round() else {
            return Ok(());
        };
        let Some((phase, seconds)) = scene.custom_mode_view() else {
            return Ok(());
        };
        let Some(cart) = round
            .payload_placeable
            .map(|placeable| MAP_ENTITY_BIT | placeable)
        else {
            return Ok(());
        };
        if self.identity_ready(cart) {
            if let Some((_, update)) = scene
                .simulation()
                .pvp_objective()
                .and_then(|pvp| pvp.payload_entity_update())
            {
                if let Some(pose) = update.movement {
                    let changed = self.payload_pose.is_none_or(|previous| {
                        let [x, y, z] = std::array::from_fn(|axis| {
                            pose.position[axis] - previous.position[axis]
                        });
                        x.hypot(y).hypot(z) >= 0.01
                            || pose.yaw != previous.yaw
                            || pose.body_pitch != previous.body_pitch
                            || (pose.velocity == [0.0; 3]) != (previous.velocity == [0.0; 3])
                    });
                    if changed {
                        self.queue_health(update);
                        self.payload_pose = Some(pose);
                    }
                }
            }
        }
        let encoder = crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs);
        let mut checkpoints_ready = true;
        for checkpoint in presentation::checkpoints(round) {
            let entity = checkpoint.entity();
            if let Some(view) = self.objective_views.get(&entity) {
                checkpoints_ready &= view.stream.delivered() != 0;
            } else {
                self.queue_objective(&encoder, checkpoint, None)?;
                checkpoints_ready = false;
            }
        }
        if scene.capture_round().is_some() {
            if !checkpoints_ready || !self.identity_ready(cart) {
                return Ok(());
            }
            if !self.queue_capture_presentation(scene, tick, team, now, graphs, codecs)? {
                return Ok(());
            }
        }
        let now = now.as_secs_f64();
        let stage = round.room_stage();
        let handoff = round.stage_offset != 0
            && self
                .payload_audio
                .is_some_and(|old| old.stage < round.stage_offset);
        let team_changed = self
            .payload_viewer_team
            .replace(team)
            .is_some_and(|old| old != team);
        if team_changed && team < 2 && phase == MatchPhase::Active && round.stage > 0 {
            self.payload_refresh_rows = true;
        }
        let cart_confirmed = self
            .objective_views
            .get(&cart)
            .is_some_and(|view| !view.stream.data_in_flight());
        let cart_phase_confirmed = cart_confirmed && self.payload_cart_phase == Some(round.phase);
        let finish_music_confirmed = cart_confirmed && self.payload_cart_finish_music;
        if self.mode_ready() {
            self.queue_objective_rooms(
                &encoder,
                &round.barriers.entries,
                now,
                team,
                |entry, previous| round.door_state(entry.entity, now, previous),
                |entry| round.room_visual_visible(entry, team),
            )?;
            let refresh =
                self.payload_refresh_rows && cart_confirmed && phase == MatchPhase::Active;
            let previous = self.objective_views.get(&cart).map(|view| &view.snapshot);
            if self.queue_objective(
                &encoder,
                presentation::cart(graphs, round, refresh, now, previous)?,
                None,
            )? {
                self.payload_cart_phase = Some(round.phase);
                self.payload_cart_finish_music = round.near_finish();
                self.payload_refresh_rows &= !refresh;
            }
        }
        if !checkpoints_ready
            || !self.identity_ready(cart)
            || !self.identity_ready(GAME_MODE_ENTITY)
            || self.mode.data_in_flight()
        {
            return Ok(());
        }
        let previous_phase = self.custom_mode_view.map(|view| view.0);
        if previous_phase.is_some()
            && (previous_phase != Some(phase) || handoff)
            && matches!(phase, MatchPhase::Active | MatchPhase::Complete)
            && !cart_phase_confirmed
        {
            return Ok(());
        }
        if phase == MatchPhase::Active
            && previous_phase == Some(phase)
            && !handoff
            && cart_phase_confirmed
            && !self.payload_progress_bound
        {
            let frame = presentation::progress_binding(
                graphs,
                scene.map().mode_guid,
                false,
                tick,
                self.mode.latest_data() + 1,
            )?;
            let chunk = self.mode.reliable_delta(&frame).map_err(invalid)?;
            self.push(Record::script(chunk, false));
            self.payload_progress_bound = true;
            return Ok(());
        }
        let remaining = if phase == MatchPhase::Active || phase == MatchPhase::Setup {
            hud_clock_seconds(round.deadline - now)
        } else {
            f64::from(seconds)
        };
        let audio = AudioTimeline {
            phase,
            seconds: remaining.ceil() as i64,
            stage,
            overtime: round.overtime,
            winner: round.winner,
            near_finish: round.near_finish()
                && (finish_music_confirmed
                    || self.payload_audio.is_some_and(|old| old.near_finish)),
            control_wins: None,
            round_winner: None,
        };
        let mut snapshot =
            presentation::mode(graphs, scene.map(), round, phase, seconds, now, team)?;
        let mut actions = Vec::new();
        if let Some(old) = self.payload_audio {
            let before = ModeActionSnapshot {
                phase: old.phase,
                seconds: old.seconds as f64,
                stage: old.stage,
                overtime: old.overtime,
            };
            let current = ModeActionSnapshot {
                phase,
                seconds: remaining,
                stage,
                overtime: round.overtime,
            };
            if !handoff && phase == MatchPhase::Active && old.phase == phase && stage > old.stage {
                actions.push(presentation::checkpoint_sound(graphs, &mut snapshot, team)?);
            }
            if let Some(position) = mode_action(before, current) {
                actions.push((1, position));
            }
        }
        let chunk = if let Some(previous) = &self.payload_mode_view {
            let Some(frame) = encoder
                .mounted_delta_with_actions(
                    Some(previous),
                    &snapshot,
                    self.mode.latest_data() + 1,
                    &actions,
                )
                .map_err(invalid)?
            else {
                self.payload_cues.extend(match_speech(
                    self.payload_audio.as_ref(),
                    &audio,
                    scene.map().mode_guid,
                    team,
                    false,
                ));
                self.payload_audio = Some(audio);
                return Ok(());
            };
            self.mode.reliable_delta(&frame).map_err(invalid)?
        } else {
            self.mode
                .full(&encoder.full(&snapshot).map_err(invalid)?)
                .map_err(invalid)?
        };
        self.push(Record::script(chunk, false));
        self.payload_cues.extend(match_speech(
            self.payload_audio.as_ref(),
            &audio,
            scene.map().mode_guid,
            team,
            false,
        ));
        self.payload_audio = Some(audio);
        self.payload_mode_view = Some(snapshot);
        if handoff {
            self.payload_progress_bound = false;
        }
        self.custom_mode_view = Some((phase, seconds));
        self.update_assembly_controller(scene, tick, team, previous_phase, phase)
    }

    pub(in crate::game_replication) fn queue_capture_presentation(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        team: u8,
        now: Duration,
        graphs: &crate::script_graph::GraphStore,
        codecs: &crate::script_codecs::CodecTable,
    ) -> io::Result<bool> {
        use crate::{
            pvp_mode::{
                AudioTimeline, FIRST_ATTACKING_TEAM, ModeActionSnapshot, hud_clock_seconds,
                match_speech, mode_action,
                presentation::{self, CapturePresentation},
                spawn_door_open, stage_room_visual,
            },
            room_primitives::MAP_ENTITY_BIT,
        };

        let Some(round) = scene.capture_round() else {
            return Ok(false);
        };
        let Some((phase, seconds)) = scene.custom_mode_view() else {
            return Ok(false);
        };
        let payload = scene.payload_round();
        let handoff = payload.is_some_and(|route| route.unlocked_objective());
        if let Some(route) = payload.filter(|route| route.unlocked_objective()) {
            if self
                .payload_audio
                .is_some_and(|old| old.stage >= route.stage_offset)
            {
                return Ok(true);
            }
        }
        let encoder = crate::script_snapshot_wire::SnapshotEncoder::new(graphs, codecs);
        let now = now.as_secs_f64();
        let stage = round.stage;
        let mode_id = scene.map().mode_guid;
        let mut descriptors_ready = true;
        for index in 0..round.points.len() {
            let snapshot = presentation::capture_descriptor(round, index);
            let entity = snapshot.entity();
            if let Some(view) = self.objective_views.get(&entity) {
                descriptors_ready &= view.stream.delivered() != 0;
            } else {
                self.queue_objective(&encoder, snapshot, None)?;
                descriptors_ready = false;
            }
        }
        if !descriptors_ready || !self.identity_ready(GAME_MODE_ENTITY) {
            return Ok(false);
        }

        // The mode creates its HUD containers locally. Install point presenters after that frame.
        let previous_phase = self.custom_mode_view.map(|view| view.0);
        if self.mode_ready() {
            if let Some(route) = payload {
                self.queue_objective_rooms(
                    &encoder,
                    &route.barriers.entries,
                    now,
                    team,
                    |entry, previous| route.door_state(entry.entity, now, previous),
                    |entry| route.room_visual_visible(entry, team),
                )?;
                if !handoff {
                    self.queue_objective(
                        &encoder,
                        presentation::cart(graphs, route, false, now, None)?,
                        None,
                    )?;
                }
            } else {
                self.queue_objective_rooms(
                    &encoder,
                    &round.barriers.entries,
                    now,
                    team,
                    |entry, previous| {
                        let open = spawn_door_open(entry, phase, stage);
                        round
                            .barriers
                            .door_state(entry.entity, now, stage, open, previous)
                    },
                    |entry| stage_room_visual(phase, stage, entry, team),
                )?;
            }
            let mut old_waypoint_retired = true;
            for (index, point) in round
                .points
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != stage)
            {
                let view = &self.objective_views[&(MAP_ENTITY_BIT | point.spec.placeable)];
                old_waypoint_retired &= !view.stream.data_in_flight()
                    && view.capture_state.is_none_or(|state| !state.waypoint);
                if let Some(outline) = round.outlines[index] {
                    old_waypoint_retired &= self.queue_objective_placement(outline, false);
                }
            }
            let mut points_ready = true;
            for (index, point) in round.points.iter().enumerate() {
                let entity = MAP_ENTITY_BIT | point.spec.placeable;
                let desired = CapturePresentation::of(round, index, phase);
                let view = &self.objective_views[&entity];
                let acknowledged =
                    view.capture_state == Some(desired) && !view.stream.data_in_flight();
                let newly_visible =
                    desired.waypoint && view.capture_state.is_none_or(|state| !state.waypoint);
                points_ready &= acknowledged;
                if let Some(outline) = round.outlines[index] {
                    let visible = desired.waypoint && acknowledged && old_waypoint_retired;
                    let keep = desired.waypoint && self.identity_ready(MAP_ENTITY_BIT | outline);
                    let settled = self.queue_objective_placement(outline, visible || keep);
                    if handoff {
                        points_ready &= settled;
                    }
                    if settled && visible {
                        self.queue_objective(
                            &encoder,
                            presentation::capture_outline(
                                graphs,
                                MAP_ENTITY_BIT | outline,
                                !desired.active,
                            )?,
                            None,
                        )?;
                    }
                }
                if (!newly_visible || old_waypoint_retired)
                    && self.queue_objective(
                        &encoder,
                        presentation::capture_point(graphs, round, index, phase)?,
                        None,
                    )?
                {
                    self.objective_views
                        .get_mut(&entity)
                        .expect("queued capture presenter")
                        .capture_state = Some(desired);
                }
            }
            let transition = self
                .payload_audio
                .is_some_and(|old| old.phase != phase || old.stage != stage);
            if (transition || handoff) && !points_ready {
                return Ok(false);
            }
            if !handoff
                && points_ready
                && matches!(phase, MatchPhase::Active | MatchPhase::Complete)
                && previous_phase == Some(phase)
                && !self.mode.data_in_flight()
                && !self.payload_progress_bound
            {
                let frame = presentation::progress_binding(
                    graphs,
                    mode_id,
                    true,
                    tick,
                    self.mode.latest_data() + 1,
                )?;
                let chunk = self.mode.reliable_delta(&frame).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.payload_progress_bound = true;
                return Ok(false);
            }
        }
        if self.mode.data_in_flight() {
            return Ok(false);
        }
        if handoff && self.payload_mode_view.is_none() {
            return Ok(true);
        }

        let remaining = match phase {
            MatchPhase::Waiting | MatchPhase::Complete => 0.0,
            MatchPhase::Assemble => f64::from(seconds),
            _ => hud_clock_seconds(round.deadline - now),
        };
        let audio = AudioTimeline {
            phase,
            stage,
            seconds: remaining.ceil() as i64,
            overtime: round.overtime,
            winner: round.winner,
            near_finish: false,
            control_wins: None,
            round_winner: None,
        };
        let snapshot = presentation::capture_mode(
            graphs,
            scene.map(),
            round,
            phase,
            presentation::ObjectiveClock { now, remaining },
            team,
            payload,
        )?;
        let chunk = if let Some(previous) = &self.payload_mode_view {
            let stamp = self.mode.latest_data() + 1;
            let old = self
                .payload_audio
                .expect("capture view has an audio timeline");
            let captured = old.phase == MatchPhase::Active
                && (handoff
                    || stage > old.stage
                    || phase == MatchPhase::Complete && round.winner == Some(FIRST_ATTACKING_TEAM));
            // Keep the checkpoint effect and an overtime exit action in separate reliable frames.
            if captured && !previous.has_instance(presentation::CHECKPOINT_SOUND_INSTANCE) {
                let mut sound = previous.clone();
                let (instance, action) = presentation::checkpoint_sound(graphs, &mut sound, team)?;
                let frame = encoder
                    .mounted_delta_with_action(
                        Some(previous),
                        &sound,
                        Some((stamp, instance, action)),
                    )
                    .map_err(invalid)?
                    .expect("checkpoint action");
                let chunk = self.mode.reliable_delta(&frame).map_err(invalid)?;
                self.push(Record::script(chunk, false));
                self.payload_mode_view = Some(sound);
                return Ok(false);
            }
            if handoff {
                return Ok(true);
            }
            let action = mode_action(
                ModeActionSnapshot {
                    phase: old.phase,
                    stage: old.stage,
                    seconds: old.seconds as f64,
                    overtime: old.overtime,
                },
                ModeActionSnapshot {
                    phase,
                    stage,
                    seconds: remaining,
                    overtime: round.overtime,
                },
            )
            .map(|action| (stamp, 1, action));
            let Some(frame) = encoder
                .mounted_delta_with_action(Some(previous), &snapshot, action)
                .map_err(invalid)?
            else {
                return Ok(false);
            };
            self.mode.reliable_delta(&frame).map_err(invalid)?
        } else {
            self.mode
                .full(&encoder.full(&snapshot).map_err(invalid)?)
                .map_err(invalid)?
        };
        self.push(Record::script(chunk, false));
        self.payload_cues.extend(match_speech(
            self.payload_audio.as_ref(),
            &audio,
            mode_id,
            team,
            false,
        ));
        self.payload_audio = Some(audio);
        self.payload_mode_view = Some(snapshot);
        self.custom_mode_view = Some((phase, seconds));
        self.update_assembly_controller(scene, tick, team, previous_phase, phase)?;
        Ok(false)
    }

    pub fn advance_controller_ack(&mut self, now: Duration) -> io::Result<()> {
        let newest = self
            .input
            .processed
            .filter(|&frame| frame > self.controller.command_frame());
        let Some(chunk) = self.controller.owner_ack(now, newest).map_err(invalid)? else {
            return Ok(());
        };
        self.queued.retain(|record| {
            !(record.update.entity == self.owner
                && matches!(
                    record.delivery,
                    Delivery::Script {
                        close: false,
                        resend: false,
                        ..
                    }
                ))
        });
        self.push(Record::script(chunk, false));
        Ok(())
    }

    pub fn present_scene_scripts(&mut self, scene: &PreparedScene, tick: u32) -> io::Result<()> {
        let references = self.projectile_reference_aliases(scene.simulation());
        if let Some((gate_entity, team)) = scene.simulation().gate_team_entity() {
            let component = (self.gate_team_sent != Some(team)
                && self.created.contains(&gate_entity))
            .then(|| {
                u8::try_from(team)
                    .ok()
                    .and_then(|team| crate::match_scene::team_filter_component(team, 0).ok())
            })
            .flatten();
            if let Some(component) = component {
                self.gate_team_sent = Some(team);
                self.push(Record {
                    update: EntityUpdate {
                        entity: gate_entity,
                        operation: Some(Operation::Update(vec![component])),
                        ..Default::default()
                    },
                    delivery: Delivery::Baseline,
                });
            }
        }
        if let Some(projection) = scene.simulation().gate_projection() {
            self.present_scene_script(projection)?;
        }
        for projection in scene.enemy_projections().map_err(io::Error::other)? {
            let dead = scene.simulation().is_bot_dead(projection.snapshot.entity);
            self.present_scene_script_with_dead(projection, dead, None)?;
        }
        for projection in scene.simulation().player_projections(self.owner) {
            self.present_scene_script(projection)?;
        }
        for (projection, selected) in scene.simulation().summoned_character_projections() {
            self.present_scene_script_with_dead(projection, false, selected.as_deref())?;
        }
        for baseline in scene.simulation().deployable_baselines() {
            self.present_static_scene_baseline(baseline)?;
        }
        self.present_temporary_control(scene, tick)?;
        self.present_projectile_positions(scene.simulation(), tick)?;
        for (projection, root) in scene.simulation().projectile_actor_projections() {
            if let Some((owner, token, _)) = scene
                .simulation()
                .projectile_script_binding(projection.snapshot.entity)
            {
                if let Some(root) = root {
                    for alias in
                        self.projectile_script_aliases_for(projection.snapshot.entity, owner, token)
                    {
                        self.present_projectile_script(&projection, root, alias, &references)?;
                    }
                }
            } else {
                self.present_scene_script(projection)?;
            }
        }
        self.advance_observed_projectiles(tick)
    }

    pub(in crate::game_replication) fn present_static_scene_baseline(
        &mut self,
        baseline: &crate::script_snapshot_wire::StaticSceneBaseline,
    ) -> io::Result<()> {
        let entity = baseline.snapshot.entity();
        if !self.tracks_current_bot(entity) || !self.identity_ready(entity) {
            return Ok(());
        }
        let stream = self
            .scene_views
            .entry(entity)
            .or_insert_with(|| BodyStream::new(entity));
        if stream.base().is_some() || stream.pending().next().is_some() {
            return Ok(());
        }
        stream.create_arrived();
        let chunk = stream
            .full(&baseline.payload, baseline.snapshot.clone())
            .map_err(invalid)?;
        ensure_script_chunk_fits(
            &chunk.update,
            "static scene frame exceeds the datagram budget",
        )?;
        self.push(Record {
            update: chunk.update,
            delivery: Delivery::SceneScript { last: chunk.last },
        });
        Ok(())
    }
}
