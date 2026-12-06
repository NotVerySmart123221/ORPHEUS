//! Minimal generic body StateScript host for non-encounter room bots.
//!
//! Used by Practice Range stock bots when the runtime pack carries authored
//! entity definitions (such as `0x0C18` -> `0x0D24` nameplates).

use std::{
    collections::{BTreeMap, HashMap},
    f64::consts::TAU,
    sync::Arc,
};

use serde_json::Value as Json;

use super::{
    RoomScriptRequest, RoomScriptRequests, RoomSpatialFrame,
    observed_projectiles::{ObservedShot, StockShotBatch},
};
use crate::{
    commands::Command,
    game_bots::Bot,
    game_projectiles::predicted_sync,
    mover::sample_movement_flags,
    script_codecs::CodecTable,
    script_enemy::projectile_pattern,
    script_expr::{EntityRelation, is_zeroed_owner_selector, native_shape},
    script_graph::{GraphStore, graph_asset_index},
    script_init::{
        self, AiControlOverride, AiWeaponOverride, Component, HUD_MAX_HEALTH, InitFault, Issue,
        MAX_INIT_WORK, MovementSample, OWNER_HEALTH, RoomCue, RoomMessage, Root, Site,
        TargetTagEffect, TargetTagEffects,
    },
    script_runtime::held_button_mask,
    script_snapshot_wire::{SceneProjection, SnapshotEncoder, View},
    script_wire::{Value, Variables},
    vitals::{Death, PoolKind, Vitals},
    world::GAME_MODE_ENTITY,
};

#[cfg(test)]
mod tests;

const HUD_HEALTH: u32 = 1732;
const RESET_MESSAGE: u64 = 0x0240_0000_0000_0013;
const HEALED_MESSAGE: u64 = 0x0240_0000_0000_003e;
const RESURRECTED_MESSAGE: u64 = 0x0240_0000_0000_006b;
const HELLO_MESSAGE: u64 = 0x0240_0000_0000_0b9c;
const YAW_UNITS: f64 = 65_536.0;

#[derive(Clone)]
pub(crate) struct StockBotCatalog {
    pub(crate) graphs: Arc<GraphStore>,
    pub(crate) codecs: Arc<CodecTable>,
    pub(crate) mode: u64,
    pub(crate) anim_timing: Option<Arc<crate::anim_timing::AnimationTiming>>,
}

#[derive(Clone)]
pub(crate) struct StockBotWorld {
    graphs: Arc<GraphStore>,
    mode: u64,
    entity: u32,
    hero: u64,
    body: u64,
    team: u8,
    dead: bool,
    position: [f64; 3],
    velocity: [f64; 3],
    forward: [f64; 3],
    movement: Option<MovementSample>,
    walk_speed: f64,
    vitals: Vitals,
    target_tag_effects: TargetTagEffects,
    display_names: HashMap<Site, u64>,
    ai_control_overrides: BTreeMap<(u16, u16), AiControlOverride>,
    combat_mods: BTreeMap<Site, crate::script_init::CombatModEntry>,
    anim_timing: Option<Arc<crate::anim_timing::AnimationTiming>>,
    placement_graphs: Vec<u32>,
    spatial_frame: Option<Arc<RoomSpatialFrame>>,
    script_requests: RoomScriptRequests,
    pending_self_play_scripts: Vec<(Site, crate::script_init::PlayScript)>,
    velocity_changes: Vec<(u32, crate::mover::VelocityChange)>,
    voice_variant_counter: usize,
}

impl StockBotWorld {
    pub(in crate::game_combat) fn graphs_ref(&self) -> &GraphStore {
        &self.graphs
    }

    pub(in crate::game_combat) fn mode_guid(&self) -> u64 {
        self.mode
    }

    pub(in crate::game_combat) fn spatial_frame_ref(&self) -> Option<&RoomSpatialFrame> {
        self.spatial_frame.as_deref()
    }

    fn filter_flags(&self) -> u64 {
        crate::entity_script_host::EntityScriptHost::encode_body_filter_flags(self.team, self.dead)
    }

    pub(in crate::game_combat) fn admits_generic_player_runtime(&self, site: Site) -> bool {
        site.entity == self.entity && !self.placement_graphs.contains(&site.graph)
    }

    pub(in crate::game_combat) fn set_combat_mod(
        &mut self,
        site: Site,
        entry: Option<crate::script_init::CombatModEntry>,
    ) -> bool {
        if site.entity != self.entity {
            return false;
        }
        match entry {
            Some(entry) => {
                self.combat_mods.insert(site, entry);
            }
            None => {
                self.combat_mods.remove(&site);
            }
        }
        true
    }

    pub(in crate::game_combat) fn animation_duration(
        &self,
        site: Site,
        blend_tree: u64,
        alias: u64,
        category: u64,
    ) -> Option<f64> {
        (site.entity == self.entity).then_some(())?;
        self.anim_timing
            .as_deref()?
            .duration(self.body, blend_tree, alias, category)
    }

    pub(in crate::game_combat) fn play_script(
        &mut self,
        site: Site,
        target: u32,
        request: crate::script_init::PlayScript,
    ) -> bool {
        if site.entity != self.entity || self.dead {
            return false;
        }
        if target == self.entity {
            if self.pending_self_play_scripts.len() < MAX_INIT_WORK {
                self.pending_self_play_scripts.push((site, request));
                return true;
            }
            return false;
        }
        self.spatial_frame.as_deref().is_some_and(|frame| {
            self.script_requests
                .queue_play_script(frame, site, target, request)
        })
    }

    pub(in crate::game_combat) fn queue_health_change(
        &mut self,
        site: Site,
        target: u32,
        delta: f64,
    ) -> bool {
        if site.entity != self.entity || !delta.is_finite() || delta == 0.0 {
            return false;
        }
        if self
            .spatial_frame
            .as_deref()
            .is_some_and(|frame| self.script_requests.queue_health(frame, target, delta))
        {
            return true;
        }
        if target == self.entity && delta > 0.0 && !self.dead && self.vitals.death().is_none() {
            self.vitals.heal(delta);
            return true;
        }
        false
    }

    pub(in crate::game_combat) fn queue_health_changes(
        &mut self,
        site: Site,
        changes: &[(u32, f64)],
    ) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.spatial_frame
            .as_deref()
            .is_some_and(|frame| self.script_requests.queue_health_changes(frame, changes))
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn queue_modify_health_with_instigator(
        &mut self,
        site: Site,
        instigator: Option<u32>,
        target: u32,
        delta: f64,
        impulse: Option<[f64; 3]>,
        loadout: Option<u64>,
        tags: crate::script_init::HitTags,
    ) -> bool {
        if site.entity != self.entity || !delta.is_finite() {
            return false;
        }
        if delta < 0.0 || impulse.is_some() {
            let damage = (-delta).max(0.0);
            if let Some(frame) = self.spatial_frame.as_deref() {
                return self.script_requests.queue_contact_damage_with_instigator(
                    frame,
                    0,
                    instigator,
                    damage,
                    loadout,
                    tags,
                    &[(target, impulse)],
                );
            }
            return false;
        }
        if delta > 0.0 {
            return self.queue_health_change(site, target, delta);
        }
        false
    }

    pub(in crate::game_combat) fn participant_targets(
        &self,
        site: Site,
        filter: &Json,
    ) -> Option<Vec<u32>> {
        if site.entity != self.entity {
            return None;
        }
        let Some(frame) = self.spatial_frame.as_deref() else {
            return Some(Vec::new());
        };
        let own_team = Some(self.team);
        let mut matches = Vec::new();
        for candidate in frame.candidates() {
            let flags = self
                .entity_filter_flags(site, candidate.entity)
                .unwrap_or(crate::match_scene::HERO_BIT);
            if !crate::entity_script_host::EntityScriptHost::matches_participant_filter(
                self.entity,
                own_team,
                candidate.entity,
                candidate.team,
                filter,
                Some(flags),
            ) {
                continue;
            }
            matches.push(candidate.entity);
        }
        Some(matches)
    }

    pub(in crate::game_combat) fn tracked_targets(
        &self,
        site: Site,
        _origin: u32,
        _offset: [f64; 3],
        radius: f64,
        _filter: &Json,
    ) -> Option<Vec<u32>> {
        (site.entity == self.entity && radius.is_finite() && radius > 0.0).then(Vec::new)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn cone_targets(
        &self,
        site: Site,
        _origin: u32,
        _offset: [f64; 3],
        radius: f64,
        _angle: f64,
        _visible: bool,
        _filter: &Json,
    ) -> Option<Vec<u32>> {
        (site.entity == self.entity && radius.is_finite() && radius > 0.0).then(Vec::new)
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::game_combat) fn swept_tracked_targets(
        &self,
        site: Site,
        _origin: u32,
        _start_offset: [f64; 3],
        _end_offset: Option<[f64; 3]>,
        _local_space: bool,
        radius: f64,
        _visible: bool,
        _filter: &Json,
    ) -> Option<Vec<crate::script_init::TrackedTarget>> {
        (site.entity == self.entity && radius.is_finite() && radius > 0.0).then(Vec::new)
    }

    pub(in crate::game_combat) fn view_targets(
        &self,
        site: Site,
        _query: &crate::script_init::ViewTargetQuery<'_>,
    ) -> Option<Vec<u32>> {
        (site.entity == self.entity).then(Vec::new)
    }

    pub(in crate::game_combat) fn admits_velocity_ops(&self, site: Site) -> bool {
        site.entity == self.entity && !self.dead
    }

    pub(in crate::game_combat) fn apply_velocity_ops(
        &mut self,
        site: Site,
        frame: u32,
        ops: &[crate::script_init::VelocityOp],
    ) -> bool {
        if site.entity != self.entity || self.dead {
            return false;
        }
        let mut applied = false;
        for &op in ops {
            let change = crate::mover::VelocityChange::from_script_op(op);
            if change.valid() && self.velocity_changes.len() < MAX_INIT_WORK {
                self.velocity_changes
                    .push((frame.saturating_add(1), change));
                applied = true;
            }
        }
        applied
    }

    pub(in crate::game_combat) fn queue_room_message(
        &mut self,
        site: Site,
        target: u32,
        message: RoomMessage,
    ) -> bool {
        site.entity == self.entity
            && !self.dead
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| self.script_requests.queue_message(frame, target, message))
    }

    pub(in crate::game_combat) fn queue_room_cue(
        &mut self,
        site: Site,
        targets: &[u32],
        cue: RoomCue,
    ) -> bool {
        site.entity == self.entity
            && !self.dead
            && self.spatial_frame.as_deref().is_some_and(|frame| {
                self.script_requests
                    .queue_cue(frame, site.entity, targets, cue)
            })
    }

    pub(in crate::game_combat) fn actor_voice_available(&self, site: Site) -> bool {
        site.entity == self.entity
            && !self.dead
            && self
                .spatial_frame
                .as_deref()
                .is_some_and(|frame| frame.actor_voice_available(site.entity))
    }

    pub(in crate::game_combat) fn queue_actor_voice(
        &mut self,
        site: Site,
        criterion: u64,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        self.queue_actor_voice_with_audience(site, criterion, site.entity, None, None, choose);
    }

    pub(in crate::game_combat) fn queue_actor_voice_with_audience(
        &mut self,
        site: Site,
        criterion: u64,
        speaker: u32,
        subject: Option<u32>,
        audience: Option<&[u32]>,
        choose: &mut dyn FnMut(usize) -> usize,
    ) {
        let Some(frame) = self.spatial_frame.as_deref() else {
            return;
        };
        if let Some((cue, listeners)) = frame.actor_voice_request_with_audience(
            speaker,
            crate::game_combat::ActorVoiceQuery::Criterion(criterion),
            subject,
            audience,
            choose,
        ) {
            self.script_requests
                .queue_speaker_cue(frame, site.entity, speaker, &listeners, cue);
        }
    }

    pub(in crate::game_combat) fn entity_variable(&self, entity: u32, id: u32) -> Option<Value> {
        if entity == GAME_MODE_ENTITY {
            return self
                .graphs
                .mode_variables(self.mode)
                .map(|variables| variables.get(&id).copied().map_or(Value::Null, Value::from));
        }
        if entity != self.entity {
            if let Some(frame) = self.spatial_frame.as_deref() {
                if let Some(value) = frame.actor_variable(entity, id) {
                    return Some(value);
                }
                if frame.actor_pose(entity).is_some() {
                    return Some(Value::Null);
                }
            }
            return None;
        }
        match id {
            OWNER_HEALTH | HUD_HEALTH => Some(Value::Float(self.vitals.total())),
            HUD_MAX_HEALTH => Some(Value::Float(self.vitals.maximum())),
            _ => None,
        }
    }

    pub(in crate::game_combat) fn entity_velocity(
        &self,
        entity: u32,
    ) -> crate::script_expr::VelocityQuery {
        if entity == self.entity {
            return crate::script_expr::VelocityQuery::Present(self.velocity);
        }
        if let Some(frame) = self.spatial_frame.as_deref() {
            if let Some(velocity) = frame.actor_velocity(entity) {
                return crate::script_expr::VelocityQuery::Present(velocity);
            }
        }
        crate::script_expr::VelocityQuery::Unbound
    }

    pub(in crate::game_combat) fn body_scale(
        &self,
        site: Site,
        target: u32,
        override_value: &Value,
    ) -> Option<f64> {
        if site.entity != self.entity {
            return None;
        }
        if target != self.entity && self.spatial_frame.is_none() {
            return None;
        }
        crate::entity_script_host::EntityScriptHost::resolve_body_scale(override_value, true)
    }

    pub(in crate::game_combat) fn known_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(self.position);
        }
        let frame = self.spatial_frame.as_deref()?;
        frame
            .actor_pose(entity)
            .map(|(position, _)| position)
            .or_else(|| frame.dead_position(entity))
    }

    pub(in crate::game_combat) fn position(&self, entity: u32) -> Option<[f64; 3]> {
        self.known_position(entity)
    }

    pub(in crate::game_combat) fn forward(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some(self.forward);
        }
        let (_, [yaw, pitch]) = self.spatial_frame.as_deref()?.actor_pose(entity)?;
        Some(crate::game_hitscan::direction_for_angles(yaw, pitch))
    }

    pub(in crate::game_combat) fn pitch(&self, entity: u32) -> Option<f64> {
        let forward = self.forward(entity)?;
        Some(forward[1].clamp(-1.0, 1.0).asin().to_degrees())
    }

    pub(in crate::game_combat) fn authored_position(&self, entity: u32) -> Option<[f64; 3]> {
        self.known_position(entity).or_else(|| {
            self.spatial_frame
                .as_deref()
                .filter(|frame| frame.is_retired(entity))
                .map(|_| self.position)
        })
    }

    pub(in crate::game_combat) fn body_bone_point(
        &self,
        entity: u32,
        bone: u64,
        local: [f64; 3],
    ) -> Option<[f64; 3]> {
        if entity != self.entity {
            return self.spatial_frame.as_ref()?.actor_bone_point(
                &self.graphs,
                entity,
                bone,
                local,
            );
        }
        if self.dead {
            return None;
        }
        let point = if bone == 0 {
            local
        } else {
            self.graphs
                .bone_reference_point(self.body, 0, bone, local)?
        };
        crate::script_expr::body_space_point(self.position, Some(self.forward), point)
    }

    pub(in crate::game_combat) fn body_eye_position(&self, entity: u32) -> Option<[f64; 3]> {
        if entity == self.entity {
            return Some([
                self.position[0],
                self.position[1] + super::eye_height(self.hero, false),
                self.position[2],
            ]);
        }
        self.spatial_frame.as_deref()?.actor_eye_position(entity)
    }

    pub(in crate::game_combat) fn movement_sample(&self, site: Site) -> Option<MovementSample> {
        (site.entity == self.entity)
            .then_some(self.movement)
            .flatten()
    }

    pub(in crate::game_combat) fn entity_exists(&self, entity: u32) -> Option<bool> {
        if entity == GAME_MODE_ENTITY {
            return Some(self.graphs.mode_variables(self.mode).is_some());
        }
        (entity == self.entity).then_some(true)
    }

    pub(in crate::game_combat) fn entity_hero(&self, _site: Site, entity: u32) -> Option<u64> {
        if entity == self.entity {
            return Some(self.hero);
        }
        self.spatial_frame.as_deref()?.actor_hero(entity)
    }

    pub(in crate::game_combat) fn entity_definition(
        &self,
        _site: Site,
        entity: u32,
    ) -> Option<u64> {
        (entity == self.entity).then_some(self.body)
    }

    pub(in crate::game_combat) fn entity_team(&self, _site: Site, entity: u32) -> Option<i8> {
        i8::try_from(self.team)
            .ok()
            .filter(|_| entity == self.entity)
    }

    pub(in crate::game_combat) fn entity_filter_flags(
        &self,
        _site: Site,
        entity: u32,
    ) -> Option<u64> {
        (entity == self.entity).then(|| self.filter_flags())
    }

    pub(in crate::game_combat) fn has_target_tag(
        &self,
        _site: Site,
        entity: u32,
        tag: u64,
    ) -> Option<bool> {
        if entity != self.entity {
            return None;
        }
        if let Some(effect) = self.target_tag_effects.presence(tag) {
            return Some(effect);
        }
        let body = self.graphs.entity_body(self.body)?;
        Some(body.target_tags.as_ref()?.contains(&tag))
    }

    pub(in crate::game_combat) fn set_target_tag_effect(
        &mut self,
        site: Site,
        effect: TargetTagEffect,
        active: bool,
    ) -> bool {
        site.entity == self.entity && self.target_tag_effects.apply(effect, active)
    }

    pub(in crate::game_combat) fn set_display_name(
        &mut self,
        site: Site,
        entity: u32,
        name: u64,
        active: bool,
    ) -> bool {
        if site.entity != self.entity || entity != self.entity {
            return false;
        }
        if active {
            self.display_names.insert(site, name);
        } else {
            self.display_names.remove(&site);
        }
        true
    }

    pub(in crate::game_combat) fn local_command_present(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn local_combat_context_available(
        &self,
        site: Site,
    ) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn has_dynamic_map_rigid_bodies(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn for_code_transport(&self, _site: Site) -> Option<bool> {
        Some(false)
    }

    pub(in crate::game_combat) fn voice_context(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then(|| self.actor_voice_available(site))
    }

    pub(in crate::game_combat) fn voice_manager(&self, site: Site) -> Option<bool> {
        self.voice_context(site)
    }

    pub(in crate::game_combat) fn voice_clock(&self, site: Site, now_ms: u64) -> Option<f64> {
        self.voice_context(site)
            .filter(|&ok| ok)
            .map(|_| now_ms as f64 / 1000.0)
    }

    pub(in crate::game_combat) fn voice_stimulus(
        &self,
        site: Site,
        guid: u64,
    ) -> Option<Option<crate::script_voice::Stimulus>> {
        if !self.actor_voice_available(site) {
            return None;
        }
        let playable = self
            .spatial_frame
            .as_deref()
            .is_some_and(|frame| frame.actor_voice_has_stimulus(site.entity, guid));
        Some(playable.then_some(crate::script_voice::Stimulus {
            guid,
            playable: true,
            mode: false,
        }))
    }

    pub(in crate::game_combat) fn voice_allow(
        &self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
    ) -> Option<bool> {
        self.actor_voice_available(site)
            .then_some(stimulus.playable)
    }

    pub(in crate::game_combat) fn voice_submit(
        &mut self,
        site: Site,
        stimulus: crate::script_voice::Stimulus,
        targets: &[u32],
        _actor: Option<&Value>,
    ) -> Result<Option<u32>, &'static str> {
        if !self.actor_voice_available(site) {
            return Ok(None);
        }
        if !targets.is_empty() && !targets.contains(&site.entity) {
            return Ok(Some(0));
        }
        let pick = self.voice_variant_counter;
        self.voice_variant_counter = self.voice_variant_counter.wrapping_add(1);
        let Some((cue, listeners)) = self.spatial_frame.as_deref().and_then(|frame| {
            frame.actor_voice_request(
                site.entity,
                crate::game_combat::ActorVoiceQuery::Stimulus(stimulus.guid),
                &mut |count| pick % count,
            )
        }) else {
            return Ok(Some(0));
        };
        Ok(Some(u32::from(self.queue_room_cue(site, &listeners, cue))))
    }

    pub(in crate::game_combat) fn voice_duration(
        &self,
        site: Site,
        handle: u32,
        guid: u64,
        _mode: bool,
    ) -> Option<f64> {
        if !self.actor_voice_available(site) || handle == 0 {
            return None;
        }
        Some(
            self.spatial_frame
                .as_deref()
                .and_then(|frame| frame.voice_line_duration(guid))
                .unwrap_or(1.0),
        )
    }

    pub(in crate::game_combat) fn voice_part(&self, site: Site, _number: u16) -> Option<f64> {
        self.actor_voice_available(site).then_some(0.0)
    }

    pub(in crate::game_combat) fn player_stats_available(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn player_stats_service_available(
        &self,
        site: Site,
    ) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn spatial_binding_owner_available(
        &self,
        site: Site,
    ) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn outline_context_available(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn voice_category_service_available(
        &self,
        site: Site,
    ) -> Option<bool> {
        (site.entity == self.entity).then_some(false)
    }

    pub(in crate::game_combat) fn set_cinematic_aim_lock(&self, site: Site, _active: bool) -> bool {
        site.entity == self.entity
    }

    pub(in crate::game_combat) fn set_captured_aim_lock(
        &self,
        site: Site,
        _degrees: Option<[f64; 2]>,
    ) -> bool {
        site.entity == self.entity
    }

    pub(in crate::game_combat) fn body_active(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then_some(true)
    }

    pub(in crate::game_combat) fn body_health(
        &self,
        site: Site,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        (site.entity == self.entity).then(|| match kind {
            None if maximum => self.vitals.maximum(),
            None => self.vitals.total(),
            Some(_) => self.vitals.amount(kind, maximum),
        })
    }

    pub(in crate::game_combat) fn add_health_pool(
        &mut self,
        site: Site,
        kind: PoolKind,
        maximum: f64,
        current: f64,
    ) -> Option<u32> {
        (site.entity == self.entity)
            .then(|| self.vitals.add_pool(kind, maximum, current))
            .flatten()
    }

    pub(in crate::game_combat) fn remove_health_pool(
        &mut self,
        site: Site,
        pool: u32,
    ) -> Option<f64> {
        (site.entity == self.entity)
            .then(|| self.vitals.remove_pool(pool))
            .flatten()
    }

    pub(in crate::game_combat) fn health_pool_current(&self, site: Site, pool: u32) -> Option<f64> {
        (site.entity == self.entity)
            .then(|| self.vitals.pool_current(pool))
            .flatten()
    }

    pub(in crate::game_combat) fn add_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
        stacked: bool,
    ) -> Option<u32> {
        (site.entity == self.entity)
            .then(|| {
                self.vitals
                    .add_temporary_shield(identifier, amount, stacked)
            })
            .flatten()
    }

    pub(in crate::game_combat) fn temporary_shield_current(
        &self,
        site: Site,
        identifier: u64,
    ) -> Option<f64> {
        (site.entity == self.entity).then(|| self.vitals.temporary_shield_current(identifier))
    }

    pub(in crate::game_combat) fn drain_temporary_shield(
        &mut self,
        site: Site,
        identifier: u64,
        amount: f64,
    ) -> Option<f64> {
        (site.entity == self.entity).then(|| self.vitals.drain_temporary_shield(identifier, amount))
    }

    pub(in crate::game_combat) fn related_entity(
        &self,
        site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        if site.entity != self.entity {
            return None;
        }
        match relation {
            EntityRelation::PossessedBody
                if entity == self.entity && self.placement_graphs.contains(&site.graph) =>
            {
                Some(self.entity)
            }
            EntityRelation::OwningController
            | EntityRelation::CurrentPossessor
            | EntityRelation::AiControlEntity
                if entity == self.entity =>
            {
                Some(0)
            }
            EntityRelation::PossessedBody | EntityRelation::ControllerBodyField if entity == 0 => {
                Some(0)
            }
            _ => None,
        }
    }

    pub(in crate::game_combat) fn ai_walk_speed(&self, site: Site) -> Option<f64> {
        (site.entity == self.entity && !self.dead && self.placement_graphs.contains(&site.graph))
            .then_some(self.walk_speed)
    }

    pub(in crate::game_combat) fn selects_ai_behavior(&self, site: Site) -> Option<bool> {
        (site.entity == self.entity).then(|| self.placement_graphs.contains(&site.graph))
    }

    pub(in crate::game_combat) fn ai_control_override(
        &mut self,
        site: Site,
        record: AiControlOverride,
        active: bool,
    ) -> Option<bool> {
        if site.entity != self.entity || record.target != self.entity {
            return None;
        }
        let key = (site.instance, site.node?);
        self.ai_control_overrides.remove(&key);
        if active {
            self.ai_control_overrides.insert(key, record);
        }
        Some(true)
    }

    pub(in crate::game_combat) fn ai_weapon_override(
        &self,
        site: Site,
        record: AiWeaponOverride,
        _active: bool,
    ) -> Option<bool> {
        (site.entity == self.entity && record.target == self.entity && site.node.is_some())
            .then_some(false)
    }

    pub(in crate::game_combat) fn native(&self, site: Site, config: &Json) -> Option<Value> {
        if site.entity != self.entity {
            return None;
        }
        let class = config.get("$").and_then(Json::as_str)?;
        match class {
            "STU_37F20D24"
                if native_shape(config, class, Some("m_resourceKey"))
                    && config.get("m_resourceKey").is_none_or(Json::is_null) =>
            {
                Some(Value::Asset(self.mode))
            }
            "STU_A3DEF368"
                if native_shape(config, class, None)
                    && self.entity_exists(GAME_MODE_ENTITY) == Some(true) =>
            {
                Some(Value::Entity(GAME_MODE_ENTITY))
            }
            "STU_E72F6348"
                if self.entity_exists(GAME_MODE_ENTITY) == Some(false)
                    && native_shape(config, class, Some("m_entity"))
                    && config
                        .get("m_entity")
                        .is_some_and(|mode| native_shape(mode, "STU_A3DEF368", None)) =>
            {
                Some(Value::Bool(false))
            }
            "STU_4A101787" | "STU_A77AC2AC" | "STU_D3EB8D87"
                if native_shape(config, class, None) =>
            {
                Some(Value::Bool(false))
            }
            "STU_295D117D" => Some(Value::Null),
            "STU_ED45C5E8"
                if is_zeroed_owner_selector(config)
                    || crate::script_expr::native_fields(
                        config,
                        &[
                            "m_B2ABF4FF",
                            "m_2BA6230F",
                            "m_5912C8DF",
                            "m_5A72EEF5",
                            "m_C9E6F46B",
                        ],
                    ) =>
            {
                Some(Value::Null)
            }
            _ => None,
        }
    }
}

mod script;
pub(super) use script::BodyEntry;
pub(crate) use script::StockBotScript;
