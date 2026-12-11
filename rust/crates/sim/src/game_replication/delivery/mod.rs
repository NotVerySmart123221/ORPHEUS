mod control;
mod remote_control;

use super::{body::*, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::game_replication) enum BodyTransition {
    Create,
    Respawn,
    SkinRefresh,
    Transfer,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Lifetime {
    Live,
    Retiring,
    ReusableAt(Duration),
}

#[derive(Clone, Copy)]
pub(super) enum Delivery {
    Baseline,
    BotCreate {
        after: Option<u32>,
    },
    Health {
        revision: u64,
    },
    PlayerSeat {
        revision: u64,
    },
    BotDestroy,
    BotControllerCreate,
    BotPossession {
        body: u32,
    },
    RemotePlayerCreate(BodyId),
    RemotePlayerDestroy(BodyId),
    ParticipantDestroy,
    CreateBody(BodyId),
    Possession(BodyId),
    TemporaryPossession {
        source: BodyId,
        target: u32,
    },
    TemporaryControlScript {
        source: BodyId,
        target: u32,
        last: u32,
    },
    DestroyBody(BodyId),
    BodyScript {
        #[cfg(any(test, feature = "test-support"))]
        rifle_ammo_written: Option<i64>,
        id: BodyId,
        last: u32,
        delta: bool,
    },
    SceneScript {
        last: u32,
    },
    ObjectiveScript {
        last: u32,
    },
    ObjectivePlacement {
        appearing: bool,
    },
    ObservedProjectile {
        id: u64,
        step: super::observed_projectiles::ProjectileDelivery,
    },
    ProjectileConfirm {
        id: BodyId,
        token: ProjectileToken,
    },
    ProjectileDestroy {
        id: BodyId,
        token: ProjectileToken,
    },
    ProjectilePosition {
        frame: u32,
    },
    BioticCreate,
    MineActor,
    BioticFrame {
        last: u32,
    },
    BioticDestroy,
    Script {
        last: u32,
        close: bool,
        resend: bool,
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum BotLifetime {
    Live,
    Retiring,
    RetiringEnemy,
}

fn acknowledged_contact(
    entity: u32,
    created: &HashSet<u32>,
    pending_respawn: &HashSet<u32>,
) -> bool {
    created.contains(&entity) && !pending_respawn.contains(&entity)
}

mod body_lifecycle;
mod input_and_weapons;
mod presentation;

impl WorldDelivery {
    pub fn new(owner: u32) -> Self {
        Self {
            owner,
            queued: Vec::new(),
            created: HashSet::new(),
            bots: HashMap::new(),
            pending_respawn_presentation: HashSet::new(),
            bot_controllers: HashMap::new(),
            health_updates: HashMap::new(),
            health_revision: 0,
            entity_notice_ordinals: HashMap::new(),
            started: None,
            presentation_due: false,
            controller: Stream::new(owner),
            controller_pending: None,
            controller_skins: false,
            controller_allow_select: true,
            controller_select_locked: false,
            mode: Stream::new(GAME_MODE_ENTITY),
            custom_mode_view: None,
            payload_mode_view: None,
            objective_views: BTreeMap::new(),
            objective_placements: BTreeMap::new(),
            health_pack_ready: BTreeMap::new(),
            practice_target_picker_open: false,
            practice_console_pos: None,
            payload_pose: None,
            payload_cart_phase: None,
            payload_cart_finish_music: false,
            payload_progress_bound: false,
            payload_viewer_team: None,
            payload_refresh_rows: false,
            payload_audio: None,
            payload_cues: Vec::new(),
            control_body_round: None,
            countdown: None,
            encounter_post_match_queued: false,
            encounter_screens: None,
            encounter_notifications: None,
            encounter_notification_turn: true,
            encounter_phases: BTreeMap::new(),
            encounter_result_queued: false,
            encounter_outcome_queued: false,
            gate_team_sent: None,
            select_open: true,
            viewer_team: 0,
            assembly_choice: None,
            assembly_confirmed: false,
            refresh_selection: false,
            deferred_hero_pick: None,
            team_updates: HashMap::new(),
            body: None,
            bound: None,
            generation: 0,
            bodies: HashMap::new(),
            remote_players: HashMap::new(),
            input: InputQueue::default(),
            body_script: None,
            temporary_control: None,
            detached_motion: None,
            pending_owner_correction: None,
            #[cfg(any(test, feature = "test-support"))]
            owner_script_fault: None,
            projectile_destroys: HashMap::new(),
            biotic_views: BTreeMap::new(),
            scene_views: BTreeMap::new(),
            retiring_nameplate_chunks: HashSet::new(),
            observed_projectiles: Default::default(),
            projectile_references: Default::default(),
            projectile_position_frames: HashMap::new(),
            bot_chunk_waited: false,
            last_sent_remote_movement: None,
            gate: None,
            next_biotic_view: FIRST_BIOTIC_VIEW,
            mine_seen: HashMap::new(),
            mine_owner_handoffs: HashMap::new(),
            mine_observer_handoffs: HashMap::new(),
        }
    }

    pub fn owner(&self) -> u32 {
        self.owner
    }

    pub fn clear(&mut self) {
        self.queued.clear();
        self.created.clear();
        self.bots.clear();
        self.pending_respawn_presentation.clear();
        self.bot_controllers.clear();
        self.remote_players.clear();
        self.health_updates.clear();
        self.started = None;
        self.controller = Stream::new(self.owner);
        self.controller_pending = None;
        self.controller_skins = false;
        self.controller_allow_select = true;
        self.controller_select_locked = false;
        self.select_open = true;
        self.assembly_choice = None;
        self.assembly_confirmed = false;
        self.refresh_selection = false;
        self.deferred_hero_pick = None;
        self.team_updates.clear();
        self.presentation_due = false;
        self.custom_mode_view = None;
        self.payload_mode_view = None;
        self.objective_views.clear();
        self.objective_placements.clear();
        self.payload_pose = None;
        self.payload_cart_phase = None;
        self.payload_cart_finish_music = false;
        self.payload_progress_bound = false;
        self.payload_viewer_team = None;
        self.payload_refresh_rows = false;
        self.payload_audio = None;
        self.payload_cues.clear();
        self.control_body_round = None;
        self.countdown = None;
        self.encounter_post_match_queued = false;
        self.encounter_screens = None;
        self.encounter_notifications = None;
        self.encounter_notification_turn = true;
        self.encounter_phases.clear();
        self.encounter_result_queued = false;
        self.encounter_outcome_queued = false;
        self.gate_team_sent = None;
        self.body_script = None;
        self.temporary_control = None;
        self.detached_motion = None;
        self.pending_owner_correction = None;
        self.projectile_destroys.clear();
        self.biotic_views.clear();
        self.scene_views.clear();
        self.retiring_nameplate_chunks.clear();
        self.observed_projectiles = Default::default();
        self.projectile_references = Default::default();
        self.projectile_position_frames.clear();
        self.bot_chunk_waited = false;
        self.last_sent_remote_movement = None;
        self.gate = None;
        self.input.clear();
    }

    pub fn clear_in_room(&mut self, simulation: &mut RoomSimulation) {
        simulation.retire_player_owner(self.owner);
        self.clear();
    }

    pub(in crate::game_replication) fn push(&mut self, record: Record) {
        self.queued.push(Arc::new(record));
    }

    pub fn world_started(&self) -> bool {
        self.started.is_some()
    }

    /// Advance the controller stream cursors as a delivered admission chunk
    /// would. Test lanes use it to reach the same viewer state.
    #[cfg(test)]
    pub fn set_controller_data(&mut self, frame: u32) {
        self.controller.set_latest_data_for_test(frame);
    }

    pub fn spawned_body(&self) -> Option<u32> {
        self.body
            .filter(|_| self.world_started())
            .map(|body| body.id.entity)
    }

    pub fn active_body_id(&self) -> Option<BodyId> {
        self.body
            .filter(|_| self.world_started())
            .map(|body| body.id)
    }

    pub fn identity_ready(&self, entity: u32) -> bool {
        self.world_started() && self.created.contains(&entity)
    }

    pub fn actor_contact_ready(&self, entity: u32) -> bool {
        self.world_started()
            && acknowledged_contact(entity, &self.created, &self.pending_respawn_presentation)
    }

    pub(in crate::game_replication) fn owner_movement_blockers(
        &self,
        frame: &crate::game_combat::MovementContactFrame,
        source: u32,
        team: u8,
    ) -> Vec<crate::contact_cache::CapsulePose> {
        frame.blockers_where(source, team, |entity| self.actor_contact_ready(entity))
    }

    pub fn owner_body_ready(&self, id: BodyId) -> bool {
        self.bound == Some(id) && self.identity_ready(id.entity)
    }

    pub fn track_entity_notice(&mut self, entity: u32, ordinal: u32) {
        self.entity_notice_ordinals.insert(entity, ordinal);
    }

    pub fn pending_entity_notice(&self, entity: u32, egress: &GameEgress<Arc<Record>>) -> bool {
        self.entity_notice_ordinals
            .get(&entity)
            .is_some_and(|&ordinal| !egress.delivered_through(ordinal))
    }

    pub fn mode_ready(&self) -> bool {
        self.mode.delivered() != 0
    }

    pub fn change_viewer_team(&mut self, team: u8, simulation: &mut RoomSimulation) {
        if self.viewer_team == team {
            return;
        }
        self.viewer_team = team;
        self.select_open = team != crate::room_primitives::SPECTATOR_TEAM;
        self.assembly_choice = None;
        self.assembly_confirmed = false;
        self.refresh_selection = true;
        self.deferred_hero_pick = None;
        self.input.work.clear();
        self.cancel_body_script(Some(simulation));
        if let Some(body) = self.body.take() {
            simulation.retire_player_body(body.id);
            self.retire_body(body.id);
        }
        self.bound = None;
        self.remove_stale();
    }

    pub fn queue_participant(&mut self, update: EntityUpdate) {
        self.push(Record::baseline(update));
    }

    pub fn retire_participant(&mut self, entity: u32) {
        if !self.world_started() {
            return;
        }
        self.team_updates.remove(&entity);
        self.remove_stale();
        self.push(Record {
            update: EntityUpdate {
                entity,
                operation: Some(Operation::Destroy),
                ..Default::default()
            },
            delivery: Delivery::ParticipantDestroy,
        });
    }

    pub fn queue_player_seat(&mut self, mut update: EntityUpdate) {
        let entity = update.entity;
        if !self.world_started() {
            return;
        }
        let Some(Operation::Update(components)) = &mut update.operation else {
            return;
        };
        let mut clears_possession = components.iter().any(|component| component.index == 44);
        if !clears_possession
            && self
                .team_updates
                .get(&entity)
                .is_some_and(|&(_, pending)| pending)
        {
            components.extend(crate::match_scene::Possession::CLEARED.components());
            clears_possession = true;
        }
        self.health_revision = self.health_revision.wrapping_add(1);
        let revision = self.health_revision;
        self.team_updates
            .insert(entity, (revision, clears_possession));
        self.remove_stale();
        self.push(Record {
            update,
            delivery: Delivery::PlayerSeat { revision },
        });
    }

    pub fn take_payload_cues(&mut self) -> Vec<crate::room_primitives::VoiceCue> {
        if self.mode.data_in_flight() {
            return Vec::new();
        }
        std::mem::take(&mut self.payload_cues)
    }

    pub fn health_pending(&self, entity: u32) -> bool {
        self.health_updates.contains_key(&entity)
    }

    pub fn tracks_current_bot(&self, entity: u32) -> bool {
        self.bots.get(&entity) == Some(&BotLifetime::Live)
    }

    pub fn queue_health(&mut self, update: EntityUpdate) {
        let entity = update.entity;
        let is_owner_or_mode = entity == self.owner || entity == GAME_MODE_ENTITY;
        let live_bot = self.tracks_current_bot(entity);
        let live_remote = self
            .remote_players
            .get(&entity)
            .is_some_and(|&(_, life)| life == BotLifetime::Live);
        let live_body = self.body.is_some_and(|body| {
            body.id.entity == entity
                && self.bodies.get(&entity) == Some(&(body.id.generation, Lifetime::Live))
        });
        let observer_on_fire = entity != self.owner
            && self.created.contains(&entity)
            && matches!(
                &update.operation,
                Some(Operation::Update(components))
                    if components.len() == 1
                        && components[0].index == crate::game_stats::GMP_STATS
                        && components[0]
                            .fields
                            .iter()
                            .enumerate()
                            .all(|(idx, value)| idx == 36 || value.is_none())
            );
        let placed_movement = entity & crate::room_primitives::MAP_ENTITY_BIT != 0
            && update.operation.is_none()
            && update.chunk.is_none()
            && update.movement.is_some()
            && self.identity_ready(entity);
        if !is_owner_or_mode
            && !live_bot
            && !live_remote
            && !live_body
            && !observer_on_fire
            && !placed_movement
            && !self.objective_views.contains_key(&entity)
        {
            return;
        }
        self.health_revision = self.health_revision.wrapping_add(1);
        let revision = self.health_revision;
        self.health_updates.insert(entity, revision);
        self.remove_stale();
        self.push(Record {
            update,
            delivery: Delivery::Health { revision },
        });
    }

    pub fn create_remote_player(&mut self, id: BodyId, update: EntityUpdate) {
        if !self.world_started() || self.remote_players.contains_key(&id.entity) {
            return;
        }
        self.remote_players
            .insert(id.entity, (id, BotLifetime::Live));
        self.push(Record {
            update,
            delivery: Delivery::RemotePlayerCreate(id),
        });
    }

    pub fn retire_remote_player(&mut self, id: BodyId) {
        if self.remote_players.get(&id.entity) != Some(&(id, BotLifetime::Live)) {
            return;
        }
        let unsent_create = !self.created.contains(&id.entity)
            && self.queued.iter().any(
                |record| matches!(record.delivery, Delivery::RemotePlayerCreate(qid) if qid == id),
            );
        self.health_updates.remove(&id.entity);
        self.scene_views.remove(&id.entity);
        if unsent_create {
            self.remote_players.remove(&id.entity);
            self.remove_stale();
        } else {
            self.remote_players
                .insert(id.entity, (id, BotLifetime::RetiringEnemy));
            self.remove_stale();
            self.push(Record {
                update: EntityUpdate {
                    entity: id.entity,
                    operation: Some(Operation::Destroy),
                    ..Default::default()
                },
                delivery: Delivery::RemotePlayerDestroy(id),
            });
        }
    }

    pub fn create_bot(&mut self, update: EntityUpdate) {
        if !self.world_started() || self.bots.contains_key(&update.entity) {
            return;
        }
        self.bots.insert(update.entity, BotLifetime::Live);
        self.push(Record {
            update,
            delivery: Delivery::BotCreate { after: None },
        });
    }

    pub fn replace_bot(&mut self, replacement: BotReplacement) {
        let old = replacement.retired;
        let new = replacement.created.entity;
        if !self.tracks_current_bot(old) || self.bots.contains_key(&new) {
            return;
        }
        #[cfg(feature = "inspector")]
        if let Some(Operation::Create(create)) = &replacement.created.operation {
            crate::owner_trace::playtest(format_args!(
                "bot-respawn event=queued owner={:08x} old={old:08x} new={new:08x} spawn={:?}",
                self.owner, create.position
            ));
        }
        self.bots.insert(old, BotLifetime::Retiring);
        self.bots.insert(new, BotLifetime::Live);
        self.pending_respawn_presentation.remove(&old);
        if replacement.waits_for_presentation {
            self.pending_respawn_presentation.insert(new);
        }
        self.created.remove(&old);
        self.health_updates.remove(&old);
        self.remove_stale();
        self.push(Record {
            update: EntityUpdate {
                entity: old,
                operation: Some(Operation::Destroy),
                ..EntityUpdate::default()
            },
            delivery: Delivery::BotDestroy,
        });
        self.push(Record {
            update: replacement.created,
            delivery: Delivery::BotCreate { after: Some(old) },
        });
    }

    pub fn retire_enemy(&mut self, entity: u32) {
        if self.bots.get(&entity) != Some(&BotLifetime::Live) {
            return;
        }
        self.bots.insert(entity, BotLifetime::RetiringEnemy);
        self.health_updates.remove(&entity);
        self.scene_views.remove(&entity);
        self.remove_stale();
        self.push(Record {
            update: EntityUpdate {
                entity,
                operation: Some(Operation::Destroy),
                ..Default::default()
            },
            delivery: Delivery::BotDestroy,
        });
    }

    pub(in crate::game_replication) fn current(&self, record: &Record) -> bool {
        let entity = record.update.entity;
        match record.delivery {
            Delivery::Baseline | Delivery::ParticipantDestroy => true,
            Delivery::Script {
                last,
                close: false,
                resend: false,
            } if entity == self.owner => {
                !self.controller.data_in_flight() && last > self.controller.delivered()
            }
            Delivery::Script { close: false, .. } => true,
            Delivery::BotCreate { .. } => {
                self.bots.get(&entity) == Some(&BotLifetime::Live)
                    || (self.bots.get(&entity) == Some(&BotLifetime::RetiringEnemy)
                        && !self.created.contains(&entity))
            }
            Delivery::BotDestroy => matches!(
                self.bots.get(&entity),
                Some(BotLifetime::Retiring | BotLifetime::RetiringEnemy)
            ),
            Delivery::BotControllerCreate => self
                .bot_controllers
                .get(&entity)
                .is_some_and(|state| !state.created),
            Delivery::BotPossession { body } => {
                self.tracks_current_bot(body)
                    && self
                        .bot_controllers
                        .get(&entity)
                        .is_some_and(|state| state.possessed == Some(body))
            }
            Delivery::RemotePlayerCreate(id) => {
                matches!(
                    self.remote_players.get(&id.entity),
                    Some(&(current, BotLifetime::Live)) if current == id
                ) || (matches!(
                    self.remote_players.get(&id.entity),
                    Some(&(current, BotLifetime::RetiringEnemy)) if current == id
                ) && !self.created.contains(&id.entity))
            }
            Delivery::RemotePlayerDestroy(id) => matches!(
                self.remote_players.get(&id.entity),
                Some(&(current, BotLifetime::RetiringEnemy)) if current == id
            ),
            Delivery::SceneScript { last } => {
                (self.gate == Some(entity)
                    || self.bots.get(&entity) == Some(&BotLifetime::Live)
                    || self
                        .remote_players
                        .get(&entity)
                        .is_some_and(|&(_, life)| life == BotLifetime::Live)
                    || self.projectile_scene_ready(entity))
                    && self.scene_views.get(&entity).is_some_and(|stream| {
                        stream.pending().any(|(pending, _, _)| pending == last)
                    })
            }
            Delivery::ObjectiveScript { last } => {
                self.objective_views.get(&entity).is_some_and(|view| {
                    view.stream.latest_data() == last && view.stream.delivered() < last
                })
            }
            Delivery::ObjectivePlacement { appearing } => {
                self.objective_placements.get(&entity) == Some(&appearing)
            }
            Delivery::Health { revision } => self.health_updates.get(&entity) == Some(&revision),
            Delivery::PlayerSeat { revision } => self
                .team_updates
                .get(&entity)
                .is_some_and(|&(pending, _)| pending == revision),
            Delivery::ObservedProjectile { id, step } => {
                self.observed_projectiles.current(id, step)
                    && (step != super::observed_projectiles::ProjectileDelivery::Launch
                        || self.tracks_current_bot(entity)
                        || self
                            .remote_players
                            .get(&entity)
                            .is_some_and(|&(_, life)| life == BotLifetime::Live)
                        || self
                            .body_script
                            .as_ref()
                            .is_some_and(|s| s.id.entity == entity && self.owner_body_ready(s.id)))
            }
            Delivery::Script {
                last, close: true, ..
            } => last == self.controller.latest_data(),
            Delivery::CreateBody(id) => {
                self.bodies.get(&id.entity) == Some(&(id.generation, Lifetime::Live))
            }
            Delivery::DestroyBody(id) => {
                self.bodies.get(&id.entity) == Some(&(id.generation, Lifetime::Retiring))
            }
            Delivery::Possession(id) => self.body.is_some_and(|body| body.id == id),
            Delivery::TemporaryPossession { source, target } => {
                self.temporary_control.as_ref().is_some_and(|control| {
                    control.source == source
                        && (if control.active {
                            control.lease.target
                        } else {
                            control.source.entity
                        }) == target
                })
            }
            Delivery::TemporaryControlScript { source, target, .. } => {
                self.temporary_control.as_ref().is_some_and(|control| {
                    control.active && control.source == source && control.lease.target == target
                })
            }
            Delivery::BodyScript { id, .. } => self
                .body_script
                .as_ref()
                .is_some_and(|script| script.id == id),
            Delivery::ProjectileConfirm { id, token } => self
                .body_script
                .as_ref()
                .filter(|script| script.id == id)
                .and_then(|script| script.projectiles.as_ref())
                .is_some_and(|projectiles| projectiles.confirmation_current(token, entity)),
            Delivery::ProjectileDestroy { id, token } => {
                self.projectile_destroys.get(&entity) == Some(&(id, token))
            }
            Delivery::ProjectilePosition { frame } => {
                self.projectile_scene_ready(entity)
                    && self.projectile_position_frames.get(&entity) == Some(&frame)
            }
            Delivery::BioticCreate => self
                .biotic_views
                .get(&entity)
                .is_some_and(|view| !view.retiring && !view.created),
            Delivery::MineActor => true,
            Delivery::BioticFrame { last } => self.biotic_views.get(&entity).is_some_and(|view| {
                !view.retiring
                    && view.stream.latest_data() == last
                    && view.stream.delivered() < last
            }),
            Delivery::BioticDestroy => self
                .biotic_views
                .get(&entity)
                .is_some_and(|view| view.retiring),
        }
    }

    pub(in crate::game_replication) fn current_owner_correction(
        &self,
    ) -> Option<PendingOwnerCorrection> {
        let pending = self.pending_owner_correction?;
        self.body
            .is_some_and(|body| body.id == pending.id)
            .then_some(pending)
    }

    pub fn acknowledge(&mut self, report: DeliveryReport<Arc<Record>>, now: Duration) {
        if self.started.is_none() {
            return;
        }
        if let Some((sequence, arrived)) = report.owner_correction {
            if let Some(pending) = self
                .current_owner_correction()
                .filter(|pending| pending.sequence == sequence)
            {
                self.pending_owner_correction = (!arrived).then_some(PendingOwnerCorrection {
                    retry: true,
                    ..pending
                });
            }
        }
        let mut retry = Vec::new();
        for packet in report.packets {
            for record in packet.records {
                if !self.current(&record) {
                    continue;
                }
                #[cfg(feature = "inspector")]
                if crate::owner_trace::playtest_enabled() {
                    self.trace_playtest_delivery(
                        &record,
                        packet.sequence,
                        if packet.arrived { "ack" } else { "lost" },
                    );
                }
                match (packet.arrived, record.delivery) {
                    (arrived, Delivery::SceneScript { last }) => {
                        if arrived {
                            self.retiring_nameplate_chunks
                                .remove(&(record.update.entity, last));
                        }
                        let stream = self
                            .scene_views
                            .get_mut(&record.update.entity)
                            .expect("current scene stream");
                        let delivery = if arrived {
                            stream.arrived(last)
                        } else {
                            stream.lost(last)
                        };
                        if delivery.advanced {
                            let _presented = self
                                .pending_respawn_presentation
                                .remove(&record.update.entity);
                            #[cfg(feature = "inspector")]
                            if _presented {
                                crate::owner_trace::playtest(format_args!(
                                    "bot-respawn event=presentation-ack owner={:08x} packet={} new={:08x}",
                                    self.owner, packet.sequence, record.update.entity
                                ));
                            }
                        }
                        if delivery.retry {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::TemporaryPossession { source, target }) => {
                        if let Some(control) = self.temporary_control.as_mut().filter(|c| {
                            c.source == source
                                && (if c.active {
                                    c.lease.target
                                } else {
                                    c.source.entity
                                }) == target
                        }) {
                            if arrived {
                                if control.active {
                                    control.possession_acked = true;
                                } else {
                                    self.temporary_control = None;
                                }
                            } else {
                                self.queue_temporary_possession();
                            }
                        }
                    }
                    (
                        arrived,
                        Delivery::TemporaryControlScript {
                            source,
                            target,
                            last,
                        },
                    ) => {
                        if let Some(control) = self
                            .temporary_control
                            .as_mut()
                            .filter(|c| c.active && c.source == source && c.lease.target == target)
                        {
                            if arrived {
                                control.stream.arrived(last);
                            } else {
                                control.stream.lost(last);
                            }
                        }
                    }
                    (arrived, Delivery::BodyScript { last, .. }) => {
                        let script = self.body_script.as_mut().expect("current body stream");
                        #[cfg(feature = "inspector")]
                        let prior_action = if arrived && crate::owner_trace::playtest_enabled() {
                            script
                                .stream
                                .base()
                                .map(|(_, snapshot)| snapshot.acknowledged_callout())
                        } else {
                            None
                        };
                        let delivery = if arrived {
                            script.stream.arrived(last)
                        } else {
                            script.stream.lost(last)
                        };
                        #[cfg(feature = "inspector")]
                        if let Some(arrived) = delivery
                            .owner_report
                            .filter(|_| crate::owner_trace::enabled())
                        {
                            crate::owner_trace::record(format_args!(
                                "owner-volley delivery body={:08x} chunk={last} arrived={arrived}",
                                script.id.entity
                            ));
                        }
                        #[cfg(feature = "inspector")]
                        if let Some((before, (_, snapshot))) =
                            prior_action.zip(script.stream.base())
                        {
                            let serial = snapshot.acknowledged_callout();
                            if serial > before {
                                crate::owner_trace::playtest(format_args!(
                                    "combat owner action acknowledged body={:08X} generation={} serial={serial} chunk={last}",
                                    script.id.entity, script.id.generation
                                ));
                            }
                        }
                        if let Some((projectiles, arrived)) =
                            script.projectiles.as_mut().zip(delivery.owner_report)
                        {
                            projectiles.owner_arrival(last, arrived);
                        }
                        if delivery.retry {
                            retry.push(record);
                        }
                    }
                    (false, Delivery::Script { resend: false, .. }) => {}
                    (false, _) => retry.push(record),
                    (true, Delivery::Baseline) => {
                        if matches!(
                            record.update.operation,
                            Some(Operation::Create(_) | Operation::Placeable(_))
                        ) {
                            self.created.insert(record.update.entity);
                        }
                    }
                    (true, Delivery::ParticipantDestroy) => {
                        self.created.remove(&record.update.entity);
                    }
                    (true, Delivery::BotCreate { .. }) => {
                        self.created.insert(record.update.entity);
                        if let Some(stream) = self.scene_views.get_mut(&record.update.entity) {
                            stream.create_arrived();
                        }
                    }
                    (true, Delivery::BotDestroy) => {
                        self.bots.remove(&record.update.entity);
                        self.created.remove(&record.update.entity);
                        self.scene_views.remove(&record.update.entity);
                        self.retiring_nameplate_chunks
                            .retain(|&(entity, _)| entity != record.update.entity);
                    }
                    (true, Delivery::BotControllerCreate) => {
                        self.created.insert(record.update.entity);
                        if let Some(state) = self.bot_controllers.get_mut(&record.update.entity) {
                            state.created = true;
                        }
                    }
                    (true, Delivery::BotPossession { body }) => {
                        if let Some(state) = self
                            .bot_controllers
                            .values_mut()
                            .find(|state| state.possessed == Some(body))
                        {
                            state.possessed_acked = Some(body);
                        }
                    }
                    (true, Delivery::RemotePlayerCreate(id)) => {
                        self.created.insert(id.entity);
                        if let Some(stream) = self.scene_views.get_mut(&id.entity) {
                            stream.create_arrived();
                        }
                    }
                    (true, Delivery::RemotePlayerDestroy(id)) => {
                        if self.remote_players.get(&id.entity)
                            == Some(&(id, BotLifetime::RetiringEnemy))
                        {
                            self.remote_players.remove(&id.entity);
                        }
                        self.created.remove(&id.entity);
                        self.scene_views.remove(&id.entity);
                    }
                    (true, Delivery::Health { .. }) => {
                        self.health_updates.remove(&record.update.entity);
                    }
                    (true, Delivery::PlayerSeat { .. }) => {
                        self.team_updates.remove(&record.update.entity);
                        if record.update.entity == self.owner
                            && (self.deferred_hero_pick.is_some()
                                || self.controller_pending.is_some())
                        {
                            self.presentation_due = true;
                        }
                    }
                    (true, Delivery::ObservedProjectile { id, step }) => {
                        self.observed_projectiles.arrived(id, step);
                    }
                    (true, Delivery::CreateBody(id)) => {
                        self.created.insert(id.entity);
                        if let Some(script) =
                            self.body_script.as_mut().filter(|script| script.id == id)
                        {
                            script.stream.create_arrived();
                        }
                    }
                    (true, Delivery::Possession(id)) => self.bound = Some(id),
                    (true, Delivery::DestroyBody(id)) => {
                        self.bodies.insert(
                            id.entity,
                            (
                                id.generation,
                                Lifetime::ReusableAt(now.saturating_add(BODY_REUSE_DELAY)),
                            ),
                        );
                    }
                    (true, Delivery::ProjectileConfirm { token, .. }) => {
                        self.body_script
                            .as_mut()
                            .and_then(|script| script.projectiles.as_mut())
                            .expect("current projectile tracker")
                            .create_arrived(token, record.update.entity);
                    }
                    (true, Delivery::ProjectileDestroy { .. }) => {
                        self.projectile_destroys.remove(&record.update.entity);
                        self.projectile_position_frames
                            .remove(&record.update.entity);
                    }
                    (true, Delivery::ProjectilePosition { .. }) => {}
                    (true, Delivery::BioticCreate) => {
                        self.biotic_views
                            .get_mut(&record.update.entity)
                            .expect("current field view")
                            .created = true;
                    }
                    (true, Delivery::MineActor) => {}
                    (true, Delivery::BioticFrame { last }) => {
                        self.biotic_views
                            .get_mut(&record.update.entity)
                            .expect("current field view")
                            .stream
                            .arrived(last);
                    }
                    (true, Delivery::BioticDestroy) => {
                        self.biotic_views.remove(&record.update.entity);
                    }
                    (true, Delivery::ObjectiveScript { last }) => {
                        if let Some(view) = self.objective_views.get_mut(&record.update.entity) {
                            view.stream.arrived(last);
                        }
                    }
                    (true, Delivery::ObjectivePlacement { appearing }) => {
                        let entity = record.update.entity;
                        self.objective_placements.remove(&entity);
                        if appearing {
                            self.created.insert(entity);
                        } else {
                            self.created.remove(&entity);
                            self.objective_views.remove(&entity);
                        }
                    }
                    (true, Delivery::Script { last, .. }) if record.update.entity == self.owner => {
                        if self.controller.arrived(last) && self.controller_pending.is_some() {
                            self.presentation_due = true;
                        }
                    }
                    (true, Delivery::Script { last, .. }) => {
                        self.mode.arrived(last);
                    }
                }
            }
        }
        if !retry.is_empty() {
            retry.append(&mut self.queued);
            self.queued = retry;
            self.remove_stale();
        }
    }

    #[cfg(feature = "inspector")]
    pub(in crate::game_replication) fn trace_playtest_delivery(
        &self,
        record: &Record,
        sequence: u32,
        event: &str,
    ) {
        let entity = record.update.entity;
        if let Some(Operation::Create(create)) = &record.update.operation {
            crate::owner_trace::playtest(format_args!(
                "entity-create event={event} owner={:08x} packet={sequence} entity={entity:08x} definition={:016x} base_flags={:02x} embedded_movement={} movement_parent={:?} position={:?} rotation={:?}",
                self.owner,
                create.definition,
                create.flags,
                create.movement.is_some(),
                create.movement_parent,
                create.position,
                create.rotation
            ));
        }
        match record.delivery {
            Delivery::SceneScript { last } => crate::owner_trace::playtest(format_args!(
                "scene-script event={event} owner={:08x} packet={sequence} entity={entity:08x} last={last}",
                self.owner
            )),
            Delivery::BotCreate { after: Some(old) } => {
                crate::owner_trace::playtest(format_args!(
                    "bot-respawn event={event} owner={:08x} packet={sequence} record=create old={old:08x} new={entity:08x}",
                    self.owner
                ));
            }
            Delivery::BotDestroy => crate::owner_trace::playtest(format_args!(
                "bot-respawn event={event} owner={:08x} packet={sequence} record=destroy old={entity:08x}",
                self.owner
            )),
            Delivery::ProjectileConfirm { id, token }
            | Delivery::ProjectileDestroy { id, token } => {
                let operation = if matches!(record.delivery, Delivery::ProjectileConfirm { .. }) {
                    "confirm"
                } else {
                    "destroy"
                };
                crate::owner_trace::playtest(format_args!(
                    "projectile event={event} owner={:08x} packet={sequence} record={operation} token={token:?} entity={entity:08x}",
                    id.entity
                ));
            }
            Delivery::ObservedProjectile { id, step } => {
                crate::owner_trace::playtest(format_args!(
                    "npc-projectile event={event} owner={:08x} packet={sequence} batch={id} step={step:?} entity={entity:08x}",
                    self.owner
                ));
            }
            _ => {}
        }
    }

    pub(in crate::game_replication) fn remove_stale(&mut self) {
        let mut queued = std::mem::take(&mut self.queued);
        queued.retain(|record| self.current(record));
        self.queued = queued;
    }

    pub fn ready(&self) -> Vec<Ready<'_>> {
        let body = self.body.map(|body| body.id);
        let mut created = body.is_none_or(|id| self.created.contains(&id.entity));
        let mut bound = body == self.bound;
        let mut destroyed = HashSet::new();
        self.queued
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                if matches!(record.update.operation, Some(Operation::Destroy))
                    && self
                        .entity_notice_ordinals
                        .contains_key(&record.update.entity)
                {
                    return None;
                }
                match record.delivery {
                    Delivery::ParticipantDestroy
                        if !self.created.contains(&record.update.entity) =>
                    {
                        return None;
                    }
                    Delivery::SceneScript { last }
                        if !self
                            .scene_views
                            .get(&record.update.entity)
                            .is_some_and(|stream| stream.ready_to_send(last)) =>
                    {
                        return None;
                    }
                    Delivery::BotDestroy => {
                        if self.bots.get(&record.update.entity) == Some(&BotLifetime::RetiringEnemy)
                            && !self.identity_ready(record.update.entity)
                        {
                            return None;
                        }
                        destroyed.insert(record.update.entity);
                    }
                    Delivery::RemotePlayerDestroy(id) => {
                        if self.remote_players.get(&id.entity)
                            == Some(&(id, BotLifetime::RetiringEnemy))
                            && !self.identity_ready(id.entity)
                        {
                            return None;
                        }
                        destroyed.insert(id.entity);
                    }
                    Delivery::BotCreate { after: Some(old) }
                        if self.bots.contains_key(&old) && !destroyed.contains(&old) =>
                    {
                        return None;
                    }
                    Delivery::BotPossession { body }
                        if !self.identity_ready(record.update.entity)
                            || !self.identity_ready(body) =>
                    {
                        return None;
                    }
                    Delivery::Health { revision }
                        if record.update.entity != self.owner
                            && record.update.entity != GAME_MODE_ENTITY
                            && (!self.identity_ready(record.update.entity)
                                || self.body_script.as_ref().is_some_and(|script| {
                                    script.id.entity == record.update.entity
                                        && script.stream.awaiting_owner_startup()
                                        && script.projected_health_revision != Some(revision)
                                })) =>
                    {
                        return None;
                    }
                    Delivery::PlayerSeat { .. } if !self.identity_ready(record.update.entity) => {
                        return None;
                    }
                    Delivery::DestroyBody(_) if self.team_updates.contains_key(&self.owner) => {
                        return None;
                    }
                    Delivery::CreateBody(id) if Some(id) == body => created = true,
                    Delivery::Possession(_) if !created => return None,
                    Delivery::Possession(_) => bound = true,
                    Delivery::DestroyBody(_) | Delivery::Script { close: true, .. } if !bound => {
                        return None;
                    }
                    Delivery::TemporaryPossession { target, .. }
                        if !self.created.contains(&target) =>
                    {
                        return None;
                    }
                    Delivery::TemporaryControlScript {
                        source,
                        target,
                        last,
                    } if !self.temporary_control.as_ref().is_some_and(|control| {
                        control.active
                            && control.possession_acked
                            && control.source == source
                            && control.lease.target == target
                            && control.stream.ready_to_send(last)
                    }) =>
                    {
                        return None;
                    }
                    Delivery::BodyScript {
                        id, last, delta, ..
                    } if (delta && !bound)
                        || !self.body_script.as_ref().is_some_and(|script| {
                            script.id == id && script.stream.ready_to_send(last)
                        }) =>
                    {
                        return None;
                    }
                    Delivery::ProjectileDestroy { .. }
                        if self
                            .biotic_views
                            .values()
                            .any(|view| view.parent == record.update.entity) =>
                    {
                        return None;
                    }
                    Delivery::ProjectileConfirm { id, .. } if !self.owner_body_ready(id) => {
                        // Even a fallback confirmation needs an acknowledged owner lease.
                        return None;
                    }
                    _ => {}
                }
                Some(Ready { index, record })
            })
            .collect()
    }

    /// Retain blocked records and remove only the exact records selected by the
    /// successful send, even when eligibility skipped an earlier queue entry.
    pub fn sent(&mut self, indexes: &[usize]) {
        if indexes.is_empty() {
            return;
        }
        for &index in indexes {
            let record = &self.queued[index];
            if let Delivery::SceneScript { last } = record.delivery {
                if let Some(stream) = self.scene_views.get_mut(&record.update.entity) {
                    stream.sent(last);
                }
            }
        }
        if let Some(control) = &mut self.temporary_control {
            for &index in indexes {
                if let Delivery::TemporaryControlScript {
                    source,
                    target,
                    last,
                } = self.queued[index].delivery
                {
                    if control.active && control.source == source && control.lease.target == target
                    {
                        control.stream.sent(last);
                    }
                }
            }
        }
        if let Some(script) = &mut self.body_script {
            for &index in indexes {
                match self.queued[index].delivery {
                    Delivery::BodyScript { id, last, .. } if id == script.id => script.sent(last),
                    _ => {}
                }
            }
        }
        let mut selected = indexes.iter().copied().peekable();
        let mut index = 0;
        self.queued.retain(|_| {
            let keep = selected.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }

    pub fn sent_indices(ready: &[Ready<'_>], sent: &[RecordSource]) -> Vec<usize> {
        sent.iter()
            .filter_map(|source| match *source {
                RecordSource::Queued(index) => Some(ready[index].index),
                RecordSource::Movement(_) => None,
            })
            .collect()
    }

    /// Whether this owner body is currently inside a server-driven motion
    /// camera window (e.g. `STU_4773DA56` dash or `server_only` `STU_316CFEF2`
    /// movement modifier + its bounded tail) that should stream at 62.5 Hz.
    pub fn has_server_camera_motion(&self) -> bool {
        self.body_script.as_ref().is_some_and(|script| {
            script.server_camera_window
                && script
                    .corrections
                    .as_ref()
                    .is_some_and(|history| history.impulse_correction().is_some())
        })
    }

    pub fn send_frame<E>(
        &mut self,
        tick: u32,
        mut movements: Vec<EntityUpdate>,
        reliable_only: bool,
        simulation: Option<&mut RoomSimulation>,
        egress: &mut GameEgress<Arc<Record>>,
        send: impl FnOnce(Vec<u8>) -> Result<u32, E>,
    ) -> Result<SentFrame, SendError<E>> {
        // Numbered notices can still be retransmitted after an entity starts
        // retiring. Keep its destroy behind the acknowledged reliable prefix.
        let pending = egress.oldest_pending_reliable();
        self.entity_notice_ordinals
            .retain(|_, ordinal| u64::from(*ordinal) >= pending);
        if !reliable_only {
            if let Some(simulation) = simulation {
                self.prepare_body_updates(simulation);
            }
        }
        let script = self.body_script.as_ref();
        let hero_eligible = script.is_some_and(|script| script.continuous_corrections);
        let script_history = script.and_then(|script| {
            script
                .corrections
                .as_ref()
                .map(|history| (script.id, history))
        });
        let detached = script_history.is_none();
        let owner_history = script_history.or_else(|| {
            let (id, history) = self.detached_motion.as_ref()?;
            (self.body.is_some_and(|body| body.id == *id)).then_some((*id, history))
        });
        let history = owner_history.map(|(_, history)| history);
        let pending = self.current_owner_correction();
        let protect_correction = pending.is_some()
            || history.is_some_and(|history| history.impulse_correction().is_some());
        let correction = if reliable_only {
            None
        } else {
            owner_history
                .and_then(|(id, history)| {
                    history.candidate_with_hero(
                        tick,
                        self.created.contains(&id.entity),
                        hero_eligible,
                    )
                })
                .or_else(|| {
                    pending
                        .filter(|pending| {
                            pending.retry
                                && pending.pose.frame() <= tick
                                && self.created.contains(&pending.id.entity)
                        })
                        .map(|pending| pending.pose)
                })
        };
        if let Some(last) = self.last_sent_remote_movement {
            movements.sort_unstable_by_key(|record| (record.entity <= last, record.entity));
        }
        let owner_index = correction.map(|correction| {
            let index = movements.len();
            movements.push(EntityUpdate {
                entity: correction.entity(),
                movement: Some(correction.pose()),
                ..EntityUpdate::default()
            });
            index
        });
        let mut queued = self.ready();
        let is_bot_chunk = |item: &Ready<'_>| {
            let record = item.record;
            matches!(
                record.delivery,
                Delivery::SceneScript { last }
                    if record.update.chunk.is_some()
                        && self.bots.contains_key(&record.update.entity)
                        && !self
                            .retiring_nameplate_chunks
                            .contains(&(record.update.entity, last))
            )
        };
        // A mixed packet can be acknowledged even when the receiver drops
        // the NPC chunk. Give each class a send opportunity under sustained
        // traffic and let the ordinary stream handle acknowledgements.
        let contention =
            !reliable_only && egress.has_queued_reliable() && queued.iter().any(is_bot_chunk);
        let bot_turn = contention && self.bot_chunk_waited;
        if contention {
            queued.retain(|item| is_bot_chunk(item) == bot_turn);
        }
        let newest = self.command_ack(tick);
        let sent = egress.send_frame_with_messages(
            FrameRecords {
                tick,
                queued: &queued,
                movements: &movements,
                owner_correction: owner_index.is_some(),
                reliable_only,
            },
            !bot_turn,
            |records| {
                let selected = owner_index
                    .filter(|&index| {
                        records
                            .iter()
                            .any(|record| std::ptr::eq(*record, &movements[index]))
                    })
                    .and(correction.as_ref());
                let ack = history.map_or(newest, |history| {
                    history.command_ack(tick, Some(newest), selected)
                });
                pending.map_or(ack, |pending| {
                    selected.unwrap_or(&pending.pose).limit_replay_ack(ack)
                })
            },
            |source| match source {
                RecordSource::Queued(index) => queued[index].tracked(),
                RecordSource::Movement(_) => unreachable!("movement records are not retried"),
            },
            send,
        )?;
        let indexes = Self::sent_indices(&queued, &sent.records);
        if let Some(entity) = sent.records.iter().rev().find_map(|source| match *source {
            RecordSource::Movement(index) if Some(index) != owner_index => {
                Some(movements[index].entity)
            }
            _ => None,
        }) {
            self.last_sent_remote_movement = Some(entity);
        }
        for &index in &indexes {
            if let Delivery::ObservedProjectile {
                id,
                step: super::observed_projectiles::ProjectileDelivery::Launch,
            } = self.queued[index].delivery
            {
                self.observed_projectiles.launch_sent(id, tick);
            }
        }
        #[cfg(feature = "inspector")]
        if crate::owner_trace::playtest_enabled() {
            for &index in &indexes {
                self.trace_playtest_delivery(&self.queued[index], sent.sequence, "sent");
            }
        }
        self.sent(&indexes);
        if !reliable_only {
            self.bot_chunk_waited = contention && !bot_turn;
        }
        let selected = owner_index
            .zip(correction)
            .filter(|(index, _)| sent.records.contains(&RecordSource::Movement(*index)));
        if let Some((_, correction)) = selected {
            if let Some(body) = self.body.filter(|_| protect_correction) {
                egress.track_owner_correction(sent.sequence);
                self.pending_owner_correction = Some(PendingOwnerCorrection {
                    id: body.id,
                    sequence: sent.sequence,
                    pose: correction,
                    retry: false,
                });
            }
            if detached {
                if let Some((_, history)) = &mut self.detached_motion {
                    if history.sent(&correction) && history.impulse_correction().is_none() {
                        self.detached_motion = None;
                    }
                }
            } else if let Some(script) = &mut self.body_script {
                script.correction_sent(&correction);
            }
        }
        Ok(sent)
    }
}

pub(super) fn command_prefix(
    anchor: Option<u32>,
    tick: u32,
    commands: &[Command],
) -> (Vec<Command>, Option<u32>) {
    // Classify the lease boundary independently of the resource window so a
    // fresh unencodable frame still closes its old link.
    let (mut fresh, boundary) = CommandQueue::new().before_limit(commands, MAX_LEASE_FRAME, anchor);
    let limit = tick.saturating_add(MAX_INPUT_LEAD);
    fresh.truncate(fresh.partition_point(|command| command.frame <= limit));
    (fresh, boundary)
}

pub(super) fn ensure_script_chunk_fits(update: &EntityUpdate, error: &str) -> io::Result<()> {
    let packet = frame(u32::MAX, u32::MAX, &[], &[], &[update]).map_err(invalid)?;
    if packet.len() > MAX_PAYLOAD {
        return Err(invalid(error));
    }
    Ok(())
}

pub(super) fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
