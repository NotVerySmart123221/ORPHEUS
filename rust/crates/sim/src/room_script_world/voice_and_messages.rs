//! Voice playback, room cues, cross-entity messages, script spawning,
//! and encounter director entity creation for [`super::ecs_host::RoomScriptWorld`].

use std::sync::Arc;

use super::RoomScriptWorld;
use crate::{
    game_bots::BotWalk,
    game_combat::{
        ActorVoiceQuery, ENCOUNTER_INSTANCE, RoomEventsOutboxResource,
        extract_play_script_stun_ticks,
    },
    pve_encounter::{
        messages::{DefenderMessage, ENCOUNTER_RESULT, POST_MATCH_COMPLETE},
        voice::{
            VICTORY_CUE, VoiceRequest, gate_cue, gate_lines, select_line, victory_cue, victory_line,
        },
    },
    script_enemy::{EnemyGate, EnemySpawn, SceneMessage},
    script_expr::valid_entity,
    script_graph::Node,
    script_init::*,
    script_voice::{IntroCue, Stimulus},
    script_wire::{Value, Variables},
    world::GAME_MODE_ENTITY,
};

impl RoomScriptWorld<'_> {
    pub(super) fn ecs_send_message(
        &mut self,
        source: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_send_message(source, target, message, parameters);
        }
        if self.owner_input().is_some() {
            return self.owner_send_message(source, target, message, parameters);
        }
        if let Some(gate) = self.gate_mut() {
            if target != GAME_MODE_ENTITY {
                return false;
            }
            gate.messages.push(SceneMessage {
                target,
                message,
                parameters: parameters.clone(),
            });
            return true;
        }
        if let Some(enc) = self.encounter() {
            if target != enc.gate.entity {
                return false;
            }
            self.world
                .resource_mut::<RoomEventsOutboxResource>()
                .scene_messages
                .push(SceneMessage {
                    target,
                    message,
                    parameters: parameters.clone(),
                });
            return true;
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if source.entity != sub.entity || sub.dead {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        if frame.is_retired(target) {
            return true;
        }
        let Some(outbox) = self.requests_mut() else {
            return false;
        };
        outbox.script_requests.queue_authored_message(
            frame,
            target,
            crate::script_init::RoomMessage {
                id: message,
                parameters: parameters.clone(),
            },
        )
    }

    fn persistent_message_site_owned(&self, site: Site) -> bool {
        if self.owner_input().is_some() {
            self.is_owner_site(site)
        } else {
            self.subject_comp().is_some_and(|s| site.entity == s.entity)
        }
    }

    pub(super) fn ecs_persistent_message_policy(
        &self,
        site: Site,
    ) -> Option<crate::script_init::PersistentMessagePolicy> {
        self.persistent_message_site_owned(site)
            .then_some(crate::script_init::PersistentMessagePolicy::DEDICATED_SERVER)
    }

    pub(super) fn ecs_persistent_message_identity(&self, entity: u32) -> Option<u64> {
        let frame = self.spatial_frame()?;
        (!frame.is_retired(entity))
            .then(|| frame.body_generation(entity))
            .flatten()
    }

    pub(super) fn ecs_publish_persistent_message(
        &mut self,
        site: Site,
        sender: crate::script_init::PersistentMessageSender,
    ) -> bool {
        if !self.persistent_message_site_owned(site) || sender.token.site != site {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        match (frame.as_deref(), self.requests_mut()) {
            (Some(frame), Some(outbox)) => outbox
                .script_requests
                .publish_persistent_message(frame, sender),
            _ => false,
        }
    }

    pub(super) fn ecs_clear_persistent_message(
        &mut self,
        site: Site,
        token: crate::script_init::PersistentMessageToken,
    ) -> bool {
        if !self.persistent_message_site_owned(site) || token.site != site {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        match (frame.as_deref(), self.requests_mut()) {
            (Some(frame), Some(outbox)) => outbox
                .script_requests
                .clear_persistent_message(frame, token),
            _ => false,
        }
    }

    pub(super) fn ecs_persistent_message_candidates(
        &self,
        site: Site,
        topic: u32,
        flags: u32,
    ) -> Option<Vec<crate::script_init::PersistentMessageSender>> {
        self.persistent_message_site_owned(site).then(|| {
            self.spatial_frame()
                .map(|frame| frame.message_state_candidates(site, topic, flags))
                .unwrap_or_default()
        })
    }

    pub(super) fn ecs_route_game_message(
        &mut self,
        site: Site,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_route_game_message(site, message, parameters);
        }
        if self.owner_input().is_some() {
            return self.owner_route_game_message(site, message, parameters);
        }
        let Some(gate_entity) = self.encounter().map(|e| e.gate.entity) else {
            return false;
        };
        if let Some(request) = DefenderMessage::victory_view(site, message, parameters) {
            return crate::game_combat::queue_defender_message_in_world(self.world, request);
        }
        if (site.entity, message) == (GAME_MODE_ENTITY, POST_MATCH_COMPLETE)
            && parameters.is_empty()
        {
            if let Some(enc) = self.encounter_mut() {
                enc.screens_complete = true;
            }
            return true;
        }
        if (site.entity, message) == (GAME_MODE_ENTITY, ENCOUNTER_RESULT) {
            if parameters.len() != 4
                || ![0x3ae, 0x3ad, 0x3b4, 0x3b5]
                    .into_iter()
                    .all(|id| parameters.contains_key(&id))
                || !crate::game_combat::queue_defender_message_in_world(
                    self.world,
                    DefenderMessage {
                        target: None,
                        source: site.entity,
                        message,
                        parameters: parameters.clone(),
                    },
                )
            {
                return false;
            }
            self.world
                .resource_mut::<RoomEventsOutboxResource>()
                .scene_messages
                .push(SceneMessage {
                    target: gate_entity,
                    message,
                    parameters: parameters.clone(),
                });
            crate::game_combat::queue_enemy_result_in_world(self.world, parameters);
            return true;
        }
        if site.entity == GAME_MODE_ENTITY && message == 0x0240_0000_0000_06ae {
            self.world
                .resource_mut::<RoomEventsOutboxResource>()
                .scene_messages
                .push(SceneMessage {
                    target: gate_entity,
                    message,
                    parameters: parameters.clone(),
                });
            let _ = crate::game_combat::queue_defender_message_in_world(
                self.world,
                DefenderMessage {
                    target: None,
                    source: site.entity,
                    message,
                    parameters: parameters.clone(),
                },
            );
            return true;
        }
        site.entity == GAME_MODE_ENTITY
            && parameters.is_empty()
            && DefenderMessage::authored(site, message).is_some_and(|msg| {
                crate::game_combat::queue_defender_message_in_world(self.world, msg)
            })
    }

    pub(super) fn ecs_queue_mode_action(&mut self, site: Site) -> bool {
        if self.encounter().is_none()
            || (site.entity, site.instance) != (GAME_MODE_ENTITY, ENCOUNTER_INSTANCE)
        {
            return false;
        }
        if let Some(enc) = self.encounter_mut() {
            enc.result_action.get_or_insert(site);
            return true;
        }
        false
    }

    pub(super) fn ecs_create_entity(
        &mut self,
        site: Site,
        request: &EntityCreation,
    ) -> Result<Option<u32>, String> {
        let Some((gate, spawner)) = self
            .encounter()
            .map(|e| (e.gate.clone(), e.spawner.clone()))
        else {
            return Ok(None);
        };
        if site.entity != GAME_MODE_ENTITY {
            return Err("unsupported scene entity creation site".into());
        }
        let spawner = spawner.ok_or("missing prepared enemy creation services")?;
        let CreationKind::Hero { hero, .. } = &request.kind else {
            return Err("encounter creation requires an authored hero".into());
        };
        let definition = crate::npc_catalog::encounter_definition(
            spawner.catalog.as_deref(),
            &spawner.graphs,
            &spawner.heroes,
            *hero,
        )
        .map_err(|error| error.to_string())?;
        let mover = spawner.movers.for_body(Some(definition.body));
        crate::game_combat::create_enemy_in_world(
            self.world,
            EnemySpawn {
                graphs: Arc::clone(&spawner.graphs),
                codecs: Arc::clone(&spawner.codecs),
                definition: &definition,
                request,
                mode: spawner.mode,
                mode_variables: Arc::clone(&spawner.mode_variables),
                tick: spawner.tick,
                walk: BotWalk::from_mover(
                    mover.run_forward,
                    mover.accel_ground,
                    mover.decel_ground_base,
                ),
                gate: Some(EnemyGate {
                    entity: gate.entity,
                    position: gate.position,
                }),
            },
        )
        .map(Some)
    }

    pub(super) fn ecs_creation_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.encounter()?.anchors.position(entity)
    }

    pub(super) fn ecs_encounter_body_alive(&self, entity: u32) -> Option<bool> {
        self.encounter()?;
        Some(crate::game_combat::encounter_body_alive_in_world(
            self.world, entity,
        ))
    }

    pub(super) fn ecs_play_script(&mut self, site: Site, target: u32, request: PlayScript) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_play_script(site, target, request);
        }
        if self.owner_input().is_some() {
            return self.owner_play_script(site, target, request);
        }
        if self.encounter().is_some() {
            return crate::game_combat::queue_encounter_wave_in_world(
                self.world, site, target, request,
            );
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || sub.dead {
            return false;
        }
        let entity = sub.entity;
        let owner = sub.owner;
        if owner != 0 {
            // Deployable/pet stun play_script dispatch.
            let graphs = Arc::clone(&self.env().graphs);
            if target != entity && valid_entity(target) {
                if let Some(ticks) = extract_play_script_stun_ticks(&graphs, &request) {
                    let frame = self.env().spatial_frame.clone();
                    if let (Some(frame), Some(outbox)) = (frame.as_deref(), self.requests_mut()) {
                        let _ = outbox.script_requests.queue_stun(frame, target, ticks);
                    }
                }
            }
            return graphs.is_client_only_graph(request.graph)
                || graphs.graph(request.graph).is_some();
        }
        if target == entity {
            if let Some(ai) = self.ai_control_mut() {
                if ai.pending_self_play_scripts.len() < MAX_INIT_WORK {
                    ai.pending_self_play_scripts.push((site, request));
                    return true;
                }
            }
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut().is_some_and(|o| {
            o.script_requests
                .queue_play_script(frame, site, target, request)
        })
    }

    pub(super) fn ecs_queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_queue_room_message(site, target, message);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || sub.dead {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut()
            .is_some_and(|o| o.script_requests.queue_message(frame, target, message))
    }

    pub(super) fn ecs_queue_room_cue(&mut self, site: Site, targets: &[u32], cue: RoomCue) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_queue_room_cue(site, targets, cue);
        }
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        if site.entity != sub.entity || sub.dead {
            return false;
        }
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return false;
        };
        self.requests_mut().is_some_and(|o| {
            o.script_requests
                .queue_cue(frame, site.entity, targets, cue)
        })
    }

    pub(super) fn ecs_queue_equipped_voice(
        &mut self,
        site: Site,
        slot: usize,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> bool {
        if self.owner_input().is_some() {
            return self.owner_queue_equipped_voice(site, slot, choose);
        }
        false
    }

    pub(super) fn ecs_actor_voice_available(&self, site: Site) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        site.entity == sub.entity
            && !sub.dead
            && self
                .spatial_frame()
                .is_some_and(|frame| frame.actor_voice_available(site.entity))
    }

    pub(super) fn ecs_queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.ecs_queue_actor_voice_with_audience(site, criterion, site.entity, None, None, choose);
    }

    pub(super) fn ecs_queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        let frame = self.env().spatial_frame.clone();
        let Some(frame) = frame.as_deref() else {
            return;
        };
        let Some(generation) = frame.actor_identity(speaker) else {
            return;
        };
        let tick = self.pose().and_then(|p| p.movement.frame).unwrap_or(0);
        let cooldown_key = (criterion, generation);
        if tick > 0
            && self.subject_comp().is_some_and(|sub| {
                sub.voice_cooldowns
                    .get(&cooldown_key)
                    .is_some_and(|&last| tick.saturating_sub(last) < 90)
            })
        {
            return;
        }
        if let Some((cue, listeners)) = frame.actor_voice_request_with_audience(
            speaker,
            ActorVoiceQuery::Criterion(criterion),
            subject,
            audience,
            choose,
        ) {
            let queued = self.requests_mut().is_some_and(|outbox| {
                outbox.script_requests.queue_speaker_cue(
                    frame,
                    site.entity,
                    speaker,
                    &listeners,
                    cue,
                )
            });
            if queued && tick > 0 {
                if let Some(sub) = self.subject_comp_mut() {
                    sub.voice_cooldowns
                        .retain(|_, last| tick.saturating_sub(*last) < 90);
                    sub.voice_cooldowns.insert(cooldown_key, tick);
                }
            }
        }
    }

    pub(super) fn ecs_voice_context(&self, site: Site) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_voice_context(site);
        }
        let sub = self.subject_comp()?;
        (crate::script_expr::valid_entity(sub.entity) && site.entity == sub.entity)
            .then(|| self.ecs_actor_voice_available(site))
    }

    pub(super) fn ecs_voice_manager(&self, site: Site) -> Option<bool> {
        self.ecs_voice_context(site)
    }

    pub(super) fn ecs_voice_clock(&self, site: Site, now_ms: u64) -> Option<f64> {
        self.ecs_voice_context(site)
            .filter(|&ok| ok)
            .map(|_| now_ms as f64 / 1000.0)
    }

    pub(super) fn ecs_voice_stimulus(&self, site: Site, guid: u64) -> Option<Option<Stimulus>> {
        if self.npc_pair().is_some() {
            return self.npc_voice_stimulus(site, guid);
        }
        if !self.ecs_actor_voice_available(site) {
            return None;
        }
        let playable = self
            .spatial_frame()
            .is_some_and(|frame| frame.actor_voice_has_stimulus(site.entity, guid));
        Some(playable.then_some(Stimulus {
            guid,
            playable: true,
            mode: false,
        }))
    }

    pub(super) fn ecs_voice_allow(&self, site: Site, stimulus: Stimulus) -> Option<bool> {
        if self.npc_pair().is_some() {
            return self.npc_voice_allow(site, stimulus);
        }
        self.ecs_actor_voice_available(site)
            .then_some(stimulus.playable)
    }

    pub(super) fn ecs_voice_actor_required(&self, _site: Site, stimulus: Stimulus) -> bool {
        if self.npc_pair().is_some() {
            return self.npc_voice_actor_required(stimulus);
        }
        false
    }

    pub(super) fn ecs_voice_submit(
        &mut self,
        site: Site,
        stimulus: Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        if self.npc_pair().is_some() {
            return self.npc_voice_submit(site, stimulus, targets, actor);
        }
        if !self.ecs_actor_voice_available(site) {
            return Ok(None);
        }
        if !targets.is_empty() && !targets.contains(&site.entity) {
            return Ok(Some(0));
        }
        let pick = {
            let Some(sub) = self.subject_comp_mut() else {
                return Ok(None);
            };
            let p = sub.voice_variant_counter;
            sub.voice_variant_counter = sub.voice_variant_counter.wrapping_add(1);
            p
        };
        let frame = self.env().spatial_frame.clone();
        let Some((cue, listeners)) = frame.as_deref().and_then(|frame| {
            frame.actor_voice_request(
                site.entity,
                ActorVoiceQuery::Stimulus(stimulus.guid),
                &mut |count| pick % count,
            )
        }) else {
            return Ok(Some(0));
        };
        Ok(Some(u32::from(
            self.ecs_queue_room_cue(site, &listeners, cue),
        )))
    }

    pub(super) fn ecs_voice_duration(
        &self,
        site: Site,
        handle: u32,
        guid: u64,
        mode: bool,
    ) -> Option<f64> {
        if self.npc_pair().is_some() {
            return self.npc_voice_duration(site, handle, guid, mode);
        }
        if !self.ecs_actor_voice_available(site) || handle == 0 {
            return None;
        }
        Some(
            self.spatial_frame()
                .and_then(|frame| frame.voice_line_duration(guid))
                .unwrap_or(1.0),
        )
    }

    pub(super) fn ecs_voice_part(&self, site: Site, _number: u16) -> Option<f64> {
        if self.npc_pair().is_some() {
            return self.npc_voice_context(site).map(|_| 0.0);
        }
        self.ecs_actor_voice_available(site).then_some(0.0)
    }

    pub(super) fn ecs_boss_intro_cue(&self, node: &Node) -> Option<IntroCue> {
        if self.npc_pair().is_some() {
            return crate::pve_encounter::voice::intro_cue(node);
        }
        None
    }

    pub(super) fn ecs_play_boss_intro_voice(&mut self, site: Site, cue: IntroCue) -> Option<u64> {
        if self.npc_pair().is_some() {
            return self.npc_play_boss_intro_voice(site, cue);
        }
        None
    }

    pub(super) fn ecs_is_victory_voice(&self, node: &Node) -> bool {
        self.encounter().is_some() && victory_cue(node)
    }

    pub(super) fn ecs_play_victory_voice(&mut self, site: Site, actor: &Value) -> Option<u64> {
        if self.encounter().is_none() || site.entity != GAME_MODE_ENTITY {
            return None;
        }
        let hero = match *actor {
            Value::Entity(entity) => {
                crate::game_combat::encounter_enemy_hero_in_world(self.world, entity)
            }
            Value::Asset(hero) => Some(hero),
            _ => None,
        };
        let (line, duration) = victory_line(hero);
        self.world
            .resource_mut::<RoomEventsOutboxResource>()
            .mode_voice_requests
            .push(VoiceRequest {
                anchor: GAME_MODE_ENTITY,
                speaker: GAME_MODE_ENTITY,
                stimulus: VICTORY_CUE,
                line,
            });
        Some(duration)
    }

    pub(super) fn ecs_gate_voice_cue(&self, node: &Node) -> Option<u64> {
        self.gate().and_then(|_| gate_cue(node))
    }

    pub(super) fn ecs_play_gate_voice(
        &mut self,
        site: Site,
        stimulus: u64,
        attacker: Option<u32>,
    ) -> Option<u64> {
        let gate_entity = self.gate()?.entity;
        if site.entity != gate_entity || self.gate()?.voice_requests.len() >= MAX_INIT_WORK {
            return None;
        }
        let attacker_hero = attacker.and_then(|entity| {
            crate::game_combat::encounter_enemy_hero_in_world(self.world, entity)
        });
        let gate = self.gate_mut()?;
        let (line, duration_ms) = select_line(
            gate_lines(stimulus, attacker_hero),
            gate_entity,
            &mut gate.voice_variation,
        )?;
        gate.voice_requests.push(VoiceRequest {
            anchor: gate_entity,
            speaker: GAME_MODE_ENTITY,
            stimulus,
            line,
        });
        Some(duration_ms)
    }
}
