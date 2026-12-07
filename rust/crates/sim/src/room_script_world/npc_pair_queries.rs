//! Dual-entity NPC voice, AI overrides, entity queries, and native expression helpers
//! on [`RoomScriptWorld`].

use std::collections::BTreeSet;

use serde_json::Value as Json;

use super::RoomScriptWorld;
use crate::{
    game_content::{TUTORIAL_MODE, is_junkenstein_mode},
    game_hitscan::direction_for_angles,
    mover::sample_movement_flags,
    pve_encounter::voice::{IntroCue, VoiceRequest},
    script_expr::{
        EntityRelation, HealthQuery, OnFire, SceneFilterPolicy, native_shape,
    },
    script_graph::asset_guid,
    script_init::{
        AiControlOverride, AiFacing, AiWeaponOverride, MAX_INIT_WORK, MovementSample, RoomCue,
        RoomMessage, Site, TargetTagEffect,
    },
    script_voice::Stimulus,
    script_wire::Value,
    world::GAME_MODE_ENTITY,
};

impl RoomScriptWorld<'_> {
    pub(super) fn npc_voice_context(&self, site: Site) -> Option<bool> {
        self.npc_supports_static_model_protection(site)
            .then_some(true)
    }

    pub(super) fn npc_voice_stimulus(&self, site: Site, guid: u64) -> Option<Option<Stimulus>> {
        self.npc_voice_context(site)?;
        let sub = self.subject_comp()?;
        let npc = self.npc_pair()?;
        let kind = crate::pve_encounter::voice::boss_speech(sub.hero, npc.skin, guid)?;
        Some(Some(Stimulus {
            guid,
            playable: true,
            mode: kind.mode(),
        }))
    }

    pub(super) fn npc_voice_allow(&self, site: Site, stimulus: Stimulus) -> Option<bool> {
        self.npc_voice_context(site)?;
        let sub = self.subject_comp()?;
        let npc = self.npc_pair()?;
        let kind = crate::pve_encounter::voice::boss_speech(sub.hero, npc.skin, stimulus.guid)?;
        crate::pve_encounter::voice::speech_allowed(
            kind,
            self.env().mode_voice_set,
            crate::pve_encounter::voice::body_voice_set(sub.hero, npc.skin),
        )
    }

    pub(super) fn npc_voice_actor_required(&self, stimulus: Stimulus) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        let Some(npc) = self.npc_pair() else {
            return false;
        };
        matches!(
            crate::pve_encounter::voice::boss_speech(sub.hero, npc.skin, stimulus.guid),
            Some(crate::pve_encounter::voice::BossSpeech::Defeat(_))
        )
    }

    pub(super) fn npc_voice_submit(
        &mut self,
        site: Site,
        stimulus: Stimulus,
        targets: &[u32],
        actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        use crate::pve_encounter::voice::BossSpeech;
        if self.npc_voice_context(site).is_none() {
            return Ok(None);
        }
        let Some((body, controller, hero)) =
            self.subject_comp().map(|s| (s.entity, s.controller, s.hero))
        else {
            return Ok(None);
        };
        let skin = self.npc_pair().and_then(|n| n.skin);
        let Some(kind) = crate::pve_encounter::voice::boss_speech(hero, skin, stimulus.guid) else {
            return Ok(None);
        };
        let killer_hero = if matches!(kind, BossSpeech::Defeat(_)) {
            let actor = actor.ok_or("voice killer hero facts")?;
            let killer = crate::script_expr::entity_scalar(actor);
            if !crate::script_expr::valid_entity(killer)
                || [GAME_MODE_ENTITY, controller].contains(&killer)
            {
                None
            } else if killer == body {
                Some(hero)
            } else {
                Some(
                    self.npc_pair()
                        .and_then(|npc| npc.roster.as_ref())
                        .and_then(|roster| roster.iter().find(|target| target.entity == killer))
                        .and_then(|target| target.hero)
                        .ok_or("voice killer hero facts")?,
                )
            }
        } else {
            None
        };
        let Some(npc) = self.npc_pair_mut() else {
            return Ok(None);
        };
        let draw = if kind.needs_draw() {
            crate::pve_encounter::voice::voice_draw(
                site.entity,
                &mut npc.control_records.voice_variation,
            )
        } else {
            0.0
        };
        let (handle, request) = crate::pve_encounter::voice::speech_submission(
            site,
            kind,
            stimulus.guid,
            killer_hero,
            targets,
            draw,
        )?;
        if let Some(request) = request {
            if npc.control_records.voice_requests.len() >= MAX_INIT_WORK {
                return Ok(None);
            }
            npc.control_records.voice_requests.push(request);
        }
        Ok(Some(handle))
    }

    pub(super) fn npc_voice_duration(
        &self,
        site: Site,
        handle: u32,
        guid: u64,
        mode: bool,
    ) -> Option<f64> {
        self.npc_voice_context(site)?;
        crate::pve_encounter::voice::boss_duration(handle, guid, mode)
    }

    pub(super) fn npc_play_boss_intro_voice(&mut self, site: Site, cue: IntroCue) -> Option<u64> {
        let (body, hero, body_def) = self
            .subject_comp()
            .map(|s| (s.entity, s.hero, s.body_definition))?;
        if site.entity != body
            || !is_junkenstein_mode(self.mode())
            || !self
                .graphs()
                .enemy_body(body_def)
                .is_some_and(|b| b.manager.is_some())
        {
            return None;
        }
        let npc = self.npc_pair_mut()?;
        if npc.control_records.voice_requests.len() >= MAX_INIT_WORK {
            return None;
        }
        let lines = crate::pve_encounter::voice::intro_lines(cue, hero, npc.skin);
        let Some((line, duration_ms)) = crate::pve_encounter::voice::select_line(
            lines,
            site.entity,
            &mut npc.control_records.voice_variation,
        ) else {
            return Some(0);
        };
        npc.control_records.voice_requests.push(VoiceRequest {
            anchor: site.entity,
            speaker: if cue.narrator {
                GAME_MODE_ENTITY
            } else {
                site.entity
            },
            stimulus: cue.stimulus,
            line,
        });
        Some(duration_ms)
    }

    pub(super) fn npc_set_ai_control_setting(
        &mut self,
        site: Site,
        scalar: f32,
        flag: bool,
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body || !is_junkenstein_mode(self.mode()) {
            return false;
        }
        if let Some(npc) = self.npc_pair_mut() {
            npc.control_records.ai_control_setting = Some((scalar, flag));
            true
        } else {
            false
        }
    }

    pub(super) fn npc_player_stats_service_available(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (site.entity == sub.entity && crate::script_expr::valid_entity(site.entity))
            .then_some(false)
    }

    pub(super) fn npc_ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        let body = self.subject_comp()?.entity;
        if record.target != body {
            return None;
        }
        let key = (site.entity, site.instance, site.node?);
        let npc = self.npc_pair_mut()?;
        npc.control_records.overrides.shift_remove(&key);
        if active {
            let previous = std::mem::take(&mut npc.control_records.overrides);
            let mut following = Vec::new();
            for (k, other) in previous {
                if record.priority > other.priority
                    || (record.prefer_later && record.priority == other.priority)
                {
                    following.push((k, other));
                } else {
                    npc.control_records.overrides.insert(k, other);
                }
            }
            npc.control_records.overrides.insert(key, record);
            npc.control_records.overrides.extend(following);
        }
        Some(true)
    }

    pub(super) fn npc_set_facing_claim(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        let body = self.subject_comp()?.entity;
        if site.entity != body {
            return None;
        }
        let dead = self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some());
        let npc = self.npc_pair_mut()?;
        if active {
            if record.target != body
                || dead
                || crate::facing::angles(record.direction).is_none()
            {
                return Some(false);
            }
            npc.control_records.facing.insert(site, record);
        } else {
            npc.control_records.facing.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn npc_ai_facing(
        &mut self,
        site: Site,
        record: AiFacing,
        active: bool,
    ) -> Option<bool> {
        let (body, controller) = self.subject_comp().map(|s| (s.entity, s.controller))?;
        if site.entity != controller || !is_junkenstein_mode(self.mode()) {
            return None;
        }
        let dead = self
            .vitals_comp()
            .is_some_and(|v| v.vitals.death().is_some());
        if record.target != body || (active && dead) {
            return Some(false);
        }
        let npc = self.npc_pair_mut()?;
        if active {
            npc.control_records.facing.insert(site, record);
        } else {
            npc.control_records.facing.shift_remove(&site);
        }
        Some(true)
    }

    pub(super) fn npc_ai_weapon_override(
        &mut self,
        site: Site,
        record: AiWeaponOverride,
        active: bool,
    ) -> Option<bool> {
        let (body, controller) = self.subject_comp().map(|s| (s.entity, s.controller))?;
        if record.target != body || ![body, controller].contains(&site.entity) || site.node.is_none()
        {
            return None;
        }
        let ctrl_def = self.npc_pair()?.controller_definition;
        let control = self.graphs().enemy_body(ctrl_def)?;
        let identifiers = control
            .ai_weapon_identifiers
            .get(&record.slot.to_string())
            .and_then(Json::as_array);
        if identifiers.is_none_or(|values| {
            !values
                .iter()
                .any(|value| value.as_u64() == Some(record.identifier))
        }) {
            return Some(false);
        }
        let npc = self.npc_pair_mut()?;
        npc.control_records.weapons.shift_remove(&site);
        if active {
            let index = npc
                .control_records
                .weapons
                .values()
                .position(|other| {
                    record.priority > other.priority
                        || (record.prefer_later && record.priority == other.priority)
                })
                .unwrap_or(npc.control_records.weapons.len());
            npc.control_records
                .weapons
                .shift_insert(index, site, record);
        }
        Some(true)
    }

    pub(super) fn npc_entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if self.env().retired_entities.contains(&entity) {
            return Some(Value::Null);
        }
        let sub = self.subject_comp()?;
        let npc = self.npc_pair()?;
        let variables = if entity == GAME_MODE_ENTITY {
            &self.env().mode_variables
        } else if entity == sub.entity {
            &npc.body_variables
        } else if entity == sub.controller {
            &npc.controller_variables
        } else {
            return npc
                .roster
                .as_ref()?
                .iter()
                .find(|target| target.entity == entity)?
                .script_state
                .read(id);
        };
        Some(variables.get(&id).cloned().unwrap_or(Value::Null))
    }

    pub(super) fn npc_queue_health_change(&mut self, site: Site, target: u32, delta: f64) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body {
            return false;
        }
        let Some(frame) = self.env().spatial_frame.clone() else {
            return false;
        };
        self.npc_pair_mut().is_some_and(|npc| {
            npc.control_records
                .script_requests
                .queue_health(&frame, target, delta)
        })
    }

    pub(super) fn npc_queue_health_changes(
        &mut self,
        site: Site,
        changes: &[(u32, f64)],
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body {
            return false;
        }
        let Some(frame) = self.env().spatial_frame.clone() else {
            return false;
        };
        self.npc_pair_mut().is_some_and(|npc| {
            npc.control_records
                .script_requests
                .queue_health_changes(&frame, changes)
        })
    }

    pub(super) fn npc_queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body {
            return false;
        }
        let Some(frame) = self.env().spatial_frame.clone() else {
            return false;
        };
        self.npc_pair_mut().is_some_and(|npc| {
            npc.control_records
                .script_requests
                .queue_message(&frame, target, message)
        })
    }

    pub(super) fn npc_write_foreign_entity_variable(
        &mut self,
        site: Site,
        target: u32,
        variable: u32,
        value: Value,
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body || target == body {
            return false;
        }
        let Some(frame) = self.env().spatial_frame.clone() else {
            return false;
        };
        self.npc_pair_mut().is_some_and(|npc| {
            npc.control_records
                .script_requests
                .queue_entity_variable_write(&frame, target, variable, value)
        })
    }

    pub(super) fn npc_queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: RoomCue,
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        if site.entity != body {
            return false;
        }
        let Some(frame) = self.env().spatial_frame.clone() else {
            return false;
        };
        self.npc_pair_mut().is_some_and(|npc| {
            npc.control_records
                .script_requests
                .queue_cue(&frame, site.entity, targets, cue)
        })
    }

    pub(super) fn npc_forward(&self, entity: u32) -> Option<[f64; 3]> {
        self.npc_pair()?.spawn_anchors.as_ref()?.forward(entity)
    }

    pub(super) fn npc_authored_position(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            return Some(self.pose()?.movement.position);
        }
        let frame = self.spatial_frame();
        if let Some((position, _)) = frame.and_then(|f| f.actor_pose(entity)) {
            return Some(position);
        }
        if self.env().retired_entities.contains(&entity) {
            return None;
        }
        if frame.is_none() {
            return self.npc_known_position(entity);
        }
        let npc = self.npc_pair()?;
        npc.gate
            .filter(|gate| gate.entity == entity)
            .map(|gate| gate.position)
            .or_else(|| npc.spawn_anchors.as_ref()?.position(entity))
    }

    pub(super) fn npc_authored_forward(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            let pose = &self.pose()?.movement;
            return Some(direction_for_angles(pose.yaw, pose.pitch));
        }
        if let Some((_, [yaw, pitch])) = self
            .spatial_frame()
            .and_then(|frame| frame.actor_pose(entity))
        {
            return Some(direction_for_angles(yaw, pitch));
        }
        if self.env().retired_entities.contains(&entity) {
            return None;
        }
        if let Some(forward) = self.npc_forward(entity) {
            return Some(forward);
        }
        self.npc_pair()?
            .roster
            .as_deref()
            .into_iter()
            .flatten()
            .find(|target| target.entity == entity)
            .map(|_| [0.0, 0.0, 1.0])
    }

    pub(super) fn npc_body_bone_point(
        &self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        let npc = self.npc_pair()?;
        if entity == sub.entity {
            if self.vitals_comp()?.vitals.death().is_some() {
                return None;
            }
            let point = if bone == 0 {
                local
            } else {
                self.graphs().bone_reference_point(
                    sub.body_definition,
                    npc.skin.unwrap_or(0),
                    bone,
                    local,
                )?
            };
            let pose = &self.pose()?.movement;
            return crate::script_expr::body_space_point(
                pose.position,
                Some(direction_for_angles(pose.yaw, 0)),
                point,
            );
        }
        if let Some(frame) = self.spatial_frame() {
            if frame.is_retired(entity) {
                return None;
            }
            if frame.actor_alive(entity) {
                return frame.actor_bone_point(self.graphs(), entity, bone, local);
            }
        }
        if bone != 0 || self.env().retired_entities.contains(&entity) {
            return None;
        }
        let origin = self.npc_authored_position(entity)?;
        crate::script_expr::body_space_point(origin, self.npc_authored_forward(entity), local)
    }

    pub(super) fn npc_body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        let sub = self.subject_comp()?;
        self.spatial_frame()
            .and_then(|frame| frame.actor_eye_position(entity))
            .or_else(|| {
                (entity == sub.entity).then(|| {
                    let [x, y, z] = self.pose().map_or([0.0; 3], |p| p.movement.position);
                    [x, y + 1.5, z]
                })
            })
    }

    pub(super) fn npc_targets_with_tag(
        &self,
        site: Site,
        tag: u64,
        excluded: u64,
    ) -> Option<Vec<u32>> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity || !is_junkenstein_mode(self.mode()) {
            return None;
        }
        let anchors = self.npc_pair()?.spawn_anchors.as_ref()?;
        let excluded_placements = anchors.targets(excluded)?;
        let mut targets: Vec<_> = anchors
            .targets(tag)?
            .iter()
            .copied()
            .filter(|target| !excluded_placements.contains(target))
            .collect();
        if self.npc_body_has_target_tag(tag) == Some(true)
            && self.npc_body_has_target_tag(excluded) != Some(true)
        {
            targets.push(sub.entity);
        }
        Some(targets)
    }

    pub(super) fn npc_tagged_placements(&self, site: Site, tag: u64) -> Option<&[u32]> {
        let sub = self.subject_comp()?;
        if site.entity != sub.controller {
            return None;
        }
        self.npc_pair()?.spawn_anchors.as_ref()?.targets(tag)
    }

    pub(super) fn npc_movement_sample(&self, site: Site) -> Option<MovementSample> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let pose = &self.pose()?.movement;
        Some(MovementSample {
            flags: sample_movement_flags(pose)?,
            air_ticks: pose.air_ticks,
            pose_frame: pose.frame,
        })
    }

    pub(super) fn npc_total_health(&self, site: Site, entity: u32) -> HealthQuery {
        let Some(sub) = self.subject_comp() else {
            return HealthQuery::Unavailable;
        };
        if ![sub.entity, sub.controller].contains(&site.entity) || !is_junkenstein_mode(self.mode())
        {
            return HealthQuery::Unavailable;
        }
        let total = self.vitals_comp().map_or(0.0, |v| v.vitals.total());
        crate::entity_script_host::EntityScriptHost::resolve_total_health(
            sub.entity,
            total,
            entity,
            |other| {
                self.npc_pair()
                    .and_then(|npc| npc.roster.as_ref())
                    .and_then(|roster| roster.iter().find(|target| target.entity == other))
                    .and_then(|target| target.health)
            },
        )
    }

    pub(super) fn npc_add_wave_health(&mut self, site: Site, amount: f64) -> Option<Option<u32>> {
        let body = self.subject_comp()?.entity;
        if site.entity != body {
            return None;
        }
        let v = self.vitals_comp_mut()?;
        if v.vitals.death().is_some() {
            return Some(None);
        }
        v.vitals.add_wave_health(amount).map(Some)
    }

    pub(super) fn npc_has_target_tag(&self, site: Site, entity: u32, tag: u64) -> Option<bool> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity && site.entity != sub.controller {
            return None;
        }
        if entity == sub.entity {
            return self.npc_body_has_target_tag(tag);
        }
        let npc = self.npc_pair()?;
        if entity != sub.controller {
            return npc
                .roster
                .as_ref()?
                .iter()
                .find(|target| target.entity == entity)?
                .tags
                .presence(tag);
        }
        let tags: &BTreeSet<_> = self
            .graphs()
            .enemy_body(npc.controller_definition)?
            .target_tags
            .as_ref()?;
        Some(tags.contains(&tag))
    }

    pub(super) fn npc_set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        let Some(body) = self.subject_comp().map(|s| s.entity) else {
            return false;
        };
        site.entity == body
            && effect.entity == body
            && self
                .tags_mods_mut()
                .is_some_and(|t| t.target_tag_effects.apply(effect, active))
    }

    pub(super) fn npc_body_on_fire(&self, site: Site, entity: u32) -> Option<OnFire> {
        let sub = self.subject_comp()?;
        ((site.entity == sub.entity || site.entity == sub.controller) && entity == sub.entity)
            .then_some(OnFire::NoStats)
    }

    pub(super) fn npc_entity_component92(&self, site: Site, entity: u32) -> Option<bool> {
        let sub = self.subject_comp()?;
        if site.entity != sub.entity && site.entity != sub.controller {
            return None;
        }
        let npc = self.npc_pair()?;
        let definition = if entity == sub.controller {
            npc.controller_definition
        } else if entity == sub.entity {
            sub.body_definition
        } else if npc
            .control_records
            .witch_staff_sources
            .values()
            .any(|source| source.controller == entity)
        {
            return Some(true);
        } else {
            return None;
        };
        self.graphs().enemy_body(definition)?.component92_present
    }

    pub(super) fn npc_related_entity(
        &self,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        let sub = self.subject_comp()?;
        let pose = self.pose()?;
        let host = crate::entity_script_host::EntityHostIdentity {
            body: sub.entity,
            controller: sub.controller,
            team: sub.team.unwrap_or(0),
            position: pose.movement.position,
            movement: pose.movement,
        };
        if let Some(resolved) = crate::entity_script_host::EntityScriptHost::resolve_relation(
            host, relation, entity, false,
        ) {
            return Some(resolved);
        }
        match relation {
            EntityRelation::AiControlEntity if entity == sub.entity => Some(sub.controller),
            EntityRelation::AiControlEntity if entity == sub.controller => Some(sub.controller),
            EntityRelation::AiControlEntity => self
                .npc_pair()?
                .control_records
                .witch_staff_sources
                .get(&entity)
                .map(|source| source.controller),
            _ => None,
        }
    }

    pub(super) fn npc_linked_entity(&self, entity: u32, slot: u32) -> Option<u32> {
        let sub = self.subject_comp()?;
        if entity != sub.controller {
            return None;
        }
        let npc = self.npc_pair()?;
        match slot {
            0 => Some(
                npc.control_records.summoner_targets[0]
                    .or_else(|| {
                        npc.control_records
                            .weapon_target
                            .map(|target| target.entity)
                    })
                    .unwrap_or(0),
            ),
            1 => Some(
                npc.control_records.summoner_targets[1]
                    .or(npc.control_records.witch_ally)
                    .unwrap_or(0),
            ),
            _ => None,
        }
    }

    pub(super) fn npc_scene_filter_policy(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<SceneFilterPolicy> {
        use crate::script_expr::{FilterPredicate, FilterRelation};
        let sub = self.subject_comp()?;
        if site.entity != sub.entity {
            return None;
        }
        let team_mode = filter.get("m_66747E7D").and_then(Json::as_u64).unwrap_or(0);
        let hostile_flag = filter.get("m_89831602").and_then(Json::as_u64).unwrap_or(0);
        let hostile = team_mode == 2 && (hostile_flag == 0 || hostile_flag == 1);
        let friendly = team_mode == 1 && matches!(hostile_flag, 0 | 4);
        if !hostile && !friendly {
            return None;
        }
        let predicate = filter
            .get("m_condition")
            .is_some_and(|value| !value.is_null());
        for key in ["m_9C7BD8B8", "m_B486603E", "m_8B2A4DF3"] {
            if filter.get(key).is_some_and(|value| {
                !value.is_null() && crate::script_expr::target_tag_config(value).is_none()
            }) {
                return None;
            }
        }
        Some(SceneFilterPolicy {
            relation: if friendly {
                FilterRelation::FriendlyOther
            } else {
                FilterRelation::Hostile
            },
            predicate: if !predicate {
                FilterPredicate::None
            } else if friendly {
                FilterPredicate::Target
            } else {
                FilterPredicate::Scalar
            },
        })
    }

    pub(super) fn npc_entity_filter_flags(&self, entity: u32) -> Option<u64> {
        let sub = self.subject_comp()?;
        if entity == sub.entity {
            let dead = self
                .vitals_comp()
                .is_some_and(|v| v.vitals.death().is_some());
            return Some(
                crate::entity_script_host::EntityScriptHost::encode_body_filter_flags(
                    sub.team.unwrap_or(0),
                    dead,
                ),
            );
        }
        self.npc_pair()?
            .roster
            .as_ref()?
            .iter()
            .find(|target| target.entity == entity)?
            .filter_flags
    }

    pub(super) fn npc_native_uses_initial(&self, site: Site, config: &Json) -> bool {
        let Some(sub) = self.subject_comp() else {
            return false;
        };
        let is_junk = is_junkenstein_mode(self.mode());
        if site.entity == sub.entity
            && crate::pve_encounter::navigation::is_contact_detonator(sub.hero)
            && is_junk
            && native_shape(config, "STU_0340A42A", Some("m_entity"))
            && native_shape(&config["m_entity"], "STU_B5A0CAF0", None)
        {
            return true;
        }
        site.entity == sub.controller
            && is_junk
            && crate::script_expr::native_fields(config, &["m_resourceKey", "m_00903303"])
            && config
                .get("m_00903303")
                .is_some_and(|owner| native_shape(owner, "STU_B5A0CAF0", None))
    }

    pub(super) fn npc_selects_ai_behavior(&self, site: Site) -> Option<bool> {
        let sub = self.subject_comp()?;
        (site.entity == sub.controller && is_junkenstein_mode(self.mode())).then_some(false)
    }

    pub(super) fn npc_set_display_name(
        &mut self,
        site: Site,
        entity: u32,
        name: u64,
        active: bool,
    ) -> bool {
        let Some(controller) = self.subject_comp().map(|s| s.controller) else {
            return false;
        };
        if entity != controller || self.npc_entity_component92(site, entity) != Some(true) {
            return false;
        }
        let Some(npc) = self.npc_pair_mut() else {
            return false;
        };
        if active {
            npc.control_records.display_names.insert(site, name);
        } else {
            npc.control_records.display_names.shift_remove(&site);
        }
        true
    }

    pub(super) fn npc_native(&self, site: Site, config: &Json) -> Option<Value> {
        let sub = self.subject_comp()?;
        let npc = self.npc_pair()?;
        let pose = &self.pose()?.movement;
        let is_junk = is_junkenstein_mode(self.mode());
        if site.entity == sub.entity {
            let yaw = f64::from(pose.yaw) * std::f64::consts::TAU / 65_536.0;
            let (sin, cos) = yaw.sin_cos();
            let vector = match config.get("$").and_then(Json::as_str) {
                Some("STU_021D01CD") | Some("STU_24087C9E") => Some([sin, 0.0, cos]),
                Some("STU_66F3B89E") => Some([cos, 0.0, -sin]),
                Some("STU_EE66D6C3") => Some([0.0, 1.0, 0.0]),
                Some("STU_FC99C77E") => Some(pose.position),
                _ => None,
            };
            if let Some(vector) = vector {
                return Some(Value::Vector(vector.map(|v| f64::from(v as f32))));
            }
        }
        if site.entity == sub.entity
            && crate::script_expr::native_fields(config, &["m_entity", "m_filter"])
            && config["$"] == "STU_AC829876"
            && config["m_filter"]
                .get("m_84065FD1")
                .and_then(Json::as_u64)
                .is_some_and(|mask| mask & 0x40 != 0)
        {
            return Some(Value::Bool(false));
        }
        if site.entity == sub.entity
            && is_junk
            && config["$"] == "STU_4049CF77"
            && crate::script_expr::dynamic(&config["m_C5D0FA56"])
                .ok()
                .flatten()
                .is_some_and(|source| source.id == 27)
            && asset_guid(&config["m_F00C2F3D"]["m_identifier"]) == Some(0x0d80_0000_0000_2162)
        {
            let tier = match self.env().mode_variables.get(&6751)? {
                Value::Asset(0x0d80_0000_0000_195e) => 1.0,
                Value::Asset(0x0d80_0000_0000_195f) => 2.0,
                Value::Asset(0x0d80_0000_0000_26df) => 3.0,
                Value::Asset(0x0d80_0000_0000_1960) => 4.0,
                _ => return None,
            };
            return Some(Value::Float(tier));
        }
        if site.entity == sub.entity
            && is_junk
            && config["$"] == "STU_967463AB"
            && crate::script_expr::native_fields(config, &["m_92D12BE6", "m_C8655030"])
            && native_shape(&config["m_92D12BE6"], "STU_DB742151", Some("m_entity"))
            && native_shape(&config["m_92D12BE6"]["m_entity"], "STU_B5A0CAF0", None)
            && asset_guid(&config["m_C8655030"]["m_entityDef"]).is_some()
        {
            return Some(Value::Integer(0));
        }
        if site.entity == sub.entity && is_junk {
            if config.get("$").and_then(Json::as_str) == Some("STU_4049CF77")
                && config.get("m_C5D0FA56").is_none_or(Json::is_null)
                && config["m_F00C2F3D"]["$"] == "STUConfigVarIdentifier"
                && crate::script_expr::native_fields(
                    &config["m_F00C2F3D"],
                    &["m_identifier", "m_resourceKey"],
                )
                && config["m_F00C2F3D"]["m_resourceKey"].is_null()
            {
                let identifier = asset_guid(&config["m_F00C2F3D"]["m_identifier"])?;
                let Value::Asset(difficulty) = *self.env().mode_variables.get(&6751)? else {
                    return None;
                };
                let catalog = match npc.game_params.as_deref() {
                    Some(catalog) if !catalog.is_empty() => catalog,
                    _ => {
                        #[cfg(any(test, feature = "test-support"))]
                        {
                            crate::game_params::GameParamsCatalog::test_env_cached()
                        }
                        #[cfg(not(any(test, feature = "test-support")))]
                        {
                            return None;
                        }
                    }
                };
                let amount = catalog.lookup_entity_param(
                    npc.controller_definition,
                    difficulty,
                    identifier,
                )?;
                return Some(Value::Float(amount));
            }
            if site.node.is_some() && crate::pve_encounter::messages::sighting_selector(config) {
                return Some(crate::pve_encounter::messages::recipients(
                    &npc.control_records.defenders,
                ));
            }
            if site.node.is_some() && crate::pve_encounter::messages::self_team_query(config) {
                return Some(Value::Integer(i64::from(sub.team.unwrap_or(0))));
            }
        }
        match config.get("$").and_then(Json::as_str)? {
            "STU_A3DEF368" if native_shape(config, "STU_A3DEF368", None) => {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_9622CAD6" if native_shape(config, "STU_9622CAD6", None) => Some(Value::Entity(0)),
            "STU_37F20D24"
                if native_shape(config, "STU_37F20D24", Some("m_resourceKey"))
                    && config.get("m_resourceKey").is_none_or(Json::is_null) =>
            {
                Some(Value::Asset(self.mode()))
            }
            "STU_A77AC2AC" if native_shape(config, "STU_A77AC2AC", None) => {
                Some(Value::Bool(self.mode() == TUTORIAL_MODE))
            }
            _ => None,
        }
    }
}
