//! Room-authoritative player bodies and generation-checked lifecycle in `RoomSimulation`.

use std::{collections::BTreeMap, io, sync::Arc, time::Duration};

use bevy_ecs::component::Component;

use crate::{
    game_combat::{
        AdmittedFlight, AppliedDamage, BioticField, BotHit, CombatError, EliminationStreak,
        HealingPulse, HealthDamageEvidence, HealthEventContext, PosedHitscan, RoomSimulation,
        SampledBody, script_eye_position,
    },
    game_combat_messages::CombatNotice,
    game_hitscan::{HurtPose, Impact, TargetHistory, TargetPose, ViewFrame},
    game_instance::TeamMemberCounts,
    game_projectiles::ProjectileToken,
    game_replication::{BodyId, OwnerBodyRuntime, OwnerRoomActivity},
    mover::Mover,
    pve_encounter::messages::{DefenderMessage, DefenderSighting},
    script_enemy::EnemyTarget,
    script_init::HealthTargetFacts,
    script_snapshot_wire::SceneProjection,
    vitals::{Damage, Death, Vitals},
    world::{Component as WorldComponent, EntityUpdate, Operation},
};

#[cfg(any(test, feature = "inspector", feature = "test-support"))]
use crate::game_debug::{Actor, ActorKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlayerBodyHandle {
    pub entity: bevy_ecs::entity::Entity,
    pub id: BodyId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlayerDeath {
    pub owner: u32,
    pub body: BodyId,
    pub source: u32,
    pub killed_by: bool,
}

#[derive(Clone)]
pub enum PlayerBodyEvent {
    Created {
        owner: u32,
        id: BodyId,
        update: Box<EntityUpdate>,
    },
    Retired {
        owner: u32,
        id: BodyId,
    },
    ScriptHalted {
        owner: u32,
        id: BodyId,
        health: Option<WorldComponent>,
    },
}

/// Room-owned authoritative player body component stored inside `RoomSimulation`'s ECS world.
#[derive(Component)]
pub struct PlayerBodyState {
    pub id: BodyId,
    pub owner: u32,
    pub name: String,
    pub slot: u8,
    pub team: u8,
    pub hero: u64,
    pub body_template: u64,
    pub(super) selected_model: Option<(u64, u64)>,
    pub(super) elimination_streak: Option<EliminationStreak>,
    pub mover: Mover,
    observer_clock: Option<(u32, u32)>,
    pub history: TargetHistory,
    pub runtime: Option<Box<dyn OwnerBodyRuntime>>,
    runtime_halted: bool,
    halted_vitals: Option<Vitals>,
    pub frame: u32,
    pub fields: Vec<(ProjectileToken, BioticField)>,
    pub launches: Vec<AdmittedFlight>,
    pub hitscan: Vec<(PosedHitscan, crate::game_hitscan::HitTargetPolicy)>,
    pub observer_create: Option<EntityUpdate>,
    pub respawn_at: Option<Duration>,
    pub last_buttons: u32,
    pub pending_pressed_buttons: u32,
    pub pending_released_buttons: u32,
    #[cfg(feature = "lua-mods")]
    pub pending_mod_buttons: u32,
    pub(super) recent_hit_feedback: std::collections::VecDeque<(u32, u32, bool, bool)>,
    pub(super) used_ultimate_station: bool,
}

impl PlayerBodyState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: BodyId,
        owner: u32,
        slot: u8,
        team: u8,
        hero: u64,
        mover: Mover,
        runtime: Option<Box<dyn OwnerBodyRuntime>>,
        frame: u32,
        observer_create: Option<EntityUpdate>,
    ) -> Self {
        // The create record moves to the observer event queue after insertion.
        let selected_model = observer_create.as_ref().and_then(|update| {
            let Operation::Create(definition) = update.operation.as_ref()? else {
                return None;
            };
            Some((definition.definition, definition.skin.guid))
        });
        Self {
            id,
            owner,
            name: format!("player_{owner:08x}"),
            slot,
            team,
            hero,
            body_template: 0,
            selected_model,
            elimination_streak: None,
            mover,
            observer_clock: None,
            history: TargetHistory::new(None),
            runtime,
            runtime_halted: false,
            halted_vitals: None,
            frame,
            fields: Vec::new(),
            launches: Vec::new(),
            hitscan: Vec::new(),
            observer_create,
            respawn_at: None,
            last_buttons: 0,
            pending_pressed_buttons: 0,
            pending_released_buttons: 0,
            #[cfg(feature = "lua-mods")]
            pending_mod_buttons: 0,
            recent_hit_feedback: std::collections::VecDeque::new(),
            used_ultimate_station: false,
        }
    }

    pub fn sample_observer_clock(&mut self, room_tick: u32) {
        let Some(command_frame) = self.mover.pose().frame else {
            return;
        };
        if self
            .observer_clock
            .is_none_or(|(previous, _)| previous != command_frame)
        {
            self.observer_clock = Some((command_frame, room_tick));
        }
    }

    pub(super) fn should_emit_hit_feedback(
        &mut self,
        target: u32,
        frame: u32,
        critical: bool,
        killed: bool,
    ) -> bool {
        if let Some(entry) = self
            .recent_hit_feedback
            .iter_mut()
            .rev()
            .find(|e| e.0 == target && e.1.abs_diff(frame) <= 2)
        {
            let upgrades = (critical && !entry.2) || (killed && !entry.3);
            entry.2 |= critical;
            entry.3 |= killed;
            return upgrades;
        }
        if self.recent_hit_feedback.len() >= 32 {
            self.recent_hit_feedback.pop_front();
        }
        self.recent_hit_feedback
            .push_back((target, frame, critical, killed));
        true
    }

    pub fn with_body_template(mut self, body_template: u64) -> Self {
        self.body_template = body_template;
        self
    }

    #[cfg(all(test, feature = "lua-mods"))]
    pub fn set_test_halted_vitals(&mut self, vitals: Vitals) {
        self.halted_vitals = Some(vitals);
    }

    pub fn alive(&self) -> bool {
        self.vitals().is_none_or(|vitals| vitals.death().is_none())
    }

    pub fn needs_runtime_restart(&self) -> bool {
        self.runtime_halted && self.alive()
    }

    pub fn vitals(&self) -> Option<&Vitals> {
        match &self.runtime {
            Some(runtime) => runtime.vitals(),
            None => self.halted_vitals.as_ref(),
        }
    }

    pub(super) fn heal(&mut self, amount: f64) -> f64 {
        match &mut self.runtime {
            Some(runtime) => runtime.heal(amount),
            None => self
                .halted_vitals
                .as_mut()
                .map_or(0.0, |vitals| vitals.heal(amount)),
        }
    }

    pub fn take_health_update(&mut self) -> Option<WorldComponent> {
        if let Some(runtime) = &mut self.runtime {
            return runtime.take_health_update();
        }
        self.halted_vitals
            .as_mut()
            .and_then(Vitals::take_cumulative_update)
    }

    pub(super) fn native_filter_flags(&self) -> Option<u64> {
        crate::match_scene::team_bit(self.team)
            .ok()
            .map(|team| 1 | team | if self.alive() { 0 } else { 0x10 })
    }

    pub(super) fn health_target_facts(&self) -> HealthTargetFacts {
        HealthTargetFacts {
            target: self.id.entity,
            room_status: None,
            filter_flags: self.native_filter_flags(),
            tags: self
                .runtime
                .as_ref()
                .map_or_else(Default::default, |runtime| runtime.target_tags()),
            script_state: self
                .runtime
                .as_ref()
                .and_then(|runtime| runtime.snapshot())
                .map_or(
                    crate::script_entity_state::EntityScriptState::Unavailable,
                    |snapshot| {
                        crate::script_entity_state::EntityScriptState::Running(Arc::new(
                            snapshot.variables.clone(),
                        ))
                    },
                ),
        }
    }

    pub fn target_pose(&self) -> TargetPose {
        let (height, radius) = self.mover.capsule();
        TargetPose {
            feet: self.mover.pose().position,
            height,
            radius,
            eye: self.mover.eye_height(),
        }
    }

    pub(super) fn script_eye_position(&self) -> Option<[f64; 3]> {
        script_eye_position(self.hero, &self.mover)
    }

    pub fn enemy_target(&self) -> Option<EnemyTarget> {
        let vitals = self.vitals()?;
        let runtime = self.runtime.as_deref();
        let script_state = runtime.and_then(OwnerBodyRuntime::snapshot).map_or(
            crate::script_entity_state::EntityScriptState::Unavailable,
            |snapshot| {
                crate::script_entity_state::EntityScriptState::Running(Arc::new(
                    snapshot.variables.clone(),
                ))
            },
        );
        Some(EnemyTarget {
            hero: Some(self.hero),
            filter_flags: match runtime {
                Some(runtime) => runtime.target_filter_flags(),
                None => self.native_filter_flags(),
            },
            tags: runtime.map_or_else(Default::default, OwnerBodyRuntime::target_tags),
            health: Some(vitals.total()),
            velocity: Some(self.mover.pose().velocity),
            script_state,
            entity: self.id.entity,
            team: self.team,
            pose: self.target_pose(),
            alive: vitals.death().is_none(),
        })
    }

    pub fn junkenstein_defender(&self) -> Option<u32> {
        let runtime = self.runtime.as_ref()?;
        let vitals = runtime.vitals()?;
        let snapshot = runtime.snapshot()?;
        let encoder = runtime.encoder();
        (self.team == 0
            && vitals.death().is_none()
            && snapshot.initialization_complete()
            && snapshot.instances.values().any(|instance| {
                encoder.graphs.graph(instance.graph).is_some_and(|g| {
                    g.entries.iter().filter_map(|&pos| g.node(pos?)).any(|n| {
                        n.game_message_id() == Some(crate::pve_encounter::messages::SIGHTING)
                    })
                })
            }))
        .then_some(self.id.entity)
    }

    #[cfg(any(test, feature = "inspector", feature = "test-support"))]
    pub fn debug_actor(&self) -> Actor {
        let pose = self.mover.pose();
        let vitals = self.vitals();
        Actor {
            entity: self.id.entity,
            generation: Some(self.id.generation),
            kind: ActorKind::Player,
            team: self.team,
            position: pose.position,
            velocity: pose.velocity,
            alive: vitals.is_none_or(|vitals| vitals.death().is_none()),
            health: vitals.map(crate::vitals::Vitals::total),
            script_active: self.runtime.is_some(),
            last_contact_clip: None,
        }
    }

    fn advance_fields(&mut self, tick: u32) -> (Vec<HealingPulse>, Vec<ProjectileToken>, f64) {
        if self.runtime.is_none() {
            return (Vec::new(), Vec::new(), 0.0);
        }
        let mut pulses = Vec::new();
        let mut expired_tokens = Vec::new();
        self.fields.retain_mut(|(token, field)| {
            let (pulse, expired) = field.advance(tick);
            pulses.extend(pulse);
            if expired {
                expired_tokens.push(*token);
            }
            !expired
        });
        let pose = self.target_pose();
        let healed = self.heal(HealingPulse::total_at(&pulses, pose));
        (pulses, expired_tokens, healed)
    }

    fn receive_damage(
        &mut self,
        amount: f64,
        source: Death,
        tags: &crate::script_init::HitTags,
    ) -> Damage {
        let result = if let Some(runtime) = &mut self.runtime {
            let result = runtime.receive_damage(amount, source, tags);
            self.mover.set_authored_facing(runtime.authored_facing());
            result
        } else {
            self.halted_vitals
                .as_mut()
                .map_or_else(Damage::default, |vitals| {
                    vitals.damage_with_tags(amount, source, tags)
                })
        };
        if result.killed {
            self.mover.clear_pending_motion();
        }
        result
    }

    pub fn projection(&self) -> Option<SceneProjection<'_>> {
        let runtime = self.runtime.as_ref()?;
        Some(SceneProjection {
            snapshot: runtime.snapshot()?,
            encoder: runtime.encoder(),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerSpawnVoice {
    None,
    HeroSelect,
    Respawn,
}

impl RoomSimulation {
    pub fn advance_player_fields(
        &mut self,
        owner: BodyId,
        tick: u32,
    ) -> Option<(Vec<HealingPulse>, Vec<ProjectileToken>)> {
        let (pulses, expired_tokens, healed) = self.player_body_mut(owner)?.advance_fields(tick);
        self.record_health_applied(owner.entity, owner.entity, healed, false, None);
        if healed > 0.0 {
            self.deliver_applied_heal(owner.entity, owner.entity, healed);
        }
        Some((pulses, expired_tokens))
    }

    pub fn next_player_generation(&self, owner: u32, floor: u64) -> io::Result<u64> {
        self.actors_index()
            .player_generations
            .get(&owner)
            .copied()
            .unwrap_or(0)
            .max(floor)
            .checked_add(1)
            .ok_or_else(|| invalid("player body lifetime exhausted"))
    }

    pub fn set_protected_hero(&mut self, protected: Option<u64>) {
        self.config_mut().protected_hero = protected;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn spawn_player_body(&mut self, state: PlayerBodyState) -> io::Result<PlayerBodyHandle> {
        self.spawn_player_body_inner(state, false, PlayerSpawnVoice::None)
    }

    pub fn spawn_player_body_with_voice(
        &mut self,
        state: PlayerBodyState,
        voice: PlayerSpawnVoice,
    ) -> io::Result<PlayerBodyHandle> {
        self.spawn_player_body_inner(state, false, voice)
    }

    pub fn swap_player_body(&mut self, state: PlayerBodyState) -> io::Result<PlayerBodyHandle> {
        self.spawn_player_body_inner(state, true, PlayerSpawnVoice::None)
    }

    fn spawn_player_body_inner(
        &mut self,
        mut state: PlayerBodyState,
        transfer_pets: bool,
        spawn_voice: PlayerSpawnVoice,
    ) -> io::Result<PlayerBodyHandle> {
        let id = state.id;
        let owner = state.owner;
        if id.generation == 0 {
            return Err(invalid("player body generation must be positive"));
        }
        let spawned_current = self
            .actors_index()
            .player_generations
            .get(&owner)
            .copied()
            .unwrap_or(0);
        if id.generation <= spawned_current {
            return Err(invalid(format!(
                "stale player body generation {} for owner {:08X} (current {})",
                id.generation, owner, spawned_current
            )));
        }
        let wire_current = self
            .actors_index()
            .latest_wire_generations
            .get(&id.entity)
            .copied()
            .unwrap_or(0);
        if id.generation <= wire_current {
            return Err(invalid(format!(
                "stale player body generation {} for wire {:08X} (current {})",
                id.generation, id.entity, wire_current
            )));
        }
        if let Some(&entity) = self.actors_index().players_by_wire.get(&id.entity) {
            if let Some(existing) = self.world.get::<PlayerBodyState>(entity) {
                if existing.owner != owner {
                    return Err(invalid(format!(
                        "wire entity {:08X} is owned by {:08X}, not {:08X}",
                        id.entity, existing.owner, owner
                    )));
                }
            }
        }
        if let Some(previous) = self
            .actors_index_mut()
            .players_by_owner
            .shift_remove(&owner)
        {
            let transfer_to = transfer_pets.then_some(id.entity);
            self.despawn_player_handle_inner(previous, transfer_to);
        }
        self.actors_index_mut()
            .player_generations
            .insert(owner, id.generation);
        self.actors_index_mut()
            .latest_wire_generations
            .insert(id.entity, id.generation);
        state.mover.set_authored_facing(None);
        if let Some(runtime) = state.runtime.as_mut() {
            if let Some(frame) = self.owner_startup_spatial_frame(owner) {
                runtime.set_spatial_frame(frame);
            }
            state.mover.set_authored_facing(runtime.authored_facing());
        }
        if let Some(name) = self.actors_index().player_names.get(&owner) {
            state.name = name.clone();
        }
        // Keep the template for peers that start observing after this event.
        let observer_create = state.observer_create.clone();
        let spawn_frame = state.frame;
        let spawn_hero = state.hero;
        let spawn_skin = state.selected_model.map_or(0, |(_, skin)| skin);
        let spawn_team = state.team;
        let spawn_name = state.name.clone();
        let entity = self.world.spawn(state).id();
        let handle = PlayerBodyHandle { entity, id };
        self.actors_index_mut()
            .players_by_wire
            .insert(id.entity, entity);
        self.actors_index_mut().entity_registry.register(
            id.entity,
            entity,
            crate::sim_ecs::CombatActorKind::Player,
        );
        self.actors_index_mut()
            .players_by_owner
            .insert(owner, handle);
        self.config_mut().player_targets_active = true;
        self.services_mut().scoreboard.register_player(
            owner,
            spawn_team,
            spawn_hero,
            spawn_name,
            f64::from(spawn_frame) * crate::game_clock::TICK_PERIOD.as_secs_f64(),
        );
        if let Some(update) = observer_create {
            self.events_mut()
                .player_events
                .push(PlayerBodyEvent::Created {
                    owner,
                    id,
                    update: Box::new(update),
                });
        }
        if spawn_voice != PlayerSpawnVoice::None {
            self.queue_hero_lifecycle_voice(
                id,
                entity,
                spawn_hero,
                spawn_skin,
                spawn_team,
                spawn_frame,
                spawn_voice,
            );
        }
        #[cfg(feature = "lua-mods")]
        self.mod_on_player_spawn(id, spawn_frame);
        #[cfg(not(feature = "lua-mods"))]
        let _ = spawn_frame;
        self.debug_assert_player_invariants();
        Ok(handle)
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_hero_lifecycle_voice(
        &mut self,
        speaker_id: BodyId,
        speaker_entity: bevy_ecs::entity::Entity,
        hero: u64,
        skin: u64,
        team: u8,
        frame: u32,
        voice: PlayerSpawnVoice,
    ) {
        let stimulus = match voice {
            PlayerSpawnVoice::None => return,
            PlayerSpawnVoice::HeroSelect => crate::actor_voice::STIMULUS_HERO_SELECT,
            PlayerSpawnVoice::Respawn => crate::actor_voice::STIMULUS_RESPAWN,
        };
        let Some(catalog) = self
            .spatial()
            .spatial_queries
            .as_ref()
            .and_then(|queries| queries.actor_voice.as_deref())
        else {
            return;
        };
        let ally_heroes: Vec<u64> = self
            .actors_index()
            .players_by_wire
            .values()
            .filter_map(|&entity| self.world.get::<PlayerBodyState>(entity))
            .filter(|player| player.id != speaker_id && player.team == team)
            .map(|player| player.hero)
            .collect();
        let ctx = crate::actor_voice::VoiceContext {
            map: self.config().map_guid,
            target_hero: None,
            ally_heroes: &ally_heroes,
        };
        let mut seed = (frame as usize)
            .wrapping_add(speaker_id.entity as usize)
            .wrapping_add(speaker_id.generation as usize);
        let Some((resolved_stimulus, line)) = catalog
            .stimulus_options(hero, skin, stimulus)
            .and_then(|options| {
                options.choose_with_context(&ctx, &mut |count| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (seed >> 16) % count
                })
            })
        else {
            return;
        };
        let source = crate::script_init::RoomBodyIdentity {
            wire: speaker_id.entity,
            generation: speaker_entity.to_bits(),
        };
        let listeners: Vec<(u32, bevy_ecs::entity::Entity)> = self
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
            self.events_mut().player_cues.push(super::PlayerRoomCue {
                owner,
                listener,
                source,
                notice: CombatNotice::Voice {
                    anchor: speaker_id.entity,
                    speaker: speaker_id.entity,
                    listener: listener_wire,
                    stimulus: resolved_stimulus,
                    line,
                },
            });
        }
    }

    fn debug_assert_player_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        debug_assert_eq!(
            self.actors_index().players_by_owner.len(),
            self.actors_index().players_by_wire.len()
        );
        for (&owner, &handle) in &self.actors_index().players_by_owner {
            let state = self
                .world
                .get::<PlayerBodyState>(handle.entity)
                .expect("players_by_owner references missing ECS entity");
            debug_assert_eq!(state.owner, owner);
            debug_assert_eq!(state.id, handle.id);
            debug_assert_eq!(
                self.actors_index()
                    .players_by_wire
                    .get(&handle.id.entity)
                    .copied(),
                Some(handle.entity)
            );
        }
    }

    fn despawn_player_handle(&mut self, handle: PlayerBodyHandle) -> bool {
        self.despawn_player_handle_inner(handle, None)
    }

    fn despawn_player_handle_inner(
        &mut self,
        handle: PlayerBodyHandle,
        transfer_pets_to: Option<u32>,
    ) -> bool {
        let Some(state) = self.world.get::<PlayerBodyState>(handle.entity) else {
            return false;
        };
        if state.id != handle.id {
            return false;
        }
        let owner = state.owner;
        let id = state.id;
        // A replaced or removed body retires the mines it deployed.
        super::mine_room::retire_body_mines_ecs(&mut self.world, id.entity);
        if self.actors_index().players_by_wire.get(&id.entity).copied() == Some(handle.entity) {
            self.actors_index_mut()
                .players_by_wire
                .shift_remove(&id.entity);
            self.events_mut()
                .scripted_health
                .retain(|update| update.entity != id.entity);
            self.events_mut()
                .observer_player_health
                .retain(|(_, update)| update.entity != id.entity);
        }
        if self
            .actors_index()
            .players_by_owner
            .get(&owner)
            .is_some_and(|current| *current == handle)
        {
            self.actors_index_mut()
                .players_by_owner
                .shift_remove(&owner);
        }
        self.remove_actor_status(id.entity);
        for key in self.status_script_keys_for_wire(id.entity) {
            if let Some(e) = self.find_status_script_entity(key.0, key.1) {
                let _ = self.world.despawn(e);
            }
        }
        Arc::make_mut(&mut self.actors_index_mut().retired_entity_ids).insert(id.entity);
        if let Some(new_owner) = transfer_pets_to {
            self.transfer_owner_pets_and_deployables(id.entity, new_owner);
        } else {
            self.retire_owner_pets_and_deployables(id.entity);
        }
        self.world.despawn(handle.entity);
        self.events_mut()
            .player_events
            .push(PlayerBodyEvent::Retired { owner, id });
        self.debug_assert_player_invariants();
        true
    }

    pub fn retire_player_body(&mut self, id: BodyId) -> bool {
        let Some(&entity) = self.actors_index().players_by_wire.get(&id.entity) else {
            return false;
        };
        self.despawn_player_handle(PlayerBodyHandle { entity, id })
    }

    pub fn retire_player_owner(&mut self, owner: u32) -> Option<BodyId> {
        let handle = self
            .actors_index_mut()
            .players_by_owner
            .shift_remove(&owner)?;
        #[cfg(feature = "lua-mods")]
        {
            let tick = self.spatial().spatial_frame.as_ref().map_or(0, |(t, _)| *t);
            self.mod_on_player_leave(owner, handle.id, tick);
        }
        self.despawn_player_handle(handle).then_some(handle.id)
    }

    pub fn clear_players(&mut self) {
        let handles: Vec<_> = self
            .actors_index()
            .players_by_owner
            .values()
            .copied()
            .collect();
        for handle in handles {
            self.despawn_player_handle(handle);
        }
        self.debug_assert_player_invariants();
    }

    /// Drop VM-owned effects while keeping the body's vitals and completed shots.
    pub fn clear_player_runtime(&mut self, id: BodyId) -> bool {
        let Some(state) = self.player_body_mut(id) else {
            return false;
        };
        let frame = state.mover.pose().frame.unwrap_or(state.frame);
        state.mover.track_modifiers(frame, &BTreeMap::new());
        state.mover.set_cinematic_aim(None);
        state.mover.set_pitch_lock(None);
        state.mover.set_surface_target_mode(None);
        state.mover.set_authored_facing(None);
        state.mover.clear_pending_script_motion();
        if let Some(mut runtime) = state.runtime.take() {
            state.runtime_halted = true;
            state.halted_vitals = runtime.take_vitals();
            if let Some(vitals) = &mut state.halted_vitals {
                vitals.clear_named_pools();
            }
        }
        state.fields.clear();
        state.launches.clear();
        true
    }

    fn retire_faulted_player_script(&mut self, id: BodyId) {
        if self.clear_player_runtime(id) {
            if let Some(owner) = self.player_body(id).map(|state| state.owner) {
                self.events_mut()
                    .player_events
                    .push(PlayerBodyEvent::ScriptHalted {
                        owner,
                        id,
                        health: None,
                    });
            }
        }
    }

    pub fn player_body(&self, id: BodyId) -> Option<&PlayerBodyState> {
        let &entity = self.actors_index().players_by_wire.get(&id.entity)?;
        let state = self.world.get::<PlayerBodyState>(entity)?;
        (state.id == id).then_some(state)
    }

    pub fn player_body_mut(&mut self, id: BodyId) -> Option<&mut PlayerBodyState> {
        let &entity = self.actors_index().players_by_wire.get(&id.entity)?;
        let state = self.world.get_mut::<PlayerBodyState>(entity)?.into_inner();
        (state.id == id).then_some(state)
    }

    pub fn player_body_by_owner(&self, owner: u32) -> Option<&PlayerBodyState> {
        let handle = *self.actors_index().players_by_owner.get(&owner)?;
        let state = self.world.get::<PlayerBodyState>(handle.entity)?;
        (state.id == handle.id).then_some(state)
    }

    pub fn player_body_by_owner_mut(&mut self, owner: u32) -> Option<&mut PlayerBodyState> {
        let handle = *self.actors_index().players_by_owner.get(&owner)?;
        let state = self
            .world
            .get_mut::<PlayerBodyState>(handle.entity)?
            .into_inner();
        (state.id == handle.id).then_some(state)
    }

    pub fn player_handle_for_wire(&self, wire: u32) -> Option<BodyId> {
        let &entity = self.actors_index().players_by_wire.get(&wire)?;
        let state = self.world.get::<PlayerBodyState>(entity)?;
        Some(state.id)
    }

    pub fn player_body_generation_current(&self, body: BodyId) -> bool {
        if let Some(&entity) = self.actors_index().players_by_wire.get(&body.entity) {
            return self
                .world
                .get::<PlayerBodyState>(entity)
                .is_some_and(|state| state.id == body);
        }
        !self
            .actors_index()
            .latest_wire_generations
            .contains_key(&body.entity)
    }

    pub fn take_player_events(&mut self) -> Vec<PlayerBodyEvent> {
        let mut events = std::mem::take(&mut self.events_mut().player_events);
        events.retain_mut(|event| {
            let PlayerBodyEvent::ScriptHalted { id, health, .. } = event else {
                return true;
            };
            let Some(state) = self
                .player_body_mut(*id)
                .filter(|state| state.runtime.is_none())
            else {
                return false;
            };
            // Combat can consume and publish a newer cumulative health update
            // after the halt. Collect only changes still pending at the drain.
            *health = state.take_health_update();
            true
        });
        events
    }

    pub fn take_player_deaths(&mut self) -> Vec<PlayerDeath> {
        std::mem::take(&mut self.events_mut().player_deaths)
    }

    pub fn record_observer_player_health(&mut self, owner: u32, update: EntityUpdate) {
        self.events_mut()
            .observer_player_health
            .push((owner, update));
    }

    pub fn take_observer_player_health(&mut self) -> Vec<(u32, EntityUpdate)> {
        std::mem::take(&mut self.events_mut().observer_player_health)
    }

    pub fn schedule_player_respawn(&mut self, body: BodyId, due: Duration) {
        if let Some(state) = self.player_body_mut(body) {
            if !state.alive() && state.respawn_at.is_none() {
                state.respawn_at = Some(due);
            }
        }
    }

    pub fn pending_player_respawn(&self, body: BodyId) -> Option<Duration> {
        self.player_body(body)
            .filter(|state| !state.alive())
            .and_then(|state| state.respawn_at)
    }

    pub fn is_player_respawn_due(&self, body: BodyId, now: Duration) -> bool {
        self.pending_player_respawn(body)
            .is_some_and(|due| now >= due)
    }

    pub fn clear_player_respawn(&mut self, body: BodyId) {
        if let Some(state) = self.player_body_mut(body) {
            state.respawn_at = None;
        }
    }

    pub fn set_player_activity(&mut self, id: BodyId, activity: OwnerRoomActivity) {
        let Some(runtime) = self
            .player_body_mut(id)
            .and_then(|state| state.runtime.as_mut())
        else {
            return;
        };
        runtime.set_room_activity(activity);
        if runtime
            .snapshot()
            .is_some_and(crate::script_init::Snapshot::initialization_complete)
        {
            if let Err(error) = runtime.set_encounter_active(activity.encounter_active()) {
                eprintln!(
                    "Owner encounter admission failed for {:08x}: {error}",
                    id.entity
                );
            }
        }
    }

    pub fn deliver_coalesced_hits(&mut self, owner: u32, hits: &[BotHit]) {
        let mut merged: Vec<AppliedDamage> = Vec::new();
        for hit in hits {
            if let Some(existing) = merged.iter_mut().find(|d| {
                d.source == hit.damage.source
                    && d.target_facts.target == hit.damage.target_facts.target
            }) {
                existing.amount += hit.damage.amount;
                for loss in &hit.damage.named_pool_losses {
                    if let Some(prev) = existing
                        .named_pool_losses
                        .iter_mut()
                        .find(|l| l.identifier == loss.identifier)
                    {
                        prev.amount += loss.amount;
                    } else {
                        existing.named_pool_losses.push(loss.clone());
                    }
                }
            } else {
                merged.push(hit.damage.clone());
            }
        }
        for damage in merged {
            self.deliver_applied_damage(owner, damage);
        }
    }

    pub fn deliver_applied_damage(&mut self, owner: u32, damage: AppliedDamage) {
        if let Some(state) = self.player_body_by_owner_mut(owner) {
            if state.id.entity == damage.source {
                if let Some(runtime) = &mut state.runtime {
                    if let Err(error) = runtime.receive_applied_damage(damage) {
                        eprintln!(
                            "Owner damage event failed for {:08x}: {error}",
                            state.id.entity
                        );
                    }
                }
            }
        }
    }

    pub fn deliver_applied_damage_by_wire(&mut self, damage: AppliedDamage) {
        if let Some(id) = self.player_handle_for_wire(damage.source) {
            if let Some(owner) = self.player_body(id).map(|body| body.owner) {
                self.deliver_applied_damage(owner, damage);
            }
        }
    }
}

mod combat;
use combat::invalid;
