//! Deferred script operations for generation-checked room bodies.

use super::{
    BotState, CombatError, EliminationStreak, PlayerBodyState, RoomSimulation, RoomSpatialFrame,
    SampledBody, Vec3, health::HealthEffect,
};
use crate::{
    game_combat_messages::CombatNotice,
    game_hitscan::ImpactGeometry,
    game_replication::BodyId,
    script_init::{RoomBodyIdentity, RoomCue, RoomCueSpeaker, RoomMessage},
    vitals::Death,
    world::GAME_MODE_ENTITY,
};
use bevy_ecs::entity::Entity;
use std::{collections::HashSet, time::Duration};

pub(super) const MAX_BODY_SCRIPT_REQUESTS: usize = 64;

#[derive(Clone, Copy)]
pub(super) struct ActorHealthSnapshot {
    pub(super) total: f64,
    pub(super) max_total: f64,
    pub(super) health: f64,
    pub(super) max_health: f64,
    pub(super) armour: f64,
    pub(super) max_armour: f64,
    pub(super) shields: f64,
    pub(super) max_shields: f64,
}

impl ActorHealthSnapshot {
    pub(super) fn from_vitals(vitals: &crate::vitals::Vitals) -> Self {
        use crate::vitals::PoolKind;
        Self {
            total: vitals.total(),
            max_total: vitals.maximum(),
            health: vitals.amount(Some(PoolKind::Health), false),
            max_health: vitals.amount(Some(PoolKind::Health), true),
            armour: vitals.amount(Some(PoolKind::Armour), false),
            max_armour: vitals.amount(Some(PoolKind::Armour), true),
            shields: vitals.amount(Some(PoolKind::Shields), false),
            max_shields: vitals.amount(Some(PoolKind::Shields), true),
        }
    }

    pub(super) fn amount(self, kind: Option<crate::vitals::PoolKind>, maximum: bool) -> f64 {
        use crate::vitals::PoolKind;
        match (kind, maximum) {
            (None, false) => self.total,
            (None, true) => self.max_total,
            (Some(PoolKind::Health), false) => self.health,
            (Some(PoolKind::Health), true) => self.max_health,
            (Some(PoolKind::Armour), false) => self.armour,
            (Some(PoolKind::Armour), true) => self.max_armour,
            (Some(PoolKind::Shields), false) => self.shields,
            (Some(PoolKind::Shields), true) => self.max_shields,
        }
    }
}

#[derive(Clone)]
pub(super) struct RoomScriptTarget {
    pub(super) entity: Entity,
    pub(super) pet_owner: Option<u32>,
    pub(super) creator_body: Option<u32>,
    pub(super) hero: u64,
    pub(super) controller: Option<u32>,
    pub(super) model: Option<(u64, u64)>,
    pub(super) candidate_index: Option<usize>,
    pub(super) position: Vec3,
    pub(super) angles: [i32; 2],
    pub(super) velocity: Vec3,
    pub(super) eye_position: Option<Vec3>,
    pub(super) filter_flags: Option<u64>,
    pub(super) script_state: crate::script_entity_state::EntityScriptState,
    pub(super) health: bool,
    pub(super) health_snapshot: Option<ActorHealthSnapshot>,
    pub(super) messages: bool,
    pub(super) cue_listener: bool,
    pub(super) voice: Option<(u64, u64)>,
}

pub enum ActorVoiceQuery {
    Criterion(u64),
    #[allow(dead_code)]
    OwnerDeath(u64),
    EquippedEffect(u64),
    Stimulus(u64),
}

#[derive(Clone, Copy)]
pub(super) struct DeathVoiceBody {
    pub(super) entity: Entity,
    pub(super) team: Option<u8>,
    pub(super) voice: (u64, u64),
    pub(super) listener: bool,
}

impl RoomSpatialFrame {
    pub fn actor_hero(&self, wire: u32) -> Option<u64> {
        self.script_targets
            .get(&wire)
            .map(|body| body.hero)
            .filter(|&hero| hero != 0)
    }

    pub fn actor_voice_available(&self, source: u32) -> bool {
        self.actor_voice.is_some()
            && self
                .script_targets
                .get(&source)
                .is_some_and(|body| body.voice.is_some())
    }

    pub fn actor_voice_has_stimulus(&self, source: u32, stimulus: u64) -> bool {
        let Some(catalog) = self.actor_voice.as_ref() else {
            return false;
        };
        let Some((_, source_body)) = self.actor_sample(source) else {
            return false;
        };
        let Some((hero, skin)) = source_body.voice else {
            return false;
        };
        catalog.stimulus_options(hero, skin, stimulus).is_some()
    }

    pub fn actor_voice_request(
        &self,
        source: u32,
        query: ActorVoiceQuery,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> Option<(RoomCue, Vec<u32>)> {
        self.actor_voice_request_with_audience(source, query, None, None, choose)
    }

    pub fn actor_voice_request_with_audience(
        &self,
        source: u32,
        query: ActorVoiceQuery,
        subject: Option<u32>,
        explicit_audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) -> Option<(RoomCue, Vec<u32>)> {
        let catalog = self.actor_voice.as_ref()?;
        let corpse = matches!(query, ActorVoiceQuery::OwnerDeath(_))
            .then(|| self.dead_voice.get(&source))
            .flatten();
        let (team, (hero, skin)) = if let Some(body) = corpse {
            (body.team, body.voice)
        } else {
            let (actor, body) = self.actor_sample(source)?;
            (actor.team, body.voice?)
        };
        let options = match query {
            ActorVoiceQuery::Criterion(criterion) | ActorVoiceQuery::OwnerDeath(criterion) => {
                catalog.options(hero, skin, criterion)
            }
            ActorVoiceQuery::EquippedEffect(effect) => catalog.equipped_options(hero, skin, effect),
            ActorVoiceQuery::Stimulus(stimulus) => catalog.stimulus_options(hero, skin, stimulus),
        }?;
        let mut listeners: Vec<_> = match explicit_audience {
            Some(audience) => {
                let mut seen = HashSet::with_capacity(audience.len());
                audience
                    .iter()
                    .copied()
                    .filter(|entity| {
                        seen.insert(*entity)
                            && self
                                .script_targets
                                .get(entity)
                                .is_some_and(|body| body.cue_listener)
                    })
                    .collect()
            }
            None => {
                let team_only = matches!(
                    query,
                    ActorVoiceQuery::Criterion(_) | ActorVoiceQuery::OwnerDeath(_)
                );
                self.candidates
                    .iter()
                    .filter(|listener| {
                        (!team_only
                            || listener.entity == source
                            || team.is_some() && team == listener.team)
                            && self
                                .script_targets
                                .get(&listener.entity)
                                .is_some_and(|body| body.cue_listener)
                    })
                    .map(|listener| listener.entity)
                    .collect()
            }
        };
        if corpse.is_some_and(|body| body.listener)
            && explicit_audience.is_none_or(|ids| ids.contains(&source))
        {
            listeners.push(source);
        }
        if listeners.is_empty() || listeners.len() > RoomCue::MAX_TARGETS {
            return None;
        }
        let ally_heroes: Vec<u64> = self
            .candidates
            .iter()
            .filter(|cand| cand.entity != source && team.is_some() && team == cand.team)
            .filter_map(|cand| self.script_targets.get(&cand.entity)?.voice.map(|(h, _)| h))
            .collect();
        let ctx = crate::actor_voice::VoiceContext {
            map: self.map_guid,
            target_hero: subject
                .and_then(|wire| self.script_targets.get(&wire)?.voice.map(|(hero, _)| hero)),
            ally_heroes: &ally_heroes,
        };
        let (stimulus, line) = options.choose_with_context(&ctx, choose)?;
        Some((
            RoomCue {
                stimulus,
                line,
                speaker: RoomCueSpeaker::Actor,
            },
            listeners,
        ))
    }
}

#[derive(Clone)]
pub struct RoomScriptRequest {
    wire: u32,
    entity: Entity,
    effect: ScriptEffect,
}

impl RoomScriptRequest {
    fn for_target(frame: &RoomSpatialFrame, wire: u32, effect: ScriptEffect) -> Option<Self> {
        let target = frame.script_targets.get(&wire)?;
        let supported = match &effect {
            ScriptEffect::Health(_, _)
            | ScriptEffect::Contact { .. }
            | ScriptEffect::Stun { .. } => target.health,
            ScriptEffect::Message(_)
            | ScriptEffect::AuthoredMessage(_)
            | ScriptEffect::PublishPersistentMessage(_)
            | ScriptEffect::ClearPersistentMessage(_)
            | ScriptEffect::SetEntityVariable { .. } => target.messages,
            ScriptEffect::Play { .. }
            | ScriptEffect::AttachAuraStatus { .. }
            | ScriptEffect::DetachAuraStatus { .. } => {
                target.messages && target.candidate_index.is_some()
            }
            ScriptEffect::Cue(..) => target.cue_listener,
            ScriptEffect::SpawnPet { .. }
            | ScriptEffect::DespawnPet { .. }
            | ScriptEffect::StartDuplicate { .. }
            | ScriptEffect::HackHealthPack { .. }
            | ScriptEffect::RecordStat { .. } => true,
        };
        supported.then_some(Self {
            wire,
            entity: target.entity,
            effect,
        })
    }
}

#[derive(Clone)]
enum ScriptEffect {
    Health(HealthEffect, crate::script_init::HitTags),
    Contact {
        source_frame: u32,
        instigator: Option<u32>,
        damage: f64,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
        impulse: Option<Vec3>,
    },
    Message(RoomMessage),
    AuthoredMessage(RoomMessage),
    PublishPersistentMessage(crate::script_init::PersistentMessageSender),
    ClearPersistentMessage(crate::script_init::PersistentMessageToken),
    Play {
        caller: crate::script_init::Site,
        request: crate::script_init::PlayScript,
        instigator: Entity,
    },
    Cue(RoomCue, Entity, u32, Entity, bool),
    SpawnPet {
        pet_id: u32,
        pet_owner: Option<u32>,
        pending_plays: Vec<(
            crate::script_init::Site,
            crate::script_init::PlayScript,
            Entity,
        )>,
        definition: u64,
        attach: Option<u32>,
        position: Vec3,
        yaw: i32,
        max_health: Option<f64>,
        local_offset: Option<Vec3>,
    },
    DespawnPet {
        pet_id: u32,
    },
    Stun {
        ticks: u32,
    },
    StartDuplicate {
        target_wire: u32,
        original_body: u64,
    },
    HackHealthPack {
        position: Vec3,
    },
    AttachAuraStatus {
        site: crate::script_init::Site,
        effect: u64,
        parameters: crate::script_wire::Variables,
    },
    DetachAuraStatus {
        site: crate::script_init::Site,
        effect: u64,
    },
    RecordStat {
        stat: u64,
        amount: f64,
    },
    SetEntityVariable {
        variable: u32,
        value: crate::script_wire::Value,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerRoomCue {
    pub owner: u32,
    pub listener: BodyId,
    pub source: RoomBodyIdentity,
    pub notice: CombatNotice,
}

#[derive(Clone, Default)]
pub struct RoomScriptRequests(Vec<RoomScriptRequest>);

impl RoomScriptRequests {
    fn work_len(&self) -> usize {
        self.0
            .iter()
            .map(|request| match &request.effect {
                ScriptEffect::SpawnPet { pending_plays, .. } => 1 + pending_plays.len(),
                _ => 1,
            })
            .sum()
    }
    pub fn queue_start_duplicate(
        &mut self,
        frame: &RoomSpatialFrame,
        owner_wire: u32,
        target_wire: u32,
        original_body: u64,
    ) -> bool {
        self.queue(
            frame,
            owner_wire,
            ScriptEffect::StartDuplicate {
                target_wire,
                original_body,
            },
        )
    }

    pub fn queue_entity_variable_write(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        variable: u32,
        value: crate::script_wire::Value,
    ) -> bool {
        self.queue(
            frame,
            wire,
            ScriptEffect::SetEntityVariable { variable, value },
        )
    }

    pub fn queue_health(&mut self, frame: &RoomSpatialFrame, wire: u32, delta: f64) -> bool {
        self.queue_health_with_tags(frame, wire, delta, crate::script_init::HitTags::EMPTY)
    }

    pub fn queue_health_with_tags(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        delta: f64,
        tags: crate::script_init::HitTags,
    ) -> bool {
        let Some(effect) = HealthEffect::from_delta(delta) else {
            return false;
        };
        self.queue(frame, wire, ScriptEffect::Health(effect, tags))
    }

    pub fn queue_attach_aura_status(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        site: crate::script_init::Site,
        effect: u64,
        parameters: crate::script_wire::Variables,
    ) -> bool {
        self.queue(
            frame,
            wire,
            ScriptEffect::AttachAuraStatus {
                site,
                effect,
                parameters,
            },
        )
    }

    pub fn queue_detach_aura_status(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        site: crate::script_init::Site,
        effect: u64,
    ) -> bool {
        self.queue(frame, wire, ScriptEffect::DetachAuraStatus { site, effect })
    }

    /// Admit every target into the body outbox, or leave existing work intact.
    pub fn queue_health_changes(
        &mut self,
        frame: &RoomSpatialFrame,
        changes: &[(u32, f64)],
    ) -> bool {
        self.queue_batch(
            frame,
            changes.iter().map(|&(wire, delta)| {
                Some((
                    wire,
                    ScriptEffect::Health(
                        HealthEffect::from_delta(delta)?,
                        crate::script_init::HitTags::EMPTY,
                    ),
                ))
            }),
        )
    }

    pub fn queue_contact_damage(
        &mut self,
        frame: &RoomSpatialFrame,
        source_frame: u32,
        damage: f64,
        changes: &[(u32, Option<Vec3>)],
    ) -> bool {
        self.queue_contact_damage_with_meta(
            frame,
            source_frame,
            damage,
            None,
            crate::script_init::HitTags::EMPTY,
            changes,
        )
    }

    pub fn queue_contact_damage_with_meta(
        &mut self,
        frame: &RoomSpatialFrame,
        source_frame: u32,
        damage: f64,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
        changes: &[(u32, Option<Vec3>)],
    ) -> bool {
        self.queue_contact_damage_with_instigator(
            frame,
            source_frame,
            None,
            damage,
            loadout,
            tags,
            changes,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn queue_contact_damage_with_instigator(
        &mut self,
        frame: &RoomSpatialFrame,
        source_frame: u32,
        instigator: Option<u32>,
        damage: f64,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
        changes: &[(u32, Option<Vec3>)],
    ) -> bool {
        if !damage.is_finite() || damage < 0.0 {
            return false;
        }
        self.queue_batch(
            frame,
            changes.iter().map(|&(wire, impulse)| {
                let valid = impulse
                    .is_some_and(|delta| crate::mover::VelocityChange::Impulse(delta).valid());
                (if impulse.is_some() {
                    valid
                } else {
                    damage > 0.0
                })
                .then_some((
                    wire,
                    ScriptEffect::Contact {
                        source_frame,
                        instigator,
                        damage,
                        loadout,
                        tags,
                        impulse,
                    },
                ))
            }),
        )
    }

    fn queue_batch(
        &mut self,
        frame: &RoomSpatialFrame,
        changes: impl ExactSizeIterator<Item = Option<(u32, ScriptEffect)>>,
    ) -> bool {
        if changes.len() > MAX_BODY_SCRIPT_REQUESTS.saturating_sub(self.work_len()) {
            return false;
        }
        let mut targets = HashSet::with_capacity(changes.len());
        let mut staged = Vec::with_capacity(changes.len());
        for change in changes {
            let Some((wire, effect)) = change else {
                return false;
            };
            if !targets.insert(wire) {
                return false;
            }
            let Some(request) = RoomScriptRequest::for_target(frame, wire, effect) else {
                return false;
            };
            staged.push(request);
        }
        self.0.extend(staged);
        true
    }

    pub fn queue_play_script(
        &mut self,
        frame: &RoomSpatialFrame,
        caller: crate::script_init::Site,
        target: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        #[cfg(feature = "inspector")]
        if crate::owner_trace::playtest_enabled() {
            crate::owner_trace::playtest(format_args!(
                "entity-play event=request caller={:08x} source={:08x} target={target:08x} graph={:04x} caller_graph={:04x} instance={} node={:?} target_in_frame={}",
                caller.entity,
                request.source,
                request.graph,
                caller.graph,
                caller.instance,
                caller.node,
                frame.script_targets.contains_key(&target)
            ));
        }
        let Some(source) = frame.script_targets.get(&request.source) else {
            #[cfg(feature = "inspector")]
            crate::owner_trace::playtest(format_args!(
                "entity-play event=rejected reason=source-missing target={target:08x}"
            ));
            return false;
        };
        if !frame.script_targets.contains_key(&target) {
            let count = self.work_len();
            if let Some(RoomScriptRequest {
                effect: ScriptEffect::SpawnPet { pending_plays, .. },
                ..
            }) = self.0.last_mut().filter(|item| {
                item.wire == caller.entity
                    && matches!(&item.effect, ScriptEffect::SpawnPet { pet_id, .. } if *pet_id == target)
            }) {
                if count >= MAX_BODY_SCRIPT_REQUESTS {
                    #[cfg(feature = "inspector")]
                    crate::owner_trace::playtest(format_args!("entity-play event=rejected reason=capacity target={target:08x}"));
                    return false;
                }
                pending_plays.push((caller, request, source.entity));
                #[cfg(feature = "inspector")]
                crate::owner_trace::playtest(format_args!("entity-play event=queued-pending target={target:08x}"));
                return true;
            }
        }
        let queued = self.queue(
            frame,
            target,
            ScriptEffect::Play {
                caller,
                request,
                instigator: source.entity,
            },
        );
        #[cfg(feature = "inspector")]
        crate::owner_trace::playtest(format_args!(
            "entity-play event=queue-result target={target:08x} queued={queued}"
        ));
        queued
    }

    pub fn queue_message(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        message: RoomMessage,
    ) -> bool {
        if message.id == 0 {
            return false;
        }
        self.queue(frame, wire, ScriptEffect::Message(message))
    }

    pub fn queue_authored_message(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        message: RoomMessage,
    ) -> bool {
        message.id != 0 && self.queue(frame, wire, ScriptEffect::AuthoredMessage(message))
    }

    pub fn publish_persistent_message(
        &mut self,
        frame: &RoomSpatialFrame,
        sender: crate::script_init::PersistentMessageSender,
    ) -> bool {
        let site = sender.token.site;
        if frame.is_retired(site.entity)
            || frame.body_generation(site.entity) != Some(sender.token.generation)
        {
            return false;
        }
        self.queue(
            frame,
            site.entity,
            ScriptEffect::PublishPersistentMessage(sender),
        )
    }

    pub fn clear_persistent_message(
        &mut self,
        frame: &RoomSpatialFrame,
        token: crate::script_init::PersistentMessageToken,
    ) -> bool {
        if frame.is_retired(token.site.entity)
            || frame.body_generation(token.site.entity) != Some(token.generation)
        {
            return false;
        }
        self.queue(
            frame,
            token.site.entity,
            ScriptEffect::ClearPersistentMessage(token),
        )
    }

    pub fn queue_broadcast_others(
        &mut self,
        frame: &RoomSpatialFrame,
        exclude_wire: u32,
        message: RoomMessage,
    ) -> bool {
        if message.id == 0 {
            return false;
        }
        // One extra recipient is sufficient for queue_batch to reject an oversized broadcast.
        let mut recipients: Vec<_> = frame
            .script_targets
            .iter()
            .filter_map(|(&wire, target)| (wire != exclude_wire && target.messages).then_some(wire))
            .take(MAX_BODY_SCRIPT_REQUESTS + 1)
            .collect();
        recipients.sort_unstable();
        self.queue_batch(
            frame,
            recipients
                .into_iter()
                .map(|wire| Some((wire, ScriptEffect::Message(message.clone())))),
        )
    }

    pub fn queue_record_stat(
        &mut self,
        frame: &RoomSpatialFrame,
        wire: u32,
        stat: u64,
        amount: f64,
    ) -> bool {
        if stat == 0 || !amount.is_finite() || amount <= 0.0 {
            return false;
        }
        self.queue(frame, wire, ScriptEffect::RecordStat { stat, amount })
    }

    pub fn queue_cue(
        &mut self,
        frame: &RoomSpatialFrame,
        source: u32,
        targets: &[u32],
        cue: RoomCue,
    ) -> bool {
        self.queue_speaker_cue(frame, source, source, targets, cue)
    }

    pub fn queue_speaker_cue(
        &mut self,
        frame: &RoomSpatialFrame,
        source: u32,
        speaker: u32,
        targets: &[u32],
        cue: RoomCue,
    ) -> bool {
        self.queue_voice_delivery(frame, source, speaker, targets, cue, false)
    }

    #[allow(dead_code)]
    pub fn queue_death_voice(
        &mut self,
        frame: &RoomSpatialFrame,
        source: u32,
        criterion: u64,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        if let Some((cue, listeners)) = frame.actor_voice_request_with_audience(
            source,
            ActorVoiceQuery::OwnerDeath(criterion),
            subject,
            audience,
            choose,
        ) {
            self.queue_voice_delivery(frame, source, source, &listeners, cue, true);
        }
    }

    fn queue_voice_delivery(
        &mut self,
        frame: &RoomSpatialFrame,
        source: u32,
        speaker: u32,
        targets: &[u32],
        cue: RoomCue,
        death: bool,
    ) -> bool {
        let corpse = death.then(|| frame.dead_voice.get(&source)).flatten();
        let Some(speaker_entity) = frame
            .script_targets
            .get(&speaker)
            .map(|body| body.entity)
            .or_else(|| corpse.map(|body| body.entity))
        else {
            return false;
        };
        if cue.stimulus == 0 || cue.line == 0 || targets.len() > RoomCue::MAX_TARGETS {
            return false;
        }
        let Some(source) = frame
            .script_targets
            .get(&source)
            .map(|target| target.entity)
            .or_else(|| corpse.map(|body| body.entity))
        else {
            return false;
        };
        let mut seen = HashSet::with_capacity(targets.len());
        let staged: Vec<_> = targets
            .iter()
            .copied()
            .filter(|wire| seen.insert(*wire))
            .filter_map(|wire| {
                let effect = ScriptEffect::Cue(
                    cue,
                    source,
                    speaker,
                    speaker_entity,
                    death && wire == speaker,
                );
                if let Some(body) = corpse.filter(|b| b.listener && wire == speaker) {
                    Some(RoomScriptRequest {
                        wire,
                        entity: body.entity,
                        effect,
                    })
                } else {
                    RoomScriptRequest::for_target(frame, wire, effect)
                }
            })
            .collect();
        if staged.len() > MAX_BODY_SCRIPT_REQUESTS.saturating_sub(self.work_len()) {
            return false;
        }
        self.0.extend(staged);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn queue_spawn_pet(
        &mut self,
        frame: &RoomSpatialFrame,
        owner: u32,
        pet_id: u32,
        pet_owner: Option<u32>,
        definition: u64,
        attach: Option<u32>,
        position: Vec3,
        yaw: i32,
        max_health: Option<f64>,
        local_offset: Option<Vec3>,
    ) -> bool {
        if definition == 0 || !position.iter().all(|c| c.is_finite()) {
            return false;
        }
        self.queue(
            frame,
            owner,
            ScriptEffect::SpawnPet {
                pet_id,
                pet_owner,
                pending_plays: Vec::new(),
                definition,
                attach,
                position,
                yaw,
                max_health,
                local_offset,
            },
        )
    }

    pub fn queue_despawn_pet(&mut self, frame: &RoomSpatialFrame, owner: u32, pet_id: u32) -> bool {
        self.queue(frame, owner, ScriptEffect::DespawnPet { pet_id })
    }

    pub fn queue_stun(&mut self, frame: &RoomSpatialFrame, target: u32, ticks: u32) -> bool {
        if ticks == 0 {
            return false;
        }
        self.queue(frame, target, ScriptEffect::Stun { ticks })
    }

    pub fn queue_hack_health_pack(
        &mut self,
        frame: &RoomSpatialFrame,
        owner_wire: u32,
        position: Vec3,
    ) -> bool {
        self.queue(frame, owner_wire, ScriptEffect::HackHealthPack { position })
    }

    fn queue(&mut self, frame: &RoomSpatialFrame, wire: u32, effect: ScriptEffect) -> bool {
        if self.work_len() >= MAX_BODY_SCRIPT_REQUESTS {
            return false;
        }
        let Some(request) = RoomScriptRequest::for_target(frame, wire, effect) else {
            return false;
        };
        self.0.push(request);
        true
    }

    pub fn take(&mut self) -> Vec<RoomScriptRequest> {
        std::mem::take(&mut self.0)
    }
}

mod apply;
#[cfg(test)]
mod tests;
